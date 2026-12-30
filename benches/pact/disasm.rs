//! Save disassembly of the exact local binaries used by the profiler.
use crate::fixture::Fixture;
use anyhow::{ensure, Context, Result};
use std::{fs, path::Path, process::Command};
use wasmtime::Module;

pub fn disassemble(path: &Path, output: &Path) -> Result<()> {
    let result = Command::new("llvm-objdump")
        .args(["-d", "--no-show-raw-insn"])
        .arg(path)
        .output()
        .context("install llvm-objdump to use --dump")?;
    ensure!(
        result.status.success(),
        "llvm-objdump: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::write(output, result.stdout)?;
    Ok(())
}

pub fn inputs(dir: &Path, fixture: &Fixture) -> Result<()> {
    fs::create_dir(dir)?;
    disassemble(&fixture.native_path, &dir.join("native.asm"))?;
    let path = dir.join("input.wasm");
    fs::write(&path, &fixture.wasm)?;
    disassemble(&path, &dir.join("wasm.asm"))
}

pub fn compiled(dir: &Path, module: &Module, epochs: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let binary = temp.path().join("compiled.cwasm");
    let image = module.serialize().map_err(|e| anyhow::anyhow!("{e:#}"))?;
    fs::write(&binary, image)?;
    if !epochs {
        return disassemble(&binary, &dir.join("cranelift-no-epochs.asm"));
    }
    disassemble(&binary, &dir.join("cranelift.asm"))?;
    let functions: Vec<_> = module
        .functions()
        .map(|f| {
            serde_json::json!({
                "name": f.name, "offset": f.offset, "bytes": f.len,
            })
        })
        .collect();
    fs::write(
        dir.join("functions.json"),
        serde_json::to_vec_pretty(&functions)?,
    )?;
    Ok(())
}
