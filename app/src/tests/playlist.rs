mod audio_editor;
mod automation_clips;
mod channels;
mod chooser;
mod curve_editor;
mod envelopes;
mod heads;
mod picker;
mod rack;
mod rack_curves;
mod rows;

use super::mixer::rack_envelopes as visible_automation;
use super::pages::{self, at, click, settle, token};
use super::*;
use crate::editor::Focus;
use crate::windows::Win;

const BAR: u64 = 96000;
const TICKS: f64 = 3840.;

fn data(d: &Desktop) -> &authoring_bridge::Pages {
    d.app.song.as_ref().unwrap().pages.as_ref().unwrap()
}

fn open() -> Desktop {
    let mut d = pages::open();
    front(&mut d);
    d
}

fn midi<'a>(d: &'a Desktop, id: &str) -> &'a philoop::MidiClip {
    data(d).view.midi_clip(id).unwrap()
}

fn blank_pattern(d: &Desktop, id: &str) {
    let song = data(d);
    assert!(song.playlist.clips_of(id).next().is_none());
    let c = midi(d, &format!("midi/{id}"));
    assert_eq!(c.pattern, id);
    assert!(c.track.is_empty() && c.instruments.is_empty());
    assert_eq!(c.notes, 0);
    assert!(!song.view.bounds.contains_key(&c.id));
}

fn blank_midi(d: &Desktop, id: &str, row: u16) {
    let song = data(d);
    let placement = &song.playlist.placements[id];
    assert!(placement.track.is_empty());
    assert_eq!(placement.row, Some(row));
    let clip = midi(d, id);
    assert!(clip.track.is_empty() && clip.instruments.is_empty());
    assert_eq!(clip.notes, 0);
    assert!(song.playlist.patterns[&placement.pattern].events.is_empty());
}

fn draw_note(d: &mut Desktop, pitch: u8) {
    let old = token(d);
    let start = at(d, "roll-bar-1").x + 2.;
    d.tap(pos2(start, at(d, &format!("key-{pitch}")).y));
    settle(d, &old);
}

fn new_midi(d: &mut Desktop) {
    let old = token(d);
    pages::menu(d, "ADD", "midi-clip");
    settle(d, &old);
}

fn add_automation(d: &mut Desktop) {
    let old = token(d);
    click(d, "menu-ADD");
    d.pause();
    click(d, "track-menu-add-automation");
    settle(d, &old);
}

fn front(d: &mut Desktop) {
    d.app.close_window(Win::MidiClip);
    d.app.show_pane(crate::editor::Pane::Playlist);
    d.app.editor.bottom.height = Some(165.);
    for _ in 0..3 {
        d.frame(vec![]);
    }
}

fn reopen(mut d: Desktop) -> Desktop {
    d.save_song();
    let Desktop { app, dir } = d;
    drop(app);
    let app = Studio::start(
        &Context::default(),
        json!({"op":"open","path":dir.path().join("test.phlp"),"work_root":dir.path().join("Working")}),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|s| !s.opening() && s.song.is_some());
    front(&mut d);
    d
}

fn spot(d: &Desktop, track: u16, tick: f64) -> Pos2 {
    d.app.playlist_spot(track, tick)
}
fn ruler(d: &Desktop, tick: f64) -> Pos2 {
    d.app.playlist_ruler_spot(tick)
}

pub(super) trait Hand {
    fn pause(&mut self);
    fn tap(&mut self, at: Pos2);
    fn tap_with(&mut self, at: Pos2, keys: Modifiers);
    fn sweep(&mut self, from: Pos2, to: Pos2, keys: Modifiers);
    fn right(&mut self, at: Pos2, pressed: bool);
    fn right_click(&mut self, at: Pos2);
    fn right_sweep(&mut self, from: Pos2, to: Pos2, keys: Modifiers);
    fn rename_to(&mut self, name: &str);
}

impl Hand for Desktop {
    fn pause(&mut self) {
        for _ in 0..24 {
            self.frame(vec![]);
        }
    }
    fn tap(&mut self, at: Pos2) {
        self.pause();
        self.motion(at);
        self.button(at, true);
        self.button(at, false);
        self.frame(vec![]);
    }
    fn tap_with(&mut self, at: Pos2, keys: Modifiers) {
        self.app.probes.modifiers = keys;
        self.tap(at);
        self.app.probes.modifiers = Modifiers::NONE;
    }
    fn sweep(&mut self, from: Pos2, to: Pos2, keys: Modifiers) {
        self.pause();
        self.app.probes.modifiers = keys;
        self.motion(from);
        self.button(from, true);
        self.motion(from + (to - from) * 0.5);
        self.motion(to);
        self.button(to, false);
        self.frame(vec![]);
        self.app.probes.modifiers = Modifiers::NONE;
    }
    fn right(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![
            Input::PointerMoved(at),
            Input::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    fn right_click(&mut self, at: Pos2) {
        self.pause();
        self.right(at, true);
        self.right(at, false);
        self.frame(vec![]);
    }
    fn right_sweep(&mut self, from: Pos2, to: Pos2, keys: Modifiers) {
        self.pause();
        self.app.probes.modifiers = keys;
        self.motion(from);
        self.right(from, true);
        self.motion(from + (to - from) * 0.5);
        self.motion(to);
        self.right(to, false);
        self.frame(vec![]);
        self.app.probes.modifiers = Modifiers::NONE;
    }
    fn rename_to(&mut self, name: &str) {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        *self.app.playlist_typing().expect("a rename field") = name.into();
        self.frame(vec![]);
        self.key(Key::Enter, Modifiers::NONE);
    }
}

fn on_track(d: &Desktop, row: u16) -> Vec<u64> {
    let song = data(d);
    data(d)
        .view
        .clips
        .iter()
        .filter(|c| {
            song.playlist.placements[&c.id].row.map_or_else(
                || song.view.playlist_order.get(usize::from(row - 1)) == Some(&c.track),
                |n| n == row,
            )
        })
        .map(|c| c.tick)
        .collect()
}

fn undo(d: &mut Desktop) {
    let old = token(d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(d, &old);
}

fn hear_song(d: &mut Desktop) -> Vec<[f32; 2]> {
    let expected = d.reference();
    d.check_playback(&expected[..4800]);
    expected
}

fn double(d: &mut Desktop, at: Pos2) {
    d.pause();
    d.motion(at);
    for down in [true, false, true, false] {
        d.button(at, down);
    }
    d.frame(vec![]);
}

fn notes(d: &Desktop, clip: &str) -> usize {
    midi(d, clip).notes
}

fn remove_note(d: &mut Desktop, clip: &str) {
    let old = token(d);
    d.app
        .edit(json!({"op":"notes","clip":clip,"remove":["kick-0"]}));
    settle(d, &old);
    assert_eq!(notes(d, clip), 2);
}

#[test]
fn duplicate_and_shift_drag_copy_the_notes_and_only_linked_copies_follow_edits() {
    let mut d = open();
    let from = spot(&d, 1, TICKS / 2.);
    let to = spot(&d, 5, TICKS / 2.);
    let initial = d.reference();
    assert_eq!(d.prefix(4800), initial[..4800]);
    let t = token(&d);
    d.sweep(from, to, Modifiers::SHIFT);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [0]);
    let copy = data(&d)
        .view
        .clips
        .iter()
        .find(|c| c.track == "kick" && data(&d).playlist.placements[&c.id].row == Some(5))
        .unwrap()
        .id
        .clone();
    assert_eq!(d.app.editor.focus, Focus::Clip(copy.clone()));
    assert_eq!(d.app.editor.track, "kick");
    assert_ne!(initial, hear_song(&mut d));
    remove_note(&mut d, &copy);
    assert_eq!(notes(&d, "kick.1"), 3);
    hear(&mut d);
    undo(&mut d);
    undo(&mut d);
    assert_eq!(d.reference(), initial);
    for (key, mods, linked) in [
        (Key::D, Modifiers::COMMAND, false),
        (Key::B, Modifiers::COMMAND, false),
        (Key::D, Modifiers::COMMAND | Modifiers::ALT, true),
    ] {
        d.tap(spot(&d, 1, 7.5 * TICKS));
        assert_eq!(d.app.playlist_picked(), ["kick.8"]);
        let t = token(&d);
        d.key(key, mods);
        settle(&mut d, &t);
        assert_eq!(on_track(&d, 1).last(), Some(&30720));
        assert_eq!(d.app.playlist_picked(), ["kick.9"]);
        assert_eq!(d.app.editor.focus, Focus::Clip("kick.9".into()));
        assert_eq!(data(&d).playlist.linked("kick.8"), linked);
        assert_eq!(data(&d).playlist.linked("kick.9"), linked);
        remove_note(&mut d, "kick.9");
        assert_eq!(notes(&d, "kick.8"), if linked { 2 } else { 3 });
        let frames = BAR as usize + 4800;
        let expected = d.played(7 * BAR, frames);
        d.app.song_position(7 * BAR);
        d.space();
        playing(&mut d);
        compare(&d.pull(frames), &expected);
        d.space();
        d.app.song_position(0);
        undo(&mut d);
        if linked {
            let t = token(&d);
            d.tap(spot(&d, 1, 8.5 * TICKS));
            d.key(Key::V, Modifiers::COMMAND | Modifiers::SHIFT);
            settle(&mut d, &t);
            assert!(!data(&d).playlist.linked("kick.8"));
            remove_note(&mut d, "kick.9");
            assert_eq!(notes(&d, "kick.8"), 3);
            undo(&mut d);
            undo(&mut d);
            assert!(data(&d).playlist.linked("kick.8"));
        }
        undo(&mut d);
        assert_eq!(on_track(&d, 1).len(), 8);
    }
}

#[test]
fn add_midi_selects_the_clip_for_f7_and_only_writing_notes_adds_instruments() {
    let mut d = open();
    let before = token(&d);
    let original = data(&d).playlist.placements.clone();
    pages::menu(&mut d, "ADD", "midi-clip");
    settle(&mut d, &before);
    let id = "midi/midi.1";
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::Playlist));
    assert_eq!(d.app.editor.focus, Focus::Clip(id.into()));
    assert!(d.app.playlist_picked().is_empty());
    blank_pattern(&d, "midi.1");
    assert_eq!(midi(&d, id).name, "MIDI clip 1");
    d.key(Key::F7, Modifiers::NONE);
    d.pause();
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some(id));
    assert!(d.app.pages.probes.contains_key("roll-body"));
    assert_eq!(d.app.editor.track, "kick");
    let blank = token(&d);
    for instrument in ["snare", "keys", "pad"] {
        assert!(!d
            .app
            .pages
            .probes
            .contains_key(&format!("midi-toggle-{instrument}")));
        click(&mut d, &format!("midi-part-{instrument}"));
        assert_eq!(d.app.editor.track, instrument);
        assert_eq!(d.app.editor.clip.as_deref(), Some(id));
        blank_pattern(&d, "midi.1");
        assert_eq!(token(&d), blank);
    }
    draw_note(&mut d, 60);
    assert_eq!(midi(&d, id).instruments, ["pad"]);
    assert_eq!(data(&d).playlist.placements, original);
    let before = token(&d);
    click(&mut d, "midi-part-keys");
    assert_eq!(token(&d), before);
    draw_note(&mut d, 62);
    let c = midi(&d, id);
    assert_eq!(c.instruments, ["pad", "keys"]);
    assert_eq!(c.track, "pad");
    assert_eq!(c.notes, 2);
    let pattern = &data(&d).playlist.patterns[&c.pattern];
    assert_eq!(pattern.events.values().next().unwrap().pitch, 60);
    assert_eq!(pattern.parts["keys"].values().next().unwrap().pitch, 62);
    undo(&mut d);
    assert_eq!(midi(&d, id).instruments, ["pad"]);
    undo(&mut d);
    blank_pattern(&d, "midi.1");
    undo(&mut d);
    assert!(!data(&d).playlist.patterns.contains_key("midi.1"));
    assert_eq!(data(&d).playlist.placements, original);
}

