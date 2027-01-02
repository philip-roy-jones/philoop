use super::*;
use crate::graph::Graph;

pub(super) enum Change {
    Bus(Option<Bus>),
    Level(usize, Stereo, u32),
    Mix(usize, f32, u32),
    MixAutomation(usize, Option<Box<Patch>>),
    Sends(usize, Option<Vec<(usize, f32)>>),
    Insert(usize, Option<Box<dyn Effect>>, Option<usize>),
    Control(usize, usize, f64, u32),
    ControlOverride(usize, usize, Option<f64>),
    Meter(usize),
    /// The info rides back with the retired command, never freed here.
    Track(usize, Box<crate::pact::spec::TrackInfo>),
}

impl Change {
    pub fn carry(&mut self, buses: &mut [Bus]) {
        let Self::Insert(_, Some(next), Some(from)) = self else {
            return;
        };
        let Some(previous) = buses[*from].effect.as_deref_mut() else {
            return;
        };
        fn patch(e: &mut dyn Effect) -> Option<&mut Patch> {
            (e as &mut dyn std::any::Any).downcast_mut::<Patch>()
        }
        if let (Some(a), Some(b)) = (patch(next.as_mut()), patch(previous)) {
            a.graph.carry(&mut b.graph);
            a.cold = b.cold;
        }
    }
    pub fn apply(&mut self, buses: &mut Vec<Bus>) {
        match self {
            Self::Bus(bus) => buses.push(bus.take().unwrap()),
            Self::Level(i, level, ramp) => {
                let b = &mut buses[*i];
                b.from = b.current;
                b.target = *level;
                b.length = *ramp;
                b.elapsed = 0;
                if *ramp == 0 {
                    b.current = *level;
                }
            }
            Self::Mix(i, mix, ramp) => {
                let b = &mut buses[*i];
                b.wet_from = b.wet;
                b.wet_target = *mix;
                b.wet_length = *ramp;
                b.wet_elapsed = 0;
                if *ramp == 0 {
                    b.wet = *mix;
                }
            }
            Self::MixAutomation(i, patch) => {
                std::mem::swap(&mut buses[*i].mix_automation, patch);
            }
            Self::Sends(i, sends) => {
                // SAFETY: Swap so any previous send list rides back on the retired
                //   command ring instead of deallocating on the audio thread.
                std::mem::swap(&mut buses[*i].sends, sends);
            }
            Self::Insert(i, effect, _) => {
                std::mem::swap(&mut buses[*i].effect, effect);
            }
            Self::Control(i, index, value, ramp) => {
                let effect = buses[*i].effect.as_mut().unwrap();
                effect.controls().unwrap().set(*index, *value, *ramp);
            }
            Self::ControlOverride(i, index, value) => {
                let effect = buses[*i].effect.as_mut().unwrap();
                effect.controls().unwrap().override_value(*index, *value);
            }
            Self::Meter(i) => buses[*i].meter = true,
            Self::Track(i, info) => buses[*i].track(info),
        }
    }
}

pub(super) struct Bus {
    pub parent: Option<usize>,
    /// Explicit DAG fan-out `(target_index, gain)` where `target_index < self`.
    /// When `Some`, replaces `parent` (and an empty list is unrouted/silent).
    pub(super) sends: Option<Vec<(usize, f32)>>,
    pub(super) current: Stereo,
    from: Stereo,
    target: Stereo,
    elapsed: u32,
    length: u32,
    pub(super) wet: f32,
    wet_from: f32,
    wet_target: f32,
    wet_elapsed: u32,
    wet_length: u32,
    mix_automation: Option<Box<Patch>>,
    pub(super) effect: Option<Box<dyn Effect>>,
    pub(super) meter: bool,
    pub(super) peak: Stereo,
    received: bool,
    sum: Box<[[f64; 2]; MIX_FRAMES]>,
}

