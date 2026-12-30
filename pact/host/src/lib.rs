//! High-performance, sandboxed Cranelift JIT host for PACT v1 `.wasm`
//! portable audio cores.
//!
//! Runtime guarantees:
//! - Zero WASI, filesystem, network, or OS syscalls (only pure `pact_math` imports allowed).
//! - Pure `libm` math imports. Intermediate NaN bit patterns may vary across CPUs.
//! - A non-finite audio sample faults the instance and silences the output block.
//! - Bounded linear memory via `wasmtime::ResourceLimiter`.
//! - Background epoch watchdog aborts runaway loops cleanly without hanging audio or UI.
//! - Pre-allocated linear-memory I/O arena so real-time `process()` performs zero allocations.
mod engine;
mod instance;
pub mod library;
mod math;
pub mod presets;
pub mod sound;

pub use engine::{CompiledCore, HostConfig, PactEngine};
pub use instance::PactInstance;
pub use pact_spec as spec;

pub(crate) fn wt<T>(
    result: std::result::Result<T, wasmtime::Error>,
    ctx: &str,
) -> anyhow::Result<T> {
    result.map_err(|e| anyhow::anyhow!("{ctx}: {e:#}"))
}
