//! Persistent stereo execution for resolved events. No project or device is
//! required for manual rendering. [`Session::submit`] validates edits on the
//! scheduling thread. Preparing streamed audio can block that thread.
use anyhow::{ensure, Context, Result};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc,
    },
    thread::JoinHandle,
};

#[cfg(feature = "devices")]
#[doc(hidden)]
pub mod bridge;
mod driver;
mod dsp;
mod horizon;
mod latency;
mod media;
#[cfg(feature = "devices")]
mod preroll;
mod timeline;
pub use driver::Timing;
use dsp::{Bus, Change};
pub use dsp::{Delay, Patch};
use horizon::Jump;
use latency::{Alignment, Routing};
use media::{Bank, Sound};
use timeline::Timeline;

pub const MAX_BUSES: usize = 2048;
/// Maximum number of frames the mixer may have to render before Play.
pub const MAX_PLUGIN_LATENCY: usize = 65536;
pub(crate) const MIX_FRAMES: usize = 128;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_SIMULTANEOUS_EVENTS: i32 = 512;
pub const MAX_STREAMS: usize = 1024;
pub const MAX_SIMULTANEOUS_STREAMS: usize = 128;
const QUEUE: usize = 128;
type Stereo = [f32; 2];

/// Only Device opens hardware. Paced runs a separate wall-clock sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    Manual,
    Paced,
    Device,
}

/// Trusted native kernel. No locks, allocation, I/O, panic or unbounded work.
/// The same age must give the same sample, including after a seek.
pub trait Voice: Send + Sync {
    fn sample(&self, age: u64) -> Stereo;
}

/// Trusted stream processor. Same real-time restrictions as Voice, including
/// reset. Clear history logically, never by traversing a delay line.
pub trait Effect: Send + std::any::Any {
    /// Called once before installation on a manually pulled, unpaced output.
    fn prepare_manual(&mut self) {}
    /// Detail for a failed manual render, read after processing has stopped.
    fn fault_detail(&self) -> Option<&str> {
        None
    }
    /// Fixed processing delay in frames, declared when the insert is installed.
    fn latency_samples(&self) -> u32 {
        0
    }
    fn tick(&mut self, position: u64, input: Stereo) -> Stereo;
    /// Frames available before the next transport turn or command boundary,
    /// including this one. Block processors must never advance beyond it.
    fn tick_span(&mut self, position: u64, input: Stereo, _remaining: usize) -> Stereo {
        self.tick(position, input)
    }
    /// Process consecutive frames in place, stopping before any command or transport turn.
    /// On failure return the length of the valid prefix and the cause.
    fn process_block(
        &mut self,
        position: u64,
        frames: &mut [Stereo],
    ) -> Result<(), (usize, Fault)> {
        let len = frames.len();
        for (i, frame) in frames.iter_mut().enumerate() {
            *frame = self.tick_span(position + i as u64, *frame, len - i);
        }
        Ok(())
    }
    /// Process ringing audio with the playhead held at the last song frame.
    /// Report failures with the same prefix semantics as `process_block`.
    fn process_tail(&mut self, position: u64, frames: &mut [Stereo]) -> Result<(), (usize, Fault)> {
        let len = frames.len();
        for (i, frame) in frames.iter_mut().enumerate() {
            *frame = self.tick_span(position, *frame, len - i);
        }
        Ok(())
    }
    fn reset(&mut self);
    /// Repeat started over at `position`. Keep ringing, as effects do at a
    /// DAW's loop point, and follow any automation from `position`.
    fn relocate(&mut self, _position: u64) {}
    /// The route ended and only tails ring from here. End held notes and
    /// start nothing new. Later ticks repeat the last position.
    fn ring_out(&mut self) {}
    /// What the transport plays from here on, for an effect that tells a
    /// plugin about the loop: given when playback starts and whenever
    /// Repeat, the range it repeats or the end of the song changes.
    fn transport(&mut self, _playhead: &Playhead) {}
    /// The track the effect is on changed its name or colour. Never
    /// allocate or block here.
    fn track(&mut self, _info: &crate::pact::spec::TrackInfo) {}
    /// If present, the mapping must remain fixed for this insert's lifetime.
    fn controls(&mut self) -> Option<&mut dyn Controls> {
        None
    }
}

/// What the transport plays, for effects that follow it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Playhead {
    /// The frames Repeat plays over and over: the range it repeats, or the
    /// song up to its end. None with Repeat off.
    pub looping: Option<[u64; 2]>,
}

/// An optional named control surface on a trusted effect. Only discovery
/// runs on the writer. The engine validates names and resolves indices there.
pub trait Controls {
    fn names(&self) -> BTreeMap<String, usize>;
    fn set(&mut self, index: usize, value: f64, ramp: u32);
    /// Temporarily take a parameter out of automation, then return it to
    /// the current point of the curve on release.
    fn override_value(&mut self, _index: usize, _value: Option<f64>) {}
}

#[derive(Clone)]
pub enum Source {
    /// Unit playback speed, converting the WAV rate to the session rate.
    Media(u64),
    /// Signed playback speed. Zero holds the offset. Pitch follows speed.
    Varispeed {
        media: u64,
        speed: f64,
    },
    Voice(Arc<dyn Voice>),
}

/// Half-open interval in session frames. Offset counts source frames.
/// Fade lengths count session frames, including both endpoints.
/// Include an instrument's release in stop and count it in `release`.
/// A note that has ended by a loop point finishes its release after
/// Repeat starts over. Anything else stops at the loop point.
#[derive(Clone)]
pub struct Hit {
    pub id: u64,
    pub bus: u64,
    pub start: u64,
    pub stop: u64,
    pub offset: u64,
    pub fade_in: u64,
    pub fade_out: u64,
    pub release: u64,
    pub level: Stereo,
    pub source: Source,
}

/// Bus parents must already exist. Inputs sum before inserts and then
/// pass through the two independent linear trims.
pub enum Edit {
    Bus {
        id: u64,
        parent: Option<u64>,
        level: Stereo,
    },
    Level {
        id: u64,
        level: Stereo,
        ramp: u32,
    },
    /// Wet/dry mix for a bus's insert effect (`0.0` dry ..= `1.0` wet).
    Mix {
        id: u64,
        mix: f32,
        ramp: u32,
    },
    /// Optional per-frame wet fraction. The patch receives the manual
    /// fraction as input, independently of the insert's DSP history.
    MixAutomation {
        id: u64,
        patch: Option<Box<Patch>>,
    },
    /// Explicit DAG routing `(target_bus, linear_gain)` for a bus; every target
    /// must have been created before `id`. `None` restores `parent` routing.
    Sends {
        id: u64,
        sends: Option<Vec<(u64, f32)>>,
    },
    /// Rewire a prepared patch on a bus while retaining compatible DSP
    /// history from its former slot, including when two inserts swap.
    Patch {
        id: u64,
        previous: Option<u64>,
        patch: Box<Patch>,
    },
    Insert {
        id: u64,
        effect: Box<dyn Effect>,
    },
    Control {
        id: u64,
        name: String,
        value: f64,
        ramp: u32,
    },
    ControlOverride {
        id: u64,
        name: String,
        value: Option<f64>,
    },
    /// Remove the insert and its history. To keep tails use [`Patch::bypass`]
    /// with [`Edit::Patch`] and the previous slot.
    Bypass {
        id: u64,
    },
    /// Measure the bus's output after its level for `Session::peaks`,
    /// from the block where this revision applies. It stays on.
    Meter {
        id: u64,
    },
    /// Tell the bus's insert about its track: a new name or colour.
    Track {
        id: u64,
        info: Box<crate::pact::spec::TrackInfo>,
    },
    Put(Hit),
    /// Reschedule an existing sound without changing its source or offset.
    /// As in [`Hit`], stop includes the release. Replace the hit instead if
    /// a voice needs a different envelope or its own timing changes.
    Retime {
        id: u64,
        start: u64,
        stop: u64,
        release: u64,
    },
    Remove(u64),
}

#[derive(Default)]
struct Fence {
    epoch: AtomicU64,
    #[cfg(feature = "devices")]
    link: std::sync::OnceLock<Arc<bridge::Link>>,
}

