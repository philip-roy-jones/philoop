use anyhow::{bail, ensure, Context, Result};
use eframe::egui;
use philoop_music::{Output, Session, Stop, Superseded, Voice};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub struct Journal(Arc<std::sync::Mutex<BTreeSet<String>>>);
impl Journal {
    pub fn confirm(&self, ids: Vec<String>) {
        let mut journal = self.0.lock().unwrap();
        for id in ids {
            journal.remove(&id);
        }
    }
    fn recover(&self, s: &Session) -> Result<Vec<String>> {
        let mut ids = self.0.lock().unwrap();
        let mut report = vec![];
        for id in ids.iter() {
            let receipt = s.receipt(id)?;
            report.push(if receipt.is_null() {
                format!("Unconfirmed edit {id}. Check the current score before editing again.")
            } else {
                format!("Verified edit {id} saved in {}", receipt["token"])
            });
        }
        ids.clear();
        Ok(report)
    }
}

pub struct Control {
    pub worker: Option<std::thread::JoinHandle<()>>,
    stop: Stop,
    tx: Arc<Sender<Message>>,
    pub events: Receiver<Update>,
    pub generation: u64,
    pub sent: u64,
    pub received: u64,
    pub pending: usize,
    pub blocked: bool,
    pub ready: bool,
    pub play_serial: u64,
    pub play_epoch: Option<u64>,
    activate: Option<Sender<()>>,
    save_serial: u64,
}

type Inspect = Box<dyn FnOnce(&mut Worker, &mut Update) + Send>;

enum Message {
    Request(Request),
    Workspace,
}

struct Request {
    input: Value,
    epoch: u64,
    generation: u64,
    serial: u64,
    sent: Instant,
    inspect: Option<Inspect>,
}

pub struct Change {
    pub kind: String,
    pub id: String,
    pub object: Value,
}

#[derive(Default)]
pub struct Update {
    pub deferred_play: Option<(u64, Value)>,
    pub generation: u64,
    pub serial: u64,
    pub status: Value,
    pub changes: Vec<Change>,
    pub created: Vec<String>,
    pub external: bool,
    pub reset: bool,
    pub error: Option<String>,
    pub playback_error: Option<(u64, String)>,
    pub notice: Option<(u64, String)>,
    pub playback_epoch: Option<u64>,
    pub output_lost: Option<u64>,
    pub queued: Duration,
    pub recovered: Vec<String>,
    pub confirmed: Vec<String>,
    pub drafts: Value,
    pub levels: Option<philoop_music::Levels>,
    pub feedback: philoop_music::PluginFeedback,
}

