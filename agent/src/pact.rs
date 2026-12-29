use crate::{arrangement::key, field, hash, song_file};
use anyhow::{bail, ensure, Context, Result};
use philoop_engine::{
    oac,
    pact::{
        self, lang,
        spec::{FaceplateSpec, PluginBundle, PluginCategory, ThemeSpec, ViewSpec},
    },
};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

mod presets;
pub use pact::library::{read_preset, PresetEntry};
pub(crate) use presets::{catalog_response, list_presets, load_preset_edits, save_preset};
pub use presets::{preset_catalog, preset_command};

fn configure_bundle(
    bundle: &mut PluginBundle,
    raw_ui: Option<&Value>,
    raw_theme: Option<&Value>,
    presets: Option<&Value>,
) -> Result<()> {
    if let Some(raw) = presets {
        let bank = serde_json::from_value::<Vec<_>>(raw.clone()).context("Invalid pact_presets")?;
        bundle.presets.extend(bank);
    }
    if let Some(raw) = raw_theme.filter(|v| !v.is_null()) {
        let mut theme: ThemeSpec = serde_json::from_value(raw.clone())
            .context("Invalid modular OAC ThemeSpec (pact_theme)")?;
        if theme.id == "oac.default" {
            theme.id = format!("{}.theme", bundle.manifest.id);
        }
        if theme.name == "OAC Neutral Dark" {
            theme.name = bundle.manifest.name.clone();
        }
        theme
            .validate()
            .map_err(|e| anyhow::anyhow!("Invalid modular OAC ThemeSpec (pact_theme): {e}"))?;
        bundle.theme = theme;
    }
    if let Some(raw) = raw_ui.filter(|v| !v.is_null()) {
        let fp: FaceplateSpec = serde_json::from_value(raw.clone())
            .context("Invalid PACT monolithic faceplate (pact_ui)")?;
        fp.validate(&bundle.manifest)
            .map_err(|e| anyhow::anyhow!("Invalid PACT monolithic faceplate: {e}"))?;
        fp.merge_control_skins(&mut bundle.theme);
        bundle.ui = Some(fp);
    }
    bundle
        .theme
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid bundle theme: {e}"))?;
    Ok(())
}

/// Compile PACT DSP source with zero external toolchains.
/// Accepts optional `pact_ui` (monolithic `FaceplateSpec`) and `pact_theme`
/// (explicit modular OAC `ThemeSpec`) to embed inside the portable `.pact`
/// bundle. Returns `{ok: true, manifest, theme, has_monolithic_ui, wasm_bytes,
/// wasm_sha256, bundle}` on success or `{ok: false, diagnostics: [...]}` on
/// compiler errors so agents can self-correct in one pass.
pub fn compile_op(cmd: &Value) -> Result<Value> {
    let source = field(cmd, "source")?;
    match lang::compile(source) {
        Ok(mut out) => {
            configure_bundle(
                &mut out.bundle,
                cmd.get("pact_ui").or_else(|| cmd.get("ui")),
                cmd.get("pact_theme").or_else(|| cmd.get("theme")),
                cmd.get("pact_presets"),
            )?;
            let _ = pact::shared_engine()?.compile_bundle(&out.bundle)?;
            Ok(json!({
                "ok": true,
                "manifest": out.manifest,
                "theme": out.bundle.theme,
                "has_monolithic_ui": out.bundle.ui.is_some(),
                "wasm_bytes": out.wasm.len(),
                "wasm_sha256": out.bundle.wasm_sha256,
                "bundle": out.bundle,
            }))
        }
        Err(diag) => Ok(json!({
            "ok": false,
            "diagnostics": diag.diagnostics,
        })),
    }
}

pub struct StagedBundle {
    pub bundle: PluginBundle,
    pub copy: Option<tempfile::NamedTempFile>,
    pub rel_path: String,
    pub pin: String,
}

