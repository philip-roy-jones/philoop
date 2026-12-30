//! Run via tools/run.sh or tools/run.ps1 with the command
//! cargo run --locked --release -p philoop-engine --no-default-features --example pact_performance.
//! Requires clang++ and wasm-ld. Writes JSON lines for matched DSP and clocked mixer runs.
//! Compilation, instantiation, buffer preparation and parity checks are outside the DSP timers.
//! --packed uses explicit SIMD on both targets. --dsp-only skips clocked playback.
//! --quick runs just the 48 kHz, 128-frame DSP comparison.
//! --heavy runs a synth through 8x drive, convolution and spectral EQ. Add --packed
//! and optionally --unroll to compare the same optimizations on both targets.
pub mod fixture;
mod kernels;
mod pace;
use anyhow::{ensure, Result};
use fixture::Kernel;
use kernels::{Pair, Runtime};
use philoop_engine::session::Effect;
use serde_json::json;
use std::time::Instant;

type Chain = Vec<Box<dyn Effect>>;
const ROUNDS: usize = 4;
const BLOCKS: usize = 1024;
const MIX_TRACKS: usize = 32;

struct Workload<'a> {
    name: &'static str,
    packed: bool,
    unroll: bool,
    tracks: usize,
    chain: &'a [&'a Pair],
}

impl Workload<'_> {
    fn latency(&self) -> usize {
        self.chain.iter().map(|p| p.latency()).sum()
    }

    fn create(&self, runtime: Runtime, rate: u32) -> Result<Chain> {
        self.chain
            .iter()
            .map(|pair| pair.open(runtime, rate))
            .collect()
    }
}

struct Run {
    chains: Vec<Chain>,
    samples: Vec<[f32; 2]>,
    times: Vec<u64>,
    position: u64,
}

impl Run {
    fn new(job: &Workload, runtime: Runtime, rate: u32, frames: usize) -> Result<Self> {
        Ok(Self {
            chains: (0..job.tracks)
                .map(|_| job.create(runtime, rate))
                .collect::<Result<_>>()?,
            samples: vec![[0.; 2]; frames * job.tracks],
            times: Vec::with_capacity(ROUNDS * BLOCKS),
            position: 0,
        })
    }

    fn block(&mut self, input: &[[f32; 2]]) {
        self.samples.copy_from_slice(input);
        let frames = input.len() / self.chains.len();
        let start = Instant::now();
        for (track, samples) in self
            .chains
            .iter_mut()
            .zip(self.samples.chunks_exact_mut(frames))
        {
            for processor in track {
                processor
                    .process_block(self.position, samples)
                    .expect("benchmark processor failed");
            }
        }
        let ns = start.elapsed().as_nanos() as u64;
        std::hint::black_box(&self.samples);
        self.times.push(ns);
        self.position += frames as u64;
    }
}

fn identical(a: &[[f32; 2]], b: &[[f32; 2]]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(l, r)| l.map(f32::to_bits) == r.map(f32::to_bits))
}

fn verify(a: &Run, b: &Run, latency: usize) -> Result<()> {
    ensure!(a.position == b.position, "unaligned audio");
    ensure!(
        identical(&a.samples, &b.samples),
        "native and PACT samples differ at frame {}",
        a.position
    );
    for block in a.samples.chunks_exact(a.samples.len() / a.chains.len()) {
        ensure!(
            block.iter().flatten().all(|x| x.is_finite())
                && (a.position <= latency as u64 || block.iter().flatten().any(|&x| x != 0.)),
            "silent or invalid block at frame {}",
            a.position
        );
    }
    Ok(())
}

fn percentile(sorted: &[u64], per_mille: usize) -> u64 {
    sorted[(per_mille * sorted.len()).div_ceil(1000) - 1]
}

fn summary(times: &mut [u64], budget_ns: f64) -> serde_json::Value {
    let mean = times.iter().sum::<u64>() as f64 / times.len() as f64 / 1e3;
    times.sort_unstable();
    let us = |n| percentile(times, n) as f64 / 1e3;
    json!({
        "mean_us":mean,"p50_us":us(500),"p95_us":us(950),"p99_us":us(990),"p999_us":us(999),"max_us":us(1000),
        "p99_budget_percent":100. * percentile(times,990) as f64 / budget_ns,
        "over_budget":times.iter().filter(|&&ns| ns as f64 > budget_ns).count()
    })
}

