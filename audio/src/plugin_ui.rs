//! Plugin inspection and focused controls for the shared editor.
use crate::plugin::{PluginCategory as NativeCategory, PluginDescriptor, PluginFormat};
use anyhow::{ensure, Context, Result};
use pact_spec::{
    BusSpec, Capabilities, DisplayKind, FaceplateNode as Node, FaceplateSpec, Manifest, ParamCurve,
    ParamKind, ParamSpec, PluginCategory, TelemetryKind, ThemeSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod legacy;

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

/// An editor selection of controls bound to one plugin instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct FocusedView {
    pub id: String,
    pub title: String,
    #[serde(flatten)]
    pub ui: FaceplateSpec,
}

impl TryFrom<Value> for FocusedView {
    type Error = anyhow::Error;

    fn try_from(raw: Value) -> Result<Self> {
        Self::parse(raw, None)
    }
}

impl FocusedView {
    pub fn parse(mut raw: Value, theme: Option<&ThemeSpec>) -> Result<Self> {
        let fields = raw
            .as_object_mut()
            .context("expected a focused view object")?;
        let id = serde_json::from_value(fields.remove("id").context("missing view id")?)?;
        let title = serde_json::from_value(fields.remove("title").context("missing view title")?)?;
        if fields.contains_key("root") {
            legacy::upgrade(fields, theme)?;
        }
        Ok(Self {
            id,
            title,
            ui: serde_json::from_value(raw)?,
        })
    }

    pub fn validate(&self, manifest: &Manifest) -> Result<()> {
        ensure!(!self.id.trim().is_empty(), "view id must not be empty");
        ensure!(
            !self.title.trim().is_empty(),
            "view title must not be empty"
        );
        self.ui.validate(manifest).map_err(anyhow::Error::msg)
    }

    pub fn from_saved(spec: &Value, manifest: &Manifest, theme: &ThemeSpec) -> Option<Self> {
        let view = Self::parse(spec.get("view")?.clone(), Some(theme)).ok()?;
        view.validate(manifest).ok()?;
        Some(view)
    }
}

fn knob(param: String, radius: f32, skin: Option<String>) -> Node {
    Node::Knob {
        param,
        label: None,
        radius,
        style: Default::default(),
        skin,
        color: None,
        ticks: false,
        bipolar: false,
    }
}

fn control_section(title: &str, children: Vec<Node>) -> Node {
    Node::Section {
        title: Some(title.into()),
        accent: None,
        fill: None,
        children: vec![Node::Grid {
            columns: 4,
            gap: 10.0,
            children,
        }],
    }
}

pub fn auto_view(manifest: &Manifest) -> FocusedView {
    let mut grouped = BTreeMap::<&str, Vec<Node>>::new();
    let mut group_order = Vec::new();
    for p in &manifest.params {
        let group = if p.group.trim().is_empty() {
            "Controls"
        } else {
            p.group.as_str()
        };
        let param = p.key.clone();
        let control = match p.kind {
            ParamKind::Bool => Node::Toggle {
                skin: None,
                param,
                label: None,
                color: None,
            },
            ParamKind::Enum => Node::Select { param, label: None },
            ParamKind::Float | ParamKind::Int => knob(param, 24.0, None),
        };
        grouped
            .entry(group)
            .or_insert_with(|| {
                group_order.push(group);
                Vec::new()
            })
            .push(control);
    }
    let mut sections: Vec<_> = group_order
        .into_iter()
        .map(|group| control_section(group, grouped.remove(group).unwrap()))
        .collect();

    if manifest.params.is_empty() && manifest.tools.is_empty() {
        sections.push(Node::Text {
            text: "This plugin exposes no adjustable parameters.".into(),
            size: 12.5,
            bold: false,
            color: None,
        });
    }
    if !manifest.telemetry.is_empty() {
        let children = manifest
            .telemetry
            .iter()
            .map(|t| Node::Display {
                kind: match t.kind {
                    TelemetryKind::Meter | TelemetryKind::Scalar => DisplayKind::Meter,
                    TelemetryKind::Curve => DisplayKind::ResponseCurve,
                    TelemetryKind::Scope => DisplayKind::Scope,
                    TelemetryKind::Spectrum => DisplayKind::Spectrum,
                    TelemetryKind::Voices => DisplayKind::VoiceLeds,
                },
                title: Some(t.name.clone()),
                params: vec![],
                telemetry: Some(t.key.clone()),
                height: 56.0,
                color: None,
            })
            .collect();
        sections.push(Node::Row {
            gap: 10.0,
            children,
        });
    }
    if !manifest.tools.is_empty() {
        let children = manifest
            .tools
            .iter()
            .map(|t| Node::Button {
                skin: None,
                tool: t.name.clone(),
                args: None,
                label: None,
                color: None,
            })
            .collect();
        sections.push(control_section("Actions", children));
    }
    FocusedView {
        id: "auto".into(),
        title: manifest.name.clone(),
        ui: FaceplateSpec {
            width: None,
            height: None,
            header: None,
            body: Node::Column {
                gap: 10.0,
                children: sections,
            },
        },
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
