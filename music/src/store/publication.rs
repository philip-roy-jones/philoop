use super::{Db, Event, History, Score, Work};
use anyhow::Result;
use rusqlite::{params, Transaction};
use serde_json::Value;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{mpsc::Sender, Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant},
};

static FOLLOWERS: Mutex<Vec<Weak<Subscription>>> = Mutex::new(Vec::new());

pub(super) struct Subscription {
    path: PathBuf,
    pub(super) tx: Sender<Work>,
    pending: Mutex<VecDeque<Arc<Receipt>>>,
    waiting: Mutex<Option<Waiting>>,
    timing: Mutex<TimingSlot>,
    finished: Condvar,
}

impl Subscription {
    pub(super) fn open(path: PathBuf, tx: Sender<Work>) -> Arc<Self> {
        let subscription = Arc::new(Self {
            path,
            tx,
            pending: Mutex::default(),
            waiting: Mutex::default(),
            timing: Mutex::default(),
            finished: Condvar::new(),
        });
        let mut followers = FOLLOWERS.lock().unwrap();
        followers.retain(|s| s.strong_count() > 0);
        followers.push(Arc::downgrade(&subscription));
        subscription
    }
}

struct Timing {
    base: [u8; 32],
    operation: String,
    edits: Vec<Value>,
}

impl Timing {
    fn matches(&self, base: [u8; 32], operation: &str, edits: &[Value]) -> bool {
        self.base == base && self.operation == operation && self.edits == edits
    }
}

#[derive(Default)]
struct TimingSlot {
    pending: Option<(Timing, Instant)>,
    checked: Option<(Timing, u64)>,
}

impl TimingSlot {
    fn deadline(&self, base: [u8; 32], operation: &str, edits: &[Value]) -> Option<Instant> {
        let (timing, until) = self.pending.as_ref()?;
        timing.matches(base, operation, edits).then_some(*until)
    }
}

/// Wake the writer even if the inline edit failed or needs a full rebuild.
pub(crate) struct PendingTiming(Arc<Subscription>);

impl Drop for PendingTiming {
    fn drop(&mut self) {
        self.0.timing.lock().unwrap().pending = None;
        self.0.finished.notify_all();
    }
}

impl super::Store {
    pub(crate) fn begin_timing(&self, operation: &str, edits: &[Value]) -> Option<PendingTiming> {
        let sub = self.tx.as_ref()?;
        let base = self.stamp?;
        let timing = Timing {
            base,
            operation: operation.to_owned(),
            edits: edits.to_vec(),
        };
        sub.timing.lock().unwrap().pending =
            Some((timing, Instant::now() + Duration::from_millis(200)));
        sub.finished.notify_all();
        Some(PendingTiming(sub.clone()))
    }

    /// Keep just the last schedule accepted by a prepared playback engine.
    /// An editor on another branch or a different proposal must validate anew.
    pub(crate) fn accept_timing(&self, operation: &str, edits: &[Value], frames: u64) {
        if let (Some(base), Some(sub)) = (self.stamp, &self.tx) {
            sub.timing.lock().unwrap().checked = Some((
                Timing {
                    base,
                    operation: operation.to_owned(),
                    edits: edits.to_vec(),
                },
                frames,
            ));
        }
    }
}

#[cfg(test)]
pub(crate) fn checked_timing(
    path: &Path,
    base: [u8; 32],
    operation: &str,
    edits: &[Value],
) -> Option<u64> {
    preview_timing(path, base, operation, edits, false)
}

/// The author can dequeue a desktop edit before the UI has even submitted
/// its preview. Give that preview one short scheduling window to start.
/// Only the writer waits, and only a checked, identical edit can be reused.
pub(crate) fn preview_timing(
    path: &Path,
    base: [u8; 32],
    operation: &str,
    edits: &[Value],
    dispatched: bool,
) -> Option<u64> {
    let start_by = Instant::now() + Duration::from_millis(12);
    followers(path).iter().find_map(|sub| {
        let mut slot = sub.timing.lock().unwrap();
        if dispatched {
            slot = sub
                .finished
                .wait_timeout_while(
                    slot,
                    start_by.saturating_duration_since(Instant::now()),
                    |s| {
                        s.pending.is_none()
                            && s.checked
                                .as_ref()
                                .is_none_or(|(t, _)| t.operation != operation)
                    },
                )
                .unwrap()
                .0;
        }
        if let Some(deadline) = slot.deadline(base, operation, edits) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                slot = sub
                    .finished
                    .wait_timeout_while(slot, remaining, |s| {
                        s.deadline(base, operation, edits) == Some(deadline)
                    })
                    .unwrap()
                    .0;
            }
        }
        slot.checked
            .as_ref()
            .filter(|(t, _)| t.matches(base, operation, edits))
            .map(|(_, frames)| *frames)
    })
}

