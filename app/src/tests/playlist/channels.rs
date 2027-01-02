use super::*;

fn close_rack(d: &mut Desktop) {
    d.app.close_window(Win::MidiClip);
    d.pause();
}

fn check_rack(d: &mut Desktop, rows: &[&str]) {
    pages::show_rack(d);
    headers(d, rows);
    close_rack(d);
}

fn headers(d: &Desktop, rows: &[&str]) {
    assert_eq!(&data(d).view.playlist_order[..rows.len()], rows);
    let start = at(d, &format!("rack-name-{}", rows[0]));
    let height = at(d, &format!("rack-name-{}", rows[1])).y - start.y;
    assert!(height > 0.);
    for (i, id) in rows.iter().enumerate() {
        let p = at(d, &format!("rack-name-{id}"));
        assert_eq!(p, start + vec2(0., i as f32 * height), "{id}");
    }
}

#[test]
fn shift_wheel_reorders_instruments_across_automation_without_moving_their_clips() {
    let mut d = open();
    let old = token(&d);
    d.app.edit(
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":[[0,0.8]]}}),
    );
    settle(&mut d, &old);
    let original = at(&d, "clip-kick.1");
    pages::show_rack(&mut d);
    let old = token(&d);
    d.motion(at(&d, "rack-name-kick"));
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., -1.),
        modifiers: Modifiers::SHIFT,
    }]);
    settle(&mut d, &old);
    assert!(at(&d, "rack-name-snare").y < at(&d, "rack-name-kick").y);
    assert_eq!(
        &data(&d).view.playlist_order[..3],
        ["kick/gain", "snare", "kick"]
    );
    close_rack(&mut d);
    assert_eq!(at(&d, "clip-kick.1"), original);
    undo(&mut d);
    undo(&mut d);
    check_rack(&mut d, &["kick", "snare", "hat"]);
}

#[test]
fn mixer_folds_leave_source_headers_clips_and_selection_in_place() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    let sources = ["kick", "snare", "hat", "keys", "pad", "bass", "pluck"];
    check_rack(&mut d, &sources);
    d.tap_with(spot(&d, 1, TICKS / 2.), Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.1".into()));
    d.key(Key::A, Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked().len(), 32);
    d.key(Key::Escape, Modifiers::NONE);
    assert!(d.app.playlist_picked().is_empty());
    pages::show_rack(&mut d);
    headers(&d, &sources);
    for key in [
        "rack-name-drums",
        "rack-name-kit",
        "rack-fold-drums",
        "rack-fold-kit",
    ] {
        assert!(!d.app.pages.probes.contains_key(key), "{key}");
    }
    d.tap(at(&d, "rack-name-kick"));
    assert_eq!(d.app.editor.track, "kick");
    assert_eq!(d.app.editor.focus, Focus::Track("kick".into()));
    close_rack(&mut d);
    assert_eq!(hear(&mut d), original);
}

#[test]
fn a_playlist_move_and_nested_mixer_folds_survive_reopen_and_undo_independently() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    let old = token(&d);
    d.app
        .edit(json!({"op":"move_playlist_track","track":"keys","to":1}));
    settle(&mut d, &old);
    check_rack(&mut d, &["kick", "keys", "snare", "hat"]);
    d.save_song();
    let Desktop { app, dir } = d;
    drop(app);
    let app = Studio::start(
        &Context::default(),
        json!({"op":"open","path":dir.path().join("test.phlp"),"work_root":dir.path().join("Working")}),
        Output::Manual,
    ).unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|s| !s.opening() && s.song.is_some());
    front(&mut d);
    check_rack(&mut d, &["kick", "keys", "snare", "hat"]);
    assert_eq!(hear(&mut d), original);
    undo(&mut d);
    check_rack(&mut d, &["kick", "snare", "hat", "keys"]);
    assert!(data(&d).view.tracks[0].folded);
    assert!(data(&d).view.tracks[1].folded);
    undo(&mut d);
    assert!(!data(&d).view.tracks[0].folded);
    assert!(data(&d).view.tracks[1].folded);
    check_rack(&mut d, &["kick", "snare", "hat", "keys"]);
    assert_eq!(hear(&mut d), original);
}

