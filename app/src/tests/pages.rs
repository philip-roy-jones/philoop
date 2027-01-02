use super::*;

pub(super) mod motion;

pub(super) fn open() -> Desktop {
    open_with(Output::Manual)
}

pub(super) fn show_rack(d: &mut Desktop) {
    d.key(Key::F6, Modifiers::NONE);
    pause(d);
    assert!(d.app.editor.rack_rect.is_positive());
}

pub(super) fn open_with(output: Output) -> Desktop {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.phlp");
    fixture::create(&path).unwrap();
    let ctx = Context::default();
    let app = Studio::start(
        &ctx,
        json!({
            "op": "open",
            "path": path,
            "work_root": dir.path().join("Working"),
        }),
        output,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|app| !app.opening() && app.song.is_some() && !app.reloading);
    d.frame(vec![]);
    d
}
pub(super) fn at(d: &Desktop, key: &str) -> Pos2 {
    d.app
        .pages
        .probes
        .get(key)
        .copied()
        .or_else(|| controls::probe(&d.app.ctx, key))
        .unwrap_or_else(|| panic!("Missing {key}"))
}
pub(super) fn menu(d: &mut Desktop, title: &str, item: &str) {
    click(d, &format!("menu-{title}"));
    d.frame(vec![]);
    d.frame(vec![]);
    click(d, &format!("item-{item}"));
}
pub(super) fn click(d: &mut Desktop, key: &str) {
    d.frame(vec![]);
    let at = at(d, key);
    d.motion(at);
    d.button(at, true);
    d.button(at, false);
    d.frame(vec![]);
    d.check();
}
pub(super) fn double_click(d: &mut Desktop, key: &str) {
    d.frame(vec![]);
    let at = at(d, key);
    d.motion(at);
    for pressed in [true, false, true, false] {
        d.button(at, pressed);
    }
    d.frame(vec![]);
    d.check();
}
pub(super) fn token(d: &Desktop) -> String {
    d.app.song.as_ref().unwrap().token.clone()
}
pub(super) fn queue_edits<T>(
    d: &mut Desktop,
    count: u64,
    edit: impl FnOnce(&mut Desktop) -> T,
) -> T {
    let prior = token(d);
    let (_hold, deferred) = std::sync::mpsc::channel();
    let replies = std::mem::replace(&mut d.app.bridge.events, deferred);
    let result = edit(d);
    assert!(d.app.pages.saves.active() && d.app.bridge.unsettled());
    d.app.bridge.events = replies;
    settle(d, &prior);
    let (id, seq) = prior.rsplit_once('.').unwrap();
    assert_eq!(
        token(d),
        format!("{id}.{}", seq.parse::<u64>().unwrap() + count)
    );
    result
}
#[track_caller]
pub(super) fn settle(d: &mut Desktop, old: &str) {
    try_settle(d, old).unwrap();
}
#[track_caller]
pub(super) fn try_settle(d: &mut Desktop, old: &str) -> Result<(), String> {
    d.wait(|s| {
        !s.bridge.unsettled()
            && !s.reloading
            && !s.pending()
            && (s.song.as_ref().unwrap().token != old || !s.pages.failed.is_empty())
    });
    if token(d) == old {
        return Err(d.app.pages.failed.clone());
    }
    d.frame(vec![]);
    d.check();
    Ok(())
}
fn follow(d: &mut Desktop, token: &Value) {
    d.wait(|s| {
        !s.bridge.unsettled()
            && !s.reloading
            && !s.pending()
            && s.song.as_ref().unwrap().token == *token
    });
    d.frame(vec![]);
    d.check();
}
fn data(d: &Desktop) -> &authoring_bridge::Pages {
    d.app.song.as_ref().unwrap().pages.as_ref().unwrap()
}
pub(super) fn saved(d: &mut Desktop) {
    d.wait(|s| !s.pending() && !s.reloading && !s.bridge.unsettled());
    d.frame(vec![]);
}
pub(super) fn pause(d: &mut Desktop) {
    for _ in 0..24 {
        d.frame(vec![]);
    }
}