impl Bus {
    pub fn new(parent: Option<usize>, level: Stereo) -> Self {
        Self {
            parent,
            sends: None,
            current: level,
            from: level,
            target: level,
            elapsed: 0,
            length: 0,
            wet: 1.0,
            wet_from: 1.0,
            wet_target: 1.0,
            wet_elapsed: 0,
            wet_length: 0,
            mix_automation: None,
            effect: None,
            meter: false,
            peak: [0.; 2],
            received: false,
            sum: Box::new([[0.; 2]; MIX_FRAMES]),
        }
    }
    /// Take the level and mix a ramp is heading for at once.
    pub fn settle_level(&mut self) {
        self.current = self.target;
        self.elapsed = self.length;
        self.wet = self.wet_target;
        self.wet_elapsed = self.wet_length;
    }
    pub fn add(&mut self, offset: usize, x: Stereo) {
        self.received = true;
        self.sum[offset][0] += x[0] as f64;
        self.sum[offset][1] += x[1] as f64;
    }
    pub fn add_block(&mut self, frames: &[Stereo]) {
        self.received = true;
        for (sum, x) in self.sum.iter_mut().zip(frames) {
            sum[0] += x[0] as f64;
            sum[1] += x[1] as f64;
        }
    }
    /// Only a bus without pending ramps, inserts or delayed samples can
    /// skip a silent block. An insert may still generate sound or tails.
    pub fn idle(&self) -> bool {
        !self.received
            && self.effect.is_none()
            && self.mix_automation.is_none()
            && self.elapsed == self.length
            && self.wet_elapsed == self.wet_length
    }
    pub fn delay_hits(&mut self, delays: &mut latency::Delays, len: usize) {
        delays.local(&mut self.sum[..len], self.received);
    }
    pub fn reset(&mut self) {
        if let Some(patch) = &mut self.mix_automation {
            patch.reset();
        }
        if let Some(e) = &mut self.effect {
            e.reset();
        }
    }
    /// Start fresh at `pos`, as Play does: the insert clears its history
    /// and an instrument strikes the notes that sound there.
    pub fn restart(&mut self, pos: u64) {
        self.reset();
        self.relocate(pos);
    }
    pub fn relocate(&mut self, pos: u64) {
        if let Some(patch) = &mut self.mix_automation {
            patch.relocate(pos);
        }
        if let Some(e) = &mut self.effect {
            e.relocate(pos);
        }
    }
    pub fn ring_out(&mut self) {
        if let Some(e) = &mut self.effect {
            e.ring_out();
        }
    }
    pub fn transport(&mut self, playhead: &super::Playhead) {
        if let Some(e) = &mut self.effect {
            e.transport(playhead);
        }
    }
    pub fn track(&mut self, info: &crate::pact::spec::TrackInfo) {
        if let Some(e) = &mut self.effect {
            e.track(info);
        }
    }
    /// Render the finite prefix. Keep the original sums for the dry path.
    pub fn process(
        &mut self,
        pos: u64,
        tail: bool,
        frames: &mut [Stereo],
        delays: Option<&mut latency::Delays>,
        clock: &latency::Clock,
    ) -> Result<(), (usize, Fault)> {
        self.received = false;
        // SAFETY: Casting a finite f64 sum to stereo f32 can overflow. An insert
        //   may discard its input entirely, so validate before calling it.
        let mut len = frames.len();
        let mut result = Ok(());
        for (i, frame) in frames.iter_mut().enumerate() {
            *frame = self.sum[i].map(|v| v as f32);
            if !finite(*frame) {
                len = i;
                result = Err((i, Fault::NonFinite));
                break;
            }
        }
        if len == 0 {
            return result;
        }
        if let Some(effect) = &mut self.effect {
            let lag = delays.as_ref().map_or(0, |d| d.lag());
            let processed = if lag != 0 {
                clock.process(lag, effect.as_mut(), &mut frames[..len])
            } else if tail {
                effect.process_tail(pos, &mut frames[..len])
            } else {
                effect.process_block(pos, &mut frames[..len])
            };
            if let Err((valid, cause)) = processed {
                len = if valid < len { valid } else { 0 };
                result = Err((len, cause));
            }
        }
        let frames = &mut frames[..len];
        if self.mix_automation.is_some() && self.effect.is_some() && len > 0 {
            self.finish_automated(pos, tail, frames, delays, clock)?;
        } else if self.wet == 1. && self.wet_elapsed == self.wet_length {
            if self.elapsed == self.length && self.current == [1.; 2] && !self.meter {
                if self.effect.is_some() {
                    if let Some(i) = frames.iter().position(|&v| !finite(v)) {
                        len = i;
                        result = Err((i, Fault::NonFinite));
                    }
                }
                if let Some(d) = delays {
                    d.record_dry(&self.sum[..len]);
                }
                self.sum[..len].fill([0.; 2]);
            } else {
                self.finish(frames, delays, |_, _| 1.)?;
            }
        } else {
            self.finish(frames, delays, |bus, _| bus.advance_wet())?;
        }
        result
    }

