mod automation_clips;
mod chooser;
mod rows;

use super::mixer::envelopes as visible_automation;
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

fn front(d: &mut Desktop) {
    d.app.show_pane(crate::editor::Pane::Playlist);
    d.app.editor.bottom.height = Some(165.);
    for _ in 0..3 {
        d.frame(vec![]);
    }
}

fn spot(d: &Desktop, track: u16, tick: f64) -> Pos2 {
    d.app.playlist_spot(track, tick)
}
fn ruler(d: &Desktop, tick: f64) -> Pos2 {
    d.app.playlist_ruler_spot(tick)
}

trait Hand {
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
    let track = &data(d).view.playlist_order[usize::from(row - 1)];
    data(d)
        .view
        .clips
        .iter()
        .filter(|c| c.track == *track)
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
    data(d)
        .view
        .clips
        .iter()
        .find(|c| c.id == clip)
        .unwrap()
        .notes
}

fn remove_note(d: &mut Desktop, clip: &str) {
    let old = token(d);
    d.app
        .edit(json!({"op":"notes","clip":clip,"remove":["kick-0"]}));
    settle(d, &old);
    assert_eq!(notes(d, clip), 2);
}

fn automation_spot(d: &Desktop, tick: f64, offset: f32) -> Pos2 {
    pos2(ruler(d, tick).x, at(d, "automation-grid").y + offset)
}

fn automation_grid(d: &mut Desktop, track: &str, parameter: &str) -> Pos2 {
    d.app.pages.probes.clear();
    d.frame(vec![]);
    let grid = at(d, &format!("automation-grid-{track}-{parameter}"));
    assert_eq!(at(d, "automation-grid"), grid);
    grid
}

fn open_lane(d: &mut Desktop, track: &str, parameter: &str) -> Pos2 {
    d.app.open_automation(track.into(), parameter.into());
    automation_grid(d, track, parameter)
}

#[test]
fn automation_rows_appear_next_to_their_source_without_a_separate_section() {
    let mut d = open();
    d.app.select_track("kick");
    let before = token(&d);
    let clips = data(&d).playlist.placements.clone();
    let kick_y = spot(&d, 1, 0.).y;
    let snare_y = spot(&d, 2, 0.).y;
    let height = snare_y - kick_y;
    visible_automation(&mut d, &[]);
    assert_eq!(spot(&d, 1, 0.).y, kick_y);
    assert_eq!(spot(&d, 2, 0.).y, snare_y);
    assert!(!d.app.pages.probes.contains_key("automation-section"));
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("empty-automation", 0).snap(&mut d, "");
    let kick = open_lane(&mut d, "kick", "gain");
    assert!(!d.app.pages.probes.contains_key("automation-section"));
    assert_eq!(spot(&d, 1, 0.).y, kick_y);
    assert_eq!(spot(&d, 2, 0.).y, kick.y);
    assert_eq!(spot(&d, 3, 0.).y, snare_y + height);
    let snare = open_lane(&mut d, "snare", "pan");
    visible_automation(&mut d, &["kick-gain", "snare-pan"]);
    assert!(snare.y > kick.y);
    assert_eq!(open_lane(&mut d, "kick", "gain"), kick);
    assert_eq!(at(&d, "automation-grid-snare-pan"), snare);
    let pan = open_lane(&mut d, "kick", "pan");
    visible_automation(&mut d, &["kick-gain", "kick-pan", "snare-pan"]);
    let gain = at(&d, "automation-grid-kick-gain");
    let last_lane = at(&d, "automation-grid-snare-pan");
    assert_eq!(pan.y - gain.y, height);
    assert_eq!(last_lane.y - pan.y, 2. * height);
    assert_eq!(
        at(&d, "track-snare").y - at(&d, "track-kick").y,
        3. * height
    );
    click(&mut d, "automation-remove-kick-pan");
    visible_automation(&mut d, &["kick-gain", "snare-pan"]);
    assert_eq!(
        at(&d, "automation-grid-snare-pan").y - at(&d, "automation-grid-kick-gain").y,
        2. * height
    );
    click(&mut d, "automation-remove-kick-gain");
    visible_automation(&mut d, &["snare-pan"]);
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &[]);
    assert_eq!(spot(&d, 2, 0.).y, snare_y);
    assert_eq!(token(&d), before);
    assert!(data(&d).playlist.automation.is_empty());
    assert_eq!(data(&d).playlist.placements, clips);
}

#[test]
fn automation_tracks_work_without_toolbar_buttons_and_recording_is_explicit() {
    let mut d = open();
    open_lane(&mut d, "kick", "pan");
    for key in ["automation", "automation-write", "automation-draw"] {
        assert!(!d.app.pages.probes.contains_key(key));
    }
    let armed = |d: &mut Desktop| texts(d).iter().any(|s| s == "Automation recording armed");
    assert!(!armed(&mut d));
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &[]);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    visible_automation(&mut d, &["kick-pan"]);
    assert!(d.app.automation_armed() && armed(&mut d));
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(!d.app.automation_armed() && !armed(&mut d));
    visible_automation(&mut d, &["kick-pan"]);
}

#[test]
fn automation_row_scrolls_with_the_playlist_and_zooms_with_the_ruler() {
    let mut d = open();
    d.app.editor.bottom.height = Some(440.);
    d.app.select_track("keys");
    let before = token(&d);
    let grid = open_lane(&mut d, "keys", "gain");
    let row = spot(&d, 4, 0.);
    let thumb = at(&d, "playlist-vthumb");
    d.sweep(thumb, thumb + vec2(0., 10.), Modifiers::NONE);
    let scrolled = at(&d, "automation-grid-keys-gain");
    let delta = spot(&d, 4, 0.).y - row.y;
    assert!(delta < 0.);
    assert!((scrolled.y - grid.y - delta).abs() < 0.01);
    let anchor = pos2(ruler(&d, 2. * TICKS).x, scrolled.y);
    let (zoom, _) = d.app.playlist_zoom();
    d.motion(anchor);
    d.frame(vec![Input::Zoom(2.)]);
    d.frame(vec![]);
    assert_eq!(d.app.playlist_zoom().0, 2. * zoom);
    assert!((ruler(&d, 2. * TICKS).x - anchor.x).abs() < 0.01);
    assert_eq!(token(&d), before);
    d.tap(anchor);
    settle(&mut d, &before);
    let points = &data(&d).playlist.automation["keys"]["gain"].points;
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].0, 2 * TICKS as u64);
}

