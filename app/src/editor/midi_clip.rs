use super::*;
use philoop_music::playlist::Kind;

impl State {
    /// Keep the same source open across its first placement, last removal and undo.
    pub(super) fn follow_clip<'a>(
        &mut self,
        view: &'a philoop::PlaylistView,
    ) -> Option<&'a philoop::MidiClip> {
        let id = self.clip.as_ref()?;
        let clip = view.midi_clip(id).or_else(|| {
            let pattern = self.clip_pattern.as_ref()?;
            view.midi_clips().find(|c| c.pattern == *pattern)
        });
        let Some(clip) = clip else {
            self.clip = None;
            self.clip_pattern = None;
            self.part = None;
            self.windows.close(&Win::MidiClip);
            return None;
        };
        if clip.id != *id {
            if let Focus::Clip(target) | Focus::Notes { clip: target, .. } = &mut self.focus {
                if target == id {
                    target.clone_from(&clip.id);
                }
            }
            self.clip = Some(clip.id.clone());
        }
        if self.clip_pattern.as_ref() != Some(&clip.pattern) {
            self.clip_pattern = Some(clip.pattern.clone());
        }
        Some(clip)
    }
}

pub(super) fn active_part<'a>(
    d: &'a Pages,
    clip: &'a philoop::MidiClip,
    current: Option<&'a String>,
) -> Option<&'a String> {
    let in_rack = |id: &String| {
        d.view
            .tracks
            .iter()
            .any(|t| t.id == *id && t.kind == Kind::Instrument)
    };
    current
        .filter(|id| in_rack(id))
        .or_else(|| clip.instruments.first())
        .or_else(|| (!clip.track.is_empty()).then_some(&clip.track))
        .or_else(|| d.view.playlist_order.iter().find(|id| in_rack(id)))
}

impl Studio {
    pub(crate) fn toggle_midi_editor(&mut self, d: &Pages) {
        if self.editor.windows.focused() == Some(&Win::MidiClip)
            && self.editor.windows.state(&Win::MidiClip) != Some(windows::State::Minimized)
        {
            self.close_window(Win::MidiClip);
            return;
        }
        let selected = match &self.editor.focus {
            Focus::Clip(id) => Some(id),
            Focus::Notes { clip, .. } => Some(clip),
            _ => None,
        };
        let Some(clip) = selected
            .or(self.editor.clip.as_ref())
            .and_then(|id| d.view.midi_clip(id))
            .or_else(|| {
                d.view
                    .midi_clips()
                    .min_by_key(|c| !c.instruments.contains(&self.editor.track))
            })
        else {
            self.open_window(Win::MidiClip);
            return;
        };
        self.open_clip(&clip.id);
    }

    pub(crate) fn open_clip(&mut self, clip: &str) {
        let Some(d) = self.song.as_ref().and_then(|s| s.pages.as_ref()) else {
            return;
        };
        let Some(midi) = d.view.midi_clip(clip) else {
            return;
        };
        let current = self
            .editor
            .part
            .as_ref()
            .filter(|_| self.editor.clip.as_deref() == Some(clip));
        let instrument = active_part(d, midi, current).cloned();
        self.editor.part.clone_from(&instrument);
        self.editor.clip = Some(clip.into());
        self.editor.clip_pattern = Some(midi.pattern.clone());
        if let Some(id) = instrument {
            self.select_track(&id);
        }
        self.focus(Focus::Clip(clip.into()));
        self.open_window(Win::MidiClip);
    }

    pub(crate) fn show_instrument_rack(&mut self) {
        let selected = match &self.editor.focus {
            Focus::Clip(id) | Focus::Notes { clip: id, .. } => Some(id.clone()),
            _ => None,
        };
        if let Some(id) = selected {
            self.open_clip(&id);
        } else {
            self.open_window(Win::MidiClip);
        }
    }

    pub(super) fn midi_clip_editor(
        &mut self,
        ui: &mut Ui,
        bar: &mut TitleBar,
        s: &Song,
        d: &Pages,
    ) {
        let midi = self
            .editor
            .clip
            .as_deref()
            .and_then(|id| d.view.midi_clip(id));
        if bar.minimized() {
            bar.title(midi.map_or_else(
                || "MIDI clip editor".into(),
                |c| format!("MIDI clip - {}", c.name),
            ));
            return;
        }
        let r = ui.max_rect();
        self.pages.probe("midi-editor", r.center());
        self.pages.probe(
            "midi-editor-top",
            r.center_top() - vec2(0., crate::windows::BAR - 2.),
        );
        let max = (r.width() * 0.42).min(420.).floor();
        let min = 180_f32.min(max);
        let mut width = self.editor.rack_width.unwrap_or(224.).clamp(min, max);
        let split = |w| rect(r.left() + w, r.top(), DIVIDER, r.height());
        if let Some(next) = self.dock_divider(ui, "rack-divider", split, width, min..=max) {
            self.editor.rack_width = Some(next);
            width = next;
        }
        let divider = split(width);
        let rack = Rect::from_min_max(r.min, divider.left_bottom());
        self.editor.rack_rect = rack;
        self.instrument_rack(ui, d, rack, midi, s.meter);
        let roll = Rect::from_min_max(divider.right_top(), r.max);
        let mut grid = ui.new_child(UiBuilder::new().id_salt("midi-grid").max_rect(roll));
        grid.set_clip_rect(ui.clip_rect().intersect(roll));
        let Some(midi) = midi else {
            bar.title("MIDI clip editor");
            self.empty_midi_editor(&mut grid, d);
            return;
        };
        let status = if midi.linked {
            " (linked)"
        } else if !d.playlist.placements.contains_key(&midi.id) {
            " (unplaced)"
        } else {
            ""
        };
        let Some(current) = self.editor.part.as_ref() else {
            bar.title(format!("MIDI clip - {}{status}", midi.name));
            grid.painter().label(
                roll.center(),
                Align2::CENTER_CENTER,
                "Add an instrument with + in the rack.",
                13.,
                QUIET,
            );
            return;
        };
        bar.title(format!(
            "MIDI clip - {}  ›  {}{status}",
            midi.name,
            track_name(d, current)
        ));
        self.pages.probe("roll-body", roll.center());
        self.roll(&mut grid, bar, s, d, midi);
    }

    fn empty_midi_editor(&mut self, ui: &mut Ui, d: &Pages) {
        let center = ui.max_rect().center();
        ui.painter().label(
            center - vec2(0., 20.),
            Align2::CENTER_CENTER,
            "Create a MIDI clip to start editing.",
            13.,
            QUIET,
        );
        let button = ui.put(
            Rect::from_center_size(center + vec2(0., 16.), vec2(142., 30.)),
            Button::new("New MIDI clip"),
        );
        self.pages.probe("midi-new-clip", button.rect.center());
        if button.clicked() {
            self.picker_new_midi(d, true);
        }
    }
}
