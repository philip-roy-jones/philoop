use super::*;
use eframe::egui::scroll_area::ScrollAreaOutput;

mod picker;
mod preview;

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Tab {
    #[default]
    Midi,
    Audio,
    Automation,
}

#[derive(Default)]
pub(super) struct Rack {
    tab: Tab,
    pub(super) armed: Option<String>,
    pub(super) midi: Option<String>,
    midi_order: Vec<String>,
    /// A card to scroll to once it's in the list.
    pub(super) reveal: Option<String>,
    top: Option<picker::Top>,
    pub(super) pending_audio: Option<String>,
    audio: HashMap<String, String>,
    instruments: Vec<(Rect, String)>,
    cards: Vec<(Rect, String)>,
    clicked: Option<(Id, f64)>,
    /// The dragged card and what to call it over the Playlist.
    pub(super) drag: Option<(String, String)>,
}

impl Rack {
    pub(super) fn midi_tab(&self) -> bool {
        self.tab == Tab::Midi
    }

    /// The selected audio or automation card.
    pub(super) fn armed_card(&self) -> Option<String> {
        let source = self.armed.as_deref()?;
        Some(if source.contains('/') {
            format!("automation:{source}")
        } else if let Some(clip) = self.audio.get(source) {
            format!("clip:{clip}")
        } else {
            format!("audio:{source}")
        })
    }

    pub(super) fn arm_curve(&mut self, row: Option<String>) {
        self.tab = Tab::Automation;
        self.midi = None;
        self.armed = row;
    }

    pub(super) fn sync(&mut self, d: &Pages, panel: &automation::Panel) {
        self.midi
            .take_if(|id| !d.playlist.patterns.contains_key(id));
        self.armed
            .take_if(|id| !d.view.playlist_order.contains(id) && !panel.drafts.contains_key(id));
        self.audio.retain(|track, id| {
            d.view
                .audio
                .iter()
                .any(|a| a.id == *id && a.track == *track)
        });
    }

    pub(super) fn audio_clip<'a>(&'a self, d: &'a Pages, source: &str) -> Option<&'a str> {
        self.audio.get(source).map(String::as_str).or_else(|| {
            if d.playlist.audio_sources.contains_key(source) {
                return None;
            }
            d.view
                .audio
                .iter()
                .find(|a| a.track == source)
                .map(|a| a.id.as_str())
        })
    }

    pub(super) fn remember(&mut self, d: &Pages, pick: &Pick) {
        if let Pick::Audio(id) = pick {
            if let Some(a) = d.view.audio.iter().find(|a| a.id == *id) {
                if shared_audio(d, a) {
                    self.audio.remove(&a.track);
                } else {
                    self.audio.insert(a.track.clone(), id.clone());
                }
            }
        }
    }

    fn double(&mut self, response: &Response) -> bool {
        if !response.clicked() {
            return false;
        }
        let now = response.ctx.input(|i| i.time);
        let quick = response
            .ctx
            .options(|o| o.input_options.max_double_click_delay);
        let again = self
            .clicked
            .take()
            .is_some_and(|(id, at)| id == response.id && now - at < quick);
        if !again {
            self.clicked = Some((response.id, now));
        }
        again
    }
}

const ROW: f32 = 36.;

fn wheel(ui: &Ui) -> Option<f32> {
    ui.input(|i| {
        i.events.iter().find_map(|e| match e {
            eframe::egui::Event::MouseWheel {
                delta, modifiers, ..
            } if (modifiers.shift || i.modifiers.shift) && *delta != Vec2::ZERO => {
                Some(if delta.y != 0. { delta.y } else { delta.x })
            }
            _ => None,
        })
    })
}

impl State {
    pub(in crate::editor) fn instruments<'a>(&self, d: &'a Pages) -> Vec<&'a philoop::TrackView> {
        d.view
            .playlist_order
            .iter()
            .filter(|id| !id.contains('/'))
            .filter_map(|id| {
                self.rows
                    .strips
                    .get(id)
                    .and_then(|&i| d.view.tracks.get(i))
                    .filter(|t| t.id == *id)
                    .or_else(|| d.view.tracks.iter().find(|t| t.id == *id))
            })
            .filter(|t| t.kind == Kind::Instrument)
            .collect()
    }
}

