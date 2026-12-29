use crate::{
    ControlKind, ControlSize, Emphasis, LayoutKind, Manifest, ParamKind, ParamSpec, TelemetryKind,
    ViewNode, ViewSpec, VisualizerKind,
};
use std::collections::BTreeMap;

/// Generate a grouped modular OAC [`ViewSpec`] directly from a [`Manifest`].
pub fn auto_view(manifest: &Manifest) -> ViewSpec {
    let mut grouped: BTreeMap<String, Vec<&ParamSpec>> = BTreeMap::new();
    for p in &manifest.params {
        let g = if p.group.is_empty() {
            "Controls".to_string()
        } else {
            p.group.clone()
        };
        grouped.entry(g).or_default().push(p);
    }

    let mut sections = Vec::new();
    for (group, params) in grouped {
        let children = params
            .into_iter()
            .map(|p| {
                let kind = match p.kind {
                    ParamKind::Bool => ControlKind::Toggle,
                    ParamKind::Enum => ControlKind::Select,
                    ParamKind::Float | ParamKind::Int => ControlKind::Knob,
                };
                ViewNode::Control {
                    kind,
                    param: Some(p.key.clone()),
                    params: vec![],
                    tool: None,
                    tool_args: None,
                    label: Some(p.name.clone()),
                    size: ControlSize::Md,
                    emphasis: Emphasis::Normal,
                    skin: None,
                }
            })
            .collect();
        sections.push(ViewNode::Layout {
            kind: LayoutKind::Group,
            title: Some(group),
            columns: None,
            children: vec![ViewNode::Layout {
                kind: LayoutKind::Grid,
                title: None,
                columns: Some(4),
                children,
            }],
        });
    }

    if !manifest.telemetry.is_empty() {
        let meters = manifest
            .telemetry
            .iter()
            .map(|t| {
                let kind = match t.kind {
                    TelemetryKind::Meter => VisualizerKind::Meter,
                    TelemetryKind::Curve => VisualizerKind::ResponseCurve,
                    TelemetryKind::Scope => VisualizerKind::Scope,
                    TelemetryKind::Spectrum => VisualizerKind::Spectrum,
                    TelemetryKind::Voices => VisualizerKind::VoiceLeds,
                    TelemetryKind::Scalar => VisualizerKind::Meter,
                };
                ViewNode::Visualizer {
                    kind,
                    telemetry: t.key.clone(),
                    label: Some(t.name.clone()),
                    height: Some(56.0),
                }
            })
            .collect();
        sections.push(ViewNode::Layout {
            kind: LayoutKind::Row,
            title: None,
            columns: None,
            children: meters,
        });
    }

    if !manifest.tools.is_empty() {
        let buttons = manifest
            .tools
            .iter()
            .map(|t| ViewNode::Control {
                kind: ControlKind::Button,
                param: None,
                params: vec![],
                tool: Some(t.name.clone()),
                tool_args: None,
                label: Some(t.name.clone()),
                size: ControlSize::Sm,
                emphasis: Emphasis::Accent,
                skin: None,
            })
            .collect();
        sections.push(ViewNode::Layout {
            kind: LayoutKind::Row,
            title: None,
            columns: None,
            children: buttons,
        });
    }

    ViewSpec {
        id: "auto".into(),
        title: manifest.name.clone(),
        preferred_width: None,
        preferred_height: None,
        root: ViewNode::Layout {
            kind: LayoutKind::Column,
            title: None,
            columns: None,
            children: sections,
        },
    }
}