pub(super) struct Committed {
    receipt: Receipt,
    score: Box<Score>,
}

struct Receipt {
    silent_lanes: bool,
    token: String,
    operation: String,
    previous: [u8; 32],
    stamp: [u8; 32],
    edits: Vec<Value>,
}

/// While the sole local observer is asleep, a writer can publish directly
/// to its event queue. The observer takes this slot back before it can poll,
/// reload or write. Exactly one commit may use each slot.
struct Waiting {
    path: PathBuf,
    actor: String,
    identity: String,
    seq: u64,
    stamp: [u8; 32],
    events: Sender<Event>,
    accepted: Option<Arc<Receipt>>,
}

impl Waiting {
    fn accepts(&self, tx: &Transaction, path: &Path, receipt: &Receipt) -> Result<bool> {
        if self.accepted.is_some()
            || self.stamp != receipt.previous
            || self.path.canonicalize().as_deref().ok() != Some(path)
        {
            return Ok(false);
        }
        let (identity, seq) = super::head(tx)?;
        Ok(identity == self.identity
            && seq == self.seq + 1
            && receipt.present(tx, &identity, seq)?
            && !authored(tx, &self.actor)?)
    }
}

fn authored(tx: &Transaction, actor: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM changes WHERE actor=?)",
        [actor],
        |r| r.get(0),
    )?)
}

/// Read the same receipts even if a timed poll overtakes a publication, or
/// several edits arrive together. An empty ID breaks any speculative chain.
pub(super) fn operations(tx: &Transaction, from: u64, to: u64) -> Result<Vec<String>> {
    let mut q = tx.prepare(
        "SELECT coalesce(o.id,'') FROM changes c LEFT JOIN operations o
            ON o.sequence=c.sequence AND o.actor=c.actor AND o.edits=c.edits
            WHERE c.sequence>? AND c.sequence<=? ORDER BY c.sequence",
    )?;
    let rows = q.query_map(params![from, to], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Receipt {
    fn present(&self, tx: &Transaction, identity: &str, seq: u64) -> Result<bool> {
        if self.token != format!("{identity}.{seq}") {
            return Ok(false);
        }
        let present: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM operations o JOIN changes c USING(sequence)
                WHERE o.id=? AND o.sequence=? AND o.actor=c.actor AND o.edits=c.edits AND c.edits=?
            )",
            params![self.operation, seq, serde_json::to_string(&self.edits)?],
            |row| row.get(0),
        )?;
        Ok(present)
    }
}

impl Committed {
    pub(super) fn matches(&self, tx: &Transaction, identity: &str, seq: u64) -> Result<bool> {
        Ok(self.receipt.present(tx, identity, seq)?
            && self.receipt.stamp == crate::workspace::stamp(tx)?)
    }
}

/// Wake local followers as soon as the transaction commits. Transfer the
/// already compiled score to one session. Other sessions and edits without
/// a unique receipt use the same verified path as out-of-process writers.
pub(crate) fn publish(
    path: &Path,
    result: &Value,
    edits: &[Value],
    score: Score,
    stamps: Option<([u8; 32], [u8; 32])>,
) {
    notify(path, || {
        let (previous, stamp) = stamps?;
        Some(Committed {
            receipt: Receipt {
                silent_lanes: crate::playlist::lanes_switched(&score.raw),
                token: result["token"].as_str()?.to_owned(),
                operation: result["operation_id"].as_str()?.to_owned(),
                previous,
                stamp,
                edits: edits.to_vec(),
            },
            score: Box::new(score),
        })
    });
}

