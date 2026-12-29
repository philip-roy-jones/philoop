//! Portable preset discovery, selection and storage. These control-thread
//! operations never instantiate a processor or execute plugin code.
use anyhow::{bail, ensure, Context, Result};
use pact_spec::{PluginBundle, Preset, PresetFile, MAX_PRESET_BYTES};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const EXTENSION: &str = "pactpreset";

/// Lightweight browser metadata. IDs are scoped to the current plugin.
#[derive(Debug, Clone, Serialize)]
pub struct PresetEntry {
    pub id: String,
    pub name: String,
    pub source: String,
    pub bank: String,
    pub author: String,
    pub description: String,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    search: String,
}

impl PresetEntry {
    pub fn new(preset: &Preset, path: Option<PathBuf>) -> Self {
        let source = if path.is_some() { "user" } else { "factory" };
        let id = format!("{source}:{}", preset.id);
        let search = [
            &id,
            &preset.name,
            &preset.bank,
            &preset.author,
            &preset.description,
        ]
        .into_iter()
        .chain(&preset.tags)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
        Self {
            id,
            search,
            name: preset.name.clone(),
            source: source.into(),
            bank: preset.bank.clone(),
            author: preset.author.clone(),
            description: preset.description.clone(),
            tags: preset.tags.clone(),
            path,
        }
    }

    pub fn initial() -> Self {
        Self {
            id: "default".into(),
            name: "Default".into(),
            source: "default".into(),
            search: "default".into(),
            bank: String::new(),
            author: String::new(),
            description: String::new(),
            tags: vec![],
            path: None,
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        query.trim().is_empty()
            || query
                .to_lowercase()
                .split_whitespace()
                .all(|word| self.search.contains(word))
    }
}

fn preset_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(EXTENSION))
}

/// Read a standalone preset for this core without running any plugin code.
pub fn read_preset(path: &Path, bundle: &PluginBundle) -> Result<Preset> {
    ensure!(preset_path(path), "Expected a .pactpreset file");
    let metadata = path.symlink_metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_PRESET_BYTES as u64,
        "Expected a regular PACT preset file of at most {MAX_PRESET_BYTES} bytes"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_PRESET_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_PRESET_BYTES, "PACT preset is too large");
    let file: PresetFile = serde_json::from_slice(&bytes).context("Invalid PACT preset JSON")?;
    file.validate(bundle).map_err(anyhow::Error::msg)?;
    Ok(file.preset)
}