fn input(frames: usize, instrument: bool) -> Vec<[f32; 2]> {
    if instrument {
        return vec![[0.; 2]; frames];
    }
    (0..frames)
        .map(|i| {
            [
                ((i * 17) % 59) as f32 / 64.0 - 0.5,
                ((i * 11) % 37) as f32 / 48.0 - 0.25,
            ]
        })
        .collect()
}

fn compare(job: &Workload, rate: u32, frames: usize) -> Result<()> {
    let mut native = Run::new(job, Runtime::Native, rate, frames)?;
    let mut pact = Run::new(job, Runtime::Pact, rate, frames)?;
    let input = input(frames * job.tracks, job.chain[0].instrument());
    for _ in 0..64 {
        native.block(&input);
        pact.block(&input);
        verify(&native, &pact, job.latency())?;
    }
    native.times.clear();
    pact.times.clear();
    for round in 0..ROUNDS {
        let order = if round % 2 == 0 {
            [&mut native, &mut pact]
        } else {
            [&mut pact, &mut native]
        };
        for run in order {
            for _ in 0..BLOCKS {
                run.block(&input);
            }
        }
        verify(&native, &pact, 0)?;
    }
    let budget = frames as f64 * 1e9 / rate as f64;
    let a = summary(&mut native.times, budget);
    let b = summary(&mut pact.times, budget);
    println!(
        "{}",
        json!({
            "mode":"dsp","workload":job.name,"packed":job.packed,"unroll":job.unroll,"rate":rate,"frames":frames,"tracks":job.tracks,
            "blocks":native.times.len(),"budget_us":budget/1e3,"native":a,"pact":b,
            "median_ratio":percentile(&pact.times,500) as f64/percentile(&native.times,500) as f64
        })
    );
    Ok(())
}