    /// Keep the lane buffer off the stack of buses without mix automation.
    #[inline(never)]
    fn finish_automated(
        &mut self,
        pos: u64,
        tail: bool,
        frames: &mut [Stereo],
        delays: Option<&mut latency::Delays>,
        clock: &latency::Clock,
    ) -> Result<(), (usize, Fault)> {
        let mut mix = [[0.; 2]; MIX_FRAMES];
        let values = &mut mix[..frames.len()];
        for value in values.iter_mut() {
            *value = [self.advance_wet(); 2];
        }
        let patch = self.mix_automation.as_deref_mut().unwrap();
        let lag = delays.as_ref().map_or(0, |d| d.output_lag());
        if lag != 0 {
            clock.process(lag, patch, values)?;
        } else if tail {
            patch.process_tail(pos, values)?;
        } else {
            patch.process_block(pos, values)?;
        }
        self.finish(frames, delays, |_, i| values[i][0].clamp(0., 1.))
    }

    fn finish(
        &mut self,
        frames: &mut [Stereo],
        mut delays: Option<&mut latency::Delays>,
        mut wet: impl FnMut(&mut Self, usize) -> f32,
    ) -> Result<(), (usize, Fault)> {
        for (i, frame) in frames.iter_mut().enumerate() {
            if !finite(*frame) {
                return Err((i, Fault::NonFinite));
            }
            let dry = std::mem::take(&mut self.sum[i]);
            let dry = delays.as_mut().map_or(dry, |d| d.dry(dry));
            let mix = wet(self, i);
            *frame = self.trim(dry, *frame, mix);
            if !finite(*frame) {
                return Err((i, Fault::NonFinite));
            }
        }
        Ok(())
    }
    fn advance_wet(&mut self) -> f32 {
        if self.wet_elapsed < self.wet_length {
            self.wet_elapsed += 1;
            let t = self.wet_elapsed as f64 / self.wet_length as f64;
            self.wet = ((1. - t) * self.wet_from as f64 + t * self.wet_target as f64) as f32;
        }
        self.wet
    }
    fn trim(&mut self, dry: [f64; 2], mut x: Stereo, w: f32) -> Stereo {
        if self.effect.is_some() && w != 1. {
            let d = 1. - w;
            x = [dry[0] as f32 * d + x[0] * w, dry[1] as f32 * d + x[1] * w];
        }
        if self.elapsed < self.length {
            self.elapsed += 1;
            let t = self.elapsed as f64 / self.length as f64;
            self.current = std::array::from_fn(|i| {
                ((1. - t) * self.from[i] as f64 + t * self.target[i] as f64) as f32
            });
        }
        let y = [x[0] * self.current[0], x[1] * self.current[1]];
        if self.meter {
            self.peak = [self.peak[0].max(y[0].abs()), self.peak[1].max(y[1].abs())];
        }
        y
    }
}

/// Independent additive stereo taps, with an optional inclusive final fade.
#[derive(Clone)]
pub struct Delay {
    taps: Vec<(usize, Stereo)>,
    ring: Vec<Stereo>,
    cursor: usize,
    filled: usize,
    end: u64,
    fade: u64,
}
impl Delay {
    pub fn new(taps: Vec<(usize, Stereo)>, end: u64, fade: u64) -> Result<Self> {
        ensure!(
            taps.len() <= 64
                && taps
                    .iter()
                    .all(|(n, x)| (1..=4194304).contains(n) && finite(*x)),
            "invalid delay tap or delay budget exceeded"
        );
        let len = taps.iter().map(|t| t.0).max().unwrap_or(1);
        Ok(Self {
            taps,
            ring: vec![[0.; 2]; len],
            cursor: 0,
            filled: 0,
            end,
            fade: fade.min(end),
        })
    }
}
impl Effect for Delay {
    fn reset(&mut self) {
        self.cursor = 0;
        self.filled = 0;
    }
    fn tick(&mut self, position: u64, input: Stereo) -> Stereo {
        let n = self.ring.len();
        let mut y = input.map(f64::from);
        for &(shift, gain) in &self.taps {
            if self.filled >= shift {
                let past = self.ring[(self.cursor + n - shift) % n];
                for i in 0..2 {
                    y[i] += past[i] as f64 * gain[i] as f64;
                }
            }
        }
        self.ring[self.cursor] = input;
        self.cursor = (self.cursor + 1) % n;
        self.filled = (self.filled + 1).min(n);
        let left = self.end.saturating_sub(position);
        let scale = if left == 0 || (left == 1 && self.fade > 0) {
            0.0
        } else if left < self.fade {
            (left - 1) as f64 / (self.fade - 1) as f64
        } else {
            1.0
        };
        y.map(|v| (v * scale) as f32)
    }
}

