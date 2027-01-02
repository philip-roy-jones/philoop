use super::*;

fn open(dir: TempDir) -> Desktop {
    let app = Studio::start(
        &Context::default(),
        json!({
            "op": "open",
            "path": dir.path().join("test.phlp"),
            "work_root": dir.path().join("Working"),
        }),
        Output::Manual,
    )
    .unwrap();
    let mut d = Desktop { app, dir };
    d.wait(|a| {
        !a.opening() && a.song.is_some() && !a.reloading && !a.pending() && !a.bridge.unsettled()
    });
    d.frame(vec![]);
    d.check();
    d
}

fn close(mut d: Desktop) -> TempDir {
    assert!(!d.draw_frame(vec![], true));
    drop(d.app);
    d.dir
}

fn pitch(d: &Desktop) -> u8 {
    let pages = d.app.song.as_ref().unwrap().pages.as_ref().unwrap();
    pages.playlist.patterns["keys.1"].events["hit"].pitch
}

fn edit_and_play(d: &mut Desktop, next: u8) {
    let old = pages::token(d);
    let command = json!({"op":"notes","clip":"keys.1","set":{
        "hit":{"tick":960,"duration":240,"pitch":next,"velocity":95}
    }});
    let edit = Instant::now();
    assert!(d.app.edit(command), "{}", d.app.status);
    d.app.show_release();
    let preview = edit.elapsed();
    assert_eq!(pitch(d), next);

    let play = Instant::now();
    d.space();
    let mut confirmed = None;
    d.wait(|a| {
        if !a.pending() && !a.reloading && !a.bridge.unsettled() {
            confirmed.get_or_insert_with(|| edit.elapsed());
        }
        !a.play_pending()
    });
    let block = d.pull(128);
    let pcm = play.elapsed();
    d.saved();
    let confirmation = confirmed.unwrap_or_else(|| edit.elapsed());
    assert_ne!(pages::token(d), old);
    assert_eq!(d.status()["token"], pages::token(d));
    assert_eq!(pitch(d), next);
    assert!(d.app.unconfirmed.is_empty());
    d.space();
    assert_eq!(d.pull(128), [[0.; 2]; 128]);

    let expected = d.render(24_128);
    assert!(expected[24_000..].iter().any(|s| s[0].abs() > 1e-5));
    compare(&block, &expected[24_000..]);
    eprintln!(
        "pitch={next} preview={preview:?} edit_to_confirmed={confirmation:?} play_to_pcm={pcm:?}"
    );
}

fn session(extra_notes: &str, pitches: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    fixtures::create(dir.path(), extra_notes).unwrap();
    let unrelated = tempfile::tempdir().unwrap();
    philoop_music::project(&unrelated.path().join("empty.phlp"), json!({"op":"create"})).unwrap();
    let start = Instant::now();
    let mut d = open(dir);
    eprintln!("extra_notes={extra_notes} open={:?}", start.elapsed());
    d.inspect(|_| ());
    d.app.set_range(Some([24_000, 30_000]));
    for &next in pitches {
        edit_and_play(&mut d, next);
    }

    assert!(d.app.dirty());
    let save = Instant::now();
    d.save_song();
    assert!(!d.app.dirty());
    eprintln!("save={:?}", save.elapsed());
    let saved = pages::token(&d);
    let shutdown = Instant::now();
    let dir = close(d);
    eprintln!("close={:?}", shutdown.elapsed());

    let start = Instant::now();
    let d = open(dir);
    eprintln!("reopen={:?}", start.elapsed());
    assert_eq!(pages::token(&d), saved);
    assert_eq!(pitch(&d), *pitches.last().unwrap());
    d.inspect(|_| ());
    let shutdown = Instant::now();
    let dir = close(d);
    eprintln!("reclose={:?}", shutdown.elapsed());
    dir.close().unwrap();
}

#[test]
fn immediate_play_uses_the_edited_note_and_reopening_keeps_it() {
    session("0", &[61, 62]);
}

