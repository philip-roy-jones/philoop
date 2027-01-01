use super::*;
use philoop_music::playlist::{Placement, Playlist};
use std::collections::BTreeMap;

fn resolved_placements(d: &Desktop) -> BTreeMap<String, Placement> {
    let song = data(d);
    let mut clips = song.playlist.placements.clone();
    for place in clips.values_mut() {
        place.row.get_or_insert_with(|| {
            let index = song
                .view
                .playlist_order
                .iter()
                .position(|id| id == &place.track)
                .unwrap();
            Playlist::default_clip_row(index)
        });
    }
    clips
}

fn automation_spot(d: &Desktop, tick: f64, offset: f32) -> Pos2 {
    pos2(ruler(d, tick).x, at(d, "automation-grid").y + offset)
}

fn automation_grid(d: &mut Desktop, track: &str, parameter: &str) -> Pos2 {
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let grid = at(d, &format!("automation-grid-{track}-{parameter}"));
    assert_eq!(at(d, "automation-grid"), grid);
    grid
}

fn open_draft(d: &mut Desktop, track: &str, parameter: &str, row: u16) -> Pos2 {
    d.app.open_automation(track.into(), parameter.into());
    d.frame(vec![]);
    let pos = spot(d, row, TICKS);
    d.motion(pos);
    let grid = automation_grid(d, track, parameter);
    assert_eq!(grid.y, pos.y);
    grid
}

fn channel_action(d: &mut Desktop, track: &str, parameter: &str, action: &str) {
    d.right_click(at(d, &format!("rack-name-{track}/{parameter}")));
    click(d, &format!("automation-{action}-{track}-{parameter}"));
}

fn place_curve(
    d: &mut Desktop,
    track: &str,
    parameter: &str,
    row: u16,
    length: u64,
    source: Value,
) {
    let old = token(d);
    assert!(d.app.edit(json!({
        "op":"automation", "track":track, "parameter":parameter,
        "lane":{"clips":[{"id":"1","tick":0,"row":row,"length":length,"source":source}]}
    })));
    settle(d, &old);
}

fn rack_positions(d: &mut Desktop) -> [Pos2; 4] {
    pages::show_rack(d);
    let points = ["kick", "snare", "keys", "pad"].map(|id| at(d, &format!("rack-name-{id}")));
    assert!(points.iter().all(|p| d.app.editor.rack_rect.contains(*p)));
    d.app.close_window(Win::MidiClip);
    d.pause();
    points
}

#[test]
fn automation_drafts_appear_in_the_picker_without_moving_instruments_or_clips() {
    let mut d = open();
    d.app.select_track("kick");
    let before = token(&d);
    let clips = data(&d).playlist.placements.clone();
    visible_automation(&mut d, &[]);
    let instruments = rack_positions(&mut d);
    assert!(instruments[1].y > instruments[0].y);
    let snare = at(&d, "clip-snare.1");
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("empty-automation", 0).snap(&mut d, "");
    for (track, key) in [
        ("kick", "gain"),
        ("snare", "pan"),
        ("kick", "gain"),
        ("kick", "pan"),
    ] {
        d.app.open_automation(track.into(), key.into());
        d.frame(vec![]);
    }
    visible_automation(&mut d, &["kick/gain", "kick/pan", "snare/pan"]);
    assert_eq!(rack_positions(&mut d), instruments);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    for id in ["kick/gain", "kick/pan", "snare/pan"] {
        let card = at(&d, &format!("rack-name-{id}"));
        assert!(d.app.editor.picker_rect.contains(card));
    }
    assert_eq!(at(&d, "clip-snare.1"), snare);
    assert!(!d.app.pages.probes.contains_key("automation-grid"));
    channel_action(&mut d, "kick", "pan", "remove");
    visible_automation(&mut d, &["kick/gain", "snare/pan"]);
    assert!(at(&d, "rack-name-snare/pan").y > at(&d, "rack-name-kick/gain").y);
    channel_action(&mut d, "kick", "gain", "remove");
    visible_automation(&mut d, &["snare/pan"]);
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &["snare/pan"]);
    assert_eq!(at(&d, "clip-snare.1"), snare);
    assert_eq!(token(&d), before);
    assert!(data(&d).playlist.automation.is_empty());
    assert_eq!(data(&d).playlist.placements, clips);
}