/// The existing Live graph as a stereo insert. Control events follow
/// project position. DSP history starts cold on transport discontinuities.
#[derive(Clone)]
pub struct Patch {
    bypassed: bool,
    pub(super) graph: Graph,
    pub(super) cold: bool,
}
impl Patch {
    /// Park a detached patch in a spare slot. Its history stays with its
    /// identity through a rapid disconnect/reconnect at the same frontier.
    pub fn bypass(&mut self) {
        self.bypassed = true;
    }
    pub fn new(graph: serde_json::Value, rate: u32, frames: u64) -> Result<Self> {
        Ok(Self {
            bypassed: false,
            graph: Graph::compile(graph, rate, 2, 0, 2, frames)?,
            cold: true,
        })
    }
}
impl Effect for Patch {
    fn controls(&mut self) -> Option<&mut dyn Controls> {
        Some(self)
    }
    fn reset(&mut self) {
        self.cold = true;
    }
    fn relocate(&mut self, position: u64) {
        if !self.cold {
            self.graph.relocate(position);
        }
    }
    fn tick(&mut self, position: u64, input: Stereo) -> Stereo {
        if self.cold {
            self.graph.reset(position);
            self.cold = false;
        }
        let mut out = [0.; 2];
        if self.bypassed {
            if !self.graph.tick(position, &[0.; 2], &[], &mut out) {
                self.cold = true;
            }
            return input;
        }
        if !self.graph.tick(position, &input, &[], &mut out) {
            return [f32::NAN; 2];
        }
        out
    }
}

impl Controls for Patch {
    fn names(&self) -> BTreeMap<String, usize> {
        self.graph
            .names()
            .iter()
            .filter_map(|name| self.graph.parameter(name).map(|i| (name.clone(), i)))
            .collect()
    }
    fn set(&mut self, index: usize, value: f64, ramp: u32) {
        self.graph.set(index, value as f32, ramp.into());
    }
    fn override_value(&mut self, index: usize, value: Option<f64>) {
        self.graph.override_value(index, value.map(|v| v as f32));
    }
}

#[test]
fn child_patch_failure_silences_the_first_invalid_frame_before_parent_can_mask_it() -> Result<()> {
    use serde_json::json;
    let mut s = Session::new(48000, 128, Output::Manual)?;
    let child = Patch::new(
        json!({
            "nodes":{"x":{"op":"control","value":1.0},
                "square":{"op":"mul","a":"x","b":"x"}},
            "outputs":["square"]
        }),
        48000,
        32,
    )?;
    let parent = Patch::new(
        json!({
            "nodes":{"fixed":{"op":"control","value":0.25}},
            "outputs":["fixed"]
        }),
        48000,
        32,
    )?;
    s.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.; 2],
            },
            Edit::Bus {
                id: 2,
                parent: Some(1),
                level: [1.; 2],
            },
            Edit::Insert {
                id: 1,
                effect: Box::new(parent),
            },
            Edit::Insert {
                id: 2,
                effect: Box::new(child),
            },
        ],
    )?;
    s.play(0, vec![[0, 32]], false)?;
    assert_eq!(s.pull(3)?, [[0.25; 2]; 3]);
    s.submit(
        1,
        2,
        vec![Edit::Control {
            id: 2,
            name: "x".into(),
            value: f64::from(2. * f32::MAX.sqrt()),
            ramp: 8,
        }],
    )?;
    let mut out = [[1.; 2]; 8];
    let e = s.manual.as_mut().unwrap();
    crate::callback_tests::assert_no_alloc(|| e.process(&mut out));
    assert_eq!(out[..4], [[0.25; 2]; 4]);
    assert_eq!(out[4..], [[0.; 2]; 4]);
    assert_eq!(
        (
            e.state.fault,
            e.state.fault_at,
            e.state.position,
            e.state.gaps
        ),
        (Some(Fault::NonFinite), 7, 7, 4)
    );
    Ok(())
}

