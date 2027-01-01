use super::*;

fn picker(d: &mut Desktop, tab: &str) {
    click(d, &format!("picker-{tab}"));
    d.app.pages.probes.clear();
    d.frame(vec![Input::PointerGone]);
}

fn curves(d: &Desktop) -> Vec<&str> {
    data(d)
        .view
        .playlist_order
        .iter()
        .filter(|id| id.contains('/'))
        .map(String::as_str)
        .collect()
}

#[test]
fn instruments_and_picker_cards_stay_aligned_while_zooming_the_playlist() {
    let mut d = open();
    let lane_height = spot(&d, 2, 0.).y - spot(&d, 1, 0.).y;
    for op in [
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":[[0,0.8]]}}),
        json!({"op":"add_track","id":"vox","name":"Vocals","kind":"audio"}),
        json!({"op":"move_playlist_track","track":"vox","to":2}),
        json!({"op":"add_automation","id":"1"}),
        json!({"op":"automation_curve","id":"1","lane":{"points":[[0,0.5]]}}),
        json!({"op":"move_playlist_track","track":"/1","to":3}),
        json!({"op":"link_automation","id":"1","track":"master","parameter":"pan"}),
    ] {
        let old = token(&d);
        assert!(d.app.edit(op));
        settle(&mut d, &old);
    }
    picker(&mut d, "MIDI");
    let midi = at(&d, "picker-midi-kick.1");
    pages::show_rack(&mut d);
    let kick = at(&d, "rack-name-kick");
    let snare = at(&d, "rack-name-snare");
    assert!(snare.y > kick.y);
    assert!(d.app.editor.rack_rect.contains(kick));
    assert_eq!(snare.x, kick.x);
    assert!(!d.app.pages.probes.contains_key("rack-name-vox"));
    assert!(!d.app.pages.probes.contains_key("rack-name-kick/gain"));
    d.app.close_window(Win::MidiClip);
    d.pause();
    picker(&mut d, "Audio");
    assert_eq!(at(&d, "picker-empty-vox").y, midi.y);
    assert_eq!(at(&d, "rack-mute-vox").y, at(&d, "rack-name-vox").y);
    assert!(!d.app.pages.probes.contains_key("picker-midi-kick.1"));
    picker(&mut d, "Automation");
    assert_eq!(at(&d, "picker-automation-kick/gain").y, midi.y);
    assert!(!d.app.pages.probes.contains_key("rack-name-vox"));
    let gain = at(&d, "rack-bypass-kick/gain");
    let free = at(&d, "rack-bypass-/1");
    assert!(free.y > gain.y);
    assert_eq!(gain.y, at(&d, "rack-name-kick/gain").y);
    assert_eq!(free.y, at(&d, "curve-links-1").y);
    pages::motion::Film("rack-rows", 0).snap(&mut d, "");

    d.key(Key::Z, Modifiers::NONE);
    d.sweep(spot(&d, 1, TICKS), spot(&d, 3, 3. * TICKS), Modifiers::NONE);
    d.frame(vec![]);
    assert!(spot(&d, 2, 0.).y - spot(&d, 1, 0.).y > lane_height);
    assert_eq!(at(&d, "rack-bypass-kick/gain"), gain);
    assert_eq!(at(&d, "rack-bypass-/1"), free);
    pages::show_rack(&mut d);
    assert_eq!(at(&d, "rack-name-kick"), kick);
    assert_eq!(at(&d, "rack-name-snare"), snare);
}