/// An idle observer can consume the writer's verified transaction directly
/// at COMMIT. Otherwise stage the receipt for a poll that must verify the
/// operation, history and final checkpoint in its own SQLite snapshot.
pub(crate) fn commit_delta(
    tx: Transaction<'_>,
    path: &Path,
    token: &str,
    operation: &str,
    edits: &[Value],
    (previous, stamp): ([u8; 32], [u8; 32]),
    silent_lanes: bool,
) -> Result<()> {
    let listeners = followers(path);
    let receipt = Arc::new(Receipt {
        silent_lanes,
        token: token.to_owned(),
        operation: operation.to_owned(),
        previous,
        stamp,
        edits: edits.to_vec(),
    });
    if let [sub] = listeners.as_slice() {
        if let Ok(mut waiting) = sub.waiting.try_lock() {
            if let Some(slot) = waiting.as_mut() {
                if slot.accepts(&tx, path, &receipt)? {
                    tx.commit()?;
                    slot.accepted = Some(receipt.clone());
                    let _ = slot.events.send(Event::Delta(
                        receipt.edits.clone(),
                        slot.seq + 1,
                        receipt.operation.clone(),
                        stamp,
                    ));
                    let _ = sub.tx.send(Work::Published);
                    return Ok(());
                }
            }
        }
    }
    for sub in &listeners {
        let mut queue = sub.pending.lock().unwrap();
        if queue.len() >= 256 {
            queue.pop_front();
        }
        queue.push_back(receipt.clone());
    }
    let committed = tx.commit();
    for sub in listeners {
        if committed.is_ok() {
            let _ = sub.tx.send(Work::Follow(None));
        } else {
            sub.pending
                .lock()
                .unwrap()
                .retain(|r| !Arc::ptr_eq(r, &receipt));
        }
    }
    Ok(committed?)
}

fn followers(path: &Path) -> Vec<Arc<Subscription>> {
    FOLLOWERS
        .lock()
        .unwrap()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|s| s.path == path)
        .collect()
}

fn notify(path: &Path, publication: impl FnOnce() -> Option<Committed>) {
    let followers = followers(path);
    if followers.is_empty() {
        return;
    }
    let mut checked = publication();
    for follower in followers {
        let _ = follower.tx.send(Work::Follow(checked.take()));
    }
}

impl Db {
    pub(super) fn wait_for_commit(&self, events: &Sender<Event>) {
        if let (Some(stamp), Some(sub)) = (self.stamp, self.subscription.upgrade()) {
            *sub.waiting.lock().unwrap() = Some(Waiting {
                path: self.path.clone(),
                actor: self.actor.clone(),
                identity: self.identity.clone(),
                seq: self.seq,
                stamp,
                events: events.clone(),
                accepted: None,
            });
        }
    }

    pub(super) fn resume_after_wait(&mut self) -> bool {
        let Some(sub) = self.subscription.upgrade() else {
            return false;
        };
        let Some(receipt) = sub.waiting.lock().unwrap().take().and_then(|w| w.accepted) else {
            return false;
        };
        self.stamp = Some(receipt.stamp);
        self.silent_lanes = receipt.silent_lanes;
        self.seq += 1;
        self.generation += 1;
        self.busy_wait = Duration::ZERO;
        true
    }

    pub(super) fn pending_delta(&self, seq: u64) -> bool {
        let token = format!("{}.{seq}", self.identity);
        self.subscription.upgrade().is_some_and(|sub| {
            sub.pending
                .lock()
                .unwrap()
                .iter()
                .any(|receipt| receipt.token == token)
        })
    }

    /// A burst of local changes can arrive between two player reads. Check
    /// the complete chain once, then acknowledge each draft in sequence.
    pub(super) fn accept_deltas(&mut self, tx: &Transaction, seq: u64) -> Result<bool> {
        let (Some(mut stamp), Some(sub)) = (self.stamp, self.subscription.upgrade()) else {
            return Ok(false);
        };
        let batch: Vec<_> = {
            let pending = sub.pending.lock().unwrap();
            let Some(start) = pending.iter().position(|r| r.previous == stamp) else {
                return Ok(false);
            };
            pending
                .iter()
                .skip(start)
                .take((seq - self.seq) as usize)
                .cloned()
                .collect()
        };
        if batch.len() as u64 != seq - self.seq {
            return Ok(false);
        }
        for (i, receipt) in batch.iter().enumerate() {
            if receipt.previous != stamp
                || !receipt.present(tx, &self.identity, self.seq + 1 + i as u64)?
            {
                return Ok(false);
            }
            stamp = receipt.stamp;
        }
        if stamp != crate::workspace::stamp(tx)? || authored(tx, &self.actor)? {
            return Ok(false);
        }
        {
            let mut queue = sub.pending.lock().unwrap();
            if let Some(last) = queue.iter().position(|entry| entry.stamp == stamp) {
                queue.drain(..=last);
            }
        }
        for receipt in batch {
            self.silent_lanes = receipt.silent_lanes;
            self.seq += 1;
            self.ready.push_back(Event::Delta(
                receipt.edits.clone(),
                self.seq,
                receipt.operation.clone(),
                receipt.stamp,
            ));
        }
        self.stamp = Some(stamp);
        Ok(true)
    }

