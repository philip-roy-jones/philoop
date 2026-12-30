//! Build identical kernel sources for the native, Wasm and device benchmarks.
use anyhow::{ensure, Context, Result};
use std::{fs, path::Path, process::Command};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kernel {
    Gain = 0,
    Eq = 1,
    Synth = 2,
    Convolution = 3,
    Spectral = 4,
    Drive = 5,
}

/// Return whether the kernel supplies an extra native signal test.
pub fn prepare(dir: &Path, kind: Kernel) -> Result<bool> {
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
    Ok(header.is_some())
}

pub fn compile(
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