/// Compile inline `source` or load/verify `file`, optionally attach a bespoke
/// monolithic `pact_ui` faceplate and/or modular OAC `pact_theme`, serialize
/// the `.pact` bundle, and choose a deduplicated `Plugins/<slug>.pact` path.
pub fn stage_bundle(
    root: &Path,
    files: &Value,
    folders: &[&Path],
    source: Option<&str>,
    file: Option<&Path>,
    cmd: &Value,
) -> Result<StagedBundle> {
    ensure!(
        source.is_some() ^ file.is_some(),
        "Provide either pact_source or pact_file"
    );
    let mut bundle = if let Some(src) = source {
        match lang::compile(src) {
            Ok(out) => out.bundle,
            Err(diag) => {
                bail!("PACT compile failed:\n{diag}");
            }
        }
    } else {
        pact::load_bundle(file.unwrap())?
    };
    configure_bundle(
        &mut bundle,
        cmd.get("pact_ui"),
        cmd.get("pact_theme"),
        cmd.get("pact_presets"),
    )?;

    pact::shared_engine()?.compile_bundle(&bundle)?;

    let bytes = serde_json::to_vec(&bundle)?;
    ensure!(
        bytes.len() <= pact::MAX_BUNDLE_BYTES,
        "PACT bundle too large"
    );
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

    let (state, params) = inst.snapshot_sound(initial_state.or(bundle.default_state.as_ref()))?;
    let mut spec = json!({
        "op": "pact",
        "files": { "bundle": rel_path },
        "params": Value::Object(params),
    });
    if !state.is_null() {
        spec["state"] = state;
    }
    Ok(spec)
}

fn resolve_target<'a>(score: &'a Value, cmd: &Value) -> Result<(&'static str, String, &'a Value)> {
    ensure!(
        cmd.get("track").is_some() ^ cmd.get("effect").is_some(),
        "Specify either track or effect"
    );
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

fn pinned_bundle<'a>(root: &Path, view: &'a Value, spec: &Value) -> Result<(PathBuf, &'a str)> {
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
    Ok((full, expected))
}

pub(crate) fn pinned_manifest(
    root: &Path,
    view: &Value,
    spec: &Value,
) -> Result<pact::spec::Manifest> {
    let (full, expected) = pinned_bundle(root, view, spec)?;
    let bundle = pact::pinned_metadata(&full, expected)?;
    Ok(philoop_music::parameter::pact::with_defaults(
        bundle.manifest,
        bundle.default_state.as_ref(),
    ))
}

fn load_verified_bundle(root: &Path, view: &Value, spec: &Value) -> Result<PluginBundle> {
    let (full, expected) = pinned_bundle(root, view, spec)?;
    pact::load_pinned(&full, expected)
}

/// Inspect any PACT instrument (by its track) or effect in the open song OR
/// probe a local CLAP/VST3 plugin path, returning a unified OAC inspection
/// document.
pub fn inspect_op(root: Option<&Path>, view: Option<&Value>, cmd: &Value) -> Result<Value> {
    if let Some(raw_path) = cmd.get("plugin_path").and_then(Value::as_str) {
        let index = cmd.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let desc = philoop_engine::plugin::catalog::inspect_isolated(Path::new(raw_path), index)?;
        let manifest = oac::manifest_from_plugin(&desc);
        let auto_view = oac::auto_view(&manifest);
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
    let has_monolithic = bundle.ui.is_some();
    let (ui_mode, active_view) = match spec.get("view") {
        Some(obj @ Value::Object(_)) => ("agent_oac", obj.clone()),
        _ => (
            if has_monolithic {
                "monolithic"
            } else {
                "stock"
            },
            Value::Null,
        ),
    };
    let auto = oac::auto_view(&bundle.manifest);
    report["collection"] = json!(collection);
    report["id"] = json!(id);
    report["preset"] = spec["preset"].clone();
    report["factory_presets"] = json!(bundle.presets.len());
    report["has_monolithic_ui"] = json!(has_monolithic);
    report["ui_mode"] = json!(ui_mode);
    report["active_view"] = active_view;
    report["stock_ui"] = json!(ui_mode == "stock");
    report["auto_view"] = serde_json::to_value(&auto)?;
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

    let (next_state, next_params) = inst.snapshot_sound(
        new_state
            .or(spec.get("state"))
            .or(bundle.default_state.as_ref()),
    )?;

    Ok(sound_edits(
        collection,
        &id,
        spec,
        next_params,
        next_state,
        None,
    ))
}

fn sound_edits(
    collection: &str,
    id: &str,
    spec: &Value,
    params: serde_json::Map<String, Value>,
    state: Value,
    preset: Option<Value>,
) -> Vec<Value> {
    let mut edits = Vec::new();
    for (key, value) in [("params", Value::Object(params)), ("state", state)] {
        if value.is_null() && spec.get(key).is_some() {
            edits.push(json!({"path":[collection,id,key]}));
        } else if spec[key] != value {
            edits.push(json!({"path":[collection,id,key],"value":value}));
        }
    }
    if let Some(value) = preset.filter(|v| !edits.is_empty() || *v != spec["preset"]) {
        edits.push(json!({"path":[collection,id,"preset"],"value":value}));
    }
    edits
}

/// Run a semantic OAC/PACT tool and return `(tool_reply, updated_state, score_edits)`.
pub fn tool_edits(root: &Path, view: &Value, cmd: &Value) -> Result<(Value, Value, Vec<Value>)> {
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let tool = field(cmd, "tool")?;
    let args = cmd.get("arguments").cloned().unwrap_or_else(|| json!({}));
    ensure!(args.is_object(), "tool arguments must be a JSON object");
    let (reply, next_state, next_params) =
        pact::invoke_bundle_tool(&bundle, spec.get("state"), spec.get("params"), tool, &args)?;
    let edits = sound_edits(collection, &id, spec, next_params, next_state.clone(), None);
    Ok((reply, next_state, edits))
}

/// Manage an agent OAC dynamic View on a PACT instrument (by its track) or
/// effect:
/// - `clear: true`: clear any agent OAC View and return to the plugin's UI
///   (its monolithic faceplate if present, otherwise Philoop's Stock UI).
/// - `view`: validate and pin an agent-composed OAC `ViewSpec` micro-surface.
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
        let parsed: ViewSpec =
            serde_json::from_value(raw_view.clone()).context("Invalid OAC ViewSpec")?;
        oac::validate_view(&bundle.manifest, &parsed)?;
        return Ok(vec![
            json!({"path": [collection, id, "view"], "value": parsed}),
        ]);
    }
    bail!("Specify clear: true or view (OAC ViewSpec)")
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
    validate_destination(cmd)?;
    ensure!(
        cmd.get("bake_state").is_none_or(Value::is_boolean),
        "Expected boolean bake_state"
    );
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
        let (baked, params) =
            inst.snapshot_sound(spec.get("state").or(bundle.default_state.as_ref()))?;
        for p in bundle.manifest.params.iter_mut().filter(|p| !p.readonly) {
            if let Some(val) = params[&p.key].as_f64() {
                p.default = val.clamp(p.min, p.max);
            }
        }
        bundle.default_state = (!baked.is_null()).then_some(baked);
    }

    pact::shared_engine()?.compile_bundle(&bundle)?;

    let (dest, to_library) = destination(cmd, &bundle.manifest.name)?;
    let bytes = serde_json::to_vec(&bundle)?;
    ensure!(
        bytes.len() <= pact::MAX_BUNDLE_BYTES,
        "PACT bundle too large"
    );
    let dest = publish(dest, to_library, cmd["overwrite"] == true, &bytes, songs)?;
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

