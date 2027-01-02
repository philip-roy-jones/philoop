pub(crate) mod admission;
pub use admission::note_rows;
pub(crate) mod cursor;
mod editor;
pub(crate) use editor::stamp;
pub use editor::{ProjectEditor, WorkingJournal};
mod asset_lock;
mod follow;
mod help;
pub use follow::Playback;
mod preview;
pub use preview::mix_graph;
pub(crate) mod layout;
mod playback;
mod rebase;
pub use rebase::{edit_base, rebase_edits, rebase_score};
pub(crate) mod reversal;
pub use reversal::{advance_history, edit_history};
mod revision;
#[cfg(test)]
mod saving;
mod snapshot;
use layout::import;
pub use layout::track_channels;
use playback::listen;
pub(crate) use playback::Wav;
pub use playback::{render, write_stem};
pub(crate) use revision::valid_hash;
use revision::{check_files, view};
pub(crate) use snapshot::opened_playback;
pub use snapshot::{copy_workspace, save_as, SavedSong};

use crate::{
    arrange::{arrange, names, object, rows},
    evidence,
    score::Score,
    store, Registry,
};
use anyhow::{bail, ensure, Context, Result};
use philoop_engine::batch::project as graph;
use rusqlite::{params, Connection, OpenFlags, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::NamedTempFile;

fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("expected nonempty {key}"))
}
fn root(path: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(path)?
        .parent()
        .context("missing parent")?
        .canonicalize()?)
}
/// Construct an editable proposal for preview or commit. Replay of recorded
/// deltas uses apply directly to retain exactly the original digits.
pub fn project_edits(score: &Value, edits: &[Value]) -> Result<Value> {
    apply_edits(score, edits)
}
/// Project a reordering without copying patterns or renumbering other cards.
/// Returns the new picker (null when empty) and exact edits for undo.
pub fn project_picker(score: &Value, edits: &[Value]) -> Result<(Value, Vec<Value>)> {
    ensure!(
        crate::playlist::picker_edits(edits),
        "Expected picker edits"
    );
    let before = admission::touched(score, edits)?;
    let mut next = before.clone();
    apply(&mut next, edits)?;
    if crate::playlist::check_picker(score, &next).is_err()
        && crate::playlist::check_picker(score, score).is_err()
    {
        next = admission::touched(&apply_edits(score, edits)?, edits)?;
    }
    crate::playlist::check_picker(score, &next)?;
    let inverse = difference(&next, &before);
    Ok((
        next["playlist"]
            .as_object_mut()
            .and_then(|p| p.remove("picker"))
            .unwrap_or_default(),
        inverse,
    ))
}

/// Apply a verified proposal to complete data.
pub fn apply_edits(score: &Value, edits: &[Value]) -> Result<Value> {
    apply_to_copy(score, score.clone(), edits)
}

pub(crate) fn apply_to_copy(score: &Value, next: Value, edits: &[Value]) -> Result<Value> {
    let mut next = requested_on(score, next, edits)?;
    crate::playlist::number_cards(score, &mut next);
    Ok(next)
}

/// Rebase the request without carrying card numbers from an older version.
fn requested(score: &Value, edits: &[Value]) -> Result<Value> {
    requested_on(score, score.clone(), edits)
}

fn requested_on(score: &Value, mut next: Value, edits: &[Value]) -> Result<Value> {
    apply(&mut next, edits)?;
    preserve_numbers(score, &mut next);
    crate::parameter::pact::mark_modified(score, &mut next, edits);
    Ok(next)
}
pub(crate) fn apply(score: &mut Value, edits: &[Value]) -> Result<()> {
    for e in edits {
        ensure!(
            object(e)?
                .keys()
                .all(|k| matches!(k.as_str(), "path" | "value")),
            "invalid edit"
        );
        let path = e["path"]
            .as_array()
            .filter(|p| !p.is_empty() && p.iter().all(Value::is_string))
            .context("invalid edit path")?;
        if score["playlist"].is_object() && e.get("value").is_some() {
            let kind = path[0].as_str().unwrap();
            if (path.len() == 2 || (path.len() == 3 && kind == "tracks" && path[1] == "backing"))
                && matches!(
                    kind,
                    "tracks" | "clips" | "takes" | "notes" | "instruments" | "effects"
                )
                && score.get(kind).is_none()
            {
                score[kind] = json!({});
            }
            if path.len() == 3 && kind == "playlist" {
                let map = path[1].as_str().unwrap();
                if matches!(
                    map,
                    "samplers"
                        | "patterns"
                        | "placements"
                        | "rows"
                        | "markers"
                        | "panels"
                        | "picker"
                ) && score[kind].get(map).is_none()
                {
                    score[kind][map] = json!({});
                }
            }
        }
        if path.len() == 3
            && path[0] == "tracks"
            && path[1] == "backing"
            && e.get("value").is_some()
            && crate::score::track_field(path[2].as_str().unwrap(), score["playlist"].is_object())
            && score["tracks"].is_object()
            && score["tracks"].get("backing").is_none()
        {
            score["tracks"]["backing"] = json!({});
        }
        let mut parent = &mut *score;
        for k in &path[..path.len() - 1] {
            parent = parent
                .get_mut(k.as_str().unwrap())
                .context("missing edit parent")?;
        }
        let parent = parent.as_object_mut().context("expected object")?;
        let key = path.last().unwrap().as_str().unwrap();
        if let Some(value) = e.get("value") {
            parent.insert(key.to_string(), value.clone());
        } else {
            parent.remove(key).context("cannot remove missing key")?;
            if parent.is_empty() && crate::playlist::is_card(path) {
                score["playlist"].as_object_mut().unwrap().remove("picker");
            }
        }
    }
    Ok(())
}

// EXTERNAL: Decimal beat arithmetic integrates exact digits. A JSON Number client may
//   return a different spelling of the same binary64 float. If a field will
//   be omitted from history, its replacement must not reach the score. Recurse
//   even into a changed span so editing one endpoint preserves the other.
fn preserve_numbers(before: &Value, after: &mut Value) {
    match (before, after) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, value) in new {
                if let Some(prior) = old.get(key) {
                    preserve_numbers(prior, value);
                }
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            for (prior, value) in old.iter().zip(new) {
                preserve_numbers(prior, value);
            }
        }
        (old @ Value::Number(_), new @ Value::Number(_))
            if old != new && crate::score::same(Some(old), Some(new)) =>
        {
            *new = old.clone();
        }
        _ => {}
    }
}