impl Control {
    pub fn open(
        ctx: egui::Context,
        path: &Path,
        token: String,
        actor: String,
        journal: Journal,
        output: Output,
    ) -> Self {
        let path = path.to_owned();
        let stop = Stop::default();
        let handle = stop.clone();
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let owner = Arc::downgrade(&tx);
        let (events_tx, events) = mpsc::channel();
        let (activate, adopted) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let emit = |event| {
                let ok = events_tx.send(event).is_ok();
                ctx.request_repaint();
                ok
            };
            let notify = move || {
                if let Some(owner) = owner.upgrade() {
                    let _ = owner.send(Message::Workspace);
                }
            };
            match Session::open_notified(&path, &actor, handle.clone(), notify) {
                Ok(session) => {
                    if adopted.recv().is_ok() {
                        Worker::new(session, handle, output, journal).run(token, rx, emit);
                    }
                }
                Err(e) => {
                    emit(Update {
                        error: Some(format!("Cannot connect to the workspace. {e:#}")),
                        ..Update::default()
                    });
                }
            }
        });
        Self {
            worker: Some(worker),
            stop,
            tx,
            events,
            generation: 0,
            sent: 0,
            received: 0,
            pending: 0,
            blocked: false,
            ready: false,
            play_serial: 0,
            play_epoch: None,
            activate: Some(activate),
            save_serial: 0,
        }
    }

    pub(crate) fn send(&mut self, input: Value) -> Result<()> {
        let serial = self.sent + 1;
        let durable = matches!(
            input["op"].as_str(),
            Some("track" | "notes" | "note" | "clip" | "erase" | "nudge" | "undo" | "redo")
        ) && input["preview"] != true;
        let starts = matches!(input["op"].as_str(), Some("play" | "seek" | "play_file"));
        let epoch = self.stop.epoch();
        self.tx
            .send(Message::Request(Request {
                input,
                epoch,
                generation: self.generation,
                serial,
                sent: Instant::now(),
                inspect: None,
            }))
            .map_err(|_| anyhow::anyhow!("The session closed. Reopen this song."))?;
        if durable {
            self.save_serial = serial;
        }
        if starts {
            self.play_serial = serial;
            self.play_epoch = Some(epoch);
        }
        self.sent = serial;
        Ok(())
    }
    pub(super) fn stop(&self) {
        self.stop.stop();
    }
    /// Only the selected project may acquire the audio device. A superseded
    /// open drops the sender and never prepares the candidate's instruments.
    pub(crate) fn activate(mut self) -> Self {
        if let Some(activate) = self.activate.take() {
            let _ = activate.send(());
        }
        self
    }
    pub fn epoch(&self) -> u64 {
        self.stop.epoch()
    }
    pub fn busy(&self) -> bool {
        !self.blocked && (self.received < self.save_serial || self.pending != 0)
    }
    #[cfg(test)]
    pub fn block_for_test(&self, block: impl FnOnce() + Send + 'static) {
        self.on_worker(Box::new(move |_, _| block()));
    }
    #[cfg(test)]
    pub fn queue_for_test(
        &mut self,
        before: impl FnOnce(&mut Session) + Send + 'static,
        input: Value,
    ) {
        self.on_worker(Box::new(move |worker, _| before(&mut worker.session)));
        self.send(input).unwrap();
    }
    #[cfg(test)]
    pub fn before_start_for_test(&self, block: impl FnOnce() + Send + 'static) {
        self.on_worker(Box::new(move |w, _| w.before_start = Some(Box::new(block))));
    }
    #[cfg(test)]
    pub fn lose_output_for_test(&self) {
        self.on_worker(Box::new(|w, update| {
            let epoch = w.stop.stop();
            w.session.release();
            w.receipt(
                json!({"kind":"error","output_lost":epoch,"error":"Audio output disconnected."}),
                update,
            );
        }));
    }
    #[cfg(test)]
    pub fn output_available_for_test(&self, available: bool) {
        self.on_worker(Box::new(move |w, _| w.output_unavailable = !available));
    }
    fn on_worker(&self, inspect: Inspect) {
        self.tx
            .send(Message::Request(Request {
                input: Value::Null,
                epoch: 0,
                generation: 0,
                serial: 0,
                sent: Instant::now(),
                inspect: Some(inspect),
            }))
            .unwrap()
    }
    #[cfg(test)]
    pub fn inspect<R: Send + 'static>(
        &self,
        inspect: impl FnOnce(&mut Session) -> R + Send + 'static,
    ) -> R {
        self.with_session(inspect)
    }
    pub(super) fn with_session<R: Send + 'static>(
        &self,
        inspect: impl FnOnce(&mut Session) -> R + Send + 'static,
    ) -> R {
        let (tx, rx) = mpsc::channel();
        self.on_worker(Box::new(move |w, _| {
            let _ = tx.send(inspect(&mut w.session));
        }));
        rx.recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|err| {
                let errors: Vec<_> = self.events.try_iter().filter_map(|u| u.error).collect();
                panic!("session inspection failed ({err}): {errors:?}")
            })
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Control {
    pub fn begin_close(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.stop();
        self.activate.take();
        drop(std::mem::replace(&mut self.tx, Arc::new(mpsc::channel().0)));
        self.worker.take()
    }

    pub fn close(mut self) {
        if let Some(worker) = self.begin_close() {
            let _ = worker.join();
        }
    }
}