#[test]
fn draw_and_drop_use_playlist_rows_even_with_a_folded_mixer_and_moved_audio_track() {
    let mut d = nested_drums();
    fold(&mut d, "drums");
    let pattern = data(&d).playlist.placements["kick.1"].pattern.clone();
    click(&mut d, &format!("picker-midi-{pattern}"));
    let old = token(&d);
    d.tap(spot(&d, 5, 100.));
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 5), [0]);
    assert_eq!(data(&d).view.playlist_order[4], "pad");
    assert!(data(&d)
        .playlist
        .placements
        .values()
        .any(|p| p.row == Some(5) && p.pattern == pattern));
    undo(&mut d);

    let path = d.dir.path().join("take.wav");
    wav(&path, 4800, 0.125);
    let old = token(&d);
    d.files(Some(spot(&d, 8, 0.)), std::slice::from_ref(&path), true);
    settle(&mut d, &old);
    let id = data(&d).view.audio[0].track.clone();
    assert_eq!(data(&d).view.playlist_order[7], id);
    let original = d.prefix(4800);
    let old = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"audio","id":"empty"}));
    settle(&mut d, &old);
    click(&mut d, "picker-Audio");
    let mut cards = data(&d).view.picker.audio.clone();
    assert_eq!(cards[0], "audio:empty");
    let header = at(&d, &format!("rack-name-{id}"));
    d.sweep(
        header,
        at(&d, "picker-empty-empty") - vec2(0., 10.),
        Modifiers::NONE,
    );
    pages::saved(&mut d);
    cards.reverse();
    assert_eq!(data(&d).view.picker.audio, cards);
    check_rack(&mut d, &["kick", "snare", "hat"]);
    assert_eq!(&data(&d).view.playlist_order[7..], [&id, "empty"]);
    assert_eq!(data(&d).view.tracks[9].id, id);
    assert_eq!(data(&d).view.tracks[9].outputs[0].bus, "backing");
    assert_eq!(hear(&mut d), original);

    assert_eq!(
        at(&d, &format!("audio-{}", data(&d).view.audio[0].id)).y,
        spot(&d, 8, 0.).y
    );
    assert_eq!(data(&d).playlist.placements["kick.1"].track, "kick");

    let old = token(&d);
    d.tap(spot(&d, 8, TICKS));
    settle(&mut d, &old);
    assert_eq!(data(&d).view.playlist_order.len(), 9);
    assert_eq!(data(&d).view.audio.len(), 2);
    for audio in &data(&d).view.audio {
        assert_eq!(audio.track, id);
        assert_eq!(at(&d, &format!("audio-{}", audio.id)).y, spot(&d, 8, 0.).y);
    }
    undo(&mut d);
    undo(&mut d);
    assert_eq!(
        at(&d, &format!("audio-{}", data(&d).view.audio[0].id)).y,
        spot(&d, 8, 0.).y
    );
}

#[test]
fn routing_and_deleting_a_bus_change_the_mix_without_moving_playlist_clips() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    let rows = ["kick", "snare", "hat", "keys"];
    let old = token(&d);
    d.key(Key::F8, Modifiers::NONE);
    d.pause();
    d.sweep(
        at(&d, "routing-cable-midi/kick.1-kit"),
        at(&d, "routing-input-backing"),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    d.key(Key::F8, Modifiers::NONE);
    d.frame(vec![]);
    check_rack(&mut d, &rows);
    let kick = data(&d)
        .view
        .routing_tracks()
        .find(|t| t.id == "midi/kick.1")
        .unwrap();
    assert_eq!(kick.outputs.len(), 1);
    assert_eq!(kick.outputs[0].bus, "backing");
    assert_eq!(data(&d).view.tracks[2].outputs[0].bus, "kit");
    assert_eq!(
        data(&d)
            .view
            .routing_tracks()
            .find(|t| t.id == "midi/kick.2")
            .unwrap()
            .outputs[0]
            .bus,
        "kit"
    );
    assert_ne!(original, hear(&mut d));
    undo(&mut d);
    fold(&mut d, "kit");
    let old = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"kit"}));
    settle(&mut d, &old);
    check_rack(&mut d, &rows);
    assert_eq!(data(&d).view.tracks[1].outputs[0].bus, "drums");
    assert_ne!(original, hear(&mut d));
    undo(&mut d);
    check_rack(&mut d, &rows);
    assert!(data(&d).view.tracks[1].folded);
    assert_eq!(data(&d).view.tracks[2].outputs[0].bus, "kit");
    assert_eq!(original, hear(&mut d));
}