#[test]
fn the_first_midi_clip_can_precede_the_first_rack_instrument() {
    let mut d = super::untitled::launch();
    assert!(data(&d).view.tracks.is_empty());
    d.key(Key::F7, Modifiers::NONE);
    d.pause();
    let before = token(&d);
    click(&mut d, "midi-new-clip");
    settle(&mut d, &before);
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some("midi/midi.1"));
    blank_pattern(&d, "midi.1");
    assert!(data(&d).view.tracks.is_empty());
    assert!(!d.app.pages.probes.contains_key("roll-body"));
    let before = token(&d);
    click(&mut d, "rack-add");
    click(&mut d, "track-menu-sampler");
    settle(&mut d, &before);
    assert_eq!(data(&d).view.tracks[0].id, "sampler");
    blank_pattern(&d, "midi.1");
    assert!(at(&d, "roll-body").is_finite());
    assert_eq!(d.app.editor.track, "sampler");
    draw_note(&mut d, 60);
    assert_eq!(midi(&d, "midi/midi.1").track, "sampler");
    assert!(data(&d).playlist.placements.is_empty());
    let before = token(&d);
    pages::double_click(&mut d, "rack-name-sampler");
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("sampler".into())));
    assert_eq!(token(&d), before);
}

#[test]
fn double_click_opens_an_existing_clip_but_an_unarmed_lane_stays_empty() {
    let mut d = open();
    d.key(Key::F9, Modifiers::NONE);
    d.frame(vec![]);
    assert!(at(&d, "mixer-toggle").y > 930.);
    let hit = spot(&d, 1, TICKS / 2.);
    double(&mut d, hit);
    d.frame(vec![]);
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(at(&d, "midi-editor").y < at(&d, "mixer-toggle").y);
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::MidiClip));
    front(&mut d);
    click(&mut d, "picker-MIDI");
    let t = token(&d);
    let at = spot(&d, 5, 1100.);
    double(&mut d, at);
    d.saved();
    assert_eq!(token(&d), t);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(on_track(&d, 5).is_empty());
}

#[test]
fn an_empty_midi_picker_leaves_clicks_drags_and_paint_without_an_edit() {
    let mut d = super::untitled::launch();
    let t = token(&d);
    let from = spot(&d, 2, 100.);
    let to = spot(&d, 2, 3. * TICKS + 200.);
    d.tap(from);
    double(&mut d, from);
    d.sweep(from, to, Modifiers::NONE);
    d.sweep(from, to, Modifiers::SHIFT);
    d.key(Key::B, Modifiers::NONE);
    d.tap(to);
    d.sweep(from, to, Modifiers::NONE);
    d.saved();
    assert_eq!(token(&d), t);
    assert!(data(&d).playlist.patterns.is_empty());
    assert!(data(&d).playlist.placements.is_empty());
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(d.app.pages.history(true).is_none());
}

#[test]
fn paint_repeats_the_selected_midi_clip_across_four_bars_as_one_edit() {
    let mut d = open();
    new_midi(&mut d);
    d.key(Key::B, Modifiers::NONE);
    let t = token(&d);
    d.sweep(
        spot(&d, 5, 100.),
        spot(&d, 5, 3. * TICKS + 200.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [0, 3840, 7680, 11520]);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    let picks = d.app.playlist_picked();
    assert_eq!(picks.len(), 4);
    for id in picks {
        blank_midi(&d, &id, 5);
        let c = midi(&d, &id);
        assert_eq!(c.pattern, "midi.1");
        assert_eq!((c.notes, c.length, c.linked), (0, 3840, true));
    }
    undo(&mut d);
    assert!(on_track(&d, 5).is_empty());
    blank_pattern(&d, "midi.1");
}

fn texts(d: &mut Desktop) -> Vec<String> {
    d.frame_output(vec![], false)
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

fn lock_writer(d: &Desktop) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db
}

fn playing(d: &mut Desktop) {
    d.wait(|s| s.playing() && !s.pending());
}

fn wav(path: &std::path::Path, frames: usize, level: f32) {
    std::fs::write(
        path,
        philoop::listen::wav(48000, &vec![[level; 2]; frames], false).unwrap(),
    )
    .unwrap();
}

#[test]
fn the_title_tools_and_snap_work_like_fl_studio() {
    let mut d = open();
    assert!(texts(&mut d).iter().any(|t| t == "Playlist - Arrangement"));
    assert_eq!(d.app.playlist_mode(), ("Draw", "Line"));
    for (key, tool) in [
        (Key::B, "Paint"),
        (Key::D, "Delete"),
        (Key::E, "Select"),
        (Key::P, "Draw"),
    ] {
        d.key(key, Modifiers::NONE);
        assert_eq!(d.app.playlist_mode().0, tool);
    }
    click(&mut d, "playlist-paint");
    assert_eq!(d.app.playlist_mode().0, "Paint");
    click(&mut d, "playlist-draw");
    assert_eq!(d.app.playlist_mode().0, "Draw");
    click(&mut d, "playlist-snap");
    d.frame(vec![]);
    click(&mut d, "playlist-snap-bar");
    assert_eq!(d.app.playlist_mode().1, "Bar");
    click(&mut d, "picker-midi-kick.1");
    let t = token(&d);
    d.tap(spot(&d, 5, 2. * TICKS + 2000.));
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [7680]);
    let t = token(&d);
    d.tap_with(spot(&d, 6, 1234.), Modifiers::ALT);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 6), [1234]);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    d.key(Key::D, Modifiers::NONE);
    assert_eq!(d.app.playlist_mode().0, "Draw");
}

#[test]
fn draw_clicks_snap_and_drags_move_empty_clips() {
    let mut d = open();
    new_midi(&mut d);
    let t = token(&d);
    d.tap(spot(&d, 5, 1000.));
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [960]);
    let placed = d.app.playlist_picked();
    assert_eq!(placed.len(), 1);
    blank_midi(&d, &placed[0], 5);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    assert_eq!(d.app.editor.focus, Focus::Clip(placed[0].clone()));
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(on_track(&d, 5).is_empty());
    let t = token(&d);
    d.sweep(spot(&d, 7, 100.), spot(&d, 5, 4000.), Modifiers::NONE);
    settle(&mut d, &t);
    assert!(on_track(&d, 7).is_empty());
    assert_eq!(on_track(&d, 5), [3840]);
    assert!(!d.app.editor.windows.is_visible(&Win::MidiClip));
    front(&mut d);
    let t = token(&d);
    d.pause();
    let from = spot(&d, 6, 100.);
    d.motion(from);
    d.button(from, true);
    d.motion(from + vec2(40., 0.));
    d.key(Key::Escape, Modifiers::NONE);
    d.button(from + vec2(60., 0.), false);
    (0..30).for_each(|_| d.frame(vec![]));
    assert_eq!(token(&d), t);
    assert!(on_track(&d, 6).is_empty());
}

#[test]
fn blank_clips_move_copy_save_and_open_for_the_first_note() {
    let mut d = open();
    new_midi(&mut d);
    let old = token(&d);
    d.tap(spot(&d, 5, 100.));
    settle(&mut d, &old);
    front(&mut d);
    let old = token(&d);
    d.sweep(
        spot(&d, 5, TICKS / 2.),
        spot(&d, 6, 1.5 * TICKS),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert!(on_track(&d, 5).is_empty());
    assert_eq!(on_track(&d, 6), [3840]);
    let first = d.app.playlist_picked()[0].clone();
    blank_midi(&d, &first, 6);
    let old = token(&d);
    d.sweep(
        spot(&d, 6, 1.5 * TICKS),
        spot(&d, 7, 2.5 * TICKS),
        Modifiers::SHIFT,
    );
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 6), [3840]);
    assert_eq!(on_track(&d, 7), [7680]);
    let copy = d.app.playlist_picked()[0].clone();
    blank_midi(&d, &copy, 7);
    assert!(!midi(&d, &copy).linked);
    assert_eq!(d.app.editor.focus, Focus::Clip(copy.clone()));
    d.save_song();
    let path = d.dir.path().join("test.phlp");
    d.app.send(json!({"op":"open","path":path}));
    d.wait(|a| !a.opening() && !a.reloading && !a.bridge.unsettled());
    front(&mut d);
    blank_midi(&d, &first, 6);
    blank_midi(&d, &copy, 7);
    d.tap(spot(&d, 7, 2.5 * TICKS));
    assert_eq!(d.app.playlist_picked(), [copy.as_str()]);
    d.key(Key::F7, Modifiers::NONE);
    d.pause();
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::MidiClip));
    assert_eq!(d.app.editor.clip.as_deref(), Some(copy.as_str()));
    click(&mut d, "midi-part-pad");
    blank_midi(&d, &copy, 7);
    draw_note(&mut d, 60);
    assert_eq!(midi(&d, &copy).instruments, ["pad"]);
    blank_midi(&d, &first, 6);
}

#[test]
fn dragging_and_copying_across_lanes_keeps_the_instrument() {
    let mut d = open();
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = spot(&d, 2, TICKS / 2.);
    d.sweep(from, from + vec2(bar, 2. * 54.), Modifiers::NONE);
    settle(&mut d, &t);
    let moved = &data(&d).playlist.placements["snare.1"];
    assert_eq!(
        (moved.tick, moved.track.as_str(), moved.row),
        (3840, "snare", Some(4))
    );
    assert_eq!(on_track(&d, 2).first().copied(), Some(3840));
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    let back = &data(&d).playlist.placements["snare.1"];
    assert_eq!((back.tick, back.track.as_str()), (0, "snare"));
    let t = token(&d);
    let from = spot(&d, 2, 3. * TICKS + TICKS / 2.);
    d.sweep(from, from + vec2(2., 54.), Modifiers::NONE);
    settle(&mut d, &t);
    let down = &data(&d).playlist.placements["snare.4"];
    assert_eq!(
        (down.tick, down.track.as_str(), down.row),
        (11520, "snare", Some(3))
    );
    let t = token(&d);
    let from = spot(&d, 2, TICKS + TICKS / 2.);
    d.sweep(from, from + vec2(0., 3. * 54.), Modifiers::SHIFT);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["snare.2"].track, "snare");
    assert_eq!(on_track(&d, 5), [3840]);
    front(&mut d);
    let t = token(&d);
    d.pause();
    let from = spot(&d, 1, TICKS / 2.);
    d.motion(from);
    d.button(from, true);
    d.motion(from + vec2(30., 80.));
    d.key(Key::Escape, Modifiers::NONE);
    d.motion(from + vec2(60., 120.));
    d.button(from + vec2(60., 120.), false);
    (0..30).for_each(|_| d.frame(vec![]));
    assert_eq!(token(&d), t);
    let kept = &data(&d).playlist.placements["kick.1"];
    assert_eq!((kept.tick, kept.track.as_str()), (0, "kick"));
}

