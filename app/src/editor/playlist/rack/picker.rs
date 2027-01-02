use super::*;
use std::cmp::Reverse;
use std::sync::Arc;

const HEIGHT: f32 = 52.;

/// The first card in view, to keep the cards under the pointer still while
/// others join or leave above them.
pub(super) struct Top {
    card: String,
    index: usize,
    count: usize,
    offset: f32,
}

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

    /// The card's ID in the song.
    fn id(self) -> String {
        match self {
            Self::Midi(c) => format!("midi:{}", c.pattern),
            Self::Audio(t, None) => format!("audio:{}", t.id),
            Self::Audio(_, Some(a)) => format!("clip:{}", a.id),
            Self::Curve(row) => format!("automation:{row}"),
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

/// Cache positions, leaving the visible cards free to read live clip data.
enum Entry {
    Midi(usize),
    Audio(usize, Option<usize>),
    Curve(String),
}

impl Entry {
    fn card<'a>(&'a self, d: &'a Pages) -> Card<'a> {
        let view = &d.view;
        match self {
            Self::Midi(i) => Card::Midi(
                view.clips
                    .get(*i)
                    .unwrap_or_else(|| &view.unplaced[*i - view.clips.len()]),
            ),
            Self::Audio(track, clip) => {
                Card::Audio(&view.tracks[*track], clip.map(|i| &view.audio[i]))
            }
            Self::Curve(id) => Card::Curve(id),
        }
    }
}

pub(super) struct Listing {
    revision: u64,
    tab: Tab,
    drafts: BTreeMap<String, (u64, u64)>,
    entries: Vec<Entry>,
    numbers: Vec<Option<usize>>,
}

impl Rack {
    fn listing(&mut self, d: &Pages, drafts: &BTreeMap<String, (u64, u64)>) -> Arc<Listing> {
        if let Some(list) = &self.listing {
            if list.revision == d.picker_revision
                && list.tab == self.tab
                && (self.tab != Tab::Automation || list.drafts == *drafts)
            {
                return Arc::clone(list);
            }
        }
        let entries = cards(self, d, drafts);
        let list = Arc::new(Listing {
            revision: d.picker_revision,
            tab: self.tab,
            drafts: if self.tab == Tab::Automation {
                drafts.clone()
            } else {
                BTreeMap::new()
            },
            numbers: ordinals(d, &entries),
            entries,
        });
        self.listing = Some(Arc::clone(&list));
        list
    }
}

/// Clips with the same name count up from the oldest, so a new one on top never
/// renumbers the others.
fn ordinals(d: &Pages, entries: &[Entry]) -> Vec<Option<usize>> {
    let mut names = HashMap::<_, usize>::new();
    for name in entries.iter().filter_map(|entry| entry.card(d).name()) {
        *names.entry(name).or_default() += 1;
    }
    names.retain(|_, count| *count > 1);
    names.values_mut().for_each(|count| *count = 0);
    let newer =
        entries.partition_point(|entry| d.playlist.picker.contains_key(&entry.card(d).id()));
    let mut numbers = vec![None; entries.len()];
    for i in (newer..entries.len()).chain((0..newer).rev()) {
        numbers[i] = entries[i].card(d).name().and_then(|name| {
            let n = names.get_mut(name)?;
            *n += 1;
            Some(*n)
        });
    }
    numbers
}

/// Automation from top to bottom, including rows without a point, which aren't
/// in the song yet.
fn automation(d: &Pages, drafts: &BTreeMap<String, (u64, u64)>) -> Vec<String> {
    let saved = &d.view.playlist_order;
    let waiting = drafts.keys().cloned().collect();
    let mut rows = d.playlist.playlist_order_with_drafts(saved, &waiting);
    rows.retain(|row| row.contains('/'));
    rows.sort_by_cached_key(|row| {
        let draft = drafts.get(row).filter(|_| !saved.contains(row));
        let card = || (d.playlist.card_number(&format!("automation:{row}")), 0);
        Reverse(draft.copied().unwrap_or_else(card))
    });
    rows
}

/// The open tab from top to bottom. MIDI clips that were never numbered stay put
/// while the window is open, wherever they are placed.
fn cards(rack: &mut Rack, d: &Pages, drafts: &BTreeMap<String, (u64, u64)>) -> Vec<Entry> {
    let saved = &d.view.picker;
    match rack.tab {
        Tab::Midi => {
            let mut clips = HashMap::new();
            for (i, clip) in d.view.midi_clips().enumerate() {
                clips.entry(clip.pattern.as_str()).or_insert(i);
            }
            let clip = |id: &String| clips.get(id.strip_prefix("midi:")?).copied();
            let order = &mut rack.midi_order;
            order.retain(|id| clip(id).is_some());
            let seen: BTreeSet<_> = order.iter().cloned().collect();
            order.extend(saved.midi.iter().filter(|id| !seen.contains(*id)).cloned());
            d.playlist.sort_cards(order);
            order.iter().filter_map(clip).map(Entry::Midi).collect()
        }
        Tab::Audio => {
            let tracks: HashMap<_, _> = d
                .view
                .tracks
                .iter()
                .enumerate()
                .map(|(i, t)| (t.id.as_str(), i))
                .collect();
            let clips: HashMap<_, _> = d
                .view
                .audio
                .iter()
                .enumerate()
                .map(|(i, a)| (a.id.as_str(), i))
                .collect();
            let card = |id: &String| {
                let Some(clip) = id.strip_prefix("clip:") else {
                    let track = tracks.get(id.strip_prefix("audio:")?)?;
                    return Some(Entry::Audio(*track, None));
                };
                let i = *clips.get(clip)?;
                let track = &d.view.audio[i].track;
                Some(Entry::Audio(*tracks.get(track.as_str())?, Some(i)))
            };
            saved.audio.iter().filter_map(card).collect()
        }
        Tab::Automation => automation(d, drafts)
            .into_iter()
            .map(Entry::Curve)
            .collect(),
    }
}

#[test]
fn picker_reuses_cards_until_their_order_or_drafts_change() -> anyhow::Result<()> {
    let score = json!({
        "tracks":{
            "loop":{"kind":"audio","name":"Loop","position":0},
            "take":{"kind":"audio","name":"Take","position":1}
        },
        "playlist":{
            "patterns":{"a":{"name":"Keys","events":{}},"b":{"name":"Keys","events":{}}},
            "automation":{"loop":{"gain":{"points":[[0,1.0]]},"pan":{"points":[[0,0.5]]}}}
        }
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut pages = Pages::new(score.clone(), clock, view)?;
    let revision = pages.revision;
    let mut rack = Rack::default();
    let mut drafts = BTreeMap::new();
    let midi = rack.listing(&pages, &drafts);
    assert_eq!(midi.numbers, [Some(1), Some(2)]);
    assert_eq!(midi.entries[1].card(&pages).id(), "midi:b");
    assert!(Arc::ptr_eq(&midi, &rack.listing(&pages, &drafts)));
    for tab in [Tab::Audio, Tab::Automation] {
        rack.tab = tab;
        let saved = rack.listing(&pages, &drafts);
        let card = saved.entries[1].card(&pages).id();
        let edits = pages
            .playlist
            .move_card_edits(&pages.score, &pages.clock, &card, None)?;
        let inverse = pages.preview_picker(&edits)?.unwrap();
        let ordered = rack.listing(&pages, &drafts);
        assert_eq!(ordered.entries[0].card(&pages).id(), card);
        assert!(Arc::ptr_eq(&ordered, &rack.listing(&pages, &drafts)));
        let expected = philoop_music::project_edits(&score, &edits)?;
        assert_eq!(pages.score, expected);
        assert_eq!(
            pages.playlist,
            philoop_music::playlist::Playlist::read(&expected)?
        );
        assert_eq!(
            pages.view,
            philoop::PlaylistView::new(&pages.clock, &expected)?
        );
        assert_eq!(pages.revision, revision);
        pages.preview_picker(&inverse)?.unwrap();
        assert_eq!(pages.score, score);
        assert_eq!(
            rack.listing(&pages, &drafts).entries[1].card(&pages).id(),
            card
        );
    }
    drafts.insert("take/gain".into(), (1, 1));
    let with_draft = rack.listing(&pages, &drafts);
    assert_eq!(
        with_draft.entries[0].card(&pages).id(),
        "automation:take/gain"
    );
    drafts.clear();
    assert_eq!(rack.listing(&pages, &drafts).entries.len(), 2);
    assert!(pages
        .preview_picker(&[json!({"path":["playlist","picker","audio:loop"],"value":-1})])
        .is_err());
    assert_eq!(pages.score, score);
    Ok(())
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
        let tab = self.editor.playlist.rack.tab;
        let top = rect(bar.left(), bar.bottom(), bar.width(), HEIGHT);
        self.picker_plus(ui, d, tab, top.shrink2(vec2(5., 2.)));
        let list = Rect::from_min_max(top.left_bottom(), bounds.max);
        self.editor.playlist.rack.cards.clear();
        if !list.is_positive() {
            return;
        }
        let state = &mut self.editor.playlist;
        let listing = state.rack.listing(d, &state.automation.drafts);
        let entries = &listing.entries;
        let mut body = ui.new_child(UiBuilder::new().max_rect(list));
        body.set_clip_rect(ui.clip_rect().intersect(list));
        body.spacing_mut().item_spacing.y = 0.;
        let mut area = ScrollArea::vertical()
            .id_salt(("picker-list", tab as u8))
            .drag_to_scroll(false);
        let place = |id: &String| entries.iter().position(|entry| entry.card(d).id() == *id);
        let seen = state.rack.top.take();
        let seen = seen.filter(|top| top.count != entries.len());
        if let Some(i) = state.rack.reveal.as_ref().and_then(place) {
            area = area.vertical_scroll_offset(((i + 1) as f32 * HEIGHT - list.height()).max(0.));
            state.rack.reveal = None;
        } else if let Some((i, top)) = seen.and_then(|top| Some((place(&top.card)?, top))) {
            let moved = i as f32 - top.index as f32;
            area = area.vertical_scroll_offset(top.offset + moved * HEIGHT);
        }
        let scroll = area.show_rows(&mut body, HEIGHT, entries.len(), |ui, range| {
            for i in range {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
                let r = r.shrink2(vec2(5., 2.));
                let card = entries[i].card(d);
                let id = card.source();
                self.editor
                    .playlist
                    .rack
                    .cards
                    .push((r.intersect(ui.clip_rect()), id.to_owned()));
                let key = card.key(d);
                self.pages.probe(&key, r.center());
                ui.push_id(&key, |ui| {
                    self.picker_card(ui, s, d, card, r, listing.numbers[i])
                });
            }
        });
        let offset = scroll.state.offset.y;
        let index = (offset / HEIGHT) as usize;
        let first = entries.get(index).filter(|_| index > 0);
        self.editor.playlist.rack.top = first.map(|entry| Top {
            card: entry.card(d).id(),
            index,
            count: entries.len(),
            offset,
        });
        if let Some((id, _)) = self.editor.playlist.rack.drag.clone() {
            let saved = match tab {
                Tab::Midi => return,
                Tab::Audio => &d.view.picker.audio,
                Tab::Automation => &d.view.picker.automation,
            };
            if !saved.contains(&id) {
                return;
            }
            let cards: Vec<_> = entries.iter().map(|entry| entry.card(d).id()).collect();
            let above = |gap: usize| {
                let mut higher = cards[..gap].iter().rev();
                higher.find(|card| **card != id && saved.contains(card))
            };
            let from = cards.iter().position(|card| *card == id);
            self.drag_order(ui, d, &scroll, HEIGHT, cards.len(), |gap| {
                let below = above(gap);
                (below != above(from?)).then(|| move_card(&id, below))
            });
        }
    }

    /// The + stays above the cards, so a long list never scrolls it away.
    fn picker_plus(&mut self, ui: &mut Ui, d: &Pages, tab: Tab, r: Rect) {
        let action = match tab {
            Tab::Midi => "New MIDI clip",
            Tab::Audio => "New audio clip",
            Tab::Automation => "New automation clip",
        };
        if ui.is_rect_visible(r) {
            self.pages.probe("picker-empty", r.center());
        }
        if self.plus_button(ui, r, ("new", tab as u8), action) {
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
            st.rack.reveal = None;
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
            st.rack.reveal = Some(format!("midi:{id}"));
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
                self.playlist_step(d, card_step(d, &card.id(), delta < 0.));
            }
        }
        let drawn = match card {
            Card::Midi(clip) => {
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
                preview::midi(&p, body, ink, d, clip, s.meter.bar())
            }
            Card::Audio(_, a) => {
                label.max.x = ctrl.left();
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
                label.max.x = ctrl.left();
                self.picker_curve_controls(ui, d, row, ctrl);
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
            let label = match card {
                Card::Midi(clip) => &clip.name,
                _ => source,
            };
            self.editor.playlist.rack.drag = Some((card.id(), label.into()));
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
                let mixer = ui.button("Show in Mixer");
                self.pages.probe("picker-show-mixer", mixer.rect.center());
                if mixer.clicked() {
                    self.inspect_mixer(source);
                    ui.close_menu();
                }
                self.playlist_track_menu(ui, d, t);
                self.playlist_row_menu(ui, d, |down| card_step(d, &card.id(), down));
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
                self.playlist_row_menu(ui, d, |down| card_step(d, &card.id(), down));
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

    fn picker_curve_controls(&mut self, ui: &mut Ui, d: &Pages, id: &str, ctrl: Rect) {
        let p = ui.painter().clone();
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
