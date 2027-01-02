//! Resolve insert delays on the writer. Each sum receives audio of one age,
//! including its local hits, parallel sends, and the dry side of its insert.
use super::*;

#[derive(Clone, Default, PartialEq)]
struct Path {
    parent: Option<usize>,
    sends: Option<Vec<usize>>,
    insert: usize,
}

impl Path {
    fn destinations(&self) -> &[usize] {
        self.sends.as_deref().unwrap_or(self.parent.as_slice())
    }
}

#[derive(Default)]
pub(super) struct Routing(Vec<Path>);

impl Routing {
    pub fn prepare(
        &self,
        changes: &[Change],
        fresh: bool,
    ) -> Result<(Option<Self>, Option<Box<Alignment>>)> {
        if !fresh
            && !changes.iter().any(|change| {
                matches!(
                    change,
                    Change::Bus(_) | Change::Sends(..) | Change::Insert(..)
                )
            })
        {
            return Ok((None, None));
        }
        let mut paths = if fresh { vec![] } else { self.0.clone() };
        for change in changes {
            match change {
                Change::Bus(Some(bus)) => paths.push(Path {
                    parent: bus.parent,
                    ..Path::default()
                }),
                Change::Sends(i, sends) => {
                    paths[*i].sends = sends
                        .as_ref()
                        .map(|s| s.iter().map(|&(target, _)| target).collect())
                }
                Change::Insert(i, effect, _) => {
                    paths[*i].insert = effect.as_ref().map_or(0, |e| e.latency_samples() as usize)
                }
                _ => {}
            }
        }
        if !fresh && self.0 == paths {
            return Ok((None, None));
        }
        let aligned = if paths.iter().any(|p| p.insert != 0) || self.0.iter().any(|p| p.insert != 0)
        {
            Some(Box::new(Alignment::prepare(&paths)?))
        } else {
            None
        };
        Ok((Some(Self(paths)), aligned))
    }
}

/// Forget history in constant time on a seek, without clearing the ring.
#[derive(Default)]
struct Line<T> {
    samples: Vec<T>,
    cursor: usize,
    valid: usize,
}

impl<T: Copy + Default> Line<T> {
    fn new(n: usize) -> Self {
        Self {
            samples: vec![T::default(); n],
            cursor: 0,
            valid: 0,
        }
    }
    fn reset(&mut self) {
        self.valid = 0;
    }
    pub fn shift(&mut self, x: T) -> T {
        if self.samples.is_empty() {
            return x;
        }
        let old = std::mem::replace(&mut self.samples[self.cursor], x);
        self.cursor += 1;
        if self.cursor == self.samples.len() {
            self.cursor = 0;
        }
        if self.valid < self.samples.len() {
            self.valid += 1;
            T::default()
        } else {
            old
        }
    }
}

#[derive(Default)]
pub(super) struct Delays {
    direct: Line<[f64; 2]>,
    dry: Line<[f64; 2]>,
    outputs: Vec<Line<Stereo>>,
}

impl Delays {
    pub fn local(&mut self, samples: &mut [[f64; 2]], received: bool) {
        if !self.direct.samples.is_empty() && (received || self.direct.valid > 0) {
            for sample in samples {
                *sample = self.direct.shift(*sample);
            }
        }
    }
    pub fn pending(&self) -> bool {
        self.direct.valid > 0
            || self.dry.valid > 0
            || self.outputs.iter().any(|line| line.valid > 0)
    }
    /// Keep the dry path ready for a mix edit without reading it while fully wet.
    pub fn record_dry(&mut self, samples: &[[f64; 2]]) {
        let line = &mut self.dry;
        let n = line.samples.len();
        if n == 0 {
            return;
        }
        let take = samples.len().min(n);
        let (tail, head) = samples[samples.len() - take..].split_at(take.min(n - line.cursor));
        line.samples[line.cursor..][..tail.len()].copy_from_slice(tail);
        line.samples[..head.len()].copy_from_slice(head);
        line.valid = n.min(line.valid + take);
        line.cursor += take;
        if line.cursor >= n {
            line.cursor -= n;
        }
    }
    pub fn routed_delay(&self, edge: usize) -> bool {
        !self.outputs[edge].samples.is_empty()
    }
    pub fn dry(&mut self, x: [f64; 2]) -> [f64; 2] {
        self.dry.shift(x)
    }
    pub fn route(&mut self, edge: usize, x: Stereo) -> Stereo {
        self.outputs[edge].shift(x)
    }
    pub fn lag(&self) -> usize {
        self.direct.samples.len()
    }
    pub fn output_lag(&self) -> usize {
        self.lag() + self.dry.samples.len()
    }
}

