//! Named sounds shared by factory banks and standalone user presets.
use crate::{abi::MAX_STATE_BYTES, Manifest, ParamKind, ParamSpec, PluginBundle};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const PRESET_FORMAT: &str = "pact.preset/1";
pub const MAX_PRESET_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PRESETS: usize = 4096;

/// Parameters use stable keys and plain units. Omitted values inherit the
/// bundle's defaults. Explicit parameters take precedence over state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bank: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
}

/// A .pactpreset contains data only. A cosmetic change to the wrapper can
/// change the displayed version while leaving the plugin core identical.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetFile {
    pub format: String,
    pub plugin_id: String,
    pub plugin_version: String,
    pub wasm_sha256: String,
    pub preset: Preset,
}

impl PresetFile {
    pub fn new(bundle: &PluginBundle, preset: Preset) -> Self {
        Self {
            format: PRESET_FORMAT.into(),
            plugin_id: bundle.manifest.id.clone(),
            plugin_version: bundle.manifest.version.clone(),
            wasm_sha256: bundle.wasm_sha256.clone(),
            preset,
        }
    }

    pub fn validate(&self, bundle: &PluginBundle) -> Result<(), String> {
        if self.format != PRESET_FORMAT {
            return Err(format!("unsupported PACT preset format {:?}", self.format));
        }
        if self.plugin_id != bundle.manifest.id || self.wasm_sha256 != bundle.wasm_sha256 {
            return Err("PACT preset belongs to a different plugin or Wasm core".into());
        }
        self.preset.validate(&bundle.manifest)?;
        if serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > MAX_PRESET_BYTES {
            return Err(format!("PACT preset exceeds {MAX_PRESET_BYTES} bytes"));
        }
        Ok(())
    }
}

impl Preset {
    pub fn validate(&self, manifest: &Manifest) -> Result<(), String> {
        validate_bank(manifest, std::slice::from_ref(self))
    }

    fn validate_metadata(&self) -> Result<(), String> {
        if self.id.len() > 128
            || !self.id.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(format!("invalid PACT preset id {:?}", self.id));
        }
        let text = |s: &str, max: usize| {
            s.len() <= max && !s.trim().is_empty() && !s.chars().any(char::is_control)
        };
        if !text(&self.name, 256)
            || (!self.bank.is_empty() && !text(&self.bank, 256))
            || (!self.author.is_empty() && !text(&self.author, 256))
            || (!self.description.is_empty() && !text(&self.description, 4096))
            || self.tags.len() > 32
            || self.tags.iter().any(|s| !text(s, 64))
        {
            return Err(format!("invalid metadata for PACT preset {:?}", self.id));
        }
        Ok(())
    }
}

pub(crate) fn validate_bank(manifest: &Manifest, presets: &[Preset]) -> Result<(), String> {
    if presets.is_empty() {
        return Ok(());
    }
    if presets.len() > MAX_PRESETS {
        return Err(format!("PACT bundle exceeds {MAX_PRESETS} presets"));
    }
    let controls: BTreeMap<_, _> = manifest.params.iter().map(|p| (&p.key, p)).collect();
    let mut ids = BTreeSet::new();
    for preset in presets {
        preset.validate_metadata()?;
        if !ids.insert(&preset.id) {
            return Err(format!("duplicate PACT preset id {:?}", preset.id));
        }
        for (key, &value) in &preset.params {
            let p = controls
                .get(key)
                .ok_or_else(|| format!("unknown preset parameter {key:?}"))?;
            validate_value(p, value)?;
        }
        if let Some(state) = &preset.state {
            validate_state(state)?;
        }
    }
    Ok(())
}

/// A processor storing f32 controls can return the exact f32 representation
/// of an endpoint just outside its f64 range. Use only for readbacks.
pub fn canonical_readback(p: &ParamSpec, value: f64) -> f64 {
    if p.kind == ParamKind::Float && value.is_finite() {
        let bound = value.clamp(p.min, p.max);
        if value == f64::from(bound as f32) {
            return bound;
        }
    }
    value
}

pub fn validate_value(p: &ParamSpec, value: f64) -> Result<(), String> {
    if p.readonly {
        return Err(format!("preset parameter {:?} is read-only", p.key));
    }
    let valid_step = match p.kind {
        ParamKind::Float => true,
        ParamKind::Int | ParamKind::Enum => value.fract() == 0.,
        ParamKind::Bool => value == 0. || value == 1.,
    };
    if !value.is_finite() || !(p.min..=p.max).contains(&value) || !valid_step {
        return Err(format!("invalid preset value {value} for {:?}", p.key));
    }
    Ok(())
}

pub fn validate_state(state: &Value) -> Result<(), String> {
    if !state.is_object() {
        return Err("PACT preset state must be a JSON object".into());
    }
    if serde_json::to_vec(state).map_err(|e| e.to_string())?.len() > MAX_STATE_BYTES {
        return Err(format!("PACT preset state exceeds {MAX_STATE_BYTES} bytes"));
    }
    Ok(())
}

/// Only the host's fallback state has this layout. A core exporting
/// pact_set_state owns the interpretation of its entire state object.
pub fn validate_host_state(manifest: &Manifest, state: &Value) -> Result<(), String> {
    let record = state
        .as_object()
        .ok_or("expected a PACT preset state object")?;
    if record.is_empty() {
        return Ok(());
    }
    let params = record
        .get("params")
        .and_then(Value::as_object)
        .filter(|_| record.len() == 1)
        .ok_or("expected only a params object in PACT preset state")?;
    for (key, value) in params {
        let p = manifest
            .param_by_key(key)
            .ok_or_else(|| format!("unknown preset parameter {key:?}"))?;
        let value = value
            .as_f64()
            .ok_or_else(|| format!("expected a number for preset parameter {key:?}"))?;
        validate_value(p, value)?;
    }
    Ok(())
}