    pub(super) fn accept(&mut self, tx: &Transaction, seq: u64, local: Committed) -> Result<Event> {
        let authored = authored(tx, &self.actor)?;
        let Committed {
            receipt: local,
            score,
        } = local;
        let same_base = self.stamp == Some(local.previous);
        let h = if authored {
            crate::workspace::reversal::groups(
                tx,
                &self.identity,
                seq,
                &self.actor,
                &score.authored(),
            )?
        } else {
            History::default()
        };
        self.stamp = Some(local.stamp);
        self.seq = seq;
        let operations = vec![local.operation];
        if same_base && !self.needs_reset(&local.edits) {
            return Ok(Event::External(vec![local.edits], seq, Some(h), operations));
        }
        self.silent_lanes = local.silent_lanes;
        let backing = &score.raw["tracks"]["backing"];
        self.routed_backing =
            backing.get("instruments").is_some() || backing.get("effects").is_some();
        Ok(Event::Reset(Ok(score), seq, h, operations))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Access, ProjectEditor};
    use serde_json::json;
    use std::sync::mpsc::{self, Receiver};

    fn playlist(path: &Path) -> Result<Value> {
        crate::project(
            path,
            json!({"op":"create","score":{
                "tempo":[[0,120]],"tracks":{"backing":{}},"clips":{},"notes":{},
                "regions":{},"takes":{},"effects":{},"instruments":{},"playlist":{}
            }}),
        )
    }

    fn subscribe(path: &Path) -> Result<(Arc<Subscription>, Receiver<Work>)> {
        let (tx, rx) = mpsc::channel();
        Ok((Subscription::open(path.canonicalize()?, tx), rx))
    }

    fn save(path: &Path, base: &Value, edit: Value) -> Result<Value> {
        let editor = ProjectEditor::default();
        editor.edit_base(path, base["token"].as_str().unwrap(), "musician")?;
        editor.project(
            path,
            json!({"op":"edit", "operation_id":uuid::Uuid::new_v4().to_string(),
            "actor":"musician","expected":base["token"],"edits":[edit]}),
        )
    }

    #[test]
    fn writers_only_join_matching_live_timing_checks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("song.phlp");
        playlist(&file)?;
        let path = file.canonicalize()?;
        let (store, _, _) = super::super::Store::open(&path, "listener", || {})?;
        let base = store.stamp.unwrap();
        let mut branch = base;
        branch[0] ^= 1;
        let edits = [json!({"path":["tempo"],"value":[[0,96]]})];
        let other = [json!({"path":["tempo"],"value":[[0,110]]})];
        let sub = store.tx.as_ref().unwrap();
        let guard = store.begin_timing("first", &edits).unwrap();
        {
            let slot = sub.timing.lock().unwrap();
            assert!(slot.deadline(base, "first", &edits).is_some());
            assert!(slot.deadline(branch, "first", &edits).is_none());
            assert!(slot.deadline(base, "different", &edits).is_none());
            assert!(slot.deadline(base, "first", &other).is_none());
        }
        drop(guard);
        assert!(sub.timing.lock().unwrap().pending.is_none());
        assert_eq!(checked_timing(&path, base, "first", &edits), None);

