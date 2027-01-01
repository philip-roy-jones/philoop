use anyhow::{ensure, Result};
use philoop_music::{
    mixer::{pre_outputs, track_outputs, Routes},
    playlist::Note,
    project, render, Output, Registry, Session, Stop,
};
use serde_json::{json, Value};
use std::path::Path;

#[path = "../../tests/fixtures/pact_render.rs"]
mod pact_render;
use pact_render::RENDERS;

fn song(dir: &Path) -> Result<Value> {
    let sample = dir.join("level.wav");
    let mut wav = hound::WavWriter::create(
        &sample,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    for _ in 0..24000 {
        wav.write_sample(0.25f32)?;
    }
    wav.finalize()?;
    let pin = philoop_engine::batch::sha(&sample)?;
    Ok(json!({
        "op":"create", "rate":48000, "files":{"level.wav":pin},
        "score":{
            "tempo":[[0,120]],
            "tracks":{
                "tone":{"kind":"instrument","name":"Tone","position":0,"gain":0.25},
                "left":{"kind":"bus","name":"Left","position":1,"pan":-1.,"gain":0.5},
                "right":{"kind":"bus","name":"Right","position":2,"pan":1.,"gain":0.5},
                "backing":{"gain":0.5}
            },
            "takes":{"Level":"level.wav"},
            "playlist":{
                "samplers":{"tone":{"take":"Level","frames":24000}},
                "patterns":{"p":{"name":"Level","events":{
                    "n":{"tick":0,"duration":960,"pitch":60,"velocity":127}
                }}},
                "placements":{"p":{"pattern":"p","tick":0,"track":"tone"}}
            }
        }
    }))
}

fn play(db: &Path) -> Result<Session> {
    let mut s = Session::open_native(db, "player", Stop::default())?;
    s.prepare(128, Output::Manual, Registry::default())?;
    s.command(json!({"op":"play","epoch":0}))?;
    Ok(s)
}

fn compare(db: &Path, input: Value) -> Result<Vec<[f32; 2]>> {
    let view = project(db, input)?;
    let audio = render(
        db,
        view["token"].as_str().unwrap(),
        0,
        1024,
        Registry::default(),
    )?;
    let mut session = play(db)?;
    assert_eq!(session.pull(audio.len())?, audio);
    let batch = project(
        db,
        json!({
            "op":"preview", "expected":view["token"], "start":0, "stop":audio.len(),
            "targets":["score/mix"], "store":db.with_extension("store")
        }),
    )?;
    let rendered: Vec<[f32; 2]> = serde_json::from_value(batch["targets"]["score/mix"].clone())?;
    assert_eq!(rendered, audio);
    let note = Note {
        tick: 0,
        duration: 960,
        pitch: 60,
        velocity: 127,
        ..Default::default()
    };
    assert!(session.audition_note(0, "tone", &note, &Registry::default())?);
    assert_eq!(session.pull(1)?[0], audio[0]);
    Ok(audio)
}

#[test]
fn parallel_pre_and_post_outputs_sum_once_and_disconnecting_master_leaves_silence() -> Result<()> {
    let _render = RENDERS.shared();
    let dir = tempfile::tempdir()?;
    let mut input = song(dir.path())?;
    let rows = &mut input["score"]["tracks"];
    rows["tone"]["outputs"] = json!({"left":1.,"right":0.5,"backing":0.5});
    rows["tone"]["pre_outputs"] = json!(["right", "backing"]);
    rows["left"]["outputs"] = json!({"backing":0.5});
    let score = &input["score"];
    assert_eq!(track_outputs(score, "tone").len(), 3);
    assert_eq!(pre_outputs(score, "tone").len(), 2);
    assert!(track_outputs(score, "backing").is_empty());
    let routes = Routes::read(score);
    assert!(routes.would_loop("left", "tone"));
    assert!(routes.reaches("tone", "backing"));
    let mix = compare(&dir.path().join("mix.phlp"), input.clone())?;
    assert!(mix.iter().all(|&v| v == [0.0703125, 0.09375]));
    let mut muted = input.clone();
    muted["score"]["tracks"]["tone"]["mute"] = json!(true);
    let mix = compare(&dir.path().join("mute.phlp"), muted)?;
    assert!(mix.iter().all(|&v| v == [0.; 2]));
    let track = input["score"]["tracks"]["tone"].as_object_mut().unwrap();
    track.remove("pre_outputs");
    track.insert("outputs".into(), json!({}));
    assert!(!Routes::read(&input["score"]).reaches("tone", "backing"));
    let mix = compare(&dir.path().join("disconnected.phlp"), input)?;
    assert!(mix.iter().all(|&v| v == [0.; 2]));
    Ok(())
}

#[test]
fn latency_is_aligned_across_branches_and_solo_keeps_only_the_selected_bus() -> Result<()> {
    let _render = RENDERS.exclusive();
    let dir = tempfile::tempdir()?;
    let mut input = song(dir.path())?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/pact/delay.pact");
    let bundle = dir.path().join("delay.pact");
    std::fs::copy(fixture, &bundle)?;
    input["files"]["delay.pact"] = json!(philoop_engine::batch::sha(&bundle)?);
    input["score"]["effects"]["lookahead"] = json!({"op":"pact","files":{"bundle":"delay.pact"}});
    input["score"]["tracks"]["left"]["effects"] = json!(["lookahead"]);
    input["score"]["tracks"]["tone"]["outputs"] = json!({"left":1.,"right":1.});
    let both = compare(&dir.path().join("both.phlp"), input.clone())?;
    assert!(both.iter().all(|&v| v == [0.015625; 2]));
    input["score"]["tracks"]["left"]["solo"] = json!(true);
    let solo = compare(&dir.path().join("solo.phlp"), input)?;
    assert!(solo.iter().all(|&v| v == [0.015625, 0.]));
    Ok(())
}

#[test]
fn automated_master_and_legacy_parallel_paths_match_live_and_batch() -> Result<()> {
    let _render = RENDERS.shared();
    let dir = tempfile::tempdir()?;
    let mut input = song(dir.path())?;
    let lane = json!({"points":[[0,0.25],[32,0.75]]});
    input["score"]["playlist"]["automation"]["tone"] = json!({"output:backing":lane});
    let mix = compare(&dir.path().join("implicit.phlp"), input.clone())?;
    assert_eq!(mix[0], [0.0078125; 2]);
    assert_eq!(mix[800], [0.0234375; 2]);
    input["score"]["tracks"]["tone"]["outputs"] = json!({"backing":1.});
    input["score"]["tracks"]["tone"]["pre_outputs"] = json!(["backing"]);
    let mix = compare(&dir.path().join("explicit.phlp"), input)?;
    assert_eq!(mix[0], [0.03125; 2]);
    assert_eq!(mix[800], [0.09375; 2]);

    let mut legacy = song(dir.path())?;
    legacy["score"]["tracks"]["tone"]["output"] = json!("left");
    legacy["score"]["tracks"]["tone"]["sends"] = json!({"left":0.5});
    legacy["score"]["tracks"]["tone"]["pre_sends"] = json!(["left"]);
    legacy["score"]["playlist"]["automation"]["tone"] = json!({"send:left":lane});
    let mix = compare(&dir.path().join("legacy.phlp"), legacy)?;
    assert_eq!(mix[0], [0.03125, 0.]);
    assert_eq!(mix[800], [0.0625, 0.]);
    Ok(())
}

#[test]
fn output_rides_and_peer_edits_update_a_running_graph() -> Result<()> {
    let _render = RENDERS.shared();
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let mut view = project(&db, song(dir.path())?)?;
    let mut s = play(&db)?;
    let ride = json!({"path":["tracks","tone","outputs","backing"],"value":0.5});
    assert_eq!(s.pull(128)?[127], [0.03125; 2]);
    s.ride("hold", std::slice::from_ref(&ride))?;
    assert_eq!(s.pull(128)?[127], [0.015625; 2]);
    s.ride("cancel", &[])?;
    assert_eq!(s.pull(128)?[127], [0.03125; 2]);
    for (edits, level) in [
        (
            json!([{"path":["tracks","tone","outputs"],"value":{"backing":0.25}}]),
            0.0078125,
        ),
        (
            json!([{"path":["tracks","tone","outputs","backing"],"value":0.5}]),
            0.015625,
        ),
        (
            json!([{"path":["tracks","tone","pre_outputs"],"value":["backing"]}]),
            0.0625,
        ),
        (
            json!([{"path":["tracks","tone","pre_outputs"]},{"path":["tracks","tone","outputs"],"value":{}}]),
            0.,
        ),
        (
            json!([{"path":["tracks","tone","outputs"],"value":{"backing":1.}}]),
            0.03125,
        ),
    ] {
        view = project(
            &db,
            json!({"op":"edit","expected":view["token"],"actor":"writer","edits":edits}),
        )?;
        let start = std::time::Instant::now();
        while s.status()["token"] != view["token"] {
            ensure!(start.elapsed().as_secs() < 10, "missing connection edit");
            for event in s.poll() {
                ensure!(event["kind"] != "error", "{event}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(s.status()["playing"], true);
        assert_eq!(s.pull(128)?[127], [level; 2], "{edits}");
    }
    s.ride("hold", &[ride])?;
    assert_eq!(s.pull(128)?[127], [0.015625; 2]);
    Ok(())
}
