use super::*;
use philoop_music::automation::Lane;

fn curve(d: &Desktop) -> &Lane {
    &data(d).playlist.curves["1"].lane
}

fn armed() -> Desktop {
    let mut d = open();
    add_automation(&mut d);
    click(&mut d, "rack-name-/1");
    assert!(curve(&d).clips.is_empty());
    d
}

#[test]
fn rack_curve_moves_between_lanes_then_edits_and_bypasses_in_place() {
    let mut d = armed();
    let midi = data(&d).playlist.placements.clone();
    curve_editor::ramp(&mut d);
    let original = curve(&d).clips[0].clone();
    assert_eq!(
        (original.row, original.tick, original.length),
        (Some(5), 3840, 7680)
    );
    assert_eq!(original.source.points.len(), 2);

    let old = token(&d);
    let from = at(&d, "clip-head-automation-/1-1");
    d.sweep(from, spot(&d, 6, 3. * TICKS), Modifiers::NONE);
    settle(&mut d, &old);
    let moved = &curve(&d).clips[0];
    assert_eq!((moved.row, moved.tick), (Some(6), 7680));
    assert_eq!(moved.source, original.source);

    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.5, 0.125);
    curve_editor::close(&mut d);
    let edited = curve(&d).clone();
    assert_eq!(edited.clips.len(), 1);
    assert_eq!(edited.clips[0].row, Some(6));
    let points = &edited.clips[0].source.points;
    assert_eq!(points.len(), 3);
    assert_eq!(points[1].0, 3840);
    assert!(points[1].1 < 0.25);
    let old = token(&d);
    click(&mut d, "rack-bypass-/1");
    settle(&mut d, &old);
    assert!(curve(&d).bypass);
    assert_eq!(curve(&d).clips, edited.clips);
    assert_eq!(data(&d).playlist.placements, midi);
    undo(&mut d);
    assert_eq!(curve(&d), &edited);
}

#[test]
fn a_draft_and_a_free_curve_can_share_a_lane_and_still_edit_separately() {
    let mut d = armed();
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.25, 0.75);
    curve_editor::close(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 5, TICKS));
    settle(&mut d, &old);
    click(&mut d, "picker-MIDI");
    d.app.pages.probes.clear();
    d.app.open_automation("kick".into(), "pan".into());
    d.frame(vec![]);
    assert!(d.app.pages.probes.contains_key("rack-preview-kick/pan"));
    let old = token(&d);
    d.tap(spot(&d, 5, 3. * TICKS));
    settle(&mut d, &old);
    let pan = data(&d).playlist.automation["kick"]["pan"].clone();
    assert_eq!(pan.clips[0].row, Some(5));
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.5, 0.125);
    curve_editor::close(&mut d);
    assert_eq!(curve(&d).clips[0].source.points.len(), 2);
    assert_eq!(data(&d).playlist.automation["kick"]["pan"], pan);
}

#[test]
fn a_channel_can_span_lanes_and_pasting_keeps_each_clips_lane() {
    let mut d = armed();
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.25, 0.75);
    curve_editor::close(&mut d);
    for (row, bar) in [(5, 1.), (7, 3.)] {
        let old = token(&d);
        d.tap(spot(&d, row, bar * TICKS));
        settle(&mut d, &old);
    }
    let first = curve(&d).clips[0].clone();
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.5, 0.125);
    curve_editor::close(&mut d);
    assert_eq!(curve(&d).clips[0].row, first.row);
    assert_eq!(curve(&d).clips[0].tick, first.tick);
    assert_eq!(curve(&d).clips[0].source, curve(&d).clips[1].source);
    assert_eq!(curve(&d).clips[1].source.points.len(), 2);
    d.tap(at(&d, "clip-head-automation-/1-2"));
    d.key(Key::C, Modifiers::COMMAND);
    let old = token(&d);
    d.app
        .edit(json!({"op":"automation_curve","id":"1","source":{"points":[[120,0.25]]}}));
    settle(&mut d, &old);
    d.app.song_position(BAR * 5);
    let old = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &old);
    let clips = &curve(&d).clips;
    assert_eq!(clips.len(), 3);
    assert_eq!(clips[0].row, Some(5));
    assert_eq!(clips[1].row, Some(7));
    assert_eq!(clips[2].row, Some(7));
    assert_eq!(clips[2].tick, 5 * TICKS as u64);
    assert_eq!(clips[2].source.points, [(120, 0.25)]);
    assert_eq!(clips[2].source, clips[1].source);
    assert_eq!(clips[2].link, clips[1].link);
}
