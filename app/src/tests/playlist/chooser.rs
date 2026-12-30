use super::*;

fn add(d: &mut Desktop) {
    let old = token(d);
    click(d, "playlist-add-track");
    click(d, "track-menu-add-automation");
    settle(d, &old);
}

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
fn top_add_menu_creates_a_second_independent_automation_without_a_picker() {
    let mut d = open();
    add(&mut d);
    let old = token(&d);
    click(&mut d, "menu-ADD");
    d.pause();
    click(&mut d, "track-menu-add-automation");
    settle(&mut d, &old);
    visible_automation(&mut d, &["curve-1", "curve-2"]);
    assert_eq!(at(&d, "automation-grid"), at(&d, "automation-grid-curve-2"));
    assert!(data(&d).playlist.automation.is_empty());
    assert!(data(&d)
        .playlist
        .curves
        .values()
        .all(|c| c.targets.is_empty()));
    undo(&mut d);
    visible_automation(&mut d, &["curve-1"]);
}

#[test]
fn add_draw_and_link_one_curve_to_a_folded_bus_and_master() {
    let mut d = nested_drums();
    fold(&mut d, "drums");
    let original = d.prefix(4800);
    let tracks = data(&d).view.tracks.clone();
    add(&mut d);
    visible_automation(&mut d, &["curve-1"]);
    assert_eq!(data(&d).view.playlist_order.last().unwrap(), "/1");
    assert!(data(&d).playlist.curves["1"].targets.is_empty());
    assert!(data(&d).playlist.curves["1"].lane.points.is_empty());
    assert!(!d.app.pages.probes.contains_key("track-menu-owner-backing"));
    for (tick, offset) in [(TICKS, -12.), (TICKS * 3., 16.)] {
        let old = token(&d);
        d.tap(pos2(
            ruler(&d, tick).x,
            at(&d, "automation-grid-curve-1").y + offset,
        ));
        settle(&mut d, &old);
    }
    let lane = data(&d).playlist.curves["1"].lane.clone();
    assert_eq!(lane.clips.len(), 2);
    assert_eq!(lane.all_points().count(), 2);
    assert!(lane.value(TICKS as u64) > lane.value(3 * TICKS as u64));
    assert_eq!(hear(&mut d), original);
    link(&mut d, "kit", "pan");
    link(&mut d, "backing", "gain");
    assert!(d.app.agent.history()[0].contains("Automation 1   2 points · 2 targets"));
    visible_automation(&mut d, &["curve-1"]);
    assert_eq!(data(&d).playlist.linked_curve("kit", "pan"), Some("1"));
    assert_eq!(data(&d).playlist.linked_curve("backing", "gain"), Some("1"));
    assert_eq!(data(&d).view.tracks, tracks);
    assert_ne!(hear(&mut d), original);
    d.app.open_automation("kit".into(), "pan".into());
    visible_automation(&mut d, &["curve-1"]);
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
    d.key(Key::A, Modifiers::NONE);
    add(&mut d);
    let old = token(&d);
    d.sweep(
        at(&d, "curve-title-1"),
        at(&d, "track-snare"),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(data(&d).view.playlist_order[1], "/1");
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
    assert_eq!(data(&d).view.playlist_order[1], "/1");
    let at_tick = pos2(ruler(&d, TICKS).x, at(&d, "automation-grid-curve-1").y);
    let old = token(&d);
    d.tap(at_tick);
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.curves["1"].lane.points.len(), 1);
    let old = token(&d);
    d.right_click(at_tick);
    settle(&mut d, &old);
    assert!(data(&d).playlist.curves["1"].lane.points.is_empty());
    let old = token(&d);
    click(&mut d, "automation-more-curve-1");
    d.pause();
    click(&mut d, "automation-delete-curve-1");
    settle(&mut d, &old);
    assert!(data(&d).playlist.curves.is_empty());
    assert!(!data(&d).view.playlist_order.iter().any(|id| id == "/1"));
    undo(&mut d);
    assert_eq!(data(&d).view.playlist_order[1], "/1");
}
