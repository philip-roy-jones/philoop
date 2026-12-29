//! Portable egui editor for PACT. Each plugin window owns one PresetEditor.
//! Use show_session to drive a PACT session directly or show to route actions
//! through a host's project history.
mod dialogs;
mod faceplate;
mod header;
mod plugin;
mod surface;
pub use plugin::PluginEditor;
pub use surface::EditorSurface;

use anyhow::Result;
use dialogs::Prompt;
use egui::{Pos2, Ui};
pub use faceplate::render_faceplate_body;
pub use oac_ui::ResolvedTheme;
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
    /// Draw the plugin's branding and meter together with its preset controls.
    /// This header stays visible while the rest of the faceplate scrolls.
    pub fn show_header(
        &mut self,
        ui: &mut Ui,
        theme: &ResolvedTheme,
        header: Option<(&pact_host::spec::FaceplateHeader, &[f32])>,
        selection: Option<&PresetSelection>,
        host: &mut impl PresetHost,
    ) -> Result<Option<PresetAction>> {
        if self.prompt.is_none() {
            if let Some((title, meter)) = header {
                let spacing = ui.spacing().item_spacing.y;
                ui.spacing_mut().item_spacing.y = 0.;
                faceplate::render_title(ui, title, meter, theme);
                ui.spacing_mut().item_spacing.y = spacing;
            }
        }
        self.show(ui, theme, selection, host)
    }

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

    /// Paint the themed preset controls at the top of a plugin's UI and
    /// return an action for the host to apply. Each instance needs a distinct
    /// egui ID scope. The plugin's faceplate or custom view can follow below.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        theme: &ResolvedTheme,
        selection: Option<&PresetSelection>,
        host: &mut impl PresetHost,
    ) -> Result<Option<PresetAction>> {
        let active = selection.map_or("", |s| s.id.as_str());
        if let Some(mut prompt) = self.prompt.take() {
            if let Prompt::Browse(browser) = &mut prompt {
                browser.set_entries(self.catalog(host)?);
            }
            let (action, dismissed) = prompt.show(ui, theme, host, active);
            if matches!(action, Some(PresetAction::Save { .. })) {
                self.invalidate();
            }
            if !dismissed && action.is_none() {
                self.prompt = Some(prompt);
            }
            return Ok(action);
        }
        let pressed = header::show(ui, theme, selection, host);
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
        theme: &ResolvedTheme,
        session: &mut PresetSession<'_>,
    ) -> Result<Option<PresetEntry>> {
        let selection = session.selection().cloned();
        let bundle = session.bundle();
        let header = bundle
            .ui
            .as_ref()
            .and_then(|ui| ui.header.as_ref())
            .filter(|_| !self.is_open());
        let meter = header
            .and_then(|h| h.meter.as_deref())
            .and_then(|key| bundle.manifest.telemetry.iter().find(|m| m.key == key))
            .map(|m| session.instance().read_telemetry(m.id))
            .transpose()?
            .unwrap_or_default();
        self.show_header(
            ui,
            theme,
            header.map(|h| (h, meter.as_slice())),
            selection.as_ref(),
            session,
        )?
        .map(|action| session.perform(action))
        .transpose()
    }
}

#[cfg(test)]
mod tests;
