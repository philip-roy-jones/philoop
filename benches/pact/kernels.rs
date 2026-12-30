use crate::fixture::{Cpu, Fixture, Kernel};
use anyhow::Result;
use philoop_engine::{
    pact::{self, spec::PluginBundle, HostInfo, PactEffect, PactInstrument},
    session::{Effect, Fault},
};

#[derive(Clone, Copy, Debug)]
pub enum Runtime {
    Native,
    Pact,
}

struct Native {
    cpu: Cpu,
    synth: bool,
    latency: u32,
}
impl Effect for Native {
    fn latency_samples(&self) -> u32 {
        self.latency
    }

    fn reset(&mut self) {
        self.cpu.reset();
    }

    fn tick(&mut self, position: u64, mut frame: [f32; 2]) -> [f32; 2] {
        self.process_block(position, std::slice::from_mut(&mut frame))
            .expect("native fixture");
        frame
    }

    fn process_block(&mut self, _: u64, audio: &mut [[f32; 2]]) -> Result<(), (usize, Fault)> {
        for block in audio.chunks_mut(128) {
            let n = block.len();
            let mut input = [0.; 256];
            let mut output = [0.; 256];
            if !self.synth {
                for (i, &[l, r]) in block.iter().enumerate() {
                    input[i] = l;
                    input[n + i] = r;
                }
            }
            self.cpu.process(&input, &mut output, n);
            for (i, frame) in block.iter_mut().enumerate() {
                if self.synth {
                    frame[0] += output[i];
                    frame[1] += output[n + i];
                } else {
                    *frame = [output[i], output[n + i]];
                }
            }
        }
        Ok(())
    }
}

pub struct Pair {
    kind: Kernel,
    fixture: Fixture,
    bundle: PluginBundle,
}

impl Pair {
    pub fn instrument(&self) -> bool {
        self.kind == Kernel::Synth
    }

    pub fn latency(&self) -> usize {
        self.bundle.manifest.latency_samples as usize
    }

    pub fn build(kind: Kernel, packed: bool, unroll: bool) -> Result<Self> {
        let fixture = Fixture::build(kind, packed, unroll)?;
        let bytes = &fixture.wasm;
        let core = pact::shared_engine()?.compile(bytes)?;
        let probe = core.instantiate(48_000., 128, None, None)?;
        let bundle =
            PluginBundle::from_wasm(probe.manifest().clone(), bytes).map_err(anyhow::Error::msg)?;
        Ok(Self {
            kind,
            fixture,
            bundle,
        })
    }

    pub fn open(&self, runtime: Runtime, rate: u32) -> Result<Box<dyn Effect>> {
        let synth = self.instrument();
        match runtime {
            Runtime::Native => Ok(Box::new(Native {
                cpu: self.fixture.cpu(rate),
                synth,
                latency: self.bundle.manifest.latency_samples,
            })),
            Runtime::Pact if synth => Ok(Box::new(PactInstrument::open(
                &self.bundle,
                rate,
                vec![],
                None,
                None,
                HostInfo::default(),
            )?)),
            Runtime::Pact => Ok(Box::new(PactEffect::open(
                &self.bundle,
                rate,
                None,
                None,
                HostInfo::default(),
                false,
            )?)),
        }
    }
}