#[test]
fn automation_reveals_distant_rows_without_duplicating_them() {
    let mut d = open_with_send();
    d.app.editor.bottom.height = Some(440.);
    d.frame(vec![]);
    let initial = spot(&d, 1, 0.);
    let height = spot(&d, 2, 0.).y - initial.y;
    let before = token(&d);
    for source in data(&d).view.playlist_order.clone() {
        open_lane(&mut d, &source, "gain");
    }
    let room = open_lane(&mut d, "room", "pan");
    let master = open_lane(&mut d, "backing", "gain");
    assert!(at(&d, "automation-grid-room-pan").y < master.y);
    assert!(!d.app.pages.probes.contains_key("automation-grid-kick-gain"));
    let first = open_lane(&mut d, "kick", "gain");
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("automation-grid-backing-gain"));
    assert!(first.y < room.y);
    let thumb = at(&d, "playlist-vthumb");
    d.sweep(thumb, thumb + vec2(0., 10.), Modifiers::NONE);
    let ruler_point = ruler(&d, TICKS);
    let clipped = at(&d, "automation-grid-kick-gain");
    assert!((clipped.y - ruler_point.y).abs() < height / 2.);
    d.tap(ruler_point);
    assert_eq!(d.app.position, BAR);
    assert!(data(&d).playlist.automation.is_empty());
    assert_eq!(open_lane(&mut d, "backing", "gain"), master);
    assert_eq!(at(&d, "automation-grid-room-pan").y + height, master.y);
    d.key(Key::A, Modifiers::NONE);
    assert_eq!(spot(&d, 1, 0.), initial);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_keeps_clip_editing_and_keyboard_focus_on_the_same_and_other_tracks() {
    let mut d = open();
    open_lane(&mut d, "kick", "gain");
    open_lane(&mut d, "kick", "pan");
    let before = token(&d);
    d.tap(automation_spot(&d, TICKS, 8.));
    settle(&mut d, &before);
    let before = token(&d);
    let gain = at(&d, "automation-grid-kick-gain");
    d.tap(pos2(ruler(&d, 2. * TICKS).x, gain.y));
    settle(&mut d, &before);
    automation_grid(&mut d, "kick", "gain");
    let automation = data(&d).playlist.automation.clone();
    assert_eq!(automation["kick"]["pan"].points[0].0, TICKS as u64);
    assert_eq!(automation["kick"]["gain"].points[0].0, 2 * TICKS as u64);
    d.tap(spot(&d, 1, TICKS / 2.));
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    let before = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &before);
    assert!(!data(&d).playlist.placements.contains_key("kick.1"));
    assert_eq!(data(&d).playlist.automation, automation);
    undo(&mut d);
    assert!(data(&d).playlist.placements.contains_key("kick.1"));
    let before = token(&d);
    d.tap(spot(&d, 7, 1000.));
    settle(&mut d, &before);
    assert_eq!(on_track(&d, 7), [960]);
    d.tap(spot(&d, 7, 2200.));
    let saved = token(&d);
    d.key(Key::Delete, Modifiers::NONE);
    settle(&mut d, &saved);
    assert!(on_track(&d, 7).is_empty());
    assert_eq!(data(&d).playlist.automation, automation);
    undo(&mut d);
    assert_eq!(on_track(&d, 7), [960]);
    assert_eq!(data(&d).playlist.automation, automation);
}

#[test]
fn automation_bends_straightens_and_paints_without_moving_clips() {
    let mut d = open();
    let clips = data(&d).playlist.placements.clone();
    let t = token(&d);
    d.app.edit(json!({"op":"automation","track":"kick","parameter":"pan","lane":{"points":[[0,-0.9],[7680,0.9],[15360,0.0]]}}));
    settle(&mut d, &t);
    d.app.select_track("kick");
    open_lane(&mut d, "kick", "pan");
    let top = at(&d, "automation-plot-top").y;
    let bottom = at(&d, "automation-plot-bottom").y;
    let mid = pos2(ruler(&d, TICKS).x, (top + bottom) * 0.5);
    let before = token(&d);
    d.sweep(mid, mid - vec2(0., 16.), Modifiers::ALT);
    settle(&mut d, &before);
    let lane = &data(&d).playlist.automation["kick"]["pan"];
    assert!(lane.bends[&0] > 0.);
    let value = lane.value(TICKS as u64).unwrap();
    assert!(value > 0.);
    assert_eq!(lane.points.len(), 3);
    let before = token(&d);
    d.app.probes.modifiers = Modifiers::ALT;
    double(&mut d, mid - vec2(0., value as f32 * (bottom - top) * 0.5));
    d.app.probes.modifiers = Modifiers::NONE;
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kick"]["pan"].bends.is_empty());
    d.key(Key::B, Modifiers::NONE);
    assert_eq!(d.app.playlist_mode().0, "Paint");
    let before = token(&d);
    d.sweep(mid - vec2(0., 14.), mid + vec2(96., 17.), Modifiers::NONE);
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kick"]["pan"].points.len() > 5);
    d.key(Key::P, Modifiers::NONE);
    assert_eq!(d.app.playlist_mode().0, "Draw");
    assert_eq!(data(&d).playlist.placements, clips);
    undo(&mut d);
    assert_eq!(data(&d).playlist.automation["kick"]["pan"].points.len(), 3);
}

