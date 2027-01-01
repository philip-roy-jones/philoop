use super::*;
use crate::tests::mixer::rack_envelopes;

fn link(d: &mut Desktop, track: &str, key: &str) {
    let old = token(d);
    click(d, "curve-links-1");
    d.pause();
    d.motion(at(d, &format!("track-menu-owner-{track}")));
    d.pause();
    click(d, &format!("track-menu-automation-{track}-{key}"));
    settle(d, &old);
}

#[test]
fn picker_and_top_add_menu_create_independent_automation_channels() {
    let mut d = open();
    let old = token(&d);
    click(&mut d, "picker-Automation");
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    add_automation(&mut d);
    rack_envelopes(&mut d, &["/1", "/2"]);
    assert!(at(&d, "rack-name-/2").y > at(&d, "rack-name-/1").y);
    assert!(data(&d).playlist.automation.is_empty());
    assert!(data(&d)
        .playlist
        .curves
        .values()
        .all(|c| c.targets.is_empty()));
    undo(&mut d);
    rack_envelopes(&mut d, &["/1"]);
}

#[test]
fn add_draw_and_link_one_curve_to_a_folded_bus_and_master() {
    let mut d = nested_drums();
    fold(&mut d, "drums");
    let original = d.prefix(4800);
    let tracks = data(&d).view.tracks.clone();
    add_automation(&mut d);
    rack_envelopes(&mut d, &["/1"]);
    assert_eq!(data(&d).view.playlist_order.last().unwrap(), "/1");
    assert!(data(&d).playlist.curves["1"].targets.is_empty());
    assert!(data(&d).playlist.curves["1"].lane.points.is_empty());
    assert!(!d.app.pages.probes.contains_key("track-menu-owner-backing"));
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.25, 0.75);
    curve_editor::tap(&mut d, 0.75, 0.25);
    curve_editor::close(&mut d);
    for tick in [TICKS, TICKS * 3.] {
        let old = token(&d);
        d.tap(spot(&d, 5, tick));
        settle(&mut d, &old);
    }
    let lane = data(&d).playlist.curves["1"].lane.clone();
    assert_eq!(lane.clips.len(), 2);
    assert_eq!(lane.all_points().count(), 4);
    assert!(lane.value((1.25 * TICKS) as u64) > lane.value((3.75 * TICKS) as u64));
    assert_eq!(hear(&mut d), original);
    link(&mut d, "kit", "pan");
    link(&mut d, "backing", "gain");
    assert!(d.app.agent.history()[0].contains("Automation 1   2 points · 2 targets"));
    rack_envelopes(&mut d, &["/1"]);
    assert_eq!(data(&d).playlist.linked_curve("kit", "pan"), Some("1"));
    assert_eq!(data(&d).playlist.linked_curve("backing", "gain"), Some("1"));
    assert_eq!(data(&d).view.tracks, tracks);
    assert_ne!(hear(&mut d), original);
    d.app.open_automation("kit".into(), "pan".into());
    rack_envelopes(&mut d, &["/1"]);
    assert_eq!(at(&d, "automation-grid"), at(&d, "automation-grid-curve-1"));
    for (track, key) in [("kit", "pan"), ("backing", "gain")] {
        let old = token(&d);
        click(&mut d, "curve-links-1");
        d.pause();
        click(&mut d, &format!("curve-unlink-{track}-{key}"));
        settle(&mut d, &old);
        assert_eq!(data(&d).playlist.linked_curve(track, key), None);
        assert_eq!(data(&d).playlist.curves["1"].lane, lane);
    }
    assert_eq!(hear(&mut d), original);
    undo(&mut d);
    assert_eq!(data(&d).playlist.linked_curve("backing", "gain"), Some("1"));
}

#[test]
fn blank_curve_reorders_reopens_and_survives_erasing_its_last_point() {
    let mut d = open();
    let old = token(&d);
    d.app.edit(
        json!({"op":"automation","track":"master","parameter":"gain","lane":{"points":[[0,1.0]]}}),
    );
    settle(&mut d, &old);
    let master = data(&d).view.playlist_order.len() - 1;
    assert_eq!(data(&d).view.playlist_order[master], "backing/gain");
    d.key(Key::A, Modifiers::NONE);
    add_automation(&mut d);
    rack_envelopes(&mut d, &["backing/gain", "/1"]);
    let old = token(&d);
    d.sweep(
        at(&d, "rack-name-/1"),
        at(&d, "rack-name-backing/gain") - vec2(0., 4.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(
        &data(&d).view.playlist_order[master..],
        ["/1", "backing/gain"]
    );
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
    assert_eq!(
        &data(&d).view.playlist_order[master..],
        ["/1", "backing/gain"]
    );
    rack_envelopes(&mut d, &["/1", "backing/gain"]);
    curve_editor::editor(&mut d);
    curve_editor::tap(&mut d, 0.5, 0.5);
    assert_eq!(
        data(&d).playlist.curves["1"].source_lane(3840).points.len(),
        1
    );
    let old = token(&d);
    d.right_click(curve_editor::point(&d, 0.5, 0.5));
    settle(&mut d, &old);
    assert!(data(&d).playlist.curves["1"]
        .source_lane(3840)
        .points
        .is_empty());
    curve_editor::close(&mut d);
    let old = token(&d);
    d.right_click(at(&d, "rack-name-/1"));
    d.pause();
    click(&mut d, "automation-delete-curve-1");
    settle(&mut d, &old);
    assert!(data(&d).playlist.curves.is_empty());
    assert!(!data(&d).view.playlist_order.iter().any(|id| id == "/1"));
    undo(&mut d);
    assert_eq!(
        &data(&d).view.playlist_order[master..],
        ["/1", "backing/gain"]
    );
}
