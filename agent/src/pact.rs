use crate::{arrangement::key, field, hash, song_file};
use anyhow::{bail, ensure, Context, Result};
use philoop_engine::{
    pact::{
        self,
        spec::{
            AgentView, PluginBundle, PluginCategory, WebEditor, MAX_EDITOR_BYTES, MAX_EDITOR_FILES,
            MAX_EDITOR_PATH,
        },
    },
    plugin_ui::manifest_from_plugin,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

mod presets;
pub use pact::library::{read_preset, PresetEntry};
pub(crate) use presets::{catalog_response, list_presets, load_preset_edits, save_preset};
pub use presets::{preset_catalog, preset_command};

fn editor_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(!meta.is_symlink(), "Links are not allowed in a PACT editor");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // EXTERNAL: Windows directory junctions are reparse points, but need not be symlinks.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse points are not allowed in a PACT editor"
        );
    }
    Ok(meta)
}

fn pack_editor(root: &Path) -> Result<WebEditor> {
    ensure!(
        root.is_absolute() && !root.components().any(|c| c == Component::ParentDir),
        "Expected an absolute editor_dir path without '..'"
    );
    ensure!(
        editor_metadata(root)?.is_dir(),
        "Expected editor_dir to be a directory"
    );
    let root = root.canonicalize()?;
    let mut dirs = vec![(root.clone(), String::new())];
    let mut files = BTreeMap::new();
    let mut remaining = MAX_EDITOR_BYTES;
    let mut directory_count = 0;
    while let Some((dir, prefix)) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().context("Expected a UTF-8 editor filename")?;
            let key = format!("{prefix}{name}");
            ensure!(key.len() <= MAX_EDITOR_PATH, "Editor path is too long");
            let path = entry.path();
            let meta = editor_metadata(&path)?;
            ensure!(
                path.canonicalize()?.starts_with(&root),
                "Editor path escapes editor_dir"
            );
            if meta.is_dir() {
                directory_count += 1;
                ensure!(
                    directory_count <= MAX_EDITOR_FILES,
                    "Too many editor directories"
                );
                dirs.push((path, format!("{key}/")));
                continue;
            }
            ensure!(meta.is_file(), "Expected regular editor file {key}");
            ensure!(files.len() < MAX_EDITOR_FILES, "Too many editor files");
            ensure!(
                meta.len() <= remaining as u64,
                "Editor exceeds {MAX_EDITOR_BYTES} bytes"
            );
            let mut bytes = Vec::new();
            fs::File::open(path)?
                .take(remaining as u64 + 1)
                .read_to_end(&mut bytes)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .context("Editor exceeds size limit")?;
            files.insert(key, bytes);
        }
    }
    WebEditor::from_files(files).map_err(anyhow::Error::msg)
}

pub(crate) const PACK_FIELDS: &[&str] = &["wasm_file", "out", "editor_dir", "pact_presets"];

fn append_presets(bundle: &mut PluginBundle, presets: Option<&Value>) -> Result<()> {
    if let Some(raw) = presets {
        let bank = serde_json::from_value::<Vec<_>>(raw.clone()).context("Invalid pact_presets")?;
        bundle.presets.extend(bank);
        pact::shared_engine()?.compile_bundle(bundle)?;
    }
    Ok(())
}

fn bundle_bytes(bundle: &PluginBundle) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(bundle)?;
    ensure!(
        bytes.len() <= pact::MAX_BUNDLE_BYTES,
        "PACT bundle exceeds {} byte limit",
        pact::MAX_BUNDLE_BYTES
    );
    Ok(bytes)
}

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
    if cmd.get("editor_dir").is_some() {
        bundle.editor = Some(
            pack_editor(Path::new(field(cmd, "editor_dir")?)).context("Invalid PACT editor_dir")?,
        );
    }

    append_presets(&mut bundle, cmd.get("pact_presets"))?;
    let bytes = bundle_bytes(&bundle)?;
    if let Some(dest) = out {
        crate::fresh(dest, &bytes)
            .with_context(|| format!("Could not create a new bundle at {}", dest.display()))?;
    }
    Ok(json!({
        "ok": true,
        "path": out,
        "manifest": bundle.manifest,
        "has_editor": bundle.editor.is_some(),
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
    presets: Option<&Value>,
) -> Result<StagedBundle> {
    let mut bundle = pact::load_bundle(file)?;
    append_presets(&mut bundle, presets)?;

    let bytes = bundle_bytes(&bundle)?;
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
    let track = cmd.get("track").map(|_| field(cmd, "track")).transpose()?;
    let effect = cmd
        .get("effect")
        .map(|_| field(cmd, "effect"))
        .transpose()?;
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

/// Inspect a PACT instance in the song or probe a local CLAP/VST3 plugin.
pub fn inspect_op(root: Option<&Path>, view: Option<&Value>, cmd: &Value) -> Result<Value> {
    if let Some(raw_path) = cmd.get("plugin_path").and_then(Value::as_str) {
        let index = cmd.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let desc = philoop_engine::plugin::catalog::inspect_isolated(Path::new(raw_path), index)?;
        let manifest = manifest_from_plugin(&desc);
        return Ok(json!({
            "format": desc.format.as_str(),
            "redistributable": false,
            "manifest": manifest,
            "native": desc.to_probe_json(),
        }));
    }

    let root = root.context("Open a workspace first")?;
    let view = view.context("Open a workspace first")?;
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let mut report = pact::inspect_bundle(&bundle, spec.get("state"), spec.get("params"))?;
    report["collection"] = json!(collection);
    report["id"] = json!(id);
    report["preset"] = spec["preset"].clone();
    report["factory_presets"] = json!(bundle.presets.len());
    report["active_view"] = json!(spec
        .get("view")
        .and_then(|raw| agent_view(&bundle, raw).ok()));
    Ok(report)
}

fn agent_view(bundle: &PluginBundle, raw: &Value) -> Result<AgentView> {
    ensure!(bundle.editor.is_some(), "This plugin has no editor.");
    AgentView::parse(raw, &bundle.manifest)
        .map_err(anyhow::Error::msg)
        .context("Invalid agent view")
}

/// Change only this instrument or effect instance's presentation.
pub fn view_edits(root: &Path, view: &Value, cmd: &Value) -> Result<Vec<Value>> {
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let mut edit = json!({"path":[collection, id, "view"]});
    match (cmd.get("view"), cmd.get("clear")) {
        (Some(raw), None) => edit["value"] = json!(agent_view(&bundle, raw)?),
        (None, Some(Value::Bool(true))) => {
            ensure!(bundle.editor.is_some(), "This plugin has no editor.");
        }
        _ => bail!("Specify either view or clear:true"),
    }
    if spec.get("view") == edit.get("value") {
        return Ok(vec![]);
    }
    Ok(vec![edit])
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

/// Run a PACT tool and return `(tool_reply, updated_state, score_edits)`.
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

    if let Some(raw_name) = cmd.get("name").and_then(Value::as_str) {
        let trimmed = raw_name.trim();
        ensure!(!trimmed.is_empty(), "Plugin name cannot be empty");
        bundle.manifest.name = trimmed.to_owned();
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
    let bytes = bundle_bytes(&bundle)?;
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
