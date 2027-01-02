use super::*;

#[test]
fn a_picker_card_opens_the_selected_midi_route_without_editing_the_song() {
    let mut d = open();
    let old = token(&d);
    d.right_click(at(&d, "picker-midi-kick.2"));
    d.pause();
    click(&mut d, "picker-show-routing");
    d.pause();
    assert!(d.app.editor.windows.is_visible(&Win::Routing));
    assert!(at(&d, "routing-open-midi/kick.2").is_finite());
    assert_eq!(token(&d), old);
}

#[test]
fn same_named_picker_cards_keep_their_order_when_unplaced_and_placed_again() {
    let mut d = open();
    let first = at(&d, "picker-midi-kick.1");
    let second = at(&d, "picker-midi-kick.2");
    assert_eq!(midi(&d, "kick.1").name, midi(&d, "kick.2").name);
    let check = |d: &mut Desktop| {
        d.app.pages.probes.clear();
        d.frame(vec![]);
        assert_eq!(at(d, "picker-midi-kick.1"), first);
        assert_eq!(at(d, "picker-midi-kick.2"), second);
    };
    let old = token(&d);
    d.tap(spot(&d, 1, TICKS / 2.));
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(midi(&d, "midi/kick.1").notes, 3);
    check(&mut d);
    let old = token(&d);
    d.sweep(first, spot(&d, 5, 3. * TICKS), Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 5), [11520]);
    assert!(data(&d).view.unplaced.is_empty());
    check(&mut d);
}

#[test]
fn picker_midi_places_linked_copies_even_when_the_instrument_rack_is_hidden() {
    let mut d = open();
    assert!(!d.app.editor.rack_rect.is_positive());
    let pattern = data(&d).playlist.placements["kick.1"].pattern.clone();
    let key = format!("picker-midi-{pattern}");
    let old = token(&d);
    d.sweep(at(&d, &key), spot(&d, 5, TICKS), Modifiers::NONE);
    settle(&mut d, &old);
    let old = token(&d);
    d.tap(spot(&d, 5, TICKS * 3.));
    settle(&mut d, &old);
    let list = &data(&d).playlist;
    let mut ticks: Vec<_> = list
        .placements
        .values()
        .filter(|p| p.row == Some(5) && p.pattern == pattern && p.track == "kick")
        .map(|p| p.tick)
        .collect();
    ticks.sort_unstable();
    assert_eq!(ticks, [3840, 11520]);
    assert!(list.linked("kick.1"));
    d.pause();
    pages::double_click(&mut d, &key);
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    d.key(Key::F12, Modifiers::NONE);
    undo(&mut d);
    undo(&mut d);
    assert!(!data(&d)
        .playlist
        .placements
        .values()
        .any(|p| p.row == Some(5)));
}

