use super::*;

const LINE: f32 = 52.;

/// The open tab's cards on screen, top to bottom.
fn cards(d: &mut Desktop) -> Vec<(String, Pos2)> {
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let kinds = ["midi-", "empty-", "source-", "audio-", "automation-"];
    let mut cards: Vec<_> = d
        .app
        .pages
        .probes
        .iter()
        .filter_map(|(key, at)| {
            let card = key.strip_prefix("picker-")?;
            let card = kinds
                .iter()
                .any(|kind| card.starts_with(kind))
                .then_some(card)?;
            Some((card.to_owned(), *at))
        })
        .collect();
    cards.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    cards
}

fn names(d: &mut Desktop) -> Vec<String> {
    cards(d).into_iter().map(|card| card.0).collect()
}

fn show(d: &mut Desktop, tab: &str) {
    click(d, &format!("picker-{tab}"));
    d.frame(vec![Input::PointerGone]);
}

fn edit(d: &mut Desktop, op: Value) {
    let old = token(d);
    assert!(d.app.edit(op));
    settle(d, &old);
}

fn scroll(d: &mut Desktop, at: Pos2, down: f32) {
    d.motion(at);
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -down),
        modifiers: Modifiers::NONE,
    }]);
    d.pause();
}

/// Where every clip is drawn in the Playlist.
fn clips(d: &mut Desktop) -> Vec<(String, Pos2)> {
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let probes = d.app.pages.probes.iter();
    let mut clips: Vec<_> = probes
        .filter(|(key, _)| key.starts_with("clip-") || key.starts_with("audio-"))
        .map(|(key, at)| (key.clone(), *at))
        .collect();
    clips.sort_by(|a, b| a.0.cmp(&b.0));
    clips
}

/// Edits the open song the way a connected agent does.
fn agent(d: &Desktop) -> impl FnMut(&mut Desktop, Value) {
    let mut desk = philoop::Desk::default();
    let song = desk
        .request(&json!({"op":"open","path":d.workspace()}), false)
        .unwrap();
    let mut last = song["token"].clone();
    move |d, mut op| {
        let old = token(d);
        op["token"] = last.clone();
        last = desk.request(&op, false).unwrap()["token"].clone();
        settle(d, &old);
    }
}

#[test]
fn new_clips_go_to_the_very_top_of_every_tab_and_stay_there_after_reopening() {
    let mut d = open();
    let path = d.dir.path().join("vox.wav");
    wav(&path, 48000, 0.2);
    for op in [
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":[[0,0.8]]}}),
        json!({"op":"automation","track":"snare","parameter":"pan","lane":{"points":[[0,0.5]]}}),
        json!({"op":"add_automation","id":"1"}),
        json!({"op":"import","path":path,"start":0}),
        json!({"op":"add_track","id":"air","kind":"audio"}),
        json!({"op":"arrange","edits":[{"path":["playlist","picker"]}]}),
    ] {
        edit(&mut d, op);
    }
    assert!(data(&d).playlist.picker.is_empty());
    let (order, placed) = (data(&d).view.playlist_order.clone(), clips(&mut d));
    assert!(placed.len() > 7);
    let mut tabs = vec![];
    for (tab, oldest) in [
        ("MIDI", "midi-kick.1"),
        ("Audio", "source-vox"),
        ("Automation", "automation-kick/gain"),
    ] {
        show(&mut d, tab);
        let first = cards(&mut d).remove(0);
        assert_eq!(first.0, oldest);
        let mut expected = names(&mut d);
        for _ in 0..3 {
            let old = token(&d);
            click(&mut d, "picker-empty");
            settle(&mut d, &old);
            let mut now = cards(&mut d);
            assert_eq!(now[0].1, first.1, "{tab}");
            assert!(!expected.contains(&now[0].0), "{tab}: {now:?}");
            expected.insert(0, now.remove(0).0);
            expected.truncate(names(&mut d).len());
            assert_eq!(names(&mut d), expected);
        }
        undo(&mut d);
        expected.remove(0);
        let now = names(&mut d);
        assert_eq!(now[..expected.len()], expected);
        tabs.push((tab, now));
    }
    assert_eq!(data(&d).view.playlist_order[..order.len()], order);
    assert_eq!(clips(&mut d), placed);
    let mut d = reopen(d);
    for (tab, expected) in tabs {
        show(&mut d, tab);
        assert_eq!(names(&mut d), expected, "{tab}");
    }
    assert_eq!(clips(&mut d), placed);
}

