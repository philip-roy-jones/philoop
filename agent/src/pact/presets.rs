//! Route PACT's portable operations through the song's existing edit history.
use super::*;
use pact::{
    library::PresetLibrary,
    presets::{PresetAction, PresetInfo},
};

fn preset_library(dir: Option<&Path>) -> Result<PresetLibrary> {
    if let Some(dir) = dir {
        return Ok(PresetLibrary::new(dir).with_fallback(dir));
    }
    let library = PresetLibrary::standard()?;
    Ok(match crate::home() {
        Ok(home) => library.with_fallback(home.join("Plugins")),
        Err(_) => library,
    })
}

fn override_dir(cmd: &Value) -> Option<&Path> {
    cmd["library_dir"].as_str().map(|dir| Path::new(dir.trim()))
}

pub fn preset_catalog(
    bundle: &PluginBundle,
    library_dir: Option<&Path>,
) -> Result<Vec<PresetEntry>> {
    preset_library(library_dir)?.catalog(bundle)
}

/// Translate the plugin editor's typed actions into the shared editor protocol.
pub fn preset_command(action: PresetAction) -> Value {
    match action {
        PresetAction::LoadId(id) => json!({"op":"load_preset","id":id}),
        PresetAction::Open(path) => json!({"op":"load_preset","path":path}),
        PresetAction::Save { info, path } => {
            let mut cmd = json!(info);
            cmd["op"] = json!("save_preset");
            if let Some(path) = path {
                cmd["path"] = json!(path);
            }
            cmd
        }
    }
}

pub(crate) fn list_presets(root: &Path, view: &Value, cmd: &Value) -> Result<Value> {
    let (_, _, spec) = resolve_target(&view["score"], cmd)?;
    let (full, pin) = pinned_bundle(root, view, spec)?;
    let bundle = pact::pinned_metadata(&full, pin)?;
    let mut catalog = catalog_response(&bundle, cmd)?;
    catalog["token"] = view["token"].clone();
    catalog["preset"] = spec["preset"].clone();
    Ok(catalog)
}

pub(crate) fn catalog_response(bundle: &PluginBundle, cmd: &Value) -> Result<Value> {
    validate_destination(cmd)?;
    let query = cmd
        .get("query")
        .map(|v| v.as_str().context("Expected a query string"))
        .transpose()?
        .unwrap_or_default();
    let mut entries = preset_catalog(bundle, override_dir(cmd))?;
    entries.retain(|e| e.matches(query));
    Ok(json!({
        "plugin_id":bundle.manifest.id, "plugin_version":bundle.manifest.version,
        "wasm_sha256":bundle.wasm_sha256, "presets":entries
    }))
}

pub(crate) fn save_preset(
    root: &Path,
    view: &Value,
    cmd: &Value,
    songs: &[&Path],
) -> Result<Value> {
    validate_destination(cmd)?;
    let (_, _, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let info: PresetInfo =
        serde_json::from_value(cmd.clone()).context("Invalid preset metadata")?;
    let preset = pact::capture_preset(
        &bundle,
        spec.get("state"),
        spec.get("params"),
        info.into_preset(),
    )?;
    let overwrite = cmd["overwrite"] == true;
    let path = cmd["path"].as_str().map(|path| Path::new(path.trim()));
    let saved =
        preset_library(override_dir(cmd))?.save(&bundle, preset, path, overwrite, |dest| {
            check_destination(dest, overwrite, songs)
        })?;
    Ok(json!({
        "token":view["token"],"id":saved.id,"name":saved.name,
        "path":saved.path,"saved_preset":saved.path,"saved":true,
        "status":format!("Saved preset {}",saved.name)
    }))
}

pub(crate) fn load_preset_edits(root: &Path, view: &Value, cmd: &Value) -> Result<Vec<Value>> {
    validate_destination(cmd)?;
    ensure!(
        cmd.get("path").is_some() ^ cmd.get("id").is_some(),
        "Choose a preset id or path"
    );
    let (collection, id, spec) = resolve_target(&view["score"], cmd)?;
    let bundle = load_verified_bundle(root, view, spec)?;
    let action = if let Some(path) = cmd["path"].as_str() {
        PresetAction::Open(PathBuf::from(path.trim()))
    } else {
        PresetAction::LoadId(field(cmd, "id")?.into())
    };
    let change = action.recall(
        pact::shared_engine()?,
        &preset_library(override_dir(cmd))?,
        &bundle,
    )?;
    Ok(sound_edits(
        collection,
        &id,
        spec,
        change.params,
        change.state,
        Some(json!(change.selection)),
    ))
}