#[test]
fn automation_channels_work_without_toolbar_buttons_and_recording_is_explicit() {
    let mut d = open();
    open_draft(&mut d, "kick", "pan", 5);
    for key in ["automation", "automation-write", "automation-draw"] {
        assert!(!d.app.pages.probes.contains_key(key));
    }
    let armed = |d: &mut Desktop| texts(d).iter().any(|s| s == "Automation recording armed");
    assert!(!armed(&mut d));
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &["kick/pan"]);
    assert!(!d.app.pages.probes.contains_key("automation-grid"));
    pages::menu(&mut d, "OPTIONS", "record-automation");
    visible_automation(&mut d, &["kick/pan"]);
    assert!(d.app.automation_armed() && armed(&mut d));
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(!d.app.automation_armed() && !armed(&mut d));
    visible_automation(&mut d, &["kick/pan"]);
}

#[test]
fn automation_row_scrolls_with_the_playlist_and_zooms_with_the_ruler() {
    let mut d = open();
    open_draft(&mut d, "keys", "gain", 5);
    let before = token(&d);
    d.tap(automation_spot(&d, TICKS, 8.));
    settle(&mut d, &before);
    let grid = automation_grid(&mut d, "keys", "gain");
    let row = spot(&d, 5, 0.);
    let before = token(&d);
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -65.),
        modifiers: Modifiers::NONE,
    }]);
    d.pause();
    d.frame(vec![Input::PointerGone]);
    let scrolled = automation_grid(&mut d, "keys", "gain");
    let delta = spot(&d, 5, 0.).y - row.y;
    assert!(delta < 0.);
    assert!((scrolled.y - grid.y - delta).abs() < 0.01);
    let anchor = pos2(ruler(&d, 1.5 * TICKS).x, scrolled.y);
    let (zoom, _) = d.app.playlist_zoom();
    d.motion(anchor);
    d.frame(vec![Input::Zoom(2.)]);
    d.frame(vec![]);
    assert_eq!(d.app.playlist_zoom().0, 2. * zoom);
    assert!((ruler(&d, 1.5 * TICKS).x - anchor.x).abs() < 0.01);
    assert_eq!(token(&d), before);
    d.tap(anchor);
    settle(&mut d, &before);
    let lane = &data(&d).playlist.automation["keys"]["gain"];
    assert_eq!(lane.clips[0].row, Some(5));
    assert_eq!(lane.points.len(), 2);
    assert_eq!(lane.points[1].0, (1.5 * TICKS) as u64);
}

