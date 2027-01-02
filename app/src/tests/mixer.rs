use super::pages::{self, at, click, motion::Film, saved, settle, token};
use super::*;
use crate::editor::Parameter;
use philoop_music::playlist::Kind;

fn open() -> Desktop {
    let mut d = console();
    inspect(&mut d, "kick");
    d
}

fn console() -> Desktop {
    let mut d = pages::open();
    d.app.editor.browser.collapsed = true;
    front(&mut d);
    d
}

fn front(d: &mut Desktop) {
    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    d.frame(vec![]);
}

fn data(d: &Desktop) -> &authoring_bridge::Pages {
    d.app.song.as_ref().unwrap().pages.as_ref().unwrap()
}

fn score(d: &Desktop) -> &Value {
    &data(d).score
}

fn effects(d: &Desktop, track: &str) -> Value {
    score(d)["tracks"][track]["effects"].clone()
}

fn shows(d: &mut Desktop, text: &str) -> bool {
    texts(d).iter().any(|t| t == text)
}

fn lock_writer(d: &Desktop) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db
}

fn drag(d: &mut Desktop, key: &str, delta: Vec2) {
    let a = at(d, key);
    d.motion(a);
    d.button(a, true);
    d.motion(a + delta);
    d.button(a + delta, false);
    d.frame(vec![]);
    d.check();
}

fn pause(d: &mut Desktop) {
    for _ in 0..24 {
        d.frame(vec![]);
    }
}

pub(super) fn right_click(d: &mut Desktop, key: &str) {
    right_click_with(d, key, Modifiers::NONE);
}

pub(super) fn right_click_with(d: &mut Desktop, key: &str, modifiers: Modifiers) {
    d.frame(vec![]);
    let at = at(d, key);
    d.app.probes.modifiers = modifiers;
    d.motion(at);
    for pressed in [true, false] {
        d.frame(vec![Input::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers,
        }]);
    }
    d.app.probes.modifiers = Modifiers::NONE;
    d.frame(vec![]);
    d.check();
}

fn mod_click(d: &mut Desktop, key: &str, modifiers: Modifiers) {
    d.frame(vec![]);
    let pos = at(d, key);
    d.app.probes.modifiers = modifiers;
    d.motion(pos);
    for pressed in [true, false] {
        d.frame(vec![
            Input::PointerMoved(pos),
            Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            },
        ]);
    }
    d.app.probes.modifiers = Modifiers::NONE;
    d.frame(vec![]);
    d.check();
}

fn ctrl_click(d: &mut Desktop, key: &str) {
    mod_click(d, key, Modifiers::CTRL);
}

fn shift_click(d: &mut Desktop, key: &str) {
    mod_click(d, key, Modifiers::SHIFT);
}

fn shift_wheel(d: &mut Desktop, key: &str, lines: f32) {
    d.frame(vec![]);
    let pos = at(d, key);
    d.app.probes.modifiers = Modifiers::SHIFT;
    d.motion(pos);
    d.frame(vec![
        Input::PointerMoved(pos),
        Input::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0., lines),
            modifiers: Modifiers::SHIFT,
        },
    ]);
    d.app.probes.modifiers = Modifiers::NONE;
    d.frame(vec![]);
    d.check();
}

fn slot_menu(d: &mut Desktop, slot: usize, item: &str) {
    pause(d);
    click(d, &format!("mixer-slot-menu-{slot}"));
    d.frame(vec![]);
    d.frame(vec![]);
    click(d, &format!("mixer-item-{item}"));
}

fn clicks(d: &mut Desktop, key: &str) {
    let t = token(d);
    click(d, key);
    settle(d, &t);
}

pub(super) fn undo(d: &mut Desktop) {
    let t = token(d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(d, &t);
}

fn redo(d: &mut Desktop) {
    let t = token(d);
    d.key(Key::Y, Modifiers::COMMAND);
    settle(d, &t);
}

fn settle_loop(d: &mut Desktop, len: usize) {
    d.pull(len * 40);
}

pub(super) fn hear(d: &mut Desktop) -> Vec<[f32; 2]> {
    let expected = d.render(8192);
    play_probe(d);
    let live = d.pull(expected.len());
    compare(&live, &expected);
    d.app.stop();
    d.wait(|s| !s.playing() && !s.pending());
    live
}

fn track<'a>(d: &'a Desktop, id: &str) -> &'a philoop::TrackView {
    data(d).view.tracks.iter().find(|t| t.id == id).unwrap()
}

fn inspect(d: &mut Desktop, id: &str) {
    d.app.inspect_mixer(id);
    d.frame(vec![]);
    d.frame(vec![]);
    assert_eq!(d.app.editor.track, id);
}

fn edit(d: &mut Desktop, command: Value) {
    let old = token(d);
    assert!(d.app.edit(command), "{}", d.app.status);
    settle(d, &old);
}

fn route(d: &mut Desktop, track: &str, to: &str) {
    edit(
        d,
        json!({"op":"connect","from":"backing","track":track,"to":to}),
    );
}

fn add_insert(d: &mut Desktop, id: &str, name: &str) {
    edit(
        d,
        json!({"op":"add_track","kind":"bus","id":id,"name":name}),
    );
}

fn insert_ids(d: &Desktop) -> Vec<&str> {
    data(d)
        .view
        .tracks
        .iter()
        .filter(|t| t.kind == Kind::Bus)
        .map(|t| t.id.as_str())
        .collect()
}

#[test]
fn a_new_song_shows_only_master_until_an_insert_is_added_and_undo_removes_it() {
    let mut d = super::untitled::launch();
    front(&mut d);
    let before = score(&d).clone();
    let master = at(&d, "mixer-backing");
    let append = at(&d, "mixer-append-insert");
    assert!(append.x > master.x && append.y > master.y);
    assert!(d.app.editor.bottom_rect.contains(append));
    let check_master = |d: &mut Desktop| {
        d.app.pages.probes.clear();
        d.frame(vec![]);
        assert_eq!(at(d, "mixer-backing"), master);
        assert_eq!(at(d, "mixer-append-insert"), append);
        assert!(!d.app.pages.probes.contains_key("mixer-add-insert"));
        assert!(d.app.editor.bottom_rect.contains(at(d, "mixer-routing")));
        assert!(!d.app.pages.probes.contains_key("mixer-sampler"));
        assert!(!d.app.pages.probes.contains_key("mixer-scroll"));
        assert!(!d.app.pages.probes.contains_key("mixer-insert"));
        assert!(insert_ids(d).is_empty());
        assert_eq!(score(d), &before);
    };
    check_master(&mut d);
    click(&mut d, "mixer-backing");
    let old = token(&d);
    d.key(Key::End, Modifiers::NONE);
    d.key(Key::ArrowRight, Modifiers::NONE);
    d.key(Key::A, Modifiers::COMMAND);
    assert_eq!(d.app.editor.track, "backing");
    assert_eq!(token(&d), old);
    clicks(&mut d, "mixer-append-insert");
    assert_eq!(d.app.editor.track, "insert");
    assert_eq!(insert_ids(&d), ["insert"]);
    let insert = track(&d, "insert");
    assert_eq!(insert.name, "Insert");
    assert!(insert.strip.inputs.is_empty());
    assert!(insert.strip.effects.is_empty());
    assert!(insert.strip.slots.iter().all(Option::is_none));
    assert_eq!(insert.outputs.len(), 1);
    let cable = &insert.outputs[0];
    assert_eq!(cable.bus, "backing");
    assert_eq!(cable.gain, 1.);
    assert!(!cable.pre);
    let strip = at(&d, "mixer-insert");
    assert!((strip.x - append.x).abs() < 2.);
    let next = at(&d, "mixer-append-insert");
    assert_eq!(next.y, append.y);
    assert!(((next.x - strip.x) - (strip.x - master.x)).abs() <= 3.);
    Film("mixer-add", 0).snap(&mut d, "");
    undo(&mut d);
    check_master(&mut d);
    redo(&mut d);
    assert_eq!(at(&d, "mixer-insert"), strip);
    assert_eq!(at(&d, "mixer-append-insert"), next);
    assert_eq!(insert_ids(&d), ["insert"]);
}

#[test]
fn the_append_button_works_from_header_to_footer_without_rerouting_sources() {
    let mut d = console();
    let sources = data(&d).view.tracks.clone();
    for (edge, id) in [("mixer-backing", "insert"), ("mixer-fx-insert", "insert-2")] {
        let append = at(&d, "mixer-append-insert");
        let old = token(&d);
        d.click(pos2(append.x, at(&d, edge).y));
        settle(&mut d, &old);
        assert_eq!(d.app.editor.track, id);
        assert!(track(&d, id).strip.inputs.is_empty());
        assert!((at(&d, &format!("mixer-{id}")).x - append.x).abs() < 2.);
        assert!(at(&d, "mixer-append-insert").x > append.x);
    }
    assert_eq!(insert_ids(&d), ["insert", "insert-2"]);
    for source in sources {
        assert_eq!(track(&d, &source.id).outputs, source.outputs);
    }
}