#[test]
fn dragging_and_nudging_headers_across_groups_leave_mixer_strips_and_audio_unchanged() {
    let mut d = nested_drums();
    fold(&mut d, "kit");
    let original = d.prefix(4800);
    let mixer = data(&d).view.tracks.clone();
    pages::show_rack(&mut d);
    let from = at(&d, "rack-name-keys");
    let gap = at(&d, "rack-name-snare") - vec2(0., 8.);
    d.sweep(from, gap, Modifiers::NONE);
    pages::saved(&mut d);
    headers(&d, &["kick", "keys", "snare", "hat"]);
    close_rack(&mut d);
    assert_eq!(data(&d).view.tracks, mixer);
    assert_eq!(hear(&mut d), original);
    let old = token(&d);
    d.sweep(
        spot(&d, 2, TICKS / 2.),
        spot(&d, 5, TICKS / 2.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.placements["snare.1"].track, "snare");
    assert_eq!(data(&d).playlist.placements["snare.1"].row, Some(5));
    undo(&mut d);
    d.key(Key::Escape, Modifiers::NONE);
    pages::show_rack(&mut d);
    d.tap(at(&d, "rack-name-kick"));
    d.tap_with(at(&d, "rack-name-snare"), Modifiers::SHIFT);
    assert_eq!(
        d.app.editor.tracks,
        ["kick".into(), "keys".into(), "snare".into()].into()
    );
    d.tap_with(at(&d, "rack-name-keys"), Modifiers::COMMAND);
    assert_eq!(d.app.editor.tracks, ["kick".into(), "snare".into()].into());
    close_rack(&mut d);
    let old = token(&d);
    d.key(Key::G, Modifiers::COMMAND);
    pages::saved(&mut d);
    assert_eq!(token(&d), old);

    pages::show_rack(&mut d);
    d.tap(at(&d, "rack-name-snare"));
    close_rack(&mut d);
    for (key, rows) in [
        (Key::ArrowUp, ["kick", "snare", "keys", "hat"]),
        (Key::ArrowDown, ["kick", "keys", "snare", "hat"]),
    ] {
        let old = token(&d);
        d.key(key, Modifiers::ALT);
        settle(&mut d, &old);
        check_rack(&mut d, &rows);
        assert_eq!(d.app.editor.track, "snare");
        assert_eq!(data(&d).view.tracks, mixer);
    }
    assert_eq!(hear(&mut d), original);
    undo(&mut d);
    undo(&mut d);
    undo(&mut d);
    check_rack(&mut d, &["kick", "snare", "hat", "keys"]);
    assert_eq!(data(&d).view.tracks, mixer);
}

#[test]
fn channel_actions_follow_the_source_after_moving_it_in_the_rack() {
    let mut d = open();
    pages::show_rack(&mut d);
    d.tap(at(&d, "rack-name-snare"));
    close_rack(&mut d);
    let t = token(&d);
    d.key(Key::ArrowUp, Modifiers::ALT);
    settle(&mut d, &t);
    check_rack(&mut d, &["snare", "kick", "hat"]);
    assert_eq!(data(&d).view.tracks[1].id, "snare");
    assert_eq!(d.app.song.as_ref().unwrap().tracks[2].id, "snare");
    let t = token(&d);
    d.key(Key::B, Modifiers::COMMAND | Modifiers::SHIFT);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[2].name, "Snare #2");
    let cloned = data(&d).view.tracks[2].id.clone();
    check_rack(&mut d, &["snare", &cloned, "kick", "hat"]);
    let view = &data(&d).view;
    assert_eq!(
        view.clips
            .iter()
            .filter(|c| c.track == view.tracks[2].id)
            .count(),
        8
    );
    assert!(!data(&d).playlist.linked("snare.1"));
    hear(&mut d);
    undo(&mut d);
    pages::show_rack(&mut d);
    d.right_click(at(&d, "rack-name-snare"));
    click(&mut d, "track-menu-rename");
    let t = token(&d);
    d.rename_to("Rim");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[1].name, "Rim");
    close_rack(&mut d);
    undo(&mut d);
    pages::show_rack(&mut d);
    d.right_click(at(&d, "rack-name-snare"));
    let t = token(&d);
    click(&mut d, "track-menu-delete");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[1].id, "hat");
    headers(&d, &["kick", "hat", "keys"]);
    assert!(!data(&d).playlist.placements.contains_key("snare.1"));
    close_rack(&mut d);
    hear(&mut d);
    undo(&mut d);
    pages::show_rack(&mut d);
    let name = at(&d, "rack-name-snare");
    double(&mut d, name);
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("snare".into())));
    d.app.close_window(Win::Instrument("snare".into()));
    d.pause();
    d.right_click(name);
    click(&mut d, "rack-open-instrument");
    assert_eq!(
        d.app.editor.windows.front(),
        Some(&Win::Instrument("snare".into()))
    );
}