const OUTPUT_UNAVAILABLE: &str =
    "Audio output unavailable. Check your audio device, then press Play to retry.";

/// A helper that opens and immediately exits is still part of the same
/// outage. Only a stable connection gets a fresh retry budget.
#[derive(Default)]
struct Reconnect {
    attempts: usize,
    retry_at: Option<Instant>,
    opened: Option<Instant>,
}

impl Reconnect {
    fn schedule(&mut self, now: Instant) -> bool {
        if self
            .opened
            .take()
            .is_some_and(|at| now.duration_since(at) >= Duration::from_secs(10))
        {
            self.attempts = 0;
        }
        let Some(delay) = [250, 1000, 3000].get(self.attempts) else {
            self.retry_at = None;
            return false;
        };
        self.retry_at = Some(now + Duration::from_millis(*delay));
        self.attempts += 1;
        true
    }

    fn due(&self, now: Instant) -> bool {
        self.retry_at.is_some_and(|at| now >= at)
    }

    fn disconnected(&self) -> bool {
        self.attempts > 0 && self.opened.is_none()
    }

    fn connected(&mut self, now: Instant) {
        self.retry_at = None;
        self.opened = Some(now);
    }
}

#[test]
fn reconnect_retries_are_bounded_even_when_the_device_keeps_disappearing() {
    let mut retry = Reconnect::default();
    let mut now = Instant::now();
    for delay in [250, 1000, 3000] {
        assert!(retry.schedule(now));
        now += Duration::from_millis(delay);
        assert!(!retry.due(now - Duration::from_millis(1)));
        assert!(retry.due(now));
        retry.connected(now);
        now += Duration::from_secs(4);
        assert!(!retry.due(now));
    }
    assert!(!retry.schedule(now));
    assert!(!retry.due(now + Duration::from_secs(60)));
    assert!(retry.disconnected());
    retry.connected(now + Duration::from_secs(2));
    assert!(!retry.disconnected());
    now += Duration::from_secs(15);
    assert!(retry.schedule(now));
    assert!(retry.due(now + Duration::from_millis(250)));
}

struct Worker {
    session: Session,
    journal: Journal,
    stop: Stop,
    output: Output,
    generation: u64,
    serial: u64,
    route: Option<u64>,
    reconnect: Reconnect,
    #[cfg(test)]
    output_unavailable: bool,
    #[cfg(test)]
    before_start: Option<Box<dyn FnOnce() + Send>>,
    touched: BTreeSet<(String, String)>,
    created: Vec<String>,
}

impl Worker {
    fn new(session: Session, stop: Stop, output: Output, journal: Journal) -> Self {
        Self {
            session,
            journal,
            stop,
            output,
            generation: 0,
            serial: 0,
            route: None,
            reconnect: Reconnect::default(),
            #[cfg(test)]
            output_unavailable: false,
            #[cfg(test)]
            before_start: None,
            touched: BTreeSet::new(),
            created: vec![],
        }
    }

    fn settle_route(&mut self, status: &Value) {
        let stopped = (status["starting"] != true && status["playing"] != true)
            || self.route.is_some_and(|epoch| epoch != self.stop.epoch());
        if self.route.is_some() && stopped {
            self.route = None;
        }
    }

    fn retry_later(&mut self, update: &mut Update) {
        if !self.reconnect.schedule(Instant::now()) {
            update.notice = Some((self.stop.epoch(), OUTPUT_UNAVAILABLE.into()));
        }
    }

    fn reconnect_output(&mut self) -> bool {
        #[cfg(test)]
        if self.output_unavailable {
            return false;
        }
        if self.session.prepare_audition(128, self.output).is_err() {
            return false;
        }
        self.reconnect.connected(Instant::now());
        true
    }

