use super::*;

#[test]
fn instrument_audio_and_automation_headers_align_their_labels_and_lights() {
    let mut d = open();
    let height = spot(&d, 2, 0.).y - spot(&d, 1, 0.).y;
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
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("track-headers", 0).snap(&mut d, "");
    let kick = at(&d, "track-mute-kick");
    assert_eq!(kick.y, spot(&d, 1, 0.).y);
    for (rows, light) in [
        (1., "automation-bypass-kick-gain"),
        (2., "track-mute-vox"),
        (3., "automation-bypass-curve-1"),
    ] {
        assert_eq!(at(&d, light), kick + vec2(0., rows * height), "{light}");
    }
    assert_eq!(
        at(&d, "track-vox"),
        at(&d, "track-kick") + vec2(0., 2. * height)
    );
    assert_eq!(
        at(&d, "curve-links-1").y,
        at(&d, "track-instrument-kick").y + 3. * height
    );

    d.key(Key::Z, Modifiers::NONE);
    d.sweep(spot(&d, 1, TICKS), spot(&d, 3, 3. * TICKS), Modifiers::NONE);
    d.frame(vec![]);
    let zoomed = at(&d, "track-mute-vox").y - at(&d, "automation-bypass-kick-gain").y;
    assert!(zoomed > height);
    assert_eq!(
        at(&d, "automation-bypass-curve-1").y - at(&d, "track-mute-vox").y,
        zoomed
    );
}

#[test]
fn mixed_rows_move_independently_and_reopen_without_touching_the_mixer() {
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
    let curves = data(&d).playlist.automation.clone();
    let from = at(&d, "automation-owner-kit-pan");
    d.sweep(from, at(&d, "track-snare"), Modifiers::NONE);
    pages::saved(&mut d);
    assert_eq!(
        &data(&d).view.playlist_order[..3],
        ["kick", "kit/pan", "snare"]
    );
    assert_eq!(at(&d, "track-snare").x, at(&d, "track-kick").x);
    assert_eq!(at(&d, "automation-grid-kit-pan").y, spot(&d, 2, 0.).y);
    let from = at(&d, "track-kick");
    d.sweep(from, at(&d, "track-keys"), Modifiers::NONE);
    pages::saved(&mut d);
    assert_eq!(
        &data(&d).view.playlist_order[..5],
        ["kit/pan", "snare", "hat", "kick", "keys"]
    );
    assert_eq!(data(&d).view.tracks, tracks);
    assert_eq!(data(&d).playlist.automation, curves);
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
    visible_automation(&mut d, &["kit-pan", "backing-gain"]);
    assert_eq!(at(&d, "automation-grid-kit-pan").y, spot(&d, 1, 0.).y);
    assert_eq!(
        &data(&d).view.playlist_order[..5],
        ["kit/pan", "snare", "hat", "kick", "keys"]
    );
    let old = token(&d);
    d.right_click(at(&d, "automation-header-kit-pan"));
    assert!(!d.app.pages.probes.contains_key("track-menu-group"));
    click(&mut d, "track-menu-down");
    settle(&mut d, &old);
    assert_eq!(
        &data(&d).view.playlist_order[..5],
        ["snare", "kit/pan", "hat", "kick", "keys"]
    );
    undo(&mut d);
    assert_eq!(data(&d).view.playlist_order[0], "kit/pan");
    assert_eq!(data(&d).playlist.automation, curves);
    assert_eq!(data(&d).view.tracks, tracks);
    assert_eq!(hear(&mut d), original);
}

#[test]
fn automation_rows_refuse_clip_and_file_drops_and_move_without_adjacent_audio() {
    let mut d = open();
    for op in [
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":[[0,0.8],[7680,0.2]]}}),
        json!({"op":"add_track","id":"vox","kind":"audio"}),
        json!({"op":"move_playlist_track","track":"vox","to":2}),
    ] {
        let old = token(&d);
        d.app.edit(op);
        settle(&mut d, &old);
    }
    let path = d.dir.path().join("take.wav");
    wav(&path, 4800, 0.125);
    let old = token(&d);
    let row = spot(&d, 2, TICKS);
    d.sweep(spot(&d, 1, TICKS / 2.), row, Modifiers::NONE);
    d.files(Some(row), std::slice::from_ref(&path), true);
    pages::saved(&mut d);
    assert_eq!(token(&d), old);
    assert_eq!(data(&d).playlist.placements["kick.1"].track, "kick");
    assert!(data(&d).view.audio.is_empty());
    d.files(Some(spot(&d, 3, TICKS)), std::slice::from_ref(&path), true);
    settle(&mut d, &old);
    assert_eq!(data(&d).view.audio[0].track, "vox");
    open_lane(&mut d, "kick", "gain");
    let old = token(&d);
    d.key(Key::ArrowUp, Modifiers::ALT);
    pages::saved(&mut d);
    assert_ne!(token(&d), old);
    assert_eq!(
        &data(&d).view.playlist_order[..3],
        ["kick/gain", "kick", "vox"]
    );
    assert_eq!(data(&d).view.audio[0].track, "vox");
    assert_eq!(data(&d).playlist.automation["kick"]["gain"].points.len(), 2);
}