#[test]
fn the_plus_button_stays_put_above_a_long_list_and_shows_the_clip_it_adds() {
    let mut d = super::super::untitled::launch();
    front(&mut d);
    let mut film = pages::motion::Film("pinned", 0);
    let mut plus = None;
    for tab in ["MIDI", "Audio", "Automation"] {
        click(&mut d, &format!("picker-{tab}"));
        let picker = d.app.editor.picker_rect;
        let count = (picker.height() / LINE) as usize + 2;
        for i in 1..=count {
            edit(
                &mut d,
                match tab {
                    "MIDI" => json!({"op":"add_pattern","id":format!("long.{i}")}),
                    "Audio" => json!({"op":"add_track","kind":"audio","id":format!("long-{i}"),
                        "name":format!("Long {i}")}),
                    _ => json!({"op":"add_automation","id":i.to_string()}),
                },
            );
        }
        let button = *plus.get_or_insert(at(&d, "picker-empty"));
        let first = cards(&mut d);
        assert!(first.len() < count, "{tab} fits without scrolling");
        assert!(first[0].1.y > button.y + 48., "{tab}: {first:?}");
        film.snap(&mut d, "");
        scroll(&mut d, first[3].1, 220.);
        film.snap(&mut d, "");
        let scrolled = cards(&mut d);
        assert_ne!(scrolled[0].0, first[0].0, "{tab}");
        assert_eq!(at(&d, "picker-empty"), button, "{tab}");
        let old = token(&d);
        click(&mut d, "picker-empty");
        settle(&mut d, &old);
        d.pause();
        film.snap(&mut d, "");
        let now = cards(&mut d);
        assert!(!now[0].0.contains("long"), "{tab}: {now:?}");
        assert_eq!(now[0].1, first[0].1, "{tab}");
        assert_eq!(now[1].0, first[0].0, "{tab}");
        assert_eq!(at(&d, "picker-empty"), button, "{tab}");
    }
}

#[test]
fn an_agents_new_clip_goes_on_top_without_moving_the_cards_scrolled_into_view() {
    let mut d = super::super::untitled::launch();
    front(&mut d);
    let long: Vec<_> = (1..=40)
        .map(|i| json!({"path":["playlist","patterns",format!("long.{i}")],"value":{"name":"Long","events":{}}}))
        .collect();
    edit(&mut d, json!({"op":"arrange","edits":long}));
    let mut ask = agent(&d);
    let first = cards(&mut d);
    assert_eq!(first[0].0, "midi-long.1");
    ask(
        &mut d,
        json!({"op":"add_pattern","id":"riff","name":"Riff"}),
    );
    let now = cards(&mut d);
    assert_eq!(now[0], ("midi-riff".into(), first[0].1));
    assert_eq!(now[1].0, "midi-long.1");

    scroll(&mut d, first[3].1, 220.);
    let seen = cards(&mut d);
    assert!(seen.len() > 3 && seen[0].0 == "midi-long.4", "{seen:?}");
    ask(
        &mut d,
        json!({"op":"add_pattern","id":"hook","name":"Hook"}),
    );
    assert_eq!(data(&d).view.picker.midi[..2], ["midi:hook", "midi:riff"]);
    assert_eq!(cards(&mut d), seen);
    ask(&mut d, json!({"op":"delete_pattern","pattern":"riff"}));
    assert_eq!(data(&d).view.picker.midi[..2], ["midi:hook", "midi:long.1"]);
    assert_eq!(cards(&mut d), seen);

    scroll(&mut d, first[3].1, -4000.);
    assert_eq!(names(&mut d)[..2], ["midi-hook", "midi-long.1"]);
}

