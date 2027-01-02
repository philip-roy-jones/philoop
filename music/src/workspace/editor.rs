use super::*;
use rusqlite::types::ValueRef;
use sha2::Digest;
use std::cell::RefCell;
use std::sync::{Mutex, Weak};
mod delta;

/// One live, verified arrangement per authoring session. Older revisions
/// requested by collaborators always go through the historical reader.
#[derive(Default)]
pub struct ProjectEditor {
    current: RefCell<Option<Revision>>,
    writer: RefCell<Weak<Mutex<WriterSlot>>>,
    working: RefCell<Option<PathBuf>>,
    inverses: RefCell<BTreeMap<String, Vec<Value>>>,
}

/// The private song owns the lifetime of its connection. Closing it
/// releases all SQLite handles before removing the working folder.
pub struct WorkingJournal(Arc<Mutex<WriterSlot>>);

#[derive(Default)]
struct WriterSlot {
    live: Option<LiveWriter>,
    closed: bool,
}

impl Drop for WorkingJournal {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.closed = true;
        slot.live.take();
    }
}

pub(super) struct LiveWriter {
    pub db: Connection,
    pub verified: Option<VerifiedBase>,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl LiveWriter {
    fn open(path: &Path) -> Result<Self> {
        let db = admission::open(path, Access::Write)?;
        ensure!(
            db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))? == "wal",
            "Working journal changed"
        );
        Ok(Self {
            db,
            verified: None,
            #[cfg(unix)]
            identity: Self::identity(path)?,
        })
    }
    #[cfg(unix)]
    fn identity(path: &Path) -> Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }
}

/// SQLite's data_version belongs to one connection. BEGIN IMMEDIATE
/// excludes other writers from the version check through publication.
/// Only the private append path can reuse its immutable base.
pub(super) struct VerifiedBase {
    version: i64,
    hash: sha2::Sha256,
    bytes: usize,
}

type OpenWorkspace = (Arc<Value>, Option<[Vec<String>; 2]>);

#[derive(Clone)]
pub(super) struct Revision {
    path: PathBuf,
    actor: String,
    pub view: Arc<Value>,
    pub base: Arc<Value>,
    pub pins: Value,
    pub stamp: [u8; 32],
    compact: bool,
    reversal: Option<Reversal>,
}

#[derive(Clone)]
struct Reversal {
    redo: bool,
    edits: Vec<Value>,
}

/// A token identifies the writer's revision, but two forks can have
/// identical tokens. Include the actual stored inputs to verified replay.
pub(crate) fn stamp(db: &Transaction) -> Result<[u8; 32]> {
    let (base, pos, _) = base_stamp(db)?;
    stamp_at(db, base, pos)
}

/// Verify the original graph and checkpoint once per transaction.
pub(super) fn base_stamp(db: &Transaction) -> Result<(sha2::Sha256, i64, usize)> {
    let mut query =
        db.prepare("SELECT rowid,identity,base_files,cursor,typeof(base) FROM workspace")?;
    let mut rows = query.query([])?;
    let row = rows.next()?.context("missing workspace")?;
    let checkpoint: bool = db.query_row(
        "SELECT sequence=0 AND typeof(score)='text' FROM history WHERE position=0",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        checkpoint && row.get_ref(4)?.as_str()? == "text",
        "invalid base checkpoint"
    );
    let (hash, base_size) = revision::prefix(
        db,
        row.get(0)?,
        row.get_ref(1)?.as_str()?,
        row.get_ref(2)?.as_str()?,
    )?;
    let pos = cursor::position(db, row.get(3)?)?;
    ensure!(rows.next()?.is_none(), "multiple workspace records");
    Ok((hash, pos, base_size))
}

/// Only the current IMMEDIATE transaction may reuse these bytes. Each
/// column retains its SQLite type and length in the checkpoint encoding.
struct JournalRows {
    position: i64,
    sequence: i64,
    tables: [Vec<u8>; 5],
    remaining: usize,
}

pub(super) struct WriteStamp {
    base: sha2::Sha256,
    journal: Option<JournalRows>,
}