        std::thread::scope(|scope| {
            let writer = scope.spawn(|| preview_timing(&path, base, "early", &edits, true));
            let guard = store.begin_timing("early", &edits).unwrap();
            store.accept_timing("early", &edits, 9876);
            drop(guard);
            assert_eq!(writer.join().unwrap(), Some(9876));
        });
        let guard = store.begin_timing("next", &edits).unwrap();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| checked_timing(&path, base, "next", &edits));
            store.accept_timing("next", &edits, 4321);
            drop(guard);
            assert_eq!(writer.join().unwrap(), Some(4321));
        });
        Ok(())
    }

    #[test]
    fn committed_edits_wake_local_sessions_and_reuse_the_checked_score() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let first = playlist(&path)?;
        let mut db = Db::new(&path, "musician");
        db.load(Access::Read)?;
        let (_a, rx) = subscribe(&path)?;
        let (_b, other) = subscribe(&path)?;
        let tempo = json!({"path":["tempo"], "value":[[0,96]]});
        let second = save(&path, &first, tempo.clone())?;
        let Work::Follow(Some(local)) = rx.try_recv()? else {
            panic!("missing compiled score");
        };
        assert!(matches!(other.try_recv()?, Work::Follow(None)));
        let checked = std::ptr::from_ref(local.score.as_ref());
        let Some(Event::Reset(Ok(score), 1, h, operations)) = db.poll(Some(local))? else {
            panic!("missing score update");
        };
        assert!(std::ptr::eq(checked, score.as_ref()));
        assert_eq!(operations, [second["operation_id"].as_str().unwrap()]);
        assert_eq!(score.authored(), second["score"]);
        assert_eq!(h.undo[0].id, second["token"]);
        assert!(db.poll(None)?.is_none());

        let level = json!({"path":["tracks","backing","gain"],"value":0.5});
        let third = save(&path, &second, level.clone())?;
        let Work::Follow(Some(local)) = rx.try_recv()? else {
            panic!("missing mixer update");
        };
        let Some(Event::External(edits, 2, Some(h), _)) = db.poll(Some(local))? else {
            panic!("a fader adjustment must remain incremental");
        };
        assert_eq!(edits, vec![vec![level]]);
        assert_eq!(h.undo[1].id, third["token"]);
        assert!(save(&path, &first, tempo).is_err());
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn compact_commits_and_polls_provide_the_exact_operations_in_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let first = playlist(&path)?;
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (sub, rx) = subscribe(&path)?;
        let gain = json!({"path":["tracks","backing","gain"],"value":0.4});
        let id = uuid::Uuid::new_v4().to_string();
        let editor = ProjectEditor::default();
        let result = editor
            .commit_delta(
                &path,
                &json!({"op":"edit","token":first["token"],"operation_id":id}),
                "musician",
                None,
                |_, _| Ok(vec![gain.clone()]),
            )?
            .unwrap();
        let Work::Follow(None) = rx.try_recv()? else {
            panic!("missing compact publication");
        };
        db.subscription = Arc::downgrade(&sub);
        let Some(Event::Delta(edits, 1, operation, _)) = db.poll(None)? else {
            panic!("a compact commit must not import the full project");
        };
        assert_eq!(operation, id);
        assert_eq!(edits, [gain]);
        let tempo = save(&path, &result, json!({"path":["tempo"], "value":[[0,92]]}))?;
        let pan = save(
            &path,
            &tempo,
            json!({"path":["tracks","backing","pan"],"value":0.1}),
        )?;
        let Some(Event::Reset(Ok(score), 3, _, operations)) = db.poll(None)? else {
            panic!("missed batched commit");
        };
        assert_eq!(score.authored(), pan["score"]);
        assert_eq!(
            operations,
            [
                tempo["operation_id"].as_str().unwrap(),
                pan["operation_id"].as_str().unwrap()
            ]
        );
        Ok(())
    }

    #[test]
    fn idle_observer_gets_one_durable_event_before_resuming_polling() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let mut head = playlist(&path)?;
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (sub, wake) = subscribe(&path)?;
        db.subscription = Arc::downgrade(&sub);
        let (events, received) = mpsc::channel();
        db.wait_for_commit(&events);
        let editor = ProjectEditor::default();
        let mut ids = Vec::new();
        for level in [0.25, 0.5] {
            let id = uuid::Uuid::new_v4().to_string();
            head = editor
                .commit_delta(
                    &path,
                    &json!({"op":"track","token":head["token"],"operation_id":id}),
                    "musician",
                    None,
                    |_, _| {
                        Ok(vec![
                            json!({"path":["tracks","backing","gain"],"value":level}),
                        ])
                    },
                )?
                .unwrap();
            ids.push(id);
        }
        assert!(matches!(wake.try_recv()?, Work::Published));
        let Event::Delta(edits, 1, operation, stamp) = received.try_recv()? else {
            panic!("expected an immediately published edit")
        };
        assert_eq!(operation, ids[0]);
        assert_eq!(edits[0]["value"], 0.25);
        assert!(received.try_recv().is_err());
        assert!(db.resume_after_wait());
        assert_eq!((db.seq, db.generation, db.stamp), (1, 1, Some(stamp)));
        assert!(matches!(wake.try_recv()?, Work::Follow(None)));
        let Some(Event::Delta(edits, 2, operation, _)) = db.poll(None)? else {
            panic!("expected the next edit on the verified polling path")
        };
        assert_eq!(operation, ids[1]);
        assert_eq!(edits[0]["value"], 0.5);
        assert!(db.poll(None)?.is_none());
        Ok(())
    }

    #[test]
    fn failed_commit_cannot_publish_to_an_idle_observer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("song.phlp");
        playlist(&file)?;
        let path = file.canonicalize()?;
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (sub, wake) = subscribe(&path)?;
        db.subscription = Arc::downgrade(&sub);
        let (events, received) = mpsc::channel();
        db.wait_for_commit(&events);

        let mut reader = rusqlite::Connection::open(&path)?;
        let locked = reader.transaction()?;
        let (identity, seq) = super::super::head(&locked)?;
        assert_eq!(seq, 0);
        let mut writer = rusqlite::Connection::open(&path)?;
        writer.busy_timeout(Duration::ZERO)?;
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let id = uuid::Uuid::new_v4().to_string();
        let edits = [json!({"path":["tracks","backing","gain"],"value":0.25})];
        let text = serde_json::to_string(&edits)?;
        tx.execute(
            "INSERT INTO changes VALUES(1,'edit','musician',NULL,?)",
            [&text],
        )?;
        tx.execute(
            "INSERT INTO operations VALUES(?,1,'musician','edit',?,?,'[]')",
            [&id, &id, &text],
        )?;
        let stamp = crate::workspace::stamp(&tx)?;
        let error = commit_delta(
            tx,
            &path,
            &format!("{identity}.1"),
            &id,
            &edits,
            (db.stamp.unwrap(), stamp),
            false,
        )
        .unwrap_err();
        assert_eq!(
            super::super::sqlite_code(&error),
            Some(rusqlite::ffi::SQLITE_BUSY)
        );
        locked.rollback()?;
        assert!(!db.resume_after_wait());
        assert!(received.try_recv().is_err());
        assert!(wake.try_recv().is_err());
        assert!(db.poll(None)?.is_none());
        Ok(())
    }

    #[test]
    fn authored_history_requires_a_fresh_read_even_when_idle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let head = playlist(&path)?;
        let mut db = Db::new(&path, "musician");
        db.load(Access::Read)?;
        let (sub, wake) = subscribe(&path)?;
        db.subscription = Arc::downgrade(&sub);
        let (events, received) = mpsc::channel();
        db.wait_for_commit(&events);
        let id = uuid::Uuid::new_v4().to_string();
        ProjectEditor::default()
            .commit_delta(
                &path,
                &json!({"op":"track","token":head["token"],"operation_id":id}),
                "musician",
                None,
                |_, _| {
                    Ok(vec![
                        json!({"path":["tracks","backing","gain"],"value":0.25}),
                    ])
                },
            )?
            .unwrap();
        assert!(matches!(wake.try_recv()?, Work::Follow(None)));
        assert!(!db.resume_after_wait());
        assert!(received.try_recv().is_err());
        let Some(Event::Reset(Ok(_), 1, history, _)) = db.poll(None)? else {
            panic!("missing author's undo history")
        };
        assert_eq!(history.undo.len(), 1);
        Ok(())
    }

    #[test]
    fn timed_poll_before_wake_consumes_a_complete_burst_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let mut head = playlist(&path)?;
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (sub, rx) = subscribe(&path)?;
        db.subscription = Arc::downgrade(&sub);
        let editor = ProjectEditor::default();
        let mut expected = Vec::new();
        for gain in [0.25, 0.5, 0.75] {
            let edit = json!({"path":["tracks","backing","gain"],"value":gain});
            let id = uuid::Uuid::new_v4().to_string();
            head = editor
                .commit_delta(
                    &path,
                    &json!({"op":"edit","token":head["token"],"operation_id":id}),
                    "musician",
                    None,
                    |_, _| Ok(vec![edit.clone()]),
                )?
                .unwrap();
            expected.push((id, edit));
        }
        let first = db.poll(None)?.unwrap();
        let events = std::iter::once(first)
            .chain(db.ready.drain(..))
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 3);
        for (i, (event, (id, edit))) in events.into_iter().zip(expected).enumerate() {
            let Event::Delta(edits, seq, op, _) = event else {
                panic!("lost inline confirmation")
            };
            assert_eq!((seq, op, edits), (i as u64 + 1, id, vec![edit]));
            assert!(matches!(rx.try_recv()?, Work::Follow(None)));
            assert!(db.poll(None)?.is_none());
        }
        assert!(sub.pending.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn compact_commit_on_a_replaced_base_cannot_patch_the_old_song() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let fork = dir.path().join("fork.phlp");
        let first = playlist(&path)?;
        std::fs::copy(&path, &fork)?;
        let second = save(&path, &first, json!({"path":["tempo"], "value":[[0,96]]}))?;
        let branch = save(&fork, &first, json!({"path":["tempo"], "value":[[0,125]]}))?;
        assert_eq!(second["token"], branch["token"]);
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (sub, _rx) = subscribe(&path)?;
        db.subscription = Arc::downgrade(&sub);
        let (events, received) = mpsc::channel();
        db.wait_for_commit(&events);
        std::fs::copy(&fork, &path)?;
        let id = uuid::Uuid::new_v4().to_string();
        let level = json!({"path":["tracks","backing","gain"],"value":0.5});
        ProjectEditor::default()
            .commit_delta(
                &path,
                &json!({"op":"edit","token":branch["token"],"operation_id":id}),
                "musician",
                None,
                |_, _| Ok(vec![level]),
            )?
            .unwrap();
        assert!(!db.resume_after_wait());
        assert!(received.try_recv().is_err());
        let Some(Event::Reset(Ok(score), 2, _, operations)) = db.poll(None)? else {
            panic!("mismatched base requires a complete reload")
        };
        assert_eq!(operations, [id]);
        assert_eq!(score.authored()["tempo"], branch["score"]["tempo"]);
        assert_eq!(score.authored()["tracks"]["backing"]["gain"], 0.5);
        Ok(())
    }

    #[test]
    fn a_mixer_commit_on_a_replaced_base_uses_the_entire_new_branch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let fork = dir.path().join("fork.phlp");
        let first = playlist(&path)?;
        std::fs::copy(&path, &fork)?;
        let second = save(&path, &first, json!({"path":["tempo"], "value":[[0,96]]}))?;
        let branch = save(&fork, &first, json!({"path":["tempo"], "value":[[0,125]]}))?;
        assert_eq!(second["token"], branch["token"]);
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (_sub, rx) = subscribe(&path)?;
        std::fs::copy(&fork, &path)?;
        let third = save(
            &path,
            &branch,
            json!({"path":["tracks","backing","gain"],"value":0.5}),
        )?;
        let Work::Follow(Some(local)) = rx.try_recv()? else {
            panic!("missing publication");
        };
        let Some(Event::Reset(Ok(score), 2, _, _)) = db.poll(Some(local))? else {
            panic!("the new mixer value must not be applied on the old tempo");
        };
        assert_eq!(score.authored(), third["score"]);
        Ok(())
    }

    #[test]
    fn a_delayed_publication_cannot_override_a_different_branch_at_the_same_token() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let fork = dir.path().join("fork.phlp");
        let first = playlist(&path)?;
        std::fs::copy(&path, &fork)?;
        let second = save(&path, &first, json!({"path":["tempo"], "value":[[0,96]]}))?;
        let branch = save(&fork, &first, json!({"path":["tempo"], "value":[[0,125]]}))?;
        assert_eq!(second["token"], branch["token"]);
        let mut db = Db::new(&path, "listener");
        db.load(Access::Read)?;
        let (_sub, rx) = subscribe(&path)?;
        let level = json!({"path":["tracks","backing","gain"],"value":0.5});
        let third = save(&path, &second, level.clone())?;
        let other = crate::project(
            &fork,
            json!({"op":"edit","operation_id":third["operation_id"],"actor":"musician",
            "expected":branch["token"],"edits":[level]}),
        )?;
        assert_eq!(third["token"], other["token"]);
        let Work::Follow(Some(local)) = rx.try_recv()? else {
            panic!("missing publication");
        };
        assert!(rx.try_recv().is_err());
        std::fs::copy(&fork, &path)?;
        let Some(Event::Reset(Ok(score), 2, _, _)) = db.poll(Some(local))? else {
            panic!("replaced branch must be loaded from disk");
        };
        assert_eq!(score.authored(), other["score"]);
        Ok(())
    }
}
