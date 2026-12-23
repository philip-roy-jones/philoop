use crate::{arrangement::key, field, hash, song_file};
use anyhow::{bail, ensure, Context, Result};
use philoop_engine::{
    pact::{
        self,
        spec::{FaceplateSpec, PluginBundle, PluginCategory, ThemeSpec},
    },
    plugin_ui::{auto_view, manifest_from_plugin, FocusedView},
};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn attach_presentation(
    bundle: &mut PluginBundle,
    raw_ui: Option<&Value>,
    raw_theme: Option<&Value>,
) -> Result<()> {
    if let Some(raw) = raw_theme.filter(|v| !v.is_null()) {
        let mut theme: ThemeSpec =
            serde_json::from_value(raw.clone()).context("Invalid PACT theme (pact_theme)")?;
        let defaults = ThemeSpec::default();
        if theme.id == defaults.id {
            theme.id = format!("{}.theme", bundle.manifest.id);
        }
        if theme.name == defaults.name {
            theme.name = bundle.manifest.name.clone();
        }
        theme
            .validate()
            .map_err(|e| anyhow::anyhow!("Invalid PACT theme (pact_theme): {e}"))?;
        bundle.theme = theme;
    }
    if let Some(raw) = raw_ui.filter(|v| !v.is_null()) {
        let fp: FaceplateSpec =
            serde_json::from_value(raw.clone()).context("Invalid PACT faceplate (pact_ui)")?;
        fp.validate(&bundle.manifest)
            .map_err(|e| anyhow::anyhow!("Invalid PACT faceplate: {e}"))?;
        fp.merge_control_skins(&mut bundle.theme);
        bundle.ui = Some(fp);
    }
    bundle
        .theme
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid bundle theme: {e}"))?;
    Ok(())
}

pub(crate) const PACK_FIELDS: &[&str] = &["wasm_file", "out", "pact_ui", "pact_theme"];

/// Package a precompiled core using its own ABI-validated manifest.
pub fn pack_op(cmd: &Value) -> Result<Value> {
    for k in cmd.as_object().into_iter().flat_map(|m| m.keys()) {
        ensure!(
            k == "op" || PACK_FIELDS.contains(&k.as_str()),
            "Unexpected field {k} for pact_pack. It takes {}.",
            PACK_FIELDS.join(", ")
        );
    }
    let path = Path::new(field(cmd, "wasm_file")?);
    ensure!(path.is_absolute(), "Expected an absolute wasm_file path");
    let out = cmd
        .get("out")
        .map(|_| field(cmd, "out").map(Path::new))
        .transpose()?;
    if let Some(dest) = out {
        ensure!(
            dest.is_absolute()
                && dest
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pact")),
            "Expected an absolute .pact path for out"
        );
        philoop_engine::batch::project::editable(dest)?;
    }

    let mut wasm = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("Could not open {}", path.display()))?
        .take(pact::spec::abi::MAX_WASM_BYTES as u64 + 1)
        .read_to_end(&mut wasm)?;
    let core = pact::shared_engine()?.compile(&wasm)?;
    let inst = core.instantiate(48_000.0, 128, None, None)?;
    let mut bundle =
        PluginBundle::from_wasm(inst.manifest().clone(), &wasm).map_err(anyhow::Error::msg)?;
    attach_presentation(&mut bundle, cmd.get("pact_ui"), cmd.get("pact_theme"))?;

    let bytes = serde_json::to_vec(&bundle)?;
    ensure!(
        bytes.len() <= pact::MAX_BUNDLE_BYTES,
        "PACT bundle exceeds {} byte limit",
        pact::MAX_BUNDLE_BYTES
    );
    if let Some(dest) = out {
        crate::fresh(dest, &bytes)
            .with_context(|| format!("Could not create a new bundle at {}", dest.display()))?;
    }
    Ok(json!({
        "ok": true,
        "path": out,
        "manifest": bundle.manifest,
        "theme": bundle.theme,
        "has_monolithic_ui": bundle.ui.is_some(),
        "wasm_bytes": wasm.len(),
        "wasm_sha256": bundle.wasm_sha256,
        "bundle": bundle,
    }))
}

pub struct StagedBundle {
    pub bundle: PluginBundle,
    pub copy: Option<tempfile::NamedTempFile>,
    pub rel_path: String,
    pub pin: String,
}

