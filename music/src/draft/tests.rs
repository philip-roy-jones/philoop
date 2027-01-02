use super::*;
use std::time::{Duration, Instant};

fn song(path: &Path) -> Result<Session> {
    project(
        path,
        json!({"op":"create",
            "project":{"format":"philoop.graph/1","rate":48000,"frames":1,"output":"tone",
            "nodes":{"tone":{"op":"patch","graph":{
                "nodes":{"half":{"op":"control","value":0.5}},"outputs":["half","half"]}}}},
            "score":{"tempo":[[0,120]],"tracks":{"backing":{}},"clips":{},"notes":{},
                "regions":{},"takes":{},"effects":{},"instruments":{},"playlist":{}}
        }),
    )?;
    Session::open_native(path, "playback", Stop::default())
}

fn wait_for(session: &mut Session, seq: u64) -> Result<()> {
    let start = Instant::now();
    while session.store.seq < seq {
        for event in session.poll() {
            ensure!(event["kind"] != "error", "{event}");
        }
        ensure!(start.elapsed().as_secs() < 5, "missing receipt {seq}");
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn gain(level: f64) -> Value {
    json!({"path":["tracks","backing","gain"],"value":level})
}

fn sampler_song(path: &Path) -> Result<Session> {
    let sample = path.with_file_name("glass.wav");
    let mut wav = hound::WavWriter::create(
        &sample,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for _ in 0..48000 {
        wav.write_sample(8192i16)?;
    }
    wav.finalize()?;
    project(
        path,
        json!({"op":"create","files":{"glass.wav":philoop_engine::batch::sha(&sample)?},
            "score":{"tempo":[[0,120]],"takes":{"Glass":"glass.wav"},
            "tracks":{"keys":{"kind":"instrument","name":"Keys","position":0}},
            "playlist":{"samplers":{"keys":{"take":"Glass","frames":48000}},
            "patterns":{"p":{"name":"Keys","events":{
                "hit":{"tick":960,"duration":240,"pitch":60,"velocity":90},
                "last":{"tick":3600,"duration":240,"pitch":60,"velocity":85}
            }}},"placements":{"one":{"pattern":"p","tick":0,"track":"keys"}}}
        }}),
    )?;
    Session::open_native(path, "playback", Stop::default())
}

#[test]
fn retimed_triggers_survive_inspection_another_edit_and_audio_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = sampler_song(&dir.path().join("song.phlp"))?;
    let original = s.score.raw.clone();
    let base = s.store.token();
    s.prepare(128, Output::Manual, Registry::default())?;
    s.preview_edit(
        &base,
        "move",
        None,
        &[json!({"path":["playlist","placements","one","tick"],"value":960})],
    )?;
    s.preview_edit(
        &base,
        "tempo",
        Some("move"),
        &[json!({"path":["tempo"],"value":[[0,90]]})],
    )?;
    assert!(s.score.pending_spans);
    let hit = "@pattern/one/hit";
    let last = "@pattern/one/last";
    assert_eq!(s.object("clips", hit)["span"][0], 64000);
    let compare = |s: &Session| -> Result<()> {
        let fresh = s
            .score
            .preview_edits(&[json!({"path":["tempo"],"value":[[0,90]]})])?;
        for id in [hit, last] {
            assert_eq!(s.object("clips", id)["value"], fresh.raw["clips"][id]);
        }
        Ok(())
    };
    compare(&s)?;
    s.preview_edit(
        &base,
        "pitch",
        Some("tempo"),
        &[json!({
            "path":["playlist","patterns","p","events","last","pitch"], "value":67
        })],
    )?;
    compare(&s)?;
    s.release();
    s.prepare(128, Output::Manual, Registry::default())?;
    s.command(json!({"op":"play","epoch":0}))?;
    let samples = s.pull(64512)?;
    assert!(samples[..64000].iter().all(|x| x[0] == 0.));
    assert!(samples[64000..].iter().any(|x| x[0] != 0.));
    s.discard_edits();
    s.score.materialize_spans();
    assert_eq!(s.score.raw, original);
    Ok(())
}

#[test]
fn lane_gates_follow_pitch_tempo_solo_and_rollback_without_replacing_the_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let mut s = sampler_song(&path)?;
    let original = s.score.authored();
    let base = s.store.token();
    s.prepare(128, Output::Manual, Registry::default())?;
    let hit = "@pattern/one/hit";
    let mute = [json!({"path":["playlist","rows","1"],"value":{"mute":true}})];
    s.preview_edit(&base, "mute", None, &mute)?;
    assert!(s.drafts.inline());
    assert!(s.score.gated_clip(hit));
    assert!(s.object("clips", hit).is_null());
    assert_eq!(
        store::checked_timing(
            &path.canonicalize()?,
            s.store.stamp.unwrap(),
            "mute",
            &s.drafts.queue[0].edits
        ),
        Some(s.score.frames)
    );
    s.preview_edit(
        &base,
        "pitch",
        Some("mute"),
        &[json!({"path":["playlist","patterns","p","events","hit","pitch"],"value":64})],
    )?;
    s.preview_edit(
        &base,
        "tempo",
        Some("pitch"),
        &[json!({"path":["tempo"],"value":[[0,90]]})],
    )?;
    assert!(s.drafts.inline() && s.score.pending_spans);
    s.command(json!({"op":"play","epoch":0}))?;
    assert!(s.pull(32512)?.iter().all(|frame| *frame == [0.; 2]));
    s.preview_edit(
        &base,
        "solo",
        Some("tempo"),
        &[json!({"path":["playlist","rows","1","solo"],"value":true})],
    )?;
    assert!(s.drafts.inline());
    assert_eq!(s.object("clips", hit)["span"][0], 32000);
    assert!(s.pull(1024)?.iter().any(|frame| frame[0] != 0.));
    s.skip_edit("solo");
    assert!(s.score.gated_clip(hit));
    assert_eq!(s.pull(1024)?[1023], [0.; 2]);
    s.discard_edits();
    assert_eq!(s.score.authored(), original);
    assert!(s.pull(1024)?.iter().any(|frame| frame[0] != 0.));
    Ok(())
}

#[test]
fn a_graph_reopened_while_muted_never_plays_a_cached_hit_until_unmuted() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = sampler_song(&dir.path().join("song.phlp"))?;
    let base = s.store.token();
    s.prepare(128, Output::Manual, Registry::default())?;
    s.preview_edit(
        &base,
        "off",
        None,
        &[json!({"path":["playlist","rows"],"value":{"1":{"mute":true}}})],
    )?;
    assert!(s.score.gated_clip("@pattern/one/hit"));
    s.release();
    s.prepare(128, Output::Manual, Registry::default())?;
    s.preview_edit(
        &base,
        "pitch",
        Some("off"),
        &[json!({"path":["playlist","patterns","p","events","hit","pitch"],"value":65})],
    )?;
    s.command(json!({"op":"play","epoch":0}))?;
    assert!(s.pull(24576)?.iter().all(|frame| *frame == [0.; 2]));
    s.preview_edit(
        &base,
        "on",
        Some("pitch"),
        &[json!({"path":["playlist","rows","1","mute"]})],
    )?;
    assert!(s.has_preview("on"));
    assert!(s.pull(1024)?.iter().any(|frame| frame[0] != 0.));
    Ok(())
}

