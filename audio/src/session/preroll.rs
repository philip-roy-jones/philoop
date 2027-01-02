//! Run independent PACT chains during device pre-roll. Jobs own all the
//! state they touch and return it before the next command boundary. The
//! callback and the steady-state mixer never wait on a helper.
use super::*;
use std::{
    ops::Range,
    thread,
    time::{Duration, Instant},
};

const CHAIN: usize = 8;
const CHAINS: usize = 4;
type Prefix = Result<(), (usize, Fault)>;

struct Job {
    range: Range<usize>,
    buses: Vec<Bus>,
    delays: Vec<latency::Delays>,
    frames: [Stereo; MIX_FRAMES],
    result: Prefix,
}

impl Job {
    fn new() -> Self {
        Self {
            range: 0..0,
            buses: (0..CHAIN).map(|_| Bus::new(None, [1.; 2])).collect(),
            delays: (0..CHAIN).map(|_| latency::Delays::default()).collect(),
            frames: [[0.; 2]; MIX_FRAMES],
            result: Ok(()),
        }
    }
    fn exchange(&mut self, buses: &mut [Bus], delays: &mut [latency::Delays]) {
        self.buses[..self.range.len()].swap_with_slice(&mut buses[self.range.clone()]);
        self.delays[..self.range.len()].swap_with_slice(&mut delays[self.range.clone()]);
    }
    fn process(&mut self, clock: &latency::Clock, pos: u64, tail: bool, mut len: usize) {
        self.result = Ok(());
        for i in (0..self.range.len()).rev() {
            if let Err((valid, fault)) = self.buses[i].process(
                pos,
                tail,
                &mut self.frames[..len],
                Some(&mut self.delays[i]),
                clock,
            ) {
                self.result = Err((valid, fault));
                len = valid;
            }
            if i != 0 {
                debug_assert!(!self.delays[i].routed_delay(0));
                self.buses[i - 1].add_block(&self.frames[..len]);
            }
        }
    }
}

struct Batch {
    jobs: Vec<Job>,
    count: usize,
    input: Option<(latency::Clock, u64, bool, usize)>,
    #[cfg(test)]
    heap_calls: usize,
}

impl Batch {
    fn new() -> Box<Self> {
        Box::new(Self {
            jobs: (0..CHAINS).map(|_| Job::new()).collect(),
            count: 0,
            input: None,
            #[cfg(test)]
            heap_calls: 0,
        })
    }
    fn process(&mut self) {
        let (clock, pos, tail, len) = self.input.take().unwrap();
        for job in &mut self.jobs[..self.count] {
            job.process(&clock, pos, tail, len);
        }
    }
}

struct Worker {
    send: Producer<Box<Batch>>,
    receive: Consumer<Box<Batch>>,
    thread: JoinHandle<()>,
}

impl Worker {
    fn new(rate: u32, block: usize) -> std::io::Result<Self> {
        let (send, mut inbox) = RingBuffer::<Box<Batch>>::new(1);
        let (mut outbox, receive) = RingBuffer::new(1);
        let thread = thread::Builder::new()
            .name("philoop-preroll".into())
            .spawn(move || {
                let _priority = bridge::promote(block, rate);
                loop {
                    if let Ok(mut batch) = inbox.pop() {
                        #[cfg(test)]
                        {
                            batch.heap_calls =
                                crate::callback_tests::heap_calls(|| batch.process());
                        }
                        #[cfg(not(test))]
                        batch.process();
                        if outbox.push(batch).is_err() {
                            return;
                        }
                    } else if inbox.is_abandoned() {
                        return;
                    } else {
                        thread::park();
                    }
                }
            })?;
        Ok(Self {
            send,
            receive,
            thread,
        })
    }
}

#[derive(Default)]
pub(super) struct Pool {
    workers: Vec<Worker>,
    batches: Vec<Option<Box<Batch>>>,
    current: usize,
    count: usize,
}

impl Drop for Pool {
    fn drop(&mut self) {
        for worker in self.workers.drain(..) {
            drop(worker.send);
            worker.thread.thread().unpark();
        }
    }
}

