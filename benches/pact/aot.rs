//! Optional LLVM runtime bridges for the profiler's own compiled fixtures.
use crate::{disasm, fixture::Fixture};
use anyhow::{ensure, Context, Result};
use libloading::Library;
use std::{
    env::consts::{DLL_EXTENSION, DLL_PREFIX, EXE_SUFFIX},
    ffi::{c_char, c_void, CString},
    fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::NonNull,
};
use tempfile::TempDir;

type Open = unsafe extern "C" fn(*const c_char, u32, u32, u32) -> *mut c_void;
type Run = unsafe extern "C" fn(*mut c_void, *const f32, *mut f32) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);

pub struct Sdk {
    pub kind: Kind,
    compiler: PathBuf,
    open: Open,
    run: Run,
    close: Close,
    _bridge: Library,
    _runtime: Option<Library>,
    _dir: TempDir,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    WasmEdge,
    Wamr,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Default,
    Interruptible,
    HardwareBounds,
}

fn check(command: &mut Command) -> Result<()> {
    let out = command.output().with_context(|| format!("{command:?}"))?;
    ensure!(
        out.status.success(),
        "{command:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

impl Sdk {
    pub fn load(root: &Path, kind: Kind) -> Result<Self> {
        let sdk = std::path::absolute(root)?;
        let (tool, prefix, source, link, runtime) = match kind {
            Kind::WasmEdge => {
                let name = format!("{DLL_PREFIX}wasmedge.{DLL_EXTENSION}");
                let runtime = ["bin", "lib", "lib64"]
                    .iter()
                    .map(|d| sdk.join(d).join(&name))
                    .find(|p| p.is_file())
                    .context("expected a WasmEdge SDK with the runtime library")?;
                let link = if cfg!(windows) {
                    sdk.join("lib/wasmedge.lib")
                } else {
                    runtime.clone()
                };
                (
                    "wasmedgec",
                    "edge",
                    include_str!("wasmedge.cpp"),
                    link,
                    Some(runtime),
                )
            }
            Kind::Wamr => (
                "wamrc",
                "wamr",
                include_str!("wamr.cpp"),
                sdk.join("lib/libiwasm.a"),
                None,
            ),
        };
        let compiler = sdk.join(format!("bin/{tool}{EXE_SUFFIX}"));
        let temp = tempfile::tempdir()?;
        let bridge = temp.path().join(format!("bridge.{DLL_EXTENSION}"));
        fs::write(temp.path().join("bridge.cpp"), source)?;
        let mut command = Command::new("clang++");
        command.current_dir(temp.path()).args([
            "-std=c++17",
            "-O3",
            "-shared",
            "-fno-rtti",
            "-fno-exceptions",
        ]);
        if !cfg!(windows) {
            command.arg("-fPIC");
        }
        command
            .arg("-I")
            .arg(sdk.join("include"))
            .arg("bridge.cpp")
            .arg(link);
        if cfg!(windows) && kind == Kind::Wamr {
            command.args(["-lws2_32", "-lntdll", "-l:libwinpthread.a"]);
        }
        check(command.arg("-o").arg(&bridge))?;
        // SAFETY: Load the explicitly supplied SDK and our freshly built bridge
        //   with the signatures in wasmedge.cpp or wamr.cpp. Keep both loaded.
        unsafe {
            let runtime = runtime.map(|path| Library::new(path)).transpose()?;
            let library = Library::new(bridge)?;
            Ok(Self {
                kind,
                compiler,
                open: *library.get(format!("{prefix}_open").as_bytes())?,
                run: *library.get(format!("{prefix}_run").as_bytes())?,
                close: *library.get(format!("{prefix}_close").as_bytes())?,
                _bridge: library,
                _runtime: runtime,
                _dir: temp,
            })
        }
    }

    pub fn compile(
        &self,
        fixture: &Fixture,
        mode: Mode,
        dump: Option<&Path>,
    ) -> Result<Module<'_>> {
        let temp = tempfile::tempdir()?;
        fs::write(temp.path().join("input.wasm"), &fixture.wasm)?;
        let file = match self.kind {
            Kind::WasmEdge => {
                ensure!(mode != Mode::HardwareBounds, "invalid WasmEdge mode");
                let mut compiler = Command::new(&self.compiler);
                compiler.current_dir(temp.path());
                let file = format!("core.{DLL_EXTENSION}");
                compiler.args(["--optimize", "3"]);
                if mode == Mode::Interruptible {
                    compiler.arg("--interruptible");
                }
                check(compiler.arg("input.wasm").arg(&file))?;
                file
            }
            Kind::Wamr => {
                ensure!(mode != Mode::Interruptible, "WAMR probe has no watchdog");
                let hw = mode == Mode::HardwareBounds;
                let run = |format: &str, output: &str| {
                    let mut cmd = Command::new(&self.compiler);
                    // EXTERNAL: WAMR 2.4.6's Windows loader rejects .rdata references
                    //   emitted for 512-bit constants on AVX-512 CPUs.
                    #[cfg(all(windows, target_arch = "x86_64"))]
                    if std::is_x86_feature_detected!("avx512f") {
                        cmd.args(["--target=x86_64", "--target-abi=msvc", "--cpu=x86-64-v3"]);
                    }
                    check(cmd.current_dir(temp.path()).args([
                        "--opt-level=3",
                        if hw {
                            "--bounds-checks=0"
                        } else {
                            "--bounds-checks=1"
                        },
                        "--stack-bounds-checks=1",
                        format,
                        "-o",
                        output,
                        "input.wasm",
                    ]))
                };
                run("--format=aot", "core.aot")?;
                if let Some(dir) = dump {
                    run("--format=object", "core.o")?;
                    let name = if hw {
                        "wamr-hw-object.asm"
                    } else {
                        "wamr-object.asm"
                    };
                    disasm::disassemble(&temp.path().join("core.o"), &dir.join(name))?;
                }
                "core.aot".to_owned()
            }
        };
        let path = temp.path().join(file);
        if let Some(dir) = dump.filter(|_| self.kind == Kind::WasmEdge) {
            let name = if mode == Mode::Interruptible {
                "wasmedge-interruptible.asm"
            } else {
                "wasmedge.asm"
            };
            disasm::disassemble(&path, &dir.join(name))?;
        }
        Ok(Module {
            sdk: self,
            path: CString::new(path.to_str().context("non-UTF8 AOT path")?)?,
            _dir: temp,
        })
    }
}

pub struct Module<'a> {
    sdk: &'a Sdk,
    path: CString,
    _dir: TempDir,
}

