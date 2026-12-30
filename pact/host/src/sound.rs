//! Resolve PACT sounds on the control thread. A fresh instance isolates
//! preset changes from the previous sound and from the audio callback.
use crate::{CompiledCore, PactEngine, PactInstance};
use anyhow::{ensure, Context, Result};
use pact_spec::{self as spec, Manifest, PluginBundle};
use serde_json::{json, Map, Value};

/// Stable keys take precedence over numeric aliases, even for read-only
/// controls whose key happens to be another control's decimal ID.
pub fn parameter<'a>(manifest: &'a Manifest, key: &str) -> Option<&'a spec::ParamSpec> {
    manifest
        .param_by_key(key)
        .or_else(|| manifest.param_by_id(key.parse().ok()?))
}

/// Apply explicit parameter edits. A read-only key or ID is a write error.
pub fn apply_spec_state(
    inst: &mut PactInstance,
    state: Option<&Value>,
    params: Option<&Value>,
) -> Result<()> {
    if let Some(s) = state.filter(|v| !v.is_null()) {
        inst.set_state(s)?;
    }
    apply_params(inst, params, false)
}

fn apply_params(inst: &mut PactInstance, params: Option<&Value>, restoring: bool) -> Result<()> {
    if let Some(map) = params.and_then(Value::as_object) {
        for (k, v) in map {
            let num = if let Some(f) = v.as_f64() {
                f
            } else if let Some(b) = v.as_bool() {
                if b {
                    1.0
                } else {
                    0.0
                }
            } else {
                continue;
            };
            let manifest = inst.manifest();
            if let Some(p) = parameter(manifest, k) {
                if restoring && p.readonly {
                    continue;
                }
                inst.set_param(p.id, num)?;
            }
        }
    }
    Ok(())
}

/// Apply a bundle's baked `default_state` (if present) before applying optional
/// song-level `state` and `params` overrides onto a live [`PactInstance`].
pub fn apply_bundle_and_spec_state(
    inst: &mut PactInstance,
    bundle: &PluginBundle,
    state: Option<&Value>,
    params: Option<&Value>,
) -> Result<()> {
    for (index, p) in bundle.manifest.params.iter().enumerate() {
        let guest = inst.manifest();
        let original = guest
            .params
            .get(index)
            .filter(|q| q.id == p.id)
            .or_else(|| guest.param_by_id(p.id));
        if !p.readonly && original.is_some_and(|q| q.default != p.default) {
            inst.set_param(p.id, p.default)?;
        }
    }
    for saved in [bundle.default_state.as_ref(), state]
        .into_iter()
        .flatten()
        .filter(|v| !v.is_null())
    {
        inst.restore_state(saved)?;
    }
    apply_params(inst, params, true)
}

/// Create a ready-to-play processor at the host's sample rate and block
/// size. Passing None recalls the bundle's starting sound.
pub fn instantiate_preset(
    engine: &PactEngine,
    bundle: &PluginBundle,
    preset: Option<&spec::Preset>,
    sample_rate: f64,
    max_block: u32,
) -> Result<PactInstance> {
    let compiled = engine.compile_bundle(bundle)?;
    let mut inst = prepare(&compiled, bundle, preset, sample_rate, max_block)?;
    checked_snapshot(&mut inst)?;
    Ok(inst)
}

/// Resolve a sound to its portable state and complete writable controls.
pub fn recall_preset(
    engine: &PactEngine,
    bundle: &PluginBundle,
    preset: Option<&spec::Preset>,
) -> Result<(Value, Map<String, Value>)> {
    let compiled = engine.compile_bundle(bundle)?;
    let mut inst = prepare(&compiled, bundle, preset, 48_000., 128)?;
    checked_snapshot(&mut inst)
}

fn prepare(
    compiled: &CompiledCore,
    bundle: &PluginBundle,
    preset: Option<&spec::Preset>,
    sample_rate: f64,
    max_block: u32,
) -> Result<PactInstance> {
    let state = preset.and_then(|p| p.state.as_ref());
    if let Some(preset) = preset {
        preset
            .validate(&bundle.manifest)
            .map_err(anyhow::Error::msg)?;
        if let Some(state) = state.filter(|_| !compiled.has_state_setter()) {
            spec::preset::validate_host_state(&bundle.manifest, state)
                .map_err(anyhow::Error::msg)?;
        }
    }
    let mut inst = compiled.instantiate(sample_rate, max_block, None, None)?;
    apply_bundle_and_spec_state(&mut inst, bundle, state, None)?;
    if let Some(preset) = preset {
        for (key, &value) in &preset.params {
            inst.set_param_by_key(key, value)?;
        }
    }
    Ok(inst)
}

fn checked_snapshot(inst: &mut PactInstance) -> Result<(Value, Map<String, Value>)> {
    ensure!(
        inst.fault().is_none(),
        "cannot capture a faulted PACT instance"
    );
    let (saved, params) = inst.snapshot_sound(None)?;
    for p in inst.manifest().params.iter().filter(|p| !p.readonly) {
        let value = params
            .get(&p.key)
            .and_then(Value::as_f64)
            .context("missing PACT parameter value")?;
        spec::preset::validate_value(p, value).map_err(anyhow::Error::msg)?;
    }
    Ok((saved, params))
}

/// Capture a processor between blocks, using only the supplied preset's
/// descriptive fields. This control-thread operation may allocate and call the guest.
pub fn capture_instance(inst: &mut PactInstance, mut preset: spec::Preset) -> Result<spec::Preset> {
    let (state, params) = checked_snapshot(inst)?;
    preset.params = serde_json::from_value(Value::Object(params))?;
    preset.state = (!state.is_null()).then_some(state);
    preset
        .validate(inst.manifest())
        .map_err(anyhow::Error::msg)?;
    Ok(preset)
}

/// Capture every writable control and the plugin's structured state from
/// a song. Only descriptive fields from the supplied preset are retained.
pub fn capture_preset(
    engine: &PactEngine,
    bundle: &PluginBundle,
    state: Option<&Value>,
    params: Option<&Value>,
    mut preset: spec::Preset,
) -> Result<spec::Preset> {
    let compiled = engine.compile_bundle(bundle)?;
    preset.state = state.filter(|s| !s.is_null()).cloned();
    if !compiled.has_state_setter() {
        if compiled.has_state_getter() {
            preset.state = None;
        } else if let Some(map) = preset
            .state
            .as_mut()
            .and_then(|s| s.get_mut("params"))
            .and_then(Value::as_object_mut)
        {
            for (key, raw) in map {
                if let (Some(p), Some(value)) = (bundle.manifest.param_by_key(key), raw.as_f64()) {
                    *raw = json!(spec::preset::canonical_readback(p, value));
                }
            }
        }
    }
    preset.params.clear();
    if let Some(params) = params.filter(|p| !p.is_null()) {
        for (key, raw) in params.as_object().context("expected PACT params object")? {
            let p = parameter(&bundle.manifest, key)
                .with_context(|| format!("unknown PACT parameter {key:?}"))?;
            let value = raw
                .as_f64()
                .or_else(|| raw.as_bool().map(f64::from))
                .with_context(|| format!("expected number or boolean for {key:?}"))?;
            preset
                .params
                .insert(p.key.clone(), spec::preset::canonical_readback(p, value));
        }
    }
    let mut inst = prepare(&compiled, bundle, Some(&preset), 48_000., 128)?;
    capture_instance(&mut inst, preset)
}