fn validate_destination(cmd: &Value) -> Result<()> {
    for key in ["path", "library_dir", "name"] {
        if let Some(value) = cmd.get(key) {
            ensure!(
                value.as_str().is_some_and(|s| !s.trim().is_empty()),
                "Expected nonblank {key}"
            );
        }
    }
    ensure!(
        cmd.get("path").is_none() || cmd.get("library_dir").is_none(),
        "Choose path or library_dir"
    );
    ensure!(
        cmd.get("overwrite").is_none_or(Value::is_boolean),
        "Expected boolean overwrite"
    );
    Ok(())
}

fn library(cmd: &Value) -> Result<PathBuf> {
    match cmd.get("library_dir") {
        Some(_) => Ok(PathBuf::from(field(cmd, "library_dir")?.trim())),
        None => Ok(crate::home()?.join("Plugins")),
    }
}

fn destination(cmd: &Value, name: &str) -> Result<(PathBuf, bool)> {
    if let Some(raw_path) = cmd["path"].as_str() {
        let mut dest = PathBuf::from(raw_path.trim());
        if !dest
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pact"))
        {
            let mut os = dest.into_os_string();
            os.push(".pact");
            dest = PathBuf::from(os);
        }
        Ok((dest, false))
    } else {
        let folder = library(cmd)?;
        let slug = key(name, "plugin", |_| false);
        Ok((folder.join(format!("{slug}.pact")), true))
    }
}

fn check_destination(dest: &Path, overwrite: bool, songs: &[&Path]) -> Result<()> {
    philoop_engine::batch::project::editable(dest)?;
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
    Ok(())
}

fn publish(
    dest: PathBuf,
    to_library: bool,
    overwrite: bool,
    bytes: &[u8],
    songs: &[&Path],
) -> Result<PathBuf> {
    check_destination(&dest, overwrite, songs)?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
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
                    "{}_{number}.{}",
                    dest.file_stem().unwrap().to_string_lossy(),
                    dest.extension().unwrap().to_string_lossy()
                ));
            }
            Err(e) => bail!("Could not write {}: {}", candidate.display(), e.error),
        }
    }
    Ok(candidate)
}