#[test]
fn moving_and_copying_a_clip_keeps_the_primary_when_its_notes_are_empty() {
    let mut d = open();
    for parts in [
        json!({"pad":{"tap":{"tick":120,"duration":240,"pitch":66,"velocity":100}}}),
        json!({}),
    ] {
        let before = token(&d);
        d.app.edit(json!({"op":"arrange","edits":[
            {"path":["playlist","patterns","snare.1","parts"],"value":parts},
            {"path":["playlist","patterns","snare.1","events"],"value":{}}
        ]}));
        settle(&mut d, &before);
        let original = data(&d).playlist.clone();
        let before = token(&d);
        d.sweep(
            spot(&d, 2, 0.5 * TICKS),
            spot(&d, 5, 1.5 * TICKS),
            Modifiers::NONE,
        );
        settle(&mut d, &before);
        let place = &data(&d).playlist.placements["snare.1"];
        assert_eq!(
            (place.track.as_str(), place.tick, place.row),
            ("snare", 3840, Some(5))
        );
        assert_eq!(data(&d).playlist.patterns, original.patterns);
        let before = token(&d);
        d.sweep(
            spot(&d, 5, 1.5 * TICKS),
            spot(&d, 6, 2.5 * TICKS),
            Modifiers::SHIFT,
        );
        settle(&mut d, &before);
        let list = &data(&d).playlist;
        let copy = list.placements.values().find(|p| p.row == Some(6)).unwrap();
        assert_eq!((copy.track.as_str(), copy.tick), ("snare", 7680));
        assert_ne!(copy.pattern, "snare.1");
        assert_eq!(list.patterns[&copy.pattern], original.patterns["snare.1"]);
        undo(&mut d);
        undo(&mut d);
        assert_eq!(data(&d).playlist, original);
    }
}

#[test]
fn right_click_deletes_and_a_right_drag_or_the_delete_tool_sweeps_several() {
    let mut d = open();
    let t = token(&d);
    d.right_click(spot(&d, 2, TICKS / 2.));
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("snare.1"));
    assert_eq!(midi(&d, "midi/snare.1").track, "snare");
    let t = token(&d);
    let (from, to) = (spot(&d, 1, 1.5 * TICKS), spot(&d, 1, 3.5 * TICKS));
    d.pause();
    d.right(from, true);
    d.frame(vec![Input::PointerMoved(from + (to - from) * 0.5)]);
    d.frame(vec![Input::PointerMoved(to)]);
    d.right(to, false);
    d.frame(vec![]);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 1), [0, 15360, 19200, 23040, 26880]);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 1).len(), 8);
    let t = token(&d);
    d.pause();
    d.right(from, true);
    d.frame(vec![Input::PointerMoved(to)]);
    d.key(Key::Escape, Modifiers::NONE);
    d.right(to, false);
    (0..30).for_each(|_| d.frame(vec![]));
    assert_eq!(token(&d), t);
    d.key(Key::D, Modifiers::NONE);
    let t = token(&d);
    d.tap(spot(&d, 2, 7.5 * TICKS));
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("snare.8"));
    let t = token(&d);
    d.sweep(
        spot(&d, 2, 4.5 * TICKS),
        spot(&d, 2, 6.5 * TICKS),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 2), [3840, 7680, 11520]);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 2).len(), 6);
}

#[test]
fn ctrl_drag_box_selects_for_the_agent_and_delete_removes_the_selection() {
    let mut d = open();
    d.app.create_session(String::new(), None);
    d.frame(vec![]);
    d.sweep(
        spot(&d, 1, 1.5 * TICKS) - vec2(0., 20.),
        spot(&d, 2, 2.5 * TICKS),
        Modifiers::COMMAND,
    );
    let mut picked = d.app.playlist_picked();
    picked.sort();
    assert_eq!(picked, ["kick.2", "kick.3", "snare.2", "snare.3"]);
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.2".into()));
    assert!(texts(&mut d).iter().any(|t| t == "Clip selected"));
    let t = token(&d);
    let from = spot(&d, 1, 2.5 * TICKS);
    d.sweep(from, from + vec2(0., 4. * 54.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [3840, 7680]);
    assert_eq!(on_track(&d, 6), [3840, 7680]);
    let t = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &t);
    assert!(on_track(&d, 5).is_empty() && on_track(&d, 6).is_empty());
    assert!(d.app.playlist_picked().is_empty());
    assert_eq!(d.app.editor.focus, Focus::None);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5).len(), 2);
    d.key(Key::E, Modifiers::NONE);
    d.tap(spot(&d, 1, 0.5 * TICKS));
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    d.tap_with(spot(&d, 2, 0.5 * TICKS), Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked(), ["kick.1", "snare.1"]);
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.1".into()));
    d.tap_with(spot(&d, 1, 0.5 * TICKS), Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked(), ["snare.1"]);
    assert_eq!(d.app.editor.focus, Focus::Clip("snare.1".into()));
    d.tap(spot(&d, 9, 0.5 * TICKS));
    assert!(d.app.playlist_picked().is_empty());
    assert_eq!(d.app.editor.focus, Focus::None);
    d.app.focus(Focus::Track("kick".into()));
    d.tap(spot(&d, 9, 0.5 * TICKS));
    assert_eq!(d.app.editor.focus, Focus::Track("kick".into()));
}

#[test]
fn clip_menu_actions_address_the_clicked_clip() {
    let mut d = open();
    for (key, linked) in [("duplicate", false), ("linked", true)] {
        click(&mut d, "clip-menu-kick.8");
        let t = token(&d);
        click(&mut d, &format!("clip-menu-{key}"));
        settle(&mut d, &t);
        assert_eq!(on_track(&d, 1).len(), 9);
        assert_eq!(data(&d).playlist.linked("kick.8"), linked);
        if linked {
            click(&mut d, "clip-menu-kick.9");
            let t = token(&d);
            click(&mut d, "clip-menu-unlink");
            settle(&mut d, &t);
            assert!(!data(&d).playlist.linked("kick.9"));
            undo(&mut d);
        }
        undo(&mut d);
    }
    click(&mut d, "clip-menu-kick.1");
    click(&mut d, "clip-menu-rename");
    let t = token(&d);
    d.rename_to("Ending");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.clips[0].name, "Ending");
    undo(&mut d);
    click(&mut d, "clip-menu-kick.1");
    click(&mut d, "clip-menu-color");
    let t = token(&d);
    d.app.editor.rename.color = Some("#226699".into());
    d.rename_to("Kick");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.clips[0].color.as_deref(), Some("#226699"));
    undo(&mut d);
    click(&mut d, "clip-menu-kick.1");
    let t = token(&d);
    click(&mut d, "clip-menu-mute");
    settle(&mut d, &t);
    assert!(data(&d).view.clips[0].mute);
    hear(&mut d);
    undo(&mut d);
    click(&mut d, "clip-menu-kick.1");
    assert!(texts(&mut d).iter().any(|t| t == "Remove from Playlist"));
    let t = token(&d);
    click(&mut d, "clip-menu-delete");
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    assert_eq!(midi(&d, "midi/kick.1").track, "kick");
    undo(&mut d);
    d.key(Key::F9, Modifiers::NONE);
    d.frame(vec![]);
    assert!(d.app.editor.bottom.collapsed);
    click(&mut d, "clip-menu-kick.1");
    click(&mut d, "clip-menu-edit");
    assert!(d.app.editor.windows.is_visible(&Win::MidiClip));
    assert!(d.app.editor.bottom.collapsed);
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::MidiClip));
}

fn nested_drums() -> Desktop {
    let mut d = open();
    for op in [
        json!({"op":"group_tracks","id":"drums","tracks":["kick","snare","hat"]}),
        json!({"op":"group_tracks","id":"kit","tracks":["kick","snare"]}),
    ] {
        let old = token(&d);
        d.app.edit(op);
        settle(&mut d, &old);
    }
    let old = token(&d);
    crate::editor::Parameter::Track("kit".into(), philoop_music::parameter::Strip::Gain)
        .finish(&mut d.app, 1., 0.25);
    settle(&mut d, &old);
    d
}

fn fold(d: &mut Desktop, bus: &str) {
    let old = token(d);
    let row = data(d).view.tracks.iter().find(|t| t.id == bus).unwrap();
    let folded = !row.folded;
    d.app
        .edit(json!({"op":"track","track":bus,"folded":folded}));
    settle(d, &old);
}

#[test]
fn duplicate_a_phrase_after_its_end_then_unlink_both_sides_together() {
    let mut d = open();
    d.sweep(
        spot(&d, 1, 6.5 * TICKS),
        spot(&d, 2, 7.5 * TICKS),
        Modifiers::COMMAND,
    );
    assert_eq!(d.app.playlist_picked().len(), 4);
    d.key(Key::D, Modifiers::COMMAND | Modifiers::ALT);
    pages::saved(&mut d);
    for row in [1, 2] {
        assert_eq!(on_track(&d, row)[8..], [30720, 34560]);
    }
    for id in [
        "kick.7", "kick.8", "kick.9", "kick.10", "snare.7", "snare.8", "snare.9", "snare.10",
    ] {
        assert!(data(&d).playlist.linked(id));
        assert!(at(&d, &format!("clip-linked-{id}")).is_finite());
    }
    d.key(Key::A, Modifiers::COMMAND);
    d.key(Key::V, Modifiers::COMMAND | Modifiers::SHIFT);
    pages::saved(&mut d);
    assert!(data(&d).view.clips.iter().all(|c| !c.linked));
    undo(&mut d);
    assert!(data(&d).playlist.linked("kick.7"));
    undo(&mut d);
    assert_eq!(data(&d).view.clips.len(), 32);
}

#[test]
fn markers_add_rename_move_and_delete() {
    let mut d = open();
    d.tap(ruler(&d, 2. * TICKS));
    assert_eq!(d.app.position, 2 * BAR);
    let t = token(&d);
    d.key(Key::T, Modifiers::ALT);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.markers.get("Marker 1"), Some(&7680));
    d.right_click(at(&d, "marker-Turn"));
    d.frame(vec![]);
    click(&mut d, "marker-rename");
    let t = token(&d);
    d.rename_to("Chorus");
    settle(&mut d, &t);
    let markers = &data(&d).playlist.markers;
    assert_eq!(
        (markers.get("Chorus"), markers.get("Turn")),
        (Some(&15360), None)
    );
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let t = token(&d);
    let held = at(&d, "marker-Chorus");
    d.sweep(held, held + vec2(2. * bar, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.markers["Chorus"], 23040);
    let t = token(&d);
    d.pause();
    let held = at(&d, "marker-Chorus");
    d.motion(held);
    d.button(held, true);
    d.motion(held - vec2(bar, 0.));
    d.key(Key::Escape, Modifiers::NONE);
    d.button(held - vec2(bar, 0.), false);
    (0..30).for_each(|_| d.frame(vec![]));
    assert_eq!(token(&d), t);
    d.tap(at(&d, "marker-Chorus"));
    assert_eq!(d.app.position, 6 * BAR);
    d.right_click(at(&d, "marker-Chorus"));
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "marker-delete");
    settle(&mut d, &t);
    assert!(!data(&d).playlist.markers.contains_key("Chorus"));
    d.right_click(ruler(&d, 3. * TICKS));
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "ruler-add-marker");
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.markers.get("Marker 2"), Some(&11520));
}