#[test]
fn a_muted_song_reopens_with_an_inline_first_unmute_for_audio_and_sampler_hits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let base = sampler_song(&path)?.store.token();
    project(
        &path,
        json!({"op":"edit","expected":base,"actor":"musician","edits":[
            {"path":["playlist","rows","1"],"value":{"mute":true}},
            {"path":["tracks","bed"],"value":{"kind":"audio","name":"Bed","position":1}},
            {"path":["clips","loop"],"value":{"track":"bed","take":"Glass","span":[0,20000],"row":1}}
        ]}),
    )?;
    let mut s = Session::open_native(&path, "playback", Stop::default())?;
    let base = s.store.token();
    let hit = "@pattern/one/hit";
    assert!(s.object("clips", hit).is_null());
    assert!(s.score.gated_clip(hit));
    s.prepare(128, Output::Manual, Registry::default())?;
    s.command(json!({"op":"play","epoch":0}))?;
    assert!(s.pull(1024)?.iter().all(|frame| *frame == [0.; 2]));
    s.preview_edit(
        &base,
        "enable",
        None,
        &[json!({"path":["playlist","rows","1","mute"]})],
    )?;
    assert!(s.drafts.inline());
    assert_eq!(s.object("clips", hit)["span"][0], 24000);
    let heard = s.pull(24576)?;
    assert!(heard[..1024].iter().any(|frame| frame[0] != 0.));
    assert!(heard[24000..].iter().any(|frame| frame[0] != 0.));
    s.discard_edits();
    assert!(s.pull(1024)?[1023][0] == 0.);
    Ok(())
}

