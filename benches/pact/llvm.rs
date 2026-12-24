//! Matched plugin calls with planar stereo transfers, outside the device mixer.
use crate::{
    aot, disasm,
    fixture::{Fixture, Kernel},
    probe,
};
use anyhow::{ensure, Context, Result};
use pact_host::{spec::Transport, CompiledCore, PactEngine};
use serde_json::json;
use std::{path::Path, sync::Arc, time::Instant};

type Block = [f32; 256];
type Processor<'a> = Box<dyn FnMut(&Block, &mut Block) -> Result<()> + 'a>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Runtime {
    Native,
    Cranelift,
    WasmEdge,
    CraneliftEpochs,
    WasmEdgeInterruptible,
    Wamr,
    WamrHardware,
    PactHost,
}

struct Plugin<'a> {
    kind: Kernel,
    fixture: Fixture,
    pact: Arc<CompiledCore>,
    cranelift: [wasmtime::Module; 2],
    llvm: Vec<(Runtime, aot::Module<'a>)>,
}

fn wt(e: wasmtime::Error) -> anyhow::Error {
    anyhow::anyhow!("{e:#}")
}

impl<'a> Plugin<'a> {
    fn new(
        engine: &PactEngine,
        sdks: &'a [aot::Sdk],
        kind: Kernel,
        unroll: bool,
        hardware: bool,
        dump: Option<&Path>,
    ) -> Result<Self> {
        let fixture = Fixture::build(kind, true, unroll)?;
        let dir = dump.map(|root| {
            root.join(format!(
                "{kind:?}-{}",
                if unroll { "unroll" } else { "simd" }
            ))
        });
        let dir = dir.as_deref();
        if let Some(dir) = dir {
            disasm::inputs(dir, &fixture)?;
        }
        let compile = |epochs| probe::compile(&fixture.wasm, false, epochs, dir).map_err(wt);
        let mut llvm = Vec::new();
        for sdk in sdks {
            let build = |mode| sdk.compile(&fixture, mode, dir);
            match sdk.kind {
                aot::Kind::WasmEdge => {
                    llvm.push((Runtime::WasmEdge, build(aot::Mode::Default)?));
                    llvm.push((
                        Runtime::WasmEdgeInterruptible,
                        build(aot::Mode::Interruptible)?,
                    ));
                }
                aot::Kind::Wamr => {
                    llvm.push((Runtime::Wamr, build(aot::Mode::Default)?));
                    if hardware {
                        llvm.push((Runtime::WamrHardware, build(aot::Mode::HardwareBounds)?));
                    }
                }
            }
        }
        Ok(Self {
            kind,
            pact: engine.compile(&fixture.wasm)?,
            cranelift: [compile(false)?, compile(true)?],
            llvm,
            fixture,
        })
    }

    fn open(&self, runtime: Runtime, rate: u32, n: usize) -> Result<Processor<'_>> {
        let channels = if self.kind == Kernel::Synth { 0 } else { 2 };
        Ok(match runtime {
            Runtime::Native => {
                let mut cpu = self.fixture.cpu(rate);
                Box::new(move |input, output| {
                    cpu.process(input, output, n);
                    Ok(())
                })
            }
            Runtime::Cranelift | Runtime::CraneliftEpochs => {
                let module =
                    &self.cranelift[usize::from(matches!(runtime, Runtime::CraneliftEpochs))];
                let mut guest = probe::Probe::new(module, rate, n as u32, channels).map_err(wt)?;
                Box::new(move |input, output| {
                    guest.input(input);
                    guest.process().map_err(wt)?;
                    for (dst, src) in output.iter_mut().zip(guest.output().as_chunks::<4>().0) {
                        *dst = f32::from_le_bytes(*src);
                    }
                    Ok(())
                })
            }
            Runtime::WasmEdge
            | Runtime::WasmEdgeInterruptible
            | Runtime::Wamr
            | Runtime::WamrHardware => {
                let (_, module) = self
                    .llvm
                    .iter()
                    .find(|(kind, _)| *kind == runtime)
                    .context("missing AOT module")?;
                let mut guest = module.open(rate, n, channels)?;
                Box::new(move |input, output| guest.process(input, output))
            }
            Runtime::PactHost => {
                let mut guest = self.pact.instantiate(rate as f64, n as u32, None, None)?;
                Box::new(move |input, output| {
                    let inputs = [&input[..n], &input[n..2 * n]];
                    let (l, r) = output[..2 * n].split_at_mut(n);
                    guest.process(
                        &inputs[..channels as usize],
                        &mut [l, r],
                        n,
                        &[],
                        &Transport::default(),
                    )
                })
            }
        })
    }
}

struct Run<'a> {
    runtime: Runtime,
    tracks: Vec<Vec<Processor<'a>>>,
    audio: Vec<Block>,
    times: Vec<f64>,
}