#[test]
fn insert_navigation_follows_visible_strips_and_never_writes_the_song() {
    let mut d = console();
    let buses: Vec<_> = ["room", "echo", "hall"]
        .into_iter()
        .flat_map(|name| ('a'..='k').map(move |suffix| format!("{name}-{suffix}")))
        .collect();
    for id in &buses {
        add_insert(&mut d, id, id);
    }
    assert_eq!(insert_ids(&d), buses);
    let before = token(&d);
    let tracks = data(&d).view.tracks.clone();
    let master = at(&d, "mixer-backing");
    let first = at(&d, "mixer-room-a");
    let second = at(&d, "mixer-room-b");
    assert_eq!(master.y, first.y);
    assert_eq!(first.y, second.y);
    assert!(master.x < first.x && first.x < second.x);
    for id in [
        "mixer-kick",
        "mixer-keys",
        "mixer-output",
        "mixer-add-send",
        "mixer-empty",
    ] {
        assert!(!d.app.pages.probes.contains_key(id), "{id}");
    }
    click(&mut d, "mixer-room-a");
    shift_click(&mut d, "mixer-room-c");
    assert_eq!(d.app.editor.tracks.len(), 3);
    ctrl_click(&mut d, "mixer-room-b");
    assert_eq!(
        d.app.editor.tracks,
        ["room-a".into(), "room-c".into()].into()
    );
    d.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(d.app.editor.track, "room-g");
    d.key(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(d.app.editor.track, "room-c");
    d.key(Key::Home, Modifiers::NONE);
    assert_eq!(d.app.editor.track, "backing");
    d.key(Key::A, Modifiers::COMMAND);
    assert_eq!(d.app.editor.tracks.len(), buses.len());
    assert!(buses.iter().all(|id| d.app.editor.tracks.contains(id)));
    assert!(!d.app.editor.tracks.contains("backing"));
    d.app.pages.probes.clear();
    d.key(Key::End, Modifiers::NONE);
    d.frame(vec![]);
    assert_eq!(d.app.editor.track, "hall-k");
    let last = at(&d, "mixer-hall-k");
    let append = at(&d, "mixer-append-insert");
    assert!(d.app.editor.bottom_rect.contains(last));
    assert!(d.app.editor.bottom_rect.contains(append));
    assert!(((append.x - last.x) - (second.x - first.x)).abs() < 2.);
    assert_eq!(at(&d, "mixer-backing"), master);
    d.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(d.app.editor.track, "hall-j");
    d.key(Key::Home, Modifiers::NONE);
    d.key(Key::ArrowRight, Modifiers::NONE);
    d.frame(vec![]);
    assert_eq!(d.app.editor.track, "room-a");
    assert_eq!(at(&d, "mixer-room-a"), first);
    saved(&mut d);
    assert_eq!(token(&d), before);
    assert_eq!(data(&d).view.tracks, tracks);
}

#[test]
fn insert_order_survives_routing_rename_delete_undo_and_reopen() {
    let mut d = console();
    let dry = hear(&mut d);
    let playlist = data(&d).view.playlist_order.clone();
    let kick = at(&d, "picker-midi-kick.1");
    edit(
        &mut d,
        json!({"op":"connect","from":"backing","track":"snare","new_insert":"Room"}),
    );
    let first = at(&d, "mixer-room");
    edit(
        &mut d,
        json!({"op":"connect","from":"backing","track":"kick","new_insert":"Kit"}),
    );
    route(&mut d, "hat", "kit");
    route(&mut d, "kit", "room");
    let second = at(&d, "mixer-kit");
    assert!(first.x < second.x);
    let check = |d: &mut Desktop| {
        d.app.pages.probes.clear();
        d.frame(vec![]);
        assert_eq!(data(d).view.playlist_order, playlist);
        assert_eq!(insert_ids(d), ["room", "kit"]);
        assert_eq!(at(d, "picker-midi-kick.1"), kick);
        assert_eq!(at(d, "mixer-room"), first);
        assert_eq!(at(d, "mixer-kit"), second);
        for key in [
            "mixer-scroll",
            "mixer-kick",
            "mixer-hat",
            "mixer-fold-room",
            "mixer-output-kit",
            "rack-name-room",
        ] {
            assert!(!d.app.pages.probes.contains_key(key), "{key}");
        }
    };

    assert_eq!(track(&d, "kit").outputs[0].bus, "room");
    assert_eq!(track(&d, "kick").outputs[0].bus, "kit");
    check(&mut d);
    compare(&hear(&mut d), &dry);
    let old = token(&d);
    drag(&mut d, "mixer-kit", first - second);
    saved(&mut d);
    assert_eq!(token(&d), old);
    assert!(philoop::ArrangementEdit::plan(
        score(&d),
        &data(&d).clock,
        &json!({"op":"connect","from":"backing","track":"room","to":"kit"})
    )
    .is_err());
    edit(&mut d, json!({"op":"track","track":"room","folded":true}));
    check(&mut d);
    click(&mut d, "mixer-kit");
    assert!(shows(&mut d, "Mixer - Kit"));
    edit(&mut d, json!({"op":"track","track":"kit","name":"Drums"}));
    assert!(shows(&mut d, "Mixer - Drums"));
    check(&mut d);
    d.save_song();
    d.app
        .send(json!({"op":"open","path":d.dir.path().join("test.phlp")}));
    d.wait(|a| !a.opening() && !a.bridge.unsettled());
    front(&mut d);
    check(&mut d);
    assert_eq!(track(&d, "kit").name, "Drums");
    assert_eq!(track(&d, "kit").outputs[0].bus, "room");
    right_click(&mut d, "mixer-room");
    clicks(&mut d, "mixer-item-delete-track");
    assert_eq!(insert_ids(&d), ["kit"]);
    assert!(track(&d, "kit").outputs.is_empty());
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(!d.app.pages.probes.contains_key("mixer-room"));
    assert_eq!(at(&d, "mixer-kit"), first);
    assert_eq!(data(&d).view.playlist_order, playlist);
    assert_eq!(at(&d, "picker-midi-kick.1"), kick);
    undo(&mut d);
    assert_eq!(track(&d, "kit").outputs[0].bus, "room");
    check(&mut d);
    compare(&hear(&mut d), &dry);
}

#[test]
fn moving_an_insert_fader_is_one_edit_and_cancelling_preserves_the_insert() {
    let mut d = console();
    add_insert(&mut d, "room", "Room");
    let before = score(&d).clone();
    let old = token(&d);
    let fader = at(&d, "mixer-fader-room");
    d.motion(fader);
    d.button(fader, true);
    let to = fader + vec2(0., 42.);
    d.motion(to);
    d.key(Key::Escape, Modifiers::NONE);
    d.button(to, false);
    saved(&mut d);
    assert_eq!(token(&d), old);
    drag(&mut d, "mixer-fader-room", vec2(0., 36.));
    settle(&mut d, &old);
    let insert = track(&d, "room");
    assert_eq!(insert.name, "Room");
    assert!(insert.strip.gain < 1.);
    assert_eq!(insert_ids(&d), ["room"]);
    undo(&mut d);
    assert_eq!(score(&d), &before);
    redo(&mut d);
    assert!(track(&d, "room").strip.gain < 1.);
}

#[test]
fn an_explicit_insert_accepts_effects_before_an_instrument_is_routed_to_it() {
    let mut d = console();
    let dry = hear(&mut d);
    clicks(&mut d, "mixer-append-insert");
    assert_eq!(d.app.editor.track, "insert");
    let old = token(&d);
    slot_menu(&mut d, 2, "gain");
    settle(&mut d, &old);
    assert_eq!(insert_ids(&d), ["insert"]);
    assert!(track(&d, "insert").strip.slots[1].is_some());
    assert!(track(&d, "insert").strip.inputs.is_empty());
    assert_eq!(track(&d, "kick").outputs[0].bus, "backing");
    compare(&hear(&mut d), &dry);
    route(&mut d, "kick", "insert");
    assert_eq!(track(&d, "insert").strip.inputs, ["kick"]);
    clicks(&mut d, "mixer-mute-insert");
    assert_ne!(hear(&mut d), dry);
    undo(&mut d);
    undo(&mut d);
    assert!(track(&d, "insert").strip.inputs.is_empty());
    assert!(track(&d, "insert").strip.slots[1].is_some());
    undo(&mut d);
    assert!(track(&d, "insert").strip.slots[1].is_none());
}

#[test]
fn mixer_navigation_layout_and_separator_follow_the_selected_insert() {
    let mut d = console();
    clicks(&mut d, "mixer-append-insert");
    add_insert(&mut d, "plate", "Plate");
    let first = at(&d, "mixer-insert");
    let second = at(&d, "mixer-plate");
    clicks(&mut d, "mixer-append-insert");
    assert_eq!(d.app.editor.track, "insert-2");
    assert_eq!(insert_ids(&d), ["insert", "plate", "insert-2"]);
    assert_eq!(track(&d, "insert-2").name, "Insert");
    assert_eq!(at(&d, "mixer-insert"), first);
    assert_eq!(at(&d, "mixer-plate"), second);
    assert_eq!(at(&d, "mixer-insert-2").x - second.x, second.x - first.x);
    click(&mut d, "mixer-insert");
    let compact = at(&d, "mixer-plate").x - at(&d, "mixer-insert").x;
    d.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(d.app.editor.track, "plate");
    assert!(shows(&mut d, "Mixer - Plate"));
    d.key(Key::Enter, Modifiers::SHIFT);
    d.frame(vec![]);
    let wide = at(&d, "mixer-plate").x - at(&d, "mixer-insert").x;
    assert!(wide > compact);
    d.key(Key::Enter, Modifiers::COMMAND);
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(!d.app.pages.probes.contains_key("mixer-input"));
    d.key(Key::Enter, Modifiers::COMMAND);
    d.frame(vec![]);
    assert!(d.app.pages.probes.contains_key("mixer-input"));
    right_click(&mut d, "mixer-plate");
    clicks(&mut d, "mixer-item-separator");
    assert!(track(&d, "plate").separator);
    assert!(at(&d, "mixer-plate").x - at(&d, "mixer-insert").x > wide);
    undo(&mut d);
    assert_eq!(at(&d, "mixer-plate").x - at(&d, "mixer-insert").x, wide);
}

#[test]
fn inspecting_a_project_source_does_not_consume_a_mixer_insert() {
    let mut d = console();
    add_insert(&mut d, "room", "Room");
    let old = token(&d);
    inspect(&mut d, "keys");
    assert!(shows(&mut d, "colour"));
    assert!(at(&d, "mixer-keys").x < at(&d, "mixer-room").x);
    assert_eq!(insert_ids(&d), ["room"]);
    assert!(d
        .app
        .editor
        .bottom_rect
        .contains(at(&d, "mixer-fader-keys")));
    click(&mut d, "mixer-room");
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(!d.app.pages.probes.contains_key("mixer-keys"));
    assert!(!d.app.pages.probes.contains_key("mixer-output"));
    click(&mut d, "mixer-routing");
    d.frame(vec![]);
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&crate::windows::Win::Routing));
    assert_eq!(token(&d), old);
}