impl WriteStamp {
    pub(super) fn verify(
        tx: &Transaction,
        previous: [u8; 32],
        seq: u64,
        append: bool,
        cache: &mut Option<VerifiedBase>,
    ) -> Result<(Self, i64, usize)> {
        let version: i64 = tx.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let (base, position, bytes) =
            if let Some(prior) = cache.as_ref().filter(|v| v.version == version) {
                let position = tx.query_row(
                    "SELECT position FROM working_cursor WHERE slot=1",
                    [],
                    |r| r.get(0),
                )?;
                (prior.hash.clone(), position, prior.bytes)
            } else {
                base_stamp(tx)?
            };
        let mut journal = append.then(|| JournalRows {
            position,
            sequence: seq as i64,
            tables: Default::default(),
            remaining: 4 * 1024 * 1024,
        });
        let actual = read_stamp(tx, base.clone(), position, None, &mut journal)?;
        ensure!(actual == previous, ConcurrentEdit::STALE);
        if append && bytes >= cursor::MIN_BYTES && cursor::detached(tx)? {
            *cache = Some(VerifiedBase {
                version,
                hash: base.clone(),
                bytes,
            });
        }
        Ok((Self { base, journal }, position, bytes))
    }

    pub(super) fn finish(self, tx: &Transaction, position: i64) -> Result<[u8; 32]> {
        cursor::check_triggers(tx)?;
        read_stamp(tx, self.base, position, self.journal.as_ref(), &mut None)
    }
}

fn stamp_at(db: &Transaction, hash: sha2::Sha256, pos: i64) -> Result<[u8; 32]> {
    read_stamp(db, hash, pos, None, &mut None)
}

fn read_stamp(
    db: &Transaction,
    mut hash: sha2::Sha256,
    pos: i64,
    reuse: Option<&JournalRows>,
    capture: &mut Option<JournalRows>,
) -> Result<[u8; 32]> {
    hash.update([1]);
    hash.update(pos.to_le_bytes());
    for (table, (select, order)) in [
        ("SELECT name,digest FROM files", "name"),
        ("SELECT position,sequence,score FROM history", "position"),
        (
            "SELECT sequence,action,actor,edits FROM changes",
            "sequence",
        ),
        ("SELECT sequence,inverse FROM sound_inverses", "sequence"),
        ("SELECT sequence,target FROM playlist_reversals", "sequence"),
    ]
    .into_iter()
    .enumerate()
    {
        hash.update([0]);
        let lower = |rows: &JournalRows| {
            if order == "position" {
                rows.position
            } else {
                rows.sequence
            }
        };
        let sql = if let Some(prior) = reuse {
            hash.update(&prior.tables[table]);
            if order == "name" {
                continue;
            }
            format!("{select} WHERE {order}>? ORDER BY {order}")
        } else if order == "position" {
            format!("{select} WHERE position<>0 ORDER BY position")
        } else {
            format!("{select} ORDER BY {order}")
        };
        let mut q = db.prepare(&sql)?;
        let count = q.column_count();
        let mut rows = match reuse {
            Some(prior) => q.query([lower(prior)])?,
            None => q.query([])?,
        };
        while let Some(row) = rows.next()? {
            if let Some(prior) = capture.as_ref() {
                if order != "name" && row.get::<_, i64>(0)? > lower(prior) {
                    *capture = None;
                }
            }
            let mut write = |bytes: &[u8]| {
                hash.update(bytes);
                if let Some(prior) = capture.as_mut() {
                    if bytes.len() > prior.remaining {
                        *capture = None;
                    } else {
                        prior.remaining -= bytes.len();
                        prior.tables[table].extend_from_slice(bytes);
                    }
                }
            };
            for i in 0..count {
                match row.get_ref(i)? {
                    ValueRef::Integer(n) => {
                        write(&[1]);
                        write(&n.to_le_bytes());
                    }
                    ValueRef::Text(bytes) => {
                        write(&[2]);
                        write(&(bytes.len() as u64).to_le_bytes());
                        write(bytes);
                    }
                    ValueRef::Null => write(&[3]),
                    _ => bail!("invalid workspace record"),
                }
            }
        }
    }
    Ok(hash.finalize().into())
}