#[test]
fn midi_previews_follow_each_parts_visible_notes_and_select_the_instrument() {
    let mut d = open();
    pages::double_click(&mut d, "picker-midi-kick.1");
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(!d.app.pages.probes.contains_key("rack-preview-snare"));
    let previews = |d: &mut Desktop, expected: &[&str]| {
        d.app.pages.probes.clear();
        d.frame(vec![]);
        for id in ["kick", "snare", "hat", "keys", "pad"] {
            let key = format!("midi-preview-{id}");
            assert_eq!(
                d.app.pages.probes.contains_key(&key),
                expected.contains(&id),
                "{id}"
            );
            if expected.contains(&id) {
                assert!(d.app.editor.rack_rect.contains(at(d, &key)));
                assert!((at(d, &key).y - at(d, &format!("midi-part-{id}")).y).abs() < 2.);
            }
        }
    };
    previews(&mut d, &["kick"]);
    let old = token(&d);
    d.app.edit(
        json!({"op":"notes","clip":"kick.1","instrument":"snare","set":{
            "tap":{"tick":960,"duration":240,"pitch":60,"velocity":100},
            "echo":{"tick":2880,"duration":240,"pitch":60,"velocity":85}
        }}),
    );
    settle(&mut d, &old);
    previews(&mut d, &["kick", "snare"]);
    let mut notes = json!({});
    for (i, pitch) in [60, 64, 67, 72, 69, 67, 64, 62].into_iter().enumerate() {
        notes[format!("key-{i}")] =
            json!({"tick":i*480,"duration":420,"pitch":pitch,"velocity":90});
    }
    let old = token(&d);
    d.app
        .edit(json!({"op":"notes","clip":"kick.1","instrument":"keys","set":notes}));
    settle(&mut d, &old);
    previews(&mut d, &["kick", "snare", "keys"]);
    let old = token(&d);
    click(&mut d, "midi-preview-keys");
    assert_eq!(d.app.editor.track, "keys");
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(token(&d), old);
    pages::motion::Film("part-previews", 0).snap(&mut d, "");
    d.app
        .edit(json!({"op":"notes","clip":"kick.1","instrument":"snare","remove":["tap","echo"]}));
    settle(&mut d, &old);
    previews(&mut d, &["kick", "keys"]);
    undo(&mut d);
    previews(&mut d, &["kick", "snare", "keys"]);
    let old = token(&d);
    d.app
        .edit(json!({"op":"trim_clip","clip":"kick.1","length":960}));
    settle(&mut d, &old);
    previews(&mut d, &["kick", "keys"]);
}

#[test]
fn selecting_and_opening_an_unused_instrument_adds_no_notes_or_edits() {
    let mut d = open();
    pages::double_click(&mut d, "picker-midi-kick.1");
    let old = token(&d);
    click(&mut d, "rack-name-pad");
    assert_eq!(d.app.editor.track, "pad");
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.1".into()));
    assert_eq!(token(&d), old);
    d.pause();
    pages::double_click(&mut d, "rack-name-pad");
    pages::saved(&mut d);
    assert_eq!(
        d.app.editor.windows.focused(),
        Some(&Win::Instrument("pad".into()))
    );
    assert_eq!(d.app.editor.track, "pad");
    assert_eq!(midi(&d, "kick.1").instruments, ["kick"]);
    assert_eq!(token(&d), old);
}

#[test]
fn the_picker_creates_a_midi_clip_and_the_rack_loads_wav_as_an_instrument() {
    let mut d = super::super::untitled::launch();
    let old = token(&d);
    let picker = d.app.editor.picker_rect;
    assert!(!d.app.pages.probes.contains_key("picker-add"));
    for (i, key) in ["picker-MIDI", "picker-Audio", "picker-Automation"]
        .into_iter()
        .enumerate()
    {
        let center = picker.left() + (i as f32 + 0.5) * picker.width() / 3.;
        assert!((at(&d, key).x - center).abs() < 3., "{key}");
    }
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.editor.focus, Focus::Clip("midi/midi.1".into()));
    blank_pattern(&d, "midi.1");
    assert!(data(&d).view.tracks.is_empty());
    assert!(data(&d).playlist.placements.is_empty());
    assert!(data(&d).view.clips.is_empty());
    assert!(at(&d, "picker-midi-midi.1").is_finite());
    d.key(Key::F12, Modifiers::NONE);
    pages::show_rack(&mut d);
    let path = d.dir.path().join("hit.wav");
    wav(&path, 4800, 0.2);
    let old = token(&d);
    d.files(Some(at(&d, "rack-drop")), &[path], true);
    settle(&mut d, &old);
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(data(&d).view.tracks.len(), 1);
    let track = &data(&d).view.tracks[0];
    assert!(track.instrument.as_ref().unwrap().sample.is_some());
    assert!(d
        .app
        .editor
        .rack_rect
        .contains(at(&d, &format!("rack-name-{}", track.id))));
}

