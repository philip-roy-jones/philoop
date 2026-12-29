mod architecture;
mod comments;
mod dependencies;
mod desktop;
mod desktop_benchmark;
mod frames;
mod listening;
mod mutations;
mod performance;
mod policy;
mod realtime;
mod repository;
mod statistics;
mod verification;

use anyhow::{bail, ensure, Context, Result};
use std::{env, path::Path, process::Command};

fn capture(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("start {program}"))?;
    ensure!(
        output.status.success(),
        "{program} {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn cargo(args: &[&str]) -> Result<()> {
    println!("cargo {}", args.join(" "));
    let status = Command::new("cargo").args(args).status()?;
    ensure!(status.success(), "cargo {} failed", args[0]);
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Check {
    Audit,
    Lint,
    Unit,
    Integration,
    PreserveOrder,
}

fn checks(args: &[String]) -> Result<&'static [Check]> {
    use Check::*;
    match args {
        [] => Ok(&[Audit, Lint, Unit, Integration, PreserveOrder]),
        [name] if name == "workspace" => Ok(&[Audit, Lint, Unit, Integration]),
        [name] if name == "lint" => Ok(&[Audit, Lint]),
        [name] if name == "build-test" => Ok(&[Unit, Integration]),
        [name] if name == "unit" => Ok(&[Unit]),
        [name] if name == "integration" => Ok(&[Integration]),
        [name] if name == "preserve-order" => Ok(&[PreserveOrder]),
        _ => bail!(
            "Use cargo xtask check [workspace|lint|build-test|unit|integration|preserve-order]"
        ),
    }
}

fn workspace_tests(targets: &[&str]) -> Result<()> {
    let mut args = vec![
        "test",
        "--workspace",
        "--locked",
        "--release",
        "--no-fail-fast",
    ];
    args.extend_from_slice(targets);
    cargo(&args)
}

fn main() -> Result<()> {
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())?;
    let args: Vec<_> = env::args().skip(1).collect();
    let selected = match args.as_slice() {
        [cmd, base, head] if cmd == "policy" => return policy::run(base, head),
        [cmd, rest @ ..] if cmd == "verify" => return verification::run(rest),
        [cmd] if cmd == "headless" => return architecture::headless(),
        [cmd] if cmd == "mutate" => return mutations::run(),
        [cmd] if cmd == "performance" => {
            return cargo(&[
                "test",
                "--release",
                "--locked",
                "-p",
                "philoop",
                "--bin",
                "philoop",
                "tests::timing::",
                "--",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
        }
        [cmd] if cmd == "audit" => &[Check::Audit][..],
        [cmd, rest @ ..] if cmd == "check" => checks(rest)?,
        _ => bail!("Use cargo xtask check, audit, policy <base> <head>, verify, mutate, performance or headless"),
    };
    if selected.contains(&Check::Audit) {
        let packages = std::thread::spawn(|| {
            dependencies::check()?;
            architecture::headless()
        });
        repository::check().and(packages.join().unwrap())?;
    }
    if selected.contains(&Check::Lint) {
        cargo(&["fmt", "--all", "--check"])?;
        cargo(&[
            "clippy",
            "--workspace",
            "--locked",
            "--release",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])?;
    }
    let unit = selected.contains(&Check::Unit);
    if selected.contains(&Check::Integration) {
        let bins = ["build", "--workspace", "--locked", "--release", "--bins"];
        let integration = ["--test", "*"];
        if unit {
            cargo(&["build-workspace"])?;
        } else {
            cargo(&["build-integration"])?;
        }
        // EXTERNAL: Cargo can unify features from dev-dependencies when building tests.
        //   Also check that the binaries build on their own.
        cargo(&bins)?;
        workspace_tests(if unit { &[] } else { &integration })?;
    } else if unit {
        let targets = ["--lib", "--bins", "--examples"];
        let compiled = workspace_tests(&[targets.as_slice(), &["--no-run"]].concat());
        cargo(&[
            "build",
            "--workspace",
            "--locked",
            "--release",
            "--bin",
            "philoop-agent",
            "--bin",
            "philoop-output",
            "--examples",
        ])?;
        let units = compiled.and_then(|_| workspace_tests(&targets));
        let docs = workspace_tests(&["--doc"]);
        units.and(docs)?;
    }
    if selected.contains(&Check::PreserveOrder) {
        cargo(&["check-preserve-order"])?;
    }
    Ok(())
}

#[test]
fn workspace_and_preserve_order_partition_the_default_check() -> Result<()> {
    let workspace = checks(&["workspace".into()])?;
    let engine = checks(&["preserve-order".into()])?;
    assert_eq!(
        workspace,
        [Check::Audit, Check::Lint, Check::Unit, Check::Integration]
    );
    assert_eq!(engine, [Check::PreserveOrder]);
    assert!(workspace.iter().chain(engine).eq(checks(&[])?));
    assert!(checks(&["unknown".into()]).is_err());
    Ok(())
}

#[test]
fn lint_and_build_test_partition_the_workspace_check() -> Result<()> {
    let lint = checks(&["lint".into()])?;
    let build_test = checks(&["build-test".into()])?;
    assert_eq!(lint, [Check::Audit, Check::Lint]);
    assert_eq!(build_test, [Check::Unit, Check::Integration]);
    assert!(lint
        .iter()
        .chain(build_test)
        .eq(checks(&["workspace".into()])?));
    Ok(())
}

#[test]
fn unit_and_integration_partition_the_build_and_test_check() -> Result<()> {
    let unit = checks(&["unit".into()])?;
    let integration = checks(&["integration".into()])?;
    assert_eq!(unit, [Check::Unit]);
    assert_eq!(integration, [Check::Integration]);
    assert!(unit
        .iter()
        .chain(integration)
        .eq(checks(&["build-test".into()])?));
    Ok(())
}