#[test]
fn scrolling_reaches_the_last_lane_and_ctrl_wheel_zooms_around_the_pointer() {
    let mut d = open();
    for _ in 0..12 {
        let t = token(&d);
        d.app.edit(json!({"op":"add_track","kind":"instrument"}));
        settle(&mut d, &t);
    }
    d.motion(spot(&d, 3, TICKS));
    for _ in 0..8 {
        d.frame(vec![Input::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., -4000.),
            modifiers: Modifiers::NONE,
        }]);
        (0..20).for_each(|_| d.frame(vec![]));
    }
    let last = at(&d, "playlist-lane-500");
    let window = d.app.editor.playlist_rect;
    assert!(window.contains(last), "{last:?}");
    let t = token(&d);
    click(&mut d, "picker-midi-kick.1");
    d.tap(spot(&d, 500, 100.));
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 500), [0]);
    let thumb = at(&d, "playlist-vthumb");
    d.sweep(thumb, thumb - vec2(0., 2000.), Modifiers::NONE);
    d.app.pages.probes.remove("playlist-lane-1");
    d.frame(vec![]);
    assert_eq!(at(&d, "playlist-lane-1").y, spot(&d, 1, 0.).y);
    let (zoom, _) = d.app.playlist_zoom();
    let under = spot(&d, 2, 5. * TICKS);
    d.motion(under);
    d.frame(vec![Input::Zoom(2.)]);
    d.frame(vec![]);
    assert_eq!(d.app.playlist_zoom().0, 2. * zoom);
    assert!((spot(&d, 2, 5. * TICKS).x - under.x).abs() < 0.01);
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -400.),
        modifiers: Modifiers::SHIFT,
    }]);
    (0..20).for_each(|_| d.frame(vec![]));
    assert!(spot(&d, 2, 5. * TICKS).x < under.x - 300.);
}

#[test]
fn ctrl_l_loops_the_selected_clips_as_a_song_range() {
    let mut d = open();
    let file = d.dir.path().join("sound.wav");
    wav(&file, 24007, 0.125);
    let t = token(&d);
    d.app
        .edit(json!({"op":"import","path":file,"start":3 * BAR}));
    settle(&mut d, &t);
    d.key(Key::E, Modifiers::NONE);
    d.tap(at(&d, "audio-sound"));
    d.tap_with(spot(&d, 1, 1.5 * TICKS), Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked().len(), 2);
    let t = token(&d);
    d.key(Key::L, Modifiers::COMMAND);
    let range = [BAR, 3 * BAR + 24007];
    assert_eq!(d.app.range, Some(range));
    assert_eq!(d.app.position, BAR);
    assert!(d.app.repeat());
    assert_eq!(token(&d), t);
    let n = (range[1] - range[0]) as usize;
    let expected = d.looped(range, 2 * n);
    compare(&expected[..n], &d.played(range[0], n));
    d.space();
    playing(&mut d);
    compare(&d.pull(2 * n), &expected);
    d.space();
    d.tap(spot(&d, 5, 0.5 * TICKS));
    assert!(d.app.playlist_picked().is_empty());
    d.tap(ruler(&d, 2. * TICKS));
    d.key(Key::L, Modifiers::COMMAND);
    assert_eq!(d.app.range, Some(range));
    assert_eq!(d.app.position, 2 * BAR);
    undo(&mut d);
    assert!(data(&d).view.audio.is_empty());
    d.tap(spot(&d, 2, 3.5 * TICKS));
    d.tap_with(spot(&d, 1, 0.5 * TICKS), Modifiers::SHIFT);
    click(&mut d, "repeat");
    d.key(Key::L, Modifiers::COMMAND);
    assert_eq!(d.app.range, Some([0, 4 * BAR]));
    assert_eq!(d.app.position, 0);
    assert!(!d.app.repeat());
}

#[test]
fn the_playlist_ruler_clips_and_stop_work_like_fl_studio() {
    let mut d = open();
    let [one, two, three, four, five] = [0., 1., 2., 3., 4.].map(|bar| ruler(&d, bar * TICKS));
    let one = one + vec2(2., 0.);
    d.sweep(two, four, Modifiers::NONE);
    assert_eq!(d.app.range, None);
    assert_eq!(d.app.position, 3 * BAR);
    d.sweep(two, four, Modifiers::COMMAND);
    assert_eq!(d.app.range, Some([BAR, 3 * BAR]));
    assert_eq!(d.app.position, BAR);
    d.tap(three);
    assert_eq!(d.app.position, 2 * BAR);
    d.tap(five);
    assert_eq!(d.app.position, 2 * BAR);
    d.tap(one);
    assert_eq!(d.app.position, BAR);
    assert_eq!(d.app.range, Some([BAR, 3 * BAR]));
    d.space();
    playing(&mut d);
    d.tap(three);
    assert_eq!(d.app.range, Some([BAR, 3 * BAR]));
    d.pause();
    for _ in 0..2 {
        d.button(three, true);
        d.button(three, false);
    }
    d.frame(vec![]);
    assert_eq!(d.app.range, None);
    assert!(d.app.playing());
    playing(&mut d);
    d.sweep(two, four, Modifiers::COMMAND);
    assert!(d.app.range.is_some());
    d.tap_with(three, Modifiers::COMMAND);
    assert_eq!(d.app.range, None);
    assert!(d.app.playing());
    d.space();
    assert!(!d.app.playing());
    d.tap(four);
    assert_eq!(d.app.position, 3 * BAR);
    d.space();
    playing(&mut d);
    d.pull(4800);
    d.space();
    assert!(!d.app.playing());
    assert_eq!(d.app.position, 3 * BAR);
    d.sweep(two, four, Modifiers::COMMAND);
    d.tap(three);
    d.space();
    playing(&mut d);
    d.pull(4800);
    d.space();
    assert_eq!(d.app.position, 2 * BAR);
    assert_eq!(d.app.range, Some([BAR, 3 * BAR]));
    let t = token(&d);
    d.right_click(spot(&d, 1, TICKS / 2.));
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    let width = |d: &Desktop| ruler(d, TICKS).x - ruler(d, 0.).x;
    let before = width(&d);
    let under = spot(&d, 3, 2. * TICKS);
    d.motion(under);
    d.frame(vec![Input::Zoom(1.5)]);
    d.frame(vec![]);
    assert!(
        (width(&d) - before * 1.5).abs() < 0.01,
        "{before} {}",
        width(&d)
    );
    assert!((spot(&d, 3, 2. * TICKS).x - under.x).abs() < 0.01);
}

#[test]
fn dragging_the_ruler_while_playing_moves_the_song_as_it_goes() {
    let mut d = Desktop::open("basic", Output::Manual);
    front(&mut d);
    let r = d.prefix(19000);
    d.space();
    playing(&mut d);
    compare(&d.pull(1000), &r[..1000]);
    let [two, three, four] = [240., 480., 720.].map(|tick| ruler(&d, tick));
    d.pause();
    d.app.probes.modifiers = Modifiers::ALT;
    d.motion(three);
    d.button(three, true);
    assert_eq!(d.app.position, 12000);
    compare(&d.pull(500), &r[12000..12500]);
    d.motion(two);
    assert_eq!(d.app.position, 6000);
    compare(&d.pull(500), &r[6000..6500]);
    d.motion(four);
    compare(&d.pull(500), &r[18000..18500]);
    d.button(four, false);
    d.frame(vec![]);
    compare(&d.pull(500), &r[18500..19000]);
    d.pause();
    d.motion(two);
    d.button(two, true);
    compare(&d.pull(500), &r[6000..6500]);
    d.button(two, false);
    d.frame(vec![]);
    d.app.probes.modifiers = Modifiers::NONE;
    compare(&d.pull(500), &r[6500..7000]);
    assert!(d.app.playing());
    d.space();
    assert_eq!(d.app.position, 6000);
}

#[test]
fn a_sample_dropped_while_playing_plays_on_from_where_the_song_is() {
    let mut d = open();
    d.space();
    playing(&mut d);
    let at = BAR + 4800;
    d.pull(at as usize);
    let row = data(&d).view.tracks.len() + 1;
    let loop_wav = d.dir.path().join("Loop.wav");
    wav(&loop_wav, 4800, 0.25);
    let t = token(&d);
    d.files(
        Some(spot(&d, row as u16, 1.5 * TICKS)),
        std::slice::from_ref(&loop_wav),
        true,
    );
    settle(&mut d, &t);
    d.caught_up();
    assert!(d.app.playing());
    assert_eq!(d.status()["frame"], at);
    let r = d.prefix(at + 48000);
    let heard = d.pull(48000);
    compare(&heard[64..], &r[at as usize + 64..][..48000 - 64]);
    let clip = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.track == data(&d).view.tracks[row - 1].id)
        .unwrap();
    assert!((at..at + 48000).contains(&clip.start), "{}", clip.start);
    assert!(d.app.playing());
    d.wait(|a| a.position == at + 48000);
    d.space();
    assert_eq!(d.app.position, 0);
}

#[test]
fn changing_the_playing_loop_follows_the_new_range_through_wrap() {
    let mut d = open();
    let echo = json!({"op":"patch","graph":{"nodes":{
        "left":{"op":"input","channel":0},
        "right":{"op":"input","channel":1},
        "wet_l":{"op":"delay","input":"left","frames":18000,"feedback":0.5},
        "wet_r":{"op":"delay","input":"right","frames":18000,"feedback":0.5},
        "Left":{"op":"add","a":"left","b":"wet_l"},
        "Right":{"op":"add","a":"right","b":"wet_r"}
    },"outputs":["Left","Right"]}});
    let t = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["effects","echo"],"value":echo},
        {"path":["tracks","keys","effects"],"value":["colour","echo"]}
    ]}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app.edit(json!({"op":"delete_clip","clip":"keys.8"}));
    settle(&mut d, &t);
    let reference = d.reference();
    assert_ne!(reference[..2048], reference[672000..674048]);
    d.sweep(
        ruler(&d, 7. * TICKS),
        ruler(&d, 8. * TICKS),
        Modifiers::COMMAND,
    );
    assert_eq!(d.app.range, Some([7 * BAR, 8 * BAR]));
    d.app.set_repeat(true);
    d.space();
    playing(&mut d);
    let looped = d.looped([672000, 768000], 98048);
    compare(&d.pull(96000), &looped[..96000]);
    assert_ne!(looped[96000..], looped[..2048]);
    compare(&d.pull(2048), &looped[96000..]);
    let (from, to) = (ruler(&d, TICKS), ruler(&d, 2. * TICKS));
    d.pause();
    d.app.probes.modifiers = Modifiers::COMMAND;
    d.motion(from);
    d.button(from, true);
    d.motion(to);
    assert_eq!(d.app.range, Some([7 * BAR, 8 * BAR]));
    d.button(to, false);
    d.app.probes.modifiers = Modifiers::NONE;
    assert_eq!(d.app.range, Some([BAR, 2 * BAR]));
    compare(
        &d.pull(2048),
        &d.moved([672000, 768000], 98048, [BAR, 2 * BAR], 2048),
    );
    d.space();
}