/// A newer Stop superseded this transport request. A caller following
/// that Stop can ignore this refusal without hiding media or output errors.
#[derive(Debug)]
pub struct Superseded(pub &'static str);

impl std::fmt::Display for Superseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Superseded {}

/// Capture epoch at user intent, before deferring any start or seek.
#[derive(Default, Clone)]
pub struct Stop(Arc<Fence>);
impl Stop {
    pub fn epoch(&self) -> u64 {
        self.0.epoch.load(SeqCst)
    }
    pub fn stop(&self) -> u64 {
        let next = self.0.epoch.fetch_add(1, SeqCst) + 1;
        #[cfg(feature = "devices")]
        if let Some(link) = self.0.link.get() {
            link.fence(next);
        }
        next
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    MissingPage,
    NonFinite,
    Plugin,
    Underrun,
    WorkerLost,
}

/// Consistent snapshot at an output boundary. Position is the next frame.
#[derive(Clone, Copy, Default, Debug, serde::Serialize)]
pub struct Status {
    pub revision: u64,
    pub clock: u64,
    pub position: u64,
    pub visit: usize,
    pub iteration: u64,
    pub repeat: bool,
    /// After its last visit the route lets tails ring out.
    pub ring: bool,
    /// The frame where such a route ended. From here nothing new starts
    /// and effects hold the frame before it while their tails decay.
    pub ended_at: Option<u64>,
    pub playing: bool,
    pub starting: bool,
    pub epoch: u64,
    pub applied_at: u64,
    pub misses: u64,
    pub gaps: u64,
    pub failed: bool,
    pub fault: Option<Fault>,
    pub fault_at: u64,
    pub max_process_ns: u64,
    pub capture_dropped: u64,
    pub started_at: u64,
    /// The wall-clock render thread obtained real-time priority. Device
    /// output also requires that the device thread reported no refusal.
    pub realtime: bool,
}

struct Event {
    bus: usize,
    start: u64,
    stop: u64,
    offset: u64,
    fade_in: u64,
    fade_out: u64,
    release: u64,
    level: Stereo,
    sound: Sound,
    resampled: bool,
}

/// A revision owns timing independently of its immutable audio source.
/// Only streams need a new read head when they move.
#[derive(Clone)]
struct Scheduled<E = Arc<Event>> {
    event: E,
    start: u64,
    stop: u64,
    release: u64,
}

impl From<Arc<Event>> for Scheduled {
    fn from(event: Arc<Event>) -> Self {
        Self {
            start: event.start,
            stop: event.stop,
            release: event.release,
            event,
        }
    }
}

impl<E> Scheduled<E> {
    fn with_event<T>(&self, event: T) -> Scheduled<T> {
        Scheduled {
            event,
            start: self.start,
            stop: self.stop,
            release: self.release,
        }
    }
}

impl Scheduled<&Event> {
    /// How loud this sound carries on `age` frames after a pass that
    /// ended at `c.end`. A note that had ended keeps releasing. A held note
    /// fades out over `declick` frames, unless it sounds again where the
    /// loop starts over. Clips and samples stop, and so do streams, whose
    /// pages follow the playhead.
    fn carried(&self, c: &Carry, declick: u64) -> Option<f32> {
        let age = c.at - c.end;
        if self.start >= c.end || matches!(self.event.sound, Sound::Stream(_)) {
            None
        } else if self.stop - self.release <= c.end {
            Some(1.)
        } else {
            let again = c
                .restart
                .is_some_and(|r| (self.start..self.stop).contains(&r));
            (matches!(self.event.sound, Sound::Voice(_)) && age < declick && !again)
                .then(|| (declick - age) as f32 / (declick + 1) as f32)
        }
    }
    fn sample(&self, frame: u64) -> Option<Stereo> {
        self.event.sample(frame - self.start, self.stop - frame - 1)
    }
}

impl Event {
    fn sample(&self, age: u64, left: u64) -> Option<Stereo> {
        let sample = self.sound.sample(age, self.offset)?;
        if self.resampled {
            return Some(std::array::from_fn(|i| {
                let gain = self.level[i] as f64;
                let level = if age < self.fade_in.saturating_sub(1) {
                    gain / (self.fade_in - 1) as f64 * age as f64
                } else if left < self.fade_out {
                    if left == 0 {
                        0.
                    } else {
                        let duration = self.fade_out - 1;
                        -gain / duration as f64 * (duration - left) as f64 + gain
                    }
                } else {
                    gain
                };
                (sample[i] * level) as f32
            }));
        }
        let scale = if age < self.fade_in {
            age as f32 / (self.fade_in - 1) as f32
        } else if left < self.fade_out {
            left as f32 / (self.fade_out - 1) as f32
        } else {
            1.0
        };
        let [l, r] = sample.map(|x| x as f32);
        Some([l * self.level[0] * scale, r * self.level[1] * scale])
    }
}

#[derive(Default)]
struct Route {
    visits: Arc<[[u64; 2]]>,
    wrap: Option<u64>,
    solo: Option<Arc<Event>>,
    pins: media::Leases,
    ring: bool,
    carry: [Option<Carry>; CARRIES],
}

/// Earlier passes that still ring. More than this many cut the oldest.
const CARRIES: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// Effects start fresh and instruments strike the notes that sound
    /// where it starts.
    Cold,
    /// A playing mix goes on, as at the loop point.
    Jump,
    /// A playing song takes the new route where it is, as a jump would.
    Keep,
}

fn place(position: u64, visits: &[[u64; 2]]) -> (usize, u64) {
    if let Some(visit) = visits
        .iter()
        .position(|[a, b]| (*a..*b).contains(&position))
    {
        return (visit, position);
    }
    let [a, b] = visits[0];
    (
        0,
        if position < a {
            a
        } else {
            a + (position - a) % (b - a)
        },
    )
}

#[derive(Clone, Copy)]
struct Carry {
    at: u64,
    end: u64,
    restart: Option<u64>,
}

/// A replacement clock for the current route. The writer maps the next
/// audible frame and prepares any streams before publishing the revision.
pub struct Tempo<'a> {
    pub visits: Arc<[[u64; 2]]>,
    pub wrap: Option<u64>,
    pub frame: &'a dyn Fn(u64) -> Result<u64>,
}

struct TempoChange {
    serial: u64,
    visits: Arc<[[u64; 2]]>,
    wrap: Option<u64>,
    frame: Arc<AtomicU64>,
}

enum Command {
    Revision {
        revision: u64,
        timeline: Timeline,
        changes: Vec<Change>,
        alignment: Option<Box<Alignment>>,
        preparation: Option<Preparation>,
        tempo: Option<Box<TempoChange>>,
        /// The empty buses a whole new graph builds on. The running ones
        /// travel back in their place.
        layout: Option<Vec<Bus>>,
    },
    Start {
        epoch: u64,
        serial: u64,
        route: Route,
        repeat: bool,
        visit: usize,
        frame: u64,
        entry: Entry,
        _previous: media::Leases,
        activate: Option<media::Leases>,
    },
    Repeat(u64, bool),
    Wrap(u64, u64),
}

// SAFETY: New stream leases live on the writer. Replaced leases accompany the
//   command until retirement, so even a stalled writer cannot release pages
//   from under the renderer. A rejected preparation returns as a no-op.
struct Preparation {
    _previous: media::Leases,
    canceled: Arc<AtomicBool>,
}

#[cfg(feature = "devices")]
#[derive(Debug, PartialEq, Eq)]
enum DeviceStep {
    Waiting,
    Preroll,
    Output,
}

struct Engine {
    horizon: Arc<horizon::Horizon>,
    declick: u64,
    stop: Stop,
    buses: Vec<Bus>,
    alignment: Alignment,
    timeline: Timeline,
    route: Route,
    pending: Consumer<Command>,
    retired: Producer<Command>,
    state: Status,
    started: u64,
    played_epoch: Option<u64>,
    /// The output frame where the latest accepted start begins. Device
    /// output plays it at once and skips the audio queued before it.
    #[cfg(feature = "devices")]
    cut: Option<u64>,
    #[cfg(feature = "devices")]
    preroll: preroll::Pool,
}