pub(crate) fn gesture(score: &Score, edits: &[Value]) -> Result<(Vec<Value>, Vec<Value>)> {
    if edits.iter().any(crate::score::routing) {
        let e = &edits[0];
        let track = e["path"][1].as_str().context("Expected track")?;
        ensure!(
            e["path"] == json!(["tracks", track, "effects"]) && object(e)?.len() == 2,
            "Expected one insert route"
        );
        let list = crate::playlist::Playlist::read(&score.raw)?;
        let before = names(&score.raw["tracks"][track], "effects")?
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let after: Vec<String> = serde_json::from_value(e["value"].clone())?;
        let connect = after.len() > before.len();
        let (long, short) = if connect {
            (&after, &before)
        } else {
            (&before, &after)
        };
        let id = long
            .iter()
            .find(|name| !short.contains(name))
            .context("Expected a bypass or reconnection")?;
        ensure!(
            score.raw["effects"][id]["op"] == "patch"
                && (!connect
                    || list
                        .bypassed
                        .get(id)
                        .is_some_and(|(owner, _)| owner == track)),
            "Use a patch on this track"
        );
        let route = list.route_effect(track, &before, id, connect)?;
        ensure!(
            edits == route || edits == &route[..1],
            "Use the original insert slot"
        );
        let mut rows = json!({"tracks":{track:{"effects":before}}, "playlist":{}});
        if let Some(slots) = score.raw["playlist"].get("bypassed") {
            rows["playlist"]["bypassed"] = slots.clone();
        }
        return gesture_receipt(rows, &route);
    }
    let mut before = json!({});
    for e in edits {
        ensure!(
            crate::score::supported(e),
            "For edits outside the live monitor, use preview with edits, then arrange to save"
        );
        let path = &e["path"];
        let (kind, id) = (path[0].as_str().unwrap(), path[1].as_str().unwrap());
        ensure!(score.raw[kind].is_object(), "missing parent");
        if before.get(kind).is_none() {
            before[kind] = json!({});
        }
        if before[kind].get(id).is_some() {
            continue;
        }
        if let Some(row) = score.raw[kind].get(id) {
            before[kind][id] = row.clone();
        }
    }
    if score.raw.get("playlist").is_some()
        && edits.iter().any(|e| {
            let path = &e["path"];
            path[0] == "clips" && (path.get(2).is_none() || path[2] == "take" || path[2] == "track")
        })
    {
        let song = score.authored();
        let next = apply_edits(&song, edits)?;
        return Ok((difference(&song, &next), difference(&next, &song)));
    }
    gesture_receipt(before, edits)
}

fn gesture_receipt(before: Value, edits: &[Value]) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut next = before.clone();
    apply(&mut next, edits)?;
    preserve_numbers(&before, &mut next);
    Ok((difference(&before, &next), difference(&next, &before)))
}

pub fn difference(before: &Value, after: &Value) -> Vec<Value> {
    fn visit(old: &Value, new: &Value, path: &mut Vec<String>, edits: &mut Vec<Value>) {
        let keys = old
            .as_object()
            .unwrap()
            .keys()
            .chain(new.as_object().unwrap().keys())
            .collect::<BTreeSet<_>>();
        for key in keys {
            let (a, b) = (old.get(key), new.get(key));
            if crate::score::same(a, b) {
                continue;
            }
            path.push(key.clone());
            let processor = matches!(path[0].as_str(), "instruments" | "effects");
            let expand = match path.len() {
                1 => true,
                2 => {
                    !processor
                        || (old[key]["op"] == "native"
                            && new[key]["op"] == "native"
                            && old[key]["source"] == new[key]["source"])
                        || (old[key]["op"] == "pact"
                            && new[key]["op"] == "pact"
                            && old[key]["files"] == new[key]["files"])
                }
                _ if path[0] == "playlist" => true,
                3 => processor && key == "params",
                _ => false,
            };
            let picker = *path == ["playlist", "picker"];
            if picker
                && [a, b]
                    .into_iter()
                    .flatten()
                    .all(|map| map.as_object().is_some_and(|m| !m.is_empty()))
            {
                let empty = json!({});
                visit(a.unwrap_or(&empty), b.unwrap_or(&empty), path, edits);
                path.pop();
                continue;
            }
            let panels = path.len() == 2 && path[0] == "playlist" && key == "panels";
            if panels && b.is_none() && old[key].is_object() {
                visit(&old[key], &json!({}), path, edits);
            }
            if panels && a.is_none() && new[key].as_object().is_some_and(|m| !m.is_empty()) {
                visit(&json!({}), &new[key], path, edits);
            } else if expand && !picker && old[key].is_object() && new[key].is_object() {
                visit(&old[key], &new[key], path, edits);
            } else {
                let mut e = json!({"path":path});
                if let Some(value) = b {
                    e["value"] = value.clone();
                }
                edits.push(e);
            }
            path.pop();
        }
    }
    let mut edits = vec![];
    visit(before, after, &mut vec![], &mut edits);
    edits
}
pub(crate) fn connect(path: &Path, write: bool) -> Result<Connection> {
    let mut db = admission::open(path, if write { Access::Write } else { Access::Read })?;
    admission::verify(&db.transaction()?, 0)?;
    Ok(db)
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Access {
    Read,
    Write,
    Poll,
}
fn open_database(path: &Path, access: Access) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        if access == Access::Write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        },
    )?;
    if access == Access::Poll {
        db.busy_timeout(std::time::Duration::ZERO)?;
    }
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL; PRAGMA mmap_size=67108864;",
    )?;
    Ok(db)
}
fn token(tx: &Transaction) -> Result<String> {
    let (id, seq) = store::head(tx)?;
    Ok(format!("{id}.{seq}"))
}
fn read(path: &Path, shift: i64) -> Result<(Value, Value)> {
    let (view, pins, _) = read_base(path, shift)?;
    Ok((view, pins))
}
fn project_score(base: &Value, score: &Value) -> Result<Value> {
    if score == &base["score"] {
        Ok(base["project"].clone())
    } else {
        crate::arrange::recompile(base, score).map(|(project, _)| project)
    }
}
struct Checkpoint {
    view: Value,
    pins: Value,
    base: Arc<Value>,
    history: Option<[Vec<String>; 2]>,
    inverses: BTreeMap<String, Vec<Value>>,
}

