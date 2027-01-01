use anyhow::{ensure, Result};
use philoop_music::{mixer::Routes, project, render, Output, Registry, Session, Stop};
use serde_json::{json, Value};
use std::path::Path;

fn song(dir: &Path) -> Result<Value> {
    let path = dir.join("level.wav");
    let mut wave = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    for _ in 0..4096 {
        wave.write_sample(0.25f32)?;
    }
    wave.finalize()?;
    Ok(json!({
        "op":"create","rate":48000,"files":{"level.wav":philoop_engine::batch::sha(&path)?},
        "score":{
            "tempo":[[0,120]],
            "tracks":{
                "tone":{"kind":"instrument","name":"Tone","gain":0.25,"position":0},
                "left":{"kind":"bus","name":"Left","pan":-1.,"gain":0.5,"position":1},
                "right":{"kind":"bus","name":"Right","pan":1.,"gain":0.5,"position":2},
                "backing":{"gain":0.5}
            },
            "takes":{"Level":"level.wav"},
            "playlist":{
                "samplers":{"tone":{"take":"Level","frames":4096}},
                "patterns":{"a":{"name":"A","outputs":{"left":1.0},"events":{
                    "one":{"tick":0,"duration":4,"pitch":60,"velocity":127}
                }}},
                "placements":{"a":{"track":"tone","pattern":"a","tick":0,"length":4}}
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

fn compare(db: &Path, song: Value) -> Result<Vec<[f32; 2]>> {
    let view = project(db, song)?;
    let mix = render(
        db,
        view["token"].as_str().unwrap(),
        0,
        1024,
        Registry::default(),
    )?;
    let mut session = play(db)?;
    let live = session.pull(mix.len())?;
    let batch = project(
        db,
        json!({"op":"preview","expected":view["token"],"start":0,
        "stop":mix.len(),"targets":["score/mix"],"store":db.with_extension("store")}),
    )?;
    let graph: Vec<[f32; 2]> = serde_json::from_value(batch["targets"]["score/mix"].clone())?;
    for (i, sample) in mix.iter().enumerate() {
        assert_eq!(*sample, live[i], "live frame {i}");
        assert_eq!(*sample, graph[i], "export frame {i}");
    }
    Ok(mix)
}

#[test]
fn tails_follow_the_last_active_placement_and_switch_taps_at_the_exact_frame() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut input = song(dir.path())?;
    let list = &mut input["score"]["playlist"];
    for (name, tick, outputs) in [
        ("muted", 4, json!({})),
        ("empty", 6, json!({})),
        ("pre", 10, json!({"right":0.5})),
        ("post", 18, json!({"right":0.5})),
        ("off", 24, json!({})),
        ("inherit", 30, Value::Null),
    ] {
        list["patterns"][name] = json!({"name":name,"events":{}});
        if name != "empty" {
            list["patterns"][name]["events"]["tail"] =
                json!({"tick":1,"duration":1,"pitch":60,"velocity":127,"mute":true});
        }
        if !outputs.is_null() {
            list["patterns"][name]["outputs"] = outputs;
        }
        list["placements"][name] = json!({"track":"tone","pattern":name,"tick":tick,"length":2});
    }
    list["placements"]["muted"]["mute"] = json!(true);
    list["patterns"]["pre"]["pre_outputs"] = json!(["right"]);
    list["automation"]["tone"]["output:backing"] = json!({"points":[[0,0.5]]});
    let mix = compare(&dir.path().join("changes.phlp"), input.clone())?;
    for (i, sample) in mix.iter().enumerate() {
        let expected = match i {
            0..250 => [0.015625, 0.],
            250..450 => [0., 0.03125],
            450..600 => [0., 0.0078125],
            600..750 => [0.; 2],
            _ => [0.015625; 2],
        };
        assert_eq!(*sample, expected, "frame {i}");
    }
    input["score"]["tracks"]["tone"]["mute"] = json!(true);
    let muted = compare(&dir.path().join("muted.phlp"), input)?;
    assert!(muted.iter().all(|s| *s == [0.; 2]));
    Ok(())
}

#[test]
fn linked_repeats_share_routes_without_duplicating_cables_and_solo_keeps_the_source() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let mut input = song(dir.path())?;
    let score = &mut input["score"];
    score["playlist"]["placements"]["b"] =
        json!({"track":"tone","pattern":"a","tick":2,"length":4});
    score["playlist"]["patterns"]["a"]["outputs"] = json!({"left":1.,"right":0.5});
    score["tracks"]["left"]["solo"] = json!(true);
    assert_eq!(
        Routes::read(score).targets("tone").collect::<Vec<_>>(),
        ["left", "right"]
    );
    let mix = compare(&dir.path().join("copies.phlp"), input)?;
    assert_eq!(mix[49], [0.015625, 0.]);
    assert_eq!(mix[50], [0.03125, 0.]);
    assert_eq!(mix[1023], [0.03125, 0.]);
    Ok(())
}

#[test]
fn a_pattern_routes_instruments_with_notes_and_exports_the_same_bus_stem() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("parts.phlp");
    let mut input = song(dir.path())?;
    let score = &mut input["score"];
    score["tracks"]["layer"] = json!({"kind":"instrument","name":"Layer","position":3,"gain":0.5});
    let list = &mut score["playlist"];
    list["samplers"]["layer"] = list["samplers"]["tone"].clone();
    list["patterns"]["a"]["parts"]["layer"] = list["patterns"]["a"]["events"].clone();
    list["patterns"]["b"] = json!({"name":"Only layer","outputs":{"right":1.},
        "events":{},"parts":{"layer":{"tail":{"tick":1,"duration":1,"pitch":60,"velocity":127,"mute":true}}}});
    list["placements"]["b"] = json!({"pattern":"b","track":"tone","tick":12,"length":4});
    let view = project(&db, input)?;
    let mut request = json!({"op":"preview","expected":view["token"],"start":200,"stop":400,
        "targets":["score/mix","score/stem/left","score/stem/right"]});
    let native = project(&db, request.clone())?;
    request["store"] = json!(dir.path().join("store"));
    let batch = project(&db, request)?;
    assert_eq!(native["targets"], batch["targets"]);
    let read =
        |target: &str| serde_json::from_value::<Vec<[f32; 2]>>(native["targets"][target].clone());
    let mix = read("score/mix")?;
    let left = read("score/stem/left")?;
    let right = read("score/stem/right")?;
    assert_eq!(left[99], [0.1875; 2]);
    assert_eq!(right[99], [0.; 2]);
    assert_eq!(mix[99], [0.046875, 0.]);
    assert_eq!(left[100], [0.0625; 2]);
    assert_eq!(right[100], [0.125; 2]);
    assert_eq!(mix[100], [0.015625, 0.03125]);
    Ok(())
}

#[test]
fn a_running_shared_instrument_follows_pattern_output_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("live.phlp");
    let mut view = project(&db, song(dir.path())?)?;
    let mut session = play(&db)?;
    assert_eq!(session.pull(128)?[127], [0.015625, 0.]);
    for (outputs, expected) in [
        (json!({"left":0.5}), [0.0078125, 0.]),
        (json!({"right":1.}), [0., 0.015625]),
        (json!({}), [0.; 2]),
    ] {
        view = project(
            &db,
            json!({"op":"edit","expected":view["token"],"actor":"writer",
            "edits":[{"path":["playlist","patterns","a","outputs"],"value":outputs}]}),
        )?;
        let start = std::time::Instant::now();
        while session.status()["token"] != view["token"] {
            ensure!(
                start.elapsed().as_secs() < 10,
                "pattern change was not applied"
            );
            for event in session.poll() {
                ensure!(event["kind"] != "error", "{event}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(session.pull(128)?[127], expected);
    }
    Ok(())
}
