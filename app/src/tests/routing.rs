use super::pages::{self, at, click, pause, settle, token};
use super::*;
use crate::windows::Win;

fn data(d: &Desktop) -> &authoring_bridge::Pages {
    d.app.song.as_ref().unwrap().pages.as_ref().unwrap()
}

fn graph() -> Desktop {
    let mut d = pages::open();
    d.key(Key::F8, Modifiers::NONE);
    pause(&mut d);
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::Routing));
    d
}

fn drag(d: &mut Desktop, key: &str, to: Pos2) {
    pause(d);
    let from = at(d, key);
    drag_from(d, from, to);
}

fn drag_from(d: &mut Desktop, from: Pos2, to: Pos2) {
    d.motion(from);
    d.button(from, true);
    d.motion(from.lerp(to, 0.5));
    d.motion(to);
    d.button(to, false);
    d.frame(vec![]);
}

fn outputs<'a>(d: &'a Desktop, source: &str) -> &'a [philoop::ConnectionView] {
    &data(d)
        .view
        .routing_tracks()
        .find(|t| t.id == source)
        .unwrap()
        .outputs
}

fn add(d: &mut Desktop) -> String {
    let t = token(d);
    click(d, "routing-add");
    settle(d, &t);
    let id = &d.app.editor.track;
    assert_eq!(data(d).score["tracks"][id]["kind"], "bus");
    assert_eq!(data(d).score["tracks"][id]["name"], "Insert");
    id.clone()
}

fn wire(d: &mut Desktop, key: &str, to: &str) {
    let end = at(d, &format!("routing-input-{to}"));
    drag(d, key, end);
}

#[test]
fn mixer_and_graph_share_only_explicitly_created_inserts() {
    let mut d = super::untitled::launch();
    let start = token(&d);
    click(&mut d, "mixer-append-insert");
    settle(&mut d, &start);
    d.key(Key::F8, Modifiers::NONE);
    pause(&mut d);
    assert!(at(&d, "routing-node-insert").is_finite());
    assert!(!d.app.pages.probes.contains_key("routing-node-insert-2"));
    let second = add(&mut d);
    assert_eq!(second, "insert-2");
    assert!(at(&d, "mixer-insert-2").is_finite());
    let old = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &old);
    d.app.pages.probes.clear();
    d.frame(vec![]);
    for key in ["routing-node-insert", "mixer-insert"] {
        assert!(at(&d, key).is_finite());
    }
    for key in ["routing-node-insert-2", "mixer-insert-2"] {
        assert!(!d.app.pages.probes.contains_key(key));
    }
}

#[test]
fn an_empty_canvas_selection_adds_a_standalone_insert_without_changing_the_clip() {
    let mut d = super::untitled::launch();
    let t = token(&d);
    pages::menu(&mut d, "ADD", "midi-clip");
    settle(&mut d, &t);
    d.key(Key::F8, Modifiers::NONE);
    pause(&mut d);
    click(&mut d, "routing-node-midi/midi.1");
    assert!(at(&d, "routing-output").is_finite());
    let before = data(&d).score.clone();
    let t = token(&d);
    d.click(at(&d, "routing-canvas") - vec2(0., 120.));
    d.app.pages.probes.clear();
    pause(&mut d);
    assert!(!d.app.pages.probes.contains_key("routing-output"));
    assert_eq!(token(&d), t);
    pages::motion::Film("routing-empty", 0).snap(&mut d, "");
    click(&mut d, "routing-empty-insert");
    settle(&mut d, &t);
    assert_eq!(d.app.editor.track, "insert");
    assert_eq!(outputs(&d, "midi/midi.1").len(), 1);
    assert_eq!(outputs(&d, "midi/midi.1")[0].bus, "backing");
    assert_eq!(outputs(&d, "insert")[0].bus, "backing");
    assert!(at(&d, "routing-node-insert").is_finite());
    assert!(at(&d, "mixer-insert").is_finite());
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(data(&d).score, before);
}