#[test]
fn automation_toggles_all_saved_lanes_and_reveals_one_without_hiding_the_rest() {
    let mut d = open();
    let initial = d.app.playlist_picked();
    for (track, parameter, points, bends) in [
        (
            "kick",
            "gain",
            json!([
                [0, 0.15],
                [3840, 1.],
                [14400, 1.],
                [15360, 0.25],
                [23040, 1.25],
                [30720, 1.]
            ]),
            json!({"0":0.48,"15360":-0.6}),
        ),
        (
            "kick",
            "pan",
            json!([
                [0, 0.],
                [7680, -0.7],
                [15360, 0.65],
                [23040, -0.6],
                [30720, 0.]
            ]),
            json!({"0":-0.4,"7680":0.5,"15360":-0.6}),
        ),
        (
            "keys",
            "gain",
            json!([
                [0, 0.8],
                [11520, 0.8],
                [15360, 0.2],
                [19200, 0.85],
                [26880, 0.85],
                [30720, 0.]
            ]),
            json!({"11520":-0.45,"15360":0.7}),
        ),
    ] {
        let old = token(&d);
        assert!(d.app.edit(json!({"op":"automation","track":track,"parameter":parameter,"lane":{"points":points,"bends":bends}})));
        settle(&mut d, &old);
    }
    d.app.select_track("kick");
    let before = token(&d);
    let envelopes = data(&d).playlist.automation.clone();
    let all = ["keys-gain", "kick-gain", "kick-pan"];
    visible_automation(&mut d, &all);
    let keys = at(&d, "automation-grid-keys-gain");
    let gain = at(&d, "automation-grid-kick-gain");
    let pan = at(&d, "automation-grid-kick-pan");
    assert!(at(&d, "track-kick").y < gain.y && gain.y < pan.y && pan.y < at(&d, "track-snare").y);
    assert!(at(&d, "track-keys").y < keys.y && keys.y < at(&d, "track-pad").y);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("automation-tracks", 0).snap(&mut d, "");
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &[]);
    assert!(!d.app.pages.probes.contains_key("automation-section"));
    assert_eq!(open_lane(&mut d, "kick", "pan"), pan);
    visible_automation(&mut d, &all);
    assert_eq!(at(&d, "automation-grid-kick-gain"), gain);
    assert_eq!(at(&d, "automation-grid-keys-gain"), keys);
    pages::menu(&mut d, "VIEW", "view-automation");
    visible_automation(&mut d, &[]);
    pages::menu(&mut d, "VIEW", "view-automation");
    visible_automation(&mut d, &all);
    assert_eq!(d.app.playlist_picked(), initial);
    assert_eq!(data(&d).playlist.automation, envelopes);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_lists_mixer_bus_and_source_lanes_even_when_nested_and_folded() {
    let mut d = nested_drums();
    let height = spot(&d, 2, 0.).y - spot(&d, 1, 0.).y;
    for (track, parameter, points) in [
        (
            "kit",
            "gain",
            json!([[0, 0.5], [7680, 1.], [23040, 1.], [30720, 0.]]),
        ),
        (
            "kick",
            "gain",
            json!([[0, 1.], [11520, 0.8], [15360, 0.2], [19200, 1.]]),
        ),
        (
            "kick",
            "pan",
            json!([[0, 0.], [7680, -0.7], [15360, 0.7], [23040, 0.]]),
        ),
    ] {
        let old = token(&d);
        assert!(d.app.edit(json!({
            "op":"automation", "track":track, "parameter":parameter, "lane":{"points":points}
        })));
        settle(&mut d, &old);
    }
    d.app.select_track("kick");
    let before = token(&d);
    let all = ["kit-gain", "kick-gain", "kick-pan"];
    visible_automation(&mut d, &all);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("automation-bus", 0).snap(&mut d, "");
    let labels = texts(&mut d);
    let kit = data(&d).view.tracks.iter().find(|t| t.id == "kit").unwrap();
    assert!(labels.contains(&kit.name));
    assert!(!d.app.pages.probes.contains_key("track-kit"));
    assert!(!d.app.pages.probes.contains_key("track-drums"));
    let gain = at(&d, "automation-grid-kick-gain");
    let pan = at(&d, "automation-grid-kick-pan");
    let bus = at(&d, "automation-grid-kit-gain");
    assert!(at(&d, "track-kick").y < gain.y && pan.y < at(&d, "track-snare").y);
    assert_eq!(pan.y - gain.y, height);
    assert!(bus.y > at(&d, "track-pluck").y);
    assert_eq!(
        at(&d, "automation-owner-kit-gain").x,
        at(&d, "automation-owner-kick-gain").x
    );
    d.app.editor.bottom.collapsed = true;
    click(&mut d, "automation-owner-kit-gain");
    assert_eq!(d.app.editor.track, "kit");
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::Mixer));
    assert!(!d.app.editor.bottom.collapsed);
    assert_eq!(token(&d), before);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    visible_automation(&mut d, &all);
    assert_eq!(at(&d, "automation-grid-kick-pan"), pan);
    assert_eq!(at(&d, "automation-grid-kit-gain"), bus);
    click(&mut d, "automation-owner-kick-pan");
    assert_eq!(d.app.editor.track, "kick");
    let before = token(&d);
    click(&mut d, "automation-bypass-kit-gain");
    settle(&mut d, &before);
    assert!(data(&d).playlist.automation["kit"]["gain"].bypass);
    assert!(!data(&d).playlist.automation["kick"]["gain"].bypass);
    undo(&mut d);
    assert!(!data(&d).playlist.automation["kit"]["gain"].bypass);
}

#[test]
fn automation_tracks_shared_edits_and_undo_while_the_playlist_stays_open() {
    let mut d = open();
    let original = spot(&d, 2, 0.);
    let snare = at(&d, "track-snare");
    let height = original.y - spot(&d, 1, 0.).y;
    let before = token(&d);
    assert!(d.app.edit(json!({
        "op":"automation", "track":"kick", "parameter":"pan",
        "lane":{"points":[[0,-1.],[3840,1.]]}
    })));
    settle(&mut d, &before);
    visible_automation(&mut d, &["kick-pan"]);
    assert_eq!(at(&d, "track-snare").y, snare.y + height);
    assert_eq!(at(&d, "automation-grid-kick-pan").y, original.y);
    undo(&mut d);
    visible_automation(&mut d, &[]);
    assert_eq!(at(&d, "track-snare"), snare);
    assert!(!d.app.pages.probes.contains_key("automation-section"));
    assert!(data(&d).playlist.automation.is_empty());
}

#[test]
fn automation_draws_on_the_playlist_grid_and_commits_one_undoable_point_per_drag() {
    let mut d = open();
    d.app.select_track("kick");
    open_lane(&mut d, "kick", "gain");
    let old = token(&d);
    let initial = automation_spot(&d, TICKS, 12.);
    d.tap(initial + vec2(2., 0.));
    settle(&mut d, &old);
    let first = data(&d).playlist.automation["kick"]["gain"].clone();
    assert_eq!(first.points.len(), 1);
    assert_eq!(first.points[0].0, TICKS as u64);
    let old = token(&d);
    let end = automation_spot(&d, TICKS * 2., -12.);
    d.sweep(initial, end, Modifiers::NONE);
    settle(&mut d, &old);
    let moved = &data(&d).playlist.automation["kick"]["gain"];
    assert_eq!(moved.points.len(), 1);
    assert_eq!(moved.points[0].0, 2 * TICKS as u64);
    assert!(moved.points[0].1 > first.points[0].1);
    undo(&mut d);
    assert!(d
        .app
        .agent
        .history()
        .iter()
        .any(|entry| entry.contains("gain automation")));
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
    d.button(initial, true);
    d.motion(end);
    d.key(Key::Escape, Modifiers::NONE);
    d.button(end, false);
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
    let old = token(&d);
    d.right_click(initial);
    settle(&mut d, &old);
    let cleared = &data(&d).playlist.automation["kick"]["gain"];
    assert_eq!(cleared.clips.len(), 1);
    assert!(cleared.clips[0].source.points.is_empty());
    assert!(!cleared.active());
    undo(&mut d);
    assert_eq!(data(&d).playlist.automation["kick"]["gain"], first);
}

