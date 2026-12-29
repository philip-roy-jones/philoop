//! Bind controls from the pinned plugin manifest independently of its editor.

use super::Parameter;
use anyhow::{Context, Result};
use philoop_engine::pact::{
    self,
    spec::{Manifest, ParamSpec},
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Parameter gestures, tools and raw score edits all change a loaded sound.
/// Recall itself supplies a fresh selection, even when reloading the same ID.
pub(crate) fn mark_modified(before: &Value, after: &mut Value, edits: &[Value]) {
    let mut touched = BTreeMap::new();
    for edit in edits {
        let path = &edit["path"];
        if let (Some(kind @ ("instruments" | "effects")), Some(id)) =
            (path[0].as_str(), path[1].as_str())
        {
            match path[2].as_str() {
                Some("preset") => {
                    touched.insert((kind, id), true);
                }
                Some("params" | "state") => {
                    touched.entry((kind, id)).or_insert(false);
                }
                _ => {}
            }
        }
    }
    for ((kind, id), recalled) in touched {
        let prior = &before[kind][id];
        if recalled || prior["op"] != "pact" || prior["preset"]["modified"] != false {
            continue;
        }
        let Some(next) = after.get_mut(kind).and_then(|items| items.get_mut(id)) else {
            continue;
        };
        if next["preset"] == prior["preset"]
            && next["files"] == prior["files"]
            && (next["params"] != prior["params"] || next["state"] != prior["state"])
        {
            next["preset"]["modified"] = Value::Bool(true);
        }
    }
}

/// A saved plugin preset supplies the starting values before any song edits.
pub fn with_defaults(mut manifest: Manifest, defaults: Option<&Value>) -> Manifest {
    if let Some(defaults) = defaults {
        for p in manifest.params.iter_mut().filter(|p| !p.readonly) {
            if let Some(value) = defaults["params"][&p.key].as_f64() {
                p.default = value.clamp(p.min, p.max);
            }
        }
    }
    manifest
}

/// The processor applies explicit values in map order after restoring state.
/// A decimal parameter key takes priority over another parameter's ID.
fn edits<'a>(
    manifest: &'a Manifest,
    spec: &'a Value,
) -> impl DoubleEndedIterator<Item = (&'a str, f64)> {
    spec["params"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(move |(key, value)| {
            let value = value.as_f64().or_else(|| value.as_bool().map(f64::from))?;
            let key = if key.parse::<u32>().is_ok() {
                pact::parameter(manifest, key)?.key.as_str()
            } else {
                key.as_str()
            };
            Some((key, value))
        })
}

fn current_param(spec: &Value, p: &ParamSpec, edit: Option<f64>) -> f64 {
    if p.readonly {
        return p.default;
    }
    edit.or_else(|| spec["state"]["params"][&p.key].as_f64())
        .unwrap_or(p.default)
        .clamp(p.min, p.max)
}

pub fn current_params(manifest: &Manifest, spec: &Value) -> BTreeMap<String, f64> {
    let edits = edits(manifest, spec).collect::<BTreeMap<_, _>>();
    manifest
        .params
        .iter()
        .map(|p| {
            let value = current_param(spec, p, edits.get(p.key.as_str()).copied());
            (p.key.clone(), value)
        })
        .collect()
}

fn eligibility(manifest: &Manifest, spec: &Value, p: &ParamSpec) -> Result<(), &'static str> {
    if !p.automatable || p.readonly {
        return Err("is read-only or cannot be automated");
    }
    if spec["automation"].as_object().is_some_and(|map| {
        map.keys()
            .any(|key| pact::parameter(manifest, key).is_some_and(|existing| existing.id == p.id))
    }) {
        return Err("already has direct automation");
    }
    Ok(())
}

pub fn can_automate(manifest: &Manifest, spec: &Value, p: &ParamSpec) -> bool {
    eligibility(manifest, spec, p).is_ok()
}

