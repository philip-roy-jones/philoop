use super::*;

/// The numbered lane an audio clip was put on. Without one it follows its source.
pub(super) fn audio_row(d: &Pages, id: &str) -> Option<u16> {
    philoop_music::playlist::clip_row(&d.score["clips"][id])
        .ok()
        .flatten()
}

pub(super) fn position(pick: &Pick, row: u16) -> Value {
    let path = match pick {
        Pick::Automation(source, id) => {
            return ac::op(
                source,
                ClipEdit::Row {
                    id: id.clone(),
                    row: Some(row),
                },
            )
        }
        Pick::Midi(id) => json!(["playlist", "placements", id, "row"]),
        Pick::Audio(id) => json!(["clips", id, "row"]),
    };
    json!({"op":"arrange","edits":[{"path":path,"value":row}]})
}

impl Rows {
    pub(super) fn source<'a>(&self, d: &'a Pages, pick: &Pick) -> Option<&'a philoop::TrackView> {
        let id = match pick {
            Pick::Midi(id) => d
                .view
                .clips
                .iter()
                .find(|c| c.id == *id)?
                .instruments
                .first()?,
            Pick::Audio(id) => &d.view.audio.iter().find(|a| a.id == *id)?.track,
            Pick::Automation(..) => return None,
        };
        d.view.tracks.get(*self.strips.get(id)?)
    }
}

impl Studio {
    pub(super) fn armed_length(&self, d: &Pages, bar: u64) -> u64 {
        let rack = &self.editor.playlist.rack;
        let length = if let Some(id) = &rack.midi {
            d.playlist.patterns.get(id).map(|p| p.length(bar))
        } else if let Some(row) = rack.armed.as_deref() {
            if row.starts_with('/') {
                Some(ac::curve_length(d, row, bar))
            } else if row.contains('/') {
                ac::row_lane(d, row).and_then(|lane| lane.clips(bar).first().map(|c| c.length))
            } else {
                rack.audio_clip(d, row)
                    .and_then(|id| d.view.audio.iter().find(|a| a.id == id))
                    .map(|a| (tick_of(d, a.end) - tick_of(d, a.start)).round() as u64)
                    .or_else(|| {
                        d.playlist
                            .audio_sources
                            .get(row)
                            .map(|a| tick_of(d, a.length(d.clock.rate())).round() as u64)
                    })
            }
        } else {
            None
        };
        length.unwrap_or(bar).max(1)
    }

    fn place_midi(&mut self, d: &Pages, ticks: &[u64], row: u16, open: bool) {
        let Some(pattern) = self.editor.playlist.rack.midi.as_deref() else {
            return;
        };
        let Some(track) = d.playlist.pattern_track(pattern) else {
            return;
        };
        let mut taken = BTreeSet::new();
        let mut placed = BTreeSet::new();
        let mut ops = vec![];
        for &tick in ticks {
            let id = fresh_placement_id(d, track, &mut taken);
            ops.push(json!({"op":"place_pattern","pattern":pattern,"tick":tick,"id":id,"row":row}));
            placed.insert(Pick::Midi(id));
        }
        if self.playlist_send(d, ops) {
            if let Some(Pick::Midi(id)) = placed.first() {
                self.editor.playlist.pending_midi = Some(PendingMidi {
                    id: id.clone(),
                    edit: open,
                });
            }
            self.editor.playlist.pending_selection = Some(placed);
        }
    }

    pub(super) fn place_channel(&mut self, d: &Pages, n: u16, ticks: &[u64], open: bool) {
        if n as usize > LANES || ticks.is_empty() {
            return;
        }
        let rack = &self.editor.playlist.rack;
        if rack.midi_tab() {
            self.place_midi(d, ticks, n, open);
            return;
        }
        let Some(source) = rack.armed.as_deref() else {
            self.playlist_refuse("Choose a clip in the Playlist first");
            return;
        };
        let mut taken = BTreeSet::new();
        let mut placed = BTreeSet::new();
        let mut ops = vec![];
        let first_curve = ac::row_lane(d, source).and_then(|lane| {
            lane.clips(Meter::read(&d.score).ok()?.bar())
                .first()
                .map(|c| c.id.clone())
        });
        let audio = rack.audio_clip(d, source);
        for &tick in ticks {
            let new = if let Some(clip) = audio {
                let Some((id, op)) =
                    audio_copy_with_id(d, clip, source, frame_of(d, tick), &mut taken)
                else {
                    return;
                };
                ops.push(op);
                Pick::Audio(id)
            } else if d.playlist.audio_sources.contains_key(source) {
                let id =
                    if d.score["clips"].get(source).is_none() && taken.insert(source.to_owned()) {
                        source.to_owned()
                    } else {
                        fresh_audio_id(d, source, &mut taken)
                    };
                ops.push(json!({"op":"place_audio","id":id,"track":source,"start":frame_of(d,tick),"row":n}));
                placed.insert(Pick::Audio(id));
                continue;
            } else if source.starts_with('/') {
                let id = ac::fresh_id(d, source, &mut taken);
                ops.push(ac::place_curve(d, source, id.clone(), tick));
                Pick::Automation(source.into(), id)
            } else if source.contains('/') {
                let Some(id) = &first_curve else {
                    self.playlist_refuse("Draw a curve on the lane to create its first clip");
                    return;
                };
                let new_id = ac::fresh_id(d, source, &mut taken);
                ops.push(ac::op(
                    source,
                    ClipEdit::Duplicate {
                        id: id.clone(),
                        tick,
                        new_id: new_id.clone(),
                        linked: false,
                    },
                ));
                Pick::Automation(source.into(), new_id)
            } else {
                self.open_window(Win::AudioClip(source.to_owned()));
                return;
            };
            ops.push(position(&new, n));
            placed.insert(new);
        }
        if self.playlist_send(d, ops) {
            self.editor.playlist.pending_selection = Some(placed);
        }
    }

    pub(super) fn rack_drag(&mut self, ui: &Ui, s: &Song, d: &Pages, v: &View) {
        let Some((_, label)) = self.editor.playlist.rack.drag.clone() else {
            return;
        };
        let (pointer, released, down, alt) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_released(),
                i.pointer.primary_down(),
                i.modifiers.alt,
            )
        });
        if released || !down {
            self.editor.playlist.rack.drag = None;
        }
        let Some(at) = pointer.filter(|at| v.grid.contains(*at)) else {
            return;
        };
        if down {
            self.playlist_autoscroll(ui, v, at);
        }
        let row = v.track(at.y);
        if usize::from(row) > LANES {
            return;
        }
        let start = floor(v.tick(at.x), self.playlist_unit(s, v, alt));
        let len = self.armed_length(d, s.meter.bar());
        let r = v.clip(row, [start as f64, (start + len) as f64]);
        let p = ui.painter().with_clip_rect(v.grid);
        p.block(r, 2, ACCENT.gamma_multiply(0.3));
        p.outline(r, 2, ACCENT);
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        self.hint(format!(
            "{}   {}   {}",
            label,
            d.playlist.lane_label(row),
            when(s.meter, start as f64)
        ));
        if released && !self.editing_paused() {
            self.place_channel(d, row, &[start], false);
        }
    }
}
