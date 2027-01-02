use super::*;

fn visible(d: &Desktop) -> &authoring_bridge::Pages {
    d.app.song.as_ref().unwrap().pages.as_ref().unwrap()
}

fn audition(d: &mut Desktop, edits: &[Value], frame: u64) -> Vec<[f32; 2]> {
    let token = pages::token(d);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for cmd in edits {
        let accepted =
            if let (Some(track), Some(gain)) = (cmd["track"].as_str(), cmd["gain"].as_f64()) {
                let control = crate::editor::Parameter::Track(
                    track.into(),
                    philoop_music::parameter::Strip::Gain,
                );
                let base = visible(d).score["tracks"][track]["gain"]
                    .as_f64()
                    .unwrap_or(1.);
                control.finish(&mut d.app, base, gain)
            } else {
                d.app.edit(cmd.clone())
            };
        assert!(accepted, "{cmd}: {}", d.app.status);
        d.app.show_release();
    }
    d.app.set_range(Some([frame, frame + 4096]));
    d.space();
    let heard = d.pull(128);
    assert!(!d.app.play_pending(), "{}", d.app.status);
    assert!(d.app.pending());
    assert_eq!(d.status()["token"], token);
    assert_eq!(pages::token(d), token);
    db.execute_batch("ROLLBACK").unwrap();
    heard
}

fn check_release(edits: &[Value], frame: u64, check: impl Fn(&authoring_bridge::Pages)) {
    let mut d = Desktop::open("0", Output::Manual);
    let before = d.render(frame + 128);
    let old = pages::token(&d);
    let heard = audition(&mut d, edits, frame);
    check(visible(&d));
    assert_ne!(heard, before[frame as usize..]);
    d.saved();
    assert!(d.app.unconfirmed.is_empty(), "{}", d.app.pages.failed);
    let (id, sequence) = old.rsplit_once('.').unwrap();
    let expected = sequence.parse::<usize>().unwrap() + edits.len();
    assert_eq!(pages::token(&d), format!("{id}.{expected}"));
    assert_eq!(d.status()["token"], pages::token(&d));
    check(visible(&d));
    compare(&heard, &d.render(frame + 128)[frame as usize..]);
}

#[test]
fn tempo_and_marker_share_the_audible_grid_before_confirmation() {
    check_release(
        &[
            json!({"op":"arrange","edits":[{"path":["playlist","markers","Verse"],"value":960}]}),
            json!({"op":"tempo","bpm":90}),
        ],
        32_000,
        |pages| {
            assert_eq!(pages.playlist.markers["Verse"], 960);
            assert_eq!(pages.view.markers[0].frame, 32_000);
            assert_eq!(pages.view.miniatures["keys.1"][0].0, 32_000);
        },
    );
}

#[test]
fn fader_and_mute_are_audible_while_the_writer_is_locked() {
    check_release(
        &[
            json!({"op":"track","track":"tape","gain":0.25}),
            json!({"op":"track","track":"reference","mute":true}),
        ],
        0,
        |pages| {
            assert_eq!(pages.score["tracks"]["tape"]["gain"], 0.25);
            assert_eq!(pages.score["tracks"]["reference"]["mute"], true);
        },
    );
}

#[test]
fn rapid_strip_releases_keep_the_playlist_and_exact_undo_steps() {
    use philoop_music::parameter::Strip;
    let mut d = Desktop::open("0", Output::Manual);
    let db = rusqlite::Connection::open(d.workspace()).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let old = pages::token(&d);
    let clips = visible(&d).view.clips.as_ptr();
    for (id, strip, from, to) in [
        ("backing", Strip::Gain, 1., 0.75),
        ("keys", Strip::Pan, -1., 0.5),
        ("backing", Strip::Gain, 0.75, 0.25),
        ("keys", Strip::Pan, 0.5, 0.),
        ("backing", Strip::Gain, 0.25, 1.),
    ] {
        let control = crate::editor::Parameter::Track(id.into(), strip);
        assert!(control.finish(&mut d.app, from, to));
        d.app.show_release();
        let p = visible(&d);
        assert_eq!(p.view.clips.as_ptr(), clips);
        let expected = philoop::PlaylistView::new(&p.clock, &p.score).unwrap();
        assert_eq!(p.view.master, expected.master);
        for (row, other) in p.view.tracks.iter().zip(&expected.tracks) {
            assert_eq!(row.strip, other.strip);
        }
    }
    assert!(visible(&d).score["tracks"]["backing"].get("gain").is_none());
    assert!(visible(&d).score["tracks"]["keys"].get("pan").is_none());
    d.app.reverse_history(true);
    d.app.show_release();
    assert_eq!(visible(&d).view.master.gain, 0.25);
    assert_eq!(pages::token(&d), old);
    db.execute_batch("ROLLBACK").unwrap();
    d.saved();
    let (id, sequence) = old.rsplit_once('.').unwrap();
    let expected = sequence.parse::<u64>().unwrap() + 6;
    assert_eq!(pages::token(&d), format!("{id}.{expected}"));
    assert!(d.app.unconfirmed.is_empty());
    let saved = philoop::snapshot(&d.workspace(), None).unwrap();
    assert_eq!(saved["score"]["tracks"], visible(&d).score["tracks"]);
}

