use super::string;
use crate::{
    arrange::{arrange, digest, object, rows, validate},
    evidence,
};
use anyhow::{ensure, Context, Result};
use philoop_engine::batch::{project as graph, project_digests};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
};

pub(crate) fn valid_hash(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

/// A compact edit cannot change the set of inputs in a verified view.
pub(super) fn check_active_files(root: &Path, files: &Value) -> Result<()> {
    for (name, digest) in object(files)? {
        let expected = digest.as_str().context("missing pin")?;
        verify_file(root, name, expected)?;
    }
    Ok(())
}

fn verify_file(root: &Path, name: &str, expected: &str) -> Result<()> {
    ensure!(
        evidence::verify(None, root, name, expected, &mut [0; 65536])?,
        "workspace input changed: {name}"
    );
    Ok(())
}

pub(super) fn check_files(p: &Value, root: &Path, pins: &Value) -> Result<Value> {
    check_inputs(p, root, pins, &Value::Null)
}

/// Two revisions opened together can refer to the same large recording.
/// Only reuse hashes checked in this read, under the same canonical root.
pub(super) fn check_inputs(
    p: &Value,
    root: &Path,
    pins: &Value,
    verified: &Value,
) -> Result<Value> {
    let mut active = json!({});
    for name in graph::files(p) {
        let expected = pins[name]
            .as_str()
            .with_context(|| format!("missing pin for {name}"))?;
        if verified[name] != expected {
            verify_file(root, name, expected)?;
        }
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
    if let Some(curves) = score["playlist"].get("curves") {
        for curve in BTreeMap::<String, crate::playlist::Curve>::deserialize(curves)?.values() {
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
    scored_view(p, files, None)
}

fn scored_view(p: Value, files: Value, score: Option<Value>) -> Result<Value> {
    let timing = timing(&p)?;
    let (review, project) = project_digests(&p, &files, &timing)?;
    assemble(
        p,
        files,
        json!({"digest":review,"timing":timing,"project_sha256":project}),
        score,
    )
}

fn assemble(p: Value, files: Value, mut v: Value, score: Option<Value>) -> Result<Value> {
    let mut external_nodes = vec![];
    for (id, n) in rows(&p, "nodes")? {
        if matches!(n["op"].as_str(), Some("native" | "plugin")) {
            external_nodes.push(id.clone());
        }
    }
    v["external_nodes"] = json!(external_nodes);
    v["files"] = files;
    v["rate"] = p["rate"].clone();
    v["frames"] = p["frames"].clone();
    v["score"] = score.unwrap_or_else(|| {
        p["metadata"]["arrangement"]
            .get("score")
            .cloned()
            .unwrap_or_else(|| json!({}))
    });
    v["file_names"] = json!(graph::files(&p));
    v["project"] = p;
    Ok(v)
}

struct Base {
    project: String,
    files: String,
    view: std::sync::Weak<Value>,
    _resident: Option<Arc<Value>>,
    prefix: Option<Prefix>,
    seal: Value,
    compiled: Option<Arc<Compiled>>,
}

static RECENT: Mutex<Option<Base>> = Mutex::new(None);

/// Keep at most one serialized arrangement beside the validated base.
/// The replayed score is the key and supplies both copies on restore.
struct Compiled {
    score: Box<[u8]>,
    view: Box<[u8]>,
}

impl Compiled {
    const LIMIT: usize = 32 * 1024 * 1024;

    fn encode(value: &Value, limit: usize) -> Option<Vec<u8>> {
        struct Bounded(Vec<u8>, usize);
        impl std::io::Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > self.1 - self.0.len() {
                    return Err(std::io::ErrorKind::WriteZero.into());
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut encoded = Bounded(Vec::new(), limit);
        serde_json::to_writer(&mut encoded, value).ok()?;
        Some(encoded.0)
    }

    fn capture(score: Vec<u8>, v: &mut Value) -> Option<Self> {
        let limit = Self::LIMIT.checked_sub(score.len())?;
        let authored = v["score"].take();
        let source = v["project"]["metadata"]["arrangement"]["score"].take();
        let encoded = Self::encode(v, limit);
        v["project"]["metadata"]["arrangement"]["score"] = source;
        v["score"] = authored;
        Some(Self {
            score: score.into_boxed_slice(),
            view: encoded?.into_boxed_slice(),
        })
    }

    fn restore(&self, key: &[u8], score: &mut Value) -> Option<Value> {
        if key != self.score.as_ref() {
            return None;
        }
        let mut v: Value = serde_json::from_slice(&self.view).ok()?;
        v["score"] = score.clone();
        v["project"]["metadata"]["arrangement"]["score"] = score.take();
        Some(v)
    }
}

pub(super) fn arranged_view(
    base: &Arc<Value>,
    mut score: Value,
    root: &Path,
    pins: &Value,
    originals: &Value,
) -> Result<Value> {
    let source = Arc::downgrade(base);
    let cached = RECENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|b| b.view.ptr_eq(&source))
        .map(|b| b.compiled.clone());
    let key = cached
        .as_ref()
        .and_then(|_| Compiled::encode(&score, Compiled::LIMIT));
    if let (Some(Some(compiled)), Some(key)) = (cached, &key) {
        if let Some(mut v) = compiled.restore(key, &mut score) {
            let files = check_inputs(&v["project"], root, pins, originals)?;
            if files != v["files"] {
                return view(v["project"].take(), files);
            }
            return Ok(v);
        }
    }
    let p = super::project_score(base, &score)?;
    let files = check_inputs(&p, root, pins, originals)?;
    let mut v = scored_view(p, files, Some(score))?;
    if let Some(compiled) = key.and_then(|key| Compiled::capture(key, &mut v)) {
        if let Some(b) = RECENT
            .lock()
            .unwrap()
            .as_mut()
            .filter(|b| b.view.ptr_eq(&source))
        {
            b.compiled = Some(Arc::new(compiled));
        }
    }
    Ok(v)
}

struct Prefix {
    identity: String,
    score: Vec<u8>,
    hash: sha2::Sha256,
}

/// Compare both immutable texts directly in the transaction. Incremental
/// reads avoid allocating a second copy of a multi-megabyte graph on every
/// edit. A miss always falls back to hashing the complete SQLite values.
pub(super) fn prefix(
    db: &rusqlite::Transaction,
    rowid: i64,
    identity: &str,
    files: &str,
) -> Result<(sha2::Sha256, usize)> {
    use sha2::{Digest, Sha256};
    let matches = |b: &&mut Base| b.files == files;
    {
        let mut recent = RECENT.lock().unwrap();
        if let Some(base) = recent.as_mut().filter(matches) {
            if let Some(p) = base.prefix.as_ref().filter(|p| p.identity == identity) {
                let mut buffer = [0; 65536];
                let mut same = |table: &str, column: &str, id, bytes: &[u8]| -> Result<bool> {
                    let value = db.blob_open("main", table, column, id, true)?;
                    if value.len() != bytes.len() {
                        return Ok(false);
                    }
                    let mut offset = 0;
                    for chunk in bytes.chunks(buffer.len()) {
                        value.read_at_exact(&mut buffer[..chunk.len()], offset)?;
                        if &buffer[..chunk.len()] != chunk {
                            return Ok(false);
                        }
                        offset += chunk.len();
                    }
                    Ok(true)
                };
                if db.query_row("PRAGMA encoding", [], |r| r.get::<_, String>(0))? == "UTF-8"
                    && same("workspace", "base", rowid, base.project.as_bytes())?
                    && same("history", "score", 0, &p.score)?
                {
                    return Ok((p.hash.clone(), base.project.len()));
                }
            }
        }
    }
    let mut query =
        db.prepare("SELECT base,(SELECT score FROM history WHERE position=0) FROM workspace")?;
    let mut rows = query.query([])?;
    let row = rows.next()?.context("missing workspace")?;
    let project = row.get_ref(0)?.as_str()?;
    let score = row.get_ref(1)?.as_str()?.as_bytes();
    let mut hash = Sha256::new();
    hash.update([0]);
    for bytes in [identity.as_bytes(), project.as_bytes(), files.as_bytes()] {
        hash.update([2]);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.update((score.len() as u64).to_le_bytes());
    hash.update(score);
    if project.len() + files.len() + score.len() <= 64 * 1024 * 1024 {
        if let Some(base) = RECENT
            .lock()
            .unwrap()
            .as_mut()
            .filter(matches)
            .filter(|b| b.project == project)
        {
            base.prefix = Some(Prefix {
                identity: identity.to_owned(),
                score: score.to_owned(),
                hash: hash.clone(),
            });
        }
    }
    Ok((hash, project.len()))
}

/// The desktop, authoring worker and playback worker read separate snapshots.
/// Share just the pure compilation of an identical, bounded base. Media pins,
/// history and current revisions are still verified in each snapshot.
pub(super) fn base_view(raw_project: String, raw_files: String) -> Result<Arc<Value>> {
    let cached = RECENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|b| b.project == raw_project && b.files == raw_files)
        .map(|b| (b.view.upgrade(), b.seal.clone()));
    if let Some((existing, seal)) = cached {
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let view = Arc::new(assemble(
            serde_json::from_str(&raw_project)?,
            serde_json::from_str(&raw_files)?,
            seal,
            None,
        )?);
        if let Some(b) = RECENT
            .lock()
            .unwrap()
            .as_mut()
            .filter(|b| b.project == raw_project && b.files == raw_files)
        {
            b.view = Arc::downgrade(&view);
        }
        return Ok(view);
    }
    let view = Arc::new(compile_base(&raw_project, &raw_files)?);
    let size = raw_project.len() + raw_files.len();
    if size <= 64 * 1024 * 1024 {
        let previous = RECENT.lock().unwrap().replace(Base {
            project: raw_project,
            files: raw_files,
            view: Arc::downgrade(&view),
            _resident: (size <= 8 * 1024 * 1024).then(|| view.clone()),
            prefix: None,
            seal: json!({"digest":view["digest"],"timing":view["timing"],"project_sha256":view["project_sha256"]}),
            compiled: None,
        });
        drop(previous);
    }
    Ok(view)
}

fn compile_base(raw_project: &str, raw_files: &str) -> Result<Value> {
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
    if let Some(a) = p["metadata"].get("arrangement") {
        let compiled = arrange(&p, &a["score"])?;
        ensure!(
            crate::score::same(Some(&compiled), Some(&p)),
            "score differs from compiled nodes"
        );
    } else {
        validate(&p)?;
        ensure!(
            !object(&p["nodes"])?.values().any(|n| n["op"] == "native"),
            "processor requires arrangement"
        );
    }
    view(p, files)
}

#[test]
fn compiled_view_restores_only_the_exact_authored_score() -> Result<()> {
    let bed = json!({"format":"philoop.graph/1","rate":8000,"frames":8000,
        "output":"bed","nodes":{"bed":crate::arrange::silence()}});
    let score = json!({"tracks":{"backing":{"gain":1.0}},"playlist":{}});
    let mut v = view(arrange(&bed, &score)?, json!({}))?;
    let original = v.clone();
    let key = serde_json::to_vec(&score)?;
    assert!(Compiled::encode(&score, key.len() - 1).is_none());
    let cached = Compiled::capture(key.clone(), &mut v).unwrap();
    assert_eq!(v, original);
    let mut transferred = score.clone();
    assert_eq!(cached.restore(&key, &mut transferred).unwrap(), original);
    assert!(transferred.is_null());
    let mut changed = score;
    changed["tracks"]["backing"]["gain"] = json!(1);
    assert!(cached
        .restore(&serde_json::to_vec(&changed)?, &mut changed)
        .is_none());
    Ok(())
}

#[test]
fn base_compilation_uses_the_same_number_identity_as_the_seal() -> Result<()> {
    let bed = json!({"format":"philoop.graph/1","rate":8000,"frames":8000,
        "output":"bed","nodes":{"bed":crate::arrange::silence()}});
    let mut project = arrange(&bed, &json!({"tracks":{"backing":{"gain":1.0}}}))?;
    let level = "/nodes/score~1track~1backing/graph/nodes/gain_left/value";
    assert_eq!(project.pointer(level), Some(&json!(1.0)));
    *project.pointer_mut(level).unwrap() = serde_json::from_str("1.0000000")?;
    compile_base(&project.to_string(), "{}")?;

    *project.pointer_mut(level).unwrap() = json!(1);
    let mut generated = project["nodes"].clone();
    generated.as_object_mut().unwrap().remove("bed");
    project["metadata"]["arrangement"]["digest"] = json!(digest(&generated)?);
    let err = compile_base(&project.to_string(), "{}").unwrap_err();
    assert!(err
        .to_string()
        .contains("score differs from compiled nodes"));
    Ok(())
}