/// Stage an imported bundle at a deduplicated `Plugins/<slug>.pact` path.
pub fn stage_bundle(
    root: &Path,
    files: &Value,
    folders: &[&Path],
    file: &Path,
    pact_ui: Option<&Value>,
    pact_theme: Option<&Value>,
) -> Result<StagedBundle> {
    let mut bundle = pact::load_bundle(file)?;
    attach_presentation(&mut bundle, pact_ui, pact_theme)?;

    pact::shared_engine()?.compile_bundle(&bundle)?;

    let bytes = serde_json::to_vec(&bundle)?;
    let mut temp = song_file(root)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    let pin = hash(temp.path())?;

    let pins = files.as_object();
    if let Some((existing, _)) = pins.into_iter().flatten().find(|(name, digest)| {
        digest.as_str() == Some(pin.as_str())
            && folders
                .first()
                .is_some_and(|song| song.join(name.as_str()).is_file())
    }) {
        return Ok(StagedBundle {
            bundle,
            copy: None,
            rel_path: existing.clone(),
            pin,
        });
    }

    let slug = key(&bundle.manifest.name, "plugin", |_| false);
    let taken = |name: &str| {
        pins.into_iter()
            .flatten()
            .any(|(pinned, _)| pinned.eq_ignore_ascii_case(name))
            || folders
                .iter()
                .any(|folder| folder.join(name).symlink_metadata().is_ok())
    };
    let rel_path = (1..)
        .map(|n| match n {
            1 => format!("Plugins/{slug}.pact"),
            n => format!("Plugins/{slug}_{n}.pact"),
        })
        .find(|name| !taken(name))
        .unwrap();

    Ok(StagedBundle {
        bundle,
        copy: Some(temp),
        rel_path,
        pin,
    })
}

/// Build the initial `score["instruments"][id]` or `score["effects"][id]` JSON
/// declaration for a newly staged PACT bundle.
pub fn node_spec(
    rel_path: &str,
    bundle: &PluginBundle,
    initial_params: Option<&Value>,
    initial_state: Option<&Value>,
) -> Result<Value> {
    let compiled = pact::shared_engine()?.compile_bundle(bundle)?;
    let mut inst = compiled.instantiate(48_000.0, 128, None, None)?;
    pact::apply_bundle_and_spec_state(&mut inst, bundle, None, None)?;
    pact::apply_spec_state(&mut inst, initial_state, initial_params)?;

    let params = inst.writable_params()?;
    let state = inst.get_state()?;

    Ok(json!({
        "op": "pact",
        "files": { "bundle": rel_path },
        "params": Value::Object(params),
        "state": state,
    }))
}

fn resolve_target<'a>(score: &'a Value, cmd: &Value) -> Result<(&'static str, String, &'a Value)> {
    let track = cmd.get("track").and_then(Value::as_str);
    let effect = cmd.get("effect").and_then(Value::as_str);
    match (track, effect) {
        (Some(id), None) => {
            let spec = score["instruments"]
                .get(id)
                .with_context(|| format!("Track {id} has no plugin instrument"))?;
            Ok(("instruments", id.to_owned(), spec))
        }
        (None, Some(id)) => {
            let spec = score["effects"]
                .get(id)
                .with_context(|| format!("Unknown effect {id}"))?;
            Ok(("effects", id.to_owned(), spec))
        }
        _ => bail!("Specify either track or effect"),
    }
}

fn load_verified_bundle(root: &Path, view: &Value, spec: &Value) -> Result<PluginBundle> {
    ensure!(
        spec["op"] == "pact",
        "Target is not a PACT instrument or effect"
    );
    let rel = spec["files"]["bundle"]
        .as_str()
        .context("Missing PACT bundle path")?;
    let expected = view["files"][rel]
        .as_str()
        .with_context(|| format!("Missing workspace pin for {rel}"))?;
    let full = root.join(rel).canonicalize()?;
    ensure!(full.starts_with(root), "PACT bundle escapes workspace");
    pact::load_pinned(&full, expected)
}

/// Inspect a PACT instance in the song or probe a local CLAP/VST3 plugin.
pub fn inspect_op(root: Option<&Path>, view: Option<&Value>, cmd: &Value) -> Result<Value> {
    if let Some(raw_path) = cmd.get("plugin_path").and_then(Value::as_str) {
        let index = cmd.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let desc = philoop_engine::plugin::catalog::inspect_isolated(Path::new(raw_path), index)?;
        let manifest = manifest_from_plugin(&desc);
        let auto_view = auto_view(&manifest);
        return Ok(json!({
            "format": desc.format.as_str(),
            "redistributable": false,
            "manifest": manifest,
            "active_view": Value::Null,
            "stock_ui": true,
            "auto_view": auto_view,
            "native": desc.to_probe_json(),
        }));
    }

    let root = root.context("Open a workspace first")?;
    let view = view.context("Open a workspace first")?;
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let mut report = pact::inspect_bundle(&bundle, spec.get("state"), spec.get("params"))?;
    let active_view = FocusedView::from_saved(spec, &bundle.manifest, &bundle.theme);
    let ui_mode = if active_view.is_some() {
        "focused"
    } else if bundle.ui.is_some() {
        "monolithic"
    } else {
        "stock"
    };
    report["collection"] = json!(collection);
    report["id"] = json!(id);
    report["has_monolithic_ui"] = json!(bundle.ui.is_some());
    report["ui_mode"] = json!(ui_mode);
    report["active_view"] = serde_json::to_value(active_view)?;
    report["stock_ui"] = json!(ui_mode == "stock");
    report["auto_view"] = serde_json::to_value(auto_view(&bundle.manifest))?;
    Ok(report)
}