#[test]
fn automation_selects_master_and_pan_copies_independent_lanes_and_disarms_on_close() {
    let mut d = open();
    open_lane(&mut d, "kick", "pan");
    let old = token(&d);
    d.tap(automation_spot(&d, TICKS, -10.));
    settle(&mut d, &old);
    click(&mut d, "automation-more");
    for name in ["automation-mode", "automation-bypass"] {
        let old = token(&d);
        click(&mut d, name);
        settle(&mut d, &old);
    }
    let source = data(&d).playlist.automation["kick"]["pan"].clone();
    assert!(source.bypass);
    assert_eq!(source.mode, philoop_music::automation::Mode::Step);
    click(&mut d, "automation-more");
    click(&mut d, "automation-copy");
    visible_automation(&mut d, &["kick-pan"]);
    open_lane(&mut d, "backing", "pan");
    assert_eq!(d.app.editor.track, "backing");
    let old = token(&d);
    click(&mut d, "automation-more");
    click(&mut d, "automation-paste");
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.automation["backing"]["pan"], source);
    let old = token(&d);
    click(&mut d, "automation-more");
    click(&mut d, "automation-delete");
    settle(&mut d, &old);
    assert!(!data(&d).playlist.automation.contains_key("backing"));
    assert_eq!(data(&d).playlist.automation["kick"]["pan"], source);
    visible_automation(&mut d, &["kick-pan"]);
    assert!(!d.app.pages.probes.contains_key("track-backing"));
    open_lane(&mut d, "backing", "gain");
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    d.key(Key::A, Modifiers::NONE);
    assert!(!d.app.automation_armed());
}

fn open_with_send() -> Desktop {
    let mut d = open();
    for command in [
        json!({"op":"add_track","kind":"bus","id":"room","name":"Room Reverb"}),
        json!({"op":"send","track":"kick","to":"room"}),
    ] {
        let old = token(&d);
        assert!(d.app.edit(command));
        settle(&mut d, &old);
    }
    d
}

#[test]
fn automation_folds_all_curves_together_including_sends() {
    let mut d = open_with_send();
    for (parameter, value) in [("gain", 1.), ("pan", -0.5), ("send:room", 0.25)] {
        let before = token(&d);
        assert!(d.app.edit(json!({
            "op":"automation","track":"kick","parameter":parameter,
            "lane":{"points":[[0,value]]}
        })));
        settle(&mut d, &before);
    }
    let before = token(&d);
    let envelopes = data(&d).playlist.automation.clone();
    d.app.select_track("kick");
    let all = ["kick-gain", "kick-pan", "kick-send:room"];
    visible_automation(&mut d, &all);
    let labels = texts(&mut d);
    assert!(labels.iter().any(|s| s == "Send to"));
    assert!(labels.iter().any(|s| s == "Room Reverb"));
    let row_spacing = at(&d, "track-snare").y - at(&d, "track-kick").y;
    for _ in 0..2 {
        d.key(Key::A, Modifiers::NONE);
        visible_automation(&mut d, &[]);
        assert_eq!(
            at(&d, "track-snare").y - at(&d, "track-kick").y,
            row_spacing / 4.
        );
        d.key(Key::A, Modifiers::NONE);
        visible_automation(&mut d, &all);
        assert_eq!(
            at(&d, "track-snare").y - at(&d, "track-kick").y,
            row_spacing
        );
    }
    assert_eq!(data(&d).playlist.automation, envelopes);
    assert_eq!(token(&d), before);
}

#[test]
fn automation_keyboard_edits_target_the_focused_send_without_deleting_clips() {
    let mut d = open_with_send();
    d.tap(spot(&d, 1, TICKS / 2.));
    let clips = data(&d).playlist.placements.clone();
    let before = token(&d);
    open_lane(&mut d, "kick", "send:room");
    assert_eq!(token(&d), before);
    let old = token(&d);
    d.tap(automation_spot(&d, TICKS, 12.));
    settle(&mut d, &old);
    let original = data(&d).playlist.automation["kick"]["send:room"].clone();
    let old = token(&d);
    d.key(Key::X, Modifiers::COMMAND);
    settle(&mut d, &old);
    assert!(data(&d).playlist.automation.is_empty());
    automation_grid(&mut d, "kick", "send:room");
    let old = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.automation["kick"]["send:room"], original);
    assert_eq!(data(&d).playlist.placements, clips);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    let old = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"room"}));
    settle(&mut d, &old);
    assert!(!d.app.automation_armed());
    assert!(data(&d).playlist.automation.is_empty());
    visible_automation(&mut d, &[]);
    assert!(!d.app.pages.probes.contains_key("automation-section"));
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
        .find(|c| c.track == "pad")
        .unwrap()
        .id
        .clone();
    assert_eq!(d.app.editor.focus, Focus::Clip(copy.clone()));
    assert_eq!(d.app.editor.track, "pad");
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
fn double_click_on_a_clip_or_an_empty_lane_opens_one_clip() {
    let mut d = open();
    d.key(Key::F9, Modifiers::NONE);
    d.frame(vec![]);
    assert!(at(&d, "tab-Piano roll").y > 930.);
    let hit = spot(&d, 1, TICKS / 2.);
    double(&mut d, hit);
    d.frame(vec![]);
    assert!(at(&d, "roll-body").y > at(&d, "dock-divider").y);
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::PianoRoll));
    front(&mut d);
    let t = token(&d);
    let at = spot(&d, 5, 1100.);
    double(&mut d, at);
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [960]);
    assert_eq!(d.app.editor.track, "pad");
    assert_eq!(d.app.editor.clip.as_deref(), Some("pad.1"));
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::PianoRoll));
    assert_eq!(notes(&d, "pad.1"), 0);
    undo(&mut d);
    assert!(on_track(&d, 5).is_empty());
}

