use super::*;

const HEIGHT: f32 = 52.;

#[derive(Clone, Copy)]
enum Card<'a> {
    Midi(&'a philoop::MidiClip),
    Audio(&'a philoop::TrackView, Option<&'a philoop::AudioClip>),
    Curve(&'a str),
}

impl<'a> Card<'a> {
    fn source(self) -> &'a str {
        match self {
            Self::Midi(c) => &c.track,
            Self::Audio(t, _) => &t.id,
            Self::Curve(id) => id,
        }
    }

    fn key(self, d: &Pages) -> String {
        match self {
            Self::Midi(c) => format!("picker-midi-{}", c.pattern),
            Self::Audio(t, None) if d.playlist.audio_sources.contains_key(&t.id) => {
                format!("picker-source-{}", t.id)
            }
            Self::Audio(t, None) => format!("picker-empty-{}", t.id),
            Self::Audio(_, Some(a)) => format!("picker-audio-{}", a.id),
            Self::Curve(id) => format!("picker-automation-{id}"),
        }
    }

    fn pick(self) -> Option<Pick> {
        match self {
            Self::Midi(c) => Some(Pick::Midi(c.id.clone())),
            Self::Audio(_, Some(a)) => Some(Pick::Audio(a.id.clone())),
            _ => None,
        }
    }

    fn name(self) -> Option<&'a str> {
        match self {
            Self::Midi(c) => Some(&c.name),
            Self::Audio(_, Some(a)) => Some(&a.take),
            _ => None,
        }
    }

    fn selected(self, rack: &Rack) -> bool {
        if let Self::Midi(c) = self {
            return rack.midi.as_ref() == Some(&c.pattern);
        }
        let source = self.source();
        if rack.armed.as_deref() != Some(source) {
            return false;
        }
        match self {
            Self::Audio(_, Some(a)) => rack.audio.get(source) == Some(&a.id),
            Self::Audio(_, None) => !rack.audio.contains_key(source),
            _ => true,
        }
    }
}

