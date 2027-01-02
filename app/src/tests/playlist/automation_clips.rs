use super::*;
use philoop_music::automation::Lane;

fn demo() -> Desktop {
    let mut d = open();
    add_automation(&mut d);
    curve_editor::ramp(&mut d);
    let c = &curve(&d).clips[0];
    assert_eq!(c.row, Some(5));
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
fn automation_clip_headers_move_copy_trim_and_delete_without_losing_the_channel() {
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
    assert!(curve(&d).clips[1].link.is_some());
    assert_eq!(curve(&d).clips[0].link, curve(&d).clips[1].link);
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
    assert_eq!(
        data(&d).playlist.curves["1"].source_lane(3840).points,
        before.clips[0].source.points
    );
    assert!(data(&d).view.playlist_order.contains(&"/1".to_string()));
    undo(&mut d);
    assert_eq!(curve(&d).clips.len(), 2);
    assert_eq!(data(&d).playlist.placements, audio);
}

#[test]
fn muting_a_placement_or_its_lane_grays_its_curve_and_frees_the_control() {
    fn filled(d: &mut Desktop) -> bool {
        let body = spot(d, 5, 2.5 * TICKS) + vec2(0., 12.);
        d.frame_output(vec![], false).shapes.iter().any(|s| {
            s.clip_rect.contains(body)
                && matches!(&s.shape, Shape::Mesh(m) if m.calc_bounds().contains(body))
        })
    }
    let mut d = demo();
    let old = token(&d);
    d.app
        .edit(json!({"op":"link_automation","id":"1","track":"kick","parameter":"gain"}));
    settle(&mut d, &old);
    let held = |d: &Desktop| data(d).playing("kick", "gain").is_some();
    d.frame(vec![Input::PointerGone]);
    assert!(filled(&mut d) && held(&d));
    let mut film = pages::motion::Film("muted-automation", 0);
    film.snap(&mut d, "");
    for (lane, muted) in [(false, true), (false, false), (true, true), (true, false)] {
        let old = token(&d);
        if lane {
            click(&mut d, "lane-light-5");
        } else {
            click(&mut d, "clip-menu-automation-/1-1");
            click(&mut d, "clip-menu-mute");
        }
        settle(&mut d, &old);
        d.frame(vec![Input::PointerGone]);
        d.pause();
        film.snap(&mut d, "");
        assert_eq!(filled(&mut d), !muted, "{lane}");
        assert_eq!(held(&d), !muted, "{lane}");
    }
    assert_eq!(
        data(&d).lane("kick", "gain").map(|lane| lane.active()),
        Some(true)
    );
}

#[test]
fn direct_parameter_linked_duplicates_edit_together_then_unlink() {
    let mut d = open();
    d.app.open_automation("kick".into(), "pan".into());
    d.frame(vec![]);
    let old = token(&d);
    d.sweep(
        spot(&d, 5, TICKS) + vec2(0., 16.),
        spot(&d, 5, TICKS * 3.) - vec2(0., 15.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    let old = token(&d);
    d.tap(at(&d, "clip-head-automation-kick/pan-1"));
    d.key(Key::D, Modifiers::COMMAND | Modifiers::ALT);
    settle(&mut d, &old);
    let clips = &data(&d).playlist.automation["kick"]["pan"].clips;
    assert_eq!(clips.len(), 2);
    assert!(clips[0].link.is_some());
    let old = token(&d);
    let center = spot(&d, 5, TICKS * 4.) + vec2(0., 18.);
    d.tap(center);
    settle(&mut d, &old);
    let clips = &data(&d).playlist.automation["kick"]["pan"].clips;
    assert_eq!(clips[0].source.points.len(), 3);
    assert_eq!(clips[0].source, clips[1].source);
    let old = token(&d);
    click(&mut d, "clip-menu-automation-kick/pan-2");
    click(&mut d, "clip-menu-unlink");
    settle(&mut d, &old);
    let old = token(&d);
    d.right_click(center);
    settle(&mut d, &old);
    let clips = &data(&d).playlist.automation["kick"]["pan"].clips;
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
    let at_cut = at(&d, "clip-automation-backing/gain-1");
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
fn moving_automation_to_another_lane_keeps_its_channel_and_target_links() {
    let mut d = demo();
    let old = token(&d);
    d.app
        .edit(json!({"op":"link_automation","id":"1","track":"master","parameter":"pan"}));
    settle(&mut d, &old);
    add_automation(&mut d);
    let original = curve(&d).clone();
    let old = token(&d);
    let from = head(&d, 1);
    let to = pos2(from.x, spot(&d, 6, 0.).y);
    d.sweep(from, to, Modifiers::NONE);
    settle(&mut d, &old);
    let mut moved = original.clone();
    moved.clips[0].row = Some(6);
    assert_eq!(curve(&d), &moved);
    assert!(data(&d).playlist.curves["2"].lane.clips.is_empty());
    assert_eq!(data(&d).playlist.linked_curve("master", "pan"), Some("1"));
    undo(&mut d);
    assert_eq!(curve(&d), &original);
    assert!(data(&d).playlist.curves["2"].lane.clips.is_empty());
}
