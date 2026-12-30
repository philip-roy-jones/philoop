//! Compile the same embedded DSP for Wasm and the local CPU.
#[path = "compiler.rs"]
mod compiler;
use anyhow::{ensure, Result};
pub use compiler::Kernel;
use libloading::Library;
use std::{fs, sync::Arc};
use tempfile::TempDir;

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

impl Fixture {
    pub fn build(kind: Kernel, packed: bool, unroll: bool) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = root.as_path();
        let validate = compiler::prepare(dir, kind)?;
        let file = compiler::compile(dir, kind, false, packed, unroll)?;
        // SAFETY: Only load the library just built from the embedded dsp.cpp
        //   in this invocation's private temporary directory, with its exact ABI.
        let native = unsafe {
            let library = Library::new(&file)?;
            let state_floats =
                library.get::<unsafe extern "C" fn() -> u32>(b"native_state_floats")?() as usize;
            if validate {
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
        let bytes = fs::read(compiler::compile(dir, kind, true, packed, unroll)?)?;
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