#[derive(Default)]
pub(super) struct Alignment {
    pub buses: Vec<Delays>,
    #[cfg(feature = "devices")]
    pub leaves: Vec<std::ops::Range<usize>>,
    pub clock: Clock,
    pub ahead: Option<Status>,
    pub warm: usize,
}

/// Independent straight paths from a source down to its first summing bus.
/// Only contiguous, single-output paths can be run out of order. Leave every
/// shared destination on the mixer so floating-point sums stay in order.
#[cfg(feature = "devices")]
fn leaves(paths: &[Path]) -> Vec<std::ops::Range<usize>> {
    let mut inputs = vec![0; paths.len()];
    for path in paths {
        for &dst in path.destinations() {
            inputs[dst] += 1;
        }
    }
    let mut ranges = Vec::new();
    for end in (1..=paths.len()).rev() {
        let mut start = end - 1;
        if inputs[start] != 0 || paths[start].sends.is_some() {
            continue;
        }
        while start > 0
            && paths[start].parent == Some(start - 1)
            && inputs[start - 1] == 1
            && paths[start - 1].sends.is_none()
        {
            start -= 1;
        }
        if paths[start..end].iter().any(|path| path.insert > 0) {
            ranges.push(start..end);
        }
    }
    ranges
}

impl Alignment {
    fn prepare(paths: &[Path]) -> Result<Self> {
        // SAFETY: A bundle can declare any u32 latency. Bound the render
        //   lookahead and total delay memory before allocating the rings.
        const MAX_FRAMES: usize = 4 * 1024 * 1024;
        let mut input = vec![0; paths.len()];
        let mut lead = 0;
        for (i, path) in paths.iter().enumerate().rev() {
            ensure!(
                path.insert <= MAX_PLUGIN_LATENCY - input[i],
                "plugin chain latency exceeds {MAX_PLUGIN_LATENCY} frames"
            );
            let out = input[i] + path.insert;
            if path.sends.is_none() && path.parent.is_none() {
                lead = lead.max(out);
            }
            for &dst in path.destinations() {
                input[dst] = input[dst].max(out);
            }
        }
        if !paths.iter().any(|p| p.insert > 0) {
            return Ok(Self::default());
        }
        let mut budget = MAX_FRAMES;
        let mut buses = Vec::with_capacity(paths.len());
        for (i, path) in paths.iter().enumerate() {
            let out = input[i] + path.insert;
            let mut edges = path
                .destinations()
                .iter()
                .map(|&dst| input[dst] - out)
                .collect::<Vec<_>>();
            if path.sends.is_none() && path.parent.is_none() {
                edges.push(lead - out);
            }
            let required = input[i] + path.insert + edges.iter().sum::<usize>();
            ensure!(
                required <= budget,
                "plugin latency compensation exceeds mixer memory budget"
            );
            budget -= required;
            buses.push(Delays {
                direct: Line::new(input[i]),
                dry: Line::new(path.insert),
                outputs: edges.into_iter().map(Line::new).collect(),
            });
        }
        let history = buses
            .iter()
            .map(Delays::output_lag)
            .max()
            .unwrap_or_default();
        Ok(Self {
            buses,
            #[cfg(feature = "devices")]
            leaves: leaves(paths),
            clock: Clock::new(history, lead),
            ..Self::default()
        })
    }