#[test]
fn notes_sound_while_the_workspace_writer_is_locked() {
    let mut d = Desktop::open("0", Output::Manual);
    let old = pages::token(&d);
    d.app.set_range(Some([24_000, 30_000]));
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(d.app.edit(json!({"op":"notes","clip":"keys.1","set":{
        "hit":{"tick":960,"duration":240,"pitch":65,"velocity":95}
    }})));
    d.app.show_release();
    d.space();
    assert!(!d.app.play_pending());
    let heard = d.pull(128);
    assert!(d.app.pending());
    assert_eq!(d.status()["token"], old);
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    assert_ne!(pages::token(&d), old);
    assert_eq!(pitch(&d), 65);
    let expected = d.render(24_128);
    assert!(heard.iter().any(|s| s[0].abs() > 1e-5));
    compare(&heard, &expected[24_000..]);
}

#[test]
fn a_rejected_note_preview_returns_to_the_verified_song() {
    let mut d = Desktop::open("0", Output::Manual);
    let old = pages::token(&d);
    let original = pitch(&d);
    let expected = d.render(24_128);
    d.app.set_range(Some([24_000, 30_000]));
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT,'rejected'); END; BEGIN IMMEDIATE").unwrap();
    assert!(d.app.edit(json!({"op":"notes","clip":"keys.1","set":{
        "hit":{"tick":960,"duration":240,"pitch":65,"velocity":95}
    }})));
    d.app.show_release();
    d.space();
    assert_ne!(d.pull(128), expected[24_000..]);
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    assert_eq!(pages::token(&d), old);
    assert_eq!(pitch(&d), original);
    assert!(!d.app.unconfirmed.is_empty());
    assert!(!d.app.playing());
    d.space();
    compare(&d.pull(128), &expected[24_000..]);
}

#[test]
fn undo_and_redo_preview_while_the_writer_is_busy() {
    let mut d = Desktop::open("0", Output::Manual);
    let old = pages::token(&d);
    let original = pitch(&d);
    let expected = d.render(24_128);
    d.app.set_range(Some([24_000, 30_000]));
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(d.app.edit(json!({"op":"notes","clip":"keys.1","set":{
        "hit":{"tick":960,"duration":240,"pitch":67,"velocity":95}
    }})));
    d.app.show_release();
    assert_eq!(pitch(&d), 67);
    d.app.reverse_history(true);
    d.app.show_release();
    assert_eq!(pitch(&d), original);
    d.space();
    compare(&d.pull(128), &expected[24_000..]);
    assert!(d.app.pending());
    assert_eq!(d.status()["token"], old);
    d.space();
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    assert!(!d.app.dirty());
    assert!(d.app.unconfirmed.is_empty());
    assert_ne!(pages::token(&d), old);

    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    d.app.reverse_history(false);
    d.app.show_release();
    assert_eq!(pitch(&d), 67);
    d.space();
    let block = d.pull(128);
    assert_ne!(block, expected[24_000..]);
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    assert!(d.app.song.as_ref().unwrap().checkpoint.is_some());
    compare(&block, &d.render(24_128)[24_000..]);
    assert!(d.app.unconfirmed.is_empty());
}

#[test]
fn save_pressed_during_a_burst_persists_the_latest_preview() {
    let mut d = Desktop::open("0", Output::Manual);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for next in [61, 62, 63] {
        assert!(d.app.edit(json!({"op":"notes","clip":"keys.1","set":{
            "hit":{"tick":960,"duration":240,"pitch":next,"velocity":95}
        }})));
        d.app.show_release();
        assert_eq!(pitch(&d), next);
    }
    d.key(Key::S, Modifiers::COMMAND);
    d.check();
    assert!(d.app.save_request.is_some());
    assert!(d.app.pending());
    db.execute_batch("ROLLBACK").unwrap();
    drop(db);
    d.wait(|a| !a.pending() && !a.bridge.unsettled() && !a.saving && a.save_request.is_none());
    d.check();
    assert!(d.app.unconfirmed.is_empty());
    assert!(!d.app.dirty());
    let saved = pages::token(&d);
    let mut d = open(close(d));
    assert_eq!(pitch(&d), 63);
    assert_eq!(pages::token(&d), saved);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    d.app.reverse_history(true);
    d.app.show_release();
    assert_eq!(pitch(&d), 62);
    assert_eq!(pages::token(&d), saved);
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    assert!(d.app.unconfirmed.is_empty());
}

#[test]
#[ignore = "release measurements, run alone with --nocapture"]
fn edit_latency() {
    edit_sequence("5000");
}