#[test]
fn automation_without_a_point_waits_where_its_first_point_puts_it() {
    let mut d = open();
    for track in ["keys", "pad"] {
        edit(
            &mut d,
            json!({"op":"automation","track":track,"parameter":"gain","lane":{"points":[[0,0.5]]}}),
        );
    }
    show(&mut d, "Automation");
    assert_eq!(
        names(&mut d),
        ["automation-pad/gain", "automation-keys/gain"]
    );
    for (track, parameter) in [("kick", "gain"), ("snare", "pan")] {
        d.app.open_automation(track.into(), parameter.into());
        d.frame(vec![]);
    }
    let waiting = cards(&mut d);
    let order = |d: &mut Desktop, expected: [&str; 4]| {
        assert_eq!(
            names(d)[..4],
            expected.map(|row| format!("automation-{row}"))
        );
    };
    order(&mut d, ["snare/pan", "kick/gain", "pad/gain", "keys/gain"]);
    let old = token(&d);
    d.tap(spot(&d, 5, TICKS));
    settle(&mut d, &old);
    assert!(data(&d).playlist.automation["snare"].contains_key("pan"));
    assert_eq!(cards(&mut d), waiting);

    edit(&mut d, json!({"op":"add_automation","id":"1"}));
    order(&mut d, ["/1", "snare/pan", "kick/gain", "pad/gain"]);
    click(&mut d, "rack-name-kick/gain");
    let old = token(&d);
    d.tap(spot(&d, 6, TICKS));
    settle(&mut d, &old);
    order(&mut d, ["kick/gain", "/1", "snare/pan", "pad/gain"]);

    let placed = cards(&mut d);
    for row in ["snare/pan", "keys/gain"] {
        click(&mut d, &format!("rack-name-{row}"));
        let old = token(&d);
        d.key(Key::X, Modifiers::COMMAND);
        settle(&mut d, &old);
        assert!(!data(&d).view.playlist_order.contains(&row.to_owned()));
        assert_eq!(cards(&mut d), placed, "{row}");
        undo(&mut d);
        assert!(data(&d).view.playlist_order.contains(&row.to_owned()));
        assert_eq!(cards(&mut d), placed, "{row}");
    }
}