impl Engine {
    fn claim(&mut self) {
        let s = &mut self.state;
        let count = self.horizon.claim();
        debug_assert!(count <= self.retired.slots());
        let epoch = self.stop.epoch();
        if epoch != s.epoch {
            s.playing = false;
            s.epoch = epoch;
        }
        // SAFETY: Snapshot the queue once. Every consumed envelope returns through
        //   the reverse ring with all displaced ownership, even stale starts.
        //   Inserts that follow the transport hear any change to it after.
        let told = count > 0;
        for _ in 0..count {
            let mut cmd = self.pending.pop().expect("published command");
            match &mut cmd {
                Command::Revision {
                    revision,
                    timeline,
                    changes,
                    alignment,
                    preparation,
                    tempo,
                    layout,
                } => {
                    if !preparation
                        .as_ref()
                        .is_some_and(|p| p.canceled.load(SeqCst))
                    {
                        std::mem::swap(&mut self.timeline, timeline);
                        let mut relocated = false;
                        if let Some(next) = tempo {
                            self.started = next.serial;
                            if s.playing && self.route.solo.is_none() {
                                std::mem::swap(&mut self.route.visits, &mut next.visits);
                                self.route.wrap = next.wrap;
                                self.route.carry = Default::default();
                                let [a, b] = self.route.visits[s.visit];
                                s.position = next.frame.load(SeqCst).clamp(a, b - 1);
                                relocated = true;
                            }
                        }
                        if let Some(buses) = layout.as_mut() {
                            std::mem::swap(&mut self.buses, buses);
                            self.route.carry = Default::default();
                        }
                        if let Some(plan) = alignment {
                            std::mem::swap(&mut self.alignment, plan);
                        }
                        if alignment.is_some() || relocated {
                            self.alignment.restart(*s, self.route.solo.is_some());
                        }
                        for change in changes.iter_mut() {
                            change.carry(&mut self.buses);
                        }
                        for change in changes {
                            if s.playing && layout.is_none() && alignment.is_none() && !relocated {
                                if let Change::Insert(i, Some(next), None) = change {
                                    let head = self.alignment.ahead.as_ref().unwrap_or(s);
                                    if head.ended_at.is_some() {
                                        next.ring_out();
                                    } else {
                                        let lag =
                                            self.alignment.buses.get(*i).map_or(0, |b| b.lag());
                                        next.relocate(head.position.saturating_sub(lag as u64));
                                    }
                                }
                            }
                            change.apply(&mut self.buses);
                        }
                        if (layout.is_some() || alignment.is_some() || relocated) && s.playing {
                            for bus in &mut self.buses {
                                if relocated {
                                    bus.settle_level();
                                }
                                if layout.is_none() {
                                    bus.reset();
                                }
                                if s.ended_at.is_some() {
                                    bus.ring_out();
                                } else {
                                    bus.relocate(s.position);
                                }
                            }
                        }
                        s.revision = *revision;
                        s.applied_at = s.clock;
                    }
                }
                Command::Start {
                    epoch: e,
                    serial,
                    route,
                    repeat,
                    visit,
                    frame,
                    entry,
                    activate,
                    ..
                } => {
                    self.started = *serial;
                    let keep = *entry == Entry::Keep;
                    let running = matches!(entry, Entry::Jump | Entry::Keep)
                        && s.playing
                        && self.played_epoch == Some(epoch)
                        && self.route.solo.is_none();
                    if epoch == *e && !s.failed && (running || !keep) {
                        if let Some(leases) = activate {
                            for pins in leases.values() {
                                pins.activate();
                            }
                        }
                        if keep {
                            (*visit, *frame) = place(s.position, &route.visits);
                        }
                        let moved = !keep || *frame != s.position;
                        self.played_epoch = Some(epoch);
                        std::mem::swap(&mut self.route, route);
                        if running {
                            std::mem::swap(&mut self.route.carry, &mut route.carry);
                            if moved && s.ended_at.is_none() {
                                carry(&mut self.route.carry, s.position, Some(*frame));
                            }
                        }
                        s.position = *frame;
                        s.visit = *visit;
                        s.repeat = *repeat;
                        s.ring = self.route.ring;
                        s.ended_at = None;
                        s.playing = true;
                        if !keep {
                            s.iteration = 0;
                            s.started_at = s.clock;
                            #[cfg(feature = "devices")]
                            {
                                self.cut = Some(s.clock);
                                if self.alignment.ahead.is_some()
                                    && self.stop.0.link.get().is_some()
                                {
                                    for bus in &mut self.buses {
                                        bus.peak = [0.; 2];
                                    }
                                }
                            }
                        }
                        if running && self.alignment.buses.is_empty() {
                            if moved {
                                for bus in &mut self.buses {
                                    bus.relocate(*frame);
                                }
                            }
                        } else {
                            self.alignment.restart(*s, self.route.solo.is_some());
                            self.route.carry = Default::default();
                            for bus in &mut self.buses {
                                bus.settle_level();
                                bus.restart(*frame);
                            }
                        }
                    }
                }
                Command::Repeat(e, on) => {
                    if epoch == *e && s.repeat != *on {
                        s.repeat = *on;
                        self.alignment
                            .follow_loop(*s, &mut self.buses, &mut self.route);
                    }
                }
                Command::Wrap(e, end) => {
                    if epoch == *e && self.route.wrap.is_some_and(|old| old != *end) {
                        self.route.wrap = Some(*end);
                        if s.repeat {
                            self.alignment
                                .follow_loop(*s, &mut self.buses, &mut self.route);
                        }
                    }
                }
            }
            // SAFETY: The only other endpoint frees slots.
            self.retired.push(cmd).unwrap_or_else(|_| unreachable!());
        }
        if told {
            self.tell_transport();
        }
    }
    fn playhead(&self) -> Playhead {
        let s = &self.state;
        let looping = if s.repeat {
            match self.route.wrap {
                Some(end) => Some([0, end]),
                None => self.route.visits.get(s.visit).copied(),
            }
        } else {
            None
        };
        Playhead { looping }
    }
    fn tell_transport(&mut self) {
        let playhead = self.playhead();
        for bus in &mut self.buses {
            bus.transport(&playhead);
        }
    }
    fn project(&self, frames: usize) {
        let audible = self.alignment.ahead.as_ref().map(|_| {
            let mut head = self.state;
            if self.alignment.warm == 0 {
                head.advance_by(&self.route.visits, self.route.wrap, frames as u64);
            }
            head.position
        });
        self.horizon.open(
            self.input(),
            (&self.route.visits, self.route.wrap),
            self.started,
            frames,
            audible,
        );
    }
    fn boundary(&mut self, frames: usize) {
        self.claim();
        self.project(frames);
    }
    #[cfg(feature = "devices")]
    fn accept(&mut self) {
        self.boundary(0);
    }
    #[cfg(feature = "devices")]
    fn device_block(&mut self, out: &mut [Stereo], burst: usize) -> DeviceStep {
        self.claim();
        if self.state.playing {
            let pos = self.input().position;
            let (end, _) = self.input().turn(&self.route.visits, self.route.wrap);
            let span = (end - pos).min(out.len() as u64);
            let mut ready = true;
            let mut check = |event: &Event| ready &= event.device_ready(pos, span, burst);
            if let Some(solo) = &self.route.solo {
                check(solo);
            } else if self.input().ended_at.is_none() {
                self.timeline.active(pos, &mut |e| check(e.event));
            }
            if !ready {
                self.project(0);
                return DeviceStep::Waiting;
            }
        }
        self.project(self.next_span(out.len()));
        if self.render(out) {
            DeviceStep::Output
        } else {
            DeviceStep::Preroll
        }
    }
    fn next_span(&self, len: usize) -> usize {
        if self.alignment.warm == 0 || !self.state.playing {
            return len;
        }
        let head = self.input();
        let (end, _) = head.turn(&self.route.visits, self.route.wrap);
        len.min(MIX_FRAMES)
            .min(self.alignment.warm)
            .min((end - head.position).min(len as u64) as usize)
    }
    fn input(&self) -> &Status {
        self.alignment.ahead.as_ref().unwrap_or(&self.state)
    }
    /// Walk the schedule once per block. Keep the earliest failed frame
    /// across hits, including a later hit failing before an earlier one.
    fn gather(&mut self, mut len: usize) -> (usize, Fault) {
        let input = self.alignment.ahead.as_ref().unwrap_or(&self.state);
        let mut fault = Fault::NonFinite;
        if input.ended_at.is_none() {
            let pos = input.position;
            self.timeline.overlapping(pos, pos + len as u64, &mut |e| {
                let bus = &mut self.buses[e.event.bus];
                for frame in e.start.max(pos)..e.stop.min(pos + len as u64) {
                    let offset = (frame - pos) as usize;
                    match e.sample(frame) {
                        Some(x) if finite(x) => bus.add(offset, x),
                        bad => {
                            len = offset;
                            fault = if bad.is_some() {
                                Fault::NonFinite
                            } else {
                                Fault::MissingPage
                            };
                            break;
                        }
                    }
                }
            });
        }
        for slot in &mut self.route.carry {
            let Some(c) = slot else { continue };
            let mut offset = 0;
            while offset < len {
                let mut ringing = false;
                self.timeline.active(c.at, &mut |e| {
                    if let Some(gain) = e.carried(c, self.declick) {
                        ringing = true;
                        if let Some(x) = e.sample(c.at).filter(|x| finite(*x)) {
                            self.buses[e.event.bus].add(offset, x.map(|v| v * gain));
                        } else {
                            len = offset;
                            fault = Fault::NonFinite;
                        }
                    }
                });
                c.at += 1;
                if !ringing {
                    *slot = None;
                    break;
                }
                offset += 1;
            }
        }
        (len, fault)
    }
    /// Each stage may shorten the playable prefix. Even if a later input
    /// failed, earlier frames must still pass through every downstream bus.
    fn mix(&mut self, out: &mut [Stereo]) -> Result<(), (usize, Fault)> {
        if let Some(event) = &self.route.solo {
            for (i, frame) in out.iter_mut().enumerate() {
                let at = self.state.position + i as u64;
                *frame = event
                    .sample(at - event.start, event.stop - at - 1)
                    .ok_or((i, Fault::MissingPage))?;
                if !finite(*frame) {
                    return Err((i, Fault::NonFinite));
                }
            }
            return Ok(());
        }
        let (mut len, mut fault) = self.gather(out.len());
        let mut total = [[0.0f64; 2]; MIX_FRAMES];
        let tail = self.input().ended_at;
        let pos = tail.map_or(self.input().position, |end| end - 1);
        if !self.alignment.buses.is_empty() {
            self.alignment.clock.record(pos, tail.is_some(), len);
            for (bus, delays) in self.buses.iter_mut().zip(&mut self.alignment.buses) {
                bus.delay_hits(delays, len);
            }
        }
        #[cfg(feature = "devices")]
        if self.alignment.warm != 0 {
            self.preroll.run(
                &mut self.buses,
                &mut self.alignment,
                pos,
                tail.is_some(),
                len,
            )?;
        }
        let mut i = self.buses.len();
        while i != 0 {
            i -= 1;
            #[cfg(feature = "devices")]
            let processed = self.preroll.next(&mut i, &mut out[..len]);
            #[cfg(not(feature = "devices"))]
            let processed = None;
            let (targets, rest) = self.buses.split_at_mut(i);
            let bus = &mut rest[0];
            let mut delays = self.alignment.buses.get_mut(i);
            if processed.is_none() && bus.idle() && delays.as_ref().is_none_or(|d| !d.pending()) {
                continue;
            }
            let result = match processed {
                Some(result) => result,
                None => bus.process(
                    pos,
                    tail.is_some(),
                    &mut out[..len],
                    delays.as_deref_mut(),
                    &self.alignment.clock,
                ),
            };
            if let Err((valid, cause)) = result {
                len = valid;
                fault = cause;
            }
            let frames = &out[..len];
            if let Some(sends) = &bus.sends {
                for (edge, &(target, gain)) in sends.iter().enumerate() {
                    if gain != 0.0 || delays.is_some() {
                        for (j, &x) in frames.iter().enumerate() {
                            let x = delays.as_mut().map_or(x, |d| d.route(edge, x));
                            targets[target].add(j, x.map(|v| v * gain));
                        }
                    }
                }
            } else if let Some(parent) = bus.parent {
                let target = &mut targets[parent];
                if let Some(d) = delays.filter(|d| d.routed_delay(0)) {
                    for (j, &x) in frames.iter().enumerate() {
                        target.add(j, d.route(0, x));
                    }
                } else {
                    target.add_block(frames);
                }
            } else {
                for (sum, &frame) in total.iter_mut().zip(frames) {
                    let x = delays.as_mut().map_or(frame, |d| d.route(0, frame));
                    sum[0] += x[0] as f64;
                    sum[1] += x[1] as f64;
                }
            }
        }
        for (i, frame) in out[..len].iter_mut().enumerate() {
            *frame = total[i].map(|x| x as f32);
            if !finite(*frame) {
                return Err((i, Fault::NonFinite));
            }
        }
        if len < out.len() {
            return Err((len, fault));
        }
        Ok(())
    }
    fn advance(&mut self, frames: usize) {
        let visits = &self.route.visits;
        let wrap = self.route.wrap;
        let jump = if let Some(input) = &mut self.alignment.ahead {
            if self.alignment.warm != 0 {
                self.alignment.warm -= frames;
            } else if self.state.advance_by(visits, wrap, frames as u64) == Jump::Visit {
                self.alignment.restart(self.state, false);
                self.route.carry = Default::default();
                for bus in &mut self.buses {
                    bus.restart(self.state.position);
                }
                self.tell_transport();
                return;
            }
            let turn = input.turn(visits, wrap).0;
            match input.advance_by(visits, wrap, frames as u64) {
                Jump::Visit => {
                    input.ended_at = Some(turn);
                    input.position = turn;
                    Jump::End(turn)
                }
                other => other,
            }
        } else {
            self.state.advance_by(visits, wrap, frames as u64)
        };
        self.alignment.clock.jump = jump;
        let pos = self.input().position;
        match jump {
            Jump::None => {}
            Jump::Visit => {
                for bus in &mut self.buses {
                    bus.restart(self.state.position);
                }
                self.tell_transport();
            }
            Jump::Loop(end) => {
                carry(&mut self.route.carry, end, Some(pos));
                for (i, bus) in self.buses.iter_mut().enumerate() {
                    if self.alignment.buses.get(i).is_none_or(|b| b.lag() == 0) {
                        bus.relocate(pos);
                    }
                }
            }
            Jump::End(end) => {
                carry(&mut self.route.carry, end, None);
                for (i, bus) in self.buses.iter_mut().enumerate() {
                    if self.alignment.buses.get(i).is_none_or(|b| b.lag() == 0) {
                        bus.ring_out();
                    }
                }
            }
        }
    }
    fn process(&mut self, out: &mut [Stereo]) {
        while !self.render_block(out) {}
    }
    fn render_block(&mut self, out: &mut [Stereo]) -> bool {
        self.claim();
        self.project(self.next_span(out.len()));
        self.render(out)
    }
    /// Hand out each metered bus's peak since the last call and start it
    /// over. Bounded by the bus count. No allocation, lock or system call.
    fn take_peaks(&mut self, mut each: impl FnMut(usize, Stereo)) {
        for (i, bus) in self.buses.iter_mut().enumerate() {
            if bus.meter {
                each(i, std::mem::take(&mut bus.peak));
            }
        }
    }
    /// Return false after a pre-roll block. Service media and queued commands
    /// again before proceeding, without advancing the audible clock.
    fn render(&mut self, out: &mut [Stereo]) -> bool {
        let mut written = 0;
        while self.state.playing && written < out.len() {
            let warm = self.alignment.warm;
            let input = self.input();
            let (turn, _) = input.turn(&self.route.visits, self.route.wrap);
            let mut len = (out.len() - written).min(MIX_FRAMES);
            if warm != 0 {
                len = len.min(warm);
            } else if self.alignment.ahead.is_some() {
                let (end, _) = self.state.turn(&self.route.visits, self.route.wrap);
                len = (end - self.state.position).min(len as u64) as usize;
            }
            let len = (turn - input.position).min(len as u64) as usize;
            if let Err((valid, fault)) = self.mix(&mut out[written..written + len]) {
                self.advance(valid);
                if warm == 0 {
                    written += valid;
                }
                self.state.failed = true;
                self.state.playing = false;
                self.state.fault = Some(fault);
                self.state.fault_at = self.state.clock + written as u64;
                self.state.gaps += (out.len() - written) as u64;
                break;
            }
            self.advance(len);
            if warm == 0 {
                written += len;
            } else if written == 0 {
                return false;
            }
        }
        out[written..].fill([0.; 2]);
        self.state.clock += out.len() as u64;
        true
    }
}

