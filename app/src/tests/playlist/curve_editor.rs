use super::*;

pub(super) fn editor(d: &mut Desktop) {
    d.pause();
    pages::double_click(d, "picker-automation-/1");
    d.pause();
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::AutomationClip("1".into())));
    assert!(at(d, "curve-editor-1").is_finite());
}

pub(super) fn ramp(d: &mut Desktop) {
    let old = token(d);
    d.app
        .edit(json!({"op":"automation_curve","id":"1","source":{"points":[[0,0.1],[7680,0.9]]}}));
    settle(d, &old);
    let old = token(d);
    d.tap(spot(d, 5, TICKS));
    settle(d, &old);
}

pub(super) fn close(d: &mut Desktop) {
    d.app.close_window(Win::AutomationClip("1".into()));
    front(d);
}

pub(super) fn point(d: &Desktop, x: f32, value: f32) -> Pos2 {
    let pos = at(d, "curve-editor-start").lerp(at(d, "curve-editor-end"), x);
    pos2(
        pos.x,
        at(d, "curve-editor-bottom")
            .lerp(at(d, "curve-editor-top"), value)
            .y,
    )
}

pub(super) fn tap(d: &mut Desktop, x: f32, value: f32) {
    let before = token(d);
    d.tap(point(d, x, value));
    settle(d, &before);
}

#[test]
fn an_empty_placement_opens_for_drawing_a_ramp_with_editable_interpolation() {
    let mut d = open();
    add_automation(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 5, TICKS));
    settle(&mut d, &old);
    let clip = &data(&d).playlist.curves["1"].lane.clips[0];
    assert_eq!(clip.length, 3840);
    assert!(clip.source.points.is_empty());
    let body = spot(&d, 5, 1.5 * TICKS);
    double(&mut d, body);
    d.pause();
    let old = token(&d);
    d.sweep(point(&d, 0.25, 0.2), point(&d, 0.75, 0.8), Modifiers::NONE);
    settle(&mut d, &old);
    let ramp = data(&d).playlist.curves["1"].source_lane(3840);
    assert_eq!(ramp.points.len(), 2);
    assert_eq!((ramp.points[0].0, ramp.points[1].0), (960, 2880));
    let old = token(&d);
    d.sweep(point(&d, 0.5, 0.5), point(&d, 0.5, 0.75), Modifiers::ALT);
    settle(&mut d, &old);
    let bent = data(&d).playlist.curves["1"].source_lane(3840);
    assert_eq!(bent.points, ramp.points);
    assert!(bent.bends.contains_key(&960));
    let old = token(&d);
    click(&mut d, "curve-editor-Step");
    settle(&mut d, &old);
    let stepped = data(&d).playlist.curves["1"].source_lane(3840);
    assert_eq!(stepped.mode, philoop_music::automation::Mode::Step);
    assert!(stepped.bends.is_empty());
    undo(&mut d);
    assert_eq!(data(&d).playlist.curves["1"].source_lane(3840), bent);
}

#[test]
fn an_unplaced_curve_edits_its_own_points_then_controls_both_placements() {
    let mut d = open();
    let frames = d.app.song.as_ref().unwrap().frames;
    let original = d.prefix(4800);
    add_automation(&mut d);
    assert!(!d
        .app
        .editor
        .windows
        .is_visible(&Win::AutomationClip("1".into())));
    editor(&mut d);
    tap(&mut d, 0.25, 0.7);
    let old = token(&d);
    d.sweep(point(&d, 0.25, 0.7), point(&d, 0.5, 0.25), Modifiers::NONE);
    settle(&mut d, &old);
    let source = data(&d).playlist.curves["1"].source_lane(3840);
    assert_eq!(source.points.len(), 1);
    assert_eq!(source.points[0].0, 1920);
    let old = token(&d);
    d.right_click(point(&d, 0.5, 0.25));
    settle(&mut d, &old);
    assert!(data(&d).playlist.curves["1"]
        .source_lane(3840)
        .points
        .is_empty());
    undo(&mut d);
    let old = token(&d);
    click(&mut d, "track-menu-owner-backing");
    d.pause();
    click(&mut d, "track-menu-automation-backing-gain");
    settle(&mut d, &old);
    close(&mut d);
    assert!(data(&d).playlist.curves["1"].lane.clips.is_empty());
    assert_eq!(data(&d).playlist.linked_curve("master", "gain"), Some("1"));
    assert_eq!(d.app.song.as_ref().unwrap().frames, frames);
    assert_eq!(d.prefix(4800), original);
    for (row, tick) in [(5, 0.), (6, TICKS * 2.)] {
        let old = token(&d);
        d.tap(spot(&d, row, tick + 10.));
        settle(&mut d, &old);
    }
    let clips = &data(&d).playlist.curves["1"].lane.clips;
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0].source.points, source.points);
    assert_eq!(clips[0].source, clips[1].source);
    assert_ne!(d.prefix(4800), original);
    let old = token(&d);
    let body = spot(&d, 6, TICKS * 2.5);
    double(&mut d, body);
    d.pause();
    assert_eq!(token(&d), old);
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::AutomationClip("1".into())));
    tap(&mut d, 0.75, 0.9);
    let clips = &data(&d).playlist.curves["1"].lane.clips;
    assert_eq!(clips[0].source.points.len(), 2);
    assert_eq!(clips[0].source, clips[1].source);
}