#[test]
fn outputs_add_creates_and_connects_one_insert_without_a_menu_in_one_undo_step() {
    let mut d = super::untitled::launch();
    let t = token(&d);
    pages::menu(&mut d, "ADD", "midi-clip");
    settle(&mut d, &t);
    d.key(Key::F8, Modifiers::NONE);
    pause(&mut d);
    let id = "midi/midi.1";
    click(&mut d, "routing-node-midi/midi.1");
    let before = data(&d).score.clone();
    let t = token(&d);
    click(&mut d, "routing-output");
    assert!(!d.app.ctx.memory(|m| m.any_popup_open()));
    settle(&mut d, &t);
    let once = data(&d).score.clone();
    assert_eq!(once["tracks"]["insert"]["name"], "Insert");
    assert_eq!(outputs(&d, id).len(), 2);
    assert_eq!(outputs(&d, id)[0].bus, "backing");
    assert_eq!(outputs(&d, id)[1].bus, "insert");
    assert_eq!(outputs(&d, "insert")[0].bus, "backing");
    assert!(at(&d, "mixer-insert").is_finite());
    assert!(at(&d, "routing-node-insert").is_finite());
    let t = token(&d);
    click(&mut d, "routing-output");
    settle(&mut d, &t);
    assert_eq!(outputs(&d, id).len(), 3);
    assert_eq!(outputs(&d, id)[2].name, "Insert");
    assert_ne!(outputs(&d, id)[1].bus, outputs(&d, id)[2].bus);
    assert!(data(&d).playlist.placements.is_empty());
    pages::motion::Film("routing-inserts", 0).snap(&mut d, "");
    for expected in [once, before] {
        let t = token(&d);
        d.key(Key::Z, Modifiers::COMMAND);
        settle(&mut d, &t);
        assert_eq!(data(&d).score, expected);
    }
}

#[test]
fn audio_nodes_have_no_light_while_inserts_and_master_keep_theirs() {
    let mut d = graph();
    let old = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"audio","id":"vox","name":"Vocals"}));
    settle(&mut d, &old);
    let insert = add(&mut d);
    pause(&mut d);
    pages::motion::Film("routing-lights", 0).snap(&mut d, "");
    controls::clear_probes(&d.app.ctx);
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let lit = |id: &str| controls::probe(&d.app.ctx, &format!("routing-mute-{id}")).is_some();
    for (id, light) in [("vox", false), (insert.as_str(), true), ("backing", true)] {
        assert!(at(&d, &format!("routing-node-{id}")).is_finite());
        assert_eq!(lit(id), light, "{id}");
    }
}

#[test]
fn changing_a_cable_lists_only_real_destinations_and_routes_by_id() {
    let mut d = graph();
    let first = add(&mut d);
    let second = add(&mut d);
    click(&mut d, "routing-node-midi/snare.1");
    let before = token(&d);
    let before_score = data(&d).score.clone();
    click(&mut d, "routing-change-backing");
    pause(&mut d);
    let target = format!("routing-destination-{second}");
    assert_eq!(
        d.app
            .pages
            .probes
            .keys()
            .filter(|key| key.starts_with("routing-destination-"))
            .count(),
        3
    );
    d.motion(at(&d, &target));
    click(&mut d, &target);
    settle(&mut d, &before);
    assert_eq!(outputs(&d, "midi/snare.1").len(), 1);
    assert_eq!(outputs(&d, "midi/snare.1")[0].bus, second);
    assert_ne!(first, second);
    let after = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &after);
    assert_eq!(data(&d).score, before_score);
}