#[test]
fn post_and_pre_outputs_follow_mute_solo_and_undo() {
    let mut d = console();
    let before = score(&d).clone();
    let original = hear(&mut d);
    edit(
        &mut d,
        json!({"op":"group_tracks","tracks":["kick"],"id":"bus-1"}),
    );
    assert_eq!(track(&d, "kick").outputs[0].bus, "bus-1");
    edit(&mut d, json!({"op":"add_track","kind":"bus","id":"bus-2"}));
    let t = token(&d);
    Parameter::Track("bus-1".into(), philoop_music::parameter::Strip::Gain)
        .finish(&mut d.app, 1., 0.72);
    settle(&mut d, &t);
    let baseline = hear(&mut d);
    edit(&mut d, json!({"op":"connect","track":"bus-1","to":"bus-2"}));
    inspect(&mut d, "bus-1");
    let cable = track(&d, "bus-1")
        .outputs
        .iter()
        .find(|c| c.bus == "bus-2")
        .unwrap();
    assert_eq!(cable.gain, 1.);
    assert!(!cable.pre);
    assert_eq!(track(&d, "bus-2").strip.inputs, ["bus-1"]);
    assert_eq!(track(&d, "bus-2").members, 0);
    assert!(!d.app.pages.probes.contains_key("mixer-fold-bus-2"));
    let doubled = hear(&mut d);
    assert!(doubled != baseline);
    click(&mut d, "mixer-routing");
    pause(&mut d);
    play_probe(&mut d);
    compare(&d.pull(128), &doubled[..128]);
    let t = token(&d);
    let a = at(&d, "routing-gain-bus-2");
    d.motion(a);
    d.button(a, true);
    let b = a + vec2(0., 38.);
    d.motion(b);
    assert_eq!(
        d.app.gesture.as_ref().unwrap().held().0,
        &Parameter::Connection("bus-1".into(), "bus-2".into())
    );
    let held = d.pull(2048);
    assert_eq!(token(&d), t);
    d.button(b, false);
    settle(&mut d, &t);
    assert!((0.01..1.).contains(
        &track(&d, "bus-1")
            .outputs
            .iter()
            .find(|c| c.bus == "bus-2")
            .unwrap()
            .gain
    ));
    let committed = d.render(4096);
    compare(&held[128..], &committed[256..2176]);
    compare(&d.pull(1920), &committed[2176..]);
    d.app.stop();
    let post = hear(&mut d);
    assert!(post != doubled);
    clicks(&mut d, "routing-pre-bus-2");
    d.key(Key::F8, Modifiers::NONE);
    d.frame(vec![]);
    assert!(
        track(&d, "bus-1")
            .outputs
            .iter()
            .find(|c| c.bus == "bus-2")
            .unwrap()
            .pre
    );
    let pre = hear(&mut d);
    assert!(pre != post);
    inspect(&mut d, "kick");
    let t = token(&d);
    right_click(&mut d, "mixer-mute-kick");
    settle(&mut d, &t);
    for id in ["kick", "bus-1", "bus-2"] {
        assert!(track(&d, id).heard);
    }
    assert!(!track(&d, "hat").heard);
    let solo = hear(&mut d);
    assert!(solo != pre && solo.iter().flatten().any(|s| s.abs() > 0.01));
    let bus = track(&d, "bus-1");
    let factor =
        (1. + bus.outputs.iter().find(|c| c.bus == "bus-2").unwrap().gain / bus.strip.gain) as f32;
    let paths: Vec<_> = doubled
        .iter()
        .zip(&baseline)
        .map(|(a, b)| std::array::from_fn(|i| (a[i] - b[i]) * factor))
        .collect();
    compare(&solo, &paths);
    clicks(&mut d, "mixer-mute-kick");
    assert!(hear(&mut d).iter().flatten().all(|s| *s == 0.));
    undo(&mut d);
    compare(&hear(&mut d), &solo);
    let t = token(&d);
    inspect(&mut d, "hat");
    right_click_with(&mut d, "mixer-mute-hat", Modifiers::CTRL);
    settle(&mut d, &t);
    assert!(track(&d, "hat").solo && track(&d, "kick").solo);
    assert!(hear(&mut d) != solo);
    let t = token(&d);
    inspect(&mut d, "kick");
    right_click_with(&mut d, "mixer-mute-kick", Modifiers::CTRL);
    settle(&mut d, &t);
    assert!(track(&d, "hat").solo && !track(&d, "kick").solo);
    let t = token(&d);
    right_click(&mut d, "mixer-mute-kick");
    settle(&mut d, &t);
    assert!(!track(&d, "hat").solo && track(&d, "kick").solo);
    compare(&hear(&mut d), &solo);
    edit(
        &mut d,
        json!({"op":"connect","track":"bus-1","to":"bus-2","remove":true}),
    );
    assert!(track(&d, "bus-1").outputs.iter().all(|c| c.bus != "bus-2"));
    assert!(hear(&mut d) != solo);
    edit(&mut d, json!({"op":"connect","track":"bus-1","to":"bus-2"}));
    assert!(
        !track(&d, "bus-1")
            .outputs
            .iter()
            .find(|c| c.bus == "bus-2")
            .unwrap()
            .pre
    );
    for _ in 0..12 {
        undo(&mut d);
    }
    assert_eq!(score(&d), &before);
    compare(&hear(&mut d), &original);
}

#[test]
fn master_fx_and_eq_are_audible_and_undoable() {
    let mut d = console();
    let before = score(&d).clone();
    let dry = hear(&mut d);
    click(&mut d, "mixer-backing");
    let t = token(&d);
    slot_menu(&mut d, 1, "lowpass");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.master.slots.len(), 25);
    assert_eq!(effects(&d, "backing"), json!(["lowpass"]));
    let wet = hear(&mut d);
    assert!(wet != dry);
    let t = token(&d);
    drag(&mut d, "mixer-eq-db-0", vec2(0., -15.));
    settle(&mut d, &t);
    assert!(data(&d).view.master.eq[0].db > 1.);
    assert!(hear(&mut d) != wet);
    undo(&mut d);
    compare(&hear(&mut d), &wet);
    undo(&mut d);
    assert_eq!(score(&d), &before);
    compare(&hear(&mut d), &dry);
}

#[test]
fn a_strip_mutes_pans_and_renames_with_one_edit_each() {
    let mut d = console();
    let before = score(&d)["tracks"].clone();
    let original = d.reference();
    inspect(&mut d, "snare");
    clicks(&mut d, "mixer-mute-snare");
    assert!(track(&d, "snare").strip.mute);

    let t = token(&d);
    inspect(&mut d, "kick");
    drag(&mut d, "mixer-pan-kick", vec2(0., -40.));
    settle(&mut d, &t);
    assert!(score(&d)["tracks"]["kick"]["pan"].as_f64().unwrap() > 0.3);
    inspect(&mut d, "pad");
    right_click(&mut d, "mixer-pad");
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "mixer-item-rename");
    d.frame(vec![]);
    d.key(Key::A, Modifiers::COMMAND);
    d.frame(vec![Input::Text("Pads".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(score(&d)["tracks"]["pad"]["name"], "Pads");
    assert!(shows(&mut d, "Pads"));
    pause(&mut d);
    let t = token(&d);
    right_click(&mut d, "mixer-pad");
    d.frame(vec![]);
    click(&mut d, "mixer-item-rename");
    d.frame(vec![]);
    d.key(Key::A, Modifiers::COMMAND);
    d.frame(vec![Input::Text("Other".into())]);
    d.key(Key::Escape, Modifiers::NONE);
    pause(&mut d);
    assert_eq!(token(&d), t);
    assert_eq!(score(&d)["tracks"]["pad"]["name"], "Pads");
    for _ in 0..3 {
        undo(&mut d);
    }
    assert_eq!(score(&d)["tracks"], before);
    assert!(d.reference() == original);
}

#[test]
fn effect_slots_choose_delete_move_and_bypass_like_fl_studio() {
    let mut d = console();
    let path = d.workspace();
    let saved_score = || philoop::snapshot(&path, None).unwrap()["score"].clone();
    let before = saved_score();
    let original = d.reference();
    inspect(&mut d, "keys");
    for (slot, kind) in [(2, "gain"), (3, "lowpass")] {
        let t = token(&d);
        slot_menu(&mut d, slot, kind);
        settle(&mut d, &t);
    }
    assert_eq!(effects(&d, "keys"), json!(["colour", "gain", "lowpass"]));
    assert!(shows(&mut d, "lowpass"));
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    assert_eq!(effects(&d, "keys"), json!(["gain", "lowpass"]));
    assert_eq!(
        score(&d)["playlist"]["bypassed"],
        json!({"colour":["keys",0]})
    );
    assert!(shows(&mut d, "colour"));
    let t = token(&d);
    slot_menu(&mut d, 3, "up");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["lowpass", "gain"]));
    let t = token(&d);
    slot_menu(&mut d, 1, "down");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["lowpass", "gain"]));
    assert_eq!(
        score(&d)["playlist"]["bypassed"],
        json!({"colour":["keys",1]})
    );
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-2");
    assert_eq!(effects(&d, "keys"), json!(["lowpass", "colour", "gain"]));
    assert!(score(&d)["playlist"].get("bypassed").is_none());
    let t = token(&d);
    slot_menu(&mut d, 3, "delete");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["lowpass", "colour"]));
    assert!(score(&d)["effects"].get("gain").is_none());
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    let t = token(&d);
    slot_menu(&mut d, 1, "delete");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour"]));
    assert!(score(&d)["effects"].get("lowpass").is_none());
    assert!(score(&d)["playlist"].get("bypassed").is_none());
    for _ in 0..9 {
        undo(&mut d);
    }
    assert_eq!(saved_score(), before);
    assert!(d.reference() == original);
}

#[test]
fn cancelled_fader_drag_or_return_to_origin_does_not_commit() {
    let mut d = console();
    inspect(&mut d, "keys");
    let t = token(&d);
    let a = at(&d, "mixer-fader-keys");
    let b = a + vec2(0., 40.);
    for cancel in [false, true] {
        d.motion(a);
        d.button(a, true);
        d.motion(b);
        if cancel {
            d.key(Key::Escape, Modifiers::NONE);
            d.button(b, false);
        } else {
            d.motion(a);
            d.button(a, false);
        }
        d.wait(|s| !s.bridge.unsettled() && !s.reloading && !s.pending());
        pause(&mut d);
        assert!(d.app.pages.history(true).is_none());
        assert!(d.app.gesture.is_none());
        assert_eq!(token(&d), t);
        assert_eq!(score(&d)["tracks"]["keys"]["gain"], fixture::fader(0.9));
    }
    d.motion(a);
    d.button(a, true);
    d.motion(b);
    d.button(b, false);
    settle(&mut d, &t);
    assert!(score(&d)["tracks"]["keys"]["gain"].as_f64().unwrap() < 0.5);
    assert!((at(&d, "mixer-fader-keys").y - b.y).abs() < 0.5);
}

#[test]
fn late_ride_under_writer_lock() {
    let mut film = Film("ride", 0);
    let mut d = open();
    let original = d.reference();
    let before = token(&d);
    let [from, to] = ["bar-8", "bar-9"].map(|key| at(&d, key));
    d.app.probes.modifiers = Modifiers::COMMAND;
    d.motion(from);
    d.button(from, true);
    d.motion(to);
    d.button(to, false);
    d.app.probes.modifiers = Modifiers::NONE;
    d.frame(vec![]);
    let range = [672000, 768000];
    let start = range[0];
    assert_eq!(d.app.range, Some(range));
    assert_eq!(d.app.position, start);
    let fresh = d.looped(range, 8192);
    let a = at(&d, "mixer-fader-kick");
    d.space();
    let lock = lock_writer(&d);
    compare(&d.pull(128), &fresh[..128]);
    let mut frame = start + 128;
    d.wait(|s| s.position == frame);
    d.motion(a);
    d.button(a, true);
    film.snap(
        &mut d,
        "Kick fader held on the last bar. SQLite writer delayed.",
    );
    for y in [36., -24., 14.] {
        let t = Instant::now();
        d.motion(a + vec2(0., y));
        let audio = d.pull(512);
        let reference = &fresh[(frame - start) as usize..][..512];
        let first = audio
            .iter()
            .zip(reference)
            .position(|(a, b)| (a[0] - b[0]).abs() > 1e-5);
        eprintln!(
            "Manual pointer {y} first changed sample {first:?} block returned {:?}",
            t.elapsed()
        );
        assert!(first.is_some(), "silent gesture");
        frame += 512;
        d.wait(|s| s.position == frame);
        film.snap(&mut d, &format!("Pointer {y:+} px. Heard before release."));
    }
    d.key(Key::Escape, Modifiers::NONE);
    d.button(a, false);
    d.pull(512);
    frame += 512;
    compare(&d.pull(256), &fresh[(frame - start) as usize..][..256]);
    frame += 256;
    d.wait(|s| s.position == frame);
    film.snap(
        &mut d,
        "Esc restores the saved level while the writer is still blocked.",
    );
    assert_eq!(token(&d), before);
    pause(&mut d);
    drag(&mut d, "mixer-fader-kick", vec2(0., 30.));
    assert_eq!(token(&d), before);
    drop(lock);
    settle(&mut d, &before);
    assert_eq!(d.app.position, frame);
    assert_eq!(d.status()["frame"], d.app.position);
    film.snap(&mut d, "Another ride released and saved once.");
    assert_eq!(token(&d).rsplit('.').next(), Some("1"));
    let after = d.reference();
    assert!(original != after);
    d.save_song();
    d.space();
    for (op, expected) in [("undo", &original), ("redo", &after)] {
        let current = token(&d);
        d.app
            .send(json!({"op":"open","path":d.dir.path().join("test.phlp")}));
        d.wait(|s| !s.opening() && !s.bridge.unsettled());
        d.app.send(json!({"op":op}));
        settle(&mut d, &current);
        assert!(&d.reference() == expected);
        d.save_song();
    }
}