fn edit_sequence(extra_notes: &str) {
    let mut d = Desktop::open(extra_notes, Output::Manual);
    d.inspect(|_| ());
    for (kind, command) in [
        (
            "marker",
            json!({"op":"arrange","edits":[{"path":["playlist","markers","Verse"],"value":960}]}),
        ),
        (
            "add",
            json!({"op":"notes","clip":"keys.1","set":{"extra":{"tick":960,"duration":240,"pitch":66,"velocity":95}}}),
        ),
        (
            "move",
            json!({"op":"notes","clip":"keys.1","set":{"extra":{"tick":1200,"duration":480,"pitch":66,"velocity":95}}}),
        ),
        (
            "remove",
            json!({"op":"notes","clip":"keys.1","remove":["extra"]}),
        ),
        ("undo", json!({"op":"undo"})),
        ("redo", json!({"op":"redo"})),
        (
            "mute",
            json!({"op":"track","track":"reference","mute":true}),
        ),
        (
            "place",
            json!({"op":"move_clip","clip":"keys.1","tick":960}),
        ),
        ("tempo", json!({"op":"tempo","bpm":90})),
        (
            "audio",
            json!({"op":"arrange","edits":[{"path":["clips","moving","span"],"frames":[32000,56000]}]}),
        ),
    ] {
        let old = pages::token(&d);
        let started = Instant::now();
        assert!(d.app.edit(command), "{}", d.app.status);
        d.app.show_release();
        let preview = started.elapsed();
        let start = match kind {
            "mute" => 0,
            "move" | "remove" | "undo" | "redo" => 30_000,
            "place" => 48_000,
            "tempo" => 64_000,
            "audio" => 32_000,
            _ => 24_000,
        };
        d.app.set_range(Some([start, start + 4096]));
        let play = Instant::now();
        d.space();
        d.wait(|a| !a.play_pending());
        let block = d.pull(128);
        let pcm = play.elapsed();
        d.saved();
        let confirmation = started.elapsed();
        assert_ne!(pages::token(&d), old, "{kind} {}", d.app.pages.failed);
        assert!(d.app.unconfirmed.is_empty());
        d.space();
        assert_eq!(d.pull(128), [[0.; 2]; 128]);
        compare(&block, &d.render(start + 128)[start as usize..]);
        eprintln!("edit={kind} preview={preview:?} edit_to_confirmed={confirmation:?} play_to_pcm={pcm:?}");
    }
}

fn lane_edit(d: &mut Desktop, kind: &str, command: Value, audible: [bool; 2]) {
    let old = pages::token(d);
    let started = Instant::now();
    assert!(d.app.edit(command), "{kind}: {}", d.app.status);
    d.app.show_release();
    let preview = started.elapsed();
    let play = Instant::now();
    d.space();
    d.wait(|a| !a.play_pending());
    let block = d.pull(128);
    let pcm = play.elapsed();
    d.saved();
    let confirmation = started.elapsed();
    assert_ne!(pages::token(d), old, "{kind}: {}", d.app.pages.failed);
    assert!(d.app.unconfirmed.is_empty());
    d.space();
    assert_eq!(d.pull(128), [[0.; 2]; 128]);
    eprintln!(
        "lane={kind} preview={preview:?} edit_to_confirmed={confirmation:?} play_to_pcm={pcm:?}"
    );
    for (channel, heard) in audible.into_iter().enumerate() {
        assert_eq!(
            block.iter().any(|s| s[channel].abs() > 1e-5),
            heard,
            "{kind} channel {channel}"
        );
    }
    compare(&block, &d.render(24_128)[24_000..]);
}