#[test]
fn dragging_from_a_socket_branches_to_a_shared_insert_and_preserves_master() {
    let mut d = graph();
    let clips = data(&d).playlist.placements.clone();
    let bus = add(&mut d);
    for src in ["midi/kick.1", "midi/snare.1", "midi/keys.1"] {
        let t = token(&d);
        wire(&mut d, &format!("routing-Output-{src}"), &bus);
        settle(&mut d, &t);
        let outputs = outputs(&d, src);
        assert_eq!(outputs.len(), 2);
        for id in ["backing", &bus] {
            let output = outputs.iter().find(|o| o.bus == id).unwrap();
            assert_eq!(output.gain, 1.);
            assert!(!output.pre);
        }
    }
    let t = token(&d);
    wire(&mut d, "routing-Output-midi/keys.1", &bus);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    click(&mut d, &format!("routing-node-{bus}"));
    click(&mut d, "routing-source-midi/keys.1");
    assert_eq!(d.app.editor.track, bus);
    assert!(at(&d, "routing-open-midi/keys.1").is_finite());
    click(&mut d, &format!("routing-pre-{bus}"));
    settle(&mut d, &t);
    let keys = outputs(&d, "midi/keys.1");
    assert!(keys.iter().find(|o| o.bus == bus).unwrap().pre);
    assert!(!keys.iter().find(|o| o.bus == "backing").unwrap().pre);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("routing", 0).snap(&mut d, "");
    let t = token(&d);
    click(&mut d, &format!("routing-remove-{bus}"));
    settle(&mut d, &t);
    assert_eq!(outputs(&d, "midi/keys.1").len(), 1);
    assert_eq!(outputs(&d, "midi/keys.1")[0].bus, "backing");
    assert_eq!(data(&d).playlist.placements, clips);
}

#[test]
fn dragging_a_branch_moves_its_level_and_fader_tap_without_touching_the_other_cable() {
    let mut d = graph();
    let first = add(&mut d);
    let second = add(&mut d);
    click(&mut d, "routing-node-midi/kick.1");
    let t = token(&d);
    wire(&mut d, "routing-Output-midi/kick.1", &first);
    settle(&mut d, &t);
    let t = token(&d);
    click(&mut d, "routing-pre-backing");
    settle(&mut d, &t);
    let t = token(&d);
    let gain = at(&d, "routing-gain-backing");
    let down = gain + vec2(0., 38.);
    d.motion(gain);
    d.button(gain, true);
    d.motion(down);
    assert!(d.app.gesture.is_none());
    assert_eq!(token(&d), t);
    d.button(down, false);
    settle(&mut d, &t);
    let before = outputs(&d, "midi/kick.1").to_vec();
    let master = before.iter().find(|o| o.bus == "backing").unwrap();
    assert!(master.pre && master.gain < 1.);
    let t = token(&d);
    wire(&mut d, "routing-cable-midi/kick.1-backing", &first);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    wire(&mut d, "routing-cable-midi/kick.1-backing", &second);
    settle(&mut d, &t);
    let now = outputs(&d, "midi/kick.1");
    assert_eq!(now.len(), 2);
    assert_eq!(
        now.iter().find(|o| o.bus == first),
        before.iter().find(|o| o.bus == first)
    );
    let moved = now.iter().find(|o| o.bus == second).unwrap();
    assert_eq!((moved.pre, moved.gain), (master.pre, master.gain));
    let after = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &after);
    assert_eq!(outputs(&d, "midi/kick.1"), before);
}

#[test]
fn dragging_the_cable_line_outside_a_destination_keeps_the_original_connection() {
    let mut d = graph();
    let bus = add(&mut d);
    let t = token(&d);
    let from =
        at(&d, "routing-cable-midi/kick.1-backing").lerp(at(&d, "routing-Output-midi/kick.1"), 0.5);
    let off = at(&d, "routing-node-midi/kick.1") - vec2(0., 46.);
    drag_from(&mut d, from, off);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    assert_eq!(outputs(&d, "midi/kick.1")[0].bus, "backing");
    pause(&mut d);
    let to = at(&d, &format!("routing-input-{bus}"));
    drag_from(&mut d, from, to);
    settle(&mut d, &t);
    assert_eq!(outputs(&d, "midi/kick.1").len(), 1);
    assert_eq!(outputs(&d, "midi/kick.1")[0].bus, bus);
}