fn read_base(path: &Path, shift: i64) -> Result<(Value, Value, Arc<Value>)> {
    store::retry_journal(|| read_checkpoint(path, shift, None))
}

fn read_checkpoint(
    path: &Path,
    shift: i64,
    actor: Option<&str>,
) -> Result<(Value, Value, Arc<Value>)> {
    let state = read_state(path, shift, actor, None, Access::Read, None)?;
    Ok((state.view, state.pins, state.base))
}

/// Inspect the verified workspace and, for a Playlist song, the actor's
/// undo/redo stacks in one SQLite read transaction so a concurrent writer
/// cannot invalidate the history read.
pub fn inspect_history(
    path: &Path,
    actor: Option<&str>,
) -> Result<(Value, Option<[Vec<String>; 2]>)> {
    let path = path.canonicalize()?;
    let state = store::retry_journal(|| {
        read_state(&path, 0, Some("agent"), Some(actor), Access::Read, None)
    })?;
    Ok((state.view, state.history))
}

fn read_state(
    path: &Path,
    shift: i64,
    actor: Option<&str>,
    history_actor: Option<Option<&str>>,
    access: Access,
    expected: Option<&str>,
) -> Result<Checkpoint> {
    let mut db = admission::open(path, access)?;
    let tx = db.transaction()?;
    let verified = admission::verify_at(&tx, shift, expected)?;
    finish_read(path, tx, verified, actor, history_actor, expected, shift)
}

fn finish_read(
    path: &Path,
    tx: Transaction<'_>,
    verified: admission::Verified,
    actor: Option<&str>,
    history_actor: Option<Option<&str>>,
    expected: Option<&str>,
    shift: i64,
) -> Result<Checkpoint> {
    let admission::Verified {
        identity: id,
        last,
        origin: base,
        score,
        pins,
        position,
        end,
    } = verified;
    let head = format!("{id}.{last}");
    let token = expected.unwrap_or(&head);
    let actions = if token == head {
        reversal::describe(&tx, &score, actor, shift)?
    } else {
        None
    };
    let history = match history_actor {
        Some(owner) if score.get("playlist").is_some() => {
            Some(reversal::stacks(&tx, &id, last, owner)?)
        }
        _ => None,
    };
    drop(tx);
    let root = root(path)?;
    let originals = check_files(&base["project"], &root, &pins)?;
    let mut v = if score == base["score"] {
        let mut v = json!({});
        for (key, value) in object(&base)? {
            if key != "score" {
                v[key] = value.clone();
            }
        }
        v["score"] = score;
        v
    } else {
        revision::arranged_view(&base, score, &root, &pins, &originals)?
    };
    revision::check_pact(&v["project"], &root, &v["files"])?;
    v["token"] = json!(token);
    v["schema"] = json!(store::SCHEMA);
    if token == head {
        v["can_undo"] = json!(position > 0);
        v["can_redo"] = json!(position < end);
        reversal::availability(&mut v, &actions);
    }
    Ok(Checkpoint {
        view: v,
        pins,
        base,
        history,
        inverses: actions.into_iter().flatten().flatten().collect(),
    })
}
pub(crate) fn load(
    path: &Path,
    tx: Transaction<'_>,
    verified: admission::Verified,
) -> Result<Value> {
    let path = path.canonicalize()?;
    if verified.last == 0 {
        drop(tx);
        let root = root(&path)?;
        let base = &verified.origin;
        check_files(&base["project"], &root, &verified.pins)?;
        revision::check_pact(&base["project"], &root, &base["files"])?;
        return layout::playback(base, &root, &base["project"], verified.score);
    }
    let Checkpoint {
        view: mut v, base, ..
    } = finish_read(&path, tx, verified, None, None, None, 0)?;
    import(&mut v, &root(&path)?)?;
    v["floor"] = json!(crate::length::floor(&base["project"])?);
    Ok(v)
}
fn archive(tx: &Transaction, root: &Path, files: &Value) -> Result<()> {
    for (name, hash) in object(files)? {
        let hash = hash.as_str().context("hash")?;
        let saved: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM evidence WHERE digest=?)",
            [hash],
            |r| r.get(0),
        )?;
        ensure!(
            evidence::verify((!saved).then_some(tx), root, name, hash, &mut [0; 65536])?,
            "workspace input changed: {name}"
        );
        tx.execute(
            "INSERT INTO files VALUES(?,?) ON CONFLICT(name) DO NOTHING",
            params![name, hash],
        )?;
        ensure!(
            tx.query_row("SELECT digest FROM files WHERE name=?", [name], |r| r
                .get::<_, String>(0))?
                == hash,
            "cannot replace pinned asset {name}"
        );
    }
    Ok(())
}
fn staged_file(dir: &Path, shared: bool) -> Result<NamedTempFile> {
    if shared {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            return Ok(tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o666))
                .tempfile_in(dir)?);
        }
    }
    Ok(NamedTempFile::new_in(dir)?)
}
/// Reserve the whole SQLite name, including orphaned recovery data.
/// Use link metadata so a dangling link is also an occupied destination.
pub fn vacant_workspace(path: &Path) -> Result<()> {
    graph::editable(path)?;
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::symlink_metadata(&name) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(_) => bail!("Workspace or recovery files already exist. Choose a new name."),
        }
    }
    Ok(())
}
/// Refuse to replace a workspace beside SQLite's recovery files. A rollback
/// journal or WAL left by another writer or a crash would otherwise apply
/// to the new file when it next opens.
fn no_sidecars(path: &Path) -> Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        ensure!(
            matches!(std::fs::symlink_metadata(&sidecar), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "Unexpected {suffix} file beside workspace destination"
        );
    }
    Ok(())
}
fn new_workspace(path: &Path, v: &Value, shared: bool) -> Result<Value> {
    vacant_workspace(path)?;
    let dir = root(path)?;
    let staged = staged_file(&dir, shared)?;
    let mut db = open_database(staged.path(), Access::Write)?;
    let tx = db.transaction()?;
    tx.execute_batch(admission::TABLES)?;
    tx.pragma_update(None, "application_id", store::APP_ID)?;
    tx.pragma_update(None, "user_version", store::VERSION)?;
    tx.execute(
        "INSERT INTO workspace VALUES(?,?,?,0)",
        params![
            uuid::Uuid::new_v4().simple().to_string(),
            v["project"].to_string(),
            v["files"].to_string(),
        ],
    )?;
    tx.execute(
        "INSERT INTO history VALUES(0,0,?)",
        [v["score"].to_string()],
    )?;
    archive(&tx, &dir, &v["files"])?;
    tx.commit()?;
    drop(db);
    vacant_workspace(path)?;
    staged.persist_noclobber(path)?;
    Ok(read(path, 0)?.0)
}

