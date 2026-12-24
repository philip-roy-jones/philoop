//! Compile the same embedded DSP for Wasm and the local CPU.
use anyhow::{ensure, Context, Result};
use libloading::Library;
use std::{fs, path::Path, process::Command, sync::Arc};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kernel {
    Gain = 0,
    Eq = 1,
    Synth = 2,
    Convolution = 3,
    Spectral = 4,
    Drive = 5,
}

type Init = unsafe extern "C" fn(*mut f32, f64);
type Process = unsafe extern "C" fn(*mut f32, *const f32, *mut f32, u32);

struct NativeCode {
    _library: Library,
    _dir: TempDir,
    init: Init,
    process: Process,
    state_floats: usize,
}

pub struct Fixture {
    code: Arc<NativeCode>,
    pub wasm: Vec<u8>,
    pub native_path: std::path::PathBuf,
}

pub struct Cpu {
    code: Arc<NativeCode>,
    state: Box<[f32]>,
    rate: u32,
}

impl Cpu {
    pub fn reset(&mut self) {
        // SAFETY: The library supplies its state size and the Arc keeps it alive.
        unsafe { (self.code.init)(self.state.as_mut_ptr(), self.rate as f64) }
    }

    pub fn process(&mut self, input: &[f32; 256], output: &mut [f32; 256], frames: usize) {
        assert!(frames <= 128);
        // SAFETY: The matched kernel accesses its declared state and at most
        //   2*frames planar samples per buffer. The Arc keeps the code alive.
        unsafe {
            (self.code.process)(
                self.state.as_mut_ptr(),
                input.as_ptr(),
                output.as_mut_ptr(),
                frames as u32,
            );
        }
    }
}

fn compile(
    dir: &Path,
    kind: Kernel,
    wasm: bool,
    packed: bool,
    unroll: bool,
) -> Result<std::path::PathBuf> {
    let file = dir.join(format!(
        "{kind:?}.{}",
        if wasm {
            "wasm"
        } else {
            std::env::consts::DLL_EXTENSION
        }
    ));
    let mut cmd = Command::new("clang++");
    cmd.current_dir(dir)
        .args([
            "-std=c++17",
            "-O3",
            "-fno-exceptions",
            "-fno-rtti",
            "-ffp-contract=off",
        ])
        .arg(format!("-DKERNEL={}", kind as u8))
        .arg(format!("-DPACKED_DSP={}", u8::from(packed)))
        .arg(format!("-DUNROLL_DSP={}", u8::from(unroll)));
    if wasm {
        cmd.args([
            "--target=wasm32",
            "-msimd128",
            "-mbulk-memory",
            "-nostdlib",
            "-Wl,--no-entry",
        ]);
    } else {
        cmd.args(["-march=native", "-shared"]);
        if !cfg!(windows) {
            cmd.arg("-fPIC");
        }
    }
    let result = cmd
        .arg("dsp.cpp")
        .arg("-o")
        .arg(&file)
        .output()
        .context("Install clang++ and wasm-ld for the PACT benchmark")?;
    ensure!(
        result.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(file)
}

impl Fixture {
    pub fn build(kind: Kernel, packed: bool, unroll: bool) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = root.as_path();
        fs::write(dir.join("dsp.cpp"), include_bytes!("dsp.cpp"))?;
        let header: Option<&[u8]> = match kind {
            Kernel::Convolution => Some(include_bytes!("convolution.h")),
            Kernel::Spectral => Some(include_bytes!("spectral.h")),
            Kernel::Drive => Some(include_bytes!("drive.h")),
            _ => None,
        };
        if let Some(source) = header {
            fs::write(dir.join("kernel.h"), source)?;
        }
        let file = compile(dir, kind, false, packed, unroll)?;
        // SAFETY: Only load the library just built from the embedded dsp.cpp
        //   in this invocation's private temporary directory, with its exact ABI.
        let native = unsafe {
            let library = Library::new(&file)?;
            let state_floats =
                library.get::<unsafe extern "C" fn() -> u32>(b"native_state_floats")?() as usize;
            if header.is_some() {
                let validate = library.get::<unsafe extern "C" fn() -> i32>(b"native_validate")?;
                ensure!(validate() == 1, "{kind:?} failed its signal test");
            }
            Arc::new(NativeCode {
                state_floats,
                init: *library.get::<Init>(b"native_init")?,
                process: *library.get::<Process>(b"native_process")?,
                _library: library,
                _dir: temp,
            })
        };
        let bytes = fs::read(compile(dir, kind, true, packed, unroll)?)?;
        Ok(Self {
            native_path: file,
            code: native,
            wasm: bytes,
        })
    }

    pub fn cpu(&self, rate: u32) -> Cpu {
        let mut cpu = Cpu {
            code: self.code.clone(),
            state: vec![0.; self.code.state_floats].into_boxed_slice(),
            rate,
        };
        cpu.reset();
        cpu
    }
}