#[test]
fn paint_crosses_four_bars_as_one_edit() {
    let mut d = open();
    d.key(Key::B, Modifiers::NONE);
    let t = token(&d);
    d.sweep(
        spot(&d, 5, 100.),
        spot(&d, 5, 3. * TICKS + 200.),
        Modifiers::NONE,
    );
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [0, 3840, 7680, 11520]);
    for c in data(&d).view.clips.iter().filter(|c| c.track == "pad") {
        assert_eq!((c.notes, c.length, c.linked), (0, 3840, false));
    }
    undo(&mut d);
    assert!(on_track(&d, 5).is_empty());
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
    let t = token(&d);
    d.tap(spot(&d, 5, 1000.));
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 5), [960]);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(on_track(&d, 5).is_empty());
    let t = token(&d);
    d.sweep(spot(&d, 7, 100.), spot(&d, 5, 4000.), Modifiers::NONE);
    settle(&mut d, &t);
    assert!(on_track(&d, 7).is_empty());
    assert_eq!(on_track(&d, 5), [3840]);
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
fn drag_a_clip_in_time_and_across_tracks_and_shift_drag_copies_it() {
    let mut d = open();
    let bar = ruler(&d, TICKS).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = spot(&d, 2, TICKS / 2.);
    d.sweep(from, from + vec2(bar, 2. * 54.), Modifiers::NONE);
    settle(&mut d, &t);
    let moved = &data(&d).playlist.placements["snare.1"];
    assert_eq!((moved.tick, moved.track.as_str()), (3840, "keys"));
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
    assert_eq!((down.tick, down.track.as_str()), (11520, "hat"));
    let t = token(&d);
    let from = spot(&d, 2, TICKS + TICKS / 2.);
    d.sweep(from, from + vec2(0., 3. * 54.), Modifiers::SHIFT);
    settle(&mut d, &t);
    assert_eq!(data(&d).playlist.placements["snare.2"].track, "snare");
    assert_eq!(on_track(&d, 5), [3840]);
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
fn right_click_deletes_and_a_right_drag_or_the_delete_tool_sweeps_several() {
    let mut d = open();
    let t = token(&d);
    d.right_click(spot(&d, 2, TICKS / 2.));
    settle(&mut d, &t);
    assert!(!data(&d).playlist.placements.contains_key("snare.1"));
    assert!(!data(&d).playlist.patterns.contains_key("snare.1"));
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
    let t = token(&d);
    click(&mut d, "clip-menu-delete");
    settle(&mut d, &t);
    assert!(!data(&d).playlist.patterns.contains_key("kick.1"));
    undo(&mut d);
    d.key(Key::F9, Modifiers::NONE);
    d.frame(vec![]);
    assert!(d.app.editor.bottom.collapsed);
    click(&mut d, "clip-menu-kick.1");
    click(&mut d, "clip-menu-edit");
    assert!(!d.app.editor.bottom.collapsed);
    assert_eq!(d.app.editor.clip.as_deref(), Some("kick.1"));
    assert_eq!(d.app.active_pane(), Some(crate::editor::Pane::PianoRoll));
}

fn headers(d: &Desktop, rows: &[&str]) {
    assert_eq!(&data(d).view.playlist_order[..rows.len()], rows);
    let x = at(d, &format!("track-{}", rows[0])).x;
    for (i, id) in rows.iter().enumerate() {
        let p = at(d, &format!("track-{id}"));
        assert_eq!(p.x, x, "{id}");
        assert!((p.y - spot(d, i as u16 + 1, 0.).y).abs() < 22., "{id}");
    }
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
fn mixer_folds_leave_source_headers_clips_and_selection_in_place() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    let sources = ["kick", "snare", "hat", "keys", "pad", "bass", "pluck"];
    headers(&d, &sources);
    d.tap_with(spot(&d, 1, TICKS / 2.), Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    d.app.pages.probes.clear();
    d.frame(vec![]);
    headers(&d, &sources);
    assert_eq!(d.app.playlist_picked(), ["kick.1"]);
    assert_eq!(d.app.editor.focus, Focus::Clip("kick.1".into()));
    for key in [
        "track-drums",
        "track-kit",
        "track-fold-drums",
        "track-fold-kit",
    ] {
        assert!(!d.app.pages.probes.contains_key(key), "{key}");
    }
    d.key(Key::A, Modifiers::COMMAND);
    assert_eq!(d.app.playlist_picked().len(), 32);
    d.tap(at(&d, "track-kick"));
    assert_eq!(d.app.editor.track, "kick");
    assert_eq!(d.app.editor.focus, Focus::Track("kick".into()));
    assert_eq!(hear(&mut d), original);
}

#[test]
fn a_playlist_move_and_nested_mixer_folds_survive_reopen_and_undo_independently() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    fold(&mut d, "kit");
    fold(&mut d, "drums");
    let old = token(&d);
    d.app
        .edit(json!({"op":"move_playlist_track","track":"keys","to":1}));
    settle(&mut d, &old);
    headers(&d, &["kick", "keys", "snare", "hat"]);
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
    headers(&d, &["kick", "keys", "snare", "hat"]);
    assert_eq!(hear(&mut d), original);
    undo(&mut d);
    headers(&d, &["kick", "snare", "hat", "keys"]);
    assert!(data(&d).view.tracks[0].folded);
    assert!(data(&d).view.tracks[1].folded);
    undo(&mut d);
    assert!(!data(&d).view.tracks[0].folded);
    assert!(data(&d).view.tracks[1].folded);
    headers(&d, &["kick", "snare", "hat", "keys"]);
    assert_eq!(hear(&mut d), original);
}

#[test]
fn draw_and_drop_use_playlist_rows_even_with_a_folded_mixer_and_moved_audio_track() {
    let mut d = nested_drums();
    fold(&mut d, "drums");
    let old = token(&d);
    d.tap(spot(&d, 5, 100.));
    settle(&mut d, &old);
    assert_eq!(on_track(&d, 5), [0]);
    assert_eq!(data(&d).view.playlist_order[4], "pad");
    undo(&mut d);

    let path = d.dir.path().join("take.wav");
    wav(&path, 4800, 0.125);
    let old = token(&d);
    d.files(Some(spot(&d, 8, 0.)), std::slice::from_ref(&path), true);
    settle(&mut d, &old);
    let id = data(&d).view.audio[0].track.clone();
    assert_eq!(data(&d).view.playlist_order[7], id);
    let original = d.prefix(4800);
    let header = at(&d, &format!("track-{id}"));
    d.sweep(header, at(&d, "track-kick"), Modifiers::NONE);
    pages::saved(&mut d);
    headers(&d, &[&id, "kick", "snare", "hat"]);
    assert_eq!(data(&d).view.tracks[9].id, id);
    assert_eq!(data(&d).view.tracks[9].output, "backing");
    assert_eq!(hear(&mut d), original);

    let before = token(&d);
    d.sweep(
        spot(&d, 2, TICKS / 2.),
        spot(&d, 1, TICKS / 2.),
        Modifiers::NONE,
    );
    pages::saved(&mut d);
    assert_eq!(token(&d), before);
    assert_eq!(data(&d).playlist.placements["kick.1"].track, "kick");

    let old = token(&d);
    d.files(Some(spot(&d, 1, TICKS)), std::slice::from_ref(&path), true);
    settle(&mut d, &old);
    assert_eq!(data(&d).view.playlist_order.len(), 8);
    assert_eq!(data(&d).view.audio.len(), 2);
    for audio in &data(&d).view.audio {
        assert_eq!(audio.track, id);
        assert_eq!(at(&d, &format!("audio-{}", audio.id)).y, spot(&d, 1, 0.).y);
    }
    undo(&mut d);
    undo(&mut d);
    assert_eq!(
        at(&d, &format!("audio-{}", data(&d).view.audio[0].id)).y,
        spot(&d, 8, 0.).y
    );
}

#[test]
fn routing_and_deleting_a_bus_change_the_mix_without_moving_playlist_clips() {
    let mut d = nested_drums();
    let original = d.prefix(4800);
    let rows = ["kick", "snare", "hat", "keys"];
    let old = token(&d);
    d.app
        .edit(json!({"op":"track","track":"kick","output":"master"}));
    settle(&mut d, &old);
    headers(&d, &rows);
    assert_eq!(data(&d).view.tracks[4].output, "backing");
    assert_ne!(original, hear(&mut d));
    undo(&mut d);
    fold(&mut d, "kit");
    let old = token(&d);
    d.app.edit(json!({"op":"delete_track","track":"kit"}));
    settle(&mut d, &old);
    headers(&d, &rows);
    assert_eq!(data(&d).view.tracks[1].output, "drums");
    assert_ne!(original, hear(&mut d));
    undo(&mut d);
    headers(&d, &rows);
    assert!(data(&d).view.tracks[1].folded);
    assert_eq!(data(&d).view.tracks[2].output, "kit");
    assert_eq!(original, hear(&mut d));
}

#[test]
fn dragging_and_nudging_headers_across_groups_leave_mixer_strips_and_audio_unchanged() {
    let mut d = nested_drums();
    fold(&mut d, "kit");
    let original = d.prefix(4800);
    let mixer = data(&d).view.tracks.clone();
    let from = at(&d, "track-keys");
    let gap = pos2(from.x, (spot(&d, 1, 0.).y + spot(&d, 2, 0.).y) / 2.);
    d.sweep(from, gap, Modifiers::NONE);
    pages::saved(&mut d);
    headers(&d, &["kick", "keys", "snare", "hat"]);
    assert_eq!(data(&d).view.tracks, mixer);
    assert_eq!(hear(&mut d), original);
    let old = token(&d);
    d.sweep(
        spot(&d, 3, TICKS / 2.),
        spot(&d, 2, TICKS / 2.),
        Modifiers::NONE,
    );
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.placements["snare.1"].track, "keys");
    undo(&mut d);
    d.tap(at(&d, "track-kick"));
    d.tap_with(at(&d, "track-snare"), Modifiers::SHIFT);
    assert_eq!(
        d.app.editor.tracks,
        ["kick".into(), "keys".into(), "snare".into()].into()
    );
    d.tap_with(at(&d, "track-keys"), Modifiers::COMMAND);
    assert_eq!(d.app.editor.tracks, ["kick".into(), "snare".into()].into());
    let old = token(&d);
    d.key(Key::G, Modifiers::COMMAND);
    pages::saved(&mut d);
    assert_eq!(token(&d), old);

    d.tap(at(&d, "track-snare"));
    for (key, rows) in [
        (Key::ArrowUp, ["kick", "snare", "keys", "hat"]),
        (Key::ArrowDown, ["kick", "keys", "snare", "hat"]),
    ] {
        let old = token(&d);
        d.key(key, Modifiers::ALT);
        settle(&mut d, &old);
        headers(&d, &rows);
        assert_eq!(d.app.editor.track, "snare");
        assert_eq!(data(&d).view.tracks, mixer);
    }
    assert_eq!(hear(&mut d), original);
    undo(&mut d);
    undo(&mut d);
    undo(&mut d);
    headers(&d, &["kick", "snare", "hat", "keys"]);
    assert_eq!(data(&d).view.tracks, mixer);
}