#[test]
fn rack_previews_reveal_distant_automation_clips_without_duplicating_them() {
    let mut d = open_with_connection();
    for (owner, key, row) in [
        ("kick", "gain", 5),
        ("room", "pan", 119),
        ("backing", "gain", 120),
    ] {
        place_curve(&mut d, owner, key, row, 3840, json!({"points":[[0,0.5]]}));
    }
    let before = token(&d);
    let envelopes = data(&d).playlist.automation.clone();
    let all = ["kick/gain", "room/pan", "backing/gain"];
    click(&mut d, "picker-Automation");
    for _ in 0..2 {
        click(&mut d, "rack-preview-backing/gain");
        visible_automation(&mut d, &all);
        let master = at(&d, "automation-grid-backing-gain");
        assert_eq!(master.y, spot(&d, 120, 0.).y);
        assert_eq!(at(&d, "automation-grid-room-pan").y, spot(&d, 119, 0.).y);
        assert!(!d.app.pages.probes.contains_key("automation-grid-kick-gain"));
        click(&mut d, "rack-preview-kick/gain");
        visible_automation(&mut d, &all);
        assert_eq!(at(&d, "automation-grid-kick-gain").y, spot(&d, 5, 0.).y);
        assert!(!d
            .app
            .pages
            .probes
            .contains_key("automation-grid-backing-gain"));
    }
    d.pause();
    d.tap(ruler(&d, TICKS));
    assert_eq!(d.app.position, BAR);
    assert_eq!(data(&d).playlist.automation, envelopes);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_keeps_clip_editing_and_keyboard_focus_on_the_same_and_other_channels() {
    let mut d = open();
    let snare = at(&d, "clip-snare.1");
    let keys = at(&d, "clip-keys.1");
    open_draft(&mut d, "kick", "gain", 5);
    open_draft(&mut d, "kick", "pan", 6);
    let before = token(&d);
    d.tap(automation_spot(&d, TICKS, 8.));
    settle(&mut d, &before);
    assert_eq!(at(&d, "clip-snare.1"), snare);
    assert_eq!(at(&d, "clip-keys.1"), keys);
    let before = token(&d);
    click(&mut d, "rack-preview-kick/gain");
    d.tap(spot(&d, 5, 2. * TICKS));
    settle(&mut d, &before);
    automation_grid(&mut d, "kick", "gain");
    let automation = data(&d).playlist.automation.clone();
    assert_eq!(automation["kick"]["pan"].points[0].0, TICKS as u64);
    assert_eq!(automation["kick"]["pan"].clips[0].row, Some(6));
    assert_eq!(automation["kick"]["gain"].points[0].0, 2 * TICKS as u64);
    assert_eq!(automation["kick"]["gain"].clips[0].row, Some(5));
    d.tap(spot(&d, 1, TICKS / 2.));
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    let before = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &before);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    assert_eq!(data(&d).playlist.automation, automation);
    undo(&mut d);
    assert!(data(&d).playlist.placements.contains_key("kick.1"));
    let before = token(&d);
    click(&mut d, "picker-MIDI");
    click(&mut d, "picker-midi-kick.1");
    d.tap(spot(&d, 7, 1000.));
    settle(&mut d, &before);
    assert_eq!(on_track(&d, 7), [960]);
    assert!(data(&d).playlist.linked("kick.1"));
    front(&mut d);
    d.tap(spot(&d, 7, 2200.));
    let saved = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &saved);
    assert!(on_track(&d, 7).is_empty());
    assert_eq!(data(&d).playlist.automation, automation);
    undo(&mut d);
    assert_eq!(on_track(&d, 7), [960]);
    assert_eq!(data(&d).playlist.automation, automation);
}

#[test]
fn automation_bends_straightens_and_paints_without_moving_clips() {
    let mut d = open();
    let clips = resolved_placements(&d);
    place_curve(
        &mut d,
        "kick",
        "pan",
        5,
        15360,
        json!({"points":[[0,-0.9],[7680,0.9],[15360,0.0]]}),
    );
    d.app.select_track("kick");
    click(&mut d, "picker-Automation");
    click(&mut d, "rack-preview-kick/pan");
    automation_grid(&mut d, "kick", "pan");
    let top = at(&d, "automation-plot-top").y;
    let bottom = at(&d, "automation-plot-bottom").y;
    let mid = pos2(ruler(&d, TICKS).x, (top + bottom) * 0.5);
    let before = token(&d);
    d.sweep(mid, mid - vec2(0., 16.), Modifiers::ALT);
    settle(&mut d, &before);
    let lane = &data(&d).playlist.automation["kick"]["pan"];
    assert!(lane.bends[&0] > 0.);
    let value = lane.value(TICKS as u64).unwrap();
    assert!(value > 0.);
    assert_eq!(lane.points.len(), 3);
    let before = token(&d);
    d.app.probes.modifiers = Modifiers::ALT;
    double(&mut d, mid - vec2(0., value as f32 * (bottom - top) * 0.5));
    d.app.probes.modifiers = Modifiers::NONE;
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kick"]["pan"].bends.is_empty());
    d.key(Key::B, Modifiers::NONE);
    assert_eq!(d.app.playlist_mode().0, "Paint");
    let before = token(&d);
    d.sweep(mid - vec2(0., 14.), mid + vec2(96., 17.), Modifiers::NONE);
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kick"]["pan"].points.len() > 5);
    d.key(Key::P, Modifiers::NONE);
    assert_eq!(d.app.playlist_mode().0, "Draw");
    assert_eq!(resolved_placements(&d), clips);
    undo(&mut d);
    assert_eq!(data(&d).playlist.automation["kick"]["pan"].points.len(), 3);
}

