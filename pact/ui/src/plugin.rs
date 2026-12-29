//! Complete control-thread editor for a plugin in a minimal embedding.
use crate::{
    render_faceplate_body, EditorSurface, PresetEditor, PresetEntry, PresetSession, ResolvedTheme,
};
use anyhow::Result;
use egui::{Context, Frame, RawInput, ScrollArea, Ui};
use oac_spec::ViewSpec;
use oac_ui::{SurfaceAction, SurfaceState};
use std::collections::BTreeMap;

/// Keep this alongside the plugin for the lifetime of its editor. The
/// embedding supplies an egui region and calls the processor between frames.
/// Hosts that need deferred changes can use PresetEditor::show directly.
pub struct PluginEditor<'a> {
    session: PresetSession<'a>,
    surface: EditorSurface,
    presets: PresetEditor,
    theme: ResolvedTheme,
    fallback: Option<ViewSpec>,
}

impl<'a> PluginEditor<'a> {
    pub fn new(session: PresetSession<'a>) -> Self {
        let bundle = session.bundle();
        Self {
            session,
            surface: EditorSurface::default(),
            presets: PresetEditor::default(),
            theme: ResolvedTheme::from_spec(bundle.theme.clone()),
            fallback: bundle
                .ui
                .is_none()
                .then(|| oac_spec::auto_view(&bundle.manifest)),
        }
    }

    pub fn session(&mut self) -> &mut PresetSession<'a> {
        &mut self.session
    }

    /// Route wheel gestures and typing to the editor before handling host input.
    pub fn route_input(&mut self, outer: &Context, input: &mut RawInput) {
        self.surface.route_input(outer, input);
    }

    /// Fill the remaining region with the plugin. Successful loads and saves
    /// return the selected entry. Failures are shown inside the editor.
    pub fn show(&mut self, ui: &mut Ui) -> Result<Option<PresetEntry>> {
        let bounds = ui.available_rect_before_wrap();
        ui.advance_cursor_after_rect(bounds);
        let mut change = None;
        self.surface.show(ui, bounds, |ui| {
            let was_open = self.presets.is_open();
            let result = self
                .presets
                .show_session(ui, &self.theme, &mut self.session)
                .and_then(|entry| {
                    change = entry;
                    if was_open || self.presets.is_open() {
                        if !self.presets.is_open() {
                            ui.ctx().request_repaint();
                        }
                        return Ok(());
                    }
                    Self::faceplate(ui, &self.theme, self.fallback.as_ref(), &mut self.session)
                });
            if let Err(error) = result {
                self.presets.report_error(format!("{error:#}"));
                ui.ctx().request_repaint();
            }
        });
        Ok(change)
    }

    fn faceplate(
        ui: &mut Ui,
        theme: &ResolvedTheme,
        fallback: Option<&ViewSpec>,
        session: &mut PresetSession<'_>,
    ) -> Result<()> {
        let bundle = session.bundle();
        let instance = session.instance();
        let mut params = BTreeMap::new();
        for param in &bundle.manifest.params {
            params.insert(param.key.clone(), instance.get_param(param.id)?);
        }
        let mut telemetry = BTreeMap::new();
        for meter in &bundle.manifest.telemetry {
            telemetry.insert(meter.key.clone(), instance.read_telemetry(meter.id)?);
        }
        let actions = Frame::NONE
            .fill(theme.background)
            .show(ui, |ui| {
                ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(spec) = &bundle.ui {
                            render_faceplate_body(
                                ui,
                                spec,
                                theme,
                                &bundle.manifest,
                                &params,
                                &telemetry,
                                "pact",
                                |_, _| {},
                                &mut |_, _, _| {},
                            )
                        } else {
                            let state = SurfaceState {
                                manifest: &bundle.manifest,
                                params: &params,
                                telemetry: &telemetry,
                                probe_prefix: "pact",
                            };
                            oac_ui::render_view(ui, fallback.unwrap(), &state, theme, None)
                        }
                    })
                    .inner
            })
            .inner;
        for action in actions {
            match action {
                SurfaceAction::SetParam { key, value, .. } => {
                    instance.set_param_by_key(&key, value)?
                }
                SurfaceAction::InvokeTool { tool, args } => {
                    instance.invoke_tool(&tool, &args)?;
                }
            }
        }
        Ok(())
    }
}