#[test]
fn header_actions_follow_the_source_after_moving_it_in_the_playlist() {
    let mut d = open();
    d.tap(at(&d, "track-snare"));
    let t = token(&d);
    d.key(Key::ArrowUp, Modifiers::ALT);
    settle(&mut d, &t);
    headers(&d, &["snare", "kick", "hat"]);
    assert_eq!(data(&d).view.tracks[1].id, "snare");
    assert_eq!(d.app.song.as_ref().unwrap().tracks[2].id, "snare");
    let t = token(&d);
    d.key(Key::B, Modifiers::COMMAND | Modifiers::SHIFT);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[2].name, "Snare #2");
    headers(&d, &["snare", &data(&d).view.tracks[2].id, "kick", "hat"]);
    assert_eq!(on_track(&d, 2).len(), 8);
    assert!(!data(&d).playlist.linked("snare.1"));
    hear(&mut d);
    undo(&mut d);
    d.right_click(at(&d, "track-snare"));
    click(&mut d, "track-menu-rename");
    let t = token(&d);
    d.rename_to("Rim");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[1].name, "Rim");
    undo(&mut d);
    d.right_click(at(&d, "track-snare"));
    let t = token(&d);
    click(&mut d, "track-menu-delete");
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks[1].id, "hat");
    headers(&d, &["kick", "hat", "keys"]);
    assert!(!data(&d).playlist.placements.contains_key("snare.1"));
    hear(&mut d);
    undo(&mut d);
    d.tap(at(&d, "track-instrument-snare"));
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("snare".into())));
}