/// All immutable input names, including inactive history retained for undo.
pub fn retained_inputs(path: &Path) -> Result<Vec<String>> {
    let mut db = admission::open(path, Access::Read)?;
    let tx = db.transaction()?;
    Ok(object(&evidence::pins(&tx)?)?.keys().cloned().collect())
}

/// Hold this guard from the first visible import through publication or
/// rollback. Save As can adopt identical files, even for a different song.
/// While holding it, only *try* the song reservation (see reserve below):
/// an overwrite may already own that reservation and be waiting here.
pub fn reserve_import(path: &Path) -> Result<std::fs::File> {
    let dir = root(path)?;
    let guard = asset_lock::acquire(&dir)?;
    ensure!(root(path)? == dir, "Song folder changed. Try again.");
    Ok(guard)
}

/// Serialize SQLite writers with replacement of the database at this name.
/// Lock a stable sibling, never the inode that is about to be replaced.
/// Leave it in place: unlinking after unlock can split Unix waiters across
/// two inodes. Closing the handle (including process exit) releases the lock.
pub(crate) fn reserve(path: &Path) -> Result<std::fs::File> {
    let mut name = path.as_os_str().to_owned();
    name.push(".saving");
    if let Ok(meta) = std::fs::symlink_metadata(&name) {
        ensure!(
            meta.is_file() && meta.len() == 0,
            "Invalid song reservation file"
        );
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let file = options.open(name)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!(ConcurrentEdit(
                "Song is being saved. Try again or use Save As."
            ))
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    Ok(file)
}

/// A writer advanced the song or still holds its reservation. Only a caller
/// able to check an edit against the new song can safely retry it.
#[derive(Debug)]
pub struct ConcurrentEdit(&'static str);

impl ConcurrentEdit {
    const STALE: Self = Self("stale workspace token");
}

impl std::fmt::Display for ConcurrentEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ConcurrentEdit {}

fn exact(v: &Value, r: &Value) -> Result<()> {
    ensure!(v["token"] == string(r, "expected")?, ConcurrentEdit::STALE);
    Ok(())
}
struct Journal<'a> {
    edits: &'a [Value],
    new_files: &'a Value,
    shift: i64,
    inverse: Option<&'a [Value]>,
    compact: bool,
    separate_cursor: bool,
    before_write: Option<&'a mut dyn FnMut()>,
    writer: Option<&'a mut editor::LiveWriter>,
}

fn save(
    path: &Path,
    r: &Value,
    v: Value,
    journal: Journal<'_>,
    previous: Option<[u8; 32]>,
) -> Result<(Value, Option<[u8; 32]>)> {
    let Journal {
        edits,
        new_files,
        shift,
        inverse,
        compact,
        separate_cursor,
        before_write,
        writer,
    } = journal;
    let actor = string(r, "actor")?;
    let dir = root(path)?;
    if compact && v["external_nodes"].as_array().is_some_and(Vec::is_empty) {
        revision::check_active_files(&dir, &v["files"])?;
    } else {
        check_files(&v["project"], &dir, &v["files"])?;
    }
    let _reservation = reserve(&path.canonicalize()?)?;
    let mut local;
    let mut uncached = None;
    let (db, cache) = if let Some(live) = writer {
        (&mut live.db, &mut live.verified)
    } else {
        local = admission::open(path, Access::Write)?;
        (&mut local, &mut uncached)
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (id, seq) = store::head(&tx)?;
    ensure!(
        format!("{id}.{seq}") == r["expected"],
        ConcurrentEdit::STALE
    );
    let (mut pos, checkpoint, base_size) = if let Some(previous) = previous {
        let append = compact
            && shift == 0
            && r.get("gesture").is_none()
            && new_files.as_object().is_some_and(serde_json::Map::is_empty);
        let (checkpoint, pos, base_size) =
            editor::WriteStamp::verify(&tx, previous, seq, append, cache)?;
        (pos, Some(checkpoint), base_size)
    } else {
        (admission::verify(&tx, 0)?.position, None, 0)
    };
    let operation = r
        .get("operation_id")
        .map(|_| string(r, "operation_id"))
        .transpose()?;
    if let Some(id) = operation {
        ensure!(
            v["score"].get("playlist").is_some()
                && uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id),
            "Expected a Playlist operation UUID"
        );
        ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE id=?)",
                [id],
                |row| row.get::<_, bool>(0)
            )?,
            "This operation was already committed"
        );
    }
    if shift == 0 && edits.is_empty() {
        let mut unchanged = v;
        unchanged["changed"] = json!(false);
        unchanged["edit_token"] = Value::Null;
        return Ok((unchanged, None));
    }
    if shift != 0 && r["global"] != true && r.get("checked").is_none() {
        let prior = if shift < 0 { "edit" } else { "undo" };
        let own: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM changes WHERE sequence=? AND actor=? AND action=?)",
            params![seq, actor, prior],
            |row| row.get(0),
        )?;
        ensure!(own,"global {} may move another editor's work; inspect offset {shift} and pass checked, or explicitly request global:true",string(r,"op")?);
    }
    let gesture = if r["op"] == "edit" && r.get("gesture").is_some() {
        Some(string(r, "gesture")?)
    } else {
        None
    };
    if let Some(ready) = before_write {
        ready();
    }
    let action = if shift == 0 {
        let checkpoint = if v["score"].get("playlist").is_some() {
            serde_json::to_string(edits)?
        } else {
            v["score"].to_string()
        };
        tx.execute("DELETE FROM history WHERE position>?", [pos])?;
        let extend =
            if let Some(label) = gesture {
                pos>0 && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM changes c WHERE c.sequence=? AND c.action='edit'
                 AND c.actor=? AND c.gesture=? AND NOT EXISTS
                 (SELECT 1 FROM operations o WHERE o.sequence=c.sequence))",
                params![seq,actor,label], |row|row.get::<_,bool>(0))?
            } else {
                false
            };
        if extend {
            ensure!(
                tx.execute(
                    "UPDATE history SET sequence=?, score=? WHERE position=?",
                    params![seq + 1, checkpoint, pos]
                )? == 1,
                "missing gesture checkpoint"
            );
        } else {
            pos += 1;
            tx.execute(
                "INSERT INTO history VALUES(?,?,?)",
                params![pos, seq + 1, checkpoint],
            )?;
        }
        "edit"
    } else {
        pos += shift;
        if shift > 0 {
            "redo"
        } else {
            "undo"
        }
    };
    archive(&tx, &root(path)?, new_files)?;
    cursor::advance(&tx, pos, separate_cursor && base_size >= cursor::MIN_BYTES)?;
    ensure!(
        tx.execute(
            "INSERT INTO changes VALUES(?,?,?,?,?)",
            params![
                seq + 1,
                action,
                actor,
                gesture,
                serde_json::to_string(edits)?
            ]
        )? == 1,
        "change rejected"
    );
    let mut result = v;
    if let Some(inverse) = inverse {
        reversal::record(&tx, seq + 1, inverse)?;
        if r["op"] == "revert" && result["score"].get("playlist").is_some() {
            reversal::link(&tx, seq + 1, string(r, "target")?)?;
        }
        result["reversible"] = json!(true);
    }
    if let Some(id) = operation {
        let action = string(r, "op")?;
        let target = r["target"].as_str().unwrap_or(id);
        ensure!(
            tx.execute(
                "INSERT INTO operations(id,sequence,actor,action,target,edits,inverse)
                 SELECT ?,c.sequence,c.actor,?,?,c.edits,i.inverse FROM changes c
                 JOIN sound_inverses i USING(sequence) WHERE c.sequence=?",
                params![id, action, target, seq + 1],
            )? == 1,
            "Could not verify the edit receipt"
        );
        result["operation_id"] = json!(id);
    }
    result["token"] = json!(format!("{id}.{}", seq + 1));
    result["edit_token"] = result["token"].clone();
    result["changed"] = json!(true);
    result["schema"] = json!(store::SCHEMA);
    result["can_undo"] = json!(pos > 0);
    result["can_redo"] = json!(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE position>?)",
        [pos],
        |row| row.get::<_, bool>(0)
    )?);
    if !compact {
        let actions = reversal::describe(&tx, &result["score"], Some(actor), 0)?;
        reversal::availability(&mut result, &actions);
    }
    if checkpoint.is_none() {
        cursor::check_triggers(&tx)?;
    }
    let stamp = checkpoint
        .map(|checkpoint| checkpoint.finish(&tx, pos))
        .transpose()?;
    if let (true, Some(previous), Some(stamp), Some(operation)) =
        (compact, previous, stamp, operation)
    {
        store::commit_delta(
            tx,
            path,
            string(&result, "token")?,
            operation,
            edits,
            (previous, stamp),
            crate::playlist::lanes_switched(&result["score"]),
        )?;
    } else {
        tx.commit()?;
    }
    Ok((result, stamp))
}

