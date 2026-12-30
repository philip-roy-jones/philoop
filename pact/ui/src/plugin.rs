//! Standalone preset controls for hosts using a PACT session directly.
use crate::{EditorSurface, PresetEditor, PresetEntry, PresetSession};
use anyhow::Result;
use egui::{Context, RawInput, Ui};

/// Each session has an isolated preset editor. A plugin's WebView runs
/// separately. Hosts with their own edit history can use PresetEditor::show.
pub struct PluginEditor<'a> {
    session: PresetSession<'a>,
    surface: EditorSurface,
    presets: PresetEditor,
}

impl<'a> PluginEditor<'a> {
    pub fn new(session: PresetSession<'a>) -> Self {
        Self {
            session,
            surface: EditorSurface::default(),
            presets: PresetEditor::default(),
        }
    }

    pub fn session(&mut self) -> &mut PresetSession<'a> {
        &mut self.session
    }

    /// Route wheel gestures and typing to the editor before handling host input.
    pub fn route_input(&mut self, outer: &Context, input: &mut RawInput) {
        self.surface.route_input(outer, input);
    }

    /// Reserve the remaining region for the header and any open preset form.
    /// Successful actions return the entry. Failures appear inside the editor.
    pub fn show(&mut self, ui: &mut Ui) -> Result<Option<PresetEntry>> {
        let bounds = ui.available_rect_before_wrap();
        ui.advance_cursor_after_rect(bounds);
        let mut change = None;
        self.surface.show(ui, bounds, |ui| {
            let was_open = self.presets.is_open();
            match self.presets.show_session(ui, &mut self.session) {
                Ok(entry) => change = entry,
                Err(error) => {
                    self.presets.report_error(format!("{error:#}"));
                    ui.ctx().request_repaint();
                }
            }
            if was_open != self.presets.is_open() || change.is_some() {
                ui.ctx().request_repaint();
            }
        });
        Ok(change)
    }
}