fn finite(x: Stereo) -> bool {
    x.into_iter().all(f32::is_finite)
}

fn carry(slots: &mut [Option<Carry>; CARRIES], end: u64, restart: Option<u64>) {
    if let Some(slot) = slots
        .iter_mut()
        .max_by_key(|c| c.map_or(u64::MAX, |c| c.at - c.end))
    {
        *slot = Some(Carry {
            at: end,
            end,
            restart,
        });
    }
}

type EventChanges = BTreeMap<u64, Option<Arc<Event>>>;

type Move = (u64, u64, u64, u64);

enum ScheduleUpdate {
    Ordinary,
    Retime(Vec<Move>),
    Gates(Vec<u64>),
}

/// Merge an ordered batch with the writer's hit index in one pass. Only
/// moving streams need independent read heads and a staged media change.
fn dense_retime(
    events: &BTreeMap<u64, Scheduled>,
    moves: &[Move],
    streams: &mut EventChanges,
    tempo: bool,
) -> Result<Vec<(u64, Scheduled<()>)>> {
    let mut hits = Vec::with_capacity(events.len());
    let mut edits = moves.iter().copied().peekable();
    for (&id, prior) in events {
        let edit = edits.next_if(|m| m.0 == id);
        let (_, start, stop, release) =
            edit.unwrap_or((id, prior.start, prior.stop, prior.release));
        if (edit.is_some() || tempo) && matches!(prior.event.sound, Sound::Stream(_)) {
            streams.insert(id, Some(prior.event.retime(start, stop, release)?));
        } else if edit.is_some() {
            prior.event.check_time(start, stop, release)?;
        }
        hits.push((
            id,
            Scheduled {
                event: (),
                start,
                stop,
                release,
            },
        ));
    }
    if let Some((id, ..)) = edits.next() {
        anyhow::bail!("unknown hit {id}");
    }
    Ok(hits)
}

