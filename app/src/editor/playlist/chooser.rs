use super::*;
use philoop_music::parameter::{parameters, Strip};

struct Choices {
    revision: Id,
    items: Vec<(String, String)>,
    error: Option<String>,
}

impl Choices {
    fn discover(
        revision: Id,
        plugins: &mut plugin_ui::State,
        song: &Song,
        d: &Pages,
        track: &str,
    ) -> Self {
        let controls = parameters(&d.score, track, |spec| {
            let root = song
                .workspace
                .parent()
                .ok_or_else(|| anyhow::anyhow!("Missing project folder"))?;
            plugins.automation_manifest(root, spec).cloned()
        });
        match controls {
            Ok(controls) => Self {
                revision,
                items: controls
                    .into_iter()
                    .map(|control| {
                        let label = match control.source {
                            Some(source) => format!("{source} · {}", control.name),
                            None => control.name,
                        };
                        (control.spec.key, label)
                    })
                    .collect(),
                error: None,
            },
            Err(error) => Self {
                revision,
                items: Strip::ALL
                    .iter()
                    .map(|f| (f.key().into(), f.name().into()))
                    .collect(),
                error: Some(error.to_string()),
            },
        }
    }
}

impl Studio {
    pub(in crate::editor) fn playlist_automation_menu(&mut self, ui: &mut Ui, d: &Pages) {
        let button = ui.button("Automation track");
        self.pages
            .probe("track-menu-add-automation", button.rect.center());
        if button.clicked() {
            self.add_automation_curve(d);
            ui.close_menu();
        }
        button.on_hover_text("Draw a curve now and link controls at any time");
    }