#[test]
fn new_tracks_and_builtin_effects_can_be_edited_before_the_first_write() {
    check_release(
        &[
            json!({"op":"add_track","kind":"bus","id":"room","name":"Room"}),
            json!({"op":"add_track","kind":"audio","id":"tape2","name":"Tape 2"}),
            json!({"op":"add_track","kind":"instrument","id":"pad","name":"Pad"}),
            json!({"op":"add_effect","track":"tape","kind":"gain","slot":1}),
            json!({"op":"replace_effect","track":"tape","kind":"lowpass","slot":1}),
        ],
        0,
        |pages| {
            assert_eq!(pages.score["tracks"]["room"]["kind"], "bus");
            assert_eq!(pages.score["tracks"]["tape2"]["kind"], "audio");
            assert!(pages.playlist.samplers.contains_key("pad"));
            assert_eq!(pages.score["effects"]["lowpass"]["op"], "patch");
        },
    );
}

#[test]
fn existing_sample_pitch_is_audible_before_confirmation() {
    check_release(
        &[json!({"op":"sampler","track":"keys","pitch_cents":700})],
        24_000,
        |pages| assert_eq!(pages.playlist.samplers["keys"].pitch_cents, 700),
    );
}

#[test]
fn moved_clip_starts_at_the_new_beat_before_confirmation() {
    check_release(
        &[json!({"op":"move_clip","clip":"keys.1","tick":960})],
        48_000,
        |pages| {
            assert_eq!(pages.playlist.placements["keys.1"].tick, 960);
            assert_eq!(pages.view.miniatures["keys.1"][0].0, 48_000);
        },
    );
}

fn move_tape() -> Value {
    json!({"op":"arrange","edits":[{"path":["clips","moving","span"],"frames":[48000,72000]}]})
}

fn check_tape(pages: &authoring_bridge::Pages, start: u64) {
    let tape = pages.view.audio.iter().find(|a| a.id == "moving").unwrap();
    let span = [start, start + 24_000];
    assert_eq!([tape.start, tape.end], span);
    assert_eq!(pages.score["clips"]["moving"]["span"], json!(span));
}

#[test]
fn moving_an_audio_clip_plays_its_take_at_the_new_start_before_confirmation() {
    check_release(&[move_tape()], 48_000, |pages| check_tape(pages, 48_000));
}

fn move_and_retime() -> [Value; 3] {
    [
        move_tape(),
        json!({"op":"move_clip","clip":"keys.1","tick":960}),
        json!({"op":"tempo","bpm":90}),
    ]
}

#[test]
fn changing_tempo_after_moves_keeps_midi_and_audio_in_sync_before_confirmation() {
    check_release(&move_and_retime(), 64_000, |pages| {
        assert_eq!(pages.score["tempo"], json!([[0, 90]]));
        assert_eq!(pages.playlist.placements["keys.1"].tick, 960);
        assert_eq!(pages.view.miniatures["keys.1"][0].0, 64_000);
        check_tape(pages, 64_000);
    });
}

fn notes() -> [Value; 3] {
    let set = |key: &str, pitch| {
        json!({"op":"notes","clip":"keys.1","set":{
            key:{"tick":960,"duration":240,"pitch":pitch,"velocity":95}
        }})
    };
    [set("hit", 65), set("added", 68), set("added", 70)]
}

#[test]
fn stacked_piano_roll_edits_play_the_latest_version_together() {
    check_release(&notes(), 24_000, |pages| {
        let events = &pages.playlist.patterns["keys.1"].events;
        assert_eq!(events["hit"].pitch, 65);
        assert_eq!(events["added"].pitch, 70);
    });
}

fn check_rejection(edits: &[Value], frame: u64) {
    let mut d = Desktop::open("0", Output::Manual);
    let old = pages::token(&d);
    let original = visible(&d).score.clone();
    let expected = d.render(frame + 128);
    rusqlite::Connection::open(d.workspace()).unwrap()
        .execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT,'rejected'); END;")
        .unwrap();
    let heard = audition(&mut d, edits, frame);
    assert_ne!(heard, expected[frame as usize..]);
    assert_ne!(visible(&d).score, original);
    d.saved();
    assert_eq!(pages::token(&d), old);
    assert_eq!(visible(&d).score, original);
    assert!(!d.app.playing());
    assert_eq!(d.app.unconfirmed.len(), edits.len());
    for (i, edit) in edits.iter().enumerate() {
        assert_eq!(&d.app.unconfirmed[i]["edit"], edit);
        assert_eq!(d.app.unconfirmed[i]["retry"], i == 0);
    }
    d.app.set_range(Some([frame, frame + 4096]));
    d.space();
    compare(&d.pull(128), &expected[frame as usize..]);
}

#[test]
fn rejected_first_edit_rolls_back_the_whole_audible_chain() {
    let mut edits = notes().to_vec();
    edits.push(json!({"op":"track","track":"keys","gain":0.25}));
    check_rejection(&edits, 24_000);
}

#[test]
fn rejected_move_removes_both_clips_from_the_previewed_tempo_grid() {
    check_rejection(&move_and_retime(), 64_000);
}