#[test]
fn right_clicking_a_cable_removes_only_that_branch_and_undo_restores_its_automation() {
    use super::playlist::Hand;
    let mut d = graph();
    let bus = add(&mut d);
    let source = add(&mut d);
    let t = token(&d);
    wire(&mut d, &format!("routing-Output-{source}"), &bus);
    settle(&mut d, &t);
    let t = token(&d);
    let parameter = format!("output:{bus}");
    assert!(d.app.edit(
        json!({"op":"automation","track":&source,"parameter":parameter,
        "lane":{"points":[[0,0.2],[960,0.6]]}})
    ));
    settle(&mut d, &t);
    click(&mut d, "routing-node-midi/snare.1");
    let before = data(&d).score.clone();
    let t = token(&d);
    d.right_click(at(&d, &format!("routing-cable-{source}-{bus}")));
    settle(&mut d, &t);
    assert_eq!(outputs(&d, &source).len(), 1);
    assert_eq!(outputs(&d, &source)[0].bus, "backing");
    assert_eq!(outputs(&d, &bus)[0].bus, "backing");
    assert_eq!(d.app.editor.track, source);
    assert!(data(&d).score["playlist"]["automation"][&source]
        .get(&parameter)
        .is_none());
    let after = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &after);
    assert_eq!(data(&d).score, before);
}

#[test]
fn right_clicking_the_line_disconnects_the_last_output_but_cancelling_a_drag_does_not() {
    use super::playlist::Hand;
    let mut d = graph();
    let t = token(&d);
    let port = at(&d, "routing-Output-midi/kick.1");
    let line = port.lerp(at(&d, "routing-cable-midi/kick.1-backing"), 0.5);
    d.right_click(port);
    d.right_click(at(&d, "routing-node-midi/kick.1"));
    d.right_sweep(line - vec2(0., 28.), line - vec2(0., 12.), Modifiers::NONE);
    d.motion(port);
    d.button(port, true);
    d.motion(line);
    d.right(line, true);
    d.right(line, false);
    d.button(line, false);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    d.right_click(line);
    settle(&mut d, &t);
    assert!(outputs(&d, "midi/kick.1").is_empty());
    assert_eq!(outputs(&d, "midi/snare.1")[0].bus, "backing");
}

#[test]
fn right_drag_from_empty_space_previews_crossed_cables_and_commits_once_on_release() {
    use super::playlist::Hand;
    let mut d = graph();
    let before = data(&d).score.clone();
    let t = token(&d);
    let from = at(&d, "routing-cable-midi/kick.1-backing") - vec2(0., 16.);
    let to = at(&d, "routing-cable-midi/kick.3-backing") + vec2(0., 16.);
    d.motion(from);
    d.right(from, true);
    d.motion(to);
    d.app.pages.probes.clear();
    d.frame(vec![]);
    for id in ["midi/kick.1", "midi/kick.2", "midi/kick.3"] {
        assert!(!d
            .app
            .pages
            .probes
            .contains_key(&format!("routing-cable-{id}-backing")));
    }
    assert!(d
        .app
        .pages
        .probes
        .contains_key("routing-cable-midi/kick.4-backing"));
    assert_eq!(data(&d).score, before);
    d.motion(from);
    d.right(from, false);
    settle(&mut d, &t);
    for id in ["midi/kick.1", "midi/kick.2", "midi/kick.3"] {
        assert!(outputs(&d, id).is_empty());
    }
    assert_eq!(outputs(&d, "midi/kick.4")[0].bus, "backing");
    let after = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &after);
    assert_eq!(data(&d).score, before);
}