/// The Playlist always stores stable keys. Numeric aliases are accepted only
/// when reading plugin values or checking existing direct automation.
pub fn resolve(manifest: &Manifest, spec: &Value, key: &str) -> Result<Parameter> {
    let p = manifest
        .param_by_key(key)
        .with_context(|| format!("Unknown PACT parameter {key}. Use its stable key."))?;
    if let Err(reason) = eligibility(manifest, spec, p) {
        anyhow::bail!("PACT parameter {key} {reason}");
    }
    let edit = edits(manifest, spec)
        .rev()
        .find_map(|(k, v)| (k == key).then_some(v));
    let value = current_param(spec, p, edit);
    Ok(Parameter::plugin(p, value, &manifest.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::Mode;
    use serde_json::json;

    #[test]
    fn direct_sound_edits_mark_the_selection_but_recall_and_automation_do_not() -> Result<()> {
        let preset = json!({"id":"factory:clean","modified":false});
        let before = json!({"effects":{"echo":{"op":"pact","params":{"time":2},"preset":preset}}});
        let apply = |changes: &[Value]| -> Result<Value> {
            Ok(
                crate::workspace::apply_edits(&before, changes)?["effects"]["echo"]["preset"]
                    .clone(),
            )
        };
        let change = json!({"path":["effects","echo","params","time"],"value":3});
        assert_eq!(apply(std::slice::from_ref(&change))?["modified"], true);
        let recall = json!({"path":["effects","echo","preset"],"value":preset});
        assert_eq!(apply(&[recall, change])?, preset);
        let lane = json!({"path":["effects","echo","automation"],"value":{}});
        assert_eq!(apply(&[lane])?, preset);
        Ok(())
    }

    fn manifest() -> Manifest {
        serde_json::from_value(json!({
            "id":"custom","name":"Custom","category":"effect",
            "audio_outputs":[{"name":"Main","channels":2}],
            "params":[
                {"id":2,"key":"tone/amount","name":"Amount","min":0,"max":8,"default":3},
                {"id":8,"key":"2","name":"Switch","kind":"bool","min":0,"max":1,"default":0},
                {"id":9,"key":"indicator","name":"Meter","min":0,"max":1,"default":0,"readonly":true},
                {"id":10,"key":"algorithm","name":"Algorithm","min":0,"max":4,"default":1,"automatable":false}
            ]
        })).unwrap()
    }

    #[test]
    fn discovered_controls_share_their_base_value_and_kind_with_recording() {
        let defaults = json!({"params":{"tone/amount":7,"indicator":1}});
        let manifest = with_defaults(manifest(), Some(&defaults));
        manifest.validate().unwrap();
        assert_eq!(
            resolve(&manifest, &json!({}), "tone/amount").unwrap().base,
            7.
        );
        let spec = json!({"state":{"params":{"tone/amount":5}},"params":{"2":true,"indicator":1}});
        let values = current_params(&manifest, &spec);
        assert_eq!(values["tone/amount"], 5.);
        assert_eq!(values["2"], 1.);
        assert_eq!(values["indicator"], 0.);
        for p in &manifest.params {
            let result = resolve(&manifest, &spec, &p.key);
            assert_eq!(can_automate(&manifest, &spec, p), result.is_ok());
            assert_eq!(result.is_ok(), p.id == 2 || p.id == 8);
            if let Ok(control) = result {
                assert_eq!(control.base, values[&p.key]);
                assert_eq!(control.spec.key, p.key);
                assert_eq!(
                    control.mode(),
                    if p.id == 8 { Mode::Step } else { Mode::Linear }
                );
            }
        }
    }

    #[test]
    fn numeric_aliases_map_to_one_control_and_cannot_duplicate_the_lane() -> Result<()> {
        let manifest = manifest();
        let spec = json!({"params":{"2":false,"8":true}});
        assert_eq!(resolve(&manifest, &spec, "2")?.base, 1.);
        assert_eq!(current_params(&manifest, &spec)["2"], 1.);
        assert!(resolve(&manifest, &spec, "8").is_err());
        for key in ["8", "2"] {
            let spec = json!({"automation":{(key):{"mode":"step","points":[[0,1]]}}});
            assert!(resolve(&manifest, &spec, "2").is_err());
            assert!(resolve(&manifest, &spec, "tone/amount").is_ok());
        }
        Ok(())
    }
}