#[test]
fn exact_range_uses_the_tempo_change_inside_a_step() {
    let mut d = open();
    d.app.create_session(String::new(), None);
    d.frame(vec![]);
    let t = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["tempo"],"value":[[0,120],["1/8",240]]},
        {"path":["playlist","placements","kick.1","tick"],"value":120}
    ]}));
    settle(&mut d, &t);
    assert_eq!(data(&d).view.bounds["kick.1"], [3000, 51000]);
    let eighth = spot(&d, 1, 120.).x - spot(&d, 1, 0.).x;
    let beat = spot(&d, 1, 960.).x - spot(&d, 1, 0.).x;
    assert!((8. * eighth - beat).abs() < 0.01);
    d.tap_with(spot(&d, 1, 1920.), Modifiers::COMMAND);
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.1".into()));
    assert!(texts(&mut d).iter().any(|t| t == "00:00.062 – 00:01.062"));
    d.motion(spot(&d, 1, 0.));
    d.frame(vec![Input::Zoom(8.)]);
    d.frame(vec![]);
    d.sweep(
        ruler(&d, 0.) + vec2(1., 0.),
        ruler(&d, 240.),
        Modifiers::COMMAND,
    );
    assert_eq!(d.app.range, Some([0, 4500]));
    assert_eq!(d.app.editor.focus, Focus::None);
    assert!(texts(&mut d).iter().any(|t| t == "00:00.000 – 00:00.093"));
    d.app.set_repeat(true);
    d.space();
    playing(&mut d);
    compare(&d.pull(9000), &d.looped([0, 4500], 9000));
    d.space();
}

#[test]
fn playlist_miniatures_follow_the_tempo_map_and_ruler() {
    let mut d = open();
    let t = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["tempo"],"value":[[0,120],[2,240]]}
    ]}));
    settle(&mut d, &t);
    let view = &data(&d).view;
    assert_eq!(view.bounds["hat.1"], [0, 72000]);
    assert!(view.miniatures["hat.1"].contains(&(48000, 51000, 60)));
    d.frame(vec![]);
    let hat = at(&d, "mini-hat.1-hat-8");
    let third = ruler(&d, 1920.);
    assert!((hat.x - third.x).abs() < 0.01, "{hat:?} {third:?}");
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    assert!((2. * (third.x - ruler(&d, 0.).x) - bar).abs() < 0.01);
    d.tap(third + vec2(1., 0.));
    assert_eq!(d.app.position, 48000);
    d.frame(vec![]);
    assert!((at(&d, "playhead").x - third.x).abs() < 0.01);
    d.tap(ruler(&d, TICKS + 1920.));
    assert_eq!(d.app.position, 96000);
}

#[test]
fn a_new_song_grows_while_it_plays_and_the_timeline_runs_on() {
    let dir = tempfile::tempdir().unwrap();
    let app = Studio::start(
        &Context::default(),
        json!({"op":"new","playlist":true,"bpm":120,"path":dir.path().join("test.phlp")}),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|app| !app.opening() && app.song.is_some() && !app.reloading);
    front(&mut d);
    let song = d.app.song.as_ref().unwrap();
    assert_eq!((song.frames, song.room), (BAR, 16 * BAR));
    assert!(d.app.repeat());
    d.app.set_repeat(false);
    let kick = d.dir.path().join("Kick.wav");
    fixture::write_sound(&kick, "Kick").unwrap();
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","file":kick}));
    d.saved();
    new_midi(&mut d);
    let t = token(&d);
    d.tap(spot(&d, 1, 100.));
    settle(&mut d, &t);
    let placed = d.app.playlist_picked()[0].clone();
    front(&mut d);
    d.app.edit(
        json!({"op":"notes","clip":placed,"instrument":"kick","set":{"last":
        {"tick":3600,"duration":240,"pitch":60,"velocity":110}}}),
    );
    d.saved();
    assert_eq!(on_track(&d, 1), [0]);
    assert_eq!(d.app.song.as_ref().unwrap().frames, BAR);
    d.tap(ruler(&d, 0.) + vec2(1., 0.));
    d.space();
    playing(&mut d);
    let mut heard = d.pull(BAR as usize);
    let t = token(&d);
    d.sweep(
        spot(&d, 1, TICKS / 2.),
        spot(&d, 1, 8.5 * TICKS),
        Modifiers::SHIFT,
    );
    settle(&mut d, &t);
    assert_eq!(d.app.song.as_ref().unwrap().frames, 9 * BAR);
    assert!(d.app.playing());
    heard.extend(d.pull(10 * BAR as usize));
    let expected = d.render(11 * BAR);
    let kick = (8 * BAR + 15 * 6000) as usize;
    assert!(expected[kick..kick + 4800].iter().any(|f| f[0] != 0.));
    compare(&heard, &expected);
    assert!(d.app.playing());
    d.space();
    d.saved();
    let room = d.app.song.as_ref().unwrap().room;
    d.motion(spot(&d, 3, 2. * TICKS));
    for _ in 0..4 {
        d.frame(vec![Input::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(-800., 0.),
            modifiers: Modifiers::NONE,
        }]);
        (0..20).for_each(|_| d.frame(vec![]));
    }
    let scrolled = d.app.playlist_zoom().1;
    assert!(
        scrolled > 2. * room as f64 / BAR as f64 * TICKS,
        "{scrolled}"
    );
    d.tap(ruler(&d, scrolled + 4. * TICKS + 10.));
    let start = d.app.position;
    assert!(start > 2 * room, "{start}");
    d.space();
    playing(&mut d);
    compare(&d.pull(4800), &d.render(start + 4800)[start as usize..]);
    d.space();
    d.saved();
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(d.app.song.as_ref().unwrap().frames, BAR);
    assert_eq!(d.app.position, start);
}

#[test]
fn overlapping_clips_share_their_track_row() {
    let mut d = open();
    let heads = [2, 3, 4].map(|n| at(&d, &format!("playlist-lane-{n}")));
    let beat = ruler(&d, 960.).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = spot(&d, 4, 7. * TICKS + 1920.);
    d.sweep(from, from - vec2(beat, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let last = &data(&d).playlist.placements["keys.8"];
    assert_eq!((last.tick, last.track.as_str()), (25920, "keys"));
    assert_eq!(at(&d, "clip-keys.8").y, at(&d, "clip-keys.7").y);
    assert_eq!(
        [2, 3, 4].map(|n| at(&d, &format!("playlist-lane-{n}"))),
        heads
    );
    let left = spot(&d, 4, 25920.).x;
    let shapes = d.frame_output(vec![], false).shapes;
    let body = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if (r.rect.left() - left).abs() < 0.5 && r.rect.height() > 40. => {
                Some(r.fill)
            }
            _ => None,
        })
        .expect("the last Keys clip");
    assert!(body.a() < 128, "{body:?}");
    assert!(at(&d, "mini-keys.7-key4").x >= left - 0.5);
}

#[test]
fn reordering_audio_in_a_draft_keeps_both_waveforms_on_their_strips() {
    let mut d = open();
    for (name, onset) in [("first", 0), ("second", 2400)] {
        let file = d.dir.path().join(format!("{name}.wav"));
        let mut frames = vec![[0.125; 2]; 4800];
        frames[..onset].fill([0.; 2]);
        std::fs::write(&file, philoop::listen::wav(48000, &frames, false).unwrap()).unwrap();
        let old = token(&d);
        d.app.edit(json!({"op":"import","path":file,"start":0}));
        settle(&mut d, &old);
    }
    let waves = |d: &Desktop| {
        d.app
            .song
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .flat_map(|t| {
                t.clips
                    .iter()
                    .map(|c| (t.id.clone(), c.id.clone(), c.wave.clone()))
            })
            .collect::<Vec<_>>()
    };
    let original = waves(&d);
    assert_eq!(original.len(), 2);
    assert_ne!(original[0].2, original[1].2);
    let old = token(&d);
    let mut cards = data(&d).view.picker.audio.clone();
    d.app.edit(json!({"op":"move_card","card":cards[1]}));
    d.app.show_release();
    cards.reverse();
    assert_eq!(data(&d).view.picker.audio, cards);
    assert_eq!(waves(&d), original);
    settle(&mut d, &old);
    assert_eq!(waves(&d), original);
}

#[test]
fn drop_audio_on_a_track() {
    let mut d = open();
    let path = d.dir.path().join("Loop.wav");
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..4800 {
        writer.write_sample(2048i16).unwrap();
    }
    writer.finalize().unwrap();
    let strips = d.app.song.as_ref().unwrap().tracks.len();
    let t = token(&d);
    d.files(Some(spot(&d, 1, TICKS)), std::slice::from_ref(&path), true);
    settle(&mut d, &t);
    assert_eq!(
        data(&d).score["clips"][&data(&d).view.audio[0].id]["row"],
        1
    );
    assert_eq!(on_track(&d, 1).len(), 8);
    undo(&mut d);
    pages::show_rack(&mut d);
    let t = token(&d);
    d.files(
        Some(at(&d, "rack-name-kick")),
        std::slice::from_ref(&path),
        true,
    );
    settle(&mut d, &t);
    assert_ne!(
        data(&d).view.tracks[0]
            .instrument
            .as_ref()
            .unwrap()
            .sample
            .as_deref(),
        Some("kick")
    );
    assert_eq!(on_track(&d, 1).len(), 8);
    hear(&mut d);
    undo(&mut d);
    front(&mut d);
    let t = token(&d);
    d.files(
        Some(spot(&d, 8, TICKS + 500.)),
        std::slice::from_ref(&path),
        true,
    );
    settle(&mut d, &t);
    let first = data(&d).view.audio[0].clone();
    assert_eq!((first.start, first.end), (BAR, BAR + 4800));
    assert_eq!(d.app.song.as_ref().unwrap().tracks.len(), strips + 1);
    let strip = &d.app.song.as_ref().unwrap().tracks[strips];
    assert_eq!(strip.id, first.track);
    assert!(!strip.clips[0].wave.is_empty());
    let t = token(&d);
    d.files(
        Some(spot(&d, 8, 2. * TICKS)),
        std::slice::from_ref(&path),
        true,
    );
    settle(&mut d, &t);
    assert_eq!(data(&d).view.audio[1].start, 2 * BAR);
    assert_ne!(data(&d).view.audio[1].track, first.track);
    assert_eq!(
        data(&d).score["clips"][&data(&d).view.audio[1].id]["row"],
        8
    );
    undo(&mut d);
    let t = token(&d);
    d.sweep(
        spot(&d, 1, TICKS / 2.),
        spot(&d, 8, TICKS / 2.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["kick.1"].row, Some(8));
    let t = token(&d);
    let from = at(&d, &format!("audio-{}", first.id));
    d.sweep(from, spot(&d, 1, TICKS / 2.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(data(&d).score["clips"][&first.id]["row"], 1);
    assert_eq!(data(&d).view.audio[0].track, first.track);
    let reference = d.prefix(BAR + 9600);
    d.tap(ruler(&d, 0.));
    d.space();
    playing(&mut d);
    d.pull(BAR as usize);
    compare(&d.pull(9600), &reference[BAR as usize..][..9600]);
    d.space();
}

#[test]
fn an_audio_clip_moves_copies_and_deletes_like_a_midi_clip() {
    let mut d = open();
    let file = d.dir.path().join("sound.wav");
    wav(&file, 24000, 0.125);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"audio","id":"target"}));
    settle(&mut d, &t);
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = at(&d, "audio-sound");
    d.sweep(from, from + vec2(bar, 54.), Modifiers::NONE);
    settle(&mut d, &t);
    let moved = data(&d).view.audio[0].clone();
    assert_eq!(
        (moved.track.as_str(), moved.start, moved.end),
        ("sound", BAR, BAR + 24000)
    );
    assert_eq!(data(&d).score["clips"]["sound"]["row"], 9);
    let t = token(&d);
    let from = at(&d, "audio-sound");
    d.sweep(from, from - vec2(0., 54.), Modifiers::SHIFT);
    settle(&mut d, &t);
    let copy = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.track == "sound" && a.id != "sound")
        .cloned()
        .unwrap();
    assert_eq!((copy.take.as_str(), copy.start), ("sound", BAR));
    let t = token(&d);
    d.right_click(at(&d, &format!("audio-{}", copy.id)));
    settle(&mut d, &t);
    assert_eq!(data(&d).view.audio.len(), 1);
    d.app.create_session(String::new(), None);
    d.frame(vec![]);
    d.tap_with(at(&d, "audio-sound"), Modifiers::COMMAND);
    assert_eq!(d.app.editor.focus, Focus::Audio("sound".into()));
    assert!(texts(&mut d).iter().any(|t| t == "Audio clip selected"));
}