#[test]
fn rack_selection_skips_audio_tracks_shown_in_the_picker() {
    let mut d = open();
    for op in [
        json!({"op":"add_track","id":"vox","kind":"audio"}),
        json!({"op":"move_playlist_track","track":"kick","to":7}),
    ] {
        let old = token(&d);
        d.app.edit(op);
        settle(&mut d, &old);
    }
    assert_eq!(&data(&d).view.playlist_order[5..], ["pluck", "vox", "kick"]);
    pages::show_rack(&mut d);
    assert!(!d.app.pages.probes.contains_key("rack-name-vox"));
    d.tap(at(&d, "rack-name-pluck"));
    d.tap_with(at(&d, "rack-name-kick"), Modifiers::SHIFT);
    assert_eq!(d.app.editor.tracks, ["kick".into(), "pluck".into()].into());
    close_rack(&mut d);
    click(&mut d, "picker-Audio");
    assert!(d.app.editor.picker_rect.contains(at(&d, "rack-name-vox")));
    d.tap_with(at(&d, "rack-name-vox"), Modifiers::CTRL);
    assert_eq!(d.app.editor.tracks, ["vox".into()].into());
}

#[test]
fn rack_menus_reorder_instruments_without_changing_their_output() {
    let mut d = nested_drums();
    pages::show_rack(&mut d);
    d.right_click(at(&d, "rack-name-kick"));
    assert!(!d.app.pages.probes.contains_key("track-menu-group"));
    assert!(!d.app.pages.probes.contains_key("track-menu-output"));
    let old = token(&d);
    click(&mut d, "track-menu-down");
    settle(&mut d, &old);
    headers(&d, &["snare", "kick", "hat", "keys"]);
    assert_eq!(data(&d).view.tracks[2].id, "kick");
    assert_eq!(data(&d).view.tracks[2].outputs[0].bus, "kit");
    close_rack(&mut d);
    undo(&mut d);
    pages::show_rack(&mut d);
    click(&mut d, "rack-add");
    assert!(!d.app.pages.probes.contains_key("track-menu-add-bus"));
    assert!(!d.app.pages.probes.contains_key("track-menu-add-audio"));
    assert!(at(&d, "track-menu-sampler").is_finite());
    d.key(Key::Escape, Modifiers::NONE);
    close_rack(&mut d);
    let old = token(&d);
    pages::menu(&mut d, "ADD", "audio-track");
    settle(&mut d, &old);
    click(&mut d, "picker-Audio");
    let added = data(&d).view.tracks.last().unwrap();
    assert_eq!(added.kind, philoop_music::playlist::Kind::Audio);
    assert_eq!(data(&d).view.playlist_order[7], added.id);
    assert!(at(&d, &format!("rack-name-{}", added.id)).is_finite());
    undo(&mut d);
    assert_eq!(data(&d).view.playlist_order.len(), 7);
}

#[test]
fn header_instrument_menu_keeps_clips_and_effects() {
    let mut d = open();
    let original = d.reference();
    pages::show_rack(&mut d);
    d.right_click(at(&d, "rack-name-keys"));
    d.motion(at(&d, "track-menu-instrument"));
    d.pause();
    click(&mut d, "track-menu-sampler");
    pages::saved(&mut d);
    close_rack(&mut d);
    let track = &data(&d).view.tracks[3];
    assert!(track.instrument.as_ref().unwrap().sample.is_none());
    assert_eq!(track.strip.effects[0].0, "colour");
    assert_eq!(on_track(&d, 4).len(), 8);
    assert_ne!(original, hear_song(&mut d));
    undo(&mut d);
    assert_eq!(original, d.reference());
}