    fn receipt(&mut self, receipt: Value, update: &mut Update) {
        if let Some(epoch) = receipt["output_lost"].as_u64() {
            self.route = None;
            update.output_lost = Some(epoch);
            self.retry_later(update);
            return;
        }
        if receipt["engine"]["failed"] == true {
            self.route = None;
            update.playback_error = Some((
                self.stop.epoch(),
                receipt["error"]
                    .as_str()
                    .unwrap_or("Playback failed.")
                    .into(),
            ));
            return;
        }
        match receipt["kind"].as_str() {
            Some("saved") => {
                if let Some(id) = receipt["operation"].as_str() {
                    update.confirmed.push(id.to_owned());
                }
            }
            Some("external" | "reset" | "error") => {
                self.generation += 1;
                self.cancel();
                update.external = true;
                update.reset |= receipt["kind"] == "reset";
                if receipt["kind"] == "error" {
                    update.drafts = receipt["drafts"].clone();
                    update.error = Some(
                        receipt["error"]
                            .as_str()
                            .unwrap_or("Could not save the change.")
                            .to_string(),
                    );
                }
                self.collect(&receipt);
                self.resolve(update);
            }
            _ => {}
        }
    }

    fn run(mut self, token: String, rx: Receiver<Message>, emit: impl Fn(Update) -> bool) {
        let mut update = Update::default();
        match self.journal.recover(&self.session) {
            Ok(report) => update.recovered = report,
            Err(e) => update.error = Some(format!("Could not verify pending edits. {e:#}")),
        }
        if self.session.status()["token"] != token {
            self.generation += 1;
            update.reset = true;
        } else if update.error.is_none() {
            let _ = self
                .session
                .prepare(128, self.output, philoop_music::Registry::default());
        }
        let mut tick = Instant::now();
        let mut next = None;
        loop {
            update.generation = self.generation;
            update.serial = self.serial;
            update.status = self.session.status();
            update.playback_epoch = self.route;
            self.settle_route(&update.status);
            let active = self.route.is_some();
            if active {
                update.levels = Some(self.session.levels());
                update.feedback = self.session.plugin_feedback();
            }
            let pending = update.status["pending"] != 0;
            if !emit(update) {
                break;
            }
            loop {
                update = Update::default();
                if self.reconnect.due(Instant::now()) && !self.reconnect_output() {
                    self.retry_later(&mut update);
                    if update.notice.is_some() {
                        break;
                    }
                }
                let wait = Duration::from_millis(if pending {
                    2
                } else if active {
                    8
                } else {
                    15
                });
                let req = match next.take().map(Ok).unwrap_or_else(|| rx.recv_timeout(wait)) {
                    Ok(Message::Request(req)) => Some(req),
                    Ok(Message::Workspace) | Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => return,
                };
                if let Some(mut req) = req {
                    while req.input["preview"] == true {
                        let Ok(message) = rx.try_recv() else { break };
                        match message {
                            Message::Request(after)
                                if req.input["gesture"] == after.input["gesture"]
                                    && after.input["preview"] == true =>
                            {
                                req = after
                            }
                            other => {
                                next = Some(other);
                                break;
                            }
                        }
                    }
                    while req.input["jump"] == true {
                        let Ok(message) = rx.try_recv() else { break };
                        match message {
                            Message::Request(after) if after.input["jump"] == true => req = after,
                            other => {
                                next = Some(other);
                                break;
                            }
                        }
                    }
                    if let Some(inspect) = req.inspect {
                        inspect(&mut self, &mut update);
                        if update.output_lost.is_some() {
                            break;
                        }
                        continue;
                    }
                    self.serial = req.serial;
                    update.queued = req.sent.elapsed().max(Duration::from_nanos(1));
                    if let Some(failure) = self.session.take_audio_failure() {
                        self.receipt(failure, &mut update);
                    }
                    let pitch = req.input["op"] == "pitch";
                    let note = req.input["op"] == "play_note";
                    let file = req.input["op"] == "play_file";
                    let audio_request = pitch
                        || note
                        || file
                        || matches!(
                            req.input["op"].as_str(),
                            Some("play" | "seek" | "repeat" | "ride" | "preview_edit")
                        );
                    let handled = self.handle(req.input, req.generation, req.epoch, &mut update);
                    if let Err(e) = handled {
                        if audio_request {
                            if let Some(failure) = self.session.take_audio_failure() {
                                self.receipt(failure, &mut update);
                                break;
                            }
                        }
                        if pitch || note || (file && !self.touched.is_empty()) {
                            let name = if pitch {
                                "Pitch preview"
                            } else if note {
                                "Note preview"
                            } else {
                                "WAV playback"
                            };
                            update.notice = Some((req.epoch, format!("{name} unavailable. {e:#}")));
                        } else {
                            if !file {
                                self.cancel();
                                self.generation += 1;
                            }
                            update.error = Some(format!("{e:#}"));
                        }
                    }
                }
                let mut changed = update.queued != Duration::ZERO;
                if tick.elapsed() >= Duration::from_millis(5) || !changed {
                    tick = Instant::now();
                    for receipt in self.session.poll() {
                        changed = true;
                        self.receipt(receipt, &mut update);
                    }
                }
                if changed || active {
                    break;
                }
            }
        }
    }