#[test]
fn authoring_bridge_rejects_unscheduled_edits_and_forged_receipt_requests() {
    let mut bridge = Bridge::start(Context::default()).unwrap();
    for op in philoop::PLANNED.iter().chain(philoop::FILED).chain(&[
        "undo",
        "redo",
        "import",
        "edit",
        "sequence",
        "revert",
        "play",
        "seek",
        "stop",
        "repeat",
        "play_file",
        "play_note",
        "pitch",
        "save_song",
        "ride",
    ]) {
        let error = bridge.send(json!({"op":op,"token":"current"})).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{op}");
    }
    for op in ["refresh", "new", "arrange"] {
        assert!(bridge.send(json!({"op":op,"direct":true})).is_err());
    }
    assert!(!bridge.unsettled());
    assert!(!bridge.opening());
}

#[test]
fn a_playlist_song_shows_its_tracks_and_clips() {
    let mut d = open();
    let view = &data(&d).view;
    let names = ["Kick", "Snare", "Hat", "Keys", "Pad", "Bass", "Pluck"];
    assert_eq!(view.tracks.len(), names.len());
    for (i, (track, name)) in view.tracks.iter().zip(names).enumerate() {
        assert_eq!(track.id, name.to_lowercase());
        assert_eq!(track.name, name);
        assert_eq!(track.index, i);
        assert!(track.instrument.as_ref().unwrap().sampler);
        assert_eq!(track.outputs[0].bus, "backing");
    }
    assert_eq!(
        view.tracks[3].strip.effects,
        [("colour".into(), "patch".into())]
    );
    assert_eq!(view.clips.len(), 32);
    for (i, clip) in view.clips.iter().enumerate() {
        assert_eq!(clip.track, view.tracks[i / 8].id);
        assert_eq!(clip.id, format!("{}.{}", clip.track, i % 8 + 1));
        assert_eq!((clip.tick, clip.length), ((i % 8) as u64 * 3840, 3840));
        assert!(!clip.linked);
        assert_eq!(clip.notes, [3, 2, 8, 5][i / 8]);
    }
    let turn = view.markers.iter().find(|m| m.name == "Turn").unwrap();
    assert_eq!((turn.tick, turn.frame), (15360, 384000));
    let s = d.app.song.as_ref().unwrap();
    let strips: Vec<_> = s.tracks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        strips,
        ["backing", "kick", "snare", "hat", "keys", "pad", "bass", "pluck"]
    );
    motion::Film("summary", 0).snap(&mut d, "Fixture song · tracks and clips");
    d.app.select_track("keys");
    d.frame(vec![]);
    let s = d.app.song.as_ref().unwrap();
    let strip = &s.tracks[d.app.track(s)];
    assert_eq!((strip.id.as_str(), strip.name.as_str()), ("keys", "Keys"));
    assert_eq!(strip.instrument, None);
    let reference = d.prefix(9600);
    d.space();
    d.wait(|s| s.playing());
    compare(&d.pull(9600), &reference);
    d.space();
    assert!(!d.app.playing());
}

#[test]
fn project_settings_regroup_bars_until_undo() {
    let mut d = open();
    let path = d.workspace();
    let original = d.reference();
    let end = |d: &Desktop| d.app.song.as_ref().unwrap().frames;
    let before = end(&d);
    assert_eq!(before % (4 * 24000), 0);
    let mut film = motion::Film("meter", 0);
    menu(&mut d, "OPTIONS", "project-settings");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    assert!(d.app.dialog == Dialog::Settings);
    click(&mut d, "meter-beats");
    film.snap(&mut d, "Project settings · beats per bar");
    let t = token(&d);
    click(&mut d, "meter-beats-3");
    settle(&mut d, &t);
    assert!(d.app.dialog == Dialog::Settings);
    let waltz = philoop_music::Meter::try_from([3, 4]).unwrap();
    assert_eq!(d.app.song.as_ref().unwrap().meter, waltz);
    let saved = philoop::snapshot(&path, None).unwrap();
    assert_eq!(saved["score"]["meter"], json!([3, 4]));
    assert_eq!(end(&d) % (3 * 24000), 0);
    assert!(original == d.render(before));
    let length = |d: &Desktop| {
        data(d)
            .view
            .clips
            .iter()
            .find(|p| p.id == "keys.1")
            .unwrap()
            .length
    };
    assert_eq!(length(&d), waltz.bar() * 2);
    film.snap(
        &mut d,
        "3/4 applied · song length follows the meter, same audio",
    );
    let t = token(&d);
    click(&mut d, "meter-unit");
    click(&mut d, "meter-unit-8");
    settle(&mut d, &t);
    let eighths = philoop_music::Meter::try_from([3, 8]).unwrap();
    assert_eq!(d.app.song.as_ref().unwrap().meter, eighths);
    assert_eq!(end(&d) % (3 * 12000), 0);
    assert_eq!(length(&d), eighths.bar() * 3);
    d.key(Key::Escape, Modifiers::NONE);
    assert!(d.app.dialog == Dialog::None);
    for _ in 0..2 {
        let t = token(&d);
        d.key(Key::Z, Modifiers::COMMAND);
        settle(&mut d, &t);
    }
    assert_eq!(
        d.app.song.as_ref().unwrap().meter,
        philoop_music::Meter::default()
    );
    assert!(philoop::snapshot(&path, None).unwrap()["score"]
        .get("meter")
        .is_none());
    assert_eq!(length(&d), 3840);
    assert_eq!(end(&d), before);
    assert!(original == d.reference());
}