#[test]
fn only_metered_buses_are_measured_or_published() -> Result<()> {
    let mut s = Session::new(48000, 128, Output::Manual)?;
    s.pcm(1, vec![[0.5, -0.25]; 512])?;
    let hit = |id, bus| {
        Edit::Put(Hit {
            id,
            bus,
            start: 0,
            stop: 512,
            offset: 0,
            fade_in: 0,
            fade_out: 0,
            release: 0,
            level: [1.; 2],
            source: Source::Media(1),
        })
    };
    s.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.; 2],
            },
            Edit::Bus {
                id: 2,
                parent: Some(1),
                level: [0.5; 2],
            },
            Edit::Meter { id: 2 },
            hit(1, 1),
            hit(2, 2),
        ],
    )?;
    s.play(0, vec![[0, 512]], false)?;
    assert_eq!(s.pull(300)?, [[0.75, -0.375]; 300]);
    let e = s.manual.as_ref().unwrap();
    assert_eq!(
        e.buses.iter().map(|b| b.meter).collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(
        e.buses.iter().map(|b| b.peak).collect::<Vec<_>>(),
        [[0.; 2]; 2]
    );
    assert_eq!(s.feedback.peaks.take(1), [0.25, 0.125]);
    for bus in 0..MAX_BUSES {
        assert_eq!(s.feedback.peaks.take(bus), [0.; 2], "bus {bus}");
    }
    Ok(())
}

#[test]
fn mix_blends_dry_and_wet_and_sends_fan_out_in_dag_order() -> Result<()> {
    use serde_json::json;
    let mut s = Session::new(48000, 128, Output::Manual)?;
    s.pcm(1, vec![[0.5, -0.25]; 64])?;
    let dbl = Patch::new(
        json!({
            "nodes": {
                "l": {"op": "input", "channel": 0},
                "r": {"op": "input", "channel": 1},
                "two": {"op": "control", "value": 2.0},
                "ol": {"op": "mul", "a": "l", "b": "two"},
                "or": {"op": "mul", "a": "r", "b": "two"}
            },
            "outputs": ["ol", "or"]
        }),
        48000,
        64,
    )?;
    s.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.; 2],
            },
            Edit::Bus {
                id: 2,
                parent: Some(1),
                level: [1.; 2],
            },
            Edit::Insert {
                id: 2,
                effect: Box::new(dbl),
            },
            Edit::Mix {
                id: 2,
                mix: 0.5,
                ramp: 0,
            },
            Edit::Bus {
                id: 3,
                parent: None,
                level: [1.; 2],
            },
            Edit::Sends {
                id: 3,
                sends: Some(vec![(1, 0.5), (2, 1.0)]),
            },
            Edit::Put(Hit {
                id: 1,
                bus: 3,
                start: 0,
                stop: 64,
                offset: 0,
                fade_in: 0,
                fade_out: 0,
                release: 0,
                level: [1.; 2],
                source: Source::Media(1),
            }),
        ],
    )?;
    assert!(s
        .submit(
            1,
            2,
            vec![Edit::Sends {
                id: 2,
                sends: Some(vec![(3, 1.0)])
            }]
        )
        .is_err());
    s.play(0, vec![[0, 64]], false)?;
    assert_eq!(s.pull(4)?, [[1.0, -0.5]; 4]);
    s.submit(
        1,
        2,
        vec![Edit::Sends {
            id: 3,
            sends: Some(vec![]),
        }],
    )?;
    assert_eq!(s.pull(4)?, [[0.0, 0.0]; 4]);
    Ok(())
}

#[test]
fn elapsed_bypass_ticks_filters_and_oscillators_at_song_time() -> Result<()> {
    let graph = serde_json::json!({
        "nodes":{
            "hz":{"op":"control","value":123.0,"events":[{"frame":128,"value":440.0,"ramp":333},{"frame":1024,"value":300.0,"ramp":45}]},
            "tone":{"op":"sine","hz":"hz"},
            "dry":{"op":"input","channel":0},
            "filter":{"op":"lowpass","hz":"hz","input":"dry"}
        },"outputs":["filter","tone"]
    });
    let new = || Patch::new(graph.clone(), 48000, 32768);
    for elapsed in [0, 1, 128, 4096, 24000] {
        let mut actual = new()?;
        let mut reference = new()?;
        for frame in 0..128 {
            assert_eq!(
                actual.tick(frame, [0.25; 2]),
                reference.tick(frame, [0.25; 2])
            );
        }
        actual.bypass();
        for frame in 128..128 + elapsed {
            reference.tick(frame, [0.; 2]);
            assert_eq!(actual.tick(frame, [0.7, -0.1]), [0.7, -0.1]);
        }
        let mut reconnected = new()?;
        reconnected.graph.carry(&mut actual.graph);
        reconnected.cold = actual.cold;
        for frame in 128 + elapsed..1152 + elapsed {
            assert_eq!(
                reconnected.tick(frame, [-0.125; 2]),
                reference.tick(frame, [-0.125; 2]),
                "after {elapsed} parked samples at frame {frame}"
            );
        }
    }
    Ok(())
}