#[test]
fn clips_with_the_same_name_keep_their_numbers_when_a_new_one_arrives() {
    let mut d = open();
    let number = |d: &mut Desktop, pattern: &str| {
        d.app.pages.probes.clear();
        let shapes = d.frame_output(vec![], false).shapes;
        let card = at(d, &format!("picker-midi-{pattern}"));
        let picker = d.app.editor.picker_rect;
        shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t)
                    if picker.contains(t.pos) && (t.pos.y - card.y).abs() < LINE / 2. =>
                {
                    t.galley.text().strip_prefix('#').map(str::to_owned)
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    let name = midi(&d, "kick.1").name.clone();
    let clips = data(&d).view.midi_clips();
    let count = clips.filter(|clip| clip.name == name).count();
    let before = ["kick.1", "kick.2"].map(|id| number(&mut d, id));
    assert_eq!(before, ["1", "2"]);
    for i in 1..=2 {
        let id = format!("new.{i}");
        edit(&mut d, json!({"op":"add_pattern","id":id,"name":name}));
        assert_eq!(names(&mut d)[0], format!("midi-{id}"));
        assert_eq!(number(&mut d, &id), (count + i).to_string());
        assert_eq!(["kick.1", "kick.2"].map(|id| number(&mut d, id)), before);
    }
}

#[test]
fn audio_cards_move_by_hand_past_new_ones_without_moving_clips_or_channels() {
    let mut d = open();
    let path = d.dir.path().join("vox.wav");
    wav(&path, 48000, 0.2);
    for op in [
        json!({"op":"import","path":path,"start":0}),
        json!({"op":"add_track","id":"room","kind":"audio"}),
        json!({"op":"add_track","id":"air","kind":"audio"}),
        json!({"op":"arrange","edits":[{"path":["playlist","audio_sources","vox"]}]}),
    ] {
        edit(&mut d, op);
    }
    let clip = format!("audio-{}", data(&d).view.audio[0].id);
    show(&mut d, "Audio");
    let order = |d: &mut Desktop, expected: [&str; 3]| assert_eq!(names(d), expected);
    order(&mut d, [&clip, "empty-air", "empty-room"]);
    let (rows, placed) = (data(&d).view.playlist_order.clone(), clips(&mut d));
    let card = |d: &Desktop| at(d, &format!("picker-{clip}"));

    let old = token(&d);
    let below = at(&d, "picker-empty-air") + vec2(0., 10.);
    d.sweep(card(&d), below, Modifiers::NONE);
    settle(&mut d, &old);
    order(&mut d, ["empty-air", &clip, "empty-room"]);

    let old = token(&d);
    d.key(Key::ArrowDown, Modifiers::ALT);
    settle(&mut d, &old);
    order(&mut d, ["empty-air", "empty-room", &clip]);

    let old = token(&d);
    d.right_click(card(&d));
    click(&mut d, "track-menu-up");
    settle(&mut d, &old);
    order(&mut d, ["empty-air", &clip, "empty-room"]);

    let old = token(&d);
    d.motion(card(&d));
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., 1.),
        modifiers: Modifiers::SHIFT,
    }]);
    settle(&mut d, &old);
    order(&mut d, [&clip, "empty-air", "empty-room"]);

    edit(&mut d, json!({"op":"add_track","id":"new","kind":"audio"}));
    assert_eq!(
        names(&mut d),
        ["empty-new", &clip, "empty-air", "empty-room"]
    );
    assert_eq!(data(&d).view.playlist_order[..rows.len()], rows);
    assert_eq!(clips(&mut d), placed);
}

#[test]
fn a_queued_card_move_and_an_agents_new_clip_both_land_on_top() {
    let mut d = open();
    for id in ["1", "2"] {
        edit(&mut d, json!({"op":"add_automation","id":id}));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let original = std::mem::replace(&mut d.app.bridge.events, rx);
    for (name, tick) in [("Earlier", 240), ("Later", 480)] {
        assert!(d.app.edit(Edit::Marker { name, tick }));
    }
    assert!(d.app.edit(json!({"op":"move_card","card":"automation:/1"})));
    let first = original
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    fixtures::edit(
        &d.workspace(),
        json!([{"path":["playlist","curves","9"],"value":data(&d).score["playlist"]["curves"]["2"]}]),
    )
    .unwrap();
    tx.send(first).unwrap();
    d.frame(vec![]);
    d.app.bridge.events = original;
    pages::saved(&mut d);
    assert!(d.app.unconfirmed.is_empty(), "{}", d.app.pages.failed);
    let automation = |d: &Desktop| data(d).view.picker.automation.clone();
    assert_eq!(
        automation(&d),
        ["automation:/1", "automation:/9", "automation:/2"]
    );
    undo(&mut d);
    assert_eq!(
        automation(&d),
        ["automation:/9", "automation:/2", "automation:/1"]
    );
}

#[test]
fn the_change_history_names_an_agents_reorder_but_not_the_place_of_a_new_card() {
    let mut d = open();
    let mut ask = agent(&d);
    for (op, text) in [
        (
            json!({"op":"add_automation","id":"1"}),
            "Added Automation 1   0 points · 0 targets",
        ),
        (
            json!({"op":"add_automation","id":"2"}),
            "Added Automation 2   0 points · 0 targets",
        ),
        (
            json!({"op":"move_card","card":"automation:/1"}),
            "Reordered the picker",
        ),
    ] {
        ask(&mut d, op);
        assert_eq!(d.app.agent.history()[0], format!("External edit\n{text}"));
    }
    assert_eq!(
        data(&d).view.picker.automation,
        ["automation:/1", "automation:/2"]
    );
}