#[test]
fn a_new_meter_keeps_playback_running() {
    let mut d = open();
    let reference = d.prefix(9600);
    d.space();
    compare(&d.pull(4800), &reference[..4800]);
    let t = token(&d);
    d.app
        .edit(json!({"op":"arrange","edits":[{"path":["meter"],"value":[6,8]}]}));
    settle(&mut d, &t);
    assert!(d.app.playing());
    assert_eq!(d.status()["playing"], true);
    compare(&d.pull(4800), &reference[4800..9600]);
    assert!(d.app.playing());
    d.space();
}

fn wheel_tempo(d: &mut Desktop, steps: f32) {
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., steps),
        modifiers: Modifiers::NONE,
    }]);
}

#[test]
fn the_tempo_drags_scrolls_and_types_like_fl_studio() {
    let mut d = open();
    let path = d.workspace();
    let score = || philoop::snapshot(&path, None).unwrap()["score"].clone();
    let beat = |bpm: Value, beats: u64| {
        philoop_music::beat_frame(&json!({"tempo":[[0, bpm]]}), 48000, &json!(beats)).unwrap()
    };
    let bpm = |d: &Desktop| d.app.song.as_ref().unwrap().bpm.clone();
    let wav = d.dir.path().join("hit.wav");
    std::fs::write(
        &wav,
        philoop::listen::wav(48000, &[[0.25, -0.5]; 12000], false).unwrap(),
    )
    .unwrap();
    let t = token(&d);
    d.app
        .edit(json!({"op":"import","path":wav,"start":beat(json!(120), 8)}));
    settle(&mut d, &t);
    let before = score();
    let clip = before["clips"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let turn = 4 * philoop_music::playlist::BAR;
    assert_eq!(before["playlist"]["markers"]["Turn"], turn);
    let tempo = d.app.pages.probes["tempo"];
    let t = token(&d);
    d.motion(tempo);
    d.button(tempo, true);
    d.motion(tempo - vec2(0., 20.));
    d.motion(tempo - vec2(0., 40.));
    assert_eq!(token(&d), t);
    d.button(tempo - vec2(0., 40.), false);
    settle(&mut d, &t);
    assert_eq!(bpm(&d), "130");
    let after = score();
    assert_eq!(after["tempo"], json!([[0, 130]]));
    assert_eq!(after["playlist"]["markers"]["Turn"], turn);
    let marker = data(&d).view.markers.iter().find(|m| m.name == "Turn");
    assert_eq!(marker.map(|m| m.frame), Some(beat(json!(130), 16)));
    let start = beat(json!(130), 8);
    assert_eq!(after["clips"][&clip]["span"], json!([start, start + 12000]));
    let t = token(&d);
    pause(&mut d);
    d.button(tempo, true);
    d.motion(tempo - vec2(0., 30.));
    d.key(Key::Escape, Modifiers::NONE);
    d.motion(tempo - vec2(0., 40.));
    d.button(tempo - vec2(0., 40.), false);
    (0..40).for_each(|_| d.frame(vec![]));
    assert_eq!((token(&d), bpm(&d)), (t.clone(), "130".into()));
    d.motion(tempo);
    for expected in ["131", "132"] {
        wheel_tempo(&mut d, 1.);
        assert_eq!(bpm(&d), expected);
        assert!(d.app.pending() && !d.app.bridge.unsettled());
    }
    assert_eq!(token(&d), t);
    pause(&mut d);
    settle(&mut d, &t);
    assert_eq!(bpm(&d), "132");
    let t = token(&d);
    pause(&mut d);
    double_click(&mut d, "tempo");
    d.frame(vec![]);
    d.frame(vec![Input::Text("98.5".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    settle(&mut d, &t);
    assert_eq!(bpm(&d), "98.5");
    for expected in ["132", "130", "120"] {
        let t = token(&d);
        d.key(Key::Z, Modifiers::COMMAND);
        settle(&mut d, &t);
        assert_eq!(bpm(&d), expected);
    }
    let undone = score();
    assert_eq!(undone["playlist"], before["playlist"]);
    assert_eq!(undone["clips"], before["clips"]);
}

#[test]
fn the_tempo_wheel_plays_each_change_before_saving_the_burst() {
    let mut d = Desktop::open("0", Output::Manual);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let old = token(&d);
    d.app.set_range(Some([24_000, 36_000]));
    d.space();
    d.motion(at(&d, "tempo"));
    for (steps, frame) in [(-20., 28_800), (-10., 32_000)] {
        wheel_tempo(&mut d, steps);
        assert_eq!(data(&d).view.miniatures["keys.1"][0].0, frame);
        assert_eq!(d.app.position, frame);
        assert!(d.app.playing() && !d.app.play_pending());
        assert!(d.app.pending() && !d.app.bridge.unsettled());
    }
    let heard = d.pull(128);
    assert_eq!(token(&d), old);
    d.frame(vec![Input::PointerGone]);
    assert!(d.app.bridge.unsettled());
    db.execute_batch("ROLLBACK").unwrap();
    settle(&mut d, &old);
    assert_eq!(data(&d).score["tempo"], json!([[0, 90]]));
    assert!(d.app.unconfirmed.is_empty());
    compare(&heard, &d.render(32_128)[32_000..]);
}

#[test]
fn playing_loop_follows_tempo_and_cancel_without_restarting() {
    let mut d = Desktop::open("0", Output::Manual);
    let original = d.render(36_000);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let old = token(&d);
    d.app.set_range(Some([24_000, 36_000]));
    d.space();
    d.pull(11_904);
    let start = d.status();
    assert_eq!(start["frame"], 35_904);
    d.motion(at(&d, "tempo"));
    wheel_tempo(&mut d, -30.);
    assert_eq!(d.app.range, Some([32_000, 48_000]));
    d.pull(256);
    let turn = d.status();
    assert_eq!(turn["frame"], 32_128);
    assert_eq!(turn["iteration"], 1);
    d.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(d.app.range, Some([24_000, 36_000]));
    compare(&d.pull(128), &original[24_096..24_224]);
    let back = d.status();
    assert_eq!(back["frame"], 24_224);
    for status in [turn, back] {
        assert_eq!(status["playing"], true);
        assert_eq!(status["epoch"], start["epoch"]);
        assert_eq!(status["started_at"], start["started_at"]);
        assert_eq!(status["gaps"], 0);
    }
    assert_eq!(token(&d), old);
    db.execute_batch("ROLLBACK").unwrap();
    settle(&mut d, &old);
}

#[test]
fn undo_during_a_wheel_burst_restores_the_starting_tempo_immediately() {
    let mut d = Desktop::open("0", Output::Manual);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let old = token(&d);
    d.motion(at(&d, "tempo"));
    wheel_tempo(&mut d, 1.);
    wheel_tempo(&mut d, 1.);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "122");
    d.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "120");
    assert_eq!(token(&d), old);
    db.execute_batch("ROLLBACK").unwrap();
    settle(&mut d, &old);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "120");
    assert!(d.app.unconfirmed.is_empty());
}

#[test]
fn scrolling_back_to_the_starting_tempo_keeps_the_original_audio_and_history() {
    let mut d = Desktop::open("0", Output::Manual);
    let old = token(&d);
    let original = d.render(24_128);
    d.motion(at(&d, "tempo"));
    wheel_tempo(&mut d, 1.);
    wheel_tempo(&mut d, -1.);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "120");
    d.app.set_range(Some([24_000, 36_000]));
    d.space();
    compare(&d.pull(128), &original[24_000..]);
    d.frame(vec![Input::PointerGone]);
    d.saved();
    assert_eq!(token(&d), old);
    assert!(d.app.unconfirmed.is_empty());
    assert!(!d.app.dirty());
}

