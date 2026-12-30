use super::{Parameter, Target};
use crate::score::Score;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

const PORTS: [&str; 3] = ["hz", "db", "q"];

/// Build one index for a whole device panel, even for hundreds of controls.
fn targets(spec: &Value) -> Vec<(&String, Target)> {
    let Some(nodes) = spec["graph"]["nodes"]
        .as_object()
        .filter(|_| spec["op"] == "patch")
    else {
        return Vec::new();
    };
    let mut ports = BTreeMap::new();
    for port in PORTS {
        for key in nodes.values().filter_map(|node| node[port].as_str()) {
            ports.entry(key).or_insert(port);
        }
    }
    nodes
        .iter()
        .filter_map(|(key, node)| {
            let control = describe(node, key, || ports.get(key.as_str()).copied())?;
            Some((key, control))
        })
        .collect()
}

/// The graph's control IDs are the stable keys, including any group path.
/// A connection to a typed input gives an otherwise unitless control its
/// useful editing range. Keep the authored setting reachable in every case.
pub fn target(spec: &Value, key: &str) -> Option<Target> {
    let nodes = spec["graph"]["nodes"]
        .as_object()
        .filter(|_| spec["op"] == "patch")?;
    describe(nodes.get(key)?, key, || {
        PORTS
            .into_iter()
            .find(|port| nodes.values().any(|node| node[*port] == key))
    })
}

fn describe(
    node: &Value,
    key: &str,
    port: impl FnOnce() -> Option<&'static str>,
) -> Option<Target> {
    if key.is_empty()
        || node["op"] != "control"
        || node.get("curve").is_some()
        || node["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
    {
        return None;
    }
    let value = node["value"].as_f64().filter(|n| (*n as f32).is_finite())?;
    if let Some(range) = node.get("range") {
        let range: philoop_engine::automation::ControlRange =
            serde_json::from_value(range.clone()).ok()?;
        return (range.valid() && range.contains(value as f32)).then_some(Target {
            name: key.into(),
            value,
            min: range.min,
            max: range.max,
            unit: range.unit,
            step: range.step,
        });
    }
    let (min, max, unit): (f64, f64, _) = match port() {
        Some("hz") => (0., 20_000., "Hz"),
        Some("db") => (-36., 36., "dB"),
        Some("q") => (0.1, 20., "Q"),
        _ if key.eq_ignore_ascii_case("gain") => (0., 2., ""),
        _ => {
            let span = if value.abs() < 1. {
                1.
            } else {
                2.0_f64
                    .powf(value.abs().log2().floor() + 1.)
                    .min(f64::from(f32::MAX))
            };
            (-span, span, "")
        }
    };
    Some(Target::continuous(
        key,
        value,
        min.min(value),
        max.max(value),
        unit,
    ))
}

/// Inferred limits are for display. A later manual change must not make an
/// existing lane invalid or leave some of its points outside the plot.
fn include_values(target: &mut Target, values: impl Iterator<Item = f64>) {
    for value in values.filter(|v| (*v as f32).is_finite()) {
        target.min = target.min.min(value);
        target.max = target.max.max(value);
    }
}

pub(super) fn bind(
    spec: &Value,
    lanes: &Value,
    source: &str,
    key: &str,
    mut target: Target,
) -> Parameter {
    if spec["graph"]["nodes"][&target.name].get("range").is_none() {
        if let Some(lane) = lanes
            .get(key)
            .and_then(|v| crate::automation::Lane::deserialize(v).ok())
        {
            include_values(&mut target, lane.all_points().map(|p| p.1));
        }
    }
    Parameter::native(key, Some(source), target, None)
}

/// Bind the entire device in one pass for the editor and for discovery.
pub fn parameters(spec: &Value, lanes: &Value, prefix: &str, source: &str) -> Vec<Parameter> {
    targets(spec)
        .into_iter()
        .map(|(key, target)| bind(spec, lanes, source, &format!("{prefix}{key}"), target))
        .collect()
}

impl Score {
    /// Apply lanes only to the copy compiled for playback or export, keeping
    /// the editable graph and its manual control values intact.
    pub(crate) fn automate_patch(&self, graph: &mut Value, kind: &str, id: &str) {
        if let Value::Object(curves) = self.device_automation(kind, id, self.horizon()) {
            for (key, curve) in curves {
                graph["nodes"][key]["curve"] = curve;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::Lane;
    use serde_json::json;

    #[test]
    fn lowering_the_manual_setting_keeps_the_whole_custom_lane_reachable() {
        let mut score = json!({"tracks":{"keys":{}},"instruments":{"keys":{"op":"patch","graph":{
            "nodes":{"Space":{"op":"control","value":10}}
        }}},"playlist":{"automation":{"keys":{"instrument/Space":{"bypass":true,"points":[[0,8]]}}}}});
        let control = |score: &Value| {
            crate::parameter::resolve(score, "keys", "instrument/Space")
                .unwrap()
                .unwrap()
        };
        assert!(control(&score).spec.max > 10.);
        score["instruments"]["keys"]["graph"]["nodes"]["Space"]["value"] = json!(2);
        assert!(control(&score).spec.max >= 8.);
        score["playlist"]["automation"]["keys"]["instrument/Space"] = json!({"clips":[
            {"id":"1","tick":100,"length":50,"mute":true,
                "source":{"points":[[0,0.0],[100,12.0]]}}
        ]});
        assert!(control(&score).spec.max >= 12.);
    }

    #[test]
    fn graph_connections_and_declared_ranges_define_automation() {
        let spec = json!({"op":"patch","graph":{"nodes":{
            "Brightness":{"op":"control","value":3600.},
            "tone":{"op":"lowpass","input":"in","hz":"Brightness"},
            "Shape/Order":{"op":"control","value":2,"range":{"min":1,"max":4,"step":true,"unit":"poles"}},
            "programmed":{"op":"control","value":0,"events":[{"frame":0,"value":1}]}
        }}});
        let cutoff = target(&spec, "Brightness").unwrap();
        assert_eq!(
            (cutoff.min, cutoff.max, cutoff.unit.as_str()),
            (0., 20_000., "Hz")
        );
        let order = target(&spec, "Shape/Order").unwrap();
        assert!(order.step);
        assert_eq!(
            (order.min, order.max, order.unit.as_str()),
            (1., 4., "poles")
        );
        assert!(target(&spec, "tone").is_none());
        assert!(target(&spec, "programmed").is_none());
        let controls = targets(&spec);
        assert_eq!(controls.len(), 2);
        for (key, control) in controls {
            assert_eq!(Some(control), target(&spec, key));
        }

        let score = json!({"tracks":{"keys":{}},"instruments":{"keys":spec}});
        let valid = |mode: &str, value: f64| {
            let lane: Lane = serde_json::from_value(json!({
                "mode":mode,"points":[[0,value]]
            }))
            .unwrap();
            lane.validate(&score, "keys", "instrument/Shape/Order")
                .is_ok()
        };
        assert!(valid("step", 3.));
        assert!(!valid("step", 1.5));
        assert!(!valid("step", 5.));
        assert!(!valid("linear", 2.));
    }
}