impl Drop for ProjectEditor {
    fn drop(&mut self) {
        let Some(revision) = self.current.get_mut().take() else {
            return;
        };
        if Arc::strong_count(&revision.base) == 1 && Arc::strong_count(&revision.view) == 1 {
            std::thread::scope(|scope| {
                let base = revision.base;
                let _ = std::thread::Builder::new()
                    .name("Philoop release base".into())
                    .spawn_scoped(scope, move || drop(base));
                drop(revision.view);
            });
        }
    }
}

impl ProjectEditor {
    /// An unmodified song already has a second immutable copy of its
    /// authored score in the validated base. Share that for dirty checks.
    pub fn unchanged_base(&self, opened: &Arc<Value>) -> Option<Arc<Value>> {
        let current = self.current.borrow();
        let revision = current.as_ref()?;
        (Arc::ptr_eq(opened, &revision.view)
            && !revision.compact
            && opened["digest"] == revision.base["digest"]
            && opened["score"] == revision.base["score"])
            .then(|| revision.base.clone())
    }

    /// Enable full-sync write-ahead logging on a desktop's disposable copy.
    /// The musician's saved song is published separately using VACUUM INTO.
    pub fn start_working_journal(&self, path: &Path) -> Result<WorkingJournal> {
        let path = path.canonicalize()?;
        ensure!(
            store::private_folder(&path)
                && self
                    .current
                    .borrow()
                    .as_ref()
                    .is_some_and(|v| v.path == path),
            "Expected a private working copy"
        );
        let _guard = reserve(&path)?;
        let db = admission::open(&path, Access::Write)?;
        std::fs::File::create_new(store::journal_marker(&path))?.sync_all()?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        ensure!(mode == "wal", "Could not start the working journal");
        self.working_copy(path);
        let handle = WorkingJournal(Arc::default());
        self.writer.replace(Arc::downgrade(&handle.0));
        Ok(handle)
    }

    pub(super) fn working_copy(&self, path: PathBuf) {
        self.writer.take();
        self.working.replace(Some(path));
    }

    /// Hand the desktop the same validated inverses used for undo and redo.
    pub fn take_inverses(&self) -> BTreeMap<String, Vec<Value>> {
        self.inverses.take()
    }

    pub(super) fn install(
        &self,
        path: PathBuf,
        actor: &str,
        current: Checkpoint,
        stamp: [u8; 32],
    ) -> OpenWorkspace {
        let view = Arc::new(current.view);
        self.inverses.replace(current.inverses);
        self.current.replace(Some(Revision {
            path,
            actor: actor.into(),
            view: view.clone(),
            base: current.base,
            pins: current.pins,
            stamp,
            compact: false,
            reversal: None,
        }));
        (view, current.history)
    }

    /// Start editing an existing private workspace with one verified read.
    pub fn open_workspace(&self, path: &Path, actor: &str) -> Result<OpenWorkspace> {
        let path = path.canonicalize()?;
        let (state, stamp) = store::retry_journal(|| {
            let mut db = admission::open(&path, Access::Read)?;
            let tx = db.transaction()?;
            let verified = admission::verify(&tx, 0)?;
            let stamp = stamp(&tx)?;
            let state = finish_read(&path, tx, verified, Some(actor), Some(Some(actor)), None, 0)?;
            Ok((state, stamp))
        })?;
        Ok(self.install(path, actor, state, stamp))
    }

    pub fn edit_base(&self, path: &Path, expected: &str, actor: &str) -> Result<Arc<Value>> {
        let path = path.canonicalize()?;
        store::retry_journal(|| {
            let mut db = admission::open(&path, Access::Read)?;
            let tx = db.transaction()?;
            if token(&tx)? != expected {
                drop(tx);
                return edit_base(&path, expected, actor).map(Arc::new);
            }
            let stamp = stamp(&tx)?;
            if let Some(live) = self.current.borrow().as_ref().filter(|v| {
                v.path == path
                    && !v.compact
                    && v.actor == actor
                    && v.stamp == stamp
                    && v.view["token"] == expected
            }) {
                drop(tx);
                let dir = root(&path)?;
                check_files(&live.base["project"], &dir, &live.pins)?;
                if live.view["digest"] != live.base["digest"] {
                    check_files(&live.view["project"], &dir, &live.pins)?;
                }
                return Ok(live.view.clone());
            }
            let verified = admission::verify(&tx, 0)?;
            let current = finish_read(&path, tx, verified, Some(actor), None, None, 0)?;
            Ok(self.install(path.clone(), actor, current, stamp).0)
        })
    }