#[test]
fn instrument_and_automation_orders_reopen_without_touching_the_mixer_or_lanes() {
    let mut d = nested_drums();
    for op in [
        json!({"op":"automation","track":"kit","parameter":"pan","lane":{"points":[[0,-0.5],[7680,0.5],[15360,-0.5],[23040,0.5],[30720,0.0]]}}),
        json!({"op":"automation","track":"master","parameter":"gain","lane":{"points":[[0,0.1],[7680,1.0],[23040,1.0],[30720,0.0]]}}),
    ] {
        let old = token(&d);
        d.app.edit(op);
        settle(&mut d, &old);
    }
    let original = d.prefix(4800);
    let tracks = data(&d).view.tracks.clone();
    let envelopes = data(&d).playlist.automation.clone();
    picker(&mut d, "Automation");
    assert_eq!(curves(&d), ["kit/pan", "backing/gain"]);
    let pan = at(&d, "automation-grid-kit-pan");
    let from = at(&d, "rack-name-backing/gain");
    d.sweep(
        from,
        at(&d, "rack-name-kit/pan") - vec2(0., 4.),
        Modifiers::NONE,
    );
    pages::saved(&mut d);
    assert_eq!(curves(&d), ["backing/gain", "kit/pan"]);
    assert_eq!(&data(&d).view.playlist_order[..3], ["kick", "snare", "hat"]);
    assert_eq!(at(&d, "automation-grid-kit-pan"), pan);
    pages::show_rack(&mut d);
    assert_eq!(at(&d, "rack-name-snare").x, at(&d, "rack-name-kick").x);
    let from = at(&d, "rack-name-kick");
    d.sweep(
        from,
        at(&d, "rack-name-keys") - vec2(0., 8.),
        Modifiers::NONE,
    );
    pages::saved(&mut d);
    d.app.close_window(Win::MidiClip);
    d.pause();
    assert_eq!(
        &data(&d).view.playlist_order[..4],
        ["snare", "hat", "kick", "keys"]
    );
    assert_eq!(curves(&d), ["backing/gain", "kit/pan"]);
    assert_eq!(data(&d).view.tracks, tracks);
    for (track, lanes) in &envelopes {
        for (key, lane) in lanes {
            assert_eq!(
                data(&d).playlist.automation[track][key].flatten(),
                lane.flatten()
            );
        }
    }
    let pinned = data(&d).playlist.automation.clone();
    assert_eq!(hear(&mut d), original);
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
    visible_automation(&mut d, &["kit/pan", "backing/gain"]);
    assert_eq!(curves(&d), ["backing/gain", "kit/pan"]);
    assert_eq!(at(&d, "automation-grid-kit-pan"), pan);
    assert_eq!(
        &data(&d).view.playlist_order[..4],
        ["snare", "hat", "kick", "keys"]
    );
    let old = token(&d);
    d.right_click(at(&d, "rack-name-backing/gain"));
    assert!(!d.app.pages.probes.contains_key("track-menu-group"));
    click(&mut d, "track-menu-down");
    settle(&mut d, &old);
    assert_eq!(curves(&d), ["kit/pan", "backing/gain"]);
    undo(&mut d);
    assert_eq!(curves(&d), ["backing/gain", "kit/pan"]);
    assert_eq!(data(&d).playlist.automation, pinned);
    assert_eq!(data(&d).view.tracks, tracks);
    assert_eq!(hear(&mut d), original);
}

#[test]
fn automation_picker_refuses_files_and_keyboard_reorders_only_automation() {
    let mut d = open();
    for op in [
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":[[0,0.8],[7680,0.2]]}}),
        json!({"op":"add_track","id":"vox","kind":"audio"}),
        json!({"op":"move_playlist_track","track":"vox","to":2}),
        json!({"op":"add_automation","id":"1"}),
    ] {
        let old = token(&d);
        d.app.edit(op);
        settle(&mut d, &old);
    }
    let path = d.dir.path().join("take.wav");
    wav(&path, 4800, 0.125);
    picker(&mut d, "Automation");
    let old = token(&d);
    let row = at(&d, "rack-name-kick/gain");
    d.sweep(spot(&d, 1, TICKS / 2.), row, Modifiers::NONE);
    d.files(Some(row), std::slice::from_ref(&path), true);
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert_eq!(data(&d).playlist.placements["kick.1"].track, "kick");
    assert!(data(&d).view.audio.is_empty());
    picker(&mut d, "Audio");
    d.files(
        Some(at(&d, "rack-name-vox")),
        std::slice::from_ref(&path),
        true,
    );
    settle(&mut d, &old);
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(data(&d).playlist.audio_sources["vox"].take, "take");
    picker(&mut d, "Automation");
    click(&mut d, "rack-name-kick/gain");
    let old = token(&d);
    d.key(Key::ArrowUp, Modifiers::ALT);
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert_eq!(curves(&d), ["kick/gain", "/1"]);
    click(&mut d, "rack-name-/1");
    d.key(Key::ArrowUp, Modifiers::ALT);
    settle(&mut d, &old);
    assert_eq!(curves(&d), ["/1", "kick/gain"]);
    assert_eq!(data(&d).view.playlist_order[0], "kick");
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(data(&d).playlist.audio_sources["vox"].take, "take");
    assert_eq!(
        data(&d).playlist.automation["kick"]["gain"]
            .all_points()
            .count(),
        2
    );
}