    pub fn restart(&mut self, s: Status, solo: bool) {
        self.clock.written = 0;
        self.clock.last_jump = 0;
        self.clock.jump = Jump::None;
        self.warm = if solo { 0 } else { self.clock.lead };
        self.ahead = (self.warm > 0).then_some(Status { ring: true, ..s });
        for delays in &mut self.buses {
            delays.direct.reset();
            delays.dry.reset();
            for line in &mut delays.outputs {
                line.reset();
            }
        }
    }

    /// Refill only if the old lookahead has already crossed a changed loop boundary.
    pub fn follow_loop(&mut self, s: Status, buses: &mut [Bus], route: &mut Route) {
        let Some(input) = &mut self.ahead else { return };
        input.repeat = s.repeat;
        if !s.playing || s.ended_at.is_some() {
            return;
        }
        let (end, _) = s.turn(&route.visits, route.wrap);
        if input.ended_at.is_none() && input.iteration == s.iteration && input.position < end {
            return;
        }
        self.restart(s, false);
        route.carry = Default::default();
        for bus in buses {
            bus.restart(s.position);
        }
    }
}

/// Align downstream automation and transport turns with the delayed input.
#[derive(Clone, Copy)]
struct Stamp {
    position: u64,
    tail: bool,
    jump: Jump,
}

#[derive(Clone, Default)]
pub(super) struct Clock {
    history: Arc<[Stamp]>,
    lead: usize,
    written: u64,
    last_jump: u64,
    pub jump: Jump,
    start: usize,
}

impl Clock {
    fn new(delay: usize, lead: usize) -> Self {
        Self {
            history: vec![
                Stamp {
                    position: 0,
                    tail: false,
                    jump: Jump::None
                };
                delay + MIX_FRAMES
            ]
            .into(),
            lead,
            jump: Jump::None,
            ..Self::default()
        }
    }
    pub fn record(&mut self, pos: u64, tail: bool, len: usize) {
        let n = self.history.len();
        self.start = (self.written % n as u64) as usize;
        if self.jump != Jump::None {
            self.last_jump = self.written;
        }
        let (prefix, suffix) = Arc::get_mut(&mut self.history)
            .unwrap()
            .split_at_mut(self.start);
        for (i, slot) in suffix.iter_mut().chain(prefix).take(len).enumerate() {
            *slot = Stamp {
                position: if tail { pos } else { pos + i as u64 },
                tail,
                jump: if i == 0 { self.jump } else { Jump::None },
            };
        }
        self.written += len as u64;
        self.jump = Jump::None;
    }
    pub fn process(
        &self,
        lag: usize,
        fx: &mut dyn Effect,
        frames: &mut [Stereo],
    ) -> Result<(), (usize, Fault)> {
        let n = self.history.len();
        let mut start = ((lag + frames.len()) as u64)
            .saturating_sub(self.written)
            .min(frames.len() as u64) as usize;
        frames[..start].fill([0.; 2]);
        let at = |i: usize| self.history[(self.start + n - lag + i) % n];
        while start < frames.len() {
            let stamp = at(start);
            match stamp.jump {
                Jump::Loop(_) => fx.relocate(stamp.position),
                Jump::End(_) => fx.ring_out(),
                Jump::Visit => {
                    fx.reset();
                    fx.relocate(stamp.position);
                }
                Jump::None => {}
            }
            let age = (lag + frames.len() - start) as u64;
            let mut end = frames.len();
            if age > self.written - self.last_jump {
                end = start + 1;
                while end < frames.len() && at(end).jump == Jump::None {
                    end += 1;
                }
            }
            let data = &mut frames[start..end];
            if stamp.tail {
                fx.process_tail(stamp.position, data)
            } else {
                fx.process_block(stamp.position, data)
            }
            .map_err(|(i, cause)| (start + i, cause))?;
            start = end;
        }
        Ok(())
    }
}