fn lane_sequence(extra_notes: &str) {
    let dir = tempfile::tempdir().unwrap();
    fixtures::create(dir.path(), extra_notes).unwrap();
    let mut d = open(dir);
    d.inspect(|_| ());
    let data = |d: &Desktop| {
        let pages = d.app.song.as_ref().unwrap().pages.as_ref().unwrap();
        json!({"rows":pages.playlist.rows, "picker":pages.score["playlist"]["picker"]})
    };
    let pages = d.app.song.as_ref().unwrap().pages.as_ref().unwrap();
    let order = &pages.view.playlist_order;
    let keys = order.iter().position(|id| id == "keys").unwrap() + 1;
    let guide = order.iter().position(|id| id == "reference").unwrap() + 1;
    let top = if order.iter().position(|id| id == "tape").unwrap() + 1 < guide {
        "clip:guide"
    } else {
        "clip:moving"
    };
    d.app.set_range(Some([24_000, 30_000]));
    for (kind, command, heard) in [
        (
            "name",
            json!({"op":"lane","row":keys,"name":"Keys A"}),
            [true, true],
        ),
        (
            "color",
            json!({"op":"lane","row":keys,"color":"#53d09c"}),
            [true, true],
        ),
        ("picker", json!({"op":"move_card","card":top}), [true, true]),
        ("undo", json!({"op":"undo"}), [true, true]),
        ("redo", json!({"op":"redo"}), [true, true]),
        (
            "mute",
            json!({"op":"lane","row":keys,"mute":true}),
            [false, true],
        ),
        (
            "solo",
            json!({"op":"lane","row":keys,"solo":true}),
            [true, false],
        ),
        (
            "unsolo",
            json!({"op":"lane","row":keys,"solo":false}),
            [false, true],
        ),
        (
            "unmute",
            json!({"op":"lane","row":keys,"mute":false}),
            [true, true],
        ),
        ("remute", json!({"op":"undo"}), [false, true]),
    ] {
        lane_edit(&mut d, kind, command, heard);
    }
    let saved = data(&d);
    assert_eq!(saved["rows"][keys.to_string()]["name"], "Keys A");
    assert_eq!(saved["rows"][keys.to_string()]["mute"], true);
    assert!(saved["picker"][top].is_u64());
    d.save_song();
    let mut d = open(close(d));
    assert_eq!(data(&d), saved);
    d.inspect(|_| ());
    d.app.set_range(Some([24_000, 30_000]));
    lane_edit(
        &mut d,
        "reopened",
        json!({"op":"lane","row":keys,"mute":false}),
        [true, true],
    );
}

#[test]
fn lane_and_picker_previews_match_saved_playback() {
    lane_sequence("0");
}

#[test]
#[ignore = "50,000-note lane benchmark, run alone with --nocapture"]
fn lane_latency() {
    lane_sequence("50000");
}

#[test]
#[ignore = "release measurements, run alone with --nocapture"]
fn project_latency() {
    for extra_notes in ["0", "1000", "5000"] {
        session(extra_notes, &[61, 62, 61, 62, 61]);
    }
}

#[test]
#[ignore = "50,000-note release benchmark, run alone with --nocapture"]
fn large_project_round_trip() {
    session("50000", &[61, 62, 61, 62, 61]);
    edit_sequence("50000");
}