#[test]
fn graph_mute_and_solo_are_independent_and_reversible() {
    let mut d = grouped_graph();
    let before = d.reference();
    let t = token(&d);
    d.tap(at(&d, "routing-mute-bus-kick"));
    settle(&mut d, &t);
    assert!(graph_bus(&d, "kick").strip.mute);
    assert_ne!(hear_song(&mut d), before);
    for (id, mods, expected) in [
        ("snare", Modifiers::NONE, vec!["snare"]),
        ("hat", Modifiers::COMMAND, vec!["snare", "hat"]),
        ("snare", Modifiers::COMMAND, vec!["hat"]),
        ("keys", Modifiers::NONE, vec!["keys"]),
    ] {
        let t = token(&d);
        super::super::mixer::right_click_with(&mut d, &format!("routing-mute-bus-{id}"), mods);
        settle(&mut d, &t);
        let solo: Vec<_> = data(&d)
            .view
            .tracks
            .iter()
            .filter(|t| t.solo)
            .map(|t| t.id.strip_prefix("bus-").unwrap())
            .collect();
        assert_eq!(solo, expected);
        hear(&mut d);
    }
    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert!(graph_bus(&d, "snare").solo);
    assert!(!graph_bus(&d, "keys").solo);
    assert!(graph_bus(&d, "kick").strip.mute);
    for _ in 0..6 {
        undo(&mut d);
    }
    assert_eq!(d.reference(), before);
}

fn grouped_graph() -> Desktop {
    let mut d = open();
    for id in ["kick", "snare", "hat", "keys"] {
        let old = token(&d);
        d.app
            .edit(json!({"op":"group_tracks","tracks":[id],"id":format!("bus-{id}")}));
        settle(&mut d, &old);
    }
    d.key(Key::F8, Modifiers::NONE);
    d.pause();
    d
}

fn graph_bus<'a>(d: &'a Desktop, source: &str) -> &'a philoop::TrackView {
    data(d)
        .view
        .tracks
        .iter()
        .find(|t| t.id.strip_prefix("bus-") == Some(source))
        .unwrap()
}

#[test]
fn exclusive_solo_toggles_off_and_mute_light_matches_mixer_when_silenced() {
    let mut d = grouped_graph();
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-kick"),
        (true, false)
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-snare"),
        (true, false)
    );

    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert!(data(&d)
        .view
        .tracks
        .iter()
        .any(|r| r.id == "bus-snare" && r.solo));
    assert!(data(&d)
        .view
        .tracks
        .iter()
        .any(|r| r.id == "bus-kick" && !r.heard));
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-kick"),
        (false, false),
        "silenced insert light in the graph must turn off like Mixer"
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-snare"),
        (true, true)
    );

    let t = token(&d);
    d.tap(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-snare"),
        (false, true)
    );
    undo(&mut d);
    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert!(
        data(&d).view.tracks.iter().all(|r| !r.solo && r.heard),
        "second right-click on mute light should unsolo"
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-kick"),
        (true, false)
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "routing-mute-bus-snare"),
        (true, false)
    );

    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    let t = token(&d);
    super::super::mixer::right_click_with(&mut d, "routing-mute-bus-kick", Modifiers::CTRL);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks.iter().filter(|r| r.solo).count(), 2);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("rack-solo", 0).snap(&mut d, "");
    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert_eq!(
        data(&d)
            .view
            .tracks
            .iter()
            .filter(|r| r.solo)
            .map(|r| r.id.strip_prefix("bus-").unwrap())
            .collect::<Vec<_>>(),
        ["snare"]
    );
    let t = token(&d);
    d.right_click(at(&d, "routing-mute-bus-snare"));
    settle(&mut d, &t);
    assert!(data(&d).view.tracks.iter().all(|r| !r.solo));
}

#[test]
fn playlist_track_selection_never_keeps_master_from_mixer() {
    let mut d = open();
    pages::show_rack(&mut d);
    d.app.select_track("backing");
    d.frame(vec![]);
    assert!(d.app.editor.tracks.contains("backing"));

    d.tap_with(at(&d, "rack-name-kick"), Modifiers::CTRL);
    assert!(
        !d.app.editor.tracks.contains("backing"),
        "Master must not remain in rack selection {:?}",
        d.app.editor.tracks
    );
    assert_eq!(d.app.editor.track, "kick");

    d.tap_with(at(&d, "rack-name-kick"), Modifiers::CTRL);
    assert_eq!(d.app.editor.track, "kick");
    assert!(!d.app.editor.tracks.contains("backing"));

    d.app.select_track("backing");
    d.frame(vec![]);
    d.tap_with(at(&d, "rack-name-snare"), Modifiers::SHIFT);
    assert!(!d.app.editor.tracks.contains("backing"));
    assert_eq!(d.app.editor.track, "snare");
}