#[test]
fn dormant_overflow_never_blocks_preparation_or_authorizes_an_invalid_unmute() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let base = sampler_song(&path)?.store.token();
    let notes: serde_json::Map<String, Value> = (0
        ..=philoop_engine::session::MAX_SIMULTANEOUS_EVENTS)
        .map(|id| {
            (
                id.to_string(),
                json!({"tick":0,"duration":240,"pitch":60,"velocity":100}),
            )
        })
        .collect();
    project(
        &path,
        json!({"op":"edit","expected":base,"actor":"musician","edits":[
            {"path":["playlist","rows","1"],"value":{"mute":true}},
            {"path":["playlist","patterns","p","events"],"value":notes}
        ]}),
    )?;
    let mut s = Session::open_native(&path, "playback", Stop::default())?;
    let base = s.store.token();
    s.prepare(128, Output::Manual, Registry::default())?;
    assert!(!s.audio.as_ref().unwrap().retains_gates());
    let on = [json!({"path":["playlist","rows","1","mute"]})];
    s.preview_edit(&base, "enable", None, &on)?;
    assert!(!s.has_preview("enable"));
    assert!(
        store::checked_timing(&path.canonicalize()?, s.store.stamp.unwrap(), "enable", &on)
            .is_none()
    );
    assert_eq!(s.score.raw["playlist"]["rows"]["1"]["mute"], true);
    Ok(())
}

#[test]
fn lane_labels_and_picker_numbers_round_trip_with_missing_maps() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = sampler_song(&dir.path().join("song.phlp"))?;
    let base = s.store.token();
    let original = s.score.authored();
    s.preview_edit(
        &base,
        "name",
        None,
        &[json!({"path":["playlist","rows","1"],"value":{"name":"Glass","color":"#102040"}})],
    )?;
    s.preview_edit(
        &base,
        "card",
        Some("name"),
        &[json!({"path":["playlist","picker","midi:p"],"value":42})],
    )?;
    assert!(s.drafts.inline());
    assert_eq!(s.score.raw["playlist"]["picker"]["midi:p"], 42);
    s.skip_edit("card");
    assert_eq!(
        s.score.raw["playlist"]["picker"],
        original["playlist"]["picker"]
    );
    assert_eq!(s.score.raw["playlist"]["rows"]["1"]["name"], "Glass");
    s.discard_edits();
    assert_eq!(s.score.authored(), original);
    Ok(())
}

#[test]
fn a_confirmed_note_leaves_the_next_pitch_audible_and_reversible() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let first = project(
        &path,
        json!({"op":"create","score":{
            "tempo":[[0,120]],"tracks":{"keys":{"kind":"instrument","name":"Keys","position":0}},
            "playlist":{"samplers":{"keys":{}},"patterns":{"p":{"name":"Keys","events":{
                "hit":{"tick":0,"duration":240,"pitch":60,"velocity":90}
            }}},"placements":{"one":{"pattern":"p","tick":0,"track":"keys"}}}
        }}),
    )?;
    let mut s = Session::open_native(&path, "playback", Stop::default())?;
    let base = first["token"].as_str().unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let set = |pitch: u8| {
        json!({"path":["playlist","patterns","p","events","hit"],
        "value":{"tick":0,"duration":240,"pitch":pitch,"velocity":90}})
    };
    s.preview_edit(base, &id, None, &[set(64)])?;
    s.preview_edit(base, "second", Some(&id), &[set(67)])?;
    assert!(s.drafts.inline());
    assert_eq!(s.drafts.queue.len(), 2);
    let editor = ProjectEditor::default();
    let result = editor.commit_delta(
        &path,
        &json!({"op":"notes","token":base,"operation_id":id}),
        "author",
        None,
        |_, _| Ok(vec![set(64)]),
    )?;
    assert!(result.is_some());
    wait_for(&mut s, 1)?;
    assert!(s.has_preview("second"));
    let pitch =
        |s: &Session| s.score.raw["playlist"]["patterns"]["p"]["events"]["hit"]["pitch"].as_u64();
    assert_eq!(pitch(&s), Some(67));
    s.discard_edits();
    assert_eq!(pitch(&s), Some(64));
    assert_eq!(s.version, s.saved);
    s.preview_edit(base, &id, None, &[set(64)])?;
    assert!(s.has_preview(&id));
    assert!(!s.drafts.active());
    Ok(())
}

