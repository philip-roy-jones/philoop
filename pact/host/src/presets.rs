//! Plugin-side preset controller. Hosts can use a live session or resolve the
//! same actions to state for deferred, undoable changes on another thread.
use crate::{
    library::{PresetEntry, PresetLibrary},
    sound, PactEngine, PactInstance,
};
use anyhow::{bail, Result};
use pact_spec::{PluginBundle, Preset, PresetFile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSelection {
    pub id: String,
    pub name: String,
    pub source: String,
    pub modified: bool,
}

impl From<&PresetEntry> for PresetSelection {
    fn from(entry: &PresetEntry) -> Self {
        Self {
            id: entry.id.clone(),
            name: entry.name.clone(),
            source: entry.source.clone(),
            modified: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetInfo {
    pub name: String,
    #[serde(default)]
    pub bank: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl PresetInfo {
    /// The library assigns the persistent identity when publishing the file.
    pub fn into_preset(self) -> Preset {
        Preset {
            id: "snapshot".into(),
            name: self.name.trim().into(),
            bank: self.bank,
            author: self.author,
            description: self.description,
            tags: self.tags,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetAction {
    LoadId(String),
    Open(PathBuf),
    Save {
        info: PresetInfo,
        path: Option<PathBuf>,
    },
}

impl PresetAction {
    pub fn load(entry: &PresetEntry) -> Self {
        match &entry.path {
            Some(path) => Self::Open(path.clone()),
            None => Self::LoadId(entry.id.clone()),
        }
    }

    fn resolve(
        &self,
        library: &PresetLibrary,
        bundle: &PluginBundle,
    ) -> Result<(PresetEntry, Option<Preset>)> {
        match self {
            Self::LoadId(id) => library.resolve(bundle, id),
            Self::Open(path) => library.load_file(bundle, path),
            Self::Save { .. } => bail!("Expected a PACT preset to load"),
        }
    }

    /// Resolve a complete sound for a preview or a host's undo transaction.
    pub fn recall(
        &self,
        engine: &PactEngine,
        library: &PresetLibrary,
        bundle: &PluginBundle,
    ) -> Result<PresetChange> {
        let (entry, preset) = self.resolve(library, bundle)?;
        let (state, params) = sound::recall_preset(engine, bundle, preset.as_ref())?;
        Ok(PresetChange {
            selection: (&entry).into(),
            state,
            params,
        })
    }
}

pub struct PresetChange {
    pub selection: PresetSelection,
    pub state: Value,
    pub params: Map<String, Value>,
}

/// Cycle through the visible program order, including the initial sound.
pub fn step(entries: &[PresetEntry], current: &str, forward: bool) -> Option<PresetAction> {
    let count = entries.len();
    if count < 2 {
        return None;
    }
    let index = entries.iter().position(|e| e.id == current).unwrap_or(0);
    let offset = if forward { 1 } else { count - 1 };
    Some(PresetAction::load(&entries[(index + offset) % count]))
}

/// Complete plugin state. Restore never needs the original library or preset path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetSnapshot {
    pub selection: Option<PresetSelection>,
    pub sound: PresetFile,
}

/// One plugin instance with its own program selection and the shared PACT
/// library. Use the control thread for browsing, load, save and restoration.
/// Only the processor's process call belongs on the audio thread.
pub struct PresetSession<'a> {
    engine: &'a PactEngine,
    bundle: &'a PluginBundle,
    library: PresetLibrary,
    instance: PactInstance,
    sample_rate: f64,
    max_block: u32,
}

impl<'a> PresetSession<'a> {
    pub fn new(
        engine: &'a PactEngine,
        bundle: &'a PluginBundle,
        sample_rate: f64,
        max_block: u32,
    ) -> Result<Self> {
        Self::with_library(
            engine,
            bundle,
            PresetLibrary::standard()?,
            sample_rate,
            max_block,
        )
    }

    pub fn with_library(
        engine: &'a PactEngine,
        bundle: &'a PluginBundle,
        library: PresetLibrary,
        sample_rate: f64,
        max_block: u32,
    ) -> Result<Self> {
        let instance = sound::instantiate_preset(engine, bundle, None, sample_rate, max_block)?;
        Ok(Self {
            engine,
            bundle,
            library,
            instance,
            sample_rate,
            max_block,
        })
    }

    pub fn instance(&mut self) -> &mut PactInstance {
        &mut self.instance
    }

    pub fn bundle(&self) -> &'a PluginBundle {
        self.bundle
    }

    pub fn selection(&self) -> Option<&PresetSelection> {
        self.instance.preset_selection()
    }

    pub fn catalog(&self) -> Result<Vec<PresetEntry>> {
        self.library.catalog(self.bundle)
    }

    pub fn set_param(&mut self, key: &str, value: f64) -> Result<()> {
        self.instance.set_param_by_key(key, value)
    }

    /// A failed load leaves the old processor and selection intact. Saving
    /// publishes a copy without changing what is playing.
    pub fn perform(&mut self, action: PresetAction) -> Result<PresetEntry> {
        if let PresetAction::Save { info, path } = action {
            let sound = sound::capture_instance(&mut self.instance, info.into_preset())?;
            return self
                .library
                .save(self.bundle, sound, path.as_deref(), false, |_| Ok(()));
        }
        let (entry, preset) = action.resolve(&self.library, self.bundle)?;
        self.replace(preset.as_ref(), Some((&entry).into()))?;
        Ok(entry)
    }

    pub fn snapshot(&mut self) -> Result<PresetSnapshot> {
        let selection = self.selection().cloned();
        let info = PresetInfo {
            name: selection.as_ref().map_or("Default", |s| &s.name).into(),
            ..Default::default()
        };
        let preset = sound::capture_instance(&mut self.instance, info.into_preset())?;
        Ok(PresetSnapshot {
            selection,
            sound: PresetFile::new(self.bundle, preset),
        })
    }

    pub fn restore(&mut self, snapshot: &PresetSnapshot) -> Result<()> {
        snapshot
            .sound
            .validate(self.bundle)
            .map_err(anyhow::Error::msg)?;
        self.replace(Some(&snapshot.sound.preset), snapshot.selection.clone())
    }

    fn replace(
        &mut self,
        preset: Option<&Preset>,
        selection: Option<PresetSelection>,
    ) -> Result<()> {
        let mut next = sound::instantiate_preset(
            self.engine,
            self.bundle,
            preset,
            self.sample_rate,
            self.max_block,
        )?;
        next.preset_selection = selection;
        self.instance = next;
        Ok(())
    }
}