impl Module<'_> {
    pub fn open(&self, rate: u32, frames: usize, channels: u32) -> Result<Instance<'_>> {
        ensure!(
            (1..=128).contains(&frames) && matches!(channels, 0 | 2),
            "invalid audio format"
        );
        // SAFETY: Only load the AOT library generated from an embedded fixture.
        //   The module and SDK outlive the instance.
        let ptr = unsafe { (self.sdk.open)(self.path.as_ptr(), rate, frames as u32, channels) };
        Ok(Instance {
            sdk: self.sdk,
            ptr: NonNull::new(ptr).context("failed to instantiate AOT fixture")?,
        })
    }
}

pub struct Instance<'a> {
    sdk: &'a Sdk,
    ptr: NonNull<c_void>,
}

impl Instance<'_> {
    pub fn process(&mut self, input: &[f32; 256], output: &mut [f32; 256]) -> Result<()> {
        // SAFETY: The live instance uses at most 128 frames of planar stereo.
        let status =
            unsafe { (self.sdk.run)(self.ptr.as_ptr(), input.as_ptr(), output.as_mut_ptr()) };
        ensure!(status == 0, "AOT process failed with status {status}");
        Ok(())
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        // SAFETY: Every successful open has exactly one matching close.
        unsafe { (self.sdk.close)(self.ptr.as_ptr()) }
    }
}