#[test]
fn a_rejected_tempo_burst_restores_the_grid_and_keeps_only_the_final_choice() {
    let mut d = Desktop::open("0", Output::Manual);
    let old = token(&d);
    rusqlite::Connection::open(d.workspace()).unwrap()
        .execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT,'rejected'); END;")
        .unwrap();
    d.motion(at(&d, "tempo"));
    wheel_tempo(&mut d, 1.);
    wheel_tempo(&mut d, 1.);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "122");
    d.frame(vec![Input::PointerGone]);
    d.saved();
    assert_eq!(token(&d), old);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "120");
    assert_eq!(data(&d).view.miniatures["keys.1"][0].0, 24_000);
    assert_eq!(d.app.unconfirmed.len(), 1);
    assert_eq!(
        d.app.unconfirmed[0]["edit"],
        json!({"op":"tempo","bpm":122})
    );
}

#[test]
fn saving_during_a_tempo_burst_retimes_an_unsaved_audio_move_only_once() {
    let mut d = Desktop::open("0", Output::Manual);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let old = token(&d);
    assert!(d.app.edit(json!({"op":"arrange","edits":[
        {"path":["clips","moving","span"],"frames":[24004,48004]}
    ]})));
    d.app.show_release();
    d.motion(at(&d, "tempo"));
    wheel_tempo(&mut d, 1.);
    wheel_tempo(&mut d, 1.);
    let span = json!([23610, 47610]);
    assert_eq!(data(&d).score["clips"]["moving"]["span"], span);
    d.key(Key::S, Modifiers::COMMAND);
    assert!(d.app.save_request.is_some());
    db.execute_batch("ROLLBACK").unwrap();
    d.wait(|a| !a.pending() && !a.bridge.unsettled() && !a.saving && a.save_request.is_none());
    assert!(d.app.unconfirmed.is_empty());
    assert!(!d.app.dirty());
    let (id, seq) = old.rsplit_once('.').unwrap();
    assert_eq!(
        token(&d),
        format!("{id}.{}", seq.parse::<u64>().unwrap() + 2)
    );
    let saved = philoop::snapshot(&d.dir.path().join("test.phlp"), None).unwrap();
    assert_eq!(saved["score"]["tempo"], json!([[0, 122]]));
    assert_eq!(saved["score"]["clips"]["moving"]["span"], span);
}

