//! Direct Wasmtime probes for fixed, locally built PACT fixtures only.
use crate::disasm;
use std::path::Path;
use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

pub fn compile(
    wasm: &[u8],
    canonical: bool,
    epochs: bool,
    dump: Option<&Path>,
) -> wasmtime::Result<Module> {
    let mut cfg = Config::new();
    cfg.cranelift_opt_level(wasmtime::OptLevel::Speed)
        .cranelift_nan_canonicalization(canonical)
        .wasm_simd(true)
        .epoch_interruption(epochs);
    let engine = Engine::new(&cfg)?;
    let module = Module::new(&engine, wasm)?;
    if let Some(dir) = dump {
        disasm::compiled(dir, &module, epochs)
            .map_err(|e| wasmtime::Error::msg(format!("{e:#}")))?;
    }
    Ok(module)
}

type Process = TypedFunc<(u32, u32, u32, u32, u32), i32>;

pub struct Probe {
    store: Store<()>,
    process: Process,
    memory: Memory,
    base: u32,
    out: u32,
    frames: u32,
}

impl Probe {
    pub fn new(module: &Module, rate: u32, frames: u32, channels: u32) -> wasmtime::Result<Self> {
        let mut store = Store::new(module.engine(), ());
        store.set_epoch_deadline(25);
        let instance = Instance::new(&mut store, module, &[])?;
        let base = instance
            .get_typed_func::<(), u32>(&mut store, "pact_io_base")?
            .call(&mut store, ())?;
        let init = instance.get_typed_func::<(f64, u32, u32, u32), i32>(&mut store, "pact_init")?;
        let process = instance.get_typed_func(&mut store, "pact_process")?;
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        memory.grow(&mut store, 1)?;
        let out = base + frames * 4 * channels;
        assert_eq!(
            init.call(&mut store, (rate as f64, frames, channels, 2))?,
            0
        );
        Ok(Self {
            store,
            process,
            memory,
            base,
            out,
            frames,
        })
    }

    pub fn input(&mut self, samples: &[f32]) {
        let data =
            &mut self.memory.data_mut(&mut self.store)[self.base as usize..self.out as usize];
        for (buf, sample) in data.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
            *buf = sample.to_le_bytes();
        }
    }

    pub fn process(&mut self) -> wasmtime::Result<()> {
        let status = self
            .process
            .call(&mut self.store, (self.base, self.out, self.frames, 0, 0))?;
        assert_eq!(status, 0);
        Ok(())
    }

    pub fn output(&self) -> &[u8] {
        let start = self.out as usize;
        &self.memory.data(&self.store)[start..start + 8 * self.frames as usize]
    }
}