/// Plan atomic score edits for `plugin_set` (validated parameter & state updates).
pub fn set_edits(root: &Path, view: &Value, cmd: &Value) -> Result<Vec<Value>> {
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let new_params = cmd.get("params").filter(|v| !v.is_null());
    let new_state = cmd.get("state").filter(|v| !v.is_null());
    ensure!(
        new_params.is_some() || new_state.is_some(),
        "Provide params and/or state to update"
    );

    if let Some(map) = new_params.and_then(Value::as_object) {
        for (k, value) in map {
            ensure!(
                value.is_number() || value.is_boolean(),
                "Parameter {k:?} must be a number or boolean"
            );
            let ok = bundle.manifest.param_by_key(k).is_some()
                || k.parse::<u32>()
                    .ok()
                    .is_some_and(|pid| bundle.manifest.param_by_id(pid).is_some());
            ensure!(ok, "Unknown parameter {k:?} on {}", bundle.manifest.name);
        }
    } else if new_params.is_some() {
        bail!("params must be an object");
    }

    let compiled = pact::shared_engine()?.compile_bundle(&bundle)?;
    let mut inst = compiled.instantiate(48_000.0, 128, None, None)?;
    pact::apply_bundle_and_spec_state(&mut inst, &bundle, spec.get("state"), spec.get("params"))?;
    pact::apply_spec_state(&mut inst, new_state, new_params)?;

    let next_state = inst.get_state()?;
    let next_params = inst.writable_params()?;

    Ok(vec![
        json!({"path": [collection, id, "params"], "value": Value::Object(next_params)}),
        json!({"path": [collection, id, "state"], "value": next_state}),
    ])
}

/// Run a PACT tool and return `(tool_reply, updated_state, score_edits)`.
pub fn tool_edits(root: &Path, view: &Value, cmd: &Value) -> Result<(Value, Value, Vec<Value>)> {
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let tool = field(cmd, "tool")?;
    let args = cmd.get("arguments").cloned().unwrap_or_else(|| json!({}));
    ensure!(args.is_object(), "tool arguments must be a JSON object");
    let (reply, next_state, next_params) =
        pact::invoke_bundle_tool(&bundle, spec.get("state"), spec.get("params"), tool, &args)?;
    let edits = vec![
        json!({"path": [collection, id, "params"], "value": Value::Object(next_params)}),
        json!({"path": [collection, id, "state"], "value": next_state.clone()}),
    ];
    Ok((reply, next_state, edits))
}

/// Pin or dismiss a focused view without changing the plugin bundle.
pub fn view_edits(root: &Path, view: &Value, cmd: &Value) -> Result<Vec<Value>> {
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    if cmd["clear"] == true {
        if spec.get("view").is_some() {
            return Ok(vec![json!({"path": [collection, id, "view"]})]);
        }
        return Ok(vec![]);
    }
    if let Some(raw_view) = cmd.get("view") {
        let parsed = FocusedView::parse(raw_view.clone(), Some(&bundle.theme))
            .context("Invalid focused view")?;
        parsed.validate(&bundle.manifest)?;
        return Ok(vec![
            json!({"path": [collection, id, "view"], "value": parsed}),
        ]);
    }
    bail!("Specify clear: true or view with id, title and body")
}

pub fn ensure_instrument(bundle: &PluginBundle) -> Result<()> {
    ensure!(
        bundle.manifest.category == PluginCategory::Instrument,
        "PACT core {:?} is {:?}, expected an instrument for an instrument track",
        bundle.manifest.name,
        bundle.manifest.category
    );
    Ok(())
}

pub fn ensure_effect(bundle: &PluginBundle) -> Result<()> {
    ensure!(
        bundle.manifest.category != PluginCategory::Instrument,
        "PACT core {:?} is an instrument; put it on an instrument track (add_track or instrument) instead of add_effect",
        bundle.manifest.name
    );
    Ok(())
}