#[test]
fn audio_moves_close_and_reopen() {
    let mut d = open();
    let path = d.dir.path().join("test.phlp");
    let file = d.dir.path().join("sound.wav");
    wav(&file, 48000, 0.125);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"audio","id":"target"}));
    settle(&mut d, &t);
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let before = pages::queue_edits(&mut d, 2, |d| {
        let from = at(d, "audio-sound");
        d.sweep(from, from + vec2(bar, 54.), Modifiers::NONE);
        assert_eq!(data(d).score["clips"]["sound"]["track"], "sound");
        assert_eq!(data(d).score["clips"]["sound"]["row"], 9);
        let first = at(d, "audio-sound");
        let end = first + vec2(bar, 0.);
        d.pause();
        d.motion(first);
        d.button(first, true);
        d.motion(end);
        assert!(d.close_and_release(end));
        assert!(d.app.closing);
        assert!(d.draw_frame(vec![], true));
        let before = at(d, "audio-sound");
        assert!(before.x > first.x);
        before
    });
    let expected = d.prefix(240000);
    assert!(d.draw_frame(vec![], true));
    assert!(d.app.dialog == Dialog::Unsaved(Next::Close));
    (0..3).for_each(|_| d.frame(vec![]));
    click(&mut d, "unsaved-save");
    d.wait(|a| !a.saving && !a.bridge.unsettled() && !a.dirty());
    let Desktop { app, dir } = d;
    drop(app);
    let app = Studio::start(
        &Context::default(),
        json!({"op":"open","path":path,"work_root":dir.path().join("Working")}),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|s| !s.opening() && s.song.is_some());
    front(&mut d);
    assert_eq!(at(&d, "audio-sound"), before);
    let moved = &data(&d).view.audio[0];
    assert_eq!((moved.track.as_str(), moved.start), ("sound", 2 * BAR));
    assert_eq!(data(&d).score["clips"]["sound"]["row"], 9);
    d.space();
    playing(&mut d);
    compare(&d.pull(240000), &expected);
}

#[test]
fn delayed_writes_keep_each_gesture_and_undo_in_order() {
    let mut d = open();
    click(&mut d, "picker-midi-kick.1");
    let old = token(&d);
    let lock = lock_writer(&d);
    let start = Instant::now();
    for bar in 0..4 {
        d.tap(spot(&d, 5, bar as f64 * TICKS + 100.));
    }
    assert_eq!(on_track(&d, 5), [0, 3840, 7680, 11520]);
    let beat = ruler(&d, 960.).x - ruler(&d, 0.).x;
    let from = spot(&d, 1, 7.5 * TICKS);
    d.sweep(from, from - vec2(beat, 0.), Modifiers::NONE);
    assert_eq!(data(&d).playlist.placements["kick.8"].tick, 25920);
    let from = spot(&d, 1, 7.5 * TICKS - 960.);
    d.sweep(from, from - vec2(beat, 0.), Modifiers::NONE);
    assert_eq!(data(&d).playlist.placements["kick.8"].tick, 24960);
    assert_eq!(old, token(&d));
    assert!(d.app.pending() && !d.app.editing_paused());
    eprintln!(
        "Four clicks and two moves while locked {:?}",
        start.elapsed()
    );
    d.key(Key::Z, Modifiers::COMMAND);
    d.key(Key::Z, Modifiers::COMMAND);
    d.key(Key::Y, Modifiers::COMMAND);
    d.space();
    assert!(d.app.playing());
    d.space();
    drop(lock);
    d.saved();
    assert_eq!(data(&d).playlist.placements["kick.8"].tick, 25920);
    assert_eq!(on_track(&d, 5), [0, 3840, 7680, 11520]);
    assert!(!d.app.playing());
    assert_eq!(d.pull(128), vec![[0.; 2]; 128]);
    assert_eq!(d.status()["token"], token(&d));
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM changes", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        9
    );
}

#[test]
fn rapid_taps_with_a_delayed_follower() {
    let mut d = open();
    click(&mut d, "picker-midi-kick.1");
    let resume = d.pause_control();
    let start = Instant::now();
    d.tap(spot(&d, 5, 100.));
    eprintln!(
        "First click {:?} status {}",
        start.elapsed(),
        d.app.display_status()
    );
    d.wait(|s| !s.bridge.unsettled());
    assert!(!d.app.editing_paused());
    assert!(d.app.pages.failed.is_empty());
    for bar in 1..4 {
        d.tap(spot(&d, 5, bar as f64 * TICKS + 100.));
    }
    let shown = on_track(&d, 5);
    resume.send(()).unwrap();
    d.saved();
    assert_eq!(shown, [0, 3840, 7680, 11520]);
    assert_eq!(on_track(&d, 5), shown);
}

#[test]
fn clicks_started_while_waiting_for_the_score_do_not_apply_after_refresh() {
    let mut d = open();
    let at = spot(&d, 5, 100.);
    let old = token(&d);
    d.pause();
    d.motion(at);
    d.app.reloading = true;
    d.button(at, true);
    d.app.refresh_projection();
    d.wait(|s| !s.reloading && !s.bridge.unsettled());
    d.button(at, false);
    d.saved();
    assert_eq!(old, token(&d));
    assert!(d.app.pages.history(true).is_none());
    assert!(on_track(&d, 5).is_empty());
}