#[test]
fn pending_rides_hold_across_confirmations() {
    for first in ["mixer-fader-kick", "mixer-fader-backing"] {
        let mut d = open();
        let lock = lock_writer(&d);
        drag(&mut d, first, vec2(0., 30.));
        let gain = score(&d)["tracks"]["kick"]["gain"].clone();
        d.app.set_range(Some([672000, 676096]));
        d.app.set_repeat(true);
        d.app.play();
        settle_loop(&mut d, 4096);
        let prior = d.pull(4096);
        inspect(&mut d, "kick");
        let a = at(&d, "mixer-fader-kick");
        d.motion(a);
        d.button(a, true);
        for y in [10., -22., 22., -25.] {
            d.motion(a + vec2(0., y));
        }
        let held = d.pull(4096);
        assert!(held[128..] != prior[128..]);
        drop(lock);
        saved(&mut d);
        assert!(d.app.gesture.is_some());
        let confirmed = d.pull(4096);
        compare(&confirmed[128..], &held[128..]);
        d.key(Key::Escape, Modifiers::NONE);
        d.button(a, false);
        let cancelled = d.pull(4096);
        compare(&cancelled[128..], &prior[128..]);
        assert_eq!(score(&d)["tracks"]["kick"]["gain"], gain);
        assert!(token(&d).ends_with(".1"));
    }
}

#[test]
fn pending_rides_rejected_while_held() {
    let mut d = open();
    d.app.set_range(Some([672000, 676096]));
    d.app.set_repeat(true);
    d.app.play();
    settle_loop(&mut d, 4096);
    let reference = d.pull(4096);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("CREATE TRIGGER fail_write BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT,'synthetic rejection'); END; BEGIN IMMEDIATE").unwrap();
    drag(&mut d, "mixer-fader-kick", vec2(0., 30.));
    let a = at(&d, "mixer-fader-kick");
    d.motion(a);
    d.button(a, true);
    d.motion(a + vec2(0., -25.));
    assert!(d.pull(4096)[128..] != reference[128..]);
    drop(db);
    saved(&mut d);
    d.button(a, false);
    assert!(d.app.gesture.is_none());
    assert!(!d.app.unconfirmed.is_empty());
    assert!(token(&d).ends_with(".0"));
    compare(&d.pull(4096)[128..], &reference[128..]);
}

#[test]
fn escape_cancels_ride_in_actual_selected_loop() {
    for pending in [false, true] {
        let mut d = open();
        let path = d.workspace();
        let v = philoop_music::project_with_registry(
            &path,
            json!({"op":"preview","expected":token(&d),"start":672000,"stop":676096,
                "targets":["score/stem/kick","score/stem/backing"]}),
            philoop_music::Registry::default(),
        )
        .unwrap();
        let kick: Vec<[f32; 2]> =
            serde_json::from_value(v["targets"]["score/stem/kick"].clone()).unwrap();
        let range = Some([672000, 676096]);
        d.app.set_range(range);
        d.app.set_repeat(true);
        d.space();
        d.wait(|a| a.playing());
        settle_loop(&mut d, 4096);
        let settled = d.pull(4096);
        let gain = score(&d)["tracks"]["kick"]["gain"].as_f64().unwrap() as f32;
        let lock = lock_writer(&d);
        if pending {
            drag(&mut d, "mixer-fader-kick", vec2(0., 30.));
        }
        d.pull(128);
        let to = score(&d)["tracks"]["kick"]["gain"].as_f64().unwrap() as f32;
        let a = at(&d, "mixer-fader-kick");
        d.motion(a);
        d.button(a, true);
        d.motion(a + vec2(0., -25.));
        let from = d.app.gesture.as_ref().unwrap().held().1 as f32;
        assert!(from > to + 0.05);
        d.pull(256);
        let epoch = d.status()["epoch"].clone();
        d.key(Key::Escape, Modifiers::NONE);
        d.button(a + vec2(0., -25.), false);
        let actual = d.pull(4096);
        let expected: Vec<[f32; 2]> = (0..4096)
            .map(|i| {
                let j = (384 + i) % 4096;
                let level = from + (to - from) * (i + 1).min(64) as f32 / 64.;
                std::array::from_fn(|c| kick[j][c] * level + (settled[j][c] - kick[j][c] * gain))
            })
            .collect();
        eprintln!(
            "Escape pending={pending} kick {from} -> {to} range {:?} epoch {epoch} clock {}",
            d.app.range,
            d.status()["frame"]
        );
        compare(&actual, &expected);
        assert_eq!(d.app.range, range);
        assert!(d.app.playing() && d.app.repeat());
        assert_eq!(d.status()["epoch"], epoch);
        assert_eq!(d.status()["frame"], 672384);
        drop(lock);
        saved(&mut d);
        assert!(token(&d).ends_with(if pending { ".1" } else { ".0" }));
    }
}

#[test]
fn mixer_and_graph_remain_interactive_across_receipts() {
    let mut d = console();
    inspect(&mut d, "keys");
    let lock = lock_writer(&d);
    click(&mut d, "mixer-mute-backing");
    assert_eq!(score(&d)["tracks"]["backing"]["mute"], true);
    click(&mut d, "mixer-mute-backing");
    assert!(!data(&d).view.master.mute);
    drag(&mut d, "mixer-fader-backing", vec2(0., 16.));
    let gain = score(&d)["tracks"]["backing"]["gain"].clone();
    assert!(gain.as_f64().unwrap() < 1.);
    inspect(&mut d, "keys");
    let a = at(&d, "mixer-pan-keys");
    d.motion(a);
    d.button(a, true);
    let mut levels = std::collections::BTreeSet::new();
    for dy in [8., 14., 22., 36., 49.] {
        d.motion(a - vec2(0., dy));
        let (target, value) = d.app.gesture.as_ref().unwrap().held();
        assert_eq!(
            target,
            &Parameter::Track("keys".into(), philoop_music::parameter::Strip::Pan)
        );
        levels.insert(value.to_string());
    }
    assert!(levels.len() >= 4, "Rendered pans {levels:?}");
    assert_eq!(track(&d, "keys").strip.pan, 0.);
    let old = token(&d);
    drop(lock);
    settle(&mut d, &old);
    assert!(d.app.gesture.is_some());
    let to = a - vec2(0., 65.);
    d.motion(to);
    d.button(to, false);
    d.frame(vec![]);
    let pan = score(&d)["tracks"]["keys"]["pan"].clone();
    assert!(pan.as_f64().unwrap() > 0.5);
    pause(&mut d);
    click(&mut d, "mixer-slot-light-1");
    assert_eq!(effects(&d, "keys"), json!([]));
    pause(&mut d);
    click(&mut d, "mixer-slot-light-1");
    slot_menu(&mut d, 2, "gain");
    d.wait(|a| {
        !a.pending()
            && data_of(a).score["tracks"]["keys"]["effects"]
                .as_array()
                .map_or(0, Vec::len)
                == 2
    });
    slot_menu(&mut d, 3, "gain");
    d.wait(|a| {
        !a.pending()
            && data_of(a).score["tracks"]["keys"]["effects"]
                .as_array()
                .map_or(0, Vec::len)
                == 3
    });
    let chain = effects(&d, "keys");
    d.space();
    saved(&mut d);
    d.wait(|s| {
        s.playing() && s.control.as_ref().unwrap().received == s.control.as_ref().unwrap().sent
    });
    assert_eq!(effects(&d, "keys"), chain);
    assert_eq!(score(&d)["tracks"]["backing"]["gain"], gain);
    assert_eq!(score(&d)["tracks"]["keys"]["pan"], pan);
    compare(&d.pull(12000), &d.prefix(12000));
    d.space();
    for count in [2, 1, 0, 1] {
        d.key(Key::Z, Modifiers::COMMAND);
        saved(&mut d);
        assert_eq!(effects(&d, "keys").as_array().unwrap().len(), count);
    }
    d.key(Key::Z, Modifiers::COMMAND);
    saved(&mut d);
    assert_eq!(track(&d, "keys").strip.pan, 0.);
    assert_eq!(score(&d)["tracks"]["backing"]["gain"], gain);
}

fn data_of(a: &Studio) -> &authoring_bridge::Pages {
    a.song.as_ref().unwrap().pages.as_ref().unwrap()
}

#[test]
fn gain_stage_matches_the_track_width() {
    let mut d = console();
    let path = d.dir.path().join("Mono.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..2400 {
        wav.write_sample(4096i16).unwrap();
    }
    wav.finalize().unwrap();
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":path,"start":0}));
    settle(&mut d, &t);
    let original = d.reference();
    for (track, slot) in [("keys", 2), ("mono", 1), ("mono", 2)] {
        inspect(&mut d, track);
        assert!(shows(&mut d, if track == "mono" { "Mono" } else { "Keys" }));
        let t = token(&d);
        slot_menu(&mut d, slot, "gain");
        settle(&mut d, &t);
        let chain = effects(&d, track);
        let id = chain.as_array().unwrap().last().unwrap().as_str().unwrap();
        let graph = &score(&d)["effects"][id]["graph"];
        assert_eq!(graph["outputs"].as_array().unwrap().len(), 2);
        assert_eq!(graph["nodes"]["left"]["channel"], 0);
        assert_eq!(graph["nodes"]["right"]["channel"], 1);
        assert_eq!(graph["nodes"]["Gain"]["value"], 1.);
        assert!(d.reference() == original);
    }
}

fn queue_bypass_pairs(d: &mut Desktop, track: &str, light: &str) {
    let chain = effects(d, track);
    pages::queue_edits(d, 4, |d| {
        for _ in 0..2 {
            click(d, light);
            assert_ne!(effects(d, track), chain);
            click(d, light);
            assert_eq!(effects(d, track), chain);
            assert!(d.app.pages.saves.active() && d.app.bridge.unsettled());
        }
    });
}