#[test]
fn stacked_edits_are_audible_before_commit_and_rollback_uses_the_latest_confirmation() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let mut s = song(&path)?;
    s.prepare(128, Output::Manual, Registry::default())?;
    s.command(json!({"op":"play","epoch":0}))?;
    assert!(s.pull(256)?[255][0] > 0.);
    let base = s.store.token();
    let first = uuid::Uuid::new_v4().to_string();
    let second = uuid::Uuid::new_v4().to_string();
    let slower = json!({"path":["tempo"],"value":[[0,100]]});
    let mute = json!({"path":["tracks","backing","mute"],"value":true});
    s.preview_edit(&base, &first, None, &[gain(0.6)])?;
    assert!(s.drafts.inline());
    s.preview_edit(&base, &second, Some(&first), std::slice::from_ref(&slower))?;
    s.preview_edit(&base, "third", Some(&second), &[mute])?;
    assert!(s.has_preview("third"));
    assert_eq!(s.store.token(), base);
    assert_eq!(s.pull(512)?[511], [0.; 2]);
    let editor = ProjectEditor::default();
    editor.edit_base(&path, &base, "author")?;
    let saved = editor.project(
        &path,
        json!({"op":"edit","expected":base,"actor":"author",
        "operation_id":first,"edits":[gain(0.6)]}),
    )?;
    wait_for(&mut s, 1)?;
    assert!(s.has_preview("third"));
    assert_eq!(s.score.raw["tempo"], slower["value"]);
    assert_eq!(s.pull(512)?[511], [0.; 2]);
    let confirmed = editor.project(
        &path,
        json!({"op":"edit","expected":saved["token"],
        "actor":"author","operation_id":second,"edits":[slower]}),
    )?;
    wait_for(&mut s, 2)?;
    assert!(s.has_preview("third"));
    assert_eq!(s.pull(512)?[511], [0.; 2]);
    s.discard_edits();
    assert_eq!(s.score.authored(), confirmed["score"]);
    assert!(!s.has_preview("third"));
    assert_eq!(s.version, s.saved);
    assert!(s.pull(512)?[511][0] > 0.);
    Ok(())
}

#[test]
fn replacing_a_tempo_step_keeps_earlier_edits_and_rolls_back_to_the_first_beat() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = song(&dir.path().join("song.phlp"))?;
    let base = s.store.token();
    let original = s.score.raw.clone();
    let tempo = |bpm| [json!({"path":["tempo"],"value":[[0,bpm]]})];
    s.preview_edit(&base, "gain", None, &[gain(0.4)])?;
    s.preview_edit(&base, "first", Some("gain"), &tempo(90))?;
    let version = s.version;
    s.replace_preview(&base, "second", "first", &tempo(60))?;
    assert_eq!(s.version, version + 1);
    assert!(s.drafts.inline());
    assert_eq!(s.drafts.queue.len(), 2);
    assert_eq!(s.score.clock.tick_frame(960)?, 48000);
    s.replace_preview(&base, "cancel", "second", &tempo(120))?;
    assert!(s.has_preview("cancel"));
    assert_eq!(s.drafts.queue.len(), 1);
    assert_eq!(s.score.clock.tick_frame(960)?, 24000);
    s.replace_preview(&base, "third", "cancel", &tempo(100))?;
    assert!(s.has_preview("third"));
    assert_eq!(s.score.clock.tick_frame(960)?, 28800);
    assert_eq!(s.score.raw["tracks"]["backing"]["gain"], 0.4);
    s.discard_edits();
    assert_eq!(s.score.raw, original);
    assert_eq!(s.saved, s.version);
    Ok(())
}

#[test]
fn a_replaced_tempo_uses_the_exact_decimal_for_preview_and_confirmation() -> Result<()> {
    for map in [
        "[[0,128.000000000000001]]",
        "[[0,128.000000000000001],[1,90]]",
    ] {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("song.phlp");
        let mut s = song(&file)?;
        s.prepare(128, Output::Manual, Registry::default())?;
        let base = s.store.token();
        let first = [json!({"path":["tempo"],"value":[[0,128.0]]})];
        let tempo: Value = serde_json::from_str(map)?;
        assert_eq!(tempo[0][1].as_f64(), Some(128.0));
        let replacement = [json!({"path":["tempo"],"value":tempo})];
        let id = uuid::Uuid::new_v4().to_string();
        s.preview_edit(&base, "first", None, &first)?;
        assert_eq!(s.score.clock.tick_frame(8)?, 188);
        s.replace_preview(&base, &id, "first", &replacement)?;
        assert_eq!(s.score.clock.tick_frame(8)?, 187);
        assert_eq!(s.score.raw["tempo"], tempo);
        assert_eq!(
            store::checked_timing(
                &file.canonicalize()?,
                s.store.stamp.unwrap(),
                &id,
                &replacement
            ),
            Some(s.score.frames)
        );
        ProjectEditor::default()
            .commit_delta(
                &file,
                &json!({"op":"tempo","token":base,"operation_id":id}),
                "musician",
                None,
                |_, _| Ok(replacement.to_vec()),
            )?
            .context("Expected the prepared tempo to be confirmed")?;
        wait_for(&mut s, 1)?;
        let verified = project(&file, json!({"op":"inspect"}))?;
        assert_eq!(verified["score"]["tempo"], tempo);
        assert_eq!(s.score.clock.tick_frame(8)?, 187);
        assert_eq!(s.score.authored(), verified["score"]);
    }
    Ok(())
}