#[test]
fn every_picker_tab_starts_with_the_same_plus_button_as_the_mixer() {
    let mut d = super::super::untitled::launch();
    front(&mut d);
    let mut film = pages::motion::Film("plus", 0);
    let mut look = |d: &mut Desktop, key: &str, action: &str| {
        let center = at(d, key);
        [HOLD, center].map(|pointer| {
            d.pause();
            d.motion(pointer);
            film.snap(d, "");
            let shapes = d.frame_output(vec![], false).shapes;
            let named = shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == action));
            assert_eq!(named, pointer == center, "{action}");
            let button = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.rect.center().distance(center) < 0.5 => Some(r.rect),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {action}"));
            shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Rect(r) if r.rect == button => {
                        Some((String::new(), 0., [r.fill, r.stroke.color]))
                    }
                    Shape::Text(t) if button.contains(t.pos) => {
                        let style = &t.galley.job.sections[0].format;
                        let text = t.galley.text().to_owned();
                        Some((text, style.font_id.size, [style.color; 2]))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let mixer = look(&mut d, "mixer-append-insert", "Add empty insert");
    assert_ne!(mixer[0], mixer[1]);
    for drawn in &mixer {
        let text: Vec<_> = drawn.iter().filter(|(t, ..)| !t.is_empty()).collect();
        assert!(matches!(text[..], [(plus, ..)] if plus == egui_phosphor::regular::PLUS));
    }
    for (tab, action) in [
        ("picker-MIDI", "New MIDI clip"),
        ("picker-Audio", "New audio clip"),
        ("picker-Automation", "New automation clip"),
    ] {
        click(&mut d, tab);
        assert_eq!(look(&mut d, "picker-empty", action), mixer, "{action}");
    }
}

#[test]
fn picker_cards_show_every_clip_as_on_with_no_light_to_switch_it_off() {
    let mut d = super::super::untitled::launch();
    front(&mut d);
    let mut film = pages::motion::Film("cards", 0);
    let mut edges = vec![];
    for (tab, name) in [
        ("MIDI", "MIDI clip 1"),
        ("Audio", "Audio clip 1"),
        ("Automation", "Automation 1"),
    ] {
        click(&mut d, &format!("picker-{tab}"));
        let old = token(&d);
        click(&mut d, "picker-empty");
        settle(&mut d, &old);
        d.frame(vec![Input::PointerGone]);
        film.snap(&mut d, "");
        let picker = d.app.editor.picker_rect;
        let shapes = d.frame_output(vec![], false).shapes;
        assert!(
            !shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Circle(c) if picker.contains(c.center))),
            "{tab}"
        );
        let title = shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == name && picker.contains(t.pos) => Some(t.pos),
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {name}"));
        edges.push(title.x);
        let old = token(&d);
        d.tap(title + vec2(6., 6.));
        d.right_click(title + vec2(6., 6.));
        d.key(Key::Escape, Modifiers::NONE);
        d.pause();
        assert_eq!(token(&d), old, "{tab}");
    }
    assert!(edges.iter().all(|x| *x == edges[0]), "{edges:?}");
}

#[test]
fn an_audio_card_shows_its_channel_strip_in_the_mixer() {
    let mut d = super::super::untitled::launch();
    front(&mut d);
    click(&mut d, "picker-Audio");
    let old = token(&d);
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    let id = data(&d).view.tracks[0].id.clone();
    let old = token(&d);
    d.right_click(at(&d, &format!("rack-name-{id}")));
    d.pause();
    click(&mut d, "picker-show-mixer");
    d.pause();
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::Mixer));
    assert_eq!(token(&d), old);
    click(&mut d, &format!("mixer-mute-{id}"));
    settle(&mut d, &old);
    assert!(data(&d).view.tracks[0].strip.mute);
}