fn check_timing(request: &Value, before: &Value, after: &Value) -> Result<()> {
    if request["keep_timing"] != true {
        return Ok(());
    }
    fn linked_tempo(score: &Value) -> Option<(&str, &Value, &Value)> {
        score["playlist"]["curves"]
            .as_object()?
            .iter()
            .find_map(|(id, curve)| {
                curve["targets"]
                    .get("backing/tempo")
                    .map(|_| (id.as_str(), &curve["lane"], &curve["unplaced"]))
            })
    }
    ensure!(
        ["/tempo", "/meter", "/playlist/swing", "/playlist/automation/backing/tempo"]
            .iter()
            .all(|path| crate::score::same(before.pointer(path), after.pointer(path)))
            && linked_tempo(before) == linked_tempo(after)
            && (!(crate::playlist::lanes_switched(before) || crate::playlist::lanes_switched(after))
                || crate::time::automated_tempo(before)? == crate::time::automated_tempo(after)?),
        "Song timing is locked for this request. Keep tempo, meter and main swing unchanged. Adjust notes or the instrument's swing_mix instead."
    );
    Ok(())
}

#[test]
fn timing_lock_protects_tempo_clips_from_lane_changes() -> Result<()> {
    let request = json!({"keep_timing":true});
    let current = json!({"tempo":[[0,120]],"tracks":{"backing":{}},
    "playlist":{"automation":{"backing":{"tempo":{"mode":"step","clips":[
        {"id":"1","tick":0,"length":960,"row":2,"source":{"points":[[0,200]]}}
    ]}}}}});
    let mut after = current.clone();
    after["playlist"]["rows"] = json!({"1":{"mute":true}});
    check_timing(&request, &current, &after)?;
    for rows in [json!({"2":{"mute":true}}), json!({"1":{"solo":true}})] {
        after["playlist"]["rows"] = rows;
        let error = check_timing(&request, &current, &after).unwrap_err();
        assert!(error.to_string().contains("Song timing is locked"));
    }
    Ok(())
}

#[test]
fn picker_projection_cleans_stale_cards_and_replays_an_explicit_empty_map() -> Result<()> {
    let edit = [json!({"path":["playlist","picker","audio:t"],"value":2})];
    for old in [json!({}), json!({"midi:gone":7})] {
        let score = json!({"playlist":{"picker":old},"tracks":{"t":{"kind":"audio"}}});
        for edits in [
            edit.as_slice(),
            &[json!({"path":["playlist","rows","3"],"value":{"name":"Verse"}})],
        ] {
            let next = project_edits(&score, edits)?;
            let mut replay = score.clone();
            apply(&mut replay, &difference(&score, &next))?;
            assert_eq!(replay, next);
            apply(&mut replay, &difference(&next, &score))?;
            assert_eq!(replay, score);
        }
        let (picker, undo) = project_picker(&score, &edit)?;
        assert_eq!(picker, json!({"audio:t":2}));
        let mut after = project_edits(&score, &edit)?;
        apply(&mut after, &undo)?;
        assert_eq!(after, score);
    }
    Ok(())
}