#[test]
fn playing_and_stopped_edits_follow_the_verified_score() {
    let mut d = open();
    let original = d.reference();
    d.space();
    playing(&mut d);
    compare(&d.pull(128), &original[..128]);
    let lock = lock_writer(&d);
    d.sweep(
        spot(&d, 1, 2.5 * TICKS),
        spot(&d, 5, 2.5 * TICKS),
        Modifiers::SHIFT,
    );
    d.sweep(
        spot(&d, 1, 3.5 * TICKS),
        spot(&d, 5, 3.5 * TICKS),
        Modifiers::SHIFT,
    );
    assert!(d.app.playing());
    compare(&d.pull(128), &original[128..256]);
    drop(lock);
    d.saved();
    let revised = d.reference();
    assert_ne!(original, revised);
    assert_eq!(d.app.playing(), d.status()["playing"] == true);
    assert!(
        d.app.playing(),
        "A Playlist edit keeps the transport running"
    );
    compare(
        &d.pull(4 * BAR as usize - 256),
        &revised[256..4 * BAR as usize],
    );
    d.space();
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = spot(&d, 5, 3.5 * TICKS);
    d.sweep(from, from + vec2(bar, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [7680, 15360]);
    let moved = d.reference();
    assert_ne!(moved, revised);
    d.tap(ruler(&d, 0.));
    d.space();
    playing(&mut d);
    d.pull(3 * BAR as usize);
    compare(&d.pull(9600), &moved[3 * BAR as usize..][..9600]);
    d.space();
}

#[test]
fn space_plays_at_once_from_anywhere_like_a_daw() {
    let mut d = open();
    assert!(d.inspect(|s| s.prepared()));
    d.tap(ruler(&d, 6. * TICKS));
    d.space();
    assert!(!d.app.status.starts_with("Preparing"), "{}", d.app.status);
    playing(&mut d);
    compare(&d.pull(9600), &d.played(6 * BAR, 9600));
    d.space();
}

#[test]
fn film_the_playlist() {
    let mut d = open();
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("fl-playlist", 0).snap(&mut d, "");
    let from = spot(&d, 1, 6.5 * TICKS);
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    d.motion(from);
    d.button(from, true);
    d.motion(from + vec2(bar / 2., 40.));
    d.motion(from + vec2(bar, 2. * 54.));
    pages::motion::Film("fl-playlist-drag", 0).snap(&mut d, "");
    d.key(Key::Escape, Modifiers::NONE);
    d.button(from + vec2(bar, 2. * 54.), false);
}

#[test]
fn mute_slip_slice_zoom_and_playback_tools_work_like_fl_studio() {
    let mut d = open();
    let original = d.prefix(9600);
    let beat_px = ruler(&d, 960.).x - ruler(&d, 0.).x;
    for (key, name) in [
        (Key::T, "Mute"),
        (Key::S, "Slip"),
        (Key::C, "Slice"),
        (Key::Z, "Zoom"),
        (Key::Y, "Playback"),
        (Key::P, "Draw"),
    ] {
        d.key(key, Modifiers::NONE);
        assert_eq!(d.app.playlist_mode().0, name);
    }
    click(&mut d, "playlist-mute");
    assert_eq!(d.app.playlist_mode().0, "Mute");
    let t = token(&d);
    d.tap(spot(&d, 1, TICKS / 2.));
    settle(&mut d, &t);
    assert!(data(&d).playlist.placements["kick.1"].mute);
    let muted_ref = d.prefix(9600);
    assert_ne!(muted_ref, original);
    d.space();
    playing(&mut d);
    compare(&d.pull(9600), &muted_ref);
    d.space();
    let t = token(&d);
    d.tap(spot(&d, 1, TICKS / 2.));
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements["kick.1"].mute);
    let t = token(&d);
    d.sweep(
        spot(&d, 2, 1.5 * TICKS),
        spot(&d, 2, 3.5 * TICKS),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert!(
        data(&d).playlist.placements["snare.2"].mute
            && data(&d).playlist.placements["snare.3"].mute
            && data(&d).playlist.placements["snare.4"].mute
    );
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements["snare.2"].mute);

    d.key(Key::S, Modifiers::NONE);
    let t = token(&d);
    let mid = spot(&d, 2, TICKS / 2.);
    d.sweep(mid, mid - vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["snare.1"].offset, 960);
    let t = token(&d);
    d.sweep(mid, mid + vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["snare.1"].offset, 0);

    let file = d.dir.path().join("slip.wav");
    wav(&file, 48000, 0.25);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    let t = token(&d);
    let amid = spot(&d, 8, 960.);
    d.sweep(amid, amid - vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.audio[0].offset, 24000);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.audio[0].offset, 0);

    d.key(Key::C, Modifiers::NONE);
    let t = token(&d);
    d.sweep(
        spot(&d, 1, 1920.) - vec2(0., 20.),
        spot(&d, 2, 1920.) + vec2(0., 20.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["kick.1"].length, Some(1920));
    assert_eq!(data(&d).playlist.placements["snare.1"].length, Some(1920));
    assert!(data(&d)
        .playlist
        .placements
        .values()
        .any(|p| p.pattern != "kick.1" && p.track == "kick" && p.tick == 1920 && p.offset == 1920));
    assert!(data(&d)
        .playlist
        .placements
        .values()
        .any(|p| p.pattern != "snare.1"
            && p.track == "snare"
            && p.tick == 1920
            && p.offset == 1920));
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["kick.1"].length, None);

    let t = token(&d);
    d.right_sweep(
        spot(&d, 1, 960.) - vec2(0., 20.),
        spot(&d, 1, 960.) + vec2(0., 20.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    let trimmed = &data(&d).playlist.placements["kick.1"];
    assert_eq!((trimmed.tick, trimmed.offset), (960, 960));
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);

    let t = token(&d);
    d.sweep(
        spot(&d, 8, 960.) - vec2(0., 20.),
        spot(&d, 8, 960.) + vec2(0., 20.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(data(&d).view.audio.len(), 2);
    let left_a = data(&d).view.audio.iter().find(|a| a.start == 0).unwrap();
    let right_a = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.start == 24000)
        .unwrap();
    assert_eq!((left_a.end, left_a.offset), (24000, 0));
    assert_eq!((right_a.end, right_a.offset), (48000, 24000));

    d.key(Key::Z, Modifiers::NONE);
    let (z_before, _) = d.app.playlist_zoom();
    d.sweep(
        spot(&d, 1, TICKS) - vec2(0., 15.),
        spot(&d, 2, 2. * TICKS) + vec2(0., 15.),
        Modifiers::NONE,
    );
    let (z_after, scroll_after) = d.app.playlist_zoom();
    assert!(z_after > z_before * 2., "{z_before} -> {z_after}");
    assert!((scroll_after - TICKS).abs() < 200., "{scroll_after}");
    d.right_click(spot(&d, 1, 1.5 * TICKS));
    let (z_fit, scroll_fit) = d.app.playlist_zoom();
    assert!(z_fit < z_after && scroll_fit < 1., "{z_fit} {scroll_fit}");

    d.key(Key::Y, Modifiers::NONE);
    let p1 = spot(&d, 1, 2. * TICKS);
    let p2 = spot(&d, 1, 3. * TICKS);
    d.pause();
    d.motion(p1);
    d.button(p1, true);
    assert!(d.app.playing());
    assert_eq!(d.app.position, 2 * BAR);
    d.motion(p2);
    assert_eq!(d.app.position, 3 * BAR);
    d.button(p2, false);
    d.frame(vec![]);
    assert!(!d.app.playing());

    d.key(Key::P, Modifiers::NONE);
    d.pause();
    d.app.probes.modifiers = Modifiers::ALT;
    let aud = spot(&d, 1, TICKS);
    d.motion(aud);
    d.right(aud, true);
    assert!(d.app.playing());
    assert_eq!(d.app.position, BAR);
    d.right(aud, false);
    d.frame(vec![]);
    d.app.probes.modifiers = Modifiers::NONE;
    assert!(!d.app.playing());
}

#[test]
fn right_and_left_edge_clip_trimming_for_midi_and_audio_clips() {
    let mut d = open();
    let beat_px = ruler(&d, 960.).x - ruler(&d, 0.).x;
    let t = token(&d);
    let right_edge = spot(&d, 2, TICKS) - vec2(2., 0.);
    d.sweep(right_edge, right_edge - vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let p = &data(&d).playlist.placements["snare.1"];
    assert_eq!((p.tick, p.offset, p.length), (0, 0, Some(2880)));

    assert!(d.app.editor.allow_left_resize);
    let t = token(&d);
    let left_edge = spot(&d, 2, 0.) + vec2(2., 0.);
    d.sweep(left_edge, left_edge + vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let p = &data(&d).playlist.placements["snare.1"];
    assert_eq!((p.tick, p.offset, p.length), (960, 960, Some(1920)));

    let t = token(&d);
    let left_edge = spot(&d, 2, 960.) + vec2(2., 0.);
    d.sweep(left_edge, left_edge - vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let p = &data(&d).playlist.placements["snare.1"];
    assert_eq!((p.tick, p.offset, p.length), (0, 0, Some(2880)));

    let file = d.dir.path().join("trim.wav");
    wav(&file, 48000, 0.25);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    let t = token(&d);
    let a_right = spot(&d, 8, 1920.) - vec2(2., 0.);
    d.sweep(a_right, a_right - vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(
        (data(&d).view.audio[0].start, data(&d).view.audio[0].end),
        (0, 24000)
    );
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    let t = token(&d);
    let a_left = spot(&d, 8, 0.) + vec2(2., 0.);
    d.sweep(a_left, a_left + vec2(beat_px, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let a = &data(&d).view.audio[0];
    assert_eq!((a.start, a.end, a.offset), (24000, 48000, 24000));
}

#[test]
fn merging_across_instruments_preserves_separate_parts_and_matching_cables() {
    let mut d = open();
    let before = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["playlist","patterns","kick.1","outputs"],"value":{"backing":0.25}},
        {"path":["playlist","patterns","kick.1","pre_outputs"],"value":["backing"]}
    ]}));
    settle(&mut d, &before);
    let original = data(&d).playlist.clone();
    d.key(Key::E, Modifiers::NONE);
    d.tap(spot(&d, 1, TICKS / 2.));
    d.tap_with(spot(&d, 2, TICKS / 2.), Modifiers::SHIFT);
    let before = token(&d);
    d.key(Key::J, Modifiers::COMMAND);
    assert!(d.app.status.contains("outputs"));
    assert_eq!(d.app.playlist_picked(), ["kick.1", "snare.1"]);
    assert_eq!(token(&d), before);
    assert_eq!(data(&d).playlist, original);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["playlist","patterns","snare.1","outputs"],"value":{"backing":0.25}},
        {"path":["playlist","patterns","snare.1","pre_outputs"],"value":["backing"]}
    ]}));
    settle(&mut d, &before);
    let before = token(&d);
    let matched = data(&d).playlist.clone();
    d.key(Key::J, Modifiers::COMMAND);
    settle(&mut d, &before);
    let selection = d.app.playlist_picked();
    assert_eq!(selection.len(), 1);
    let list = &data(&d).playlist;
    let place = &list.placements[&selection[0]];
    assert_eq!(place.track, "kick");
    let merged = &list.patterns[&place.pattern];
    assert_eq!(merged.events.len(), matched.patterns["kick.1"].events.len());
    assert_eq!(
        merged.parts["snare"].len(),
        matched.patterns["snare.1"].events.len()
    );
    assert_eq!(merged.outputs, matched.patterns["kick.1"].outputs);
    assert_eq!(merged.pre_outputs, matched.patterns["kick.1"].pre_outputs);
    undo(&mut d);
    assert_eq!(data(&d).playlist, matched);
}

#[test]
fn pasting_midi_preserves_the_pattern_and_cables_but_clears_its_graph_position() {
    let mut d = open();
    let before = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["playlist","patterns","kick.1","name"],"value":"Low beat"},
        {"path":["playlist","patterns","kick.1","color"],"value":"#f7953c"},
        {"path":["playlist","patterns","kick.1","parts"],"value":{
            "pad":{"tap":{"tick":120,"duration":240,"pitch":66,"velocity":100}}
        }},
        {"path":["playlist","patterns","kick.1","outputs"],"value":{"backing":0.25}},
        {"path":["playlist","patterns","kick.1","pre_outputs"],"value":["backing"]},
        {"path":["playlist","patterns","kick.1","graph_position"],"value":[23.,47.]}
    ]}));
    settle(&mut d, &before);
    let original = data(&d).playlist.clone();
    d.key(Key::E, Modifiers::NONE);
    d.tap(spot(&d, 1, TICKS / 2.));
    d.key(Key::C, Modifiers::COMMAND);
    d.tap(ruler(&d, 9. * TICKS));
    let before = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &before);
    let list = &data(&d).playlist;
    let pasted = list
        .placements
        .values()
        .find(|c| c.tick == 9 * 3840)
        .unwrap();
    assert_eq!(pasted.track, "kick");
    assert_ne!(pasted.pattern, "kick.1");
    let mut expected = original.patterns["kick.1"].clone();
    assert_eq!(expected.graph_position.take(), Some([23., 47.]));
    assert_eq!(list.patterns[&pasted.pattern], expected);
    undo(&mut d);
    assert_eq!(data(&d).playlist, original);
}