#[test]
fn edit_a_picker_clip_before_placing_it_and_paint_full_copies_after_trimming() {
    let mut d = super::super::untitled::with_sampler();
    let old = token(&d);
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    pages::double_click(&mut d, "picker-midi-midi.1");
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/midi.1"));
    draw_note(&mut d, 60);
    let view = &data(&d).view;
    assert!(view.clips.is_empty());
    assert_eq!(view.unplaced.len(), 1);
    assert_eq!(view.unplaced[0].notes, 1);
    assert_eq!(view.unplaced[0].instruments, ["sampler"]);
    front(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 3, 100.));
    settle(&mut d, &old);
    assert!(data(&d).view.unplaced.is_empty());
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    let first = &data(&d).view.clips[0];
    assert_eq!(first.pattern, "midi.1");
    assert_eq!(first.notes, 1);
    let id = first.id.clone();
    let old = token(&d);
    d.app
        .edit(json!({"op":"trim_clip","clip":id,"offset":960,"length":1920}));
    settle(&mut d, &old);
    click(&mut d, "picker-midi-midi.1");
    d.key(Key::B, Modifiers::NONE);
    let old = token(&d);
    d.sweep(
        spot(&d, 4, 100.),
        spot(&d, 4, 2. * TICKS + 100.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 4), [0, 3840, 7680]);
    assert_eq!(data(&d).playlist.patterns.len(), 1);
    for c in &data(&d).view.clips {
        assert!(c.linked);
        assert_eq!(c.pattern, "midi.1");
        if c.id == id {
            assert_eq!((c.offset, c.length), (960, 1920));
        } else {
            assert_eq!((c.offset, c.length), (0, 3840));
            assert_eq!(data(&d).view.miniatures[&c.id].len(), 1);
        }
    }
    undo(&mut d);
    assert!(on_track(&d, 4).is_empty());
    assert_eq!(data(&d).view.clips.len(), 1);
}

#[test]
fn only_the_picker_deletes_the_notes_after_the_last_placement_is_removed() {
    let mut d = super::super::untitled::with_sampler();
    new_midi(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 1, 100.));
    settle(&mut d, &old);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    d.key(Key::F7, Modifiers::NONE);
    d.pause();
    draw_note(&mut d, 60);
    front(&mut d);
    let card = "picker-midi-midi.1";
    let old = token(&d);
    d.right_click(at(&d, card));
    click(&mut d, "picker-delete-midi");
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    d.key(Key::Escape, Modifiers::NONE);
    d.tap(spot(&d, 1, TICKS / 2.));
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &old);
    assert!(data(&d).view.clips.is_empty());
    assert_eq!(data(&d).view.unplaced[0].notes, 1);
    pages::double_click(&mut d, card);
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/midi.1"));
    assert!(at(&d, "midi-preview-sampler").is_finite());
    front(&mut d);
    let old = token(&d);
    d.sweep(at(&d, card), spot(&d, 2, TICKS), Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 2), [3840]);
    assert_eq!(data(&d).view.clips[0].notes, 1);
    assert_eq!(data(&d).view.clips[0].pattern, "midi.1");
    undo(&mut d);
    let old = token(&d);
    d.right_click(at(&d, card));
    click(&mut d, "picker-delete-midi");
    settle(&mut d, &old);
    assert!(data(&d).view.midi_clips().next().is_none());
    assert!(data(&d).playlist.patterns.is_empty());
    undo(&mut d);
    assert_eq!(data(&d).view.unplaced[0].notes, 1);
    assert!(data(&d).playlist.placements.is_empty());
}

#[test]
fn the_rack_opens_instruments_without_mixer_or_routing_controls() {
    let mut d = open();
    pages::show_rack(&mut d);
    let old = token(&d);
    click(&mut d, "rack-name-kick");
    assert_eq!(d.app.editor.focus, Focus::Track("kick".into()));
    assert!(d.app.editor.clip.is_none());
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    d.pause();
    pages::double_click(&mut d, "rack-name-kick");
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("kick".into())));
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(token(&d), old);
    for name in [
        "rack-mute-kick",
        "rack-Pan-kick",
        "rack-Volume-kick",
        "rack-output-kick",
        "rack-mixer-kick",
    ] {
        assert!(!d.app.pages.probes.contains_key(name));
    }
}