#[test]
fn timing_lock_protects_unplaced_tempo_points_but_allows_other_links() {
    let request = json!({"keep_timing":true});
    let mut score = json!({"playlist":{"curves":{"1":{
        "targets":{"backing/tempo":{}}, "lane":{"points":[]}, "unplaced":{"points":[[0,0.5]]}
    }}}});
    let current = score.clone();
    score["playlist"]["curves"]["1"]["targets"]["piano/gain"] = json!({});
    assert!(check_timing(&request, &current, &score).is_ok());
    score["playlist"]["curves"]["1"]["unplaced"]["points"][0][1] = json!(0.8);
    assert!(check_timing(&request, &current, &score).is_err());
}

fn change(
    path: &Path,
    r: &Value,
    registry: Registry,
    op: &str,
    editor: Option<&ProjectEditor>,
) -> Result<Value> {
    let reversing = matches!(op, "preview_revert" | "revert");
    if op == "revert" {
        ensure!(
            valid_hash(&r["checked"]),
            "{op} requires checked from preview"
        );
    }
    let shift = match op {
        "undo" => -1,
        "redo" => 1,
        _ => 0,
    };
    if shift != 0 {
        ensure!(
            r.get("target").is_none(),
            "global {op} does not accept target; use preview_revert and revert for a receipt"
        );
        ensure!(
            r.get("global").is_none_or(|value| value == true),
            "global {op} requires global:true if supplied"
        );
    } else if !reversing {
        ensure!(
            r.get("target").is_none(),
            "unexpected target; use preview_revert and revert for a receipt"
        );
    }
    let live = editor
        .filter(|_| op == "edit")
        .and_then(|editor| editor.revision(path, r).map(|v| (editor, v)));
    let (mut v, mut pins, base) = if let Some((_, live)) = &live {
        (live.view.clone(), live.pins.clone(), live.base.clone())
    } else {
        let (v, pins, base) = read_checkpoint(path, shift, r["actor"].as_str())?;
        (Arc::new(v), pins, base)
    };
    exact(&v, r)?;
    let mut detached = Vec::new();
    let mut edits = vec![];
    let mut inverse = None;
    let mut compiled = None;
    let mut added = json!({});
    let dir = root(path)?;
    if shift == 0 {
        if reversing {
            ensure!(
                object(r)?.keys().all(|k| matches!(
                    k.as_str(),
                    "op" | "expected"
                        | "target"
                        | "actor"
                        | "checked"
                        | "playable"
                        | "gesture"
                        | "keep_timing"
                        | "operation_id"
                )),
                "revert accepts only a receipt, not extra edits"
            );
            edits = reversal::load(path, r, &v["score"])?;
        }
        if let Some(list) = r.get("edits") {
            edits.extend_from_slice(list.as_array().context("edits must be a list")?);
        }
        ensure!(!edits.is_empty(), "missing edits");
        let raw = if reversing {
            let mut original = v["score"].clone();
            apply(&mut original, &edits)?;
            original
        } else {
            apply_edits(&v["score"], &edits)?
        };
        ensure!(
            reversing || v["score"].get("playlist").is_none() || raw.get("playlist").is_some(),
            "Keep the Playlist. Remove individual clips or tracks instead."
        );
        if raw.get("playlist").is_some() {
            let mut connected = BTreeSet::new();
            for (_, track) in rows(&raw, "tracks")? {
                connected.extend(names(track, "effects")?);
            }
            for (id, spec) in rows(&raw, "effects")? {
                if spec["op"] == "patch"
                    && !connected.contains(id.as_str())
                    && *spec != v["score"]["effects"][id]
                {
                    detached.push(id.clone());
                }
            }
        }
        let p = if raw == base["score"] {
            base["project"].clone()
        } else {
            let (project, score) = crate::arrange::recompile(&base, &raw)?;
            compiled = Some(score);
            project
        };
        for (name, hash) in rows(r, "files")? {
            ensure!(
                valid_hash(hash) && graph::files(&p).contains(name.as_str()),
                "invalid or unused asset pin"
            );
            if let Some(old) = pins.get(name) {
                ensure!(old == hash, "cannot replace pinned asset {name}");
            } else {
                pins[name] = hash.clone();
            }
            if v["files"].get(name).is_none() {
                added[name] = hash.clone();
            }
        }
        let files = check_files(&p, &dir, &pins)?;
        revision::check_pact(&p, &dir, &files)?;
        if !reversing {
            revision::check_pact_edits(&v["score"], &raw, &dir, &files)?;
        }
        let mut next = view(p, files)?;
        check_timing(r, &v["score"], &next["score"])?;
        edits = difference(&v["score"], &next["score"]);
        if reversing || raw.get("playlist").is_some() || reversal::controls(&edits, &raw) {
            inverse = Some(difference(&next["score"], &v["score"]));
        }
        for k in ["token", "schema", "can_undo", "can_redo"] {
            next[k] = v[k].clone();
        }
        if !edits.is_empty() {
            v = Arc::new(next);
        }
    } else {
        let (prior, _) = read(path, 0)?;
        exact(&prior, r)?;
        check_timing(r, &prior["score"], &v["score"])?;
        edits = difference(&prior["score"], &v["score"]);
    }
    if let Some(checked) = r.get("checked") {
        ensure!(checked == &v["digest"], "checked proposal changed");
    }
    let audition = op == "revert" || r["playable"] == true;
    let prepare = r["prepare"] == true;
    let mut score = layout::checked(&v, &dir, compiled)?;
    score.floor = crate::length::floor(&base["project"])?;
    for id in detached {
        crate::audio::patch(&score.raw["effects"][&id], &score)
            .with_context(|| format!("effect {id}"))?;
    }
    if prepare && !audition {
        playback::prepare(&score, &dir, registry.clone())?;
    }
    if op == "preview_revert" {
        let mut v = Arc::unwrap_or_clone(v);
        v["target"] = r["target"].clone();
        return Ok(v);
    }
    if audition {
        listen(
            path,
            &v,
            registry,
            v["frames"].as_u64().context("frames")?,
            |_, _| Ok(()),
        )?;
    }
    let previous = live.as_ref().map(|(_, revision)| revision.stamp);
    let (result, stamp) = save(
        path,
        r,
        Arc::unwrap_or_clone(v),
        Journal {
            edits: &edits,
            new_files: &added,
            shift,
            inverse: inverse.as_deref(),
            compact: false,
            separate_cursor: false,
            before_write: None,
            writer: None,
        },
        previous,
    )?;
    if let (Some((editor, revision)), Some(stamp)) = (live, stamp) {
        editor.advance(revision, &result, pins, stamp, inverse);
    }
    if result["changed"] == true {
        store::publish(path, &result, &edits, score, previous.zip(stamp));
    }
    Ok(result)
}
/// JSON API shared by the headless agent command and Rust hosts.
pub fn project(path: &Path, request: Value) -> Result<Value> {
    project_with_registry(path, request, Registry::default())
}