fn env_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Restrict the only bundle-derived path component to a lowercase SHA-256 digest.
fn core_dir(root: &Path, bundle: &PluginBundle) -> Result<PathBuf> {
    let hash = &bundle.wasm_sha256;
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "Invalid PACT core digest"
    );
    let dir = root.join(hash);
    match dir.symlink_metadata() {
        Ok(meta) => ensure!(
            meta.is_dir(),
            "Expected a PACT preset directory at {}",
            dir.display()
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(dir)
}

fn slug(name: &str) -> String {
    let mut result = String::new();
    for c in name.chars() {
        if result.len() >= 80 {
            break;
        }
        if c.is_alphanumeric() {
            result.extend(c.to_lowercase());
        } else if !result.is_empty() && !result.ends_with('-') {
            result.push('-');
        }
    }
    let stem = result.trim_end_matches('-');
    if stem.is_empty() {
        "preset".into()
    } else if matches!(stem, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].into_iter().any(|s| {
            stem.strip_prefix(s)
                .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
        })
    {
        format!("preset-{stem}")
    } else {
        stem.into()
    }
}

/// A writable PACT preset root, optionally augmented by older plugin libraries.
#[derive(Clone, Debug)]
pub struct PresetLibrary {
    root: PathBuf,
    fallbacks: Vec<PathBuf>,
}

impl PresetLibrary {
    /// PACT_PRESET_HOME overrides the shared per-user location on all platforms.
    pub fn standard() -> Result<Self> {
        if let Some(path) = env_dir("PACT_PRESET_HOME") {
            return Ok(Self::new(path));
        }
        #[cfg(windows)]
        let root = env_dir("LOCALAPPDATA")
            .or_else(|| env_dir("USERPROFILE").map(|p| p.join("AppData/Local")))
            .context("Missing LOCALAPPDATA or USERPROFILE")?
            .join("PACT/Presets");
        #[cfg(target_os = "macos")]
        let root = env_dir("HOME")
            .context("Missing HOME")?
            .join("Library/Application Support/PACT/Presets");
        #[cfg(not(any(windows, target_os = "macos")))]
        let root = env_dir("XDG_DATA_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| env_dir("HOME").map(|p| p.join(".local/share")))
            .context("Missing XDG_DATA_HOME or HOME")?
            .join("pact/presets");
        Ok(Self::new(root))
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            fallbacks: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Discover loose files and `Presets/<core digest>` in a legacy plugin
    /// folder. Earlier roots have priority when files share a preset ID.
    pub fn with_fallback(mut self, root: impl Into<PathBuf>) -> Self {
        self.fallbacks.push(root.into());
        self
    }

    fn user_presets<'a>(
        &self,
        bundle: &'a PluginBundle,
    ) -> Result<impl Iterator<Item = (PathBuf, Preset)> + 'a> {
        let mut dirs = vec![core_dir(&self.root, bundle)?, self.root.clone()];
        for old in &self.fallbacks {
            dirs.push(core_dir(&old.join("Presets"), bundle)?);
            dirs.push(old.clone());
        }
        let mut paths = Vec::new();
        for dir in dirs {
            let files = match fs::read_dir(&dir) {
                Ok(files) => files,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e).with_context(|| format!("Reading {}", dir.display())),
            };
            let start = paths.len();
            paths.extend(files.flatten().map(|e| e.path()).filter(|p| preset_path(p)));
            paths[start..].sort();
        }
        Ok(paths
            .into_iter()
            .filter_map(move |path| read_preset(&path, bundle).ok().map(|p| (path, p))))
    }

    /// Bundle order is program order. User sounds follow in bank and name order.
    pub fn catalog(&self, bundle: &PluginBundle) -> Result<Vec<PresetEntry>> {
        let mut entries = vec![PresetEntry::initial()];
        entries.extend(bundle.presets.iter().map(|p| PresetEntry::new(p, None)));
        let mut user = BTreeMap::new();
        for (path, preset) in self.user_presets(bundle)? {
            user.entry(preset.id.clone())
                .or_insert_with(|| PresetEntry::new(&preset, Some(path)));
        }
        let first = entries.len();
        entries.extend(user.into_values());
        entries[first..].sort_by_cached_key(|e| (e.bank.to_lowercase(), e.name.to_lowercase()));
        Ok(entries)
    }

    /// None means the plugin's starting sound.
    pub fn resolve(
        &self,
        bundle: &PluginBundle,
        id: &str,
    ) -> Result<(PresetEntry, Option<Preset>)> {
        if id == "default" {
            return Ok((PresetEntry::initial(), None));
        }
        if let Some(factory) = id.strip_prefix("factory:") {
            let preset = bundle
                .presets
                .iter()
                .find(|p| p.id == factory)
                .with_context(|| format!("Unknown factory preset {factory}"))?;
            preset
                .validate(&bundle.manifest)
                .map_err(anyhow::Error::msg)?;
            return Ok((PresetEntry::new(preset, None), Some(preset.clone())));
        }
        let user = id
            .strip_prefix("user:")
            .context("Expected default, factory:<id> or user:<id>")?;
        let (path, preset) = self
            .user_presets(bundle)?
            .find(|(_, p)| p.id == user)
            .with_context(|| format!("Missing or incompatible preset {id}"))?;
        Ok((PresetEntry::new(&preset, Some(path)), Some(preset)))
    }

    pub fn load_file(
        &self,
        bundle: &PluginBundle,
        path: &Path,
    ) -> Result<(PresetEntry, Option<Preset>)> {
        let preset = read_preset(path, bundle)?;
        Ok((
            PresetEntry::new(&preset, Some(path.to_owned())),
            Some(preset),
        ))
    }

    /// New saves receive a fresh ID. Replacing an existing sound requires a
    /// compatible preset and retains its ID. Check the destination before writes.
    pub fn save(
        &self,
        bundle: &PluginBundle,
        mut preset: Preset,
        path: Option<&Path>,
        overwrite: bool,
        check: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PresetEntry> {
        bundle.decode_wasm().map_err(anyhow::Error::msg)?;
        let dest = if let Some(path) = path {
            ensure!(path.file_name().is_some(), "Expected a preset file name");
            let mut dest = path.to_owned();
            if !preset_path(path) {
                dest.as_mut_os_string().push(format!(".{EXTENSION}"));
            }
            dest
        } else {
            core_dir(&self.root, bundle)?.join(format!("{}.{EXTENSION}", slug(&preset.name)))
        };
        check(&dest)?;
        let replace = overwrite && dest.try_exists()?;
        preset.id = if replace {
            read_preset(&dest, bundle)
                .with_context(|| format!("Cannot replace {}", dest.display()))?
                .id
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let file = PresetFile::new(bundle, preset);
        file.validate(bundle).map_err(anyhow::Error::msg)?;
        let bytes = serde_json::to_vec(&file)?;
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        let mut candidate = dest.clone();
        let mut number = 1u64;
        loop {
            let result = if replace {
                tmp.persist(&candidate)
            } else {
                tmp.persist_noclobber(&candidate)
            };
            match result {
                Ok(_) => return Ok(PresetEntry::new(&file.preset, Some(candidate))),
                Err(e)
                    if e.error.kind() == ErrorKind::AlreadyExists
                        && !overwrite
                        && path.is_none() =>
                {
                    tmp = e.file;
                    number += 1;
                    candidate = parent.join(format!(
                        "{}_{number}.{EXTENSION}",
                        dest.file_stem().unwrap().to_string_lossy()
                    ));
                }
                Err(e) => bail!("Could not write {}: {}", candidate.display(), e.error),
            }
        }
    }
}
