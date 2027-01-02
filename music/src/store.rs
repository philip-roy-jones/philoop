mod publication;
#[cfg(test)]
pub(crate) use publication::checked_timing;
pub(crate) use publication::{commit_delta, preview_timing, publish};
use publication::{Committed, Subscription};

use crate::{score::Score, workspace::Access};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    sync::Arc,
    thread,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct Group {
    pub id: String,
    pub edits: Vec<Value>,
    pub inverse: Vec<Value>,
    pub sequence: u64,
    pub changes_solo: bool,
}
#[derive(Default)]
pub struct History {
    fence: u64,
    touched: BTreeMap<(String, String), u64>,
    solo: u64,
    soloed: BTreeSet<String>,
    pub seen: BTreeSet<String>,
    pub undo: Vec<Group>,
    pub redo: Vec<Group>,
}
fn soloed(tracks: &Value) -> BTreeSet<String> {
    tracks
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, row)| row["solo"] == true)
        .map(|(key, _)| key.clone())
        .collect()
}
impl History {
    fn apply_solos(&mut self, edits: &[Value]) -> bool {
        let mut before = BTreeMap::new();
        for e in edits {
            let p = &e["path"];
            if p[0] != "tracks" {
                continue;
            }
            let Some(key) = p[1].as_str() else {
                self.soloed = soloed(&e["value"]);
                continue;
            };
            let enabled = if p.get(2).is_none() {
                e["value"]["solo"] == true
            } else if p[2] == "solo" {
                e["value"] == true
            } else {
                continue;
            };
            before
                .entry(key)
                .or_insert_with(|| self.soloed.contains(key));
            if enabled {
                self.soloed.insert(key.into());
            } else {
                self.soloed.remove(key);
            }
        }
        before
            .into_iter()
            .any(|(key, old)| self.soloed.contains(key) != old)
    }
    pub fn availability(&self) -> (bool, bool) {
        (
            self.undo.last().is_some_and(|g| self.eligible(g)),
            self.redo.last().is_some_and(|g| self.eligible(g)),
        )
    }
    pub fn observe(&mut self, edits: &[Value], seq: u64) {
        if self.apply_solos(edits) {
            self.solo = seq;
        }
        for e in edits {
            if !crate::score::supported(e) && !crate::score::visual(e) {
                self.fence = seq;
                continue;
            }
            let p = &e["path"];
            self.touched.insert(
                (p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into()),
                seq,
            );
        }
    }
    pub fn eligible(&self, g: &Group) -> bool {
        self.fence < g.sequence
            && (!g.changes_solo || self.solo < g.sequence)
            && g.edits.iter().all(|edit| {
                let p = &edit["path"];
                self.touched
                    .get(&(p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into()))
                    .is_none_or(|seq| *seq < g.sequence)
            })
    }
    pub fn reject(&mut self, action: &str, redo: Vec<Group>, inverse: &[Value]) {
        self.apply_solos(inverse);
        match action {
            "undo" => self.undo.push(self.redo.pop().unwrap()),
            "redo" => self.redo.push(self.undo.pop().unwrap()),
            _ => {
                self.undo.pop();
                self.redo = redo;
            }
        }
    }

    pub fn advance(&mut self, action: &str, mut group: Group) {
        group.changes_solo = self.apply_solos(if action == "undo" {
            &group.inverse
        } else {
            &group.edits
        });
        match action {
            "undo" => {
                self.undo.pop();
                self.redo.push(group)
            }
            "redo" => {
                self.redo.pop();
                self.undo.push(group)
            }
            _ => {
                self.redo.clear();
                self.undo.push(group)
            }
        }
    }
}

pub struct Request {
    pub gesture: String,
    pub generation: u64,
    pub expected: u64,
    pub id: String,
    pub action: String,
    pub group: Group,
}

enum Work {
    Write(Request),
    Reload(Option<u64>),
    Follow(Option<Committed>),
    Published,
}

pub enum Event {
    Saved(String, u64),
    External(Vec<Vec<Value>>, u64, Option<History>, Vec<String>),
    Reset(Result<Box<Score>>, u64, History, Vec<String>),
    Delta(Vec<Value>, u64, String, [u8; 32]),
    Failed(String),
    Fatal(String),
}