#[test]
fn a_new_tempo_plays_on_from_the_same_beat() {
    let mut d = open();
    d.space();
    d.wait(|s| s.playing() && !s.pending());
    d.pull(48000);
    d.wait(|s| s.position >= 48000);
    let at = d.app.position;
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let t = token(&d);
    let tempo = d.app.pages.probes["tempo"];
    d.motion(tempo);
    d.button(tempo, true);
    d.motion(tempo - vec2(0., 20.));
    d.motion(tempo - vec2(0., 40.));
    d.button(tempo - vec2(0., 40.), false);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "130");
    assert!(d.app.playing() && !d.app.play_pending());
    assert!(d.app.pending());
    assert_eq!(token(&d), t);
    assert!(d.app.position.abs_diff(at * 120 / 130) <= 1);
    db.execute_batch("ROLLBACK").unwrap();
    settle(&mut d, &t);
    assert_eq!(d.app.song.as_ref().unwrap().bpm, "130");
    d.wait(|s| s.playing() && !s.pending());
    let from = d.app.position;
    assert!(from.abs_diff(at * 120 / 130) <= 1, "{at} {from}");
    compare(&d.pull(4800), &d.played(from, 4800));
    d.space();
    assert!(!d.app.playing());
    assert_eq!(d.app.position, 0);
}