#[test]
fn automation_toggles_all_saved_lanes_and_reveals_one_without_hiding_the_rest() {
    let mut d = open();
    let initial = d.app.playlist_picked();
    for (row, track, parameter, points, bends) in [
        (
            5,
            "kick",
            "gain",
            json!([
                [0, 0.15],
                [3840, 1.],
                [14400, 1.],
                [15360, 0.25],
                [23040, 1.25],
                [30720, 1.]
            ]),
            json!({"0":0.48,"15360":-0.6}),
        ),
        (
            6,
            "kick",
            "pan",
            json!([
                [0, 0.],
                [7680, -0.7],
                [15360, 0.65],
                [23040, -0.6],
                [30720, 0.]
            ]),
            json!({"0":-0.4,"7680":0.5,"15360":-0.6}),
        ),
        (
            7,
            "keys",
            "gain",
            json!([
                [0, 0.8],
                [11520, 0.8],
                [15360, 0.2],
                [19200, 0.85],
                [26880, 0.85],
                [30720, 0.]
            ]),
            json!({"11520":-0.45,"15360":0.7}),
        ),
    ] {
        place_curve(
            &mut d,
            track,
            parameter,
            row,
            30720,
            json!({"points":points,"bends":bends}),
        );
    }
    d.app.select_track("kick");
    let before = token(&d);
    let envelopes = data(&d).playlist.automation.clone();
    let all = ["keys/gain", "kick/gain", "kick/pan"];
    visible_automation(&mut d, &all);
    let keys = at(&d, "automation-grid-keys-gain");
    let gain = at(&d, "automation-grid-kick-gain");
    let pan = at(&d, "automation-grid-kick-pan");
    let instruments = rack_positions(&mut d);
    assert!(instruments.windows(2).all(|pair| pair[0].y < pair[1].y));
    let channel_y = |id: &str| at(&d, &format!("rack-name-{id}")).y;
    assert!(channel_y("kick/gain") < channel_y("kick/pan"));
    assert!(channel_y("kick/pan") < channel_y("keys/gain"));
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("automation-tracks", 0).snap(&mut d, "");
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &all);
    assert!(!d
        .app
        .pages
        .probes
        .keys()
        .any(|k| k.starts_with("automation-grid-")));
    click(&mut d, "rack-preview-kick/pan");
    visible_automation(&mut d, &all);
    assert_eq!(at(&d, "automation-grid-kick-pan"), pan);
    assert_eq!(at(&d, "automation-grid-kick-gain"), gain);
    assert_eq!(at(&d, "automation-grid-keys-gain"), keys);
    pages::menu(&mut d, "VIEW", "view-automation");
    visible_automation(&mut d, &all);
    assert!(!d
        .app
        .pages
        .probes
        .keys()
        .any(|k| k.starts_with("automation-grid-")));
    pages::menu(&mut d, "VIEW", "view-automation");
    visible_automation(&mut d, &all);
    assert_eq!(at(&d, "automation-grid-kick-pan"), pan);
    assert_eq!(at(&d, "automation-grid-kick-gain"), gain);
    assert_eq!(at(&d, "automation-grid-keys-gain"), keys);
    assert_eq!(d.app.playlist_picked(), initial);
    assert_eq!(data(&d).playlist.automation, envelopes);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_lists_mixer_bus_and_source_lanes_even_when_nested_and_folded() {
    let mut d = nested_drums();
    let height = spot(&d, 2, 0.).y - spot(&d, 1, 0.).y;
    for (row, track, parameter, points) in [
        (
            7,
            "kit",
            "gain",
            json!([[0, 0.5], [7680, 1.], [23040, 1.], [30720, 0.]]),
        ),
        (
            5,
            "kick",
            "gain",
            json!([[0, 1.], [11520, 0.8], [15360, 0.2], [19200, 1.]]),
        ),
        (
            6,
            "kick",
            "pan",
            json!([[0, 0.], [7680, -0.7], [15360, 0.7], [23040, 0.]]),
        ),
    ] {
        place_curve(
            &mut d,
            track,
            parameter,
            row,
            30720,
            json!({"points":points}),
        );
    }
    d.app.select_track("kick");
    let before = token(&d);
    let all = ["kit/gain", "kick/gain", "kick/pan"];
    visible_automation(&mut d, &all);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("automation-bus", 0).snap(&mut d, "");
    let labels = texts(&mut d);
    let kit = data(&d).view.tracks.iter().find(|t| t.id == "kit").unwrap();
    assert!(labels.contains(&kit.name));
    assert!(!d.app.pages.probes.contains_key("rack-name-kit"));
    assert!(!d.app.pages.probes.contains_key("rack-name-drums"));
    let gain = at(&d, "automation-grid-kick-gain");
    let pan = at(&d, "automation-grid-kick-pan");
    let bus = at(&d, "automation-grid-kit-gain");
    assert!(d
        .app
        .editor
        .picker_rect
        .contains(at(&d, "rack-name-kick/gain")));
    assert!(at(&d, "rack-name-kick/gain").y < at(&d, "rack-name-kick/pan").y);
    assert_eq!(pan.y - gain.y, height);
    assert!(at(&d, "rack-name-kit/gain").y > at(&d, "rack-name-kick/pan").y);
    assert_eq!(
        at(&d, "rack-owner-kit/gain").x,
        at(&d, "rack-owner-kick/gain").x
    );
    d.app.editor.bottom.collapsed = true;
    click(&mut d, "rack-owner-kit/gain");
    assert_eq!(d.app.editor.track, "kit");
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::Mixer));
    assert!(!d.app.editor.bottom.collapsed);
    assert_eq!(token(&d), before);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    visible_automation(&mut d, &all);
    assert_eq!(at(&d, "automation-grid-kick-pan"), pan);
    assert_eq!(at(&d, "automation-grid-kit-gain"), bus);
    click(&mut d, "rack-owner-kick/pan");
    assert_eq!(d.app.editor.track, "kick");
    let before = token(&d);
    click(&mut d, "rack-bypass-kit/gain");
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kit"]["gain"].bypass);
    assert!(!data(&d).playlist.automation["kick"]["gain"].bypass);
    undo(&mut d);
    assert!(!data(&d).playlist.automation["kit"]["gain"].bypass);
}