#[test]
fn the_whole_rack_row_selects_and_reorders_without_rerouting() {
    let mut d = open();
    pages::show_rack(&mut d);
    let before = token(&d);
    let tracks = data(&d).view.tracks.clone();
    let left = d.app.editor.rack_rect.left() + 18.;
    let from = pos2(left, at(&d, "rack-name-snare").y);
    d.tap(from);
    assert_eq!(d.app.editor.track, "snare");
    assert_eq!(token(&d), before);
    let to = pos2(left, at(&d, "rack-name-kick").y - 8.);
    d.sweep(from, to, Modifiers::NONE);
    settle(&mut d, &before);
    assert_eq!(&data(&d).view.playlist_order[..2], ["snare", "kick"]);
    assert_eq!(data(&d).view.tracks, tracks);
    d.right_click(to);
    d.pause();
    assert!(!d.app.editor.windows.is_visible(&Win::Routing));
    assert!(d.app.pages.probes.contains_key("rack-open-instrument"));
}

#[test]
fn selecting_an_empty_instrument_never_creates_a_clip() {
    let mut d = super::super::untitled::with_sampler();
    assert!(texts(&mut d).iter().any(|text| text == "Lane 1"));
    assert!(!d.app.pages.probes.contains_key("playlist-lanes"));
    let old = token(&d);
    pages::show_rack(&mut d);
    click(&mut d, "rack-name-sampler");
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert!(data(&d).playlist.placements.is_empty());
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(d.app.editor.clip.is_none());
    assert!(!d.app.pages.probes.contains_key("rack-preview-sampler"));
    click(&mut d, "midi-new-clip");
    settle(&mut d, &old);
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/midi.1"));
    blank_pattern(&d, "midi.1");
    assert!(data(&d).playlist.placements.is_empty());
    d.key(Key::F12, Modifiers::NONE);
    pages::show_rack(&mut d);
    click(&mut d, "rack-name-sampler");
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(data(&d).view.clips.is_empty());
    assert_eq!(data(&d).view.unplaced.len(), 1);
    blank_pattern(&d, "midi.1");
}

#[test]
fn switching_the_picker_to_midi_stops_drawing_the_last_automation_curve() {
    let mut d = super::super::untitled::launch();
    add_automation(&mut d);
    click(&mut d, "picker-automation-/1");
    click(&mut d, "picker-MIDI");
    let old = token(&d);
    d.tap(spot(&d, 4, TICKS));
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert!(data(&d).playlist.patterns.is_empty());
    assert!(data(&d).playlist.placements.is_empty());
    assert!(data(&d).playlist.curves["1"].lane.clips.is_empty());
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    new_midi(&mut d);
    blank_pattern(&d, "midi.1");
    let old = token(&d);
    d.tap(spot(&d, 4, TICKS));
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 4), [3840]);
    assert_eq!(data(&d).playlist.placements.len(), 1);
    let clip = &data(&d).view.clips[0];
    assert_eq!(clip.pattern, "midi.1");
    blank_midi(&d, &clip.id, 4);
    assert!(data(&d).playlist.curves["1"].lane.clips.is_empty());
    front(&mut d);
    undo(&mut d);
    assert!(data(&d).playlist.placements.is_empty());
    blank_pattern(&d, "midi.1");
}