pub fn project_with_registry(path: &Path, r: Value, registry: Registry) -> Result<Value> {
    project_in(path, r, registry, None)
}

fn project_in(
    path: &Path,
    r: Value,
    registry: Registry,
    editor: Option<&ProjectEditor>,
) -> Result<Value> {
    let op = string(&r, "op")?;
    if let Some(out) = r["out"].as_str() {
        graph::editable(Path::new(out))?;
    }
    let out = || string(&r, "out").map(Path::new);
    let shared = r
        .get("shared")
        .map_or(Ok(false), |s| s.as_bool().context("shared flag"))?;
    match op {
        "describe" => {
            return Ok(
                json!({"workspace_schema":store::SCHEMA,"graph_format":"philoop.graph/1","operations":[
                    "create","inspect","listen","route","changes","recover","edit","undo","redo","preview_revert","revert",
                    "export","span","beat_frame","arrange","calibrate","passes","punch","import_notes","note_events","read_midi","import_midi","export_midi","capture","performance_project","monitor_project","backing_slices","compare_phrases","analyze","analyze_wav","compare_wav","apply_edits","retime","preview","render","prepare_mix","mix_graph","mix_route","mix_sync","play_graph","token"],
                    "receipt":["preview_revert","revert"],
                    "transport":{"jump":["play","seek"],"requires":["epoch"],"start":"at once, like a DAW: effects start fresh and instruments strike the notes that sound there","jump_history":"a playing mix rings on, as at the loop point"},
                    "commands":help::commands(),
                    "bank":{"max_stereo_pairs":128,"includes_backing":true,"order":"sorted track IDs","frames_per_block":1024},
                    "tools":{"read_midi":["rate"],"import_midi":["rate","instrument"],"note_events":["score","rate","frames","instrument"],"calibrate":["reference","recorded","windows","max_lag"],"passes":["report","take","region"],"punch":["report","take","region","visit"],"preview":["expected","region","targets"],"compare_phrases":["clips","target","match"],"capture":["plan"],"prepare_mix":["expected","out"]},
                    "score_example":{"tracks":{"lead":{"instruments":["loop"]}},"instruments":{"loop":{"op":"sample","files":{"audio":"loop.wav"},"params":{"gain":1}}}},
                    "cas":"expected","edit":{"path":["instruments","loop","params","gain"],"value":0.5},"manual_block":128}),
            )
        }
        "calibrate"
        | "passes"
        | "punch"
        | "import_notes"
        | "note_events"
        | "read_midi"
        | "import_midi"
        | "export_midi"
        | "capture"
        | "performance_project"
        | "monitor_project"
        | "backing_slices"
        | "compare_phrases"
        | "analyze"
        | "analyze_wav"
        | "compare_wav" => return crate::tools::tool(op, path, &r),
        "apply_edits" => return apply_edits(&r["score"], r["edits"].as_array().context("edits")?),
        "retime" => {
            return crate::time::Clock::new(
                r["rate"].as_u64().context("rate")?.try_into()?,
                r["frames"].as_u64().context("frames")?,
                &r["score"],
            )?
            .retime(
                &r["score"],
                &r["interval"],
                serde_json::from_value(r["new_span"].clone())?,
            )
        }
        "preview" | "render" | "prepare_mix" | "play_graph" | "mix_route" | "mix_sync" => {
            return preview::request(path, &r, registry)
        }
        "mix_graph" => return mix_graph(&r["controls"]),
        "token" => return history_request(&path.canonicalize()?, &r),
        "route" => {
            let clock = crate::time::Clock::new(
                r["rate"].as_u64().context("rate")?.try_into()?,
                r["frames"].as_u64().context("frames")?,
                &r["score"],
            )?;
            let visits = r["visits"]
                .as_array()
                .filter(|l| (1..=65536).contains(&l.len()))
                .context("visit count")?;
            return Ok(json!(visits
                .iter()
                .map(|x| clock.span(&r["score"], x))
                .collect::<Result<Vec<_>>>()?));
        }
        "span" => {
            return Ok(json!(crate::span(
                &r["score"],
                r["rate"].as_u64().context("rate")?.try_into()?,
                r["frames"].as_u64().context("frames")?,
                &r["interval"]
            )?))
        }
        "beat_frame" => {
            return Ok(json!(crate::beat_frame(
                &r["score"],
                r["rate"].as_u64().context("rate")?.try_into()?,
                &r["beat"]
            )?))
        }
        "arrange" => {
            ensure!(
                r["project"]["metadata"].get("philoop").is_none(),
                "open the sealed revision first"
            );
            return arrange(&r["project"], &r["score"]);
        }
        "create" => {
            ensure!(
                r.get("frames").is_none(),
                "A song has no fixed length. It ends after its last note or clip."
            );
            let p = if r.get("project").is_some() && r.get("score") == Some(&Value::Null) {
                let base = r["project"].clone();
                ensure!(
                    base["metadata"].get("philoop").is_none(),
                    "open the sealed revision first"
                );
                ensure!(
                    base["metadata"].get("arrangement").is_none(),
                    "project already has an arrangement"
                );
                crate::arrange::validate(&base)?;
                base
            } else {
                let base = r.get("project").cloned().unwrap_or_else(|| {
                    json!({
                        "format":"philoop.graph/1","rate":r.get("rate").unwrap_or(&json!(48000)),
                        "frames":1,"output":"silence",
                        "nodes":{"silence":{"op":"patch","graph":{
                            "nodes":{"zero":{"op":"control","value":0}},
                            "outputs":["zero","zero"]
                        }}}
                    })
                });
                ensure!(
                    base["metadata"].get("philoop").is_none(),
                    "open the sealed revision first"
                );
                let mut score = r
                    .get("score")
                    .or_else(|| base["metadata"]["arrangement"].get("score"))
                    .cloned()
                    .unwrap_or(json!({}));
                if object(&score)?.is_empty() {
                    score = json!({"tracks":{},"instruments":{},"effects":{},"notes":{},"regions":{},"takes":{},"clips":{}});
                }
                arrange(&base, &score)?
            };
            let dir = root(path)?;
            let files = check_files(&p, &dir, &r["files"])?;
            revision::check_pact(&p, &dir, &files)?;
            let v = view(p, files)?;
            layout::checked(&v, &dir, None)?;
            if r["playable"] == true {
                listen(
                    path,
                    &v,
                    registry,
                    v["frames"].as_u64().context("frames")?,
                    |_, _| Ok(()),
                )?;
            }
            return new_workspace(path, &v, shared);
        }
        _ => {}
    }
    let path = path.canonicalize()?;
    if matches!(op, "undo" | "redo") {
        let (current, _) = read(&path, 0)?;
        exact(&current, &r)?;
        if current["score"].get("playlist").is_some() {
            ensure!(
                r.get("global").is_none() && r.get("target").is_none(),
                "Use revert for a specific receipt"
            );
            let history = edit_history(&path, string(&r, "expected")?, Some(string(&r, "actor")?))?;
            let target = history[usize::from(op == "redo")]
                .last()
                .with_context(|| format!("Nothing to {op}"))?;
            let mut request = r.clone();
            request["op"] = json!("revert");
            request["target"] = json!(target);
            let mut result = change(&path, &request, registry, "revert", editor)?;
            result["target"] = json!(target);
            return Ok(result);
        }
    }
    if matches!(op, "edit" | "undo" | "redo" | "preview_revert" | "revert") {
        return change(&path, &r, registry, op, editor);
    }
    if matches!(op, "changes" | "recover") {
        return history_request(&path, &r);
    }
    ensure!(
        r.get("offset").is_none(),
        "revision offset inspection is not supported"
    );
    let (v, _, _) = read_checkpoint(&path, 0, r["actor"].as_str())?;
    if op == "inspect" && r.get("expected").is_none() {
        return Ok(v);
    }
    exact(&v, &r)?;
    match op {
        "inspect" => Ok(v),
        "listen" => {
            let start = r["start"].as_u64().context("start")?;
            let stop = r["stop"].as_u64().context("stop")?;
            ensure!(
                start < stop && stop - start <= 1_000_000,
                "listen requires 1..1000000 frames"
            );
            let audio = render(&path, string(&r, "expected")?, start, stop, registry)?;
            Ok(json!({"token":v["token"],"rate":v["rate"],"start":start,"stop":stop,"audio":audio}))
        }
        "export" => playback::export(
            &path,
            &v,
            out()?,
            registry,
            None,
            preview::range(&v, &r)?,
            crate::length::Tail::parse(r.get("tail"))?,
        ),
        _ => bail!("unknown operation {op}"),
    }
}