#[test]
fn groups_merge_duplicate_clipboard_selection_and_space_operations() {
    let mut d = open();
    d.key(Key::E, Modifiers::NONE);
    d.tap(spot(&d, 1, TICKS / 2.));
    d.tap_with(spot(&d, 2, TICKS / 2.), Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked(), ["kick.1", "snare.1"]);
    let t = token(&d);
    d.key(Key::G, Modifiers::SHIFT);
    settle(&mut d, &t);
    let g1 = data(&d).playlist.placements["kick.1"].group.clone();
    let g2 = data(&d).playlist.placements["snare.1"].group.clone();
    assert!(g1.is_some() && g1 == g2);
    assert!(d.app.playlist_groups_enabled());
    d.key(Key::Escape, Modifiers::NONE);
    assert!(d.app.playlist_picked().is_empty());
    d.tap(spot(&d, 1, TICKS / 2.));
    assert_eq!(d.app.playlist_picked(), ["kick.1", "snare.1"]);
    d.key(Key::G, Modifiers::SHIFT | Modifiers::ALT);
    assert!(!d.app.playlist_groups_enabled());
    d.tap(spot(&d, 1, TICKS / 2.));
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    d.key(Key::G, Modifiers::SHIFT | Modifiers::ALT);
    assert!(d.app.playlist_groups_enabled());
    let t = token(&d);
    d.key(Key::G, Modifiers::ALT);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["kick.1"].group, None);
    assert_eq!(data(&d).playlist.placements["snare.1"].group, None);

    d.tap(spot(&d, 1, TICKS / 2.));
    d.key(Key::C, Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    d.key(Key::I, Modifiers::SHIFT);
    assert_eq!(d.app.playlist_picked().len(), 31);
    d.key(Key::A, Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked().len(), 32);
    d.key(Key::Escape, Modifiers::NONE);
    assert!(d.app.playlist_picked().is_empty());

    d.tap(spot(&d, 1, 0.5 * TICKS));
    d.tap_with(spot(&d, 1, 1.5 * TICKS), Modifiers::SHIFT);
    let t = token(&d);
    d.key(Key::J, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    assert!(!data(&d).playlist.placements.contains_key("kick.2"));
    assert_eq!(on_track(&d, 1).len(), 7);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 1).len(), 8);

    d.tap(spot(&d, 1, 7.5 * TICKS));
    let t = token(&d);
    d.key(Key::B, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 1).len(), 9);
    assert_eq!(on_track(&d, 1).last().copied().unwrap(), 8 * 3840);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 1).len(), 8);

    d.tap(spot(&d, 2, 7.5 * TICKS));
    let t = token(&d);
    d.key(Key::X, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 2).len(), 7);
    d.tap(ruler(&d, 8. * TICKS));
    let t = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 2).last().copied().unwrap(), 8 * 3840);
    d.key(Key::C, Modifiers::COMMAND);
    d.tap(ruler(&d, 9. * TICKS));
    let t = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 2).last().copied().unwrap(), 9 * 3840);

    for _ in 0..3 {
        let t = token(&d);
        d.key(Key::Z, Modifiers::COMMAND);
        settle(&mut d, &t);
    }

    d.sweep(ruler(&d, TICKS), ruler(&d, 2. * TICKS), Modifiers::COMMAND);
    assert_eq!(d.app.range, Some([BAR, 2 * BAR]));
    let t = token(&d);
    d.key(Key::Insert, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(!on_track(&d, 1).contains(&3840));
    assert_eq!(data(&d).playlist.markers["Turn"], 19200);
    let t = token(&d);
    d.key(Key::Delete, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(on_track(&d, 1).contains(&3840));
    assert_eq!(data(&d).playlist.markers["Turn"], 15360);
}

#[test]
fn audio_clip_properties_and_quick_reverse_pitch_shortcuts() {
    let mut d = open();
    let file = d.dir.path().join("prop.wav");
    let ramp: Vec<[f32; 2]> = (0..48000)
        .map(|i| {
            let v = (i as f32 / 48000.) * 0.4;
            [v, v]
        })
        .collect();
    std::fs::write(&file, philoop::listen::wav(48000, &ramp, false).unwrap()).unwrap();
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);

    d.tap_with(at(&d, "audio-prop"), Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked(), ["prop"]);
    let t = token(&d);
    d.key(Key::Num9, Modifiers::NONE);
    settle(&mut d, &t);
    let a = &data(&d).view.audio[0];
    assert!(a.reverse && (a.speed + 1.0).abs() < 1e-9 && a.offset == 47999);
    let t = token(&d);
    d.key(Key::Num9, Modifiers::NONE);
    settle(&mut d, &t);
    let a = &data(&d).view.audio[0];
    assert!(!a.reverse && (a.speed - 1.0).abs() < 1e-9 && a.offset == 0);
    let t = token(&d);
    d.key(Key::Num8, Modifiers::NONE);
    settle(&mut d, &t);
    assert!((data(&d).view.audio[0].speed - 2.0_f64.powf(1.0 / 12.0)).abs() < 1e-9);
    let t = token(&d);
    d.key(Key::Num7, Modifiers::NONE);
    settle(&mut d, &t);
    assert!((data(&d).view.audio[0].speed - 1.0).abs() < 1e-9);

    d.pause();
    let pos = at(&d, "audio-prop");
    d.motion(pos);
    for pressed in [true, false, true, false] {
        d.button(pos, pressed);
    }
    d.frame(vec![]);
    d.frame(vec![]);
    let win = Win::AudioClip(data(&d).view.audio[0].track.clone());
    assert!(d.app.editor.windows.is_visible(&win));
    d.app.close_window(win);
    front(&mut d);
    click(&mut d, "clip-menu-prop");
    click(&mut d, "clip-menu-properties");
    d.frame(vec![]);
    assert!(d.app.playlist_props_open());
    d.app.playlist_set_audio_props(-6.0, 50.0, 2, 0);
    click(&mut d, "clip-props-reverse");
    let t = token(&d);
    click(&mut d, "clip-props-ok");
    settle(&mut d, &t);
    assert!(!d.app.playlist_props_open());
    let a = &data(&d).view.audio[0];
    assert!(
        (a.gain - 10.0_f64.powf(-6.0 / 20.0)).abs() < 1e-5,
        "{}",
        a.gain
    );
    assert!((a.pan - 0.5).abs() < 1e-6, "{}", a.pan);
    assert!(a.reverse && a.offset == 47999);
    let expected_speed = -2.0_f64.powf(2.0 / 12.0);
    assert!(
        (a.speed - expected_speed).abs() < 1e-6,
        "{} vs {expected_speed}",
        a.speed
    );
}

#[test]
fn drop_native_rate_audio_on_playlist_and_edit_it() {
    let mut d = open();
    let pack = d.dir.path().join("Bright Pop Key (@pack).wav");
    {
        let mut w = hound::WavWriter::create(
            &pack,
            hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..22_050usize {
            let s = ((2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44_100.0).sin() * 12_000.0)
                as i16;
            w.write_sample(s).unwrap();
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
    }
    let t = token(&d);
    d.files(Some(spot(&d, 8, TICKS)), std::slice::from_ref(&pack), true);
    settle(&mut d, &t);
    assert!(d.app.pages.failed.is_empty(), "{}", d.app.pages.failed);
    assert!(d.app.unconfirmed.is_empty());
    let clip = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.start == BAR)
        .cloned()
        .unwrap();
    assert_eq!((clip.start, clip.end), (BAR, BAR + 24_000));
    assert_eq!((clip.source_frames, clip.source_rate), (22_050, 44_100));

    let reference = d.prefix(BAR + 9600);
    d.tap(ruler(&d, 0.));
    d.space();
    playing(&mut d);
    d.pull(BAR as usize);
    compare(&d.pull(9600), &reference[BAR as usize..][..9600]);
    d.space();

    d.frame(vec![]);
    d.tap_with(at(&d, &format!("audio-{}", clip.id)), Modifiers::COMMAND);
    let t = token(&d);
    d.key(Key::Num9, Modifiers::NONE);
    settle(&mut d, &t);
    let rev = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.id == clip.id)
        .cloned()
        .unwrap();
    assert!(rev.reverse && rev.offset == 22_049, "offset={}", rev.offset);
}

fn light_and_solo_ring(d: &mut Desktop, probe: &str) -> (bool, bool) {
    let pos = at(d, probe);
    let halo = crate::controls::GREEN.gamma_multiply(0.16);
    let mut lit = false;
    let mut ring = false;
    let mut visit = |shape: &Shape| {
        if let Shape::Circle(c) = shape {
            if c.center.distance(pos) < 1.5 {
                lit |= c.fill == halo;
                ring |= c.stroke.color == crate::controls::ORANGE;
            }
        }
    };
    for clipped in &d.frame_output(vec![], false).shapes {
        if let Shape::Vec(items) = &clipped.shape {
            for item in items {
                visit(item);
            }
        } else {
            visit(&clipped.shape);
        }
    }
    (lit, ring)
}

#[test]
fn stale_clip_menu_rename_and_props_clear_when_target_disappears() {
    let mut d = open();
    click(&mut d, "clip-menu-kick.1");
    click(&mut d, "clip-menu-rename");
    d.frame(vec![]);
    assert!(d.app.playlist_typing().is_some());
    let t = token(&d);
    d.app.edit(json!({"op":"delete_clip","clip":"kick.1"}));
    settle(&mut d, &t);
    d.frame(vec![]);
    assert!(
        d.app.playlist_typing().is_none(),
        "inline clip rename must close when its clip is deleted"
    );
    assert!(d.app.unconfirmed.is_empty());
    assert!(d.app.pages.failed.is_empty());

    d.key(Key::E, Modifiers::NONE);
    d.right_click(spot(&d, 1, 1.5 * TICKS));
    d.frame(vec![]);
    assert!(texts(&mut d).iter().any(|t| t == "Edit MIDI clip"));
    let t = token(&d);
    d.app.edit(json!({"op":"delete_clip","clip":"kick.2"}));
    settle(&mut d, &t);
    d.frame(vec![]);
    assert!(
        !texts(&mut d).iter().any(|t| t == "Edit MIDI clip"),
        "Select-tool clip context menu must close when its clip is deleted"
    );

    let file = d.dir.path().join("gone.wav");
    wav(&file, 24000, 0.25);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    click(&mut d, "clip-menu-gone");
    click(&mut d, "clip-menu-properties");
    d.frame(vec![]);
    assert!(d.app.playlist_props_open());
    let t = token(&d);
    d.app.edit(json!({"op":"undo"}));
    settle(&mut d, &t);
    d.frame(vec![]);
    assert!(
        !d.app.playlist_props_open(),
        "audio Clip properties modal must close when its clip disappears"
    );
    assert!(d.app.unconfirmed.is_empty());
    assert!(d.app.pages.failed.is_empty());
}

#[test]
fn clipboard_paste_survives_deleted_track_and_clears_across_songs() {
    let mut d = open();
    d.key(Key::E, Modifiers::NONE);
    d.tap(spot(&d, 1, 0.5 * TICKS));
    d.tap_with(spot(&d, 2, 0.5 * TICKS), Modifiers::SHIFT);
    d.key(Key::C, Modifiers::COMMAND);
    let t = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"snare"}));
    settle(&mut d, &t);
    d.app.select_track("pad");
    d.frame(vec![]);
    d.tap(ruler(&d, 8. * TICKS));
    let t = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(d.app.unconfirmed.is_empty());
    assert!(d.app.pages.failed.is_empty());
    assert!(
        data(&d)
            .view
            .clips
            .iter()
            .any(|c| c.track == "kick" && c.tick == 8 * 3840),
        "surviving track's clip should paste cleanly"
    );
    assert!(
        data(&d)
            .view
            .clips
            .iter()
            .any(|c| c.track == "pad" && c.tick == 8 * 3840),
        "deleted track's copied clip should fall back to selected instrument track"
    );

    let file = d.dir.path().join("clip1.wav");
    wav(&file, 24000, 0.25);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    d.tap(at(&d, "audio-clip1"));
    d.key(Key::C, Modifiers::COMMAND);
    assert!(!d.app.editor.clipboard.audio_clips.is_empty());

    let ws1 = d.workspace();
    d.save_song();
    let song2 = d.dir.path().join("second.phlp");
    let mut desk = philoop::Desk::default();
    desk.request(&json!({"op":"new","path":song2,"playlist":true}), false)
        .unwrap();
    d.app.send(json!({"op":"open","path":song2}));
    d.wait(|s| !s.opening() && s.song.as_ref().is_some_and(|g| g.workspace != ws1) && !s.reloading);
    front(&mut d);
    let file2 = d.dir.path().join("clip2.wav");
    wav(&file2, 24000, 0.2);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file2,"start":0}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app.status.clear();
    d.key(Key::V, Modifiers::COMMAND);
    for _ in 0..8 {
        d.frame(vec![]);
    }
    assert_eq!(
        token(&d),
        t,
        "stale audio clipboard from song 1 must not paste in song 2"
    );
    assert!(
        d.app.editor.clipboard.audio_clips.is_empty() && d.app.editor.clipboard.clips.is_empty(),
        "Playlist clipboard must clear on song switch"
    );
    assert!(
        d.app.status.is_empty(),
        "unexpected paste error across songs: {}",
        d.app.status
    );
}