#[test]
fn export_keeps_cuts_or_wraps_the_echo_after_the_end() {
    const BAR: usize = 96000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.phlp");
    let app = Studio::start(
        &Context::default(),
        json!({
            "op": "new",
            "playlist": true,
            "bpm": 120,
            "path": path,
            "work_root": dir.path().join("Working"),
        }),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|app| !app.opening() && app.song.is_some() && !app.reloading);
    let hat = d.dir.path().join("Hat.wav");
    fixture::write_sound(&hat, "Hat").unwrap();
    let echo = json!({"op":"patch","graph":{"nodes":{
        "left":{"op":"input","channel":0},
        "right":{"op":"input","channel":1},
        "wet_l":{"op":"delay","input":"left","frames":18000,"feedback":0.5},
        "wet_r":{"op":"delay","input":"right","frames":18000,"feedback":0.5},
        "Left":{"op":"add","a":"left","b":"wet_l"},
        "Right":{"op":"add","a":"right","b":"wet_r"}
    },"outputs":["Left","Right"]}});
    let mut peer = philoop::Desk::default();
    let mut call = |cmd: Value| peer.request(&cmd, false).unwrap();
    let v = call(json!({"op":"open","path":d.workspace()}));
    let v = call(json!({"op":"add_track","kind":"instrument","token":v["token"],"file":hat}));
    let v = call(json!({"op":"add_clip","token":v["token"],"track":"hat","tick":0}));
    let v = call(json!({"op":"edit","token":v["token"],"edits":[
        {"path":["effects","echo"],"value":echo},
        {"path":["tracks","hat","effects"],"value":["echo"]}
    ]}));
    let v = call(
        json!({"op":"notes","token":v["token"],"clip":"hat.1","set":{"last":
        {"tick":3600,"duration":240,"pitch":60,"velocity":110}}}),
    );
    follow(&mut d, &v["token"]);
    assert_eq!(d.app.song.as_ref().unwrap().frames, BAR as u64);
    let keep = d.dir.path().join("keep.wav");
    d.export_wav(keep.clone());
    d.wait(|a| !a.exporting);
    let kept = wav(&keep);
    assert!(kept.len() > BAR + 4800, "{}", kept.len());
    assert_eq!(kept[..BAR], d.reference()[..]);
    let looped = d.dir.path().join("loop.wav");
    d.app.probes.wav_path = Some(looped.clone());
    d.key(Key::E, Modifiers::COMMAND);
    d.frame(vec![]);
    click(&mut d, "tail-wrap");
    click(&mut d, "export-wav");
    d.wait(|a| !a.exporting);
    let wrapped = wav(&looped);
    assert_eq!(wrapped.len(), BAR);
    compare(&wrapped, &d.looped([0, BAR as u64], 16 * BAR)[15 * BAR..]);
    assert!(kept.len() > 2 * BAR);
    let mut sum = kept[..BAR].to_vec();
    for (i, x) in kept[BAR..].iter().enumerate() {
        sum[i % BAR][0] += x[0];
        sum[i % BAR][1] += x[1];
    }
    for (i, (frame, x)) in wrapped.iter().zip(&sum).enumerate() {
        let silence = philoop_music::length::SILENCE;
        assert!(
            (0..2).all(|c| (frame[c] - x[c]).abs() <= silence),
            "frame {i}"
        );
    }
    assert_eq!(d.app.tail, philoop_music::length::Tail::Wrap);
    let cut = d.dir.path().join("cut.wav");
    d.app.probes.wav_path = Some(cut.clone());
    d.key(Key::E, Modifiers::COMMAND);
    d.frame(vec![]);
    click(&mut d, "tail-cut");
    click(&mut d, "export-wav");
    d.wait(|a| !a.exporting);
    assert_eq!(wav(&cut), kept[..BAR]);
    d.app.set_range(Some([BAR as u64 / 2, BAR as u64 + 4800]));
    let part = d.dir.path().join("part.wav");
    d.export_wav(part.clone());
    d.wait(|a| !a.exporting);
    assert_eq!(wav(&part), kept[BAR / 2..BAR + 4800]);
    let rest = d.dir.path().join("rest.wav");
    d.app.probes.wav_path = Some(rest.clone());
    d.key(Key::E, Modifiers::COMMAND);
    d.frame(vec![]);
    click(&mut d, "tail-keep");
    click(&mut d, "export-wav");
    d.wait(|a| !a.exporting);
    assert_eq!(wav(&rest), kept[BAR / 2..]);
}

fn wav(path: &std::path::Path) -> Vec<[f32; 2]> {
    let samples: Vec<f32> = hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect();
    samples.chunks(2).map(|x| [x[0], x[1]]).collect()
}

#[test]
fn marker_leaves_running_loop_unchanged() {
    let mut d = open();
    let fresh = d.looped([672000, 676096], 8192);
    let before = token(&d);
    d.app.set_range(Some([672000, 676096]));
    d.app.set_repeat(true);
    d.app.play();
    compare(&d.pull(1024), &fresh[..1024]);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["playlist","markers","Last"],"value":28 * 960}
    ]}));
    settle(&mut d, &before);
    assert_eq!(data(&d).playlist.markers["Last"], 28 * 960);
    let last = data(&d).view.markers.iter().find(|m| m.name == "Last");
    assert_eq!(last.map(|m| m.frame), Some(672000));
    compare(&d.pull(3072), &fresh[1024..4096]);
    compare(&d.pull(4096), &fresh[4096..]);
}