/// Single scheduling owner. Clone only the independent stop handle.
pub struct Session {
    horizon: Arc<horizon::Horizon>,
    block: usize,
    stop: Stop,
    revision: u64,
    serial: u64,
    requested: u64,
    requested_frame: u64,
    timeline: Timeline,
    events: BTreeMap<u64, Scheduled>,
    buses: BTreeMap<u64, usize>,
    routing: Routing,
    metered: BTreeMap<u64, usize>,
    controls: BTreeMap<u64, BTreeMap<String, usize>>,
    media: Bank,
    visits: Arc<[[u64; 2]]>,
    send: Producer<Command>,
    outstanding: usize,
    retired: Consumer<Command>,
    manual: Option<Engine>,
    capture: Option<Consumer<Stereo>>,
    feedback: Arc<driver::Feedback>,
    worker: Option<JoinHandle<()>>,
}

impl Session {
    pub fn new(rate: u32, block: usize, output: Output) -> Result<Self> {
        Self::with_stop(rate, block, output, Stop::default())
    }
    pub fn with_stop(rate: u32, block: usize, output: Output, stop: Stop) -> Result<Self> {
        Self::open(rate, block, output, stop, None)
    }
    fn open(
        rate: u32,
        block: usize,
        output: Output,
        stop: Stop,
        _binary: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        ensure!(
            (1..=384000).contains(&rate) && (1..=4096).contains(&block),
            "invalid rate or block"
        );
        let (send, pending) = RingBuffer::new(QUEUE);
        let (back, retired) = RingBuffer::new(QUEUE);
        let feedback = Arc::new(driver::Feedback::default());
        let horizon = Arc::new(horizon::Horizon::default());
        let mut engine = Engine {
            horizon: horizon.clone(),
            declick: u64::from(rate) / 200,
            stop: stop.clone(),
            buses: Vec::with_capacity(MAX_BUSES),
            alignment: Alignment::default(),
            timeline: Timeline::default(),
            route: Route::default(),
            pending,
            retired: back,
            state: Status::default(),
            started: 0,
            played_epoch: None,
            #[cfg(feature = "devices")]
            cut: None,
            #[cfg(feature = "devices")]
            preroll: preroll::Pool::default(),
        };
        engine.state.epoch = stop.epoch();
        feedback.publish(&engine);
        let mut session = Self {
            horizon,
            block,
            stop,
            revision: 0,
            serial: 0,
            requested: 0,
            requested_frame: 0,
            timeline: Timeline::default(),
            events: BTreeMap::new(),
            buses: BTreeMap::new(),
            routing: Routing::default(),
            metered: BTreeMap::new(),
            controls: BTreeMap::new(),
            media: Bank::new(rate, output != Output::Manual),
            visits: Arc::default(),
            send,
            outstanding: 0,
            retired,
            manual: None,
            capture: None,
            feedback,
            worker: None,
        };
        match output {
            Output::Manual => session.manual = Some(engine),
            Output::Paced => {
                let (tx, rx) = RingBuffer::new((rate as usize * 4).max(block));
                session.capture = Some(rx);
                session.worker = Some(driver::paced(
                    rate,
                    block,
                    engine,
                    session.feedback.clone(),
                    tx,
                )?);
            }
            Output::Device => {
                #[cfg(feature = "devices")]
                {
                    session.worker = Some(bridge::start(
                        rate,
                        block,
                        engine,
                        session.feedback.clone(),
                        _binary,
                    )?);
                }
                #[cfg(not(feature = "devices"))]
                anyhow::bail!("built without audio device support");
            }
        }
        Ok(session)
    }
    pub fn stop_handle(&self) -> Stop {
        self.stop.clone()
    }
    pub fn status(&self) -> Status {
        let (mut s, serial) = self.feedback.read();
        s.starting = !s.failed && serial != self.serial && self.requested == self.stop.epoch();
        s
    }
    /// Cumulative paced-sink timing. Manual and Device return zero counters.
    pub fn timing(&self) -> Timing {
        self.feedback.timing.read()
    }
    /// The loudest sample each metered bus has played on each side since
    /// the last call, after its insert and level, as linear gain. Reading
    /// starts each over at zero. Device output counts only the frames the
    /// device has played, like `status`, and never audio that Stop cut.
    pub fn peaks(&mut self) -> BTreeMap<u64, Stereo> {
        self.metered
            .iter()
            .map(|(&id, &bus)| (id, self.feedback.peaks.take(bus)))
            .collect()
    }
    /// Register mono or stereo WAV and return its length in source frames.
    pub fn wav(&mut self, id: u64, path: &Path) -> Result<u64> {
        self.media.wav(id, path)
    }
    /// Release the registration after an audition. Active routes own
    /// their PCM or stream cursor until the writer retires them.
    pub fn forget_media(&mut self, id: u64) {
        self.media.forget(id);
    }
    /// Duration in session frames at unit speed, rounded up.
    pub fn media_duration(&self, id: u64) -> Result<u64> {
        self.media.duration(id)
    }
    pub fn pcm(&mut self, id: u64, data: Vec<Stereo>) -> Result<()> {
        self.media.pcm(id, data)
    }
    fn burst(&self) -> usize {
        #[cfg(feature = "devices")]
        if let Some(link) = self.stop.0.link.get() {
            return link.burst(self.block);
        }
        self.block
    }