#[test]
fn escape_cancels_a_sweep_until_the_next_right_press() {
    use super::playlist::Hand;
    let mut d = graph();
    let bus = add(&mut d);
    let t = token(&d);
    wire(&mut d, "routing-Output-midi/kick.1", &bus);
    settle(&mut d, &t);
    let before = data(&d).score.clone();
    let t = token(&d);
    let master = at(&d, "routing-cable-midi/kick.1-backing");
    let insert = at(&d, &format!("routing-cable-midi/kick.1-{bus}"));
    d.right(master, true);
    d.motion(insert);
    d.key(Key::Escape, Modifiers::NONE);
    d.motion(master);
    d.right(master, false);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    assert_eq!(data(&d).score, before);
    d.right_sweep(master, insert, Modifiers::NONE);
    settle(&mut d, &t);
    assert!(outputs(&d, "midi/kick.1").is_empty());
    assert_eq!(outputs(&d, &bus)[0].bus, "backing");
    let after = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &after);
    assert_eq!(data(&d).score, before);
}

#[test]
fn the_last_output_can_be_disconnected_and_master_reconnected() {
    let mut d = graph();
    click(&mut d, "routing-node-midi/hat.1");
    let t = token(&d);
    click(&mut d, "routing-remove-backing");
    settle(&mut d, &t);
    assert!(outputs(&d, "midi/hat.1").is_empty());
    let t = token(&d);
    wire(&mut d, "routing-Output-midi/hat.1", "backing");
    settle(&mut d, &t);
    assert_eq!(outputs(&d, "midi/hat.1").len(), 1);
    assert_eq!(outputs(&d, "midi/hat.1")[0].bus, "backing");
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(outputs(&d, "midi/hat.1").is_empty());
}

#[test]
fn dragging_graph_nodes_is_undoable_and_never_changes_the_mix() {
    let mut d = graph();
    let audio = d.prefix(5000);
    let t = token(&d);
    let old = at(&d, "routing-node-midi/keys.1");
    let to = old + vec2(100., 35.);
    drag(&mut d, "routing-node-midi/keys.1", to);
    settle(&mut d, &t);
    assert!(data(&d).playlist.patterns["keys.1"]
        .graph_position
        .is_some());
    assert!(at(&d, "routing-node-midi/keys.1").distance(to) < 1.);
    assert_eq!(d.prefix(5000), audio);
    let t = token(&d);
    click(&mut d, "routing-arrange");
    settle(&mut d, &t);
    assert!(data(&d).playlist.patterns["keys.1"]
        .graph_position
        .is_none());
    assert!(at(&d, "routing-node-midi/keys.1").distance(old) < 1.);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(at(&d, "routing-node-midi/keys.1").distance(to) < 1.);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(data(&d).playlist.patterns["keys.1"]
        .graph_position
        .is_none());
    assert!(at(&d, "routing-node-midi/keys.1").distance(old) < 1.);
    d.key(Key::F8, Modifiers::NONE);
    d.frame(vec![]);
    assert!(!d.app.editor.windows.is_visible(&Win::Routing));
}

#[test]
fn graph_refuses_feedback_and_reroutes_an_insert_to_master() {
    let mut d = graph();
    let one = add(&mut d);
    let two = add(&mut d);
    let before = token(&d);
    wire(&mut d, &format!("routing-cable-{one}-backing"), &two);
    settle(&mut d, &before);
    assert_eq!(outputs(&d, &one).len(), 1);
    assert_eq!(outputs(&d, &one)[0].bus, two);
    let before = token(&d);
    wire(&mut d, &format!("routing-Output-{two}"), &one);
    pages::saved(&mut d);
    assert_eq!(token(&d), before);
    assert_eq!(outputs(&d, &two).len(), 1);
    assert_eq!(outputs(&d, &two)[0].bus, "backing");
    wire(&mut d, &format!("routing-cable-{one}-{two}"), "backing");
    settle(&mut d, &before);
    assert_eq!(outputs(&d, &one).len(), 1);
    assert_eq!(outputs(&d, &one)[0].bus, "backing");
}