#[test]
fn patch_moves_and_automation_keep_the_running_mix() {
    let mut d = console();
    inspect(&mut d, "keys");
    d.space();
    d.wait(|s| s.playing());
    let epoch = d.status()["epoch"].clone();
    let first = d.prefix(12288);
    compare(&d.pull(256), &first[..256]);
    let previous = token(&d);
    slot_menu(&mut d, 2, "gain");
    settle(&mut d, &previous);
    assert_eq!(epoch, d.status()["epoch"]);
    compare(&d.pull(1024), &first[256..1280]);
    let chain = effects(&d, "keys");
    assert_eq!(chain[0], "colour");
    queue_bypass_pairs(&mut d, "keys", "mixer-slot-light-1");
    assert_eq!(effects(&d, "keys"), chain);
    eprintln!("Rapid reroute state {}", d.status());
    assert_eq!(epoch, d.status()["epoch"]);
    compare(&d.pull(1024), &first[1280..2304]);
    let t = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[{"path":["effects","colour","graph","nodes","Brightness","events"],"value":[{"frame":4096,"value":240,"ramp":256}]}]}));
    settle(&mut d, &t);
    let after = d.prefix(20480);
    assert!(first[4096..12288] != after[4096..12288]);
    compare(&d.pull(12288 - 2304), &after[2304..12288]);
    let old = token(&d);
    d.app
        .edit(json!({"op":"edit_patch","id":"colour","graph":{}}));
    saved(&mut d);
    assert_eq!(old, token(&d));
    assert_eq!(epoch, d.status()["epoch"]);
    compare(&d.pull(8192), &after[12288..20480]);
}
fn signal(pulse: bool) -> (Desktop, Vec<[f32; 2]>) {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = philoop::Desk::default();
    desk.request(
        &json!({"op":"new","path":dir.path().join("test.phlp"),"playlist":true,"bpm":120}),
        false,
    )
    .unwrap();
    let app = Studio::start(
        &Context::default(),
        json!({"op":"open","path":dir.path().join("test.phlp")}),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|s| !s.opening() && s.song.is_some() && !s.reloading);
    d.frame(vec![]);
    let x: Vec<[f32; 2]> = (0..16384)
        .map(|i| {
            if pulse {
                if (64..96).contains(&i) {
                    [0.5, -0.25]
                } else {
                    [0.; 2]
                }
            } else {
                [
                    (i as f32 * 0.051).cos() * 0.25,
                    (i as f32 * 0.036).sin() * 0.375,
                ]
            }
        })
        .collect();
    let wav = d.dir.path().join("Probe.wav");
    std::fs::write(&wav, philoop::listen::wav(48000, &x, false).unwrap()).unwrap();
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":wav,"start":0}));
    settle(&mut d, &t);
    compare(&d.reference()[..x.len()], &x);
    front(&mut d);
    inspect(&mut d, "probe");
    (d, x)
}

fn rack(d: &mut Desktop) {
    let delay = json!({"op":"patch","graph":{"nodes":{"L":{"op":"input","channel":0},"R":{"op":"input","channel":1},"Left":{"op":"delay","input":"L","frames":512,"feedback":0.5},"Right":{"op":"delay","input":"R","frames":512,"feedback":0.5}},"outputs":["Left","Right"]}});
    let amp = json!({"op":"patch","graph":{"nodes":{"L":{"op":"input","channel":0},"R":{"op":"input","channel":1},"Gain":{"op":"control","value":0.5},"Left":{"op":"mul","a":"L","b":"Gain"},"Right":{"op":"mul","a":"R","b":"Gain"}},"outputs":["Left","Right"]}});
    let t = token(d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["effects","echo"],"value":delay},
        {"path":["effects","amp"],"value":amp},
        {"path":["tracks","probe","effects"],"value":["echo","amp"]}
    ]}));
    settle(d, &t);
    assert!(shows(d, "echo") && shows(d, "amp"));
}

#[test]
fn effect_switches_preserve_unwritten_mix_levels_and_block_raw_replacements() {
    let (mut d, _) = signal(false);
    rack(&mut d);
    assert!(!data(&d).playlist.fx.contains_key("amp"));
    let before = token(&d);
    for command in [
        json!({"op":"arrange","edits":[
            {"path":["tracks","probe","mute"],"value":true},
            {"path":["playlist","fx"],"value":{"amp":{"slot":1,"mix":0.1}}}
        ]}),
        json!({"op":"sequence","operations":[{"op":"effect_mix","effect":"amp","mix":0.1}]}),
    ] {
        assert!(!d.app.edit(command));
        assert!(!d.app.pending() && !d.app.bridge.unsettled());
    }
    assert!(d.app.edit(Edit::EffectSwitches {
        track: "probe",
        enabled: &[true, false],
    }));
    settle(&mut d, &before);
    assert_eq!(effects(&d, "probe"), json!(["echo"]));
    assert_eq!(data(&d).playlist.fx["amp"].mix, 1.);
    undo(&mut d);
    assert_eq!(effects(&d, "probe"), json!(["echo", "amp"]));
    assert!(!data(&d).playlist.fx.contains_key("amp"));
}

fn play_probe(d: &mut Desktop) -> Value {
    d.space();
    d.wait(|s| s.playing());
    d.status()["epoch"].clone()
}

#[test]
fn automation_follows_live_edits_muting_and_undo_without_restarting() {
    let (mut d, x) = signal(false);
    let epoch = play_probe(&mut d);
    compare(&d.pull(512), &x[..512]);
    let t = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"automation","track":"probe","parameter":"gain",
        "lane":{"points":[[0,0.0],[128,1.0]]}})));
    settle(&mut d, &t);
    let expected: Vec<_> = x
        .iter()
        .enumerate()
        .map(|(i, sample)| sample.map(|v| v * (i as f32 / 3200.).min(1.)))
        .collect();
    compare(&d.pull(1024), &expected[512..1536]);
    lab_clock(&d, &epoch, 1536);
    let t = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"automation_clip","track":"probe/gain",
        "edit":{"action":"mute","id":"1","mute":true}})));
    settle(&mut d, &t);
    compare(&d.pull(512), &x[1536..2048]);
    undo(&mut d);
    compare(&d.pull(512), &expected[2048..2560]);
    lab_clock(&d, &epoch, 2560);
    undo(&mut d);
    compare(&d.pull(512), &x[2560..3072]);
}

pub(super) fn only_envelope(d: &mut Desktop, expected: &str) {
    rack_envelopes(d, &[expected]);
}

#[track_caller]
pub(super) fn rack_envelopes(d: &mut Desktop, expected: &[&str]) {
    if !expected.is_empty()
        && !d
            .app
            .pages
            .probes
            .keys()
            .any(|k| k.starts_with("picker-automation-"))
    {
        click(d, "picker-Automation");
    }
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let mut shown = d
        .app
        .pages
        .probes
        .keys()
        .filter_map(|key| key.strip_prefix("rack-preview-"))
        .filter(|id| id.contains('/'))
        .collect::<Vec<_>>();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    shown.sort_unstable();
    assert_eq!(shown, expected);
}

#[test]
fn bus_and_master_faders_add_rack_drafts_and_reveal_placed_clips() {
    let mut d = console();
    d.app.editor.bottom.height = Some(360.);
    d.frame(vec![]);
    let rows = data(&d).view.playlist_order.clone();
    edit(
        &mut d,
        json!({"op":"group_tracks","tracks":["kick","snare"],"id":"bus-1"}),
    );
    let before = token(&d);
    for target in ["backing", "bus-1"] {
        right_click(&mut d, &format!("mixer-fader-{target}"));
        click(&mut d, "automate");
    }
    let targets = ["bus-1/gain", "backing/gain"];
    rack_envelopes(&mut d, &targets);
    assert!(at(&d, "rack-preview-bus-1/gain").y < at(&d, "rack-preview-backing/gain").y);
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("automation-grid-bus-1-gain"));
    assert_eq!(data(&d).view.playlist_order, rows);
    assert_eq!(token(&d), before);
    let bus = d.app.playlist_spot(5, 1920.);
    d.click(bus);
    settle(&mut d, &before);
    assert_eq!(
        data(&d).playlist.automation["bus-1"]["gain"].points.len(),
        1
    );
    assert_eq!(
        data(&d).playlist.automation["bus-1"]["gain"].clips[0].row,
        Some(5)
    );
    assert!(!data(&d).playlist.automation.contains_key("backing"));
    d.key(Key::A, Modifiers::NONE);
    rack_envelopes(&mut d, &targets);
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("automation-grid-bus-1-gain"));
    right_click(&mut d, "mixer-fader-bus-1");
    click(&mut d, "edit-automation");
    rack_envelopes(&mut d, &targets);
    assert_eq!(at(&d, "automation-grid").y, bus.y);
    assert_eq!(
        at(&d, "automation-grid"),
        at(&d, "automation-grid-bus-1-gain")
    );
}

#[test]
fn automation_menu_shows_several_controls_on_one_track_and_on_master_without_writing() {
    let (mut d, _) = signal(false);
    d.app.editor.bottom.height = Some(320.);
    d.frame(vec![]);
    let old = token(&d);
    rack_envelopes(&mut d, &[]);
    right_click(&mut d, "mixer-fader-probe");
    let menu = texts(&mut d);
    assert!(menu.iter().any(|text| text == "Automate"));
    for label in ["Edit automation", "Show on track", "Show in separate lane"] {
        assert!(!menu.iter().any(|text| text == label), "{label}");
    }
    click(&mut d, "automate");
    only_envelope(&mut d, "probe/gain");
    for _ in 0..2 {
        right_click(&mut d, "mixer-pan-probe");
        click(&mut d, "automate");
        rack_envelopes(&mut d, &["probe/gain", "probe/pan"]);
        assert!(at(&d, "rack-preview-probe/pan").y < at(&d, "rack-preview-probe/gain").y);
    }
    let pan = at(&d, "mixer-pan-probe");
    d.motion(pan);
    d.button(pan, true);
    rack_envelopes(&mut d, &["probe/gain", "probe/pan"]);
    d.button(pan, false);
    right_click(&mut d, "mixer-fader-backing");
    click(&mut d, "automate");
    rack_envelopes(&mut d, &["probe/gain", "probe/pan", "backing/gain"]);
    inspect(&mut d, "probe");
    right_click(&mut d, "mixer-pan-probe");
    click(&mut d, "automate");
    rack_envelopes(&mut d, &["probe/gain", "probe/pan", "backing/gain"]);
    assert!(data(&d).playlist.automation.is_empty());
    assert!(!d.app.automation_armed());
    assert_eq!(token(&d), old);
}

#[test]
fn native_knobs_switches_and_patch_controls_reveal_their_own_channels() {
    for (probe, target) in [
        ("mixer-sep-probe", "probe/stereo_sep"),
        ("mixer-eq-hz-1", "probe/eq/1/hz"),
        ("mixer-eq-db-1", "probe/eq/1/db"),
        ("mixer-eq-width-1", "probe/eq/1/width"),
        ("mixer-invert-probe", "probe/invert_phase"),
        ("mixer-slot-mix-2", "probe/slot/amp/mix"),
        ("mixer-slot-light-2", "probe/slot/amp/bypass"),
        ("node-amp-Gain", "probe/effect/amp/Gain"),
        ("tempo", "backing/tempo"),
    ] {
        let (mut d, _) = signal(false);
        if probe.contains("slot") || probe.contains("amp") {
            rack(&mut d);
        }
        if probe.contains("amp") {
            click(&mut d, "mixer-slot-2");
            d.frame(vec![]);
        }
        let before = token(&d);
        right_click(&mut d, probe);
        assert!(shows(&mut d, "Automate"), "{probe}");
        click(&mut d, "automate");
        only_envelope(&mut d, target);
        assert_eq!(token(&d), before);
    }
}