    fn cancel(&mut self) {
        let _ = self
            .session
            .command(json!({"op":"cancel","version":self.session.status()["version"]}));
        self.touched.clear();
        self.created.clear();
    }

    fn collect(&mut self, result: &Value) {
        if let Some(edits) = result["edits"].as_array() {
            for edit in edits {
                let path = &edit["path"];
                self.touched.insert((
                    path[0].as_str().unwrap_or_default().into(),
                    path[1].as_str().unwrap_or_default().into(),
                ));
            }
        }
    }
    fn resolve(&mut self, update: &mut Update) {
        for (kind, id) in std::mem::take(&mut self.touched) {
            if !matches!(kind.as_str(), "tracks" | "notes" | "clips") || id.is_empty() {
                update.reset = true;
                continue;
            }
            let object = self.session.object(&kind, &id);
            update.changes.push(Change { kind, id, object });
        }
        update.created.append(&mut self.created);
    }

    fn reference(&mut self, input: &Value, epoch: u64, pitch: f64) -> Result<()> {
        if input["reference_epoch"] != epoch
            || self.stop.epoch() != epoch
            || self.route == Some(epoch)
        {
            return Ok(());
        }
        let rate = self.session.status()["rate"]
            .as_u64()
            .context("Missing reference rate")?;
        self.session.prepare_audition(128, self.output)?;
        if self.stop.epoch() == epoch {
            self.session.audition_voice(
                epoch,
                Arc::new(Reference(pitch, rate)),
                rate * 18 / 100,
            )?;
        }
        Ok(())
    }

    fn play_note(&mut self, input: &Value, epoch: u64) -> Result<()> {
        if input["reference_epoch"] != epoch
            || self.stop.epoch() != epoch
            || self.route == Some(epoch)
        {
            return Ok(());
        }
        let track = input["track"]
            .as_str()
            .context("Missing instrument track")?;
        let note = serde_json::from_value(input["note"].clone()).context("Invalid note")?;
        self.session.prepare_audition(128, self.output)?;
        if self.stop.epoch() == epoch {
            let registry = philoop_music::Registry::default();
            self.session.audition_note(epoch, track, &note, &registry)?;
        }
        Ok(())
    }