impl Pool {
    pub fn new(rate: u32, block: usize) -> Self {
        let threads = thread::available_parallelism().map_or(1, |n| n.get().min(4));
        Self::with_threads(rate, block, threads)
    }
    fn with_threads(rate: u32, block: usize, threads: usize) -> Self {
        let workers: Vec<_> = (1..threads)
            .filter_map(|_| Worker::new(rate, block).ok())
            .collect();
        if workers.is_empty() {
            return Self::default();
        }
        Self {
            batches: (0..=workers.len()).map(|_| Some(Batch::new())).collect(),
            workers,
            ..Self::default()
        }
    }

    pub fn run(
        &mut self,
        buses: &mut [Bus],
        alignment: &mut Alignment,
        pos: u64,
        tail: bool,
        len: usize,
    ) -> Prefix {
        let width = self.batches.len();
        if width == 0 || alignment.leaves.len() < width || len == 0 {
            return Ok(());
        }
        self.current = 0;
        self.count = 0;
        for batch in &mut self.batches {
            batch.as_mut().unwrap().count = 0;
        }
        for range in &alignment.leaves {
            if range.len() > CHAIN || !buses[range.clone()].iter().all(independent) {
                continue;
            }
            let batch = self.batches[self.count % width].as_mut().unwrap();
            batch.jobs[batch.count].range = range.clone();
            batch.count += 1;
            self.count += 1;
            if self.count == CHAINS * width {
                break;
            }
        }
        if self.count < width {
            self.count = 0;
            return Ok(());
        }
        for (i, slot) in self.batches.iter_mut().enumerate() {
            let batch = slot.as_mut().unwrap();
            batch.input = Some((alignment.clock.clone(), pos, tail, len));
            for job in &mut batch.jobs[..batch.count] {
                job.exchange(buses, &mut alignment.buses);
            }
            if let Some(worker) = self.workers.get_mut(i) {
                worker
                    .send
                    .push(slot.take().unwrap())
                    .unwrap_or_else(|_| unreachable!());
                worker.thread.thread().unpark();
            } else {
                batch.process();
            }
        }
        // SAFETY: On worker failure stop the producer before any new claim.
        //   The missing state is still exclusively owned by that worker.
        let begin = Instant::now();
        for (worker, slot) in self.workers.iter_mut().zip(&mut self.batches) {
            loop {
                if let Ok(batch) = worker.receive.pop() {
                    *slot = Some(batch);
                    break;
                }
                if worker.receive.is_abandoned() || begin.elapsed() > Duration::from_millis(100) {
                    return Err((0, Fault::WorkerLost));
                }
                thread::yield_now();
            }
        }
        for batch in self.batches.iter_mut().flatten() {
            for job in &mut batch.jobs[..batch.count] {
                job.exchange(buses, &mut alignment.buses);
            }
        }
        Ok(())
    }

    /// Replay completed paths into the ordinary mixer in bus order.
    pub fn next(&mut self, i: &mut usize, frames: &mut [Stereo]) -> Option<Prefix> {
        if self.current == self.count {
            return None;
        }
        let width = self.batches.len();
        let batch = self.batches[self.current % width].as_ref().unwrap();
        let job = &batch.jobs[self.current / width];
        if job.range.end != *i + 1 {
            return None;
        }
        self.current += 1;
        *i = job.range.start;
        frames.copy_from_slice(&job.frames[..frames.len()]);
        Some(match job.result {
            Err((n, fault)) if n < frames.len() => Err((n, fault)),
            _ => Ok(()),
        })
    }
}

