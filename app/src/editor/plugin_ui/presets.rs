use super::*;
use pact_ui::{PresetAction, PresetEntry, PresetFiles, PresetHost};

struct Desktop<'a> {
    root: &'a Path,
    spec: &'a Value,
    library: Option<&'a Path>,
    id: &'a str,
    pages: &'a mut crate::pages::Editor,
    #[cfg(test)]
    probes: &'a mut crate::tests::Probes,
}

impl Desktop<'_> {
    fn bundle(&self) -> anyhow::Result<PluginBundle> {
        let path = self
            .root
            .join(self.spec["files"]["bundle"].as_str().unwrap_or_default());
        pact::pinned_metadata(&path, self.spec["bundle_pin"].as_str().unwrap_or_default())
    }
}

impl PresetHost for Desktop<'_> {
    fn catalog(&mut self) -> anyhow::Result<Vec<PresetEntry>> {
        philoop::pact::preset_catalog(&self.bundle()?, self.library)
    }

    fn files(&mut self) -> Option<&mut dyn PresetFiles> {
        Some(self)
    }

    fn probe(&mut self, key: &str, center: Pos2) {
        let probe = match key {
            "prev" | "next" | "browse" | "save" | "reset" | "close" => {
                format!("preset-{key}-{}", self.id)
            }
            _ => format!("preset-{key}"),
        };
        self.pages.probe(&probe, center);
    }
}

impl PresetFiles for Desktop<'_> {
    #[cfg(test)]
    fn open(&mut self) -> pact_ui::PresetFileChoice {
        pact_ui::PresetFileChoice::Ready(self.probes.open_path.take())
    }

    #[cfg(test)]
    fn export(&mut self, _: &str) -> pact_ui::PresetFileChoice {
        pact_ui::PresetFileChoice::Ready(self.probes.save_path.take())
    }
}

impl Studio {
    pub(crate) fn plugin_problem(&mut self, win: &Win, message: String) {
        if let Some(editor) = self
            .editor
            .plugins
            .preset_panels
            .get_mut(win)
            .filter(|_| self.editor.windows.is_visible(win))
        {
            editor.presets.report_error(message);
        } else {
            self.status = message;
        }
        self.ctx.request_repaint();
    }

    pub(in crate::editor) fn retain_plugin_editors(&mut self) {
        let windows = &self.editor.windows;
        let pages = self.song.as_ref().and_then(|s| s.pages.as_ref());
        self.editor.plugins.preset_panels.retain(|win, editor| {
            windows.is_visible(win)
                && pages.is_some_and(|d| {
                    let spec = match win {
                        Win::MidiClip
                        | Win::AudioClip(_)
                        | Win::AutomationClip(_)
                        | Win::Routing => return false,
                        Win::Instrument(id) => &d.score["instruments"][id],
                        Win::Effect(id) => &d.score["effects"][id],
                    };
                    spec["op"] == "pact" && spec["bundle_pin"] == editor.pin
                })
        });
    }

    pub(crate) fn refresh_presets(&mut self) {
        for editor in self.editor.plugins.preset_panels.values_mut() {
            editor.presets.invalidate();
        }
    }

    pub(super) fn plugin_header(
        &mut self,
        ui: &mut Ui,
        target: Target<'_>,
        spec: &Value,
        root: &Path,
        mut body: Rect,
    ) -> Option<Rect> {
        #[cfg(test)]
        let override_dir = self.plugin_library_dir();
        #[cfg(not(test))]
        let override_dir: Option<PathBuf> = None;
        let mut desktop = Desktop {
            root,
            spec,
            library: override_dir.as_deref(),
            id: target.id(),
            pages: &mut self.pages,
            #[cfg(test)]
            probes: &mut self.probes,
        };
        let selection = spec
            .get("preset")
            .and_then(|p| serde_json::from_value(p.clone()).ok());
        let editor = &mut self
            .editor
            .plugins
            .preset_panels
            .get_mut(&target.window())
            .expect("mounted plugin editor")
            .presets;
        let mut panel = ui.new_child(
            UiBuilder::new()
                .id_salt(("presets", target.window()))
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        panel.set_clip_rect(ui.clip_rect().intersect(body));
        let was_open = editor.is_open();
        let result = editor.show(&mut panel, selection.as_ref(), &mut desktop);
        body.set_top(panel.min_rect().bottom());
        let body = (!was_open && !editor.is_open()).then_some(body);
        let action = match result {
            Ok(Some(action)) => action,
            Ok(None) => return body,
            Err(error) => {
                editor.report_error(format!("Cannot list presets. {error:#}"));
                return body;
            }
        };
        if let PresetAction::Open(path) = &action {
            if let Err(error) = desktop
                .bundle()
                .and_then(|bundle| philoop::pact::read_preset(path, &bundle))
            {
                editor.report_error(format!("Cannot open preset. {error:#}"));
                return body;
            }
        }
        let save = matches!(action, PresetAction::Save { .. });
        let mut cmd = philoop::pact::preset_command(action);
        cmd[target.cmd_field()] = json!(target.id());
        if cmd.get("path").is_none() {
            if let Some(dir) = override_dir {
                cmd["library_dir"] = json!(dir);
            }
        }
        if save {
            self.send(cmd);
        } else if !self.edit(cmd) {
            self.plugin_problem(&target.window(), self.status.clone());
        }
        body
    }
}