    fn handle(
        &mut self,
        input: Value,
        generation: u64,
        epoch: u64,
        update: &mut Update,
    ) -> Result<()> {
        let op = input["op"].as_str().context("Missing action")?;
        if op == "preview_edit" {
            let base = input["base"].as_str().context("Missing revision")?;
            let id = input["operation"].as_str().context("Missing operation")?;
            let after = input["after"].as_str();
            let edits = input["edits"].as_array().context("Missing edits")?;
            if input["replace"] == true {
                return self.session.replace_preview(
                    base,
                    id,
                    after.context("Missing previous tempo")?,
                    edits,
                );
            }
            return self.session.preview_edit(base, id, after, edits);
        }
        if op == "discard_edits" {
            self.session.discard_edits();
            return Ok(());
        }
        if op == "skip_edit" {
            self.session
                .skip_edit(input["operation"].as_str().context("Missing operation")?);
            return Ok(());
        }
        if op == "ride" {
            return self.session.ride(
                input["phase"].as_str().context("Missing phase")?,
                input["edits"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            );
        }
        if op == "cancel" {
            self.cancel();
            return Ok(());
        }
        if matches!(
            op,
            "play" | "seek" | "repeat" | "pitch" | "play_note" | "play_file"
        ) {
            if epoch != self.stop.epoch() {
                return Ok(());
            }
            let draft = input["draft"].as_str();
            if draft.is_some_and(|id| !self.session.has_preview(id)) {
                update.deferred_play = Some((epoch, input));
                return Ok(());
            }
            if matches!(op, "play" | "play_file" | "seek") {
                self.route = Some(epoch)
            }
            ensure!(
                self.generation == generation || input["jump"] == true || draft.is_some(),
                "Song changed. Review the selection before playing."
            );
            if op == "pitch" {
                let pitch = input["pitch"].as_f64().context("Missing reference pitch")?;
                return self.reference(&input, epoch, pitch);
            }
            if op == "play_note" {
                return self.play_note(&input, epoch);
            }
            if self.reconnect.disconnected() && !self.reconnect_output() {
                if self.stop.epoch() == epoch {
                    let stopped = self.stop.stop();
                    self.route = None;
                    update.output_lost = Some(stopped);
                    update.notice = Some((stopped, OUTPUT_UNAVAILABLE.into()));
                }
                return Ok(());
            }
            if op == "play_file" {
                self.session.prepare_audition(128, self.output)?;
            } else if !self.session.prepared() {
                self.session
                    .prepare(128, self.output, philoop_music::Registry::default())
                    .context("Cannot start song playback")?;
            }
            if epoch != self.stop.epoch() {
                return Ok(());
            }
            let mut cmd = input;
            cmd["epoch"] = json!(epoch);
            #[cfg(test)]
            if let Some(block) = self.before_start.take() {
                block();
            }
            let start = match cmd["op"].as_str().unwrap() {
                "play_file" => self.session.audition_wav(
                    epoch,
                    Path::new(cmd["path"].as_str().context("Invalid WAV path")?),
                ),
                _ => self.session.command(cmd).map(drop),
            };
            return match start {
                Err(e) if e.is::<Superseded>() => Ok(()),
                result => result,
            };
        }
        ensure!(
            self.generation == generation,
            "Another edit arrived. Check the changed objects and retry."
        );
        let state = self.session.status();
        let version = &state["version"];
        let preview = input["preview"] == true;
        let mut reference_pitch = None;
        let cmd = if matches!(op, "undo" | "redo") {
            json!({"op":op,"version":version,"target":state[format!("{op}_target")],"gesture":Uuid::new_v4().to_string()})
        } else {
            let edits = if op == "nudge" {
                self.nudge(&input, &state, &mut reference_pitch)?
            } else {
                self.edits(&input)?
            };
            json!({"op":if preview {"audition"}else{"commit"},"version":version,"gesture":input["gesture"],"edits":edits})
        };
        let result = self.session.command(cmd)?;
        self.accept(result, preview, update);
        if let Some(pitch) = reference_pitch {
            if let Err(e) = self.reference(&input, epoch, pitch) {
                update.notice = Some((epoch, format!("Pitch preview unavailable. {e:#}")));
            }
        }
        Ok(())
    }

    fn accept(&mut self, result: Value, preview: bool, update: &mut Update) {
        if let Some(id) = result["operation"].as_str() {
            self.journal.0.lock().unwrap().insert(id.to_owned());
        }
        self.collect(&result);
        if !preview {
            self.resolve(update)
        }
    }

    fn nudge(
        &self,
        input: &Value,
        state: &Value,
        reference_pitch: &mut Option<f64>,
    ) -> Result<Vec<Value>> {
        let kind = input["kind"].as_str().context("Missing nudge target")?;
        let end = state["horizon"].as_u64().context("Missing horizon")?;
        let mut dx = input["dx"].as_i64().context("Missing offset")?;
        let mut dy = input["dy"].as_i64().context("Missing interval")?;
        let mut group = Vec::new();
        for key in input["ids"].as_array().context("Missing selection")? {
            let id = key.as_str().context("Invalid selection")?;
            let object = self.session.object(kind, id);
            let [left, right]: [u64; 2] = serde_json::from_value(object["span"].clone())
                .context("The selection changed before this adjustment.")?;
            dx = dx.clamp(
                -(left as i64),
                i64::try_from(end - right).unwrap_or(i64::MAX),
            );
            let pitch = object["value"]["pitch"].as_i64().unwrap_or_default();
            dy = dy.clamp(-pitch, 127 - pitch);
            group.push((id, object, left, right, pitch));
        }
        let mut edits = vec![];
        for (id, object, left, right, pitch) in group {
            if dx != 0 {
                let span = self.session.retime(
                    &object["value"]["span"],
                    [
                        left.saturating_add_signed(dx),
                        right.saturating_add_signed(dx),
                    ],
                )?;
                edits.push(json!({"path":[kind,id,"span"],"value":span}));
            }
            if dy != 0 && kind == "notes" {
                reference_pitch.get_or_insert((pitch + dy) as f64);
                edits.push(json!({"path":[kind,id,"pitch"],"value":pitch+dy}));
            }
        }
        Ok(edits)
    }

    fn edits(&mut self, input: &Value) -> Result<Vec<Value>> {
        let mut edits = vec![];
        match input["op"].as_str().unwrap() {
            "track" => edits.push(
                json!({"path":["tracks",input["track"],input["field"]],"value":input["value"]}),
            ),
            "erase" => {
                for kind in ["notes", "clips"] {
                    for id in input[kind].as_array().into_iter().flatten() {
                        edits.push(json!({"path":[kind,id]}));
                    }
                }
            }
            "clip" => {
                let id = input["id"].as_str().context("Missing clip")?;
                let old = self.session.object("clips", id);
                let start = input["start"].as_u64().context("Missing start")?;
                let [a, b]: [u64; 2] = serde_json::from_value(old["span"].clone())?;
                let span = self
                    .session
                    .retime(&old["value"]["span"], [start, start + (b - a)])?;
                edits.push(json!({"path":["clips",id,"span"],"value":span}));
            }
            "note" | "notes" => {
                let items = input["items"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(std::slice::from_ref(input));
                let mut new = 0;
                for item in items {
                    let id = item["id"].as_str().context("Missing note ID")?;
                    if item["remove"] == true {
                        edits.push(json!({"path":["notes",id]}));
                    } else if id.is_empty() {
                        if self.created.len() == new {
                            self.created.push(Uuid::new_v4().simple().to_string())
                        }
                        edits.push(json!({"path":["notes",self.created[new]],"value":{"instrument":item["instrument"],"pitch":item["pitch"],"velocity":item["velocity"],"span":item["span"]}}));
                        new += 1;
                    } else {
                        for key in ["pitch", "velocity"] {
                            edits.push(json!({"path":["notes",id,key],"value":item[key]}));
                        }
                        if item["move"] == true {
                            let old = self.session.object("notes", id);
                            let span = self.session.retime(
                                &old["value"]["span"],
                                serde_json::from_value(item["span"].clone())?,
                            )?;
                            edits.push(json!({"path":["notes",id,"span"],"value":span}));
                        }
                    }
                }
                self.created.truncate(new);
            }
            _ => bail!("Unknown edit"),
        }
        Ok(edits)
    }
}

struct Reference(f64, u64);
impl Voice for Reference {
    fn sample(&self, age: u64) -> [f32; 2] {
        let t = age as f64 / self.1 as f64;
        let envelope = (t * 200.).min(1.).min(((0.18 - t) * 100.).max(0.));
        let hz = 440. * 2f64.powf((self.0 - 69.) / 12.);
        [(0.08 * envelope * (std::f64::consts::TAU * hz * t).sin()) as f32; 2]
    }
}