impl Studio {
    pub(in crate::editor) fn instrument_rack(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        bounds: Rect,
        midi: Option<&philoop::MidiClip>,
        meter: philoop_music::Meter,
    ) {
        let mut child = ui.new_child(UiBuilder::new().id_salt("instrument-rack").max_rect(bounds));
        child.set_clip_rect(ui.clip_rect().intersect(bounds));
        let ui = &mut child;
        let p = ui.painter().clone();
        p.block(bounds, 0, PANEL);
        let bar = rect(bounds.left(), bounds.top(), bounds.width(), windows::BAR);
        p.block(bar, 0, HEADER);
        p.label(
            bar.left_center() + vec2(15., 0.),
            Align2::CENTER_CENTER,
            ph::PIANO_KEYS,
            15.,
            QUIET,
        );
        p.bold(
            bar.left_center() + vec2(29., 0.),
            Align2::LEFT_CENTER,
            "Instrument rack",
            13.,
            WHITE,
        );
        let plus = rect(bar.right() - 31., bar.top(), 30., bar.height());
        let add = target(ui, plus, "rack-add");
        self.pages.probe("rack-add", plus.center());
        p.label(
            plus.center(),
            Align2::CENTER_CENTER,
            ph::PLUS,
            17.,
            if add.hovered() { ACCENT } else { WHITE },
        );
        let popup = add.id.with("popup");
        if add.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        popup_below_widget(ui, popup, &add, PopupCloseBehavior::CloseOnClick, |ui| {
            ui.set_width(190.);
            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
            ui.spacing_mut().interact_size.y = 24.;
            ui.spacing_mut().item_spacing.y = 2.;
            ui.spacing_mut().button_padding = vec2(8., 2.);
            self.playlist_instrument_menu(ui, None)
        });
        add.on_hover_text("Add instrument");
        let list = Rect::from_min_max(bar.left_bottom(), bounds.max);
        if !list.is_positive() {
            return;
        }
        let instruments = self.editor.playlist.instruments(d);
        let timeline = midi.map(|clip| preview::Timeline {
            clip,
            pattern: &d.playlist.patterns[&clip.pattern],
            meter,
            position: (self.playing() && d.playlist.placements.contains_key(&clip.id))
                .then(|| self.position_tick(d)),
        });
        if bar.width() >= 200. {
            p.label(
                plus.left_center() - vec2(6., 0.),
                Align2::RIGHT_CENTER,
                &instruments.len().to_string(),
                12.,
                QUIET,
            );
        }
        self.editor.playlist.rack.instruments.clear();
        let mut body = ui.new_child(UiBuilder::new().max_rect(list));
        body.set_clip_rect(ui.clip_rect().intersect(list));
        body.spacing_mut().item_spacing.y = 0.;
        let mut reorder = None;
        let scroll = ScrollArea::vertical()
            .id_salt("rack-list")
            .drag_to_scroll(false)
            .show_rows(&mut body, ROW, instruments.len() + 1, |ui, range| {
                for i in range {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let r = r.shrink2(vec2(5., 2.));
                    if let Some(t) = instruments.get(i) {
                        self.editor
                            .playlist
                            .rack
                            .instruments
                            .push((r.intersect(ui.clip_rect()), t.id.clone()));
                        let drag = ui
                            .push_id(&t.id, |ui| {
                                self.instrument_row(ui, d, t, r, timeline.as_ref())
                            })
                            .inner;
                        if drag {
                            reorder = Some(t.id.as_str());
                        }
                    } else {
                        self.pages.probe("rack-drop", r.center());
                        ui.painter().label(
                            r.center(),
                            Align2::CENTER_CENTER,
                            "Drop instrument or sample",
                            12.,
                            QUIET,
                        );
                    }
                }
            });
        if let Some(from) = reorder.and_then(|id| instruments.iter().position(|t| t.id == id)) {
            self.drag_order(ui, d, &scroll, ROW, instruments.len(), |gap| {
                let to = if gap > from { gap - 1 } else { gap };
                (to != from).then(|| move_instrument(d, &instruments[from].id, &instruments[to].id))
            });
        }
    }