#[test]
fn automation_tracks_shared_edits_and_undo_while_the_playlist_stays_open() {
    let mut d = open();
    let original = spot(&d, 2, 0.);
    let instruments = rack_positions(&mut d);
    let before = token(&d);
    assert!(d.app.edit(json!({
        "op":"automation", "track":"kick", "parameter":"pan",
        "lane":{"points":[[0,-1.],[3840,1.]]}
    })));
    settle(&mut d, &before);
    visible_automation(&mut d, &["kick/pan"]);
    assert_eq!(rack_positions(&mut d), instruments);
    assert_eq!(at(&d, "automation-grid-kick-pan").y, original.y);
    undo(&mut d);
    visible_automation(&mut d, &[]);
    assert_eq!(rack_positions(&mut d), instruments);
    assert!(!d
        .app
        .pages
        .probes
        .keys()
        .any(|k| k.starts_with("automation-grid-")));
    assert!(data(&d).playlist.automation.is_empty());
}

#[test]
fn automation_draws_on_the_playlist_grid_and_commits_one_undoable_point_per_drag() {
    let mut d = open();
    d.app.select_track("kick");
    open_draft(&mut d, "kick", "gain", 5);
    let old = token(&d);
    let initial = automation_spot(&d, TICKS, 12.);
    d.tap(initial + vec2(2., 0.));
    settle(&mut d, &old);
    let first = data(&d).playlist.automation["kick"]["gain"].clone();
    assert_eq!(first.points.len(), 1);
    assert_eq!(first.points[0].0, TICKS as u64);
    let old = token(&d);
    let end = automation_spot(&d, TICKS * 2., -12.);
    d.sweep(initial, end, Modifiers::NONE);
    settle(&mut d, &old);
    let moved = &data(&d).playlist.automation["kick"]["gain"];
    assert_eq!(moved.points.len(), 1);
    assert_eq!(moved.points[0].0, 2 * TICKS as u64);
    assert!(moved.points[0].1 > first.points[0].1);
    undo(&mut d);
    assert!(d
        .app
        .agent
        .history()
        .iter()
        .any(|entry| entry.contains("gain automation")));
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
    d.button(initial, true);
    d.motion(end);
    d.key(Key::Escape, Modifiers::NONE);
    d.button(end, false);
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
    let old = token(&d);
    d.right_click(initial);
    settle(&mut d, &old);
    let cleared = &data(&d).playlist.automation["kick"]["gain"];
    assert_eq!(cleared.clips.len(), 1);
    assert!(cleared.clips[0].source.points.is_empty());
    assert!(!cleared.active());
    undo(&mut d);
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
}

