//! Portable egui preset controls for PACT. Each plugin window owns one PresetEditor.
//! Use show_session to drive a PACT session directly or show to route actions
//! through a host's project history.
mod dialogs;
mod header;
mod plugin;
mod surface;
pub use plugin::PluginEditor;
pub use surface::EditorSurface;

use anyhow::Result;
use dialogs::Prompt;
use egui::{Pos2, Ui};
pub use pact_host::{
    library::PresetEntry,
    presets::{PresetAction, PresetInfo, PresetSelection, PresetSession},
};
use std::{path::PathBuf, sync::Arc};

/// A picker can return immediately or send its result later. Closing the
/// originating preset view drops the receiver and discards late selections.
pub enum PresetFileChoice {
    Ready(Option<PathBuf>),
    Pending(std::sync::mpsc::Receiver<Option<PathBuf>>),
}

impl PresetFileChoice {
    /// Run a blocking picker on a worker. Hosts with native event callbacks
    /// can supply a Pending receiver directly.
    pub fn spawn(pick: impl FnOnce() -> Option<PathBuf> + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("PACT preset picker".into())
            .spawn(move || {
                let _ = tx.send(pick());
            });
        Self::Pending(rx)
    }
}

/// Optional native pickers. A cancelled choice leaves the current form open.
pub trait PresetFiles {
    #[cfg(not(feature = "native-files"))]
    fn open(&mut self) -> PresetFileChoice;
    #[cfg(not(feature = "native-files"))]
    fn export(&mut self, name: &str) -> PresetFileChoice;

    #[cfg(feature = "native-files")]
    fn open(&mut self) -> PresetFileChoice {
        PresetFileChoice::spawn(|| {
            rfd::FileDialog::new()
                .set_title("Open PACT preset")
                .add_filter("PACT presets", &["pactpreset"])
                .pick_file()
        })
    }

    #[cfg(feature = "native-files")]
    fn export(&mut self, name: &str) -> PresetFileChoice {
        let name = name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "-");
        PresetFileChoice::spawn(move || {
            rfd::FileDialog::new()
                .set_title("Export PACT preset")
                .add_filter("PACT presets", &["pactpreset"])
                .set_file_name(format!("{name}.pactpreset"))
                .save_file()
        })
    }
}

/// Provides the available sounds and, optionally, platform integration.
/// Catalogs are requested on first use, on browser open, and after invalidation.
pub trait PresetHost {
    fn catalog(&mut self) -> Result<Vec<PresetEntry>>;

    fn files(&mut self) -> Option<&mut dyn PresetFiles> {
        None
    }

    fn probe(&mut self, _control: &str, _center: Pos2) {}
}

#[cfg(feature = "native-files")]
impl PresetFiles for PresetSession<'_> {}

impl PresetHost for PresetSession<'_> {
    #[cfg(feature = "native-files")]
    fn files(&mut self) -> Option<&mut dyn PresetFiles> {
        Some(self)
    }

    fn catalog(&mut self) -> Result<Vec<PresetEntry>> {
        PresetSession::catalog(self)
    }
}

#[derive(Default)]
pub struct PresetEditor {
    entries: Option<Arc<[PresetEntry]>>,
    prompt: Option<Prompt>,
}

impl PresetEditor {
    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    /// Report a failure in the originating editor, including errors returned
    /// by hosts that process preset requests asynchronously.
    pub fn report_error(&mut self, message: String) {
        self.invalidate();
        self.prompt = Some(Prompt::Problem(message));
    }

    pub fn invalidate(&mut self) {
        self.entries = None;
    }

    fn catalog(&mut self, host: &mut impl PresetHost) -> Result<Arc<[PresetEntry]>> {
        if let Some(entries) = &self.entries {
            return Ok(entries.clone());
        }
        let entries: Arc<[PresetEntry]> = host.catalog()?.into();
        self.entries = Some(entries.clone());
        Ok(entries)
    }

    /// Draw preset controls and return an action for the host to apply.
    /// Each instance needs a distinct egui ID scope.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        selection: Option<&PresetSelection>,
        host: &mut impl PresetHost,
    ) -> Result<Option<PresetAction>> {
        let active = selection.map_or("", |s| s.id.as_str());
        if let Some(mut prompt) = self.prompt.take() {
            if let Prompt::Browse(browser) = &mut prompt {
                browser.set_entries(self.catalog(host)?);
            }
            let (action, dismissed) = prompt.show(ui, host, active);
            if matches!(action, Some(PresetAction::Save { .. })) {
                self.invalidate();
            }
            if !dismissed && action.is_none() {
                self.prompt = Some(prompt);
            }
            return Ok(action);
        }
        let pressed = header::show(ui, selection, host);
        match pressed {
            Some(header::Button::Reset) => return Ok(Some(PresetAction::LoadId("default".into()))),
            Some(header::Button::Save) => self.prompt = Some(Prompt::save()),
            Some(header::Button::Browse) => {
                self.invalidate();
                self.prompt = Some(Prompt::browse());
            }
            Some(header::Button::Next | header::Button::Previous) => {
                let entries = self.catalog(host)?;
                if entries.len() > 1 {
                    let forward = matches!(pressed, Some(header::Button::Next));
                    return Ok(pact_host::presets::step(&entries, active, forward));
                }
                self.prompt = Some(Prompt::browse());
            }
            None => {}
        }
        if self.is_open() {
            ui.ctx().request_repaint();
        }
        Ok(None)
    }

    /// Apply user gestures directly to a running PACT session.
    pub fn show_session(
        &mut self,
        ui: &mut Ui,
        session: &mut PresetSession<'_>,
    ) -> Result<Option<PresetEntry>> {
        let selection = session.selection().cloned();
        self.show(ui, selection.as_ref(), session)?
            .map(|action| session.perform(action))
            .transpose()
    }
}

mod palette {
    use egui::Color32;

    pub const BACKGROUND: Color32 = Color32::from_rgb(0x27, 0x2d, 0x31);
    pub const PANEL: Color32 = Color32::from_rgb(0x34, 0x3c, 0x42);
    pub const SCREEN: Color32 = Color32::from_rgb(0x19, 0x1e, 0x21);
    pub const BORDER: Color32 = Color32::from_rgb(0x50, 0x5b, 0x61);
    pub const MUTED: Color32 = Color32::from_rgb(0x99, 0xa3, 0xa9);
    pub const TEXT: Color32 = Color32::from_rgb(0xdd, 0xe3, 0xe6);
    pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0xc3, 0x76);
    pub const MODIFIED: Color32 = Color32::from_rgb(0x8d, 0xff, 0x7d);
    pub const WARN: Color32 = Color32::from_rgb(0xff, 0x97, 0x79);
}

#[cfg(test)]
mod tests;
