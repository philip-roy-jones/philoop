use super::string;
use crate::{
    arrange::{arrange, digest, object, rows, validate},
    evidence,
};
use anyhow::{ensure, Context, Result};
use philoop_engine::batch::project as graph;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

pub(crate) fn valid_hash(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

pub(super) fn check_files(p: &Value, root: &Path, pins: &Value) -> Result<Value> {
    let mut active = json!({});
    for name in graph::files(p) {
        let expected = pins[name]
            .as_str()
            .with_context(|| format!("missing pin for {name}"))?;
        ensure!(
            evidence::verify(None, root, name, expected, &mut [0; 65536])?,
            "workspace input changed: {name}"
        );
        active[name] = json!(expected);
    }
    for (_, n) in rows(p, "nodes")? {
        if n["op"] == "plugin" {
            let path = Path::new(string(n, "path")?);
            ensure!(
                path.is_absolute()
                    && path.is_file()
                    && n["binary_sha256"] == philoop_engine::batch::sha(path)?,
                "plugin missing pin or changed"
            );
        }
    }
    Ok(active)
}

/// Verify only the current graph. Inactive undo history stays inert.
/// Run after file verification, outside any database transaction.
pub(super) fn check_pact(p: &Value, root: &Path, files: &Value) -> Result<()> {
    let mut manifests = std::collections::BTreeMap::new();
    for (_, node) in rows(p, "nodes")? {
        if node["op"] == "pact" {
            let file = string(&node["files"], "bundle")?;
            if !manifests.contains_key(file) {
                let bundle =
                    philoop_engine::pact::load_pinned(&root.join(file), string(files, file)?)
                        .with_context(|| format!("checking PACT bundle {file}"))?;
                manifests.insert(file, bundle.manifest);
            }
            philoop_engine::pact::validate_ramps(&manifests[file], &node["automation"])?;
        }
    }
    check_lanes(&p["metadata"]["arrangement"]["score"], root, files)
}

pub(super) fn check_lanes(score: &Value, root: &Path, files: &Value) -> Result<()> {
    use philoop_engine::pact;
    use serde::Deserialize;
    let mut manifests = std::collections::BTreeMap::new();
    let mut resolve = |track: &str, name: &str| -> Result<Option<crate::parameter::Parameter>> {
        let Some((kind, id, key)) = crate::automation::device_target(track, name) else {
            return Ok(None);
        };
        let spec = &score[kind][id];
        if spec["op"] != "pact" {
            return Ok(None);
        }
        let file = string(&spec["files"], "bundle")?;
        if !manifests.contains_key(file) {
            let bundle = pact::pinned_metadata(&root.join(file), string(files, file)?)?;
            let manifest = crate::parameter::pact::with_defaults(
                bundle.manifest,
                bundle.default_state.as_ref(),
            );
            manifests.insert(file, manifest);
        }
        crate::parameter::pact::resolve(&manifests[file], spec, key)
            .map(Some)
            .with_context(|| format!("Automation for {track} {name}"))
    };
    if score["playlist"].get("curves").is_some() {
        for curve in crate::playlist::Playlist::read(score)?.curves.values() {
            for (key, link) in &curve.targets {
                let Some(saved) = &link.pact else { continue };
                let (owner, parameter) = key.split_once('/').context("Expected owner/parameter")?;
                let live = resolve(owner, parameter)?
                    .context("Expected a PACT control")?
                    .spec;
                ensure!(
                    saved.kind == live.kind
                        && saved.min == live.min
                        && saved.max == live.max
                        && saved.curve == live.curve
                        && saved.skew == live.skew,
                    "Automation link {key} must match the current PACT parameter range"
                );
            }
        }
    }
    for (track, lanes) in score["playlist"]["automation"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for (name, lane) in object(lanes)? {
            let Some(parameter) = resolve(track, name)? else {
                continue;
            };
            let lane = crate::automation::Lane::deserialize(lane)?;
            ensure!(
                lane.mode == crate::automation::Mode::Step
                    || parameter.mode() == crate::automation::Mode::Linear,
                "Discrete PACT parameter {name} requires step automation"
            );
            for &(_, v) in lane.all_points() {
                ensure!(
                    parameter.validate_value(v),
                    "Invalid value {v} for {name} ({} to {})",
                    parameter.spec.min,
                    parameter.spec.max
                );
            }
        }
    }
    Ok(())
}

/// Raw score edits can bypass plugin_set. Reject newly written read-only
/// values but allow an unrelated edit to retain an older snapshot.
pub(super) fn check_pact_edits(
    before: &Value,
    after: &Value,
    root: &Path,
    files: &Value,
) -> Result<()> {
    use philoop_engine::pact;
    for kind in ["instruments", "effects"] {
        for (id, node) in rows(after, kind)? {
            let old = &before[kind][id];
            let same = old["op"] == "pact" && old["files"] == node["files"];
            if node["op"] != "pact"
                || (same
                    && node["params"] == old["params"]
                    && node["state"]["params"] == old["state"]["params"]
                    && node["automation"] == old["automation"])
            {
                continue;
            }
            let file = string(&node["files"], "bundle")?;
            let bundle = pact::load_pinned(&root.join(file), string(files, file)?)?;
            let manifest = &bundle.manifest;
            for (key, curve) in node["automation"].as_object().into_iter().flatten() {
                if same && old["automation"].get(key) == Some(curve) {
                    continue;
                }
                let param = pact::parameter(manifest, key).with_context(|| {
                    format!("{kind}/{id}: unknown PACT automation parameter {key:?}")
                })?;
                ensure!(
                    !param.readonly,
                    "{kind}/{id}: automation parameter {key:?} is read-only"
                );
            }
            for (source, previous, state) in
                [(node, old, false), (&node["state"], &old["state"], true)]
            {
                for (key, value) in source["params"].as_object().into_iter().flatten() {
                    if same && previous["params"].get(key) == Some(value) {
                        continue;
                    }
                    let param = pact::parameter(manifest, key);
                    if param.is_some_and(|p| p.readonly) {
                        ensure!(
                            state
                                && pact::shared_engine()?
                                    .compile_bundle(&bundle)?
                                    .has_state_setter(),
                            "parameter {key} is read-only"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn timing(p: &Value) -> Result<Value> {
    let extra = crate::time::timing_extension(&p["metadata"]["arrangement"]["score"]);
    Ok(if extra.is_null() {
        Value::Null
    } else {
        json!(digest(&extra)?)
    })
}

pub(super) fn view(p: Value, files: Value) -> Result<Value> {
    let mut external_nodes = vec![];
    for (id, n) in rows(&p, "nodes")? {
        if matches!(n["op"].as_str(), Some("native" | "plugin")) {
            external_nodes.push(id);
        }
    }
    let timing = timing(&p)?;
    let mut review = json!({"project":p,"files":files});
    if !timing.is_null() {
        review["timing"] = timing.clone();
    }
    let mut v = json!({"rate":p["rate"],"frames":p["frames"],"score":p["metadata"]["arrangement"].get("score").cloned().unwrap_or(json!({})),
    "external_nodes":external_nodes,"digest":digest(&review)?,"files":files,"timing":timing});
    v["file_names"] = json!(graph::files(&p));
    v["project_sha256"] = if v["timing"].is_null() {
        json!(digest(&p)?)
    } else {
        json!(digest(&json!({"project":p,"timing":v["timing"]}))?)
    };
    v["project"] = p;
    Ok(v)
}

pub(super) fn base_view(raw_project: &str, raw_files: &str) -> Result<Value> {
    let p: Value = serde_json::from_str(raw_project)?;
    let files: Value = serde_json::from_str(raw_files)?;
    ensure!(
        p["format"] == "philoop.graph/1"
            && p.get("metadata").is_none_or(Value::is_object)
            && p["metadata"].get("philoop").is_none(),
        "expected editable base graph"
    );
    ensure!(
        object(&files)?.values().all(valid_hash)
            && object(&files)?
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                == graph::files(&p),
        "incomplete base file pins"
    );
    validate(&p)?;
    if let Some(a) = p["metadata"].get("arrangement") {
        ensure!(
            digest(&arrange(&p, &a["score"])?)? == digest(&p)?,
            "score differs from compiled nodes"
        );
    } else {
        ensure!(
            !object(&p["nodes"])?.values().any(|n| n["op"] == "native"),
            "processor requires arrangement"
        );
    }
    view(p, files)
}