    pub fn project(&self, path: &Path, request: Value) -> Result<Value> {
        project_in(path, request, Registry::default(), Some(self))
    }

    pub(super) fn revision(&self, path: &Path, r: &Value) -> Option<Revision> {
        self.current
            .borrow()
            .as_ref()
            .filter(|v| {
                !v.compact
                    && v.path == path
                    && r["actor"] == v.actor
                    && r["expected"] == v.view["token"]
            })
            .cloned()
    }

    pub(super) fn advance(
        &self,
        mut revision: Revision,
        result: &Value,
        pins: Value,
        stamp: [u8; 32],
        inverse: Option<Vec<Value>>,
    ) {
        let mut inverses = self.inverses.borrow_mut();
        inverses.clear();
        if let (Some(token), Some(inverse)) = (result["token"].as_str(), inverse) {
            inverses.insert(token.to_owned(), inverse);
        }
        let mut view = result.clone();
        for field in ["operation_id", "changed", "reversible", "edit_token"] {
            view.as_object_mut().unwrap().remove(field);
        }
        revision.view = Arc::new(view);
        revision.stamp = stamp;
        revision.pins = pins;
        self.current.replace(Some(revision));
    }
}

#[test]
fn cached_checkpoint_is_bound_to_the_exact_base_even_at_the_same_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let first = project(
        &path,
        json!({"op":"create","score":{"tracks":{"backing":{}},"playlist":{}}}),
    )?;
    let editor = ProjectEditor::default();
    let (view, _) = editor.open_workspace(&path, "musician")?;
    let token = string(&first, "token")?;
    let db = Connection::open(&path)?;
    db.execute("UPDATE workspace SET base=base||' '", [])?;
    let changed = editor.edit_base(&path, token, "musician")?;
    assert_eq!(*view, *changed);
    assert!(!Arc::ptr_eq(&view, &changed));
    db.execute("UPDATE workspace SET base_files='invalid'", [])?;
    assert!(editor.edit_base(&path, token, "musician").is_err());
    Ok(())
}

#[test]
fn first_edit_shares_the_verified_working_copy_and_checks_same_token_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source.phlp");
    let working = dir.path().join("working.phlp");
    let actor = "musician";
    let initial = project(
        &source,
        json!({"op":"create","score":{"tracks":{"backing":{}},"playlist":{}}}),
    )?;
    let editor = ProjectEditor::default();
    let (new, _) = editor.open_workspace(&source, actor)?;
    let token = string(&initial, "token")?;
    assert!(Arc::ptr_eq(&new, &editor.edit_base(&source, token, actor)?));
    let changed = project(
        &source,
        json!({"op":"edit","expected":token,"actor":actor,
            "edits":[{"path":["tracks","backing","gain"],"value":0.75}]}),
    )?;
    let token = string(&changed, "token")?;
    let (_, opened, history) = editor.open_saved(&source, &working, actor)?;
    assert_eq!(opened["digest"], changed["digest"]);
    assert_eq!(opened["undo_target"], token);
    assert_eq!(history.unwrap()[0], [token]);
    let first = editor.edit_base(&working, token, actor)?;
    assert!(Arc::ptr_eq(&opened, &first));
    Connection::open(&working)?.execute("UPDATE changes SET edits='[]' WHERE sequence=1", [])?;
    assert!(editor.edit_base(&working, token, actor).is_err());
    assert_eq!(
        project(&source, json!({"op":"inspect"}))?["digest"],
        changed["digest"]
    );
    Ok(())
}