fn independent(bus: &Bus) -> bool {
    bus.effect.as_deref().is_none_or(|effect| {
        let kernel = effect as &dyn std::any::Any;
        kernel.is::<crate::pact::PactEffect>() || kernel.is::<crate::pact::PactInstrument>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pact::{HostInfo, PactEffect, Tempo};

    fn session(fault: bool, threads: usize) -> Result<(Session, Engine)> {
        let mut writer = Session::new(48000, MIX_FRAMES, Output::Manual)?;
        let mut engine = writer.manual.take().unwrap();
        if threads > 1 {
            engine.preroll = Pool::with_threads(48000, MIX_FRAMES, threads);
            assert_eq!(engine.preroll.workers.len(), threads - 1);
        }
        let delay =
            serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/delay.pact"))?;
        let error = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/pact/error-effect.pact"
        ))?;
        writer.pcm(
            1,
            (1..=8192)
                .map(|i| [i as f32 / 8192., -(i as f32) / 4096.])
                .collect(),
        )?;
        let mut edits = vec![Edit::Bus {
            id: 1,
            parent: None,
            level: [0.125; 2],
        }];
        for index in 0u64..8 {
            let base = 2 + index * 2;
            for (id, parent) in [(base, 1), (base + 1, base)] {
                edits.push(Edit::Bus {
                    id,
                    parent: Some(parent),
                    level: [1.; 2],
                });
                if id == base && index.is_multiple_of(2) {
                    continue;
                }
                let bundle = if fault && index == 7 && id == base + 1 {
                    &error
                } else {
                    &delay
                };
                let host = HostInfo {
                    time: Tempo::new([(0, 120., 0.), (37, 60., 37. / 24000.)])?,
                    ..HostInfo::default()
                };
                edits.push(Edit::Insert {
                    id,
                    effect: Box::new(PactEffect::open(bundle, 48000, None, None, host, false)?),
                });
            }
            edits.push(Edit::Meter { id: base });
            edits.push(Edit::Put(Hit {
                id: base,
                bus: base + 1,
                start: 0,
                stop: 8192,
                offset: 0,
                fade_in: 0,
                fade_out: 0,
                release: 0,
                level: [1.; 2],
                source: Source::Media(1),
            }));
        }
        writer.submit(0, 1, edits)?;
        writer.play(0, vec![[0, 8192]], false)?;
        Ok((writer, engine))
    }

    #[test]
    fn preroll_preserves_unequal_chains_metering_and_seek_without_allocating() -> Result<()> {
        let (mut reference, mut serial) = session(false, 1)?;
        let (mut writer, mut parallel) = session(false, 4)?;
        let mut a = [[0.; 2]; MIX_FRAMES];
        let mut b = a;
        for step in 0..10 {
            if step == 1 {
                for s in [&mut reference, &mut writer] {
                    s.play(0, vec![[256, 8192]], false)?;
                }
            }
            let expected = serial.device_block(&mut a, 2048);
            crate::callback_tests::assert_no_alloc(|| {
                assert_eq!(parallel.device_block(&mut b, 2048), expected);
            });
            assert_eq!(parallel.preroll.current, 8);
            for batch in parallel.preroll.batches.iter().flatten() {
                assert_eq!(batch.heap_calls, 0);
            }
            assert_eq!(parallel.state.clock, serial.state.clock);
            assert_eq!(parallel.state.fault, None);
            assert_eq!(parallel.input().position, serial.input().position);
            if expected == DeviceStep::Output {
                assert_eq!(a, b);
                if step == 4 {
                    assert_eq!(b[0], [257. / 8192., -257. / 4096.]);
                }
            }
            for (x, y) in parallel.buses.iter().zip(&serial.buses) {
                assert_eq!(x.peak, y.peak);
            }
        }
        assert_eq!(parallel.state.clock, 6 * 128);
        Ok(())
    }

    #[test]
    fn preroll_failure_keeps_the_plugin_fault_and_valid_prefix() -> Result<()> {
        let mut serial_cost = None;
        for threads in [1, 2] {
            let (_writer, mut engine) = session(true, threads)?;
            let mut frames = [[1.; 2]; MIX_FRAMES];
            let producer = crate::callback_tests::heap_calls(|| {
                assert_eq!(engine.device_block(&mut frames, 2048), DeviceStep::Output);
            });
            let workers = engine
                .preroll
                .batches
                .iter()
                .flatten()
                .map(|batch| batch.heap_calls)
                .sum::<usize>();
            // EXTERNAL: PACT formats its terminal fault detail once. Compare
            //   all producer and helper heap calls to the same serial fault.
            let cost = producer + workers;
            assert_eq!(cost, *serial_cost.get_or_insert(cost));
            assert_eq!(engine.state.fault, Some(Fault::Plugin));
            assert_eq!(engine.input().position, 37);
            assert_eq!(engine.state.fault_at, 0);
            assert_eq!(frames, [[0.; 2]; MIX_FRAMES]);
        }
        Ok(())
    }
}