#[test]
fn a_noop_and_an_intervening_peer_preserve_held_controls_and_drop_dependent_drafts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let mut s = song(&path)?;
    let base = s.store.token();
    s.preview_edit(&base, "a", None, &[gain(0.1)])?;
    s.preview_edit(&base, "b", Some("a"), &[gain(0.2)])?;
    s.ride("hold", &[gain(0.8)])?;
    s.skip_edit("a");
    assert!(s.has_preview("b"));
    assert_eq!(s.score.raw["tracks"]["backing"]["gain"], 0.2);
    let peer = project(
        &path,
        json!({"op":"edit","expected":base,"actor":"peer","edits":[gain(0.5)]}),
    )?;
    wait_for(&mut s, 1)?;
    assert_eq!(s.score.authored(), peer["score"]);
    assert_eq!(s.score.rides.level("tracks", "backing", "gain", 0.), 0.8);
    assert!(!s.has_preview("b"));
    s.preview_edit(&base, "c", Some("b"), &[gain(0.3)])?;
    assert!(!s.has_preview("c"));
    s.preview_edit(&base, "d", None, &[gain(0.4)])?;
    assert!(!s.has_preview("d"));
    Ok(())
}

#[test]
fn structural_edits_use_cached_layout_and_new_media_waits_for_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let mut s = song(&path)?;
    let base = s.store.token();
    let original = s.score.authored();
    let insert =
        json!({"path":["tracks","lead"],"value":{"kind":"audio","name":"Lead","position":0}});
    s.preview_edit(&base, "insert", None, &[insert])?;
    assert!(s.has_preview("insert"));
    assert!(s.score.track_ids().contains("lead"));
    let missing = json!({"path":["takes","missing"],"value":"unverified.wav"});
    s.preview_edit(&base, "sample", Some("insert"), &[missing])?;
    assert!(!s.has_preview("sample"));
    s.preview_edit(&base, "after", Some("sample"), &[gain(0.5)])?;
    assert!(!s.has_preview("after"));
    s.discard_edits();
    assert_eq!(s.score.authored(), original);
    Ok(())
}

#[test]
fn only_the_prepared_single_draft_can_authorize_its_exact_schedule() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("song.phlp");
    let mut s = song(&file)?;
    let path = file.canonicalize()?;
    let base = s.store.token();
    let stamp = s.store.stamp.unwrap();
    let tempo = [json!({"path":["tempo"], "value":[[0,96]]})];
    let other = [json!({"path":["tempo"], "value":[[0,80]]})];
    s.preview_edit(&base, "cold", None, &tempo)?;
    assert!(store::checked_timing(&path, stamp, "cold", &tempo).is_none());
    s.discard_edits();
    s.prepare(128, Output::Manual, Registry::default())?;
    let id = uuid::Uuid::new_v4().to_string();
    s.preview_edit(&base, &id, None, &tempo)?;
    assert_eq!(
        store::checked_timing(&path, stamp, &id, &tempo),
        Some(s.score.frames)
    );
    assert!(store::checked_timing(&path, stamp, &id, &other).is_none());
    assert!(store::checked_timing(&path, stamp, "different", &tempo).is_none());
    let mut fork = stamp;
    fork[0] ^= 1;
    assert!(store::checked_timing(&path, fork, &id, &tempo).is_none());
    s.preview_edit(&base, "second", Some(&id), &other)?;
    assert!(store::checked_timing(&path, stamp, "second", &other).is_none());
    let result = ProjectEditor::default()
        .commit_delta(
            &path,
            &json!({"op":"tempo","token":base,"operation_id":id}),
            "musician",
            None,
            |_, _| Ok(tempo.to_vec()),
        )?
        .unwrap();
    wait_for(&mut s, 1)?;
    assert_eq!(json!(s.store.stamp), result["checkpoint"]);
    let verified = project(&path, json!({"op":"inspect"}))?;
    assert_eq!(verified["frames"], result["frames"]);
    Ok(())
}