#[test]
fn automation_selects_master_and_pan_copies_independent_lanes_and_disarms_on_close() {
    let mut d = open();
    open_draft(&mut d, "kick", "pan", 5);
    let old = token(&d);
    d.tap(automation_spot(&d, TICKS, 4.));
    settle(&mut d, &old);
    let old = token(&d);
    channel_action(&mut d, "kick", "pan", "mode");
    settle(&mut d, &old);
    let old = token(&d);
    click(&mut d, "rack-bypass-kick/pan");
    settle(&mut d, &old);
    let source = data(&d).playlist.automation["kick"]["pan"].clone();
    assert!(source.bypass);
    assert_eq!(source.mode, philoop_music::automation::Mode::Step);
    channel_action(&mut d, "kick", "pan", "copy");
    visible_automation(&mut d, &["kick/pan"]);
    open_draft(&mut d, "backing", "pan", 7);
    assert_eq!(d.app.editor.track, "backing");
    let old = token(&d);
    channel_action(&mut d, "backing", "pan", "paste");
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.automation["backing"]["pan"], source);
    let old = token(&d);
    channel_action(&mut d, "backing", "pan", "delete");
    settle(&mut d, &old);
    assert!(!data(&d).playlist.automation.contains_key("backing"));
    assert_eq!(data(&d).playlist.automation["kick"]["pan"], source);
    visible_automation(&mut d, &["kick/pan"]);
    assert!(!d.app.pages.probes.contains_key("rack-name-backing"));
    open_draft(&mut d, "backing", "gain", 7);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    d.key(Key::A, Modifiers::NONE);
    assert!(!d.app.automation_armed());
}

fn open_with_connection() -> Desktop {
    let mut d = open();
    for command in [
        json!({"op":"add_track","kind":"bus","id":"room","name":"Room Reverb"}),
        json!({"op":"connect","track":"kick","to":"room"}),
    ] {
        let old = token(&d);
        assert!(d.app.edit(command));
        settle(&mut d, &old);
    }
    d
}

#[test]
fn automation_folds_all_curves_together_including_outputs() {
    let mut d = open_with_connection();
    for (parameter, value) in [("gain", 1.), ("pan", -0.5), ("output:room", 0.25)] {
        let before = token(&d);
        assert!(d.app.edit(json!({
            "op":"automation","track":"kick","parameter":parameter,
            "lane":{"points":[[0,value]]}
        })));
        settle(&mut d, &before);
    }
    let before = token(&d);
    let envelopes = data(&d).playlist.automation.clone();
    d.app.select_track("kick");
    let all = ["kick/gain", "kick/output:room", "kick/pan"];
    visible_automation(&mut d, &all);
    let labels = texts(&mut d);
    assert!(labels.iter().any(|s| s == "Output to"));
    assert!(labels.iter().any(|s| s == "Room Reverb"));
    let instruments = rack_positions(&mut d);
    let cable = at(&d, "automation-grid-kick-output:room");
    for _ in 0..2 {
        d.key(Key::A, Modifiers::NONE);
        visible_automation(&mut d, &all);
        assert_eq!(rack_positions(&mut d), instruments);
        assert!(!d
            .app
            .pages
            .probes
            .keys()
            .any(|k| k.starts_with("automation-grid-")));
        d.key(Key::A, Modifiers::NONE);
        visible_automation(&mut d, &all);
        assert_eq!(rack_positions(&mut d), instruments);
        assert_eq!(at(&d, "automation-grid-kick-output:room"), cable);
    }
    assert_eq!(data(&d).playlist.automation, envelopes);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_keyboard_edits_target_the_focused_output_without_deleting_clips() {
    let mut d = open_with_connection();
    d.tap(spot(&d, 1, TICKS / 2.));
    let clips = resolved_placements(&d);
    let before = token(&d);
    open_draft(&mut d, "kick", "output:room", 5);
    assert_eq!(token(&d), before);
    let old = token(&d);
    d.tap(automation_spot(&d, TICKS, 12.));
    settle(&mut d, &old);
    let original = data(&d).playlist.automation["kick"]["output:room"].clone();
    let old = token(&d);
    d.key(Key::X, Modifiers::COMMAND);
    settle(&mut d, &old);
    assert!(data(&d).playlist.automation.is_empty());
    automation_grid(&mut d, "kick", "output:room");
    let old = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &old);
    assert_eq!(
        data(&d).playlist.automation["kick"]["output:room"],
        original
    );
    assert_eq!(resolved_placements(&d), clips);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    let old = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"room"}));
    settle(&mut d, &old);
    assert!(!d.app.automation_armed());
    assert!(data(&d).playlist.automation.is_empty());
    visible_automation(&mut d, &[]);
    assert!(!d
        .app
        .pages
        .probes
        .keys()
        .any(|k| k.starts_with("automation-grid-")));
}

