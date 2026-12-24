//! Isolate code generation and boundary costs with the built-in DSP kernels.
//! cargo run --locked --release -p pact-host --example pact_profile
//! Pass --heavy for convolution, FFT and oversampling. --dump DIR disassembles
//! the timed native library, Wasm input and both non-canonicalizing Wasmtime
//! probes with llvm-objdump. DIR must be new and its parent must exist.
//! The raw Wasmtime probes accept no external module and never run application plugins.
//! The raw_ns baseline keeps canonicalization and epoch checks enabled for
//! comparison with earlier builds. The current host uses only epoch checks.
mod disasm;
mod fixture;
use anyhow::{ensure, Result};
use fixture::{Fixture, Kernel};
use pact_host::{spec::Transport, HostConfig, PactEngine};
use std::path::Path;
use std::time::Instant;
use wasmtime::{Config, Engine, Instance, Module, Store};

const FRAMES: usize = 128;

fn time(mut render: impl FnMut()) -> f64 {
    const BATCH: u128 = 128;
    let mut samples = [0; 33];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..BATCH {
            render();
        }
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / BATCH as f64
}

fn raw(
    wasm: &[u8],
    canonical: bool,
    epochs: bool,
    channels: u32,
    input: &[f32; FRAMES],
    dump: Option<&Path>,
) -> wasmtime::Result<(f64, Vec<u8>)> {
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
    let mut store = Store::new(&engine, ());
    store.set_epoch_deadline(25);
    let instance = Instance::new(&mut store, &module, &[])?;
    let base = instance
        .get_typed_func::<(), u32>(&mut store, "pact_io_base")?
        .call(&mut store, ())?;
    let init = instance.get_typed_func::<(f64, u32, u32, u32), i32>(&mut store, "pact_init")?;
    let process =
        instance.get_typed_func::<(u32, u32, u32, u32, u32), i32>(&mut store, "pact_process")?;
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    memory.grow(&mut store, 1)?;
    let stride = FRAMES as u32 * 4;
    let out = base + stride * channels;
    for i in 0..channels {
        for (j, sample) in input.iter().enumerate() {
            let addr = (base + i * stride) as usize + j * 4;
            memory.data_mut(&mut store)[addr..addr + 4].copy_from_slice(&sample.to_le_bytes());
        }
    }
    assert_eq!(
        init.call(&mut store, (48_000., FRAMES as u32, channels, 2))?,
        0
    );
    let ns = time(|| {
        let status = process
            .call(&mut store, (base, out, FRAMES as u32, 0, 0))
            .unwrap();
        assert_eq!(status, 0);
    });
    let samples = memory.data(&store)[out as usize..out as usize + 2 * FRAMES * 4].to_vec();
    Ok((ns, samples))
}

fn main() -> Result<()> {
    ensure!(!cfg!(debug_assertions), "Use release optimization");
    let mut args = std::env::args().skip(1);
    let mut heavy = false;
    let mut dump = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--heavy" => heavy = true,
            "--dump" => {
                dump =
                    Some(std::path::PathBuf::from(args.next().ok_or_else(|| {
                        anyhow::anyhow!("expected output directory")
                    })?))
            }
            _ => anyhow::bail!("unknown option {arg}"),
        }
    }
    if let Some(dir) = &dump {
        std::fs::create_dir(dir)?;
    }
    let engine = PactEngine::new(HostConfig::default())?;
    let input = std::array::from_fn(|i| ((i * 17) % 59) as f32 / 64.0 - 0.5);
    let kernels = if heavy {
        [
            ("convolution", Kernel::Convolution),
            ("spectral", Kernel::Spectral),
            ("drive", Kernel::Drive),
        ]
    } else {
        [
            ("gain", Kernel::Gain),
            ("eq", Kernel::Eq),
            ("synth", Kernel::Synth),
        ]
    };
    for (kind, kernel) in kernels {
        for variant in 0..=if heavy { 2 } else { 1 } {
            let packed = u8::from(variant > 0);
            let unroll = variant == 2;
            let fixture = Fixture::build(kernel, packed != 0, unroll)?;
            let dir = dump.as_ref().map(|d| d.join(format!("{kind}-{variant}")));
            if let Some(dir) = &dir {
                disasm::inputs(dir, &fixture)?;
            }
            let wasm = &fixture.wasm;
            let mut cpu = fixture.cpu(48_000);
            let mut stereo_input = [0.; FRAMES * 2];
            stereo_input[..FRAMES].copy_from_slice(&input);
            stereo_input[FRAMES..].copy_from_slice(&input);
            let mut stereo_output = [0.; FRAMES * 2];
            let native_ns = time(|| {
                cpu.process(&stereo_input, &mut stereo_output, FRAMES);
                std::hint::black_box(&stereo_output);
            });
            let mut plugin =
                engine
                    .compile(wasm)?
                    .instantiate(48_000., FRAMES as u32, None, None)?;
            let mut l = [0.; FRAMES];
            let mut r = [0.; FRAMES];
            let stereo = [&input[..], &input[..]];
            let channels = if kernel == Kernel::Synth { 0 } else { 2 };
            let ns = time(|| {
                plugin
                    .process(
                        &stereo[..channels],
                        &mut [&mut l, &mut r],
                        FRAMES,
                        &[],
                        &Transport::default(),
                    )
                    .unwrap();
                std::hint::black_box((&l, &r));
            });
            let reference: Vec<u8> = l.into_iter().chain(r).flat_map(f32::to_le_bytes).collect();
            ensure!(
                stereo_output
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .eq(reference.iter().copied()),
                "native {kind} differs from PACT"
            );
            let probe = |canonical: bool, epochs: bool| -> Result<f64> {
                let path = if canonical { None } else { dir.as_deref() };
                let (ns, samples) = raw(wasm, canonical, epochs, channels as u32, &input, path)
                    .map_err(|error| anyhow::anyhow!("{error:#}"))?;
                ensure!(samples == reference, "raw {kind} differs from PACT");
                Ok(ns)
            };
            println!(
                "{}",
                serde_json::json!({
                    "kernel":kind,"packed":packed,"unroll":unroll,"frames":FRAMES,"pact_ns":ns,"native_ns":native_ns,
                    "raw_ns":probe(true,true)?,"no_nan_canonicalization_ns":probe(false,true)?,
                    "no_epoch_checks_ns":probe(true,false)?,"neither_ns":probe(false,false)?
                })
            );
        }
    }
    Ok(())
}