#[test]
fn playlist_menus_offer_source_tracks_and_leave_routing_to_the_mixer() {
    let mut d = nested_drums();
    d.right_click(at(&d, "track-kick"));
    assert!(!d.app.pages.probes.contains_key("track-menu-group"));
    assert!(!d.app.pages.probes.contains_key("track-menu-output"));
    let old = token(&d);
    click(&mut d, "track-menu-down");
    settle(&mut d, &old);
    headers(&d, &["snare", "kick", "hat", "keys"]);
    assert_eq!(data(&d).view.tracks[2].id, "kick");
    assert_eq!(data(&d).view.tracks[2].output, "kit");
    undo(&mut d);
    click(&mut d, "playlist-add-track");
    assert!(!d.app.pages.probes.contains_key("track-menu-add-bus"));
    let old = token(&d);
    click(&mut d, "track-menu-add-audio");
    settle(&mut d, &old);
    let added = data(&d).view.tracks.last().unwrap();
    assert_eq!(added.kind, philoop_music::playlist::Kind::Audio);
    assert_eq!(data(&d).view.playlist_order[7], added.id);
    assert!(at(&d, &format!("track-{}", added.id)).is_finite());
    undo(&mut d);
    assert_eq!(data(&d).view.playlist_order.len(), 7);
}