#[test]
fn recording_a_patch_knob_previews_the_drag_and_retains_the_original_setting() {
    let (mut d, _) = signal(false);
    rack(&mut d);
    let original = d.reference();
    pages::menu(&mut d, "OPTIONS", "record-automation");
    click(&mut d, "mixer-slot-2");
    pause(&mut d);
    let before = token(&d);
    let _epoch = play_probe(&mut d);
    let a = at(&d, "node-amp-Gain");
    d.motion(a);
    d.button(a, true);
    d.motion(a - vec2(0., 35.));
    d.motion(a - vec2(0., 45.));
    assert!(d.app.gesture.is_some());
    let during = d.pull(2048);
    assert_ne!(during[1024..], original[1024..2048]);
    d.wait(|s| s.position >= 2048);
    d.motion(a - vec2(0., 55.));
    d.button(a - vec2(0., 55.), false);
    settle(&mut d, &before);
    assert_eq!(
        score(&d)["effects"]["amp"]["graph"]["nodes"]["Gain"]["value"],
        0.5
    );
    let lane = &data(&d).playlist.automation["probe"]["effect/amp/Gain"];
    assert!(lane.points.len() >= 2);
    assert!(lane.value(80).unwrap() > 0.5);
    undo(&mut d);
    assert!(data(&d).playlist.automation.is_empty());
}

#[test]
fn track_menu_reveals_mute_and_recording_the_light_writes_a_step() {
    let (mut d, _) = signal(false);
    let before = token(&d);
    right_click(&mut d, "mixer-probe");
    click(&mut d, "automate-probe-mute");
    only_envelope(&mut d, "probe/mute");
    assert_eq!(before, token(&d));
    pages::menu(&mut d, "OPTIONS", "record-automation");
    let _epoch = play_probe(&mut d);
    d.pull(1200);
    d.wait(|s| s.position >= 1200);
    click(&mut d, "mixer-mute-probe");
    settle(&mut d, &before);
    let lane = &data(&d).playlist.automation["probe"]["mute"];
    assert_eq!(lane.mode, philoop_music::automation::Mode::Step);
    assert_eq!(lane.value(0), Some(0.));
    assert_eq!(lane.value(960), Some(1.));
    assert_ne!(score(&d)["tracks"]["probe"]["mute"], true);
}

#[test]
fn ordinary_mixer_adjustments_leave_automation_lanes_alone() {
    let (mut d, _) = signal(false);
    let old = token(&d);
    drag(&mut d, "mixer-pan-probe", vec2(0., -30.));
    settle(&mut d, &old);
    rack_envelopes(&mut d, &[]);
    assert!(data(&d).playlist.automation.is_empty());
    assert_ne!(score(&d)["tracks"]["probe"]["pan"], 0.);
}

#[test]
fn edit_automation_reopens_live_and_muted_mixer_curves_without_changing_them() {
    let (mut d, _) = signal(false);
    d.app.editor.bottom.height = Some(320.);
    d.frame(vec![]);
    for (parameter, start, end) in [("gain", 1., 0.5), ("pan", 0., -0.5)] {
        let old = token(&d);
        assert!(d.app.edit(
            json!({"op":"automation","track":"probe","parameter":parameter,
            "lane":{"clips":[{"id":"1","tick":0,"length":960,"mute":parameter == "pan",
                "source":{"points":[[0,start],[960,end]],"bends":{"0":0.5}}}]}})
        ));
        settle(&mut d, &old);
    }
    let original = data(&d).playlist.automation.clone();
    let old = token(&d);
    for control in ["mixer-fader-probe", "mixer-pan-probe", "mixer-fader-probe"] {
        right_click(&mut d, control);
        assert!(shows(&mut d, "Edit automation"));
        assert!(!shows(&mut d, "Automate"));
        click(&mut d, "edit-automation");
        rack_envelopes(&mut d, &["probe/gain", "probe/pan"]);
    }
    assert!(!d.app.automation_armed());
    assert_eq!(data(&d).playlist.automation, original);
    assert_eq!(token(&d), old);
}

#[test]
fn a_fader_held_by_automation_moves_again_once_its_clips_are_muted() {
    let (mut d, _) = signal(false);
    edit(
        &mut d,
        json!({"op":"automation","track":"probe","parameter":"gain","lane":{"points":[[0,0.5]]}}),
    );
    let held = token(&d);
    drag(&mut d, "mixer-fader-probe", vec2(0., 24.));
    pause(&mut d);
    assert_eq!(
        d.app.status,
        "Mute its automation clips or use Options > Record automation"
    );
    assert_eq!(token(&d), held);
    let mut agent = philoop::Desk::default();
    let song = agent
        .request(&json!({"op":"open","path":d.workspace()}), false)
        .unwrap();
    agent
        .request(
            &json!({"op":"automation_clip","token":song["token"],"track":"probe/gain",
                "edit":{"action":"mute","id":"1","mute":true}}),
            false,
        )
        .unwrap();
    settle(&mut d, &held);
    let history = d.app.agent.history();
    assert!(
        history[0].ends_with("gain automation · 1 point · muted"),
        "{history:?}"
    );
    let free = token(&d);
    drag(&mut d, "mixer-fader-probe", vec2(0., 24.));
    settle(&mut d, &free);
    assert!(score(&d)["tracks"]["probe"]["gain"].as_f64().unwrap() < 1.);
}

#[test]
fn linked_controls_record_and_reopen_one_curve_without_creating_target_lanes() {
    let (mut d, _) = signal(false);
    d.app.editor.bottom.height = Some(320.);
    let before = token(&d);
    assert!(d.app.edit(json!({"op":"add_automation"})));
    settle(&mut d, &before);
    let original = score(&d)["tracks"]["probe"].clone();
    for (control, key) in [("mixer-pan-probe", "pan"), ("mixer-fader-probe", "gain")] {
        right_click(&mut d, control);
        d.motion(at(&d, &format!("link-automation-probe-{key}")));
        pause(&mut d);
        clicks(&mut d, &format!("link-automation-probe-{key}-1"));
        assert_eq!(data(&d).playlist.linked_curve("probe", key), Some("1"));
        assert_eq!(d.app.automation_value("probe", key), None);
        right_click(&mut d, control);
        click(&mut d, "edit-automation");
        only_envelope(&mut d, "/1");
        d.motion(d.app.playlist_spot(3, 960.));
        assert_eq!(at(&d, "automation-grid"), at(&d, "automation-grid-curve-1"));
    }
    pages::menu(&mut d, "OPTIONS", "record-automation");
    let old = token(&d);
    let epoch = play_probe(&mut d);
    let start = at(&d, "mixer-fader-probe");
    d.motion(start);
    d.button(start, true);
    d.motion(start + vec2(0., 16.));
    d.pull(1200);
    d.wait(|s| s.position >= 1200);
    d.motion(start + vec2(0., 34.));
    d.button(start + vec2(0., 34.), false);
    settle(&mut d, &old);
    lab_clock(&d, &epoch, 1200);
    let curve = data(&d).playlist.curves["1"].lane.clone();
    assert!(curve.points.len() >= 2);
    assert!(data(&d).playlist.automation.is_empty());
    assert_eq!(score(&d)["tracks"]["probe"], original);
    for key in ["pan", "gain"] {
        let target = philoop_music::parameter::resolve(score(&d), "probe", key)
            .unwrap()
            .unwrap();
        let lane = data(&d).lane("probe", key).unwrap();
        for &(tick, value) in &curve.points {
            assert!((lane.value(tick).unwrap() - target.spec.denormalize(value)).abs() < 1e-9);
        }
    }
    d.space();
    d.wait(|s| !s.playing());
    right_click(&mut d, "mixer-pan-probe");
    clicks(&mut d, "unlink-automation-probe-pan");
    assert!(data(&d).lane("probe", "pan").is_none());
    assert!(data(&d).lane("probe", "gain").is_some());
    assert_eq!(data(&d).playlist.curves["1"].lane, curve);
    undo(&mut d);
    assert!(data(&d).lane("probe", "pan").is_some());
}

#[test]
fn automation_write_records_one_fader_gesture_and_escape_discards_it() {
    let (mut d, x) = signal(false);
    d.app.editor.bottom.height = Some(320.);
    d.frame(vec![]);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    let epoch = play_probe(&mut d);
    let old = token(&d);
    let gain = score(&d)["tracks"]["probe"]["gain"].clone();
    for cancel in [true, false] {
        let start = at(&d, "mixer-fader-probe");
        d.motion(start);
        d.button(start, true);
        d.motion(start + vec2(0., 16.));
        assert!(d.app.gesture.is_some());
        d.pull(1200);
        d.wait(|s| s.position >= if cancel { 1200 } else { 2400 });
        d.motion(start + vec2(0., 34.));
        if cancel {
            d.key(Key::Escape, Modifiers::NONE);
        }
        d.button(start + vec2(0., 34.), false);
        if cancel {
            saved(&mut d);
            assert_eq!(token(&d), old);
            assert!(data(&d).playlist.automation.is_empty());
        }
    }
    settle(&mut d, &old);
    lab_clock(&d, &epoch, 2400);
    only_envelope(&mut d, "probe/gain");
    assert_eq!(score(&d)["tracks"]["probe"]["gain"], gain);
    let lane = &data(&d).playlist.automation["probe"]["gain"];
    assert!(lane.points.len() >= 2);
    assert!(lane.value(96).unwrap() < lane.value(48).unwrap());
    let rendered = d.reference();
    compare(&d.pull(512), &rendered[2400..2912]);
    undo(&mut d);
    assert!(data(&d).playlist.automation.is_empty());
    compare(&d.reference()[..x.len()], &x);
}

fn lab_peak(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .flatten()
        .zip(b.iter().flatten())
        .map(|(x, y)| (x - y).abs())
        .fold(0f32, f32::max)
}

fn lab_clock(d: &Desktop, e: &Value, n: usize) {
    assert!(d.app.playing());
    let state = d.status();
    assert_eq!(state["epoch"], *e);
    assert_eq!(state["frame"], n);
    assert_eq!(state["gaps"], 0)
}

fn racked(input: impl IntoIterator<Item = ([f32; 2], bool)>) -> Vec<[f32; 2]> {
    let mut ring = [[0f32; 2]; 512];
    let (mut cursor, mut filled) = (0, 0);
    input
        .into_iter()
        .map(|(x, connected)| {
            let delayed = if filled == ring.len() {
                ring[cursor]
            } else {
                filled += 1;
                [0.; 2]
            };
            let heard = if connected { x } else { [0.; 2] };
            ring[cursor] = std::array::from_fn(|c| heard[c] + delayed[c] * 0.5);
            cursor = (cursor + 1) % ring.len();
            (if connected { delayed } else { x }).map(|v| v * 0.5)
        })
        .collect()
}

fn tail(i: usize) -> [f32; 2] {
    if i % 512 >= 64 && i % 512 < 96 && i >= 512 {
        let g = 0.5f32.powi((i / 512 - 1) as i32);
        [0.5 * g, -0.25 * g]
    } else {
        [0.; 2]
    }
}

#[test]
fn lab_echo() {
    let (mut d, _) = signal(true);
    rack(&mut d);
    let e = play_probe(&mut d);
    let mut actual = d.pull(256);
    let t = token(&d);
    slot_menu(&mut d, 1, "down");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "probe"), json!(["amp", "echo"]));
    actual.extend(d.pull(4096 - 256));
    lab_clock(&d, &e, 4096);
    let expected: Vec<_> = (0..4096).map(tail).collect();
    let live = lab_peak(&actual, &expected);
    let offline = d.reference();
    eprintln!(
        "delay order after pulse, expected retained peak .5, live {} offline {} max err {live}",
        actual[576][0], offline[576][0]
    );
    assert_eq!(offline[576][0], 0.25);
    assert!(live < 2e-6)
}