fn history_request(path: &Path, r: &Value) -> Result<Value> {
    let mut db = connect(path, false)?;
    let tx = db.transaction()?;
    let (id, last) = store::head(&tx)?;
    let token = format!("{id}.{last}");
    if r["op"] == "token" {
        return Ok(json!({"token":token}));
    }
    if r["op"] == "changes" {
        if let Some(expected) = r.get("expected") {
            ensure!(expected == &token, ConcurrentEdit::STALE);
        }
        let since = string(r, "since")?
            .strip_prefix(&format!("{id}."))
            .context("different workspace")?
            .parse::<u64>()?;
        ensure!(since <= last, "future token");
        let mut stmt = tx.prepare(
            "SELECT c.sequence,c.action,c.actor,c.gesture,c.edits,o.id,r.target
             FROM changes c LEFT JOIN operations o USING(sequence)
             LEFT JOIN playlist_reversals r USING(sequence)
             WHERE c.sequence>? ORDER BY c.sequence LIMIT 100",
        )?;
        let mut rows = stmt.query([since])?;
        let mut changes = vec![];
        let mut position = since;
        while let Some(row) = rows.next()? {
            position += 1;
            ensure!(row.get::<_, u64>(0)? == position, "history gap");
            let edits: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
            let mut change = json!({"sequence":position,"action":row.get::<_,String>(1)?,"actor":row.get::<_,String>(2)?,"gesture":row.get::<_,Option<String>>(3)?,"edits":edits});
            if let Some(operation) = row.get::<_, Option<String>>(5)? {
                change["operation_id"] = json!(operation);
            }
            if let Some(target) = row.get::<_, Option<u64>>(6)? {
                change["reverses"] = json!(format!("{id}.{target}"));
            }
            changes.push(change);
        }
        ensure!(position == last || changes.len() == 100, "missing history");
        return Ok(json!({"token":token,"next":format!("{id}.{position}"),"changes":changes}));
    }
    ensure!(r["expected"] == token, "stale workspace token");
    let name = string(r, "name")?;
    let dest = Path::new(string(r, "out")?);
    vacant_workspace(dest)?;
    let digest: String = tx.query_row("SELECT digest FROM files WHERE name=?", [name], |row| {
        row.get(0)
    })?;
    let mut file = NamedTempFile::new_in(root(dest)?)?;
    let mut query = tx.prepare("SELECT part,data FROM evidence WHERE digest=? ORDER BY part")?;
    let mut rows = query.query([&digest])?;
    let mut pos = 0;
    while let Some(row) = rows.next()? {
        ensure!(row.get::<_, i64>(0)? == pos, "archive gap");
        file.write_all(row.get_ref(1)?.as_blob()?)?;
        pos += 1;
    }
    file.flush()?;
    ensure!(
        pos > 0 && philoop_engine::batch::sha(file.path())? == digest,
        "missing or corrupt archive"
    );
    vacant_workspace(dest)?;
    file.persist_noclobber(dest)?;
    Ok(json!({"sha256":digest,"token":token}))
}