#[test]
fn free_lanes_keep_the_source_and_allow_mixed_clips_without_changing_the_mix() {
    let mut d = open();
    let path = d.dir.path().join("vox.wav");
    wav(&path, 48000, 0.2);
    let old = token(&d);
    d.files(
        Some(at(&d, "picker-Audio")),
        std::slice::from_ref(&path),
        true,
    );
    settle(&mut d, &old);
    assert!(data(&d).view.audio.is_empty());
    let track = data(&d)
        .playlist
        .audio_sources
        .keys()
        .next()
        .unwrap()
        .clone();
    let mix = data(&d).view.tracks.clone();
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(!d.app.editor.rack_rect.is_positive());
    assert!(d
        .app
        .editor
        .picker_rect
        .contains(at(&d, &format!("picker-source-{track}"))));
    click(&mut d, &format!("picker-source-{track}"));
    let old = token(&d);
    d.tap(spot(&d, 6, 0.));
    settle(&mut d, &old);
    let audio = data(&d).view.audio[0].clone();
    pages::show_rack(&mut d);
    click(&mut d, "rack-name-kick");
    front(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 5, 9. * TICKS));
    settle(&mut d, &old);
    let copy = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.id != audio.id)
        .unwrap()
        .clone();
    assert_eq!(copy.track, audio.track);
    assert_eq!(data(&d).score["clips"][&copy.id]["row"], 5);
    click(&mut d, "picker-MIDI");
    let pattern = data(&d).playlist.placements["kick.1"].pattern.clone();
    click(&mut d, &format!("picker-midi-{pattern}"));
    let old = token(&d);
    d.tap(spot(&d, 5, 8. * TICKS));
    settle(&mut d, &old);
    let (id, place) = data(&d)
        .playlist
        .placements
        .iter()
        .find(|(_, p)| p.track == "kick" && p.row == Some(5))
        .unwrap();
    let id = id.clone();
    assert_eq!(place.tick, 8 * 3840);
    assert_eq!(notes(&d, &id), notes(&d, "kick.1"));
    assert_eq!(place.pattern, pattern);
    let old = token(&d);
    d.sweep(
        spot(&d, 5, 8.5 * TICKS),
        spot(&d, 2, 8.5 * TICKS),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.placements[&id].row, Some(2));
    assert_eq!(data(&d).playlist.placements[&id].track, "kick");
    assert_eq!(data(&d).view.tracks, mix);
    undo(&mut d);
    assert_eq!(data(&d).playlist.placements[&id].row, Some(5));
    click(&mut d, "picker-Audio");
    click(&mut d, &format!("rack-preview-{}", audio.track));
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::AudioClip(audio.track)));
}

#[test]
fn dragging_an_instrument_out_of_the_rack_neither_places_nor_arms_a_clip() {
    let mut d = open();
    assert!(texts(&mut d).iter().any(|text| text == "Lane 7"));
    assert!(!d.app.pages.probes.contains_key("playlist-lanes"));
    let old = token(&d);
    let pattern = data(&d).playlist.placements["kick.1"].pattern.clone();
    click(&mut d, &format!("picker-midi-{pattern}"));
    pages::show_rack(&mut d);
    d.sweep(
        at(&d, "rack-name-snare"),
        spot(&d, 7, TICKS * 10.),
        Modifiers::NONE,
    );
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert!(on_track(&d, 7).is_empty());
    front(&mut d);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    d.tap(spot(&d, 7, TICKS * 10.));
    settle(&mut d, &old);
    assert!(data(&d)
        .playlist
        .placements
        .values()
        .any(|p| p.pattern == pattern && p.track == "kick" && p.row == Some(7) && p.tick == 38400));
    undo(&mut d);
    assert!(data(&d)
        .playlist
        .placements
        .values()
        .all(|p| p.row.is_none()));
}

#[test]
fn free_lane_audio_imports_land_on_the_chosen_row_and_can_move_without_retargeting() {
    let mut d = super::super::untitled::launch();
    let path = d.dir.path().join("vox.wav");
    wav(&path, 48000, 0.2);
    let old = token(&d);
    d.files(Some(spot(&d, 4, TICKS)), &[path], true);
    settle(&mut d, &old);
    let audio = data(&d).view.audio[0].clone();
    assert_eq!(data(&d).score["clips"][&audio.id]["row"], 4);
    let old = token(&d);
    d.sweep(
        at(&d, &format!("audio-{}", audio.id)),
        spot(&d, 1, 1.25 * TICKS),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(data(&d).score["clips"][&audio.id]["row"], 1);
    assert_eq!(data(&d).view.audio[0], audio);
    undo(&mut d);
    assert_eq!(data(&d).score["clips"][&audio.id]["row"], 4);
}