#[test]
fn automation_moves_with_the_arrangement_in_one_undo_step() {
    let mut d = open();
    let t = token(&d);
    d.app
        .edit(json!({"op":"automation","track":"kick","parameter":"pan",
        "lane":{"mode":"step","points":[[0,-1.],[3840,1.]]}}));
    settle(&mut d, &t);
    let original = data(&d).playlist.clone();
    d.sweep(ruler(&d, TICKS), ruler(&d, 2. * TICKS), Modifiers::COMMAND);
    let t = token(&d);
    d.key(Key::Insert, Modifiers::COMMAND);
    settle(&mut d, &t);
    let changed = data(&d).playlist.clone();
    assert_ne!(original.placements, changed.placements);
    let pan = &changed.automation["kick"]["pan"];
    assert_eq!(pan.value(7679), Some(-1.));
    assert_eq!(pan.value(7680), Some(1.));
    let t = token(&d);
    d.key(Key::Delete, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(
        data(&d).playlist.automation["kick"]["pan"].value(3840),
        Some(1.)
    );
    undo(&mut d);
    assert_eq!(data(&d).playlist, changed);
    undo(&mut d);
    assert_eq!(data(&d).playlist, original);
}

#[test]
fn automation_reopens_the_selected_tracks_existing_curve() {
    fn hover_bypass(d: &mut Desktop) -> Vec<String> {
        d.motion(at(d, "rack-preview-kick/gain"));
        d.pause();
        d.motion(at(d, "rack-bypass-kick/gain"));
        for _ in 0..40 {
            d.frame(vec![]);
        }
        texts(d)
    }
    let mut d = open();
    let t = token(&d);
    let points = json!([
        [0, 0.2],
        [1920, 0.8],
        [3840, 1.],
        [14400, 1.],
        [15360, 0.4],
        [19200, 0.6],
        [23040, 1.2],
        [30720, 1.]
    ]);
    d.app.edit(
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":points}}),
    );
    settle(&mut d, &t);
    d.app.select_track("kick");
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &["kick/gain"]);
    assert!(!d.app.pages.probes.contains_key("automation-grid-kick-gain"));
    d.key(Key::A, Modifiers::NONE);
    automation_grid(&mut d, "kick", "gain");
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("fl-automation", 0).snap(&mut d, "");
    d.key(Key::A, Modifiers::NONE);
    d.key(Key::A, Modifiers::NONE);
    let labels = hover_bypass(&mut d);
    assert!(labels.iter().any(|s| s == "Bypass automation"));
    assert_eq!(
        light_and_solo_ring(&mut d, "rack-bypass-kick/gain"),
        (true, false)
    );
    assert!(!labels.iter().any(|s| s == "On" || s == "Off"));
    let t = token(&d);
    click(&mut d, "rack-bypass-kick/gain");
    settle(&mut d, &t);
    let stored = &data(&d).score["playlist"]["automation"]["kick"]["gain"];
    assert_eq!(stored["bypass"], true);
    assert_eq!(stored["points"], points);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("bypassed-automation", 0).snap(&mut d, "");
    assert!(hover_bypass(&mut d)
        .iter()
        .any(|s| s == "Enable automation"));
    assert_eq!(
        light_and_solo_ring(&mut d, "rack-bypass-kick/gain"),
        (false, false)
    );
    let t = token(&d);
    click(&mut d, "rack-bypass-kick/gain");
    settle(&mut d, &t);
    let lane = &data(&d).playlist.automation["kick"]["gain"];
    assert!(!lane.bypass);
    assert_eq!(json!(lane.points), points);
}