const BUSY_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

struct Db {
    subscription: std::sync::Weak<Subscription>,
    ready: std::collections::VecDeque<Event>,
    playlist: bool,
    silent_lanes: bool,
    routed_backing: bool,
    stamp: Option<[u8; 32]>,
    path: PathBuf,
    actor: String,
    identity: String,
    seq: u64,
    generation: u64,
    busy_wait: Duration,
}

// EXTERNAL: Readers can race rollback recovery or a peer rebuilding the WAL
//   index. Retry the read on the background worker. Never replay a write.
fn sqlite_code(e: &anyhow::Error) -> Option<i32> {
    e.downcast_ref::<rusqlite::Error>()
        .and_then(|err| err.sqlite_error())
        .map(|err| err.extended_code)
}
pub(crate) fn needs_rollback(e: &anyhow::Error) -> bool {
    sqlite_code(e) == Some(rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
}
pub(crate) fn retry_journal<T>(mut read: impl FnMut() -> Result<T>) -> Result<T> {
    for delay in [1, 2, 4, 8, 16] {
        match read() {
            Err(ref e) if sqlite_code(e) == Some(rusqlite::ffi::SQLITE_BUSY_RECOVERY) => {
                thread::sleep(Duration::from_millis(delay));
            }
            Err(ref e) if needs_rollback(e) => {
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
    read()
}

#[test]
fn retry_only_transient_journal_recovery_reads() {
    let failure = |code| {
        anyhow::Error::from(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    };
    for code in [
        rusqlite::ffi::SQLITE_READONLY_ROLLBACK,
        rusqlite::ffi::SQLITE_BUSY_RECOVERY,
    ] {
        let mut reads = 0;
        retry_journal(|| {
            reads += 1;
            if reads == 1 {
                Err(failure(code))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(reads, 2);
    }
    let mut denied = 0;
    let read: Result<()> = retry_journal(|| {
        denied += 1;
        Err(failure(rusqlite::ffi::SQLITE_READONLY))
    });
    assert!(read.is_err());
    assert_eq!(denied, 1);
}

pub(crate) const SCHEMA: &str = "philoop.workspace/1";
pub(crate) const APP_ID: u32 = u32::from_be_bytes(*b"PHLP");
pub(crate) const VERSION: u32 = 1;

pub(crate) fn journal_marker(path: &Path) -> PathBuf {
    let mut marker = path.as_os_str().to_owned();
    marker.push("-philoop-live");
    marker.into()
}

// EXTERNAL: Even a read-only SQLite connection can create WAL sidecars.
//   Inspect ordinary songs before opening them. For a marked, locked working
//   copy let SQLite check the header and schema itself. On Unix, closing a
//   second file descriptor can drop the live connection's POSIX locks.
pub(crate) fn check_header(path: &Path) -> Result<bool> {
    use std::io::Read;
    let live = journal_marker(path)
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
        && private_folder(path);
    if live {
        ensure!(
            path.symlink_metadata()?.file_type().is_file(),
            "Expected a regular workspace file"
        );
    } else {
        let mut header = [0; 100];
        let mut file = std::fs::File::open(path)?;
        file.read_exact(&mut header)?;
        ensure!(
            &header[..16] == b"SQLite format 3\0"
                && header[60..64] == VERSION.to_be_bytes()
                && header[68..72] == APP_ID.to_be_bytes()
                && header[18..20] == [1, 1],
            "Unsupported workspace or journal format. Expected {SCHEMA}"
        );
    }
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match std::fs::symlink_metadata(&sidecar) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Ok(meta) if live && meta.file_type().is_file() => (),
            _ => bail!("Unexpected {suffix} beside this workspace"),
        }
    }
    Ok(live)
}

/// A live desktop and its recovery worker both hold the exclusive session
/// lock. Check the lock from a separate handle so peer processes can follow
/// that workspace without accepting a journal beside an imported song.
pub(crate) fn private_folder(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if !dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    let lock = dir.join("session.lock");
    if !lock
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
    {
        return false;
    }
    std::fs::File::open(lock)
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

pub(crate) fn check_schema(db: &Connection, name: &str) -> Result<()> {
    let pragma =
        |key: &str| db.query_row(&format!("PRAGMA {name}.{key}"), [], |r| r.get::<_, u32>(0));
    ensure!(
        pragma("application_id")? == APP_ID && pragma("user_version")? == VERSION,
        "Expected {SCHEMA}"
    );
    crate::workspace::admission::schema(db, name)
}

pub(crate) fn head(db: &Connection) -> Result<(String, u64)> {
    check_schema(db, "main")?;
    Ok(db.query_row(
        "SELECT identity,COALESCE((SELECT MAX(sequence) FROM changes),0) FROM workspace",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn history(db: &Connection, actor: &str, last: u64) -> Result<History> {
    let mut h = History::default();
    let mut initial = db.prepare(
        "SELECT t.key FROM history h, json_each(h.score,'$.tracks') t
        WHERE h.position=0 AND json_extract(t.value,'$.solo')=1",
    )?;
    h.soloed = initial
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut query = db.prepare(
        "SELECT c.sequence,c.edits,o.action,o.id,o.target,o.inverse
         FROM changes c LEFT JOIN operations o ON c.sequence=o.sequence AND o.actor=?
         WHERE c.sequence<=? ORDER BY c.sequence",
    )?;
    let mut rows = query.query(params![actor, last])?;
    let mut expected = 0;
    while let Some(row) = rows.next()? {
        expected += 1;
        ensure!(
            row.get::<_, u64>(0)? == expected,
            "gap in workspace history"
        );
        let edits: Vec<Value> = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if let Some(action) = row.get::<_, Option<String>>(2)? {
            h.seen.insert(row.get(3)?);
            let target: String = row.get(4)?;
            let group = match action.as_str() {
                "undo" => h.undo.last().context("missing undo target")?.clone(),
                "redo" => h.redo.last().context("missing redo target")?.clone(),
                _ => Group {
                    id: row.get(3)?,
                    edits,
                    inverse: serde_json::from_str(&row.get::<_, String>(5)?)?,
                    sequence: expected,
                    changes_solo: false,
                },
            };
            ensure!(
                group.id == target && h.eligible(&group),
                "mismatched operation history"
            );
            h.advance(&action, group);
        } else {
            h.observe(&edits, expected);
        }
    }
    ensure!(expected == last, "incomplete history");
    Ok(h)
}

impl Db {
    fn new(path: &Path, actor: &str) -> Self {
        Self {
            subscription: Default::default(),
            ready: Default::default(),
            playlist: false,
            silent_lanes: false,
            routed_backing: false,
            stamp: None,
            path: path.to_owned(),
            actor: actor.to_string(),
            identity: String::new(),
            seq: 0,
            generation: 0,
            busy_wait: Duration::ZERO,
        }
    }

    fn connect(&self, access: Access) -> Result<Connection> {
        let db = crate::workspace::admission::open(&self.path, access)?;
        if access != Access::Poll {
            db.busy_timeout(BUSY_TIMEOUT)?;
        }
        Ok(db)
    }
    fn load(&mut self, access: Access) -> Result<(Value, History, Vec<String>)> {
        retry_journal(|| self.read(access))
    }

    fn read(&mut self, access: Access) -> Result<(Value, History, Vec<String>)> {
        let mut db = self.connect(access)?;
        let tx = db.transaction()?;
        if self.identity.is_empty() {
            if let Some(opened) = crate::workspace::opened_playback(&self.path, &tx)? {
                let (identity, last) = head(&tx)?;
                let history = crate::workspace::reversal::groups(
                    &tx,
                    &identity,
                    last,
                    &self.actor,
                    &opened.view["score"],
                )?;
                drop(tx);
                let stamp = opened.stamp;
                let data = opened.load()?;
                self.adopt_opened(identity, last, Some(stamp), &data);
                return Ok((data, history, Vec::new()));
            }
        }
        let verified = crate::workspace::admission::verify(&tx, 0)?;
        ensure!(
            self.identity.is_empty() || self.identity == verified.identity,
            "workspace replaced"
        );
        let identity = verified.identity.clone();
        let imported = verified.last;
        let playlist = verified.score.get("playlist").is_some();
        let stamp = playlist.then(|| crate::workspace::stamp(&tx)).transpose()?;
        let operations = if playlist && !self.identity.is_empty() {
            publication::operations(&tx, self.seq.min(imported.saturating_sub(1)), imported)?
        } else {
            Vec::new()
        };
        let h = if playlist {
            crate::workspace::reversal::groups(
                &tx,
                &identity,
                imported,
                &self.actor,
                &verified.score,
            )?
        } else if imported == 0 {
            History {
                soloed: soloed(&verified.score["tracks"]),
                ..History::default()
            }
        } else {
            history(&tx, &self.actor, imported)?
        };
        let data = crate::workspace::load(&self.path, tx, verified)?;
        self.adopt_opened(identity, imported, stamp, &data);
        Ok((data, h, operations))
    }

    fn adopt_opened(
        &mut self,
        identity: String,
        imported: u64,
        stamp: Option<[u8; 32]>,
        data: &Value,
    ) {
        self.stamp = stamp;
        self.playlist = stamp.is_some();
        self.silent_lanes = crate::playlist::lanes_switched(&data["score"]);
        self.identity = identity;
        self.seq = imported;
        let backing = &data["score"]["tracks"]["backing"];
        self.routed_backing =
            backing.get("instruments").is_some() || backing.get("effects").is_some();
    }

    fn reset(&mut self, access: Access) -> Result<Event> {
        let (data, h, operations) = self.load(access)?;
        Ok(Event::Reset(
            Score::load(data).map(Box::new),
            self.seq,
            h,
            operations,
        ))
    }

    fn write(&mut self, req: &Request) -> Result<()> {
        let _reservation = crate::workspace::reserve(&self.path.canonicalize()?)?;
        let mut db = self.connect(Access::Write)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (identity, seq) = head(&tx)?;
        ensure!(
            identity == self.identity && seq == req.expected && seq == self.seq,
            "stale workspace token"
        );
        let verified = crate::workspace::admission::verify(&tx, 0)?;
        let cursor = verified.position;
        let g = &req.group;
        let (edits, inverse) = if req.action == "undo" {
            (&g.inverse, &g.edits)
        } else {
            (&g.edits, &g.inverse)
        };
        if self.playlist && req.action != "edit" {
            let stacks =
                crate::workspace::reversal::stacks(&tx, &identity, seq, Some(&self.actor))?;
            ensure!(
                stacks[usize::from(req.action == "redo")].last() == Some(&g.id),
                "take history changed"
            );
            let checked =
                crate::workspace::reversal::resolve(&tx, &identity, seq, &g.id, &verified.score)?;
            ensure!(checked == *edits, "take inverse changed");
        }
        let encoded = serde_json::to_string(edits)?;
        tx.execute("DELETE FROM history WHERE position>?", [cursor])?;
        let position = cursor + 1;
        ensure!(
            tx.execute(
                "INSERT INTO history VALUES (?,?,?)",
                params![position, seq + 1, encoded]
            )? == 1,
            "history rejected"
        );
        crate::workspace::cursor::advance(&tx, position, false)?;
        let next = seq + 1;
        ensure!(
            tx.execute(
                "INSERT INTO changes(sequence,action,actor,gesture,edits) VALUES(?,?,?,?,?)",
                params![
                    next,
                    if self.playlist { "edit" } else { &req.action },
                    self.actor,
                    req.gesture,
                    encoded
                ]
            )? == 1,
            "change rejected"
        );
        ensure!(
            tx.execute(
                "INSERT INTO operations VALUES(?,?,?,?,?,?,?)",
                params![
                    req.id,
                    next,
                    self.actor,
                    req.action,
                    g.id,
                    encoded,
                    serde_json::to_string(inverse)?
                ]
            )? == 1,
            "receipt rejected"
        );
        if self.playlist {
            if req.action != "edit" {
                crate::workspace::reversal::link(&tx, next, &g.id)?;
            }
            crate::workspace::reversal::record(&tx, next, inverse)?;
        }
        tx.commit()?;
        self.stamp = None;
        self.seq = next;
        Ok(())
    }

    fn poll(&mut self, mut published: Option<Committed>) -> Result<Option<Event>> {
        match retry_journal(|| self.follow(&mut published)) {
            Err(e)
                if matches!(
                    sqlite_code(&e),
                    Some(rusqlite::ffi::SQLITE_BUSY | rusqlite::ffi::SQLITE_BUSY_RECOVERY)
                ) && self.busy_wait < BUSY_TIMEOUT =>
            {
                self.busy_wait += POLL_INTERVAL;
                Ok(None)
            }
            result => {
                self.busy_wait = Duration::ZERO;
                result
            }
        }
    }

    fn needs_reset(&self, edits: &[Value]) -> bool {
        edits.iter().any(|e| {
            (!crate::score::supported(e) && !crate::score::visual(e))
                || (self.silent_lanes && crate::score::changes_lane(e))
                || (self.routed_backing && e["path"][0] == "tracks" && e["path"].get(2).is_none())
        })
    }

    fn follow(&mut self, published: &mut Option<Committed>) -> Result<Option<Event>> {
        let mut db = self.connect(Access::Poll)?;
        let tx = db.transaction()?;
        let (identity, seq) = head(&tx)?;
        ensure!(
            identity == self.identity && seq >= self.seq,
            "workspace replaced"
        );
        if seq == self.seq {
            return Ok(None);
        }
        if self.playlist && self.pending_delta(seq) {
            if self.accept_deltas(&tx, seq)? {
                return Ok(self.ready.pop_front());
            }
            drop(tx);
            return self.reset(Access::Poll).map(Some);
        }
        if let Some(local) = published.take() {
            if self.playlist && seq == self.seq + 1 {
                if local.matches(&tx, &identity, seq)? {
                    return self.accept(&tx, seq, local).map(Some);
                }
                drop(tx);
                return self.reset(Access::Poll).map(Some);
            }
        }
        let mut edits = vec![];
        let mut query = tx.prepare(
            "SELECT sequence,edits,actor FROM changes WHERE sequence>? ORDER BY sequence",
        )?;
        let mut rows = query.query([self.seq])?;
        let mut expected = self.seq;
        let mut same_actor = false;
        while let Some(row) = rows.next()? {
            expected += 1;
            ensure!(row.get::<_, u64>(0)? == expected, "gap in history");
            same_actor |= row.get::<_, String>(2)? == self.actor;
            let batch: Vec<Value> = serde_json::from_str(&row.get::<_, String>(1)?)?;
            if self.needs_reset(&batch) {
                drop(rows);
                drop(query);
                drop(tx);
                return self.reset(Access::Poll).map(Some);
            }
            edits.push(batch);
        }
        ensure!(expected == seq, "incomplete history");
        let operations = publication::operations(&tx, self.seq, seq)?;
        let h = if self.playlist {
            let v = crate::workspace::admission::verify(&tx, 0)?;
            Some(crate::workspace::reversal::groups(
                &tx,
                &identity,
                seq,
                &self.actor,
                &v.score,
            )?)
        } else {
            same_actor
                .then(|| history(&tx, &self.actor, seq))
                .transpose()?
        };
        self.stamp = None;
        self.seq = seq;
        Ok(Some(Event::External(edits, seq, h, operations)))
    }
    fn run(
        &mut self,
        rx: Receiver<Work>,
        events: &mpsc::Sender<Event>,
        notify: &impl Fn(),
    ) -> Result<()> {
        let emit = |event| {
            if events.send(event).is_err() {
                return false;
            }
            notify();
            true
        };
        let mut verified = self.seq;
        loop {
            self.wait_for_commit(events);
            let next = rx.recv_timeout(POLL_INTERVAL);
            if self.resume_after_wait() {
                notify();
            }
            let work = match next {
                Ok(work) => work,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => Work::Follow(None),
            };
            let event = match work {
                Work::Published => continue,
                Work::Reload(seq) => {
                    if seq.is_some_and(|target| verified >= target) {
                        continue;
                    }
                    self.generation += 1;
                    self.reset(Access::Read)?
                }
                Work::Write(req) => {
                    if req.generation != self.generation {
                        continue;
                    }
                    match self.write(&req) {
                        Ok(()) => Event::Saved(req.id, self.seq),
                        Err(error) => {
                            self.generation += 1;
                            if !emit(Event::Failed(format!("operation {}: {error:#}", req.id))) {
                                return Ok(());
                            }
                            self.reset(Access::Read)?
                        }
                    }
                }
                Work::Follow(published) => {
                    let Some(event) = self.poll(published)? else {
                        continue;
                    };
                    self.generation += 1;
                    event
                }
            };
            self.busy_wait = Duration::ZERO;
            if matches!(event, Event::Reset(..)) {
                verified = self.seq;
            }
            emit(event);
            for next in self.ready.drain(..) {
                self.generation += 1;
                emit(next);
            }
        }
    }
}

#[test]
fn a_workspace_wakeup_always_has_a_receipt_ready_for_the_session() -> Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let initial = crate::project(&path, json!({"op":"create"}))?;
    let (signal, wake) = mpsc::channel();
    let (store, _, _) = Store::open(&path, "listener", move || {
        let _ = signal.send(());
    })?;
    let saved = crate::project(
        &path,
        json!({"op":"edit","actor":"peer","expected":initial["token"],
            "edits":[{"path":["tracks","backing","gain"],"value":0.5}]}),
    )?;
    wake.recv_timeout(BUSY_TIMEOUT)?;
    let Event::External(_, seq, _, _) = store.rx.try_recv()? else {
        bail!("expected the peer edit");
    };
    assert_eq!(saved["token"], store.receipt_id(seq));
    Ok(())
}

#[test]
fn follower_defers_a_busy_read_but_reports_a_persistent_lock() -> Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let initial = crate::project(&path, json!({"op":"create"}))?;
    let mut observer = Db::new(&path, "listener");
    observer.load(Access::Read)?;
    let mut writer = Connection::open(&path)?;
    let lock = writer.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    assert!(observer.poll(None)?.is_none());
    assert_eq!(observer.busy_wait, POLL_INTERVAL);
    assert!(observer.poll(None)?.is_none());
    assert_eq!(observer.busy_wait, 2 * POLL_INTERVAL);
    assert_eq!(observer.seq, 0);
    lock.rollback()?;
    let saved = crate::project(
        &path,
        json!({"op":"edit","actor":"peer","expected":initial["token"],
            "edits":[{"path":["tracks","backing","gain"], "value":0.5}]}),
    )?;
    assert!(matches!(
        observer.poll(None)?,
        Some(Event::External(_, 1, _, _))
    ));
    assert_eq!(
        saved["token"],
        format!("{}.{}", observer.identity, observer.seq)
    );
    assert_eq!(observer.busy_wait, Duration::ZERO);
    assert!(observer.poll(None)?.is_none());

    let lock = writer.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    observer.busy_wait = BUSY_TIMEOUT - POLL_INTERVAL;
    assert!(observer.poll(None)?.is_none());
    assert_eq!(observer.busy_wait, BUSY_TIMEOUT);
    lock.rollback()?;
    assert!(observer.poll(None)?.is_none());
    assert_eq!(observer.busy_wait, Duration::ZERO);

    let _lock = writer.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    observer.busy_wait = BUSY_TIMEOUT;
    let Err(error) = observer.poll(None) else {
        bail!("persistent lock was ignored");
    };
    assert_eq!(sqlite_code(&error), Some(rusqlite::ffi::SQLITE_BUSY));
    Ok(())
}

pub struct Store {
    path: PathBuf,
    pub stamp: Option<[u8; 32]>,
    pub rx: Receiver<Event>,
    tx: Option<Arc<Subscription>>,
    worker: Option<thread::JoinHandle<()>>,
    pub generation: u64,
    pub seq: u64,
    identity: String,
}
impl Drop for Store {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
/// Acknowledgement persisted atomically with a live or Playlist edit.
pub fn operation_receipt(path: &Path, id: &str) -> Result<Option<Value>> {
    lookup_receipt(path, id, None)
}

fn lookup_receipt(path: &Path, id: &str, expected: Option<&str>) -> Result<Option<Value>> {
    use rusqlite::OptionalExtension;
    let mut db = crate::workspace::connect(path, false)?;
    let tx = db.transaction()?;
    let (identity, _) = head(&tx)?;
    ensure!(expected.is_none_or(|i| i == identity), "workspace replaced");
    Ok(tx
        .query_row(
            "SELECT o.sequence,o.action,o.actor,o.target FROM operations o
         JOIN changes c ON o.sequence=c.sequence AND o.actor=c.actor AND o.edits=c.edits
         WHERE o.id=?",
            [id],
            |r| {
                Ok(serde_json::json!({
                    "operation":id, "token":format!("{identity}.{}",r.get::<_,u64>(0)?),
                    "action":r.get::<_,String>(1)?, "actor":r.get::<_,String>(2)?,
                    "target":r.get::<_,String>(3)?
                }))
            },
        )
        .optional()?)
}

impl Store {
    pub fn enqueue(&self, req: Request) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|sub| sub.tx.send(Work::Write(req)).is_ok())
    }
    pub fn reload(&self, sequence: u64) {
        if let Some(sub) = &self.tx {
            let _ = sub
                .tx
                .send(Work::Reload((sequence > self.seq).then_some(sequence)));
        }
    }
    pub fn receipt(&self, id: &str) -> Result<Value> {
        Ok(lookup_receipt(&self.path, id, Some(&self.identity))?.unwrap_or(Value::Null))
    }
    pub fn monitor_head(
        &self,
        pending: &std::collections::VecDeque<crate::Pending>,
    ) -> Result<String> {
        let db = crate::workspace::connect(&self.path, false)?;
        db.busy_timeout(Duration::ZERO)?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        let tx = db.unchecked_transaction()?;
        let (identity, seq) = head(&tx)?;
        ensure!(
            identity == self.identity
                && (self.seq..=self.seq + pending.len() as u64).contains(&seq),
            "Monitor revision changed"
        );
        for (index, p) in pending.iter().take((seq - self.seq) as usize).enumerate() {
            let (id, text): (String, String) = tx.query_row(
                "SELECT id,edits FROM operations WHERE sequence=?",
                [self.seq + index as u64 + 1],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            ensure!(
                id == p.id && serde_json::from_str::<Vec<Value>>(&text)? == p.edits,
                "Another writer changed the monitor revision"
            );
        }
        Ok(format!("{identity}.{seq}"))
    }
    pub fn receipt_id(&self, seq: u64) -> String {
        format!("{}.{seq}", self.identity)
    }
    pub fn token(&self) -> String {
        format!("{}.{}", self.identity, self.seq)
    }
    pub fn open(
        path: &Path,
        actor: &str,
        notify: impl Fn() + Send + 'static,
    ) -> Result<(Self, Value, History)> {
        if actor.trim().is_empty() {
            bail!("empty actor")
        }
        let mut db = Db::new(path, actor);
        let (data, h, _) = db.load(Access::Read)?;
        let (tx, requests) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let subscription = Subscription::open(path.canonicalize()?, tx);
        db.subscription = Arc::downgrade(&subscription);
        let mut store = Self {
            path: path.into(),
            rx,
            tx: Some(subscription),
            stamp: db.stamp,
            worker: None,
            generation: 0,
            seq: db.seq,
            identity: db.identity.clone(),
        };
        store.worker = Some(
            thread::Builder::new()
                .name("philoop-workspace".into())
                .spawn(move || {
                    if let Err(e) = db.run(requests, &events, &notify) {
                        if events.send(Event::Fatal(format!("{e:#}"))).is_ok() {
                            notify();
                        }
                    }
                })?,
        );
        Ok((store, data, h))
    }
}