    fn ready(&mut self) -> Result<()> {
        // SAFETY: Count envelopes in both directions, including the one currently
        //   being applied. Every accepted command reserves a return slot.
        while self.retired.pop().is_ok() {
            self.outstanding -= 1;
        }
        ensure!(!self.status().failed, "session failed; reopen stopped");
        ensure!(self.outstanding < QUEUE, "session submission queue full");
        Ok(())
    }
    fn enqueue(&mut self, cmd: Command) -> Result<()> {
        self.send
            .push(cmd)
            .map_err(|_| anyhow::anyhow!("session submission queue full"))?;
        self.outstanding += 1;
        Ok(())
    }
    fn queue(&mut self, cmd: Command) -> Result<()> {
        self.enqueue(cmd)?;
        self.horizon.publish();
        Ok(())
    }
    /// Queue one atomic edit against the last accepted revision (initially zero).
    /// `revision` must exceed `base`. Rejection leaves the base unchanged.
    /// [`Status::revision`] reports the latest edit applied at an output boundary.
    pub fn submit(&mut self, base: u64, revision: u64, edits: Vec<Edit>) -> Result<()> {
        self.revise(base, revision, edits, false, None)
    }
    /// Install the first hits and their lane gates in one revision. No block
    /// can play the hits before their gates are in effect.
    pub fn submit_gated(
        &mut self,
        base: u64,
        revision: u64,
        edits: Vec<Edit>,
        ids: Vec<u64>,
    ) -> Result<()> {
        ensure!(self.events.is_empty(), "expected an empty schedule");
        self.apply_revision(
            base,
            revision,
            edits,
            false,
            None,
            ScheduleUpdate::Gates(ids),
        )
    }

    /// Replace the set of silent hit IDs atomically at the next block.
    /// Silent hits stay scheduled and count toward the polyphony limit.
    /// Replacing a hit retains its gate. Removing it or replacing the graph
    /// releases the gate along with the old schedule.
    pub fn gates(&mut self, base: u64, revision: u64, mut ids: Vec<u64>) -> Result<()> {
        self.ready()?;
        ensure!(
            base == self.revision && revision > base,
            "stale or non-increasing revision"
        );
        ids.sort_unstable();
        ids.dedup();
        if self.bulk(ids.len()) {
            let mut keys = self.events.keys();
            for id in &ids {
                ensure!(keys.any(|key| key == id), "unknown hit {id}");
            }
        } else {
            for id in &ids {
                ensure!(self.events.contains_key(id), "unknown hit {id}");
            }
        }
        let reopening = self.media.reopening(&self.timeline, &ids);
        if !reopening.is_empty() {
            return self.apply_revision(
                base,
                revision,
                reopening,
                false,
                None,
                ScheduleUpdate::Gates(ids),
            );
        }
        let mut timeline = self.timeline.clone();
        timeline.silence(ids);
        self.queue(Command::Revision {
            revision,
            timeline: timeline.clone(),
            changes: Vec::new(),
            alignment: None,
            preparation: None,
            tempo: None,
            layout: None,
        })?;
        self.timeline = timeline;
        self.revision = revision;
        Ok(())
    }

    /// Move existing hits as one revision. Each tuple gives the hit ID,
    /// start, stop including release, and release length in session frames.
    pub fn retime(
        &mut self,
        base: u64,
        revision: u64,
        mut edits: Vec<(u64, u64, u64, u64)>,
        tempo: Option<Tempo<'_>>,
    ) -> Result<()> {
        if self.bulk(edits.len()) {
            if !edits.is_sorted_by_key(|m| m.0) {
                edits.sort_by_key(|m| m.0);
            }
            if edits.windows(2).all(|pair| pair[0].0 != pair[1].0) {
                return self.apply_revision(
                    base,
                    revision,
                    vec![],
                    false,
                    tempo,
                    ScheduleUpdate::Retime(edits),
                );
            }
        }
        let edits = edits
            .into_iter()
            .map(|(id, start, stop, release)| Edit::Retime {
                id,
                start,
                stop,
                release,
            })
            .collect();
        self.apply_revision(
            base,
            revision,
            edits,
            false,
            tempo,
            ScheduleUpdate::Ordinary,
        )
    }

    fn bulk(&self, count: usize) -> bool {
        count >= 64 && count >= self.events.len().div_ceil(4)
    }
    /// Replace the whole graph at the next block, built from `edits` as a
    /// first `submit` builds one: every bus, insert, control, meter and
    /// hit. The output, its clock and the transport carry on, so a song
    /// plays on from where it is, as after a jump. Instruments strike the
    /// notes that sound there and effects start fresh. The running graph
    /// travels back to the writer whole. A replacement can keep the same revision.
    pub fn replace(&mut self, base: u64, revision: u64, edits: Vec<Edit>) -> Result<()> {
        self.revise(base, revision, edits, true, None)
    }
    /// Apply edits or a fresh graph with an optional simultaneous clock change.
    /// A new clock must preserve the number and order of the playing visits.
    pub fn revise(
        &mut self,
        base: u64,
        revision: u64,
        edits: Vec<Edit>,
        fresh: bool,
        tempo: Option<Tempo<'_>>,
    ) -> Result<()> {
        if !fresh
            && self.bulk(edits.len())
            && edits.iter().all(|e| matches!(e, Edit::Retime { .. }))
        {
            let moves = edits
                .into_iter()
                .map(|e| match e {
                    Edit::Retime {
                        id,
                        start,
                        stop,
                        release,
                    } => (id, start, stop, release),
                    _ => unreachable!(),
                })
                .collect();
            return self.retime(base, revision, moves, tempo);
        }
        self.apply_revision(
            base,
            revision,
            edits,
            fresh,
            tempo,
            ScheduleUpdate::Ordinary,
        )
    }