#[test]
fn linked_placements_share_one_node_and_open_the_clip_editor_without_selecting_a_virtual_track() {
    let mut d = graph();
    let t = token(&d);
    assert!(d.app.edit(
        json!({"op":"duplicate_clip","clip":"kick.1","id":"repeat","linked":true,"tick":30720})
    ));
    settle(&mut d, &t);
    let nodes: Vec<_> = data(&d)
        .view
        .routing_tracks()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(nodes.iter().filter(|&&id| id == "midi/kick.1").count(), 1);
    assert!(!nodes.contains(&"kick"));
    assert!(!nodes.contains(&"midi/repeat"));
    assert_ne!(data(&d).playlist.placements["kick.2"].pattern, "kick.1");
    assert_eq!(data(&d).playlist.placements["repeat"].pattern, "kick.1");
    let before = d.app.editor.track.clone();
    click(&mut d, "routing-node-midi/kick.1");
    assert_eq!(d.app.editor.track, before);
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(!d.app.pages.probes.contains_key("routing-inspect"));
    assert!(at(&d, "routing-open-midi/kick.1").is_finite());
    let t = token(&d);
    click(&mut d, "routing-remove-backing");
    settle(&mut d, &t);
    assert!(outputs(&d, "midi/kick.1").is_empty());
    assert_eq!(outputs(&d, "midi/kick.2")[0].bus, "backing");
    pause(&mut d);
    pages::double_click(&mut d, "routing-node-midi/kick.1");
    pause(&mut d);
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(d.app.editor.track, "kick");
}

#[test]
fn unplaced_clip_keeps_its_editor_notes_and_cables_across_save_and_placement() {
    let mut d = graph();
    let before = token(&d);
    d.app.edit(json!({"op":"delete_clip","clip":"kick.1"}));
    settle(&mut d, &before);
    pause(&mut d);
    click(&mut d, "routing-node-midi/kick.1");
    let before = token(&d);
    click(&mut d, "routing-remove-backing");
    settle(&mut d, &before);
    assert!(outputs(&d, "midi/kick.1").is_empty());
    let pattern = data(&d).playlist.patterns["kick.1"].clone();
    assert!(!pattern.events.is_empty());
    d.save_song();
    let file = d.dir.path().join("test.phlp");
    d.app.send(json!({"op":"open","path":file}));
    d.wait(|a| !a.opening() && !a.reloading && !a.bridge.unsettled());
    assert_eq!(data(&d).playlist.patterns["kick.1"], pattern);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    if d.app.editor.windows.focused() != Some(&Win::Routing) {
        d.key(Key::F8, Modifiers::NONE);
    }
    pause(&mut d);
    click(&mut d, "routing-node-midi/kick.1");
    click(&mut d, "routing-open-midi/kick.1");
    pause(&mut d);
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/kick.1"));
    assert_eq!(d.app.editor.track, "kick");
    let t = token(&d);
    d.app
        .edit(json!({"op":"place_pattern","pattern":"kick.1","id":"again","tick":0,"row":5}));
    settle(&mut d, &t);
    assert_eq!(d.app.editor.clip.as_deref(), Some("again"));
    assert_eq!(data(&d).playlist.patterns["kick.1"].events, pattern.events);
    assert!(outputs(&d, "midi/kick.1").is_empty());
    let t = token(&d);
    d.app.send(json!({"op":"undo"}));
    settle(&mut d, &t);
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/kick.1"));
    assert_eq!(data(&d).playlist.patterns["kick.1"], pattern);
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
}

#[test]
fn conflicting_cables_on_overlapping_patterns_leave_the_score_unchanged() {
    let mut d = graph();
    let t = token(&d);
    assert!(d.app.edit(
        json!({"op":"duplicate_clip","clip":"kick.1","id":"overlap","linked":false,"tick":0})
    ));
    settle(&mut d, &t);
    let bus = add(&mut d);
    let prior = data(&d).score.clone();
    let t = token(&d);
    wire(&mut d, "routing-Output-midi/kick.1", &bus);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    assert_eq!(data(&d).score, prior);
    assert!(
        d.app.status.to_lowercase().contains("overlap"),
        "{}",
        d.app.status
    );
}