fn check_packed(reference: &Pair, packed: &Pair) -> Result<()> {
    for rate in [48_000, 96_000] {
        let mut scalar = reference.open(Runtime::Native, rate)?;
        let mut native = packed.open(Runtime::Native, rate)?;
        let mut pact = packed.open(Runtime::Pact, rate)?;
        let mut position = 0;
        for n in [1, 3, 4, 7, 31, 32, 63, 64, 127, 128]
            .into_iter()
            .cycle()
            .take(100)
        {
            let mut expected = input(n, reference.instrument());
            let mut a = expected.clone();
            let mut b = expected.clone();
            scalar
                .process_block(position, &mut expected)
                .expect("scalar");
            native.process_block(position, &mut a).expect("native");
            pact.process_block(position, &mut b).expect("PACT");
            for (i, sample) in expected.iter().enumerate() {
                let bits = sample.map(f32::to_bits);
                ensure!(
                    a[i].map(f32::to_bits) == bits && b[i].map(f32::to_bits) == bits,
                    "packed audio differs from scalar at {rate} Hz frame {}",
                    position + i as u64
                );
            }
            position += n as u64;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    ensure!(!cfg!(debug_assertions), "Use a full release build");
    let args: Vec<_> = std::env::args().skip(1).collect();
    for arg in &args {
        ensure!(
            matches!(
                arg.as_str(),
                "--quick" | "--dsp-only" | "--packed" | "--heavy" | "--unroll"
            ),
            "unknown option {arg}"
        );
    }
    let quick = args.iter().any(|arg| arg == "--quick");
    let packed = args.iter().any(|arg| arg == "--packed");
    let heavy = args.iter().any(|arg| arg == "--heavy");
    let unroll = args.iter().any(|arg| arg == "--unroll");
    ensure!(
        !unroll || (heavy && packed),
        "--unroll requires --heavy --packed"
    );
    let kinds: &[Kernel] = if heavy {
        &[
            Kernel::Synth,
            Kernel::Drive,
            Kernel::Convolution,
            Kernel::Spectral,
        ]
    } else {
        &[Kernel::Synth, Kernel::Eq, Kernel::Gain]
    };
    let plugins = kinds
        .iter()
        .map(|&kind| {
            let pair = Pair::build(kind, packed, unroll)?;
            if packed {
                check_packed(&Pair::build(kind, false, false)?, &pair)?;
            }
            Ok(pair)
        })
        .collect::<Result<Vec<_>>>()?;
    let chain: Vec<_> = plugins.iter().collect();
    let mix = Workload {
        name: if heavy { "heavy" } else { "mix" },
        packed,
        unroll,
        tracks: if heavy { 8 } else { MIX_TRACKS },
        chain: &chain,
    };
    for rate in [48_000, 96_000] {
        for frames in [32, 64, 128] {
            if quick && (rate != 48_000 || frames != 128) {
                continue;
            }
            if !heavy {
                for (name, pair) in [
                    ("gain", &plugins[2]),
                    ("eq", &plugins[1]),
                    ("synth", &plugins[0]),
                ] {
                    compare(
                        &Workload {
                            name,
                            packed,
                            unroll,
                            tracks: 16,
                            chain: &[pair],
                        },
                        rate,
                        frames,
                    )?;
                }
            }
            compare(&mix, rate, frames)?;
        }
    }
    if quick || args.iter().any(|arg| arg == "--dsp-only") {
        return Ok(());
    }
    let mut order = [Runtime::Native, Runtime::Pact];
    for round in 1..=ROUNDS {
        for (rate, frames, tracks) in [
            (48_000, 128, if heavy { 4 } else { 8 }),
            (48_000, 128, mix.tracks),
            (48_000, 64, mix.tracks),
            (96_000, 128, mix.tracks),
            (96_000, 64, mix.tracks),
        ] {
            let play = |runtime| pace::run(round, runtime, rate, frames, tracks, &mix);
            let a = play(order[0])?;
            let b = play(order[1])?;
            ensure!(
                identical(&a, &b),
                "mismatched paced audio at {rate} Hz, {frames} frames, {tracks} tracks"
            );
        }
        order.reverse();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parity_requires_all_sample_bits_and_the_same_length() {
        assert!(!identical(&[[0., -0.]], &[[0., 0.]]));
        assert!(!identical(&[[1., 1.]], &[[1., 1.], [1., 1.]]));
    }
    #[test]
    fn comparison_detects_a_silent_track_and_divergent_output() {
        let mut run = Run {
            chains: vec![vec![], vec![]],
            samples: vec![[0.1, 0.3], [0., 0.]],
            times: vec![],
            position: 1,
        };
        assert!(verify(&run, &run, 0).is_err());
        verify(&run, &run, 1).unwrap();
        run.samples[1][0] = 0.1;
        verify(&run, &run, 0).unwrap();
        let other = Run {
            samples: vec![[0.1, 0.3], [0.2, 0.]],
            chains: vec![vec![], vec![]],
            times: vec![],
            position: 1,
        };
        assert!(verify(&run, &other, 0).is_err());
    }

    #[test]
    fn deadline_is_for_the_entire_block_and_equality_is_on_time() {
        let stats = summary(&mut [500, 400, 600, 100, 200, 300], 500.);
        assert_eq!(stats["over_budget"], 1);
        assert_eq!(stats["mean_us"], 0.35);
        assert_eq!(stats["p50_us"], 0.3);
        assert_eq!(stats["p99_budget_percent"], 120.);
        let data: Vec<u64> = (1..=1000).collect();
        assert_eq!(percentile(&data, 990), 990);
        assert_eq!(percentile(&data, 999), 999);
    }

    #[test]
    #[ignore = "requires clang++ and wasm-ld"]
    fn heavy_effects_match_scalar_across_block_boundaries() -> Result<()> {
        for (kind, latency) in [
            (Kernel::Convolution, 0),
            (Kernel::Drive, 31),
            (Kernel::Spectral, 1024),
        ] {
            let reference = Pair::build(kind, false, false)?;
            assert_eq!(reference.latency(), latency);
            for unroll in [false, true] {
                let packed = Pair::build(kind, true, unroll)?;
                assert_eq!(packed.latency(), latency);
                check_packed(&reference, &packed)?;
            }
        }
        Ok(())
    }
}