#[test]
fn header_instrument_menu_keeps_clips_and_effects() {
    let mut d = open();
    let original = d.reference();
    d.right_click(at(&d, "track-keys"));
    d.motion(at(&d, "track-menu-instrument"));
    d.pause();
    click(&mut d, "track-menu-sampler");
    pages::saved(&mut d);
    let track = &data(&d).view.tracks[3];
    assert!(track.instrument.as_ref().unwrap().sample.is_none());
    assert_eq!(track.strip.effects[0].0, "colour");
    assert_eq!(on_track(&d, 4).len(), 8);
    assert_ne!(original, hear_song(&mut d));
    undo(&mut d);
    assert_eq!(original, d.reference());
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
fn header_mute_and_solo_are_independent_and_reversible() {
    let mut d = open();
    let before = d.reference();
    let t = token(&d);
    d.tap(at(&d, "track-mute-kick"));
    settle(&mut d, &t);
    assert!(data(&d).view.tracks[0].strip.mute);
    assert_ne!(hear_song(&mut d), before);
    for (id, mods, expected) in [
        ("snare", Modifiers::NONE, vec!["snare"]),
        ("hat", Modifiers::COMMAND, vec!["snare", "hat"]),
        ("snare", Modifiers::COMMAND, vec!["hat"]),
        ("keys", Modifiers::NONE, vec!["keys"]),
    ] {
        let t = token(&d);
        super::mixer::right_click_with(&mut d, &format!("track-mute-{id}"), mods);
        settle(&mut d, &t);
        let solo: Vec<_> = data(&d)
            .view
            .tracks
            .iter()
            .filter(|t| t.solo)
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(solo, expected);
        hear(&mut d);
    }
    let t = token(&d);
    d.right_click(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    assert!(data(&d).view.tracks[1].solo);
    assert!(!data(&d).view.tracks[3].solo);
    assert!(data(&d).view.tracks[0].strip.mute);
    for _ in 0..6 {
        undo(&mut d);
    }
    assert_eq!(d.reference(), before);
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
fn scrolling_reaches_the_drop_area_and_ctrl_wheel_zooms_around_the_pointer() {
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
    let last = at(&d, "playlist-add-track");
    let window = d.app.editor.playlist_rect;
    assert!(window.contains(last), "{last:?}");
    let t = token(&d);
    d.tap(spot(&d, 19, 100.));
    settle(&mut d, &t);
    assert_eq!(on_track(&d, 19), [0]);
    let thumb = at(&d, "playlist-vthumb");
    d.sweep(thumb, thumb - vec2(0., 2000.), Modifiers::NONE);
    d.app.pages.probes.remove("track-kick");
    d.frame(vec![]);
    assert!((at(&d, "track-kick").y - spot(&d, 1, 0.).y).abs() < 22.);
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
        .edit(json!({"op":"instrument","track":"sampler","file":kick}));
    d.saved();
    let t = token(&d);
    d.tap(spot(&d, 1, 100.));
    settle(&mut d, &t);
    d.app
        .edit(json!({"op":"notes","clip":"sampler.1","set":{"last":
        {"tick":3600,"duration":240,"pitch":60,"velocity":110}}}));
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
    let heads = ["snare", "hat", "keys"].map(|n| at(&d, &format!("track-{n}")));
    let beat = ruler(&d, 960.).x - ruler(&d, 0.).x;
    let t = token(&d);
    let from = spot(&d, 4, 7. * TICKS + 1920.);
    d.sweep(from, from - vec2(beat, 0.), Modifiers::NONE);
    settle(&mut d, &t);
    let last = &data(&d).playlist.placements["keys.8"];
    assert_eq!((last.tick, last.track.as_str()), (25920, "keys"));
    assert_eq!(at(&d, "clip-keys.8").y, at(&d, "clip-keys.7").y);
    assert_eq!(
        ["snare", "hat", "keys"].map(|n| at(&d, &format!("track-{n}"))),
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
    d.app
        .edit(json!({"op":"move_playlist_track","track":original[1].0,"to":0}));
    d.app.show_release();
    assert_eq!(data(&d).view.audio[0].track, original[1].0);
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
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
    assert_eq!(d.app.status, "Audio clips go on audio tracks");
    d.files(
        Some(at(&d, "track-kick")),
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
    assert_eq!(data(&d).view.audio[1].track, first.track);
    undo(&mut d);
    let t = token(&d);
    d.sweep(
        spot(&d, 1, TICKS / 2.),
        spot(&d, 8, TICKS / 2.),
        Modifiers::NONE,
    );
    let from = at(&d, &format!("audio-{}", first.id));
    d.sweep(from, spot(&d, 1, TICKS / 2.), Modifiers::NONE);
    pages::saved(&mut d);
    assert_eq!(token(&d), t);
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
        ("target", BAR, BAR + 24000)
    );
    let t = token(&d);
    let from = at(&d, "audio-sound");
    d.sweep(from, from - vec2(0., 54.), Modifiers::SHIFT);
    settle(&mut d, &t);
    let copy = data(&d)
        .view
        .audio
        .iter()
        .find(|a| a.track == "sound")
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
        assert_eq!(data(d).score["clips"]["sound"]["track"], "target");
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
    assert_eq!((moved.track.as_str(), moved.start), ("target", 2 * BAR));
    d.space();
    playing(&mut d);
    compare(&d.pull(240000), &expected);
}

#[test]
fn delayed_writes_keep_each_gesture_and_undo_in_order() {
    let mut d = open();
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
fn automation_moves_with_the_arrangement_in_one_undo_step() {
    let mut d = open();
    let t = token(&d);
    d.app
        .edit(json!({"op":"automation","track":"kick","parameter":"pan",
        "lane":{"mode":"step","points":[[0,-1.],[3840,1.]]}}));
    settle(&mut d, &t);
    let original = data(&d).playlist.clone();
    d.sweep(ruler(&d, TICKS), ruler(&d, 2. * TICKS), Modifiers::COMMAND);
    let t = token(&d);
    d.key(Key::Insert, Modifiers::COMMAND);
    settle(&mut d, &t);
    let changed = data(&d).playlist.clone();
    assert_ne!(original.placements, changed.placements);
    let pan = &changed.automation["kick"]["pan"];
    assert_eq!(pan.value(7679), Some(-1.));
    assert_eq!(pan.value(7680), Some(1.));
    let t = token(&d);
    d.key(Key::Delete, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert_eq!(
        data(&d).playlist.automation["kick"]["pan"].value(3840),
        Some(1.)
    );
    undo(&mut d);
    assert_eq!(data(&d).playlist, changed);
    undo(&mut d);
    assert_eq!(data(&d).playlist, original);
}

#[test]
fn automation_reopens_the_selected_tracks_existing_curve() {
    let mut d = open();
    let t = token(&d);
    let points = json!([
        [0, 0.2],
        [1920, 0.8],
        [3840, 1.],
        [14400, 1.],
        [15360, 0.4],
        [19200, 0.6],
        [23040, 1.2],
        [30720, 1.]
    ]);
    d.app.edit(
        json!({"op":"automation","track":"kick","parameter":"gain","lane":{"points":points}}),
    );
    settle(&mut d, &t);
    d.app.select_track("kick");
    d.key(Key::A, Modifiers::NONE);
    visible_automation(&mut d, &[]);
    d.key(Key::A, Modifiers::NONE);
    automation_grid(&mut d, "kick", "gain");
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("fl-automation", 0).snap(&mut d, "");
    d.key(Key::A, Modifiers::NONE);
    d.key(Key::A, Modifiers::NONE);
    d.motion(at(&d, "automation-bypass"));
    let labels = texts(&mut d);
    assert!(labels.iter().any(|s| s == "Bypass automation"));
    assert_eq!(
        light_and_solo_ring(&mut d, "automation-bypass"),
        (true, false)
    );
    assert!(!labels.iter().any(|s| s == "On" || s == "Off"));
    let t = token(&d);
    click(&mut d, "automation-bypass");
    settle(&mut d, &t);
    let stored = &data(&d).score["playlist"]["automation"]["kick"]["gain"];
    assert_eq!(stored["bypass"], true);
    assert_eq!(stored["points"], points);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("bypassed-automation", 0).snap(&mut d, "");
    d.motion(at(&d, "automation-bypass"));
    assert!(texts(&mut d).iter().any(|s| s == "Re-enable automation"));
    assert_eq!(
        light_and_solo_ring(&mut d, "automation-bypass"),
        (false, false)
    );
    let t = token(&d);
    click(&mut d, "automation-bypass");
    settle(&mut d, &t);
    let lane = &data(&d).playlist.automation["kick"]["gain"];
    assert!(!lane.bypass);
    assert_eq!(json!(lane.points), points);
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
fn exclusive_solo_toggles_off_and_mute_light_matches_mixer_when_silenced() {
    let mut d = open();
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-kick"),
        (true, false)
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-snare"),
        (true, false)
    );

    let t = token(&d);
    d.right_click(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    assert!(data(&d)
        .view
        .tracks
        .iter()
        .any(|r| r.id == "snare" && r.solo));
    assert!(data(&d)
        .view
        .tracks
        .iter()
        .any(|r| r.id == "kick" && !r.heard));
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-kick"),
        (false, false),
        "silenced track mute light in Playlist must turn off like Mixer"
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-snare"),
        (true, true)
    );

    let t = token(&d);
    d.tap(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-snare"),
        (false, true)
    );
    undo(&mut d);
    let t = token(&d);
    d.right_click(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    assert!(
        data(&d).view.tracks.iter().all(|r| !r.solo && r.heard),
        "second right-click on mute light should unsolo"
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-kick"),
        (true, false)
    );
    assert_eq!(
        light_and_solo_ring(&mut d, "track-mute-snare"),
        (true, false)
    );

    let t = token(&d);
    d.right_click(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    let t = token(&d);
    super::mixer::right_click_with(&mut d, "track-mute-kick", Modifiers::CTRL);
    settle(&mut d, &t);
    assert_eq!(data(&d).view.tracks.iter().filter(|r| r.solo).count(), 2);
    d.frame(vec![Input::PointerGone]);
    pages::motion::Film("track-solo", 0).snap(&mut d, "");
    let t = token(&d);
    d.right_click(at(&d, "track-mute-snare"));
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
    d.right_click(at(&d, "track-mute-snare"));
    settle(&mut d, &t);
    assert!(data(&d).view.tracks.iter().all(|r| !r.solo));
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
    assert!(texts(&mut d).iter().any(|t| t == "Open in Piano roll"));
    let t = token(&d);
    d.app.edit(json!({"op":"delete_clip","clip":"kick.2"}));
    settle(&mut d, &t);
    d.frame(vec![]);
    assert!(
        !texts(&mut d).iter().any(|t| t == "Open in Piano roll"),
        "Select-tool clip context menu must close when its clip is deleted"
    );

    let file = d.dir.path().join("gone.wav");
    wav(&file, 24000, 0.25);
    let t = token(&d);
    d.app.edit(json!({"op":"import","path":file,"start":0}));
    settle(&mut d, &t);
    let pos = at(&d, "audio-gone");
    double(&mut d, pos);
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

#[test]
fn playlist_track_selection_never_keeps_master_from_mixer() {
    let mut d = open();
    d.app.select_track("backing");
    d.frame(vec![]);
    assert!(d.app.editor.tracks.contains("backing"));

    d.tap_with(at(&d, "track-kick"), Modifiers::CTRL);
    assert!(
        !d.app.editor.tracks.contains("backing"),
        "Master must not remain in Playlist track selection: {:?}",
        d.app.editor.tracks
    );
    assert_eq!(d.app.editor.track, "kick");

    d.tap_with(at(&d, "track-kick"), Modifiers::CTRL);
    assert_eq!(d.app.editor.track, "kick");
    assert!(!d.app.editor.tracks.contains("backing"));

    d.app.select_track("backing");
    d.frame(vec![]);
    d.tap_with(at(&d, "track-snare"), Modifiers::SHIFT);
    assert!(!d.app.editor.tracks.contains("backing"));
    assert_eq!(d.app.editor.track, "snare");
}