    /// Mark the gap a dragged entry would fall into, and make that move on
    /// release. Nothing shows where it would stay in place.
    fn drag_order(
        &mut self,
        ui: &Ui,
        d: &Pages,
        scroll: &ScrollAreaOutput<()>,
        height: f32,
        entries: usize,
        place: impl FnOnce(usize) -> Option<Value>,
    ) {
        let list = scroll.inner_rect;
        let (at, released, cancel) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_released(),
                !i.focused || i.key_pressed(Key::Escape),
            )
        });
        if cancel {
            ui.ctx().stop_dragging();
            return;
        }
        let Some(at) = at.filter(|&at| list.contains(at) && ui.rect_contains_pointer(list)) else {
            return;
        };
        let top = list.top() - scroll.state.offset.y;
        let gap = (((at.y - top) / height).round() as usize).min(entries);
        let Some(edit) = place(gap) else { return };
        let y = top + gap as f32 * height;
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.painter().with_clip_rect(list).line_segment(
            [pos2(list.left() + 5., y), pos2(list.right() - 5., y)],
            Stroke::new(2_f32, ACCENT),
        );
        self.hint("Drag to reorder");
        if released && !self.editing_paused() {
            self.playlist_send(d, vec![edit]);
        }
    }

    fn instrument_row(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        t: &philoop::TrackView,
        title: Rect,
        timeline: Option<&preview::Timeline<'_>>,
    ) -> bool {
        let p = ui.painter().clone();
        let id = t.id.as_str();
        let name = t.name.as_str();
        let color = track_color(t);
        let midi = timeline.map(|t| t.clip);
        let selected = if midi.is_some() {
            self.pages.probe(&format!("midi-part-{id}"), title.center());
            self.editor.part.as_deref() == Some(id)
        } else {
            self.editor.tracks.contains(id)
        };
        let width = (title.width() * 0.5).min(title.width() - 96.).max(48.);
        let roll = rect(
            title.right() - width - 9.,
            title.top() + 6.,
            width,
            title.height() - 12.,
        );
        let preview = timeline.and_then(|t| t.part(roll, id, color));
        let used = midi.is_none() || preview.is_some();
        let label = ui
            .interact(title, ui.id().with("name"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        self.pages.probe(&format!("rack-name-{id}"), title.center());
        let strength = match (selected, label.hovered(), used) {
            (true, _, true) => 0.33,
            (_, true, _) => 0.22,
            (true, _, false) => 0.12,
            (_, _, true) => 0.16,
            _ => 0.03,
        };
        let dim = !used && !label.hovered();
        let ink = if dim {
            blend(HEADER, color, 0.48)
        } else {
            color
        };
        p.block(title, 3, blend(HEADER, color, strength));
        p.block(rect(title.left(), title.top(), 3., title.height()), 1, ink);
        if selected {
            p.outline(title, 3, color);
        }
        p.label(
            title.left_center() + vec2(16., 0.),
            Align2::CENTER_CENTER,
            ph::PIANO_KEYS,
            14.,
            ink,
        );
        let right = if let (Some(timeline), Some(mesh)) = (timeline, preview) {
            self.pages
                .probe(&format!("midi-preview-{id}"), roll.center());
            timeline.paint(&p, roll, mesh);
            roll.left() - 10.
        } else {
            title.right() - 9.
        };
        let text = title.left_center() + vec2(30., 0.);
        elide(
            &p,
            text,
            name,
            12.,
            right - text.x,
            if dim && !selected { QUIET } else { WHITE },
        );
        if label.hovered() {
            self.hint(format!(
                "{name}   Double-click to open the instrument   Drag to reorder"
            ));
            if let Some(delta) = wheel(ui) {
                if midi.is_none() {
                    self.playlist_pick_track(d, id, Modifiers::NONE);
                }
                self.playlist_step(d, rack_step(d, id, delta < 0.));
            }
        }
        if label.clicked() || (label.secondary_clicked() && !selected) {
            if let Some(clip) = midi {
                self.editor.part = Some(id.into());
                self.select_track(id);
                self.focus(Focus::Clip(clip.id.clone()));
            } else {
                self.playlist_pick_track(d, id, ui.input(|i| i.modifiers));
            }
        }
        if self.editor.playlist.rack.double(&label) {
            self.open_instrument(id);
        }
        label.context_menu(|ui| {
            let open = ui.button("Open instrument");
            self.pages.probe("rack-open-instrument", open.rect.center());
            if open.clicked() {
                if midi.is_none() {
                    self.select_track(id);
                }
                self.open_instrument(id);
                ui.close_menu();
            }
            self.playlist_track_menu(ui, d, t);
            self.playlist_row_menu(ui, d, |down| rack_step(d, id, down));
        });
        if midi.is_none() && label.drag_started_by(PointerButton::Primary) {
            self.playlist_pick_track(d, id, Modifiers::NONE);
        }
        label.dragged_by(PointerButton::Primary) || label.drag_stopped_by(PointerButton::Primary)
    }

    pub(super) fn arm_channel(&mut self, id: &str) {
        self.show_pane(Pane::Playlist);
        let st = &mut self.editor.playlist;
        st.rack.armed = Some(id.into());
        st.rack.midi = None;
        st.tool = Tool::Draw;
        st.selected.clear();
        if let Some((owner, key)) = id.split_once('/') {
            st.automation.reveal(owner, key);
        } else {
            st.automation.focused = false;
            self.select_track(id);
        }
    }

    fn playlist_pick_track(&mut self, d: &Pages, id: &str, mods: Modifiers) {
        self.show_pane(Pane::Playlist);
        self.editor.playlist.selected.clear();
        self.editor.playlist.automation.focused = false;
        if !(mods.shift || mods.command || mods.ctrl) {
            self.select_track(id);
            return;
        }
        let st = &self.editor.playlist;
        let rows = &st.rows;
        let visible = |id: &String| {
            rows.strips
                .get(id)
                .is_some_and(|&i| d.view.tracks[i].kind == Kind::Instrument)
        };
        self.editor.tracks.retain(visible);
        if mods.shift {
            let n = rows.number[id];
            let anchor = rows
                .number
                .get(&self.editor.track)
                .copied()
                .filter(|_| visible(&self.editor.track))
                .unwrap_or(n);
            let range = usize::from(anchor.min(n) - 1)..usize::from(anchor.max(n));
            self.editor
                .tracks
                .extend(rows.ids[range].iter().filter(|row| visible(row)).cloned());
            self.editor.track = id.into();
        } else if self.editor.tracks.contains(id) && self.editor.tracks.len() > 1 {
            self.editor.tracks.remove(id);
            if self.editor.track == id {
                self.editor.track = self.editor.tracks.first().unwrap().clone();
            }
        } else {
            self.editor.tracks.insert(id.into());
            self.editor.track = id.into();
        }
        self.focus(Focus::Track(self.editor.track.clone()));
    }

    fn edit_channel(&mut self, d: &Pages, id: &str, pick: Option<&Pick>) {
        let st = &mut self.editor.playlist;
        st.selected.clear();
        if let Some(Pick::Midi(clip)) = pick {
            if d.playlist.placements.contains_key(clip) {
                self.playlist_select(d, [Pick::Midi(clip.clone())].into());
                self.reveal_channel(d, id, pick);
            }
            self.open_clip(clip);
            return;
        }
        if let Some((owner, key)) = id.split_once('/') {
            st.tool = Tool::Draw;
            st.automation.reveal(owner, key);
            st.rack.armed = Some(id.into());
            self.show_pane(Pane::Playlist);
            if owner.is_empty() {
                self.open_window(Win::AutomationClip(key.to_owned()));
            } else {
                self.reveal_channel(d, id, None);
            }
            return;
        }
        st.automation.focused = false;
        st.rack.armed = Some(id.into());
        self.select_track(id);
        if let Some(Pick::Audio(clip)) = pick {
            self.playlist_select(d, [Pick::Audio(clip.clone())].into());
            self.reveal_channel(d, id, pick);
            self.show_pane(Pane::Playlist);
            self.open_audio_props(d, clip);
        } else {
            self.open_window(Win::AudioClip(id.into()));
        }
    }

    pub(super) fn reveal_channel(&mut self, d: &Pages, source: &str, pick: Option<&Pick>) {
        let items = self.playlist_items(d);
        let item = items.iter().find(|i| {
            pick.map_or_else(
                || matches!(&i.pick,Pick::Automation(row,_) if row==source),
                |p| p == &i.pick,
            )
        });
        let st = &mut self.editor.playlist;
        if let Some(item) = item {
            let v = &st.view;
            let y = v.layout.offset(item.track);
            st.top = st.top.min(y).max(y + v.layout.height - v.grid.height());
            if item.span[0] < st.scroll || item.span[0] >= v.tick(v.grid.right()) {
                st.scroll = item.span[0];
            }
        }
    }
}

impl Studio {
    fn drop_entry(&self, area: browser::RackArea, at: Option<Pos2>) -> Option<&str> {
        let at = at?;
        let rack = &self.editor.playlist.rack;
        let rows = match area {
            browser::RackArea::Picker => &rack.cards,
            browser::RackArea::Instruments => &rack.instruments,
        };
        rows.iter()
            .find(|(r, _)| r.contains(at))
            .map(|(_, id)| id.as_str())
    }

    pub(in crate::editor) fn rack_accepts_drop(
        &self,
        d: &Pages,
        item: &browser::Item,
        area: browser::RackArea,
        at: Option<Pos2>,
    ) -> bool {
        use browser::Item as Load;
        let id = self.drop_entry(area, at);
        if id.is_some_and(|id| id.contains('/')) {
            return false;
        }
        let track = id.and_then(|id| d.view.tracks.iter().find(|t| t.id == id));
        match item {
            Load::Sampler | Load::PactInstrument(_) => area == browser::RackArea::Instruments,
            Load::Sample(_) => true,
            Load::Effect(_) | Load::PactEffect(_) => track.is_some(),
            _ => false,
        }
    }

    pub(in crate::editor) fn rack_load(
        &mut self,
        d: &Pages,
        item: browser::Item,
        area: browser::RackArea,
        at: Option<Pos2>,
    ) {
        use browser::Item as Load;
        let track = self
            .drop_entry(area, at)
            .and_then(|id| d.view.tracks.iter().find(|t| t.id == id));
        let id = track.map(|t| t.id.as_str());
        match item {
            Load::Sampler => self.load_track_instrument(id, None),
            Load::PactInstrument(path) => self.load_track_instrument(id, Some(path)),
            Load::Sample(path) if area == browser::RackArea::Picker => {
                self.picker_tab(Tab::Audio);
                if let Some(t) = track.filter(|t| t.kind == Kind::Audio) {
                    self.load_audio_source(&t.id, &path);
                    self.arm_channel(&t.id);
                } else if self.edit(json!({"op":"import","path":path,"source":true})) {
                    self.editor.playlist.rack.pending_audio = path
                        .file_stem()
                        .map(|title| d.playlist.track_id(&d.score, &title.to_string_lossy()));
                }
            }
            Load::Sample(path) => {
                if let Some(id) = id {
                    self.load_track_sample(d, id, path);
                } else {
                    self.edit(json!({"op":"add_track","kind":"instrument","file":path}));
                }
            }
            fx @ (Load::Effect(_) | Load::PactEffect(_)) => {
                if let Some(track) = id {
                    self.load_track_effect(d, track, None, fx);
                }
            }
            _ => {}
        }
    }

    pub(in crate::editor) fn rack_files(
        &mut self,
        area: browser::RackArea,
        d: &Pages,
        files: Vec<PathBuf>,
        at: Pos2,
    ) {
        for (i, path) in files.into_iter().enumerate() {
            let at = (i == 0).then_some(at);
            if let Some(item) = browser::Item::from_file(path)
                .filter(|item| self.rack_accepts_drop(d, item, area, at))
            {
                self.rack_load(d, item, area, at);
            } else {
                self.playlist_refuse("Drop an instrument, audio file or compatible effect");
            }
        }
    }
}