#[test]
fn lab_bypass() {
    let (mut d, _) = signal(true);
    rack(&mut d);
    let e = play_probe(&mut d);
    let mut actual = d.pull(256);
    let mut movie = Film("bypass", 0);
    movie.snap(
        &mut d,
        "One pulse at frame 64   |   Now at frame 256   |   512-frame delay",
    );
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    movie.snap(
        &mut d,
        "Bypass at frame 256   |   Continue on silent source",
    );
    actual.extend(d.pull(1280));
    lab_clock(&d, &e, 1536);
    assert!(actual.iter().flatten().all(|x| *x == 0.));
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    movie.snap(
        &mut d,
        "Reconnected at frame 1536   |   Next clocked echo at 1600",
    );
    actual.extend(d.pull(4096 - 1536));
    lab_clock(&d, &e, 4096);
    let offline = d.reference();
    let first = actual.iter().position(|s| s[0] != 0.);
    let peak = actual.iter().map(|s| s[0].abs()).fold(0f32, f32::max);
    let clocked = lab_peak(&actual[1536..], &offline[1536..4096]);
    eprintln!("muted 256..1536, first nonzero after return {first:?}, peak {peak}, error vs running delay {clocked}");
    assert!(clocked < 2e-6, "old audio moved in time");
    assert_eq!(first, Some(1600));
    assert_eq!(peak, 0.0625);
}

#[test]
fn rack_bypass_wrap_does_not_capture_the_dry_hit() {
    let (mut d, x) = signal(true);
    rack(&mut d);
    d.app.set_range(Some([0, 2048]));
    d.app.set_repeat(true);
    d.space();
    d.wait(|s| s.playing());
    let epoch = d.status()["epoch"].clone();
    let original = d.reference();
    compare(&d.pull(1800), &original[..1800]);
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    let bypass = d.pull(400);
    let mut dry = vec![[0.; 2]; 400];
    for i in 0..152 {
        dry[248 + i] = x[i].map(|v| v * 0.5);
    }
    compare(&bypass, &dry);
    lab_clock(&d, &epoch, 152);
    pause(&mut d);
    clicks(&mut d, "mixer-slot-light-1");
    let x = &x;
    let pass = |from: usize, to: usize, connected: bool| (from..to).map(move |i| (x[i], connected));
    let expected = racked(
        pass(0, 1800, true)
            .chain(pass(1800, 2048, false))
            .chain(pass(0, 152, false))
            .chain(pass(152, 2048, true))
            .chain(pass(0, 1700, true)),
    );
    compare(&expected[..1800], &original[..1800]);
    compare(&expected[1800..2200], &dry);
    let returned = d.pull(1896);
    assert!(returned.iter().flatten().any(|v| *v != 0.));
    assert!(returned[424..456].iter().all(|v| v[0].abs() < 0.02));
    compare(&returned, &expected[2200..4096]);
    compare(&d.pull(1700), &expected[4096..]);
    lab_clock(&d, &epoch, 1700);
}

#[test]
fn private_loop_bypass_cancel_and_commit() {
    let (mut d, x) = signal(true);
    rack(&mut d);
    let path = d.workspace();
    let mut desk = philoop::Desk::default();
    let opened = desk
        .request(&json!({"op":"open","path":path}), false)
        .unwrap();
    let token = &opened["token"];
    let wet = d.reference();
    assert!(wet[4096..8192].iter().flatten().any(|x| x.abs() > 0.00001));
    compare(&racked((0..8192).map(|i| (x[i], true))), &wet[..8192]);
    let x = &x;
    let pass = || (4096..8192).map(move |i| (x[i], true));
    let looped = racked(pass().chain(pass()).chain(pass()).chain(pass()));
    desk.request(
        &json!({"op":"start_monitor","token":token,"visits":[[4096,8192]],"repeat":true}),
        false,
    )
    .unwrap();
    let pull = |desk: &mut philoop::Desk, t: &Value, n| -> Vec<[f32; 2]> {
        let v = desk
            .request(&json!({"op":"pull","token":t,"frames":n}), false)
            .unwrap();
        assert_eq!(v["state"]["epoch"], 0);
        serde_json::from_value(v["audio"].clone()).unwrap()
    };
    compare(&pull(&mut desk, token, 4096), &looped[..4096]);
    compare(&pull(&mut desk, token, 2791), &looped[4096..6887]);
    for action in ["cancel", "commit"] {
        desk.request(&json!({"op":"audition","gesture":action,"token":token,"edits":[{"path":["tracks","probe","effects"],"value":["amp"]}]}),false).unwrap();
        assert_eq!(philoop::snapshot(&path, None).unwrap()["token"], *token);
        let result = desk
            .request(&json!({"op":action,"gesture":action,"token":token}), false)
            .unwrap();
        if action == "cancel" {
            compare(&pull(&mut desk, token, 1305), &looped[6887..8192]);
            compare(&pull(&mut desk, token, 4096), &looped[8192..12288]);
            compare(&pull(&mut desk, token, 2791), &looped[12288..15079]);
        } else {
            let saved = &result["token"];
            assert_ne!(saved, token);
            let dry = philoop_music::render(
                &path,
                saved.as_str().unwrap(),
                4096,
                8192,
                philoop_music::Registry::default(),
            )
            .unwrap();
            assert_ne!(dry, wet[4096..8192]);
            compare(&pull(&mut desk, saved, 1305), &dry[2791..]);
            compare(&pull(&mut desk, saved, 4096), &dry);
            d.wait(|a| a.song.as_ref().unwrap().token == *saved && !a.reloading);
            d.frame(vec![]);
            assert_eq!(effects(&d, "probe"), json!(["amp"]));
            assert_eq!(
                score(&d)["playlist"]["bypassed"],
                json!({"echo":["probe",0]})
            );
            assert!(shows(&mut d, "echo") && shows(&mut d, "Slot 3"));
            clicks(&mut d, "mixer-slot-light-1");
            assert_eq!(effects(&d, "probe"), json!(["echo", "amp"]));
            assert!(d.reference()[4096..8192] == wet[4096..8192]);
        }
    }
}

#[test]
fn late_selection_refreshes_after_bypass() {
    for reconnect in [false, true] {
        let (mut d, x) = signal(false);
        rack(&mut d);
        d.app.set_range(Some([4096, 8192]));
        d.app.set_repeat(true);
        let mut film = Film(
            if reconnect {
                "reconnect"
            } else {
                "bypass-late"
            },
            0,
        );
        let epoch = play_probe(&mut d);
        let full = d.reference();
        compare(&racked((0..8192).map(|i| (x[i], true))), &full[..8192]);
        let x = &x;
        let pass = || (4096..8192).map(move |i| (x[i], true));
        let looped = racked(pass().chain(pass()).chain(pass()));
        compare(&d.pull(4096), &looped[..4096]);
        compare(&d.pull(2791), &looped[4096..6887]);
        lab_clock(&d, &epoch, 6887);
        film.snap(
            &mut d,
            "Second pass · frame 6887 · the first pass still echoes",
        );
        pause(&mut d);
        clicks(&mut d, "mixer-slot-light-1");
        let dry = d.reference();
        assert!(full[4096..8192] != dry[4096..8192]);
        lab_clock(&d, &epoch, 6887);
        film.snap(&mut d, "Bypass echo · clock stays at frame 6887");
        if reconnect {
            pause(&mut d);
            clicks(&mut d, "mixer-slot-light-1");
        }
        let new = d.reference();
        let remaining = d.pull(1305);
        compare(
            &remaining,
            if reconnect {
                &looped[6887..8192]
            } else {
                &dry[6887..8192]
            },
        );
        lab_clock(&d, &epoch, 4096);
        compare(
            &d.pull(4096),
            if reconnect {
                &looped[8192..]
            } else {
                &new[4096..8192]
            },
        );
        lab_clock(&d, &epoch, 4096);
        film.snap(
            &mut d,
            "Next pass · matches the echo played straight through",
        );
    }
}

#[test]
fn lab_automate() {
    let (mut d, x) = signal(false);
    rack(&mut d);
    let e = play_probe(&mut d);
    let mut a = d.pull(1024);
    let mut expected = vec![[0.; 2]; 8192];
    let mut delayed = vec![[0.; 2]; 8192];
    for i in 512..8192 {
        for c in 0..2 {
            delayed[i][c] = x[i - 512][c] + delayed[i - 512][c] * 0.5;
            let amp = if i < 1536 {
                0.5
            } else if i < 3584 {
                0.5 + 0.25 * ((i - 1535).min(1024) as f32 / 1024.)
            } else {
                0.75 - 0.625 * ((i - 3583).min(512) as f32 / 512.)
            };
            expected[i][c] = delayed[i][c] * amp
        }
    }
    let t = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[{"path":["effects","amp","graph","nodes","Gain","events"],"value":[{"frame":1536,"value":0.75,"ramp":1024},{"frame":3584,"value":0.125,"ramp":512}]}]}));
    settle(&mut d, &t);
    a.extend(d.pull(1024));
    lab_clock(&d, &e, 2048);
    queue_bypass_pairs(&mut d, "probe", "mixer-slot-light-2");
    eprintln!(
        "4 rapid edits epoch {} token {} rack {}",
        e,
        token(&d),
        effects(&d, "probe")
    );
    a.extend(d.pull(8192 - 2048));
    lab_clock(&d, &e, 8192);
    let offline = d.reference();
    let err = lab_peak(&a, &expected);
    eprintln!("delay plus automation and rapid reroutes: max err live {err}");
    assert!(err < 2e-6);
    compare(&offline[..8192], &expected)
}

#[test]
fn reviewer_double() {
    let mut d = open();
    d.app.set_range(Some([672000, 676096]));
    d.app.set_repeat(true);
    d.app.play();
    d.pull(128);
    let lock = lock_writer(&d);
    drag(&mut d, "mixer-fader-kick", vec2(0., 30.));
    let first = score(&d)["tracks"]["kick"]["gain"].as_f64().unwrap();
    d.pull(128);
    pause(&mut d);
    let a = at(&d, "mixer-fader-kick");
    d.motion(a);
    d.button(a, true);
    let p = a + vec2(0., -25.);
    d.motion(p);
    let out = d.inspect(|s| s.pull(128)).unwrap();
    d.app.receive();
    eprintln!(
        "second drag held, status {} | preview {:?} | peak {} | pending {}",
        d.app.status,
        d.app.gesture,
        out.iter().flatten().copied().fold(0f32, f32::max),
        d.app.pages.saves.active()
    );
    d.check();
    d.button(p, false);
    drop(lock);
    saved(&mut d);
    let second = score(&d)["tracks"]["kick"]["gain"].as_f64().unwrap();
    assert!(second > first);
    assert!(token(&d).ends_with(".2"));
    d.save_song();
    d.app.stop();
    for expected in [first, fixture::fader(0.76)] {
        let old = token(&d);
        d.app
            .send(json!({"op":"open","path":d.dir.path().join("test.phlp")}));
        d.wait(|s| !s.opening() && !s.bridge.unsettled());
        d.app.send(json!({"op":"undo"}));
        settle(&mut d, &old);
        let actual = score(&d)["tracks"]["kick"]["gain"].as_f64().unwrap();
        eprintln!("reopened undo gain {actual}");
        assert_eq!(actual, expected);
        d.save_song();
    }
}