fn ordinals(entries: &[Card<'_>]) -> Vec<Option<usize>> {
    let mut names = HashMap::<_, usize>::new();
    for name in entries.iter().filter_map(|card| card.name()) {
        *names.entry(name).or_default() += 1;
    }
    names.retain(|_, count| *count > 1);
    names.values_mut().for_each(|count| *count = 0);
    entries
        .iter()
        .map(|entry| {
            let n = names.get_mut(entry.name()?)?;
            *n += 1;
            Some(*n)
        })
        .collect()
}

fn cards<'a>(rack: &mut Rack, d: &'a Pages, order: &'a [String]) -> Vec<Card<'a>> {
    match rack.tab {
        Tab::Midi => {
            let mut remaining = HashMap::new();
            for clip in d.view.midi_clips() {
                remaining.entry(&clip.pattern).or_insert(clip);
            }
            let mut cards = Vec::with_capacity(remaining.len());
            rack.midi_order.retain(|id| {
                let Some(clip) = remaining.remove(id) else {
                    return false;
                };
                cards.push(Card::Midi(clip));
                true
            });
            if !remaining.is_empty() {
                for clip in d.view.midi_clips() {
                    if remaining.remove(&clip.pattern).is_some() {
                        rack.midi_order.push(clip.pattern.clone());
                        cards.push(Card::Midi(clip));
                    }
                }
            }
            cards
        }
        Tab::Audio => {
            let mut clips = BTreeMap::<_, Vec<_>>::new();
            for clip in d.view.audio.iter().filter(|a| !shared_audio(d, a)) {
                clips.entry(&clip.track).or_default().push(clip);
            }
            let mut cards = vec![];
            let tracks: BTreeMap<_, _> = d
                .view
                .tracks
                .iter()
                .filter(|t| t.kind == Kind::Audio)
                .map(|t| (&t.id, t))
                .collect();
            for id in order {
                let Some(&track) = tracks.get(id) else {
                    continue;
                };
                if d.playlist.audio_sources.contains_key(id) || !clips.contains_key(id) {
                    cards.push(Card::Audio(track, None));
                }
                if let Some(audio) = clips.get(id) {
                    cards.extend(audio.iter().map(|a| Card::Audio(track, Some(a))));
                }
            }
            cards
        }
        Tab::Automation => order
            .iter()
            .filter(|id| id.contains('/'))
            .map(|id| Card::Curve(id))
            .collect(),
    }
}

impl Studio {
    pub(in crate::editor) fn playlist_picker(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        bounds: Rect,
    ) {
        let mut picker = ui.new_child(UiBuilder::new().id_salt("playlist-picker").max_rect(bounds));
        picker.set_clip_rect(ui.clip_rect().intersect(bounds));
        let ui = &mut picker;
        let p = ui.painter().clone();
        p.block(bounds, 0, PANEL);
        let bar = rect(bounds.left(), bounds.top(), bounds.width(), RULER);
        p.block(bar, 0, HEADER);
        p.rule(bar.left_bottom(), bar.right_bottom(), LINE);
        let tabs = [
            (Tab::Midi, "MIDI", ph::PIANO_KEYS, "MIDI clips"),
            (Tab::Audio, "Audio", ph::WAVEFORM, "Audio clips"),
            (
                Tab::Automation,
                "Automation",
                ph::BEZIER_CURVE,
                "Automation curves",
            ),
        ];
        let strip = bar.shrink2(vec2(3., 6.));
        let width = strip.width() / tabs.len() as f32;
        for (i, (tab, key, icon, tip)) in tabs.into_iter().enumerate() {
            let r = rect(
                strip.left() + i as f32 * width,
                strip.top(),
                width,
                strip.height(),
            )
            .shrink2(vec2(1., 0.));
            let response = target(ui, r, key).on_hover_text(tip);
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
            self.pages.probe(&format!("picker-{key}"), r.center());
            if response.clicked() {
                self.picker_tab(tab);
            }
            let active = self.editor.playlist.rack.tab == tab;
            if active || response.hovered() {
                p.block(
                    r,
                    3,
                    if active {
                        blend(HEADER, ACCENT, 0.18)
                    } else {
                        LINE
                    },
                );
            }
            p.label(
                r.center(),
                Align2::CENTER_CENTER,
                icon,
                17.,
                if active { ACCENT } else { WHITE },
            );
        }
        let list = Rect::from_min_max(bar.left_bottom(), bounds.max);
        self.editor.playlist.rack.cards.clear();
        if !list.is_positive() {
            return;
        }
        let state = &mut self.editor.playlist;
        let tab = state.rack.tab;
        let order = d
            .playlist
            .playlist_order_with_drafts(&d.view.playlist_order, &state.automation.drafts);
        let entries = cards(&mut state.rack, d, &order);
        let numbers = ordinals(&entries);
        let mut body = ui.new_child(UiBuilder::new().max_rect(list));
        body.set_clip_rect(ui.clip_rect().intersect(list));
        body.spacing_mut().item_spacing.y = 0.;
        let mut area = ScrollArea::vertical()
            .id_salt(("picker-list", tab as u8))
            .drag_to_scroll(false);
        let reveal = entries.iter().position(|card| match card {
            Card::Midi(c) => state.rack.reveal_midi.as_ref() == Some(&c.pattern),
            _ => state.rack.reveal_source.as_deref() == Some(card.source()),
        });
        if let Some(i) = reveal {
            area = area.vertical_scroll_offset(((i + 1) as f32 * HEIGHT - list.height()).max(0.));
            state.rack.reveal_midi = None;
            state.rack.reveal_source = None;
        }
        let scroll = area.show_rows(&mut body, HEIGHT, entries.len() + 1, |ui, range| {
            for i in range {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
                let r = r.shrink2(vec2(5., 2.));
                if i == entries.len() {
                    self.picker_create_row(ui, d, tab, r);
                    continue;
                }
                let card = entries[i];
                let id = card.source();
                self.editor
                    .playlist
                    .rack
                    .cards
                    .push((r.intersect(ui.clip_rect()), id.to_owned()));
                let key = card.key(d);
                self.pages.probe(&key, r.center());
                ui.push_id(&key, |ui| self.picker_card(ui, s, d, card, r, numbers[i]));
            }
        });
        if let Some(id) = self
            .editor
            .playlist
            .rack
            .drag
            .clone()
            .filter(|_| tab != Tab::Midi)
        {
            let channels: Vec<_> = entries.iter().map(|entry| entry.source()).collect();
            self.drag_order(ui, d, &id, &channels, &scroll, HEIGHT);
        }
    }

    fn picker_create_row(&mut self, ui: &mut Ui, d: &Pages, tab: Tab, r: Rect) {
        let (icon, action) = match tab {
            Tab::Midi => (ph::PIANO_KEYS, "New MIDI clip"),
            Tab::Audio => (ph::WAVEFORM, "New audio clip"),
            Tab::Automation => (ph::BEZIER_CURVE, "New automation clip"),
        };
        let btn = target(ui, r, ("new", tab as u8)).on_hover_cursor(CursorIcon::PointingHand);
        btn.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, action));
        if ui.is_rect_visible(r) {
            self.pages.probe("picker-empty", r.center());
        }
        let p = ui.painter();
        p.block(r, 3, if btn.hovered() { HEADER } else { BG });
        let color = if btn.hovered() { WHITE } else { QUIET };
        p.label(
            r.center() - vec2(0., 9.),
            Align2::CENTER_CENTER,
            icon,
            17.,
            color,
        );
        p.label(
            r.center() + vec2(0., 10.),
            Align2::CENTER_CENTER,
            action,
            11.,
            color,
        );
        if btn.clicked() {
            match tab {
                Tab::Midi => self.picker_new_midi(d, false),
                Tab::Audio => self.picker_new_audio(d),
                Tab::Automation => self.add_automation_curve(d),
            }
        }
    }

    pub(in crate::editor) fn picker_new_audio(&mut self, d: &Pages) {
        let name = philoop_music::playlist::numbered_name(&d.score, "Audio clip");
        let id = d.playlist.track_id(&d.score, &name);
        if self.edit(json!({"op":"add_track", "kind":"audio", "id":id, "name":name})) {
            self.show_pane(Pane::Playlist);
            self.picker_tab(Tab::Audio);
            self.editor.playlist.selected.clear();
            self.editor.playlist.rack.pending_audio = Some(id);
        }
    }

    pub(super) fn picker_tab(&mut self, tab: Tab) {
        let st = &mut self.editor.playlist;
        if tab != st.rack.tab || tab == Tab::Midi {
            st.automation.unfocus();
            st.rack.armed = None;
            st.rack.midi = None;
            st.rack.reveal_midi = None;
            st.rack.reveal_source = None;
            st.rack.pending_audio = None;
            st.rack.tab = tab;
            if tab == Tab::Midi {
                st.tool = Tool::Draw;
            }
        }
    }

    pub(in crate::editor) fn picker_new_midi(&mut self, d: &Pages, edit: bool) {
        let id = d.playlist.clip_id("");
        if self.playlist_send(d, vec![json!({"op":"add_pattern","id":id})]) {
            if !edit {
                self.show_pane(Pane::Playlist);
            }
            self.picker_tab(Tab::Midi);
            let st = &mut self.editor.playlist;
            st.selected.clear();
            st.pending_midi = Some(PendingMidi {
                id: format!("midi/{id}"),
                edit,
            });
            st.rack.reveal_midi = Some(id);
        }
    }

    fn choose_card(&mut self, d: &Pages, card: Card<'_>) {
        if let Card::Midi(clip) = card {
            self.show_pane(Pane::Playlist);
            self.picker_tab(Tab::Midi);
            self.editor.playlist.selected.clear();
            self.editor.playlist.rack.midi = Some(clip.pattern.clone());
            if let Some(instrument) = clip.instruments.first() {
                self.select_track(instrument);
            }
            self.focus(Focus::Clip(clip.id.clone()));
            return;
        }
        self.arm_channel(card.source());
        if let Card::Audio(t, None) = card {
            self.editor.playlist.rack.audio.remove(&t.id);
        }
        if let Some(pick) = card.pick() {
            self.editor.playlist.rack.remember(d, &pick);
        }
    }

    fn picker_card(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        card: Card<'_>,
        r: Rect,
        number: Option<usize>,
    ) {
        let p = ui.painter().clone();
        let source = card.source();
        let control = if let Card::Curve(row) = card {
            self.curve_control(s, d, row)
        } else {
            None
        };
        let mut device = None;
        let (name, color) = match card {
            Card::Midi(c) => (c.name.clone(), pattern_color(d, &c.pattern)),
            Card::Audio(_, Some(a)) => (a.take.clone(), audio_color(a)),
            Card::Audio(t, None) => {
                device = d
                    .playlist
                    .audio_sources
                    .get(&t.id)
                    .map(|s| s.take.as_str())
                    .filter(|take| *take != t.name);
                (t.name.clone(), track_color(t))
            }
            Card::Curve(row) => {
                let name = if let Some(c) = control.as_ref().filter(|_| !row.starts_with('/')) {
                    device = Some(
                        c.source
                            .as_deref()
                            .unwrap_or_else(|| ac::owner_name(d, row.split_once('/').unwrap().0)),
                    );
                    c.name.clone()
                } else {
                    ac::label(d, row)
                };
                (name, ac::color(d, row))
            }
        };
        let response = ui
            .interact(r, ui.id().with("card"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        let selected = card.selected(&self.editor.playlist.rack);
        let glow = if selected {
            0.33
        } else if response.hovered() {
            0.24
        } else {
            0.13
        };
        p.block(r, 3, blend(BG, color, glow));
        p.block(rect(r.left(), r.top(), 3., r.height()), 2, color);
        if selected {
            p.outline(r, 3, color);
        }
        let header = rect(r.left() + 5., r.top() + 1., r.width() - 8., 20.);
        let ctrl = rect(header.right() - 23., header.top(), 23., header.height());
        let light = rect(header.left(), header.top(), 18., header.height());
        let body = Rect::from_min_max(
            pos2(r.left() + 8., header.bottom() + 1.),
            r.max - vec2(6., 4.),
        );
        let ink = blend(color, WHITE, 0.28);
        let mut label = header.shrink2(vec2(3., 0.));
        let mut edit = self.editor.playlist.rack.double(&response);
        if response.hovered() {
            let action = match card {
                Card::Midi(c) if !d.playlist.placements.contains_key(&c.id) => {
                    "Double-click to edit   Drag to place in the Playlist"
                }
                Card::Midi(_) => "Double-click to edit   Drag to place a linked copy",
                Card::Audio(_, None) if !d.playlist.audio_sources.contains_key(source) => {
                    "Double-click to edit or drop audio here"
                }
                Card::Audio(_, None) => "Double-click to edit   Drag to place a linked copy",
                Card::Curve(row) if row.starts_with('/') => {
                    "Double-click to edit curve and targets   Drag to place"
                }
                _ => "Double-click to edit   Drag to place a copy",
            };
            let title = match (device, number) {
                (Some(device), _) => format!("{device} · {name}"),
                (_, Some(n)) => format!("{name}  #{n}"),
                _ => name.clone(),
            };
            self.hint(format!("{title}   {action}"));
            if let Some(delta) = wheel(ui).filter(|_| !matches!(card, Card::Midi(_))) {
                self.choose_card(d, card);
                self.playlist_move_track(d, source, delta < 0.);
            }
        }
        let drawn = match card {
            Card::Midi(clip) => {
                let pattern = &d.playlist.patterns[&clip.pattern];
                let parts = clip.instruments.len();
                if parts > 1 || clip.linked {
                    let mark = if parts > 1 {
                        format!("×{parts}")
                    } else {
                        ph::LINK.to_string()
                    };
                    label.max.x = ctrl.left();
                    p.label(ctrl.center(), Align2::CENTER_CENTER, &mark, 12., ink);
                }
                preview::midi(&p, body, ink, pattern, s.meter.bar())
            }
            Card::Audio(t, a) => {
                label.min.x = light.right() + 2.;
                label.max.x = ctrl.left();
                self.track_light(ui, d, Some(t), light, &format!("rack-mute-{source}"));
                let loaded = a.is_some() || d.playlist.audio_sources.contains_key(source);
                let properties = target(ui, ctrl, "audio-control").on_hover_text(if a.is_some() {
                    "Audio properties"
                } else {
                    "Edit audio clip"
                });
                self.pages
                    .probe(&format!("rack-preview-{source}"), ctrl.center());
                if properties.clicked() {
                    edit = true;
                }
                p.label(
                    ctrl.center(),
                    Align2::CENTER_CENTER,
                    if loaded {
                        ph::SLIDERS_HORIZONTAL
                    } else {
                        ph::PLUS
                    },
                    14.,
                    if properties.hovered() { WHITE } else { ink },
                );
                match a {
                    Some(a) => preview::audio(&p, body, ink, s, a),
                    None => audio_editor::source_wave(&p, body, ink, d, source),
                }
            }
            Card::Curve(row) => {
                label.min.x = light.right() + 2.;
                label.max.x = ctrl.left();
                self.picker_curve_controls(ui, s, d, row, light, ctrl);
                self.pages
                    .probe(&format!("rack-preview-{source}"), body.center());
                control
                    .as_ref()
                    .is_some_and(|c| preview::automation(&p, body, ink, d, row, c))
            }
        };
        if let Some(n) = number {
            let mark = format!("#{n}");
            let text = p.text(
                label.right_center(),
                Align2::RIGHT_CENTER,
                mark,
                FontId::proportional(10.),
                QUIET,
            );
            label.max.x = text.left() - 4.;
        }
        if let Some(device) = device {
            elide(
                &p,
                label.left_center() - vec2(0., 5.),
                device,
                10.,
                label.width(),
                ink,
            );
            elide(
                &p,
                label.left_center() + vec2(0., 6.),
                &name,
                11.,
                label.width(),
                WHITE,
            );
        } else {
            elide(&p, label.left_center(), &name, 12., label.width(), WHITE);
        }
        if !drawn {
            let empty = match card {
                Card::Midi(_) => "No notes",
                Card::Audio(_, None) if !d.playlist.audio_sources.contains_key(source) => {
                    "Double-click to load"
                }
                Card::Audio(..) => "Waveform",
                Card::Curve(row) if row.starts_with('/') => "Double-click to draw",
                Card::Curve(_) => "Draw curve",
            };
            p.label(body.center(), Align2::CENTER_CENTER, empty, 11., QUIET);
        }
        if !matches!(card, Card::Midi(_)) {
            self.pages
                .probe(&format!("rack-name-{source}"), label.center());
        }
        let drag = response.drag_started_by(PointerButton::Primary);
        if response.clicked() || response.secondary_clicked() || edit || drag {
            self.choose_card(d, card);
        }
        if drag {
            self.editor.playlist.rack.drag = Some(match card {
                Card::Midi(clip) => clip.name.clone(),
                _ => source.into(),
            });
        }
        if edit {
            self.edit_channel(d, source, card.pick().as_ref());
        }
        response.context_menu(|ui| match card {
            Card::Midi(c) => {
                if ui.button("New MIDI clip").clicked() {
                    self.picker_new_midi(d, false);
                    ui.close_menu();
                }
                if ui.button("Edit MIDI clip").clicked() {
                    self.open_clip(&c.id);
                    ui.close_menu();
                }
                self.picker_route(ui, &format!("midi/{}", c.pattern));
                if ui.button("Rename & color").clicked() {
                    self.open_rename_color(
                        RenameTarget::Clip(c.id.clone()),
                        c.name.clone(),
                        c.color.clone(),
                    );
                    ui.close_menu();
                }
                ui.separator();
                let unused = !d.playlist.placements.contains_key(&c.id);
                let remove = ui
                    .add_enabled(unused, Button::new("Delete MIDI clip"))
                    .on_disabled_hover_text("Remove all placements from the Playlist first");
                self.pages.probe("picker-delete-midi", remove.rect.center());
                if remove.clicked() {
                    self.playlist_send(d, vec![json!({"op":"delete_pattern","pattern":c.pattern})]);
                    ui.close_menu();
                }
            }
            Card::Audio(t, a) => {
                if ui.button("New audio clip").clicked() {
                    self.picker_new_audio(d);
                    ui.close_menu();
                }
                if ui
                    .button(if a.is_some() {
                        "Audio properties"
                    } else {
                        "Edit audio clip"
                    })
                    .clicked()
                {
                    self.edit_channel(d, source, card.pick().as_ref());
                    ui.close_menu();
                }
                self.picker_route(ui, source);
                if ui.button("Show in Mixer").clicked() {
                    self.select_track(source);
                    self.show_pane(Pane::Mixer);
                    ui.close_menu();
                }
                self.playlist_track_menu(ui, d, t)
            }
            Card::Curve(id) => {
                if ui.button("New automation clip").clicked() {
                    self.add_automation_curve(d);
                    ui.close_menu();
                }
                if let Some(key) = id.strip_prefix('/') {
                    if ui.button("Edit automation clip").clicked() {
                        self.open_window(Win::AutomationClip(key.into()));
                        ui.close_menu();
                    }
                }
                self.rack_automation_menu(ui, s, d, id);
                self.playlist_row_menu(ui, d, id);
            }
        });
    }

    fn picker_route(&mut self, ui: &mut Ui, source: &str) {
        let button = ui.button("Show in Routing");
        self.pages
            .probe("picker-show-routing", button.rect.center());
        if button.clicked() {
            self.show_route(source);
            ui.close_menu();
        }
    }

    fn picker_curve_controls(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        id: &str,
        light: Rect,
        ctrl: Rect,
    ) {
        let p = ui.painter().clone();
        let lane = ac::row_lane(d, id);
        let active = lane.is_some_and(|l| l.active());
        let lit = controls::Light::new(active)
            .enabled(lane.is_some_and(|l| !l.points.is_empty() || !l.clips.is_empty()))
            .probe(&format!("rack-bypass-{id}"))
            .show_padded(ui, ui.id().with("bypass"), light, 2.5);
        lit.response.on_hover_text(if active {
            "Bypass automation"
        } else {
            "Enable automation"
        });
        if lit.toggle {
            self.rack_automation_bypass(s, d, id);
        }
        if let Some(key) = id.strip_prefix('/') {
            let links = self.curve_links(ui, d, key, ctrl);
            p.label(
                ctrl.center(),
                Align2::CENTER_CENTER,
                ph::LINK,
                15.,
                if links.hovered() { WHITE } else { QUIET },
            );
        } else if let Some((owner, _)) = id.split_once('/') {
            let name = ac::owner_name(d, owner);
            let button =
                target(ui, ctrl, "owner").on_hover_text(format!("Show {name} in the Mixer"));
            self.pages.probe(&format!("rack-owner-{id}"), ctrl.center());
            p.label(
                ctrl.center(),
                Align2::CENTER_CENTER,
                ph::SLIDERS_HORIZONTAL,
                14.,
                if button.hovered() { WHITE } else { QUIET },
            );
            if button.clicked() {
                self.select_track(owner);
                self.show_pane(Pane::Mixer);
            }
        }
    }
}