/// Save a PACT instrument or effect from the open song into the producer's
/// User Library (`PHILOOP_HOME/Plugins`, or `library_dir`) or export it to an
/// explicit `.pact` `path`. When `bake_state` is `true` (default), current
/// parameter settings and structured JSON state are baked into the bundle's
/// `default_state` and `manifest.params[*].default` so the plugin opens with
/// those exact dialed-in settings in any future project.
pub fn save_op(root: &Path, view: &Value, cmd: &Value, songs: &[&Path]) -> Result<Value> {
    for field in ["path", "library_dir", "name"] {
        if let Some(value) = cmd.get(field) {
            ensure!(
                value.as_str().is_some_and(|s| !s.trim().is_empty()),
                "Expected nonblank {field}"
            );
        }
    }
    ensure!(
        cmd.get("path").is_none() || cmd.get("library_dir").is_none(),
        "Choose path or library_dir"
    );
    for field in ["overwrite", "bake_state"] {
        ensure!(
            cmd.get(field).is_none_or(Value::is_boolean),
            "Expected boolean {field}"
        );
    }
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let mut bundle = load_verified_bundle(root, view, spec)?;

    let old_name = bundle.manifest.name.clone();
    if let Some(raw_name) = cmd.get("name").and_then(Value::as_str) {
        let trimmed = raw_name.trim();
        ensure!(!trimmed.is_empty(), "Plugin name cannot be empty");
        bundle.manifest.name = trimmed.to_owned();
        if let Some(hdr) = bundle.ui.as_mut().and_then(|ui| ui.header.as_mut()) {
            if hdr.title.eq_ignore_ascii_case(&old_name) {
                let all_upper = hdr.title.chars().any(|c| c.is_ascii_alphabetic())
                    && hdr.title.chars().all(|c| !c.is_ascii_lowercase());
                hdr.title = if all_upper {
                    trimmed.to_uppercase()
                } else {
                    trimmed.to_owned()
                };
            }
        }
    }

    let bake_state = cmd
        .get("bake_state")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if bake_state {
        let compiled = pact::shared_engine()?.compile_bundle(&bundle)?;
        let mut inst = compiled.instantiate(48_000.0, 128, None, None)?;
        pact::apply_bundle_and_spec_state(
            &mut inst,
            &bundle,
            spec.get("state"),
            spec.get("params"),
        )?;
        let baked = inst.get_state()?;
        for p in bundle.manifest.params.iter_mut().filter(|p| !p.readonly) {
            if let Ok(val) = inst.get_param(p.id) {
                p.default = val.clamp(p.min, p.max);
            }
        }
        bundle.default_state = Some(baked);
    }

    pact::shared_engine()?.compile_bundle(&bundle)?;

    let overwrite = cmd
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let explicit_path = cmd
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (dest, to_library) = if let Some(raw_path) = explicit_path {
        let mut dest = PathBuf::from(raw_path);
        let has_pact_ext = dest
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pact"));
        if !has_pact_ext {
            let mut os = dest.into_os_string();
            os.push(".pact");
            dest = PathBuf::from(os);
        }
        (dest, false)
    } else {
        let folder = match cmd["library_dir"].as_str() {
            Some(dir) => PathBuf::from(dir.trim()),
            None => crate::home()?.join("Plugins"),
        };
        let slug = key(&bundle.manifest.name, "plugin", |_| false);
        (folder.join(format!("{slug}.pact")), true)
    };
    philoop_engine::batch::project::editable(&dest)?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if overwrite && dest.try_exists()? {
        let resolved = dest.canonicalize()?;
        philoop_engine::batch::project::editable(&resolved)?;
        for (index, song) in songs.iter().enumerate() {
            if index != 0
                && matches!(song.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                continue;
            }
            let folder = song.parent().context("Missing song folder")?;
            for name in philoop_music::retained_inputs(song)? {
                let input = folder.join(name);
                if input.try_exists()? {
                    ensure!(
                        input.canonicalize()? != resolved,
                        "Cannot replace a pinned song input"
                    );
                }
            }
        }
    }
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&serde_json::to_vec(&bundle)?)?;
    tmp.as_file().sync_all()?;
    let mut candidate = dest.clone();
    let mut number = 1u64;
    loop {
        let published = if overwrite {
            tmp.persist(&candidate)
        } else {
            tmp.persist_noclobber(&candidate)
        };
        match published {
            Ok(_) => break,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists && !overwrite => {
                ensure!(
                    to_library,
                    "Destination {} already exists (pass overwrite: true to replace)",
                    candidate.display()
                );
                tmp = e.file;
                number += 1;
                candidate = parent.join(format!(
                    "{}_{number}.pact",
                    dest.file_stem().unwrap().to_string_lossy()
                ));
            }
            Err(e) => bail!("Could not write {}: {}", candidate.display(), e.error),
        }
    }
    let dest = candidate;

    let status = if to_library {
        format!("Saved {} to Library", bundle.manifest.name)
    } else {
        format!("Exported {}", bundle.manifest.name)
    };
    Ok(json!({
        "saved": true,
        "saved_plugin": dest,
        "path": dest,
        "name": bundle.manifest.name,
        "category": bundle.manifest.category,
        "baked": bake_state,
        "collection": collection,
        "id": id,
        "status": status,
    }))
}