#[test]
fn film_the_mixer() {
    let mut d = console();
    inspect(&mut d, "keys");
    d.space();
    d.wait(|s| s.playing());
    d.pull(4800);
    d.wait(|a| a.fl_level_track("keys")[0] > 0.01 && a.fl_level_track("kick")[0] > 0.01);
    assert!(d.app.fl_level_track("backing")[0] > 0.01);
    d.frame(vec![Input::PointerGone]);
    Film("fl-mixer", 0).snap(&mut d, "");
    d.space();
}

#[test]
fn current_column_shows_3db_scale_and_follows_selected_track() {
    let mut d = console();
    let shown = texts(&mut d);
    for tick in ["C", "3", "0", "6", "12", "18", "24", "36", "48"] {
        assert!(
            shown.iter().any(|t| t == tick),
            "missing {tick} in {shown:?}"
        );
    }
    let _ = at(&d, "mixer-current");
    let _ = at(&d, "mixer-meter-current");
    inspect(&mut d, "kick");
    d.motion(at(&d, "mixer-meter-current"));
    let shown = texts(&mut d);
    assert!(shown.iter().any(|t| t.starts_with("Current (Kick) - ")));
    inspect(&mut d, "keys");
    d.motion(at(&d, "mixer-meter-current"));
    let shown = texts(&mut d);
    assert!(shown.iter().any(|t| t.starts_with("Current (Keys) - ")));
    d.space();
    d.wait(|s| s.playing());
    d.pull(4800);
    d.wait(|a| a.fl_level_track("keys")[0] > 0.01);
    d.space();
}

#[test]
fn fixed_25_fx_slots_replace_mix_knob_shift_wheel_and_shortcuts() {
    let mut d = console();
    let before = score(&d).clone();
    inspect(&mut d, "keys");
    let t = token(&d);
    slot_menu(&mut d, 5, "gain");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour", "gain"]));
    assert_eq!(score(&d)["playlist"]["fx"]["gain"]["slot"], 4);
    let shown = texts(&mut d);
    for empty in ["Slot 2", "Slot 3", "Slot 4"] {
        assert!(shown.iter().any(|s| s == empty), "missing {empty}");
    }
    pause(&mut d);
    click(&mut d, "mixer-slot-menu-5");
    d.frame(vec![]);
    d.frame(vec![]);
    click(&mut d, "mixer-item-replace");
    d.frame(vec![]);
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "mixer-item-replace-lowpass");
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour", "lowpass"]));
    assert_eq!(score(&d)["playlist"]["fx"]["lowpass"]["slot"], 4);
    assert!(score(&d)["effects"].get("gain").is_none());
    undo(&mut d);
    assert_eq!(effects(&d, "keys"), json!(["colour", "gain"]));
    redo(&mut d);
    assert_eq!(effects(&d, "keys"), json!(["colour", "lowpass"]));
    let t = token(&d);
    drag(&mut d, "mixer-slot-mix-5", vec2(0., 80.));
    settle(&mut d, &t);
    let mix = score(&d)["playlist"]["fx"]["lowpass"]["mix"]
        .as_f64()
        .unwrap();
    assert!((0.0..0.8).contains(&mix), "mix={mix}");
    let t = token(&d);
    shift_wheel(&mut d, "mixer-slot-5", 1.0);
    settle(&mut d, &t);
    assert_eq!(score(&d)["playlist"]["fx"]["lowpass"]["slot"], 3);
    let t = token(&d);
    d.key(Key::Num1, Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["lowpass"]));
    let t = token(&d);
    d.key(Key::Num1, Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour", "lowpass"]));
    let t = token(&d);
    d.key(Key::Num1, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour"]));
    assert_eq!(score(&d)["playlist"]["bypassed"]["lowpass"][0], "keys");
    let t = token(&d);
    d.key(Key::Backtick, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(effects(&d, "keys"), json!(["colour", "lowpass"]));
    assert!(score(&d)["playlist"].get("bypassed").is_none());
    for _ in 0..8 {
        undo(&mut d);
    }
    assert_eq!(score(&d), &before);
}

#[test]
fn track_eq_and_strip_dsp_controls_are_audible_and_resettable() {
    let mut d = console();
    let before = score(&d).clone();
    let original = d.reference();
    inspect(&mut d, "keys");
    let t = token(&d);
    drag(&mut d, "mixer-eq-db-0", vec2(0., -18.));
    settle(&mut d, &t);
    let eq0 = score(&d)["tracks"]["keys"]["eq"][0]["db"].as_f64().unwrap();
    assert!(eq0 > 2.0, "eq0={eq0}");
    let t = token(&d);
    drag(&mut d, "mixer-eq-hz-1", vec2(0., -30.));
    settle(&mut d, &t);
    assert!(score(&d)["tracks"]["keys"]["eq"][1]["hz"].as_f64().unwrap() > 1600.0);
    let t = token(&d);
    drag(&mut d, "mixer-eq-width-2", vec2(0., -40.));
    settle(&mut d, &t);
    assert!(
        score(&d)["tracks"]["keys"]["eq"][2]["width"]
            .as_f64()
            .unwrap()
            > philoop_music::playlist::DEFAULT_EQ_WIDTH + 0.05
    );
    assert!(d.reference() != original);
    right_click(&mut d, "mixer-eq-curve");
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "mixer-item-reset-eq");
    settle(&mut d, &t);
    assert!(score(&d)["tracks"]["keys"].get("eq").is_none());
    let t = token(&d);
    drag(&mut d, "mixer-sep-keys", vec2(0., -45.));
    settle(&mut d, &t);
    assert!(score(&d)["tracks"]["keys"]["stereo_sep"].as_f64().unwrap() > 0.2);
    clicks(&mut d, "mixer-invert-keys");
    assert_eq!(score(&d)["tracks"]["keys"]["invert_phase"], true);
    clicks(&mut d, "mixer-swap-keys");
    assert_eq!(score(&d)["tracks"]["keys"]["swap_stereo"], true);
    clicks(&mut d, "mixer-fx-enable-keys");
    assert_eq!(score(&d)["tracks"]["keys"]["fx_enabled"], false);
    click(&mut d, "mixer-delay-keys");
    d.frame(vec![]);
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "mixer-delay-10ms");
    settle(&mut d, &t);
    assert_eq!(score(&d)["tracks"]["keys"]["delay_samples"], 480);
    let reference = d.reference();
    assert!(reference != original);
    d.space();
    d.wait(|s| s.playing());
    compare(&d.pull(4800), &reference[..4800]);
    d.space();
    right_click(&mut d, "mixer-keys");
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "mixer-item-reset");
    settle(&mut d, &t);
    let row = &score(&d)["tracks"]["keys"];
    assert!(row.get("stereo_sep").is_none());
    assert!(row.get("invert_phase").is_none());
    assert!(row.get("swap_stereo").is_none());
    assert!(row.get("delay_samples").is_none());
    assert!(row.get("effects").is_none());
    for _ in 0..10 {
        undo(&mut d);
    }
    assert_eq!(score(&d), &before);
    compare(&hear(&mut d), &original[..8192]);
}

#[test]
fn exclusive_solo_toggles_off_from_right_click_and_key() {
    let mut d = console();
    inspect(&mut d, "snare");
    let original = d.prefix(8192);

    let t = token(&d);
    right_click(&mut d, "mixer-mute-snare");
    settle(&mut d, &t);
    assert_eq!(score(&d)["tracks"]["snare"]["solo"], true);
    let t = token(&d);
    right_click(&mut d, "mixer-mute-snare");
    settle(&mut d, &t);
    assert!(
        data(&d).view.tracks.iter().all(|r| !r.solo && r.heard),
        "second right-click on Mixer mute light should unsolo"
    );
    compare(&hear(&mut d), &original[..8192]);

    inspect(&mut d, "snare");
    let t = token(&d);
    d.key(Key::S, Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(score(&d)["tracks"]["snare"]["solo"], true);
    let t = token(&d);
    d.key(Key::S, Modifiers::NONE);
    settle(&mut d, &t);
    assert!(
        data(&d).view.tracks.iter().all(|r| !r.solo && r.heard),
        "second S keypress in Mixer should unsolo"
    );

    let t = token(&d);
    right_click(&mut d, "mixer-mute-snare");
    settle(&mut d, &t);
    let t = token(&d);
    inspect(&mut d, "kick");
    right_click_with(&mut d, "mixer-mute-kick", Modifiers::COMMAND);
    inspect(&mut d, "snare");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks.iter().filter(|r| r.solo).count(), 2);
    let t = token(&d);
    right_click(&mut d, "mixer-mute-snare");
    settle(&mut d, &t);
    assert_eq!(
        data(&d)
            .view
            .tracks
            .iter()
            .filter(|r| r.solo)
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["snare"]
    );
    let t = token(&d);
    right_click(&mut d, "mixer-mute-snare");
    settle(&mut d, &t);
    assert!(data(&d).view.tracks.iter().all(|r| !r.solo));
    compare(&hear(&mut d), &original[..8192]);
}

#[test]
fn delay_dialog_closes_when_target_track_is_deleted() {
    let mut d = console();
    inspect(&mut d, "snare");
    click(&mut d, "mixer-delay-snare");
    d.frame(vec![]);
    d.frame(vec![]);
    click(&mut d, "mixer-delay-custom");
    d.frame(vec![]);
    d.frame(vec![]);
    assert!(
        shows(&mut d, "Track delay (samples)"),
        "custom delay dialog should open"
    );
    let t = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"snare"}));
    settle(&mut d, &t);
    d.frame(vec![]);
    assert!(
        !shows(&mut d, "Track delay (samples)"),
        "delay dialog must close when its track is deleted"
    );
    d.key(Key::Enter, Modifiers::NONE);
    saved(&mut d);
    assert!(d.app.unconfirmed.is_empty());
    assert!(d.app.pages.failed.is_empty());
}

#[test]
fn space_plays_immediately_while_output_eq_and_fx_mix_rides_save() {
    let mut d = console();
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"bus","id":"room","name":"Room"}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app
        .edit(json!({"op":"connect","track":"keys","to":"room"}));
    settle(&mut d, &t);
    inspect(&mut d, "keys");

    for (label, probe, delta) in [
        ("output", "routing-gain-backing", vec2(0., 60.)),
        ("track_eq", "mixer-eq-db-0", vec2(0., -18.)),
        ("effect_mix", "mixer-slot-mix-1", vec2(0., 70.)),
    ] {
        if label == "output" {
            inspect(&mut d, "room");
            d.key(Key::F8, Modifiers::NONE);
            pause(&mut d);
        }
        let lock = lock_writer(&d);
        drag(&mut d, probe, delta);
        assert!(
            d.app.pages.saves.active() && d.app.pages.saves.mixer_only(),
            "{label}: ride save should be in flight under writer lock"
        );
        d.space();
        assert!(
            !d.app.play_pending(),
            "{label}: Space must not stall behind an in-flight ride save"
        );
        d.wait(|s| s.playing());
        let live = d.pull(4800);
        d.space();
        drop(lock);
        saved(&mut d);
        compare(&live, &d.prefix(4800));
        if label == "output" {
            d.key(Key::F8, Modifiers::NONE);
            d.frame(vec![]);
            inspect(&mut d, "keys");
        }
    }
}