    fn apply_revision(
        &mut self,
        base: u64,
        revision: u64,
        edits: Vec<Edit>,
        fresh: bool,
        tempo: Option<Tempo<'_>>,
        update: ScheduleUpdate,
    ) -> Result<()> {
        self.ready()?;
        let (moves, gates) = match update {
            ScheduleUpdate::Ordinary => (None, None),
            ScheduleUpdate::Retime(moves) => (Some(moves), None),
            ScheduleUpdate::Gates(ids) => (None, Some(ids)),
        };
        if let Some(next) = &tempo {
            ensure!(
                !next.visits.is_empty()
                    && next.visits.len() == self.visits.len()
                    && next.visits.iter().all(|[a, b]| a < b)
                    && next.wrap.is_none_or(|w| w > 0 && w <= next.visits[0][1]),
                "invalid tempo route"
            );
        }
        ensure!(
            base == self.revision && (revision > base || fresh && revision == base),
            "stale or non-increasing revision"
        );
        let (none, nothing) = (BTreeMap::new(), BTreeMap::new());
        let (known, knobs) = if fresh {
            (&none, &nothing)
        } else {
            (&self.buses, &self.controls)
        };
        let mut delta: EventChanges = if fresh {
            self.events.keys().map(|&id| (id, None)).collect()
        } else {
            BTreeMap::new()
        };
        let mut added = BTreeMap::new();
        let mut changes = Vec::new();
        let mut controls = BTreeMap::new();
        let mut meters = BTreeMap::new();
        let mut count = if fresh { 0 } else { self.events.len() };
        for edit in edits {
            let index = |id: &u64| {
                added
                    .get(id)
                    .or_else(|| known.get(id))
                    .copied()
                    .context("unknown bus")
            };
            match edit {
                Edit::Bus { id, parent, level } => {
                    ensure!(
                        finite(level) && index(&id).is_err(),
                        "duplicate bus or non-finite level"
                    );
                    let bus = Bus::new(parent.as_ref().map(index).transpose()?, level);
                    let i = known.len() + added.len();
                    ensure!(i < MAX_BUSES, "too many buses");
                    added.insert(id, i);
                    changes.push(Change::Bus(Some(bus)));
                }
                Edit::Level { id, level, ramp } => {
                    ensure!(finite(level), "non-finite level");
                    changes.push(Change::Level(index(&id)?, level, ramp));
                }
                Edit::Mix { id, mix, ramp } => {
                    ensure!(
                        mix.is_finite() && (0.0..=1.0).contains(&mix),
                        "invalid insert mix"
                    );
                    changes.push(Change::Mix(index(&id)?, mix, ramp));
                }
                Edit::MixAutomation { id, patch } => {
                    changes.push(Change::MixAutomation(index(&id)?, patch));
                }
                Edit::Sends { id, sends } => {
                    let src = index(&id)?;
                    let resolved = sends
                        .map(|list| {
                            list.into_iter()
                                .map(|(to, gain)| {
                                    let dst = index(&to)?;
                                    ensure!(dst < src, "send target must precede source bus");
                                    ensure!(gain.is_finite() && gain >= 0.0, "invalid send gain");
                                    Ok((dst, gain))
                                })
                                .collect::<Result<Vec<_>>>()
                        })
                        .transpose()?;
                    changes.push(Change::Sends(src, resolved));
                }
                Edit::Patch {
                    id,
                    previous,
                    mut patch,
                } => {
                    let prior = previous
                        .map(|i| known.get(&i).copied().context("Unknown previous patch bus"))
                        .transpose()?;
                    controls.insert(id, patch.controls().unwrap().names());
                    changes.push(Change::Insert(index(&id)?, Some(patch), prior));
                }
                Edit::Insert { id, mut effect } => {
                    if self.manual.is_some() {
                        effect.prepare_manual();
                    }
                    controls.insert(id, effect.controls().map(|c| c.names()).unwrap_or_default());
                    changes.push(Change::Insert(index(&id)?, Some(effect), None))
                }
                Edit::Bypass { id } => {
                    controls.insert(id, BTreeMap::new());
                    changes.push(Change::Insert(index(&id)?, None, None));
                }
                Edit::Control {
                    id,
                    name,
                    value,
                    ramp,
                } => {
                    ensure!(
                        (value as f32).is_finite(),
                        "non-finite or out-of-range control"
                    );
                    let slot = controls
                        .get(&id)
                        .or_else(|| knobs.get(&id))
                        .and_then(|map| map.get(&name))
                        .context("unknown insert control")?;
                    changes.push(Change::Control(index(&id)?, *slot, value, ramp));
                }
                Edit::ControlOverride { id, name, value } => {
                    ensure!(value.is_none_or(f64::is_finite), "non-finite override");
                    let slot = controls
                        .get(&id)
                        .or_else(|| knobs.get(&id))
                        .and_then(|map| map.get(&name))
                        .context("unknown or read-only insert control")?;
                    changes.push(Change::ControlOverride(index(&id)?, *slot, value));
                }
                Edit::Meter { id } => {
                    let bus = index(&id)?;
                    meters.insert(id, bus);
                    changes.push(Change::Meter(bus));
                }
                Edit::Track { id, info } => changes.push(Change::Track(index(&id)?, info)),
                Edit::Retime {
                    id,
                    start,
                    stop,
                    release,
                } => {
                    let slot = delta
                        .entry(id)
                        .or_insert_with(|| self.events.get(&id).map(|e| e.event.clone()));
                    let prior = slot.as_ref().with_context(|| format!("unknown hit {id}"))?;
                    *slot = Some(prior.retime(start, stop, release)?);
                }
                hit => {
                    let (id, new) = match hit {
                        Edit::Put(h) => (h.id, Some(self.media.resolve(index(&h.bus)?, h)?)),
                        Edit::Remove(id) => (id, None),
                        _ => unreachable!(),
                    };
                    let present = new.is_some();
                    let existed = delta
                        .insert(id, new)
                        .map_or_else(|| self.events.contains_key(&id), |old| old.is_some());
                    ensure!(present || existed, "unknown hit {id}");
                    count = count - usize::from(existed) + usize::from(present);
                }
            }
        }
        ensure!(count <= MAX_EVENTS, "event or polyphony budget exceeded");
        let mut tree = if let Some(moves) = &moves {
            let hits = dense_retime(&self.events, moves, &mut delta, tempo.is_some())?;
            self.timeline.retimed(hits, &self.events, &delta)
        } else {
            if tempo.is_some() {
                self.media.retime_streams(&mut delta)?;
            }
            self.timeline.revised(&self.events, &delta, count)
        };
        if let Some(mut ids) = gates {
            if self.events.is_empty() {
                ids.sort_unstable();
                ids.dedup();
                let mut hits = delta.iter();
                for id in &ids {
                    ensure!(
                        hits.any(|(key, hit)| key == id && hit.is_some()),
                        "unknown hit {id}"
                    );
                }
            }
            tree.silence(ids);
        } else {
            tree.inherit_gates(&self.timeline, &delta, fresh);
        }
        ensure!(
            tree.peak() <= MAX_SIMULTANEOUS_EVENTS,
            "event or polyphony budget exceeded"
        );
        ensure!(changes.len() <= 4096, "too many bus changes");
        let (routing, alignment) = self.routing.prepare(&changes, fresh)?;
        let streams = self.media.stage(&delta)?;
        let preparation = (streams.is_some() || tempo.is_some()).then(|| Preparation {
            _previous: self.media.leases(),
            canceled: Arc::default(),
        });
        let canceled = preparation.as_ref().map(|p| p.canceled.clone());
        let target = tempo.as_ref().map(|_| Arc::new(AtomicU64::new(0)));
        let command = Command::Revision {
            revision,
            timeline: tree.clone(),
            changes,
            alignment,
            preparation,
            tempo: tempo.as_ref().zip(target.as_ref()).map(|(next, frame)| {
                Box::new(TempoChange {
                    serial: self.serial + 1,
                    frame: frame.clone(),
                    visits: next.visits.clone(),
                    wrap: next.wrap,
                })
            }),
            layout: fresh.then(|| Vec::with_capacity(MAX_BUSES)),
        };
        if let Some(canceled) = canceled {
            let mut pending = Some(command);
            let mut queued = false;
            let horizon = self.horizon.clone();
            let result = horizon.prepare(
                self.serial,
                self.requested_frame,
                tempo.is_some(),
                |frame| {
                    let (visits, frame) =
                        if let Some((next, target)) = tempo.as_ref().zip(target.as_ref()) {
                            let frame = (next.frame)(frame)?;
                            target.store(frame, SeqCst);
                            (&next.visits, frame)
                        } else {
                            (&self.visits, frame)
                        };
                    let pins = streams
                        .as_ref()
                        .map(|streams| {
                            self.media
                                .prepare(streams, &delta, visits, frame, self.burst())
                        })
                        .transpose()?;
                    if let Some(cmd) = pending.take() {
                        self.enqueue(cmd)?;
                        queued = true;
                    }
                    Ok(pins)
                },
            );
            match result {
                Ok(pins) => {
                    self.media.commit(streams, pins);
                    if let Some((next, frame)) = tempo.zip(target) {
                        self.serial += 1;
                        self.visits = next.visits;
                        self.requested_frame = frame.load(SeqCst);
                    }
                }
                Err(err) => {
                    if queued {
                        canceled.store(true, SeqCst);
                        self.horizon.publish();
                    }
                    return Err(err);
                }
            }
        } else {
            self.queue(command)?;
        }
        self.timeline = tree;
        if let Some(routing) = routing {
            self.routing = routing;
        }
        self.revision = revision;
        if fresh {
            self.buses = added;
            self.metered = meters;
            self.controls = controls;
        } else {
            self.buses.extend(added);
            self.metered.extend(meters);
            self.controls.extend(controls);
        }
        if let Some(moves) = moves {
            let mut prior = self.events.iter_mut();
            for (id, start, stop, release) in moves {
                let (_, slot) = prior.find(|&(&key, _)| key == id).unwrap();
                (slot.start, slot.stop, slot.release) = (start, stop, release);
            }
        }
        for (id, event) in delta {
            if let Some(e) = event {
                self.events.insert(id, e.into());
            } else {
                self.events.remove(&id);
            }
        }
        Ok(())
    }
    pub fn play(&mut self, epoch: u64, visits: Vec<[u64; 2]>, repeat: bool) -> Result<()> {
        let frame = visits.first().context("empty route")?[0];
        self.play_from(epoch, visits, repeat, 0, frame)
    }
    /// Play the visits from `frame` at once, as a DAW does, with nothing
    /// to prepare. Effects start fresh and, like FL Studio's Play truncated
    /// notes, instruments strike the notes that sound at `frame`.
    pub fn play_from(
        &mut self,
        epoch: u64,
        visits: Vec<[u64; 2]>,
        repeat: bool,
        visit: usize,
        frame: u64,
    ) -> Result<()> {
        self.play_route(
            epoch,
            visits,
            (repeat, None, false),
            visit,
            frame,
            Entry::Cold,
        )
    }
    /// Move playback to `frame` at once, as a click on a DAW's ruler does,
    /// with nothing to prepare. Like FL Studio with plugins left running, a
    /// route that is playing keeps its mix going, as at the loop point:
    /// effects keep their history, the pass so far rings on and
    /// instruments end their held notes and strike the ones that sound at
    /// `frame`. Later jumps between visits start effects fresh. Stopped
    /// output starts cold, as `play_from` does.
    pub fn jump_from(
        &mut self,
        epoch: u64,
        visits: Vec<[u64; 2]>,
        repeat: bool,
        visit: usize,
        frame: u64,
    ) -> Result<()> {
        self.play_route(
            epoch,
            visits,
            (repeat, None, false),
            visit,
            frame,
            Entry::Jump,
        )
    }
    /// `jump_from` for a song played as one visit, as `play_song_from` plays it.
    pub fn jump_song_from(
        &mut self,
        epoch: u64,
        [end, until]: [u64; 2],
        repeat: bool,
        frame: u64,
    ) -> Result<()> {
        ensure!(0 < end && end <= until, "invalid song end");
        self.play_route(
            epoch,
            vec![[0, until]],
            (repeat, Some(end), false),
            0,
            frame,
            Entry::Jump,
        )
    }
    /// Play a song from zero until `until`. Repeat starts over at `end`
    /// unless the start is already past it. Without Repeat the song keeps
    /// playing through the silence after its end, so releases and echoes
    /// finish and the playhead can run into empty bars.
    pub fn play_song_from(
        &mut self,
        epoch: u64,
        [end, until]: [u64; 2],
        repeat: bool,
        frame: u64,
    ) -> Result<()> {
        ensure!(0 < end && end <= until, "invalid song end");
        self.play_route(
            epoch,
            vec![[0, until]],
            (repeat, Some(end), false),
            0,
            frame,
            Entry::Cold,
        )
    }
    /// Play the visits once from `frame` in the first, then let the tails
    /// ring out with nothing new starting, like the remainder a DAW renders
    /// after a passage. Notes that ended keep releasing, held notes fade
    /// out quickly, clips stop, instruments get a note-off and effects ring
    /// on at the last frame's automation. The playhead keeps counting.
    pub fn play_out(&mut self, epoch: u64, visits: Vec<[u64; 2]>, frame: u64) -> Result<()> {
        self.play_route(epoch, visits, (false, None, true), 0, frame, Entry::Cold)
    }
    /// Move the end of the playing song. Repeat follows it at once.
    pub fn set_wrap(&mut self, epoch: u64, end: u64) -> Result<()> {
        self.ready()?;
        ensure!(epoch == self.stop.epoch(), "stale song end");
        ensure!(end > 0, "invalid song end");
        self.queue(Command::Wrap(epoch, end))
    }
    fn play_route(
        &mut self,
        epoch: u64,
        visits: Vec<[u64; 2]>,
        (repeat, wrap, ring): (bool, Option<u64>, bool),
        visit: usize,
        frame: u64,
        entry: Entry,
    ) -> Result<()> {
        self.ready()?;
        ensure!(epoch == self.stop.epoch(), Superseded("stale start"));
        ensure!(
            visits.len() <= 65536
                && visits.iter().all(|[a, b]| a < b)
                && visits
                    .get(visit)
                    .is_some_and(|[a, b]| (*a..*b).contains(&frame)),
            "invalid route or start"
        );
        let pins = self
            .media
            .prime_checked(&visits, frame, self.burst(), &|| self.stop.epoch() != epoch)?;
        self.start(
            epoch,
            Route {
                visits: visits.into(),
                wrap,
                solo: None,
                pins,
                ring,
                carry: Default::default(),
            },
            repeat,
            (visit, frame),
            entry,
        )
    }
    /// Give a playing song a new route where it is, as a looping pattern
    /// takes its new length: a frame inside a visit stays, and one past it
    /// plays the same point of the first visit. The mix goes on, as for a
    /// jump, and nothing queued is skipped. Stopped output waits for Play.
    pub fn reroute(&mut self, epoch: u64, visits: Vec<[u64; 2]>, repeat: bool) -> Result<()> {
        ensure!(
            !visits.is_empty() && visits.iter().all(|[a, b]| a < b),
            "invalid route or start"
        );
        let (_, at) = self
            .horizon
            .read(self.serial, self.requested_frame, false)?;
        let (visit, frame) = place(at, &visits);
        self.play_route(
            epoch,
            visits,
            (repeat, None, false),
            visit,
            frame,
            Entry::Keep,
        )
    }
    pub fn audition(&mut self, epoch: u64, hit: Hit) -> Result<()> {
        self.ready()?;
        ensure!(epoch == self.stop.epoch(), Superseded("stale start"));
        let frame = hit.start;
        let visits: Arc<[[u64; 2]]> = Arc::from([[frame, hit.stop]]);
        let e = self.media.resolve(0, hit)?;
        let mut pins = media::Pins::default();
        pins.reserve(&e, &visits, frame, self.burst())?;
        pins.activate();
        self.start(
            epoch,
            Route {
                visits,
                wrap: None,
                solo: Some(e),
                pins: Arc::new(BTreeMap::from([(0, Arc::new(pins))])),
                ring: false,
                carry: Default::default(),
            },
            false,
            (0, frame),
            Entry::Cold,
        )
    }
    fn start(
        &mut self,
        epoch: u64,
        mut route: Route,
        repeat: bool,
        (visit, frame): (usize, u64),
        entry: Entry,
    ) -> Result<()> {
        let serial = self.serial + 1;
        let visits = route.visits.clone();
        let leases = route
            .solo
            .is_none()
            .then(|| std::mem::take(&mut route.pins));
        ensure!(epoch == self.stop.epoch(), Superseded("start cancelled"));
        self.queue(Command::Start {
            epoch,
            serial,
            route,
            repeat,
            visit,
            frame,
            entry,
            _previous: self.media.leases(),
            activate: leases.clone(),
        })?;
        self.serial = serial;
        self.requested = epoch;
        self.requested_frame = frame;
        self.media.commit(None, leases);
        self.visits = visits;
        Ok(())
    }
    pub fn set_repeat(&mut self, epoch: u64, repeat: bool) -> Result<()> {
        self.ready()?;
        ensure!(epoch == self.stop.epoch(), Superseded("stale repeat"));
        self.queue(Command::Repeat(epoch, repeat))
    }
    pub fn pull(&mut self, frames: usize) -> Result<Vec<Stereo>> {
        let e = self
            .manual
            .as_mut()
            .context("pull requires manual output")?;
        ensure!(frames <= 16 * 1024 * 1024, "pull too large");
        let mut out = vec![[0.; 2]; frames];
        for part in out.chunks_mut(self.block) {
            loop {
                e.boundary(0);
                if let Err(error) = self.media.sync(e) {
                    e.state.failed = true;
                    e.state.playing = false;
                    e.state.fault = Some(Fault::MissingPage);
                    e.state.fault_at = e.state.clock;
                    self.feedback.publish(e);
                    return Err(error).with_context(|| {
                        format!(
                            "MissingPage at project frame {} (output frame {})",
                            e.state.position, e.state.fault_at
                        )
                    });
                }
                if e.render_block(part) {
                    break;
                }
            }
            self.feedback.publish(e);
            e.take_peaks(|bus, peak| self.feedback.peaks.add(bus, peak));
            if e.state.failed {
                let fault = e
                    .state
                    .fault
                    .context("manual render failed without a reported cause")?;
                let error = anyhow::anyhow!(
                    "{fault:?} at project frame {} (output frame {})",
                    e.state.position,
                    e.state.fault_at
                );
                if fault == Fault::Plugin {
                    if let Some(detail) = e
                        .buses
                        .iter()
                        .find_map(|bus| bus.effect.as_ref()?.fault_detail())
                    {
                        return Err(anyhow::anyhow!("{detail}").context(error));
                    }
                }
                return Err(error);
            }
        }
        Ok(out)
    }
    pub fn capture(&mut self) -> Vec<Stereo> {
        let Some(rx) = &mut self.capture else {
            return Vec::new();
        };
        (0..rx.slots()).filter_map(|_| rx.pop().ok()).collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.feedback.quit.store(true, SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