    pub(super) fn curve_header(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        id: &str,
        head: Rect,
        color: Color32,
    ) {
        let x = head.left() + 9.;
        let y = head.top() + 12.;
        let title = rect(x, head.top() + 2., head.width() - 58., 20.);
        self.pages
            .probe(&format!("curve-title-{id}"), title.center());
        if ui.rect_contains_pointer(title) {
            self.hint("Drag to reorder this automation track");
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        let p = ui.painter().with_clip_rect(title.intersect(ui.clip_rect()));
        p.label(
            pos2(x, y),
            Align2::LEFT_CENTER,
            ph::BEZIER_CURVE,
            13.,
            color,
        );
        p.bold(
            pos2(x + 16., y),
            Align2::LEFT_CENTER,
            &format!("Automation {id}"),
            12.,
            WHITE,
        );
        let count = d.playlist.curves[id].targets.len();
        let label = if count == 0 {
            format!("{}  Target links   {}", ph::LINK, ph::PLUS)
        } else {
            format!("{}  Target links   {count}", ph::LINK)
        };
        let mut links = ui.new_child(
            UiBuilder::new()
                .id_salt("target-links")
                .max_rect(rect(x, head.top() + 25., head.width() - 17., 23.))
                .layout(Layout::top_down_justified(Align::LEFT)),
        );
        links.spacing_mut().interact_size.y = 22.;
        let menu = links.menu_button(RichText::new(label).size(12.).color(color), |ui| {
            self.curve_targets(ui, d, id);
        });
        self.pages
            .probe(&format!("curve-links-{id}"), menu.response.rect.center());
        if menu.response.hovered() {
            self.hint("Link this curve to one or more controls");
        }
    }

    fn curve_targets(&mut self, ui: &mut Ui, d: &Pages, id: &str) {
        let targets = &d.playlist.curves[id].targets;
        ui.set_width(245.);
        ui.spacing_mut().interact_size.y = 22.;
        ui.strong("Target links");
        if targets.is_empty() {
            ui.weak("No linked controls");
        } else {
            ScrollArea::vertical().id_salt("linked").max_height(130.).show(ui, |ui| {
                for target in targets.keys() {
                    let Some((track, key)) = target.split_once('/') else { continue };
                    let name = d.view.tracks.iter().find(|t| t.id == track)
                        .map_or("Master", |t| t.name.as_str());
                    let label = self.automation_choices(ui, d, track)
                        .and_then(|choices| choices.items.iter()
                            .find(|(k, _)| k == key)
                            .map(|(_, label)| label.clone()))
                        .unwrap_or_else(|| key.to_owned());
                    let title = format!("{name} · {label}");
                    ui.horizontal(|ui| {
                        let remove = ui.add_enabled(!self.pending(), Button::new(ph::X));
                        self.pages.probe(&format!("curve-unlink-{track}-{key}"), remove.rect.center());
                        if remove.on_hover_text("Unlink this control and keep the curve").clicked() {
                            self.edit(json!({"op":"link_automation","id":id,"track":track,"parameter":key,"remove":true}));
                            ui.close_menu();
                        }
                        ui.add(eframe::egui::Label::new(title.as_str()).truncate())
                            .on_hover_text(title);
                    });
                }
            });
        }
        ui.separator();
        ui.strong(format!("{}  Add target", ph::PLUS));
        ScrollArea::vertical()
            .id_salt("owners")
            .max_height(265.)
            .show(ui, |ui| {
                let mut owner = |track: &str, glyph: &str, name: &str| {
                    let strip = ui
                        .push_id(track, |ui| {
                            ui.menu_button(format!("{glyph}  {name}"), |ui| {
                                self.target_choices(ui, d, id, track);
                            })
                        })
                        .inner;
                    self.pages.probe(
                        &format!("track-menu-owner-{track}"),
                        strip.response.rect.center(),
                    );
                };
                owner("backing", ph::SPEAKER_HIGH, "Master");
                for track in &d.view.tracks {
                    owner(&track.id, browser::track_glyph(track.kind), &track.name);
                }
            });
    }

    fn automation_choices(&mut self, ui: &Ui, d: &Pages, track: &str) -> Option<Arc<Choices>> {
        let song = self.song.as_ref()?;
        let revision = Id::new((&song.workspace, &song.digest, track));
        let cache = Id::new(("playlist-automation-choices", track));
        let choices = ui
            .data(|data| data.get_temp::<Arc<Choices>>(cache))
            .filter(|c| c.revision == revision && !song.digest.is_empty())
            .unwrap_or_else(|| {
                let entries = Arc::new(Choices::discover(
                    revision,
                    &mut self.editor.plugins,
                    song,
                    d,
                    track,
                ));
                ui.data_mut(|data| data.insert_temp(cache, entries.clone()));
                entries
            });
        Some(choices)
    }

    fn target_choices(&mut self, ui: &mut Ui, d: &Pages, id: &str, track: &str) {
        let Some(choices) = self.automation_choices(ui, d, track) else {
            return;
        };
        let saved = d.playlist.automation.get(track);
        ui.set_width(226.);
        ScrollArea::vertical()
            .id_salt(track)
            .max_height(320.)
            .show_rows(ui, 22., choices.items.len(), |ui, rows| {
                for (key, label) in &choices.items[rows] {
                    let linked = d.playlist.linked_curve(track, key);
                    let used =
                        linked.is_some() || saved.is_some_and(|lanes| lanes.contains_key(key));
                    let option = Button::new(label)
                        .selected(linked == Some(id))
                        .truncate()
                        .min_size(vec2(ui.available_width(), 22.));
                    let button = ui.add_enabled(!used && !self.pending(), option);
                    self.pages.probe(
                        &format!("track-menu-automation-{track}-{key}"),
                        button.rect.center(),
                    );
                    if button.clicked() {
                        self.edit(
                            json!({"op":"link_automation","id":id,"track":track,"parameter":key}),
                        );
                        ui.close_menu();
                    }
                    if used {
                        button.on_disabled_hover_text(if linked == Some(id) {
                            "Already linked to this curve"
                        } else {
                            "This control already has automation"
                        });
                    } else {
                        button.on_hover_text(label);
                    }
                }
            });
        if let Some(error) = &choices.error {
            ui.weak("Some controls are unavailable")
                .on_hover_text(error);
        }
    }
}