impl Run<'_> {
    fn render(&mut self, input: &Block, blocks: usize) -> Result<f64> {
        let mut temp = [0.; 256];
        let mut other = [0.; 256];
        let start = Instant::now();
        for block in self.audio.chunks_exact_mut(self.tracks.len()).take(blocks) {
            for (track, out) in self.tracks.iter_mut().zip(block) {
                let (last, rest) = track.split_last_mut().unwrap();
                let (mut a, mut b) = (&mut temp, &mut other);
                for (i, effect) in rest.iter_mut().enumerate() {
                    effect(if i == 0 { input } else { a }, b)?;
                    std::mem::swap(&mut a, &mut b);
                }
                last(if rest.is_empty() { input } else { a }, out)?;
            }
        }
        Ok(start.elapsed().as_nanos() as f64 / blocks as f64)
    }
}

fn verify(reference: &[Block], samples: &[Block], frames: usize) -> Result<()> {
    ensure!(
        reference.len() == samples.len(),
        "different capture lengths"
    );
    for (i, (a, b)) in reference.iter().zip(samples).enumerate() {
        ensure!(
            a[..2 * frames]
                .iter()
                .zip(b)
                .all(|(x, y)| x.is_finite() && x.to_bits() == y.to_bits()),
            "invalid or different audio at block index {i}"
        );
    }
    Ok(())
}

fn measure(chain: &[Plugin], rate: u32, frames: usize, unroll: bool) -> Result<()> {
    let tracks = if chain.len() == 1 { 1 } else { 8 };
    let name = if tracks == 1 {
        format!("{:?}", chain[0].kind)
    } else {
        "Mix".to_owned()
    };
    let blocks = if tracks == 1 { 1024 } else { 256 };
    let input = std::array::from_fn(|i| ((i * 17) % 59) as f32 / 64. - 0.5);
    let mut runs = Vec::new();
    let base = [
        Runtime::Native,
        Runtime::Cranelift,
        Runtime::CraneliftEpochs,
        Runtime::PactHost,
    ];
    for runtime in base
        .into_iter()
        .chain(chain[0].llvm.iter().map(|(r, _)| *r))
    {
        let track = || {
            chain
                .iter()
                .map(|plugin| plugin.open(runtime, rate, frames))
                .collect::<Result<Vec<_>>>()
        };
        runs.push(Run {
            runtime,
            tracks: (0..tracks).map(|_| track()).collect::<Result<_>>()?,
            audio: vec![[0.; 256]; tracks * blocks],
            times: Vec::with_capacity(base.len() + chain[0].llvm.len()),
        });
    }
    for run in &mut runs {
        run.render(&input, 64)?;
    }
    for round in 0..runs.len() {
        for i in 0..runs.len() {
            let idx = (round + i) % runs.len();
            let run = &mut runs[idx];
            let ns = run.render(&input, blocks)?;
            run.times.push(ns);
        }
        let reference = &runs[0].audio;
        ensure!(
            reference.iter().flatten().any(|&x| x != 0.),
            "silent native output"
        );
        for run in &runs[1..] {
            verify(reference, &run.audio, frames)
                .with_context(|| format!("{name} {:?} round {round}", run.runtime))?;
        }
    }
    for run in runs {
        println!(
            "{}",
            json!({
                "kernel":name,"unroll":unroll,"rate":rate,"frames":frames,"tracks":tracks,
                "runtime":format!("{:?}",run.runtime),"blocks_per_round":blocks,"ns_per_block":run.times,
            })
        );
    }
    Ok(())
}

pub fn compare(
    engine: &PactEngine,
    sdks: &[aot::Sdk],
    heavy: bool,
    hardware: bool,
    dump: Option<&Path>,
) -> Result<()> {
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
    for &unroll in if heavy {
        &[false, true][..]
    } else {
        &[false][..]
    } {
        let chain = kinds
            .iter()
            .map(|&kind| Plugin::new(engine, sdks, kind, unroll, hardware, dump))
            .collect::<Result<Vec<_>>>()?;
        for effect in &chain {
            measure(std::slice::from_ref(effect), 48_000, 128, unroll)?;
        }
        for (rate, frames) in [(48_000, 128), (96_000, 64), (96_000, 32)] {
            measure(&chain, rate, frames, unroll)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_both_channels_in_every_block_and_ignores_unused_capacity() {
        let mut a = [[0.; 256]; 3];
        let mut b = a;
        b[0][128] = 1.;
        verify(&a, &b, 64).unwrap();
        b[1][127] = 1.;
        assert!(verify(&a, &b, 64).is_err());
        a[1][127] = f32::INFINITY;
        assert!(verify(&a, &a, 64).is_err());
        assert!(verify(&a, &b[..2], 64).is_err());
    }
}