/// The song token follows the playback worker. The bridge separately
/// delivers the verified edit receipt. Poll both without a fixed frame sleep.
#[test]
#[ignore = "120 edits on a 50,000-note project, run alone in release with --nocapture"]
fn confirmation_tails() {
    let dir = tempfile::tempdir().unwrap();
    fixtures::create(dir.path(), "50000").unwrap();
    let mut d = open(dir);
    let initial = pages::token(&d);
    let (project, base) = initial.rsplit_once('.').unwrap();
    let base = base.parse::<u64>().unwrap();
    let view = &d.app.song.as_ref().unwrap().pages.as_ref().unwrap().view;
    let row = view
        .playlist_order
        .iter()
        .position(|id| id == "reference")
        .unwrap()
        + 1;
    let first = view.picker.audio[0].clone();
    let second = view.picker.audio[1].clone();
    d.app.set_range(Some([0, 4096]));
    d.app.set_repeat(true);
    d.space();
    assert!(d.pull(128).iter().any(|s| s[0] != 0.));
    let mut samples = Vec::with_capacity(120);
    let mut old_pitch = 60;
    for cycle in 0..20 {
        let even = cycle % 2 == 0;
        let tick = if even { 1200 } else { 1080 };
        let card = if even { &second } else { &first };
        let next = if even { 65 } else { 62 };
        let bpm = if even { 96 } else { 100 };
        let gain = if even { 0.5 } else { 0.75 };
        let notes = |pitch: u8| {
            json!({"op":"notes","clip":"keys.1","set":{
                "hit":{"tick":tick,"duration":240,"pitch":pitch,"velocity":95}
            }})
        };
        for (kind, cmd) in [
            ("move", notes(old_pitch)),
            ("picker", json!({"op":"move_card","card":card})),
            ("lane", json!({"op":"lane","row":row,"mute":even})),
            ("pitch", notes(next)),
            ("tempo", json!({"op":"tempo","bpm":bpm})),
            ("fader", Value::Null),
        ] {
            let index = samples.len() + 1;
            let expected = format!("{project}.{}", base + index as u64);
            if kind == "fader" {
                d.grab();
                d.ride("backing", gain);
                d.pull(128);
            }
            let start = Instant::now();
            if kind == "fader" {
                d.let_go("backing", gain);
            } else {
                assert!(d.app.edit(cmd), "{kind}: {}", d.app.status);
                d.app.show_release();
            }
            let elapsed = || start.elapsed().as_micros() as u64;
            let preview = elapsed();
            let mut receipt = None;
            let mut playback = None;
            let confirmed = loop {
                d.app.receive();
                d.check();
                let now = elapsed();
                if !d.app.bridge.unsettled() {
                    receipt.get_or_insert(now);
                }
                if d.app.song.as_ref().unwrap().token == expected {
                    playback.get_or_insert(now);
                }
                if !d.app.pending() && !d.app.reloading && !d.app.bridge.unsettled() {
                    break now;
                }
                assert!(now < 60_000_000, "{kind}: {}", d.app.status);
                thread::yield_now();
            };
            assert_eq!(pages::token(&d), expected, "{kind}: {}", d.app.pages.failed);
            assert!(d.app.unconfirmed.is_empty());
            let state = d.status();
            assert_eq!(state["token"], expected);
            assert_eq!(state["pending"], 0);
            if kind == "fader" {
                assert_eq!(
                    d.inspect(|s| s.object("tracks", "backing")["value"]["gain"].clone()),
                    gain
                );
            } else {
                assert_eq!(state["saved"], state["version"]);
            }
            assert_eq!(state["playing"], true);
            assert_eq!(state["failed"], false);
            assert!(d.pull(128).iter().any(|s| s[0] > 0.));
            let timing = [preview, playback.unwrap(), receipt.unwrap(), confirmed];
            samples.push(timing);
            eprintln!(
                "confirmation {}",
                json!({
                    "kind":kind,"index":index,"preview_us":preview,
                    "playback_us":timing[1],"receipt_us":timing[2],"confirmed_us":confirmed
                })
            );
        }
        old_pitch = next;
        let song = d.app.song.as_ref().unwrap();
        let data = song.pages.as_ref().unwrap();
        assert_eq!(data.playlist.patterns["keys.1"].events["hit"].tick, tick);
        assert_eq!(pitch(&d), next);
        assert_eq!(&data.view.picker.audio[0], card);
        assert_eq!(
            data.score["playlist"]["rows"][row.to_string()]["mute"] == true,
            even
        );
        assert_eq!(data.clock.tick_frame(960).unwrap(), 2_880_000 / bpm);
        assert_eq!(song.tracks[0].gain, gain as f32);
    }
    assert_eq!(samples.len(), 120);
    d.space();
    assert_eq!(d.pull(128), [[0.; 2]; 128]);
    let token = pages::token(&d);
    let start = Instant::now();
    d.save_song();
    let save = start.elapsed();
    assert!(!d.app.dirty() && d.app.unconfirmed.is_empty());
    let dir = close(d);
    let start = Instant::now();
    let d = open(dir);
    let reopen = start.elapsed();
    assert_eq!(pages::token(&d), token);
    assert_eq!(d.status()["token"], token);
    assert_eq!(pitch(&d), old_pitch);
    let song = d.app.song.as_ref().unwrap();
    let data = song.pages.as_ref().unwrap();
    assert_eq!(data.playlist.patterns["keys.1"].events["hit"].tick, 1080);
    assert_eq!(data.view.picker.audio[0], first);
    assert_ne!(
        data.score["playlist"]["rows"][row.to_string()]["mute"],
        true
    );
    assert_eq!(data.clock.tick_frame(960).unwrap(), 28_800);
    assert_eq!(song.tracks[0].gain, 0.75);
    let stats = |index: usize| {
        let mut values: Vec<_> = samples.iter().map(|v| v[index]).collect();
        values.sort_unstable();
        let at = |p: usize| values[(p * values.len()).div_ceil(100) - 1];
        json!({"p50":at(50),"p95":at(95),"p99":at(99),"max":at(100)})
    };
    eprintln!(
        "confirmation_summary {}",
        json!({
            "n":samples.len(),"preview_us":stats(0),"playback_us":stats(1),
            "receipt_us":stats(2),"confirmed_us":stats(3),
            "save_us":save.as_micros() as u64,"reopen_us":reopen.as_micros() as u64
        })
    );
}
