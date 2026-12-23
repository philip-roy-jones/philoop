//! Translate native plugin metadata into PACT manifests for inspection.
use crate::plugin::{PluginCategory as NativeCategory, PluginDescriptor, PluginFormat};
use pact_spec::{
    BusSpec, Capabilities, Manifest, ParamCurve, ParamKind, ParamSpec, PluginCategory,
};
use std::collections::BTreeSet;

/// Translate the descriptor available from a CLAP or VST3 probe for inspection.
pub fn manifest_from_plugin(desc: &PluginDescriptor) -> Manifest {
    let category = match desc.category {
        NativeCategory::Instrument => PluginCategory::Instrument,
        NativeCategory::Effect => PluginCategory::Effect,
        NativeCategory::Other => PluginCategory::Utility,
    };

    let audio_inputs: Vec<BusSpec> = if desc.input_ports.is_empty() && desc.inputs > 0 {
        vec![BusSpec {
            name: "Main".into(),
            channels: desc.inputs as u32,
            main: true,
        }]
    } else {
        desc.input_ports
            .iter()
            .map(|p| BusSpec {
                name: p.name.clone(),
                channels: p.channels,
                main: p.main,
            })
            .collect()
    };

    let audio_outputs: Vec<BusSpec> = if desc.output_ports.is_empty() && desc.outputs > 0 {
        vec![BusSpec {
            name: "Main".into(),
            channels: desc.outputs as u32,
            main: true,
        }]
    } else {
        desc.output_ports
            .iter()
            .map(|p| BusSpec {
                name: p.name.clone(),
                channels: p.channels,
                main: p.main,
            })
            .collect()
    };

    let mut used_keys = BTreeSet::new();
    let params = desc
        .params
        .iter()
        .map(|p| {
            let slug = slug_key(&p.module, &p.name, p.id);
            let mut key = slug.clone();
            let mut suffix = 2u32;
            while !used_keys.insert(key.clone()) {
                key = format!("{slug}_{suffix}");
                suffix += 1;
            }
            let kind = if p.bypass || (p.stepped && p.steps == 1) {
                ParamKind::Bool
            } else if p.stepped {
                ParamKind::Int
            } else {
                ParamKind::Float
            };
            let min = if p.min.is_finite() { p.min } else { 0.0 };
            let max = if p.max.is_finite() && p.max > min {
                p.max
            } else {
                min + 1.0
            };
            let default = if p.default.is_finite() {
                p.default.clamp(min, max)
            } else {
                min
            };
            ParamSpec {
                id: p.id,
                key,
                name: p.name.clone(),
                group: p.module.clone(),
                unit: p.unit.clone(),
                kind,
                min,
                max,
                default,
                curve: ParamCurve::Linear,
                skew: None,
                labels: vec![],
                automatable: p.automatable,
                modulatable: desc.format == PluginFormat::Clap && !p.readonly,
                readonly: p.readonly,
            }
        })
        .collect();

    Manifest {
        id: desc.id.clone(),
        name: desc.name.clone(),
        vendor: desc.vendor.clone(),
        version: desc.version.clone(),
        category,
        description: String::new(),
        audio_inputs,
        audio_outputs,
        latency_samples: desc.capabilities.latency_samples,
        tail_samples: desc.capabilities.tail_samples,
        voices: 0,
        capabilities: Capabilities {
            note_input: desc.capabilities.supports_note_input,
            poly_expression: desc.format == PluginFormat::Clap
                && desc.capabilities.supports_note_input,
            structured_state: desc.capabilities.structured_state,
            custom_tools: desc.capabilities.custom_tools,
            transport: true,
            sidechain: desc.input_ports.len() > 1,
        },
        params,
        telemetry: vec![],
        tools: vec![],
        state_schema: None,
    }
}

fn slug_part(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

fn slug_key(module: &str, name: &str, id: u32) -> String {
    let m = slug_part(module);
    let n = slug_part(name);
    let n = if n.is_empty() {
        format!("param_{id}")
    } else {
        n
    };
    if m.is_empty() {
        n
    } else {
        format!("{m}/{n}")
    }
}
