use super::*;
use philoop_music::automation::Lane;

fn demo() -> Desktop {
    let mut d = open();
    let old = token(&d);
    click(&mut d, "playlist-add-track");
    click(&mut d, "track-menu-add-automation");
    settle(&mut d, &old);
    let old = token(&d);
    let y = at(&d, "automation-grid-curve-1").y;
    d.sweep(
        pos2(ruler(&d, TICKS).x, y + 16.),
        pos2(ruler(&d, TICKS * 3.).x, y - 15.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    let c = &curve(&d).clips[0];
    assert_eq!((c.tick, c.length), (3840, 7680));
    assert_eq!(c.source.points.len(), 2);
    assert!(c.source.points[0].1 < c.source.points[1].1);
    d
}
fn curve(d: &Desktop) -> &Lane {
    &data(d).playlist.curves["1"].lane
}
fn head(d: &Desktop, id: u8) -> Pos2 {
    at(d, &format!("clip-head-automation-/1-{id}"))
}
fn bars(d: &Desktop, n: f64) -> Vec2 {
    vec2(ruler(d, n * TICKS).x - ruler(d, 0.).x, 0.)
}

#[test]
fn automation_clip_headers_move_copy_trim_and_delete_without_losing_the_track() {
    let mut d = demo();
    let audio = data(&d).playlist.placements.clone();
    let before = curve(&d).clone();
    let old = token(&d);
    let from = head(&d, 1);
    d.sweep(from, from + bars(&d, 1.), Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(curve(&d).clips[0].tick, 7680);
    assert_eq!(curve(&d).clips[0].source, before.clips[0].source);
    let old = token(&d);
    let from = head(&d, 1);
    d.sweep(from, from + bars(&d, 3.), Modifiers::SHIFT);
    settle(&mut d, &old);
    assert_eq!(curve(&d).clips[1].tick, 19200);
    assert!(curve(&d).clips[1].link.is_none());
    let old = token(&d);
    let end = pos2(ruler(&d, 7. * TICKS).x - 2., head(&d, 2).y);
    d.sweep(end, end - bars(&d, 1.), Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(curve(&d).clips[1].length, 3840);
    assert_eq!(curve(&d).clips[1].source, before.clips[0].source);
    let old = token(&d);
    click(&mut d, "clip-menu-automation-/1-2");
    click(&mut d, "clip-menu-mute");
    settle(&mut d, &old);
    assert!(curve(&d).clips[1].mute);
    d.tap(head(&d, 1));
    d.tap_with(head(&d, 2), Modifiers::SHIFT);
    let old = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &old);
    assert!(curve(&d).clips.is_empty());
    assert!(curve(&d).points.is_empty());
    assert!(data(&d).view.playlist_order.contains(&"/1".to_string()));
    undo(&mut d);
    assert_eq!(curve(&d).clips.len(), 2);
    assert_eq!(data(&d).playlist.placements, audio);
}

#[test]
fn automation_clip_linked_duplicates_edit_together_then_unlink() {
    let mut d = demo();
    let old = token(&d);
    d.tap(head(&d, 1));
    d.key(Key::D, Modifiers::COMMAND | Modifiers::ALT);
    settle(&mut d, &old);
    assert_eq!(curve(&d).clips.len(), 2);
    assert!(curve(&d).clips[0].link.is_some());
    let old = token(&d);
    let center = pos2(
        ruler(&d, TICKS * 4.).x,
        at(&d, "automation-grid-curve-1").y + 18.,
    );
    d.tap(center);
    settle(&mut d, &old);
    let clips = &curve(&d).clips;
    assert_eq!(clips[0].source.points.len(), 3);
    assert_eq!(clips[0].source, clips[1].source);
    let old = token(&d);
    click(&mut d, "clip-menu-automation-/1-2");
    click(&mut d, "clip-menu-unlink");
    settle(&mut d, &old);
    let old = token(&d);
    d.right_click(center);
    settle(&mut d, &old);
    let clips = &curve(&d).clips;
    assert_eq!(clips[0].source.points.len(), 3);
    assert_eq!(clips[1].source.points.len(), 2);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("automation-clips", 0).snap(&mut d, "");
}

#[test]
fn automation_clip_slice_a_legacy_master_curve_and_paste_a_copy_at_the_playhead() {
    let mut d = open();
    let old = token(&d);
    d.app.edit(json!({"op":"automation","track":"master","parameter":"gain","lane":{"points":[[0,0.3],[7680,0.9]]}}));
    settle(&mut d, &old);
    let legacy = data(&d).playlist.automation["backing"]["gain"].clone();
    let old = token(&d);
    d.key(Key::C, Modifiers::NONE);
    let at_cut = pos2(ruler(&d, TICKS).x, at(&d, "automation-grid-backing-gain").y);
    d.tap(at_cut);
    settle(&mut d, &old);
    let split = &data(&d).playlist.automation["backing"]["gain"];
    assert_eq!(split.clips.len(), 2);
    for t in [0, 1300, 3839, 3840, 7000, 7680] {
        assert!((legacy.value(t).unwrap() - split.value(t).unwrap()).abs() < 1e-9);
    }
    d.key(Key::P, Modifiers::NONE);
    d.tap(at(&d, "clip-head-automation-backing/gain-2"));
    d.key(Key::C, Modifiers::COMMAND);
    d.app.song_position(BAR * 4);
    let old = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &old);
    let pasted = &data(&d).playlist.automation["backing"]["gain"];
    assert_eq!(pasted.clips.len(), 3);
    assert_eq!(pasted.clips[2].tick, 15360);
    assert_eq!(pasted.clips[1].source, pasted.clips[2].source);
    assert_eq!(pasted.clips[1].offset, pasted.clips[2].offset);
    undo(&mut d);
    undo(&mut d);
    assert_eq!(&data(&d).playlist.automation["backing"]["gain"], &legacy);
}

#[test]
fn automation_clips_move_between_tracks_and_leave_target_links_in_place() {
    let mut d = demo();
    let old = token(&d);
    d.app
        .edit(json!({"op":"link_automation","id":"1","track":"master","parameter":"pan"}));
    settle(&mut d, &old);
    let old = token(&d);
    click(&mut d, "playlist-add-track");
    click(&mut d, "track-menu-add-automation");
    settle(&mut d, &old);
    let original = curve(&d).clone();
    let old = token(&d);
    let from = head(&d, 1);
    let to = pos2(from.x, at(&d, "automation-grid-curve-2").y);
    d.sweep(from, to, Modifiers::NONE);
    settle(&mut d, &old);
    assert!(curve(&d).clips.is_empty());
    assert_eq!(data(&d).playlist.curves["2"].lane, original);
    assert_eq!(data(&d).playlist.linked_curve("master", "pan"), Some("1"));
    undo(&mut d);
    assert_eq!(curve(&d), &original);
    assert!(data(&d).playlist.curves["2"].lane.clips.is_empty());
}
