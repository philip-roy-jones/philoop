mod fixture;

use anyhow::{Context, Result};
use philoop_agent::Desk;
use serde_json::{json, Value};
use std::path::Path;

const BAR: usize = 96000;

#[test]
fn fixture_recordings_keep_their_samples_and_independent_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, files) = fixture::score(dir.path(), "media")?;
    let sounds = fixture::sounds();
    assert_eq!(files.as_object().unwrap().len(), sounds.len());
    for (name, samples) in sounds {
        let relative = format!("media/{name}.wav");
        let original = dir.path().join(&relative);
        let bytes = fixture::wav(&samples)?;
        assert!(std::fs::read(&original)? == bytes);
        assert_eq!(files[&relative], philoop_engine::batch::sha(&original)?);
        std::fs::write(&original, b"edited")?;
        let copy = dir.path().join(format!("{name}.wav"));
        assert_eq!(fixture::write_sound(&copy, name)?, samples.len() as u64);
        assert!(std::fs::read(&copy)? == bytes);
        assert_eq!(std::fs::read(&original)?, b"edited");
    }
    Ok(())
}

fn song(dir: &Path) -> Result<(Desk, Value)> {
    let path = dir.join("song.phlp");
    fixture::create(&path)?;
    let mut desk = Desk::default();
    let v = desk.request(&json!({"op":"open","path":path}), false)?;
    Ok((desk, v))
}
fn song_with_sampler(path: &Path) -> Result<(Desk, Value)> {
    let mut desk = Desk::default();
    let empty = desk.request(&json!({"op":"new","path":path,"bpm":120}), false)?;
    let v = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument"}),
        &empty,
    )?;
    Ok((desk, v))
}
fn sound(dir: &Path, file: &str, name: &str) -> Result<std::path::PathBuf> {
    let path = dir.join(file);
    fixture::write_sound(&path, name)?;
    Ok(path)
}
fn hear(desk: &Desk, v: &Value) -> Result<Vec<[f32; 2]>> {
    desk.preview(v["token"].as_str().unwrap(), &json!([0, 768000]))
}
fn bars(desk: &Desk, v: &Value, n: usize) -> Result<Vec<[f32; 2]>> {
    desk.preview(v["token"].as_str().unwrap(), &json!([0, n * BAR]))
}
fn act(desk: &mut Desk, mut cmd: Value, v: &Value) -> Result<Value> {
    cmd["token"] = v["token"].clone();
    desk.request(&cmd, false)
}
fn reverse(desk: &mut Desk, v: &Value, target: &Value) -> Result<Value> {
    desk.request(
        &json!({"op":"reverse_edit","token":v["token"],"target":target["token"]}),
        false,
    )
}
fn run(desk: &mut Desk, v: &Value, operations: Value) -> Result<Value> {
    let done = desk.request(
        &json!({"op":"sequence","token":v["token"],"operations":operations}),
        false,
    )?;
    anyhow::ensure!(done.get("stopped").is_none(), "{done}");
    desk.request(&json!({"op":"inspect"}), false)
}
fn note(v: &Value, clip: &str, id: &str, change: Value) -> Value {
    let list = &v["score"]["playlist"];
    let pattern = list["placements"][clip]["pattern"].as_str().unwrap();
    let mut n = list["patterns"][pattern]["events"][id].clone();
    for (key, value) in change.as_object().unwrap() {
        n[key] = value.clone();
    }
    n
}
fn silent(audio: &[[f32; 2]]) -> bool {
    audio.iter().all(|f| *f == [0.; 2])
}
fn close(a: &[[f32; 2]], b: &[[f32; 2]]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| (x[0] - y[0]).abs() <= 2e-6 && (x[1] - y[1]).abs() <= 2e-6)
}
fn loud(audio: &[[f32; 2]]) -> bool {
    audio.iter().any(|f| f[0].abs() > 0.001)
}

#[test]
fn a_clip_plays_its_own_notes_and_a_linked_copy_shares_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let original = hear(&desk, &v)?;
    let later = act(
        &mut desk,
        json!({"op":"move_clip","clip":"keys.8","tick":30720}),
        &v,
    )?;
    assert_eq!(
        later["score"]["playlist"]["placements"]["keys.8"],
        json!({"pattern":"keys.8","tick":30720,"track":"keys"})
    );
    assert_eq!(later["frames"], 9 * BAR);
    let late = bars(&desk, &later, 9)?;
    assert_eq!(late[..7 * BAR], original[..7 * BAR]);
    assert_ne!(late[7 * BAR..8 * BAR], original[7 * BAR..]);
    let soft = note(&later, "snare.1", "snare-4", json!({"velocity":40}));
    let edited = act(
        &mut desk,
        json!({"op":"notes","clip":"snare.1","set":{"snare-4":soft}}),
        &later,
    )?;
    let own = bars(&desk, &edited, 9)?;
    assert_ne!(own[..BAR], late[..BAR]);
    assert_eq!(own[BAR..], late[BAR..]);
    let linked = act(
        &mut desk,
        json!({"op":"duplicate_clip","clip":"snare.8","linked":true}),
        &edited,
    )?;
    assert_eq!(linked["id"], "snare.9");
    assert_eq!(
        linked["score"]["playlist"]["placements"]["snare.9"],
        json!({"pattern":"snare.8","tick":30720,"track":"snare"})
    );
    let copied = bars(&desk, &linked, 9)?;
    assert_eq!(copied[..8 * BAR], own[..8 * BAR]);
    assert_ne!(copied[8 * BAR..], own[8 * BAR..]);
    let quiet = note(&linked, "snare.9", "snare-12", json!({"velocity":30}));
    let shared = act(
        &mut desk,
        json!({"op":"notes","clip":"snare.9","set":{"snare-12":quiet}}),
        &linked,
    )?;
    assert_eq!(
        shared["score"]["playlist"]["patterns"]["snare.8"]["events"]["snare-12"]["velocity"],
        30
    );
    let both = bars(&desk, &shared, 9)?;
    assert_eq!(both[..7 * BAR], copied[..7 * BAR]);
    assert_ne!(both[7 * BAR..8 * BAR], copied[7 * BAR..8 * BAR]);
    assert_ne!(both[8 * BAR..], copied[8 * BAR..]);
    let mut back = shared.clone();
    for target in [&shared, &linked, &edited, &later] {
        back = reverse(&mut desk, &back, target)?;
    }
    assert_eq!(back["score"]["playlist"], v["score"]["playlist"]);
    assert_eq!(back["score"]["tracks"], v["score"]["tracks"]);
    assert_eq!(hear(&desk, &back)?, original);
    Ok(())
}

#[test]
fn deleting_a_track_takes_its_clips_instrument_and_effects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let original = hear(&desk, &v)?;
    let deleted = act(&mut desk, json!({"op":"delete_track","track":"keys"}), &v)?;
    let score = &deleted["score"];
    assert!(score["tracks"].get("keys").is_none());
    assert!(score["playlist"]["samplers"].get("keys").is_none());
    assert!(score["effects"].get("colour").is_none());
    let list = &score["playlist"];
    assert!(list["placements"]
        .as_object()
        .unwrap()
        .values()
        .all(|p| p["track"] != "keys"));
    assert!((1..=8).all(|n| list["patterns"].get(format!("keys.{n}")).is_none()));
    assert_eq!(score["tracks"]["pad"]["position"], 3);
    let without = hear(&desk, &deleted)?;
    assert_ne!(without, original);
    let back = reverse(&mut desk, &deleted, &deleted)?;
    assert_eq!(back["score"]["playlist"], v["score"]["playlist"]);
    assert_eq!(back["score"]["tracks"], v["score"]["tracks"]);
    assert_eq!(back["score"]["instruments"], v["score"]["instruments"]);
    assert_eq!(hear(&desk, &back)?, original);
    let muted = act(
        &mut desk,
        json!({"op":"track","track":"keys","mute":true}),
        &back,
    )?;
    let quiet = hear(&desk, &muted)?;
    assert!(close(&quiet, &without));
    let back = reverse(&mut desk, &muted, &muted)?;
    let operations: Vec<Value> = (1..=8)
        .map(|n| json!({"op":"delete_clip","clip":format!("keys.{n}")}))
        .collect();
    let by_hand = desk.request(
        &json!({"op":"sequence","token":back["token"],"operations":operations}),
        false,
    )?;
    assert_eq!(by_hand["receipts"].as_array().unwrap().len(), 8);
    let by_hand = desk.request(&json!({"op":"inspect"}), false)?;
    for i in 1..=8 {
        let id = format!("keys.{i}");
        let list = &by_hand["score"]["playlist"];
        assert!(list["placements"].get(&id).is_none());
        assert_eq!(list["patterns"][&id]["track"], "keys");
        assert_eq!(
            list["patterns"][&id]["events"],
            back["score"]["playlist"]["patterns"][&id]["events"]
        );
    }
    assert!(by_hand["score"]["tracks"]["keys"].is_object());
    assert_eq!(hear(&desk, &by_hand)?, quiet);
    for (track, reason) in [("gone", "Unknown track gone"), ("master", "Master")] {
        let refused = act(
            &mut desk,
            json!({"op":"delete_track","track":track}),
            &by_hand,
        );
        assert!(format!("{:#}", refused.unwrap_err()).contains(reason));
    }
    Ok(())
}

#[test]
fn an_agent_monitor_loops_a_song_range_and_reports_track_meters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let path = dir.path().join("song.phlp");
    for (cmd, reason) in [
        (
            json!({"op":"start_monitor","token":v["token"],"pattern":"kick.1"}),
            "Unexpected field pattern",
        ),
        (
            json!({"op":"start_monitor","token":v["token"],"clip":"kick.1"}),
            "Unexpected field clip",
        ),
    ] {
        let refused = desk.request(&cmd, false);
        assert!(format!("{:#}", refused.unwrap_err()).contains(reason));
    }
    let pulls = |desk: &mut Desk, m: &Value, passes: usize| -> Result<Vec<[f32; 2]>> {
        let mut heard: Vec<[f32; 2]> = vec![];
        let mut token = m["token"].clone();
        for _ in 0..2 * passes {
            let pull = desk.request(&json!({"op":"pull","token":token,"frames":48000}), false)?;
            heard.extend(serde_json::from_value::<Vec<[f32; 2]>>(
                pull["audio"].clone(),
            )?);
            token = pull["state"]["token"].clone();
        }
        Ok(heard)
    };
    let whole = bars(&desk, &v, 1)?;
    let solo_kick = act(&mut desk, json!({"op":"solo","tracks":["kick"]}), &v)?;
    let alone = bars(&desk, &solo_kick, 1)?;
    assert!(loud(&alone));
    let m = desk.request(
        &json!({"op":"start_monitor","token":solo_kick["token"],"visits":[[0,BAR]],"repeat":true}),
        false,
    )?;
    let levels = m["levels"]["tracks"].as_object().unwrap();
    let mut metered: Vec<&str> = levels.keys().map(String::as_str).collect();
    metered.sort();
    assert_eq!(
        metered,
        ["backing", "bass", "hat", "keys", "kick", "pad", "pluck", "snare"]
    );
    let heard = pulls(&mut desk, &m, 2)?;
    assert_eq!(heard[..BAR], alone[..]);
    assert_eq!(heard[BAR..], alone[..]);
    let solo_keys = act(
        &mut desk,
        json!({"op":"solo","tracks":["keys"]}),
        &solo_kick,
    )?;
    let m = desk.request(
        &json!({"op":"start_monitor","token":solo_keys["token"],"visits":[[0,BAR]],"repeat":true}),
        false,
    )?;
    let heard = pulls(&mut desk, &m, 2)?;
    let mut s =
        philoop_music::Session::open_native(&path, "check", philoop_music::Stop::default())?;
    s.prepare(
        128,
        philoop_music::Output::Manual,
        philoop_music::Registry::default(),
    )?;
    s.command(json!({"op":"play","epoch":0,"visits":[[0,BAR]],"repeat":true}))?;
    assert_eq!(heard, s.pull(2 * BAR)?);
    assert_ne!(heard[..BAR], whole[..]);
    assert!(loud(&heard));
    let muted = act(
        &mut desk,
        json!({"op":"track","track":"keys","mute":true}),
        &solo_keys,
    )?;
    let m = desk.request(
        &json!({"op":"start_monitor","token":muted["token"],"visits":[[0,BAR]],"repeat":true}),
        false,
    )?;
    assert!(silent(&pulls(&mut desk, &m, 1)?));
    Ok(())
}

#[test]
fn audio_lands_on_an_audio_track() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let original = hear(&desk, &v)?;
    let wav = dir
        .path()
        .join(v["score"]["takes"]["Kick"].as_str().unwrap());
    for (cmd, reason) in [
        (
            json!({"op":"import","path":wav,"start":0,"lane":2}),
            "Unexpected field lane",
        ),
        (
            json!({"op":"import","path":wav,"start":0,"insert":2}),
            "Unexpected field insert",
        ),
        (
            json!({"op":"import","path":wav,"start":0,"track":"keys"}),
            "Audio clips go on audio tracks",
        ),
        (
            json!({"op":"import","path":wav,"start":0,"track":"gone"}),
            "Unknown track",
        ),
    ] {
        let error = format!("{:#}", act(&mut desk, cmd, &v).unwrap_err());
        assert!(error.contains(reason), "{error}");
    }
    let onto = act(
        &mut desk,
        json!({"op":"import","path":wav,"start":96000}),
        &v,
    )?;
    assert_eq!(
        (onto["id"].clone(), onto["track"].clone()),
        (json!("kick"), json!("kick-2"))
    );
    assert_eq!(
        onto["score"]["tracks"]["kick-2"],
        json!({"kind":"audio","name":"Kick","position":7})
    );
    assert_eq!(
        onto["score"]["clips"]["kick"],
        json!({"take":"Kick 2","span":[96000,115200],"track":"kick-2"})
    );
    let with = hear(&desk, &onto)?;
    assert_ne!(with, original);
    assert_eq!(with[..BAR], original[..BAR]);
    let muted = act(
        &mut desk,
        json!({"op":"track","track":"kick-2","mute":true}),
        &onto,
    )?;
    let quiet = hear(&desk, &muted)?;
    assert!(close(&quiet, &original));
    let gone = run(
        &mut desk,
        &muted,
        json!([
            {"op":"track","track":"kick-2","mute":false},
            {"op":"arrange","edits":[{"path":["clips","kick"]}]}
        ]),
    )?;
    assert_eq!(hear(&desk, &gone)?, quiet);
    let onto = reverse(&mut desk, &gone, &gone)?;
    let second = act(
        &mut desk,
        json!({"op":"import","path":wav,"track":"kick-2"}),
        &onto,
    )?;
    assert_eq!(
        (second["id"].clone(), second["track"].clone()),
        (json!("kick-2"), json!("kick-2"))
    );
    assert_eq!(
        second["score"]["clips"]["kick-2"],
        json!({"take":"Kick 3","span":[0,19200],"track":"kick-2"})
    );
    let other = act(&mut desk, json!({"op":"add_track","kind":"audio"}), &second)?;
    assert_eq!(other["id"], "audio-1");
    assert_eq!(other["score"]["tracks"]["audio-1"]["name"], "Audio 1");
    let there = hear(&desk, &other)?;
    let moved = act(
        &mut desk,
        json!({"op":"arrange","edits":[{"path":["clips","kick","track"],"value":"audio-1"}]}),
        &other,
    )?;
    assert!(close(&hear(&desk, &moved)?, &there));
    let refused = act(
        &mut desk,
        json!({"op":"arrange","edits":[{"path":["clips","kick","track"],"value":"keys"}]}),
        &moved,
    );
    assert!(format!("{:#}", refused.unwrap_err()).contains("needs an audio track"));
    Ok(())
}

#[test]
fn a_linked_copy_and_its_unlinked_ending_survive_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    assert_eq!(v["score"]["clips"], json!({}));
    assert_eq!(v["score"]["notes"], json!({}));
    let original = hear(&desk, &v)?;
    let linked = run(
        &mut desk,
        &v,
        json!([
            {"op":"delete_clip","clip":"snare.8"},
            {"op":"duplicate_clip","clip":"snare.1","linked":true,"tick":26880,"id":"ending"}
        ]),
    )?;
    assert_eq!(
        linked["score"]["playlist"]["placements"]["ending"]["pattern"],
        "snare.1"
    );
    assert_eq!(hear(&desk, &linked)?, original);
    let fill = json!({"tick":1920,"duration":240,"pitch":60,"velocity":110});
    let a = act(
        &mut desk,
        json!({"op":"notes","clip":"snare.1","set":{"fill":fill}}),
        &linked,
    )?;
    let shared = hear(&desk, &a)?;
    for bar in 0..8 {
        let at = bar * BAR + 48000;
        let changed = original[at..at + 500] != shared[at..at + 500];
        assert_eq!(changed, bar == 0 || bar == 7, "bar {}", bar + 1);
    }
    let stale = act(
        &mut desk,
        json!({"op":"unlink_clip","clip":"ending"}),
        &linked,
    );
    assert!(stale.is_err());
    let b = act(&mut desk, json!({"op":"unlink_clip","clip":"ending"}), &a)?;
    assert_eq!(b["id"], "ending");
    assert_eq!(
        b["score"]["playlist"]["patterns"]["ending"]["events"],
        a["score"]["playlist"]["patterns"]["snare.1"]["events"]
    );
    assert_eq!(shared, hear(&desk, &b)?);
    let later = note(&b, "ending", "fill", json!({"tick":1970}));
    let moves = act(
        &mut desk,
        json!({"op":"sequence","operations":[
            {"op":"notes","clip":"ending","set":{"fill":later}},
            {"op":"arrange","edits":[{"path":["playlist","markers","Turn"],"value":28800}]}
        ]}),
        &b,
    )?;
    let c = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(c["token"], moves["token"]);
    let last = hear(&desk, &c)?;
    assert_eq!(shared[..720000], last[..720000]);
    assert_ne!(shared[720000..], last[720000..]);
    let mut other = Desk::default();
    let reopened = other.request(
        &json!({"op":"open","path":dir.path().join("song.phlp")}),
        false,
    )?;
    assert_eq!(last, hear(&other, &reopened)?);
    let peer = other.request(
        &json!({"op":"arrange","token":c["token"],"edits":[{"path":["playlist","markers","End"],"value":30719}]}),
        false,
    )?;
    let mut head = peer.clone();
    for receipt in moves["receipts"].as_array().unwrap().iter().rev() {
        head = desk.request(
            &json!({"op":"reverse_edit","token":head["token"],"target":receipt}),
            false,
        )?;
    }
    assert_eq!(head["score"]["playlist"]["markers"]["End"], 30719);
    assert_eq!(head["score"]["playlist"]["markers"]["Turn"], 15360);
    assert_eq!(shared, hear(&desk, &head)?);
    Ok(())
}

#[test]
fn concurrent_lane_and_timing_edits_preserve_both_intentions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let mut placement = start["score"]["playlist"]["placements"]["keys.1"].clone();
    placement["row"] = json!(1);
    let command = json!({"op":"arrange","edits":[
        {"path":["playlist","placements","keys.1"],"value":placement}
    ]});
    let moved = act(
        &mut desk,
        json!({"op":"move_clip","clip":"keys.1","tick":960}),
        &start,
    )?;
    let mut strict = command.clone();
    strict["strict"] = json!(true);
    assert!(act(&mut desk, strict, &start).is_err());
    let updated = act(&mut desk, command.clone(), &start)?;
    assert_eq!(updated["rebased_from"], start["token"]);
    assert_eq!(updated["applied_to"], moved["token"]);
    let p = &updated["score"]["playlist"]["placements"]["keys.1"];
    assert_eq!(p["row"], 1);
    assert_eq!(p["tick"], 960);
    let duplicate = act(&mut desk, command, &start)?;
    assert_eq!(duplicate["token"], updated["token"]);
    assert_eq!(duplicate["changed"], false);
    assert!(duplicate["edit_token"].is_null());
    let prior = reverse(&mut desk, &updated, &updated)?;
    assert_eq!(prior["score"], moved["score"]);
    let log = desk.request(&json!({"op":"activity","since":start["token"]}), false)?;
    assert_eq!(log["changes"][2]["reverses"], updated["token"]);
    assert_eq!(log["changes"][1]["operation_id"], updated["operation_id"]);
    assert!(log["changes"][1]["submitted_at"].is_string());
    Ok(())
}

#[test]
fn a_sequence_never_adopts_an_unseen_new_value_as_its_own_starting_point() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let velocity = |value| {
        json!({"op":"notes","clip":"keys.1","set":{
            "key0":note(&start,"keys.1","key0",json!({"velocity":value}))
        }})
    };
    let human = desk.request(
        &{
            let mut cmd = velocity(100);
            cmd["token"] = start["token"].clone();
            cmd
        },
        true,
    )?;
    let batch = act(
        &mut desk,
        json!({"op":"sequence","operations":[
            {"op":"track","track":"snare","pan":0.3},
            {"op":"notes","clip":"keys.1","set":{"key4":note(&start,"keys.1","key4",json!({"velocity":111}))}},
            velocity(42)
        ]}),
        &start,
    )?;
    assert_eq!(batch["failed_index"], 2, "{batch}");
    assert_eq!(batch["receipts"].as_array().unwrap().len(), 2);
    assert!(batch["stopped"].as_str().unwrap().contains("velocity"));
    let latest = desk.request(&json!({"op":"inspect"}), false)?;
    let score = &latest["score"];
    assert_eq!(score["tracks"]["snare"]["pan"], 0.3);
    assert_eq!(
        score["playlist"]["patterns"]["keys.1"]["events"]["key0"]["velocity"],
        100
    );
    assert_eq!(
        score["playlist"]["patterns"]["keys.1"]["events"]["key4"]["velocity"],
        111
    );
    assert_eq!(latest["token"], batch["token"]);
    let human_repeat = desk.request(
        &json!({"op":"notes","token":human["token"],"clip":"keys.1",
        "set":{"key4":note(&start,"keys.1","key4",json!({"velocity":65}))}}),
        true,
    )?;
    assert_eq!(
        human_repeat["score"]["playlist"]["patterns"]["keys.1"]["events"]["key4"]["velocity"],
        65
    );
    Ok(())
}

#[test]
fn a_rebased_sequence_cannot_retarget_a_replaced_note() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let removed = act(
        &mut desk,
        json!({"op":"notes","clip":"keys.1","remove":["key0"]}),
        &start,
    )?;
    let replacement = note(&start, "keys.1", "key0", json!({}));
    let restored = act(
        &mut desk,
        json!({"op":"notes","clip":"keys.1","set":{"key0":replacement}}),
        &removed,
    )?;
    assert_eq!(start["score"], restored["score"]);
    let batch = act(
        &mut desk,
        json!({"op":"sequence","operations":[
            {"op":"track","track":"snare","pan":0.3},
            {"op":"notes","clip":"keys.1","set":{"key0":note(&start,"keys.1","key0",json!({"velocity":65}))}}
        ]}),
        &start,
    )?;
    assert_eq!(batch["failed_index"], 1, "{batch}");
    assert!(batch["stopped"].as_str().unwrap().contains("key0"));
    let latest = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(
        latest["score"]["playlist"]["patterns"]["keys.1"]["events"]["key0"],
        replacement
    );
    Ok(())
}

#[test]
fn agents_can_protect_the_musical_context_of_an_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let watch = json!([["playlist", "patterns", "keys.1"], ["tempo"]]);
    let mut command = json!({"op":"track","track":"snare","pan":0.3,"watch":watch});
    let changed = act(
        &mut desk,
        json!({"op":"notes","clip":"keys.1","set":{
            "key0":note(&start,"keys.1","key0",json!({"velocity":100}))
        }}),
        &start,
    )?;
    let error = act(&mut desk, command.clone(), &start).unwrap_err();
    assert!(error.to_string().contains("keys.1"), "{error:#}");
    for invalid in [
        json!(null),
        json!(["tempo"]),
        json!([[]]),
        json!([["missing"]]),
    ] {
        command["watch"] = invalid;
        assert!(act(&mut desk, command.clone(), &changed).is_err());
    }
    command["watch"] = watch;
    let unrelated = act(
        &mut desk,
        json!({"op":"track","track":"keys","pan":0.6}),
        &changed,
    )?;
    let accepted = act(&mut desk, command, &changed)?;
    assert_eq!(accepted["applied_to"], unrelated["token"]);
    assert_eq!(accepted["score"]["tracks"]["snare"]["pan"], 0.3);
    Ok(())
}

#[test]
fn simultaneous_notes_all_reach_the_song_once_and_a_conflict_rejects_the_whole_edit() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let barrier = std::sync::Barrier::new(5);
    let path = desk.path()?;
    let token = &start["token"];
    let mut peers = vec![];
    for _ in 0..5 {
        let mut peer = Desk::default();
        peer.request(&json!({"op":"open","path":path}), false)?;
        peers.push(peer);
    }
    std::thread::scope(|threads| {
        for (i, mut peer) in peers.into_iter().enumerate() {
            let gate = &barrier;
            threads.spawn(move || {
                gate.wait();
                let result = peer.request(&json!({"op":"notes","token":token,"clip":"keys.1",
                    "set":{format!("peer{i}"):{"tick":240*i,"pitch":48+i,"velocity":100,"duration":120}}}),false).unwrap();
                assert_eq!(result["changed"],true);
            });
        }
    });
    let latest = desk.request(&json!({"op":"inspect"}), false)?;
    let events = &latest["score"]["playlist"]["patterns"]["keys.1"]["events"];
    for i in 0..5 {
        assert_eq!(events[format!("peer{i}")]["pitch"], 48 + i);
    }
    assert_eq!(latest["activity"]["changes"].as_array().unwrap().len(), 5);
    let first = act(
        &mut desk,
        json!({"op":"track","track":"keys","pan":0.3}),
        &latest,
    )?;
    let error = act(
        &mut desk,
        json!({"op":"edit","edits":[
            {"path":["tracks","snare","mute"],"value":true},
            {"path":["tracks","keys","pan"],"value":0.6}
        ]}),
        &latest,
    )
    .unwrap_err();
    assert!(error.to_string().contains("pan"), "{error:#}");
    let after = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(after["score"], first["score"]);
    assert_eq!(after["token"], first["token"]);
    Ok(())
}

#[test]
fn undo_keeps_a_peers_other_note_in_a_clip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut first, start) = song(dir.path())?;
    let mut peer = Desk::default();
    peer.request(
        &json!({"op":"open","path":dir.path().join("song.phlp")}),
        false,
    )?;
    let edit = |v: &Value, key: &str, velocity: u8| {
        json!({"op":"notes","token":v["token"],"clip":"keys.1",
            "set":{key:note(v, "keys.1", key, json!({"velocity":velocity}))}})
    };
    let low = first.request(&edit(&start, "key0", 42), false)?;
    let answer = peer.request(&edit(&low, "key4", 87), false)?;
    let undo = first.request(
        &json!({"op":"reverse_edit","token":answer["token"],"target":low["token"]}),
        false,
    )?;
    let notes = &undo["score"]["playlist"]["patterns"]["keys.1"]["events"];
    assert_eq!(notes["key0"]["velocity"], 75);
    assert_eq!(notes["key4"]["velocity"], 87);
    let changed = peer.request(&edit(&undo, "key0", 78), false)?;
    assert!(first
        .request(
            &json!({"op":"reverse_edit","token":changed["token"],"target":undo["token"]}),
            false
        )
        .is_err());
    assert_eq!(
        peer.request(&json!({"op":"inspect"}), false)?["token"],
        changed["token"]
    );
    Ok(())
}

#[test]
fn waveform_edits_keep_independent_beat_and_frame_endpoints() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, song) = song(dir.path())?;
    let clips = desk.request(
        &json!({"op":"arrange","token":song["token"],"edits":[
            {"path":["tracks","loops"],"value":{"kind":"audio","name":"Loops","position":7}},
            {"path":["clips","beats"],"value":{"take":"Kick","track":"loops","span":[{"beat":1},{"beat":2}]}},
            {"path":["clips","mixed"],"value":{"take":"Snare","track":"loops","span":[12000,{"beat":1}]}}
        ]}),
        false,
    )?;
    let trimmed = desk.request(
        &json!({"op":"arrange","token":clips["token"],"edits":[
            {"path":["clips","beats","span"],"frames":[24000,36000]},
            {"path":["clips","mixed","span"],"frames":[36000,48000]}
        ]}),
        false,
    )?;
    assert_eq!(
        trimmed["score"]["clips"]["beats"]["span"][0],
        json!({"beat":1})
    );
    assert_eq!(trimmed["score"]["clips"]["mixed"]["span"][0], 36000);
    let faster = desk.request(
        &json!({"op":"arrange","token":trimmed["token"],"edits":[
            {"path":["tempo"],"value":[[0,150]]}
        ]}),
        false,
    )?;
    let score = &faster["score"];
    let bounds = |id: &str| philoop_music::span(score, 48000, 768000, &score["clips"][id]["span"]);
    assert_eq!(bounds("beats")?, [19200, 28800]);
    assert_eq!(bounds("mixed")?, [36000, 38400]);
    Ok(())
}

#[test]
fn streaming_limits_are_checked_in_both_edit_orders() -> Result<()> {
    let limits = &Desk::default().request(&json!({"op":"describe"}), false)?["playback_limits"];
    assert_eq!(limits["streamed_intervals"], 1024);
    assert_eq!(limits["simultaneous_streamed_intervals"], 128);
    let dir = tempfile::tempdir()?;
    let (mut desk, start) = song(dir.path())?;
    let wav = dir.path().join("long.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &vec![[0.05, 0.03]; 288000], true)?,
    )?;
    let hits = |token: &Value, count: usize| {
        let events = (0..count)
            .map(|i| {
                (
                    format!("hat{i}"),
                    json!({"pitch":60,"tick":i,"duration":120,"velocity":90}),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let edits: Vec<Value> = (1..=8)
            .map(|n| {
                json!({"path":["playlist","patterns",format!("hat.{n}"),"events"],
                "value":if n == 1 { json!(events) } else { json!({}) }})
            })
            .collect();
        json!({"op":"arrange","token":token,"edits":edits})
    };
    let load = |token: &Value| json!({"op":"load_sample","token":token,"track":"hat","file":wav});
    let refuse = |desk: &mut Desk, cmd: Value| -> Result<()> {
        let err = desk.request(&cmd, false).unwrap_err();
        assert!(
            format!("{err:#}").contains("too many streamed intervals"),
            "{err:#}"
        );
        assert_eq!(
            desk.request(&json!({"op":"inspect"}), false)?["token"],
            cmd["token"]
        );
        Ok(())
    };
    let many = desk.request(&hits(&start["token"], 129), false)?;
    refuse(&mut desk, load(&many["token"]))?;
    let fewer = desk.request(&hits(&many["token"], 128), false)?;
    let full = desk.request(&load(&fewer["token"]), false)?;
    let before = hear(&desk, &full)?;
    refuse(&mut desk, hits(&full["token"], 129))?;
    assert_eq!(before, hear(&desk, &full)?);
    Ok(())
}

#[test]
fn playlist_refuses_destructive_or_unplayable_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, state) = song(dir.path())?;
    let loops =
        json!({"path":["tracks","loops"],"value":{"kind":"audio","name":"Loops","position":7}});
    for (edits, reason) in [
        (json!([{"path":["playlist"]}]), "Keep the Playlist"),
        (
            json!([loops, {"path":["clips","extra"],"value":{"take":"Kick","track":"loops","span":[0,12000],"gain":1e100}}]),
            "Clip gain",
        ),
        (
            json!([{"path":["clips","extra"],"value":{"take":"Kick","span":[0,12000]}}]),
            "needs an audio track",
        ),
        (
            json!([{"path":["playlist","samplers","keys"]}]),
            "needs one instrument or Sampler",
        ),
        (
            json!([{"path":["tracks","keys","kind"],"value":"bus"}]),
            "Only an instrument track",
        ),
        (
            json!([
                {"path":["tracks","a"],"value":{"kind":"bus","name":"A","position":7,"output":"b"}},
                {"path":["tracks","b"],"value":{"kind":"bus","name":"B","position":8,"sends":{"a":0.0}}}
            ]),
            "feedback loop",
        ),
        (
            json!([{"path":["tracks","kick","output"],"value":"keys"}]),
            "isn't a bus",
        ),
        (
            json!([{"path":["tracks","kick","position"],"value":1}]),
            "share position",
        ),
        (
            json!([{"path":["playlist","channels"],"value":{}}]),
            "earlier Playlist",
        ),
    ] {
        let err = desk
            .request(
                &json!({"op":"arrange","edits":edits,"token":state["token"]}),
                false,
            )
            .unwrap_err();
        assert!(format!("{err:#}").contains(reason), "{err:#}");
        assert_eq!(
            desk.request(&json!({"op":"inspect"}), false)?["token"],
            state["token"]
        );
    }
    Ok(())
}

#[test]
fn inactive_patch_edits_cannot_break_a_reconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, live) = song(dir.path())?;
    let original = hear(&desk, &live)?;
    let mut graph = live["score"]["effects"]["colour"]["graph"].clone();
    graph["nodes"]["warm_l"]["input"] = json!("warm_l");
    let reject = |desk: &mut Desk, state: &Value, reason: &str| -> Result<()> {
        for cmd in [
            json!({"op":"edit_patch","id":"colour","graph":graph,"token":state["token"]}),
            json!({"op":"arrange","token":state["token"],"edits":[
                {"path":["effects","colour","graph"],"value":graph}
            ]}),
        ] {
            let err = desk.request(&cmd, false).unwrap_err();
            assert!(format!("{err:#}").contains(reason), "{err:#}");
            assert_eq!(
                desk.request(&json!({"op":"inspect"}), false)?["token"],
                state["token"]
            );
        }
        Ok(())
    };
    reject(&mut desk, &live, "cycle")?;
    let route = |state: &Value, effects: Value| {
        json!({"op":"arrange","token":state["token"],
        "edits":[{"path":["tracks","keys","effects"],"value":effects}]})
    };
    let bypassed = desk.request(&route(&live, json!([])), false)?;
    assert_ne!(hear(&desk, &bypassed)?, original);
    reject(&mut desk, &bypassed, "cycle")?;
    let connected = desk.request(&route(&bypassed, json!(["colour"])), false)?;
    assert_eq!(hear(&desk, &connected)?, original);
    Ok(())
}

#[test]
fn invalid_clip_notes_are_atomic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    for (field, value) in [
        ("instrument", json!(["kick", "keys"])),
        ("clips", json!({})),
        ("patterns", json!({})),
        ("track", json!(1)),
        ("length", json!(3840)),
        ("length_steps", json!(16)),
        ("name", json!(" ")),
        (
            "events",
            json!({"bad":{"tick":2,"pitch":111,"velocity":0,"duration":500}}),
        ),
        (
            "events",
            json!({"named":{"channel":"kick","tick":0,"pitch":60,"velocity":90,"duration":240}}),
        ),
    ] {
        let result=desk.request(&json!({"op":"arrange","token":v["token"],"edits":[{"path":["playlist","patterns","kick.1",field],"value":value}]}),false);
        assert!(result.is_err(), "{field} {value}");
    }
    assert_eq!(
        desk.request(&json!({"op":"inspect"}), false)?["token"],
        v["token"]
    );
    Ok(())
}

#[test]
fn mixer_automation_is_audible_mutable_and_reversible() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let guide = desk.request(&json!({"op":"describe","operation":"automation"}), false)?;
    assert_eq!(guide["example"]["op"], "automation");
    assert_eq!(
        guide["fields"],
        json!(["track", "parameter", "lane", "remove"])
    );
    let unity = bars(&desk, &v, 1)?;
    let manual = act(
        &mut desk,
        json!({"op":"track","track":"master","gain":0.5}),
        &v,
    )?;
    let original = bars(&desk, &manual, 1)?;
    let write = json!({"op":"automation","track":"master","parameter":"gain",
        "lane":{"points":[[240,0.0],[1920,1.0],[40000,0.5]],"mode":"step"}});
    let automated = act(&mut desk, write.clone(), &manual)?;
    assert_eq!(automated["score"]["tracks"], manual["score"]["tracks"]);
    assert_eq!(automated["frames"], manual["frames"]);
    assert_eq!(
        automated["score"]["playlist"]["automation"]["backing"]["gain"],
        write["lane"]
    );
    let mix = bars(&desk, &automated, 1)?;
    assert!(silent(&mix[..BAR / 2]));
    assert!(loud(&mix[BAR / 2..]));
    assert!(close(&mix[BAR / 2..], &unity[BAR / 2..]));
    let muted = act(
        &mut desk,
        json!({"op":"automation_clip","track":"master/gain",
            "edit":{"action":"mute","id":"1","mute":true}}),
        &automated,
    )?;
    assert!(close(&bars(&desk, &muted, 1)?, &original));
    let restored = reverse(&mut desk, &muted, &muted)?;
    assert_eq!(restored["digest"], automated["digest"]);
    let removed = act(
        &mut desk,
        json!({"op":"automation","track":"backing","parameter":"gain","remove":true}),
        &restored,
    )?;
    assert_eq!(removed["digest"], manual["digest"]);
    Ok(())
}

#[test]
fn automation_is_always_on_even_where_an_older_song_saved_a_bypass() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let song = act(&mut desk, json!({"op":"add_automation","id":"1"}), &v)?;
    let bypassed = json!({"points":[[0,0.0]],"mode":"linear","bypass":true});
    for cmd in [
        json!({"op":"automation","track":"master","parameter":"gain","lane":bypassed}),
        json!({"op":"automation_curve","id":"1","lane":bypassed}),
        json!({"op":"automation_curve","id":"1","source":bypassed}),
    ] {
        let error = act(&mut desk, cmd.clone(), &song).unwrap_err();
        assert!(
            format!("{error:#}").contains("Mute its clips"),
            "{cmd} {error:#}"
        );
    }
    assert!(loud(&bars(&desk, &song, 1)?));
    let old = act(
        &mut desk,
        json!({"op":"arrange","edits":[
            {"path":["playlist","automation"],"value":{"backing":{"gain":bypassed}}}
        ]}),
        &song,
    )?;
    let mut lane = old["score"]["playlist"]["automation"]["backing"]["gain"].clone();
    assert_eq!(lane["bypass"], true);
    assert!(silent(&bars(&desk, &old, 1)?));
    lane["points"] = json!([[0, 1.0]]);
    lane["bypass"] = json!(false);
    let next = act(
        &mut desk,
        json!({"op":"automation","track":"master","parameter":"gain","lane":lane}),
        &old,
    )?;
    assert_eq!(
        next["score"]["playlist"]["automation"]["backing"]["gain"],
        json!({"points":[[0,1.0]],"mode":"linear"})
    );
    Ok(())
}

#[test]
fn editing_direct_automation_clips_preserves_manual_settings_and_empty_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, song) = song(dir.path())?;
    let before = bars(&desk, &song, 1)?;
    assert!(loud(&before));
    let silent_lane = act(
        &mut desk,
        json!({"op":"automation","track":"master","parameter":"gain","lane":{
            "clips":[{"id":"1","tick":0,"length":1920,"source":{"points":[[0,0.0]]}}]
        }}),
        &song,
    )?;
    assert!(silent(&bars(&desk, &silent_lane, 1)?));
    let edit = |edit: Value| json!({"op":"automation_clip","track":"master/gain","edit":edit});
    let muted = act(
        &mut desk,
        edit(json!({"action":"mute","id":"1","mute":true})),
        &silent_lane,
    )?;
    assert!(close(&bars(&desk, &muted, 1)?, &before));
    let restored = reverse(&mut desk, &muted, &muted)?;
    assert_eq!(restored["digest"], silent_lane["digest"]);
    let linked = run(
        &mut desk,
        &restored,
        json!([
            edit(json!({"action":"duplicate","id":"1","new_id":"2","tick":1920,"linked":true})),
            edit(json!({"action":"source","id":"2","source":{"points":[[0,1.0]]}}))
        ]),
    )?;
    assert!(close(&bars(&desk, &linked, 1)?, &before));
    let clips = &linked["score"]["playlist"]["automation"]["backing"]["gain"]["clips"];
    assert_eq!(clips[1]["source"], clips[0]["source"]);
    assert_eq!(clips[0]["source"]["points"][0][1], 1.0);
    let empty = run(
        &mut desk,
        &linked,
        json!([
            edit(json!({"action":"delete","id":"2"})),
            edit(json!({"action":"delete","id":"1"}))
        ]),
    )?;
    assert_eq!(
        empty["score"]["playlist"]["automation"]["backing"]["gain"]["points"],
        json!([])
    );
    assert_eq!(empty["score"]["tracks"], song["score"]["tracks"]);
    assert!(close(&bars(&desk, &empty, 1)?, &before));
    Ok(())
}

#[test]
fn mixer_automation_bends_are_audible_and_undoable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let unity = bars(&desk, &v, 1)?;
    let guide = desk.request(&json!({"op":"describe","operation":"automation"}), false)?;
    let mut command = guide["example"].clone();
    command["track"] = json!("master");
    let automated = act(&mut desk, command, &v)?;
    let points = &automated["score"]["playlist"]["automation"]["backing"]["gain"];
    assert_eq!(points["bends"]["0"], 0.5);
    let heard = bars(&desk, &automated, 1)?;
    assert!(loud(&heard[BAR / 2..]));
    for (frame, (source, sample)) in unity.iter().zip(heard).enumerate() {
        let progress = frame as f64 / BAR as f64;
        let gain = (-3. * progress).exp_m1() / (-3.0_f64).exp_m1();
        assert!((sample[0] - source[0] * gain as f32).abs() < 2e-6);
    }
    let restored = reverse(&mut desk, &automated, &automated)?;
    assert_eq!(restored["digest"], v["digest"]);
    Ok(())
}

fn automation_values(view: &Value) -> Result<Value> {
    let mut automation = view["score"]["playlist"]["automation"].clone();
    for channels in automation.as_object_mut().unwrap().values_mut() {
        for data in channels.as_object_mut().unwrap().values_mut() {
            let lane: philoop_music::automation::Lane = serde_json::from_value(data.take())?;
            *data = json!(lane.flatten());
        }
    }
    Ok(automation)
}

#[test]
fn mixer_automation_follows_clones_and_is_removed_with_its_targets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let setup = run(
        &mut desk,
        &v,
        json!([
            {"op":"add_track","kind":"bus","id":"verb"},
            {"op":"connect","track":"keys","to":"verb"},
            {"op":"automation","track":"keys","parameter":"output:verb","lane":{"points":[[0,0.2],[240,1.0]]}},
            {"op":"automation","track":"keys","parameter":"pan","lane":{"points":[[0,-1.0],[960,1.0]]}},
            {"op":"automation","track":"verb","parameter":"gain","lane":{"points":[[0,0.3]]}},
            {"op":"clone_track","track":"keys","id":"double"}
        ]),
    )?;
    let keys = &setup["score"]["playlist"]["automation"]["keys"];
    assert_eq!(keys["output:verb"]["clips"][0]["row"], 5);
    assert_eq!(keys["pan"]["clips"][0]["row"], 6);
    let lanes = automation_values(&setup)?;
    assert_eq!(lanes["keys"]["pan"]["mode"], "linear");
    assert_eq!(lanes["double"], lanes["keys"]);
    let disconnected = act(
        &mut desk,
        json!({"op":"connect","track":"double","to":"verb","remove":true}),
        &setup,
    )?;
    let next = automation_values(&disconnected)?;
    assert!(next["double"].get("output:verb").is_none());
    assert_eq!(next["double"]["pan"], lanes["double"]["pan"]);
    assert_eq!(next["keys"], lanes["keys"]);
    let deleted = act(
        &mut desk,
        json!({"op":"delete_track","track":"verb"}),
        &disconnected,
    )?;
    assert_eq!(
        automation_values(&deleted)?,
        json!({"keys":{"pan":lanes["keys"]["pan"]},"double":{"pan":lanes["double"]["pan"]}})
    );
    let restored = reverse(&mut desk, &deleted, &deleted)?;
    assert_eq!(restored["digest"], disconnected["digest"]);
    let reset = act(
        &mut desk,
        json!({"op":"track","track":"keys","reset":true}),
        &restored,
    )?;
    assert!(reset["score"]["playlist"]["automation"]
        .get("keys")
        .is_none());
    Ok(())
}

#[test]
fn patch_and_slot_lanes_clone_and_disappear_with_their_own_device() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let setup = run(
        &mut desk,
        &v,
        json!([
            {"op":"automation","track":"keys","parameter":"effect/colour/Brightness","lane":{"points":[[0,200],[960,8000]]}},
            {"op":"automation","track":"keys","parameter":"slot/colour/mix","lane":{"points":[[0,0.2],[240,1.0]]}},
            {"op":"automation","track":"keys","parameter":"slot/colour/bypass","lane":{"mode":"step","points":[[0,0],[960,1]]}},
            {"op":"clone_track","track":"keys","id":"copy"}
        ]),
    )?;
    let copy = &automation_values(&setup)?["copy"];
    let fx = setup["score"]["tracks"]["copy"]["effects"][0]
        .as_str()
        .context("Missing copied effect")?;
    assert_ne!(fx, "colour");
    assert_eq!(
        copy[format!("effect/{fx}/Brightness")]["points"],
        json!([[0, 200.], [960, 8000.]])
    );
    assert_eq!(
        copy[format!("slot/{fx}/mix")]["points"],
        json!([[0, 0.2], [240, 1.0]])
    );
    assert_eq!(copy[format!("slot/{fx}/bypass")]["mode"], "step");
    let removed = act(
        &mut desk,
        json!({"op":"remove_effect","track":"keys","slot":1}),
        &setup,
    )?;
    assert!(removed["score"]["playlist"]["automation"]
        .get("keys")
        .is_none());
    assert_eq!(&automation_values(&removed)?["copy"], copy);
    Ok(())
}

#[test]
fn tempo_automation_drives_song_length_and_grid_and_muting_restores_the_map() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, original) = song(dir.path())?;
    let op = json!({"op":"automation","track":"master","parameter":"tempo","lane":{"mode":"step","points":[[0,120],[960,60]]}});
    let changed = act(&mut desk, op, &original)?;
    let clock = philoop_music::Clock::new(48000, u64::MAX, &changed["score"])?;
    assert_eq!(clock.position(&json!({"beat":2}))?, 72000);
    assert_eq!(original["score"]["tempo"], changed["score"]["tempo"]);
    assert!(changed["frames"].as_u64() > original["frames"].as_u64());
    let muted = act(
        &mut desk,
        json!({"op":"automation_clip","track":"master/tempo",
            "edit":{"action":"mute","id":"1","mute":true}}),
        &changed,
    )?;
    assert_eq!(muted["frames"], original["frames"]);
    Ok(())
}

#[test]
fn lanes_take_names_colors_and_lights_without_touching_clips_or_the_mixer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let rows = |v: &Value| v["score"]["playlist"]["rows"].clone();
    let all = bars(&desk, &v, 1)?;
    let named = act(
        &mut desk,
        json!({"op":"lane","row":1,"name":" Drums ","color":"#51c090"}),
        &v,
    )?;
    assert_eq!(
        rows(&named),
        json!({"1":{"name":"Drums","color":"#51c090"}})
    );
    assert_eq!(bars(&desk, &named, 1)?, all);

    let muted = act(&mut desk, json!({"op":"lane","row":1,"mute":true}), &named)?;
    let quiet = bars(&desk, &muted, 1)?;
    assert_ne!(quiet, all);
    assert_eq!(muted["score"]["tracks"], v["score"]["tracks"]);
    assert_eq!(
        muted["score"]["playlist"]["placements"],
        v["score"]["playlist"]["placements"]
    );
    let back = reverse(&mut desk, &muted, &muted)?;
    assert_eq!(back["score"], named["score"]);
    let clip = act(
        &mut desk,
        json!({"op":"mute_clip","clip":"kick.1","mute":true}),
        &back,
    )?;
    assert_eq!(bars(&desk, &clip, 1)?, quiet);
    let back = reverse(&mut desk, &clip, &clip)?;

    let solo = act(&mut desk, json!({"op":"solo","rows":[1,3]}), &back)?;
    assert_eq!(
        rows(&solo),
        json!({"1":{"name":"Drums","color":"#51c090","solo":true},"3":{"solo":true}})
    );
    let alone = act(
        &mut desk,
        json!({"op":"lane","row":1,"solo":false,"mute":true}),
        &solo,
    )?;
    let without = act(&mut desk, json!({"op":"solo","rows":[]}), &alone)?;
    assert_eq!(bars(&desk, &without, 1)?, quiet);
    let plain = act(
        &mut desk,
        json!({"op":"lane","row":1,"name":null,"color":null,"mute":false}),
        &without,
    )?;
    assert_eq!(rows(&plain), json!({"1":{},"3":{}}));
    assert_eq!(bars(&desk, &plain, 1)?, all);

    for (cmd, reason) in [
        (json!({"op":"lane","name":"Bass"}), "with row, 1 to 500"),
        (
            json!({"op":"lane","row":0,"mute":true}),
            "between 1 and 500",
        ),
        (
            json!({"op":"lane","row":501,"name":"X"}),
            "between 1 and 500",
        ),
        (json!({"op":"lane","row":2}), "Supply a name"),
        (json!({"op":"lane","row":2,"color":"red"}), "#RRGGBB"),
        (json!({"op":"lane","row":2,"mute":"yes"}), "Invalid mute"),
        (
            json!({"op":"lane","row":2,"track":"kick","mute":true}),
            "Unexpected field track",
        ),
        (json!({"op":"solo"}), "either tracks or rows"),
        (
            json!({"op":"solo","tracks":["kick"],"rows":[1]}),
            "either tracks or rows",
        ),
        (json!({"op":"solo","rows":[0]}), "between 1 and 500"),
        (json!({"op":"solo","rows":["kick"]}), "Invalid rows"),
    ] {
        let error = format!("{:#}", act(&mut desk, cmd.clone(), &plain).unwrap_err());
        assert!(error.contains(reason), "{cmd}: {error}");
    }
    let now = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(now["token"], plain["token"]);
    Ok(())
}

#[test]
fn a_musician_and_an_agent_change_lanes_at_once_and_each_undoes_their_own() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut musician, start) = song(dir.path())?;
    let mut agent = Desk::default();
    agent.request(
        &json!({"op":"open","path":dir.path().join("song.phlp")}),
        false,
    )?;
    let rows = |v: &Value| v["score"]["playlist"]["rows"].clone();
    let muted = act(
        &mut musician,
        json!({"op":"lane","row":3,"mute":true}),
        &start,
    )?;
    let named = act(
        &mut agent,
        json!({"op":"lane","row":5,"name":"Pads"}),
        &start,
    )?;
    assert_eq!(named["rebased_from"], start["token"]);
    assert_eq!(rows(&named), json!({"3":{"mute":true},"5":{"name":"Pads"}}));
    let seen = agent.request(
        &json!({"op":"activity","since":start["token"],"include_self":true}),
        false,
    )?;
    assert_eq!(
        seen["changes"][0]["summary"],
        json!(["playlist / rows / 3 (mute true)"])
    );
    let unmuted = reverse(&mut musician, &named, &muted)?;
    assert_eq!(rows(&unmuted), json!({"5":{"name":"Pads"}}));

    let blue = act(
        &mut agent,
        json!({"op":"lane","row":5,"color":"#5882ba"}),
        &unmuted,
    )?;
    let muted = act(
        &mut musician,
        json!({"op":"lane","row":5,"mute":true}),
        &unmuted,
    )?;
    assert_eq!(
        rows(&muted),
        json!({"5":{"name":"Pads","color":"#5882ba","mute":true}})
    );
    let plain = reverse(&mut agent, &muted, &blue)?;
    assert_eq!(rows(&plain), json!({"5":{"name":"Pads","mute":true}}));

    let solo = act(&mut musician, json!({"op":"solo","rows":[2]}), &plain)?;
    let error = act(&mut agent, json!({"op":"solo","rows":[4]}), &plain).unwrap_err();
    assert!(format!("{error:#}").contains("conflict"), "{error:#}");
    let now = agent.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(now["token"], solo["token"]);
    Ok(())
}

#[test]
fn clips_from_a_musician_and_an_agent_go_on_top_and_survive_reopening() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut musician, start) = song(dir.path())?;
    let path = dir.path().join("song.phlp");
    let mut agent = Desk::default();
    agent.request(&json!({"op":"open","path":path}), false)?;
    let picker = |desk: &mut Desk| -> Result<Value> {
        let view = desk.request(&json!({"op":"refresh"}), false)?;
        Ok(view["song"]["pages"]["picker"].clone())
    };
    let first = picker(&mut musician)?;
    assert!(start["score"]["playlist"].get("picker").is_none());
    let on_top = |cards: &[&str], tab: &str| {
        let mut all: Vec<_> = cards.iter().map(|card| json!(card)).collect();
        all.extend(first[tab].as_array().unwrap().iter().cloned());
        json!(all)
    };
    let mine = act(
        &mut musician,
        json!({"op":"add_pattern","id":"mine","name":"Mine"}),
        &start,
    )?;
    let theirs = act(
        &mut agent,
        json!({"op":"add_pattern","id":"theirs","name":"Theirs"}),
        &start,
    )?;
    assert_eq!(theirs["applied_to"], mine["token"]);
    assert_eq!(
        picker(&mut musician)?["midi"],
        on_top(&["midi:theirs", "midi:mine"], "midi")
    );

    let hit = sound(dir.path(), "air.wav", "Kick")?;
    let air = act(
        &mut agent,
        json!({"op":"import","path":hit,"source":true}),
        &theirs,
    )?;
    let vox = act(
        &mut musician,
        json!({"op":"add_track","kind":"audio","name":"Vox"}),
        &air,
    )?;
    let curve = act(&mut musician, json!({"op":"add_automation"}), &vox)?;
    let gain = act(
        &mut musician,
        json!({"op":"automation","track":"master","parameter":"gain","lane":{"points":[[0,1.0]]}}),
        &curve,
    )?;
    let air_last = act(
        &mut agent,
        json!({"op":"move_card","card":"audio:air","below":"audio:vox"}),
        &gain,
    )?;
    let new = act(&mut musician, json!({"op":"add_automation"}), &air_last)?;
    let moved = act(
        &mut agent,
        json!({"op":"move_card","card":"automation:/1"}),
        &air_last,
    )?;
    assert_eq!(moved["applied_to"], new["token"]);
    let activity = musician.request(
        &json!({"op":"activity","since":vox["token"],"include_self":true}),
        false,
    )?;
    let said: Vec<_> = activity["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["summary"].to_string())
        .collect();
    assert_eq!(said.iter().filter(|s| s.contains("picker")).count(), 1);
    assert_eq!(said.last().unwrap(), r#"["Reordered the picker"]"#);

    let shown = picker(&mut agent)?;
    assert_eq!(shown["audio"], on_top(&["audio:vox", "audio:air"], "audio"));
    let cards = shown["automation"].as_array().unwrap();
    assert_eq!(
        cards.len(),
        first["automation"].as_array().unwrap().len() + 3
    );
    assert!(cards[..2].contains(&json!("automation:/1")), "{cards:?}");
    assert!(cards[..2].contains(&json!("automation:/2")), "{cards:?}");
    assert_eq!(cards[2], "automation:backing/gain");
    drop((musician, agent));
    let mut reopened = Desk::default();
    reopened.request(&json!({"op":"open","path":path}), false)?;
    assert_eq!(picker(&mut reopened)?, shown);
    Ok(())
}

#[test]
fn invalid_mixer_automation_is_rejected_atomically() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    for (track, parameter, points) in [
        ("absent", "gain", json!([[0, 1]])),
        ("keys", "gain", json!([[0, 1], [0, 0]])),
        ("keys", "gain", json!([[1, 0], [0, 1]])),
        ("keys", "gain", json!([[0, 2]])),
        ("keys", "gain", json!([[0, -0.01]])),
        ("keys", "pan", json!([[0, -1.01]])),
        ("keys", "output:absent", json!([[0, 1]])),
        ("keys", "unknown", json!([[0, 1]])),
        ("keys", "mute", json!([[0, 1]])),
        ("keys", "eq/3/db", json!([[0, 1]])),
        ("keys", "eq/0/hz", json!([[0, 0]])),
        ("keys", "eq/2/width", json!([[0, 1.1]])),
        ("keys", "stereo_sep", json!([[0, -1.1]])),
        ("keys", "effect/colour/nonexistent", json!([[0, 1]])),
        ("keys", "slot/colour/mix", json!([[0, -0.1]])),
        ("keys", "slot/colour/bypass", json!([[0, 1]])),
        ("keys", "tempo", json!([[0, 90]])),
        ("backing", "tempo", json!([[0, 0]])),
    ] {
        let lane = json!({"points":points});
        let write = json!({"op":"automation","track":track,"parameter":parameter,"lane":lane});
        assert!(act(&mut desk, write.clone(), &v).is_err(), "{write}");
        let raw = json!({"op":"arrange","edits":[
            {"path":["playlist","automation"],"value":{track:{parameter:lane}}}
        ]});
        assert!(act(&mut desk, raw.clone(), &v).is_err(), "{raw}");
    }
    for cmd in [
        json!({"op":"automation","track":"keys","parameter":"gain"}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"clips":[],"points":[]}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"clips":[
            {"id":"1","tick":0,"length":960,"mute":true,"source":{"points":[[0,-1.0]]}}
        ]}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"points":[[0,1]]},"remove":true}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"points":[[0,1]],"mode":"hold"}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"points":[[0,1],[960,0]],"bends":{"0":1.1}}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"points":[[0,1],[960,0]],"bends":{"960":0.5}}}),
        json!({"op":"automation","track":"keys","parameter":"gain","lane":{"points":[[0,1],[960,0]],"mode":"step","bends":{"0":0.5}}}),
    ] {
        assert!(act(&mut desk, cmd.clone(), &v).is_err(), "{cmd}");
    }
    assert_eq!(
        desk.request(&json!({"op":"inspect"}), false)?["token"],
        v["token"]
    );
    Ok(())
}

#[test]
fn automation_and_nested_undo_on_a_track_effect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let before = hear(&desk, &v)?;
    let p = json!([
        "effects",
        "colour",
        "graph",
        "nodes",
        "Brightness",
        "events"
    ]);
    let automate = |token: &Value, v| json!({"op":"arrange","token":token,"edits":[{"path":p,"value":[{"frame":672000,"value":v,"ramp":96000}]}]});
    let a = desk.request(&automate(&v["token"], 260), false)?;
    let changed = hear(&desk, &a)?;
    assert_eq!(changed[..672000], before[..672000]);
    assert_ne!(changed[672000..], before[672000..]);
    let b = desk.request(&automate(&a["token"], 1600), false)?;
    let reverse = |from: &Value, target: &Value| json!({"op":"reverse_edit","token":from["token"],"target":target["token"]});
    assert!(desk.request(&reverse(&b, &a), false).is_err());
    let ub = desk.request(&reverse(&b, &b), false)?;
    let ua = desk.request(&reverse(&ub, &a), false)?;
    assert_eq!(ua["digest"], v["digest"]);
    let ra = desk.request(&reverse(&ua, &ua), false)?;
    let rb = desk.request(&reverse(&ra, &ub), false)?;
    assert_eq!(rb["digest"], b["digest"]);
    Ok(())
}

#[test]
fn markers_leave_tails_intact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let pickup = json!({"tick":3839,"duration":120,"pitch":60,"velocity":127});
    let a = act(
        &mut desk,
        json!({"op":"notes","clip":"snare.1","set":{"pickup":pickup}}),
        &v,
    )?;
    let before = hear(&desk, &a)?;
    let b = desk.request(
        &json!({"op":"arrange","token":a["token"],"edits":[
            {"path":["playlist","markers","Turn"],"value":3840},
            {"path":["playlist","markers","Opening"]}
        ]}),
        false,
    )?;
    assert_eq!(before, hear(&desk, &b)?);
    assert_eq!(
        desk.preview(b["token"].as_str().unwrap(), &json!([95940, 97000]))?,
        before[95940..97000]
    );
    Ok(())
}

#[test]
fn meter_regroups_bars_without_moving_sound() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    assert!(v["score"].get("meter").is_none());
    let before = hear(&desk, &v)?;
    for bad in [
        json!([3, 3]),
        json!([0, 4]),
        json!([7, 32]),
        json!("3/4"),
        json!(null),
    ] {
        let rejected = desk.request(
            &json!({"op":"arrange","token":v["token"],"edits":[{"path":["meter"],"value":bad}]}),
            false,
        );
        let error = format!("{:#}", rejected.unwrap_err());
        assert!(error.contains("meter"), "{error}");
    }
    let waltz = desk.request(
        &json!({"op":"arrange","token":v["token"],"edits":[{"path":["meter"],"value":[3,4]}]}),
        false,
    )?;
    assert_eq!(waltz["score"]["meter"], json!([3, 4]));
    assert_eq!(waltz["score"]["playlist"], v["score"]["playlist"]);
    assert_eq!(before, hear(&desk, &waltz)?);
    let reopened = Desk::default().request(
        &json!({"op":"open","path":dir.path().join("song.phlp")}),
        false,
    )?;
    assert_eq!(reopened["score"]["meter"], json!([3, 4]));
    let undo = reverse(&mut desk, &waltz, &waltz)?;
    assert!(undo["score"].get("meter").is_none());
    assert_eq!(before, hear(&desk, &undo)?);
    let classic = desk.request(
        &json!({"op":"new","playlist":false,"bpm":90,"path":dir.path().join("classic.phlp")}),
        false,
    )?;
    let compound = desk.request(
        &json!({"op":"edit","token":classic["token"],"edits":[{"path":["meter"],"value":[6,8]}]}),
        false,
    )?;
    assert_eq!(compound["score"]["meter"], json!([6, 8]));
    Ok(())
}

#[test]
fn first_audio_rows_on_a_minimal_playlist() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let (mut desk, v) = song_with_sampler(&path)?;
    let wav = dir.path().join("hit.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.5; 2]; 4800], false)?,
    )?;
    let a = act(
        &mut desk,
        json!({"op":"arrange","edits":[{"path":["clips"]},{"path":["takes"]}]}),
        &v,
    )?;
    assert!(a["score"].get("clips").is_none() && a["score"].get("takes").is_none());
    for cmd in [
        json!({"op":"load_sample","track":"sampler","file":wav}),
        json!({"op":"add_track","kind":"instrument","file":sound(dir.path(), "Kick.wav", "Kick")?}),
        json!({"op":"instrument","track":"sampler","file":wav}),
        json!({"op":"import","path":wav,"start":1000}),
    ] {
        let now = desk.request(&json!({"op":"inspect"}), false)?;
        let b = act(&mut desk, cmd, &now)?;
        assert!(b["score"]["takes"].is_object());
        let restored = reverse(&mut desk, &b, &b)?;
        assert_eq!(restored["digest"], a["digest"]);
    }
    Ok(())
}

#[test]
fn a_scoped_snare_and_a_shared_choice_survive_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let path = desk.path()?.to_owned();
    let selection = json!({"clip":"snare.8","events":["snare-4"]});
    let request = philoop_agent::harness::task(
        &path,
        &v,
        &json!({"text":"Soften this hit","selection":selection}),
    )?;
    philoop_agent::harness::verify_request(&path, &request)?;
    let old = hear(&desk, &v)?;
    let soft = note(&v, "snare.8", "snare-4", json!({"velocity":39}));
    let done = act(
        &mut desk,
        json!({"op":"sequence","operations":[
            {"op":"notes","clip":request["selection"]["clip"],"set":{"snare-4":soft}},
            {"op":"clip","clip":"snare.8","name":"Ending"}
        ]}),
        &v,
    )?;
    let receipts = done["receipts"].as_array().unwrap().clone();
    assert_eq!(receipts.len(), 2);
    let change = desk.request(&json!({"op":"inspect"}), false)?;
    let changed = hear(&desk, &change)?;
    assert!(old[..696000] == changed[..696000]);
    assert!(old[696000..708000] != changed[696000..708000]);
    assert!(old[708000..] == changed[708000..]);
    let mut softer = v["score"].clone();
    softer["playlist"]["patterns"]["snare.8"]["events"]["snare-4"]["velocity"] = json!(39);
    let mut current = change.clone();
    for (stack, expected) in [
        (0, &softer),
        (0, &v["score"]),
        (1, &softer),
        (1, &change["score"]),
    ] {
        desk = Desk::default();
        let opened = desk.request(&json!({"op":"open","path":path}), false)?;
        assert_eq!(current["token"], opened["token"]);
        let h = desk.request(
            &json!({"op":"edit_history","token":current["token"]}),
            false,
        )?;
        let target = h["history"][stack].as_array().unwrap().last().unwrap();
        current = desk.request(
            &json!({"op":"reverse_edit","target":target,"token":current["token"]}),
            false,
        )?;
        assert_eq!(current["score"], *expected);
    }
    let shared = note(&v, "snare.6", "snare-4", json!({"velocity":39}));
    let done = desk.request(
        &json!({"op":"sequence","token":current["token"],"operations":[
            {"op":"delete_clip","clip":"snare.7"},
            {"op":"delete_pattern","pattern":"snare.7"},
            {"op":"duplicate_clip","clip":"snare.6","linked":true,"id":"snare.7"},
            {"op":"notes","clip":"snare.7","set":{"snare-4":shared}},
            {"op":"track","track":"master","gain":0.6}
        ]}),
        false,
    )?;
    assert_eq!(done["receipts"].as_array().unwrap().len(), 5);
    assert_eq!(done["outcomes"][2]["id"], "snare.7");
    let undone = desk.request(
        &json!({"op":"reverse_edit","token":done["token"],"target":done["receipts"][4]}),
        false,
    )?;
    let all = hear(&desk, &undone)?;
    for bar in 0..8 {
        let at = bar * BAR + 24000;
        let soft = all[at..at + 512] != old[at..at + 512];
        assert_eq!(soft, bar == 5 || bar == 6 || bar == 7, "bar {}", bar + 1);
    }
    Ok(())
}

#[test]
fn selective_undo_keeps_an_unlinked_copys_own_notes() -> Result<()> {
    for unlink in [false, true] {
        let dir = tempfile::tempdir()?;
        let (mut desk, start) = song(dir.path())?;
        let base = run(
            &mut desk,
            &start,
            json!([
                {"op":"delete_clip","clip":"kick.8"},
                {"op":"delete_pattern","pattern":"kick.8"},
                {"op":"duplicate_clip","clip":"kick.1","linked":true,"tick":26880,"id":"kick.8"}
            ]),
        )?;
        let soft = note(&base, "kick.1", "kick-0", json!({"velocity":18}));
        let kick = act(
            &mut desk,
            json!({"op":"notes","clip":"kick.1","set":{"kick-0":soft}}),
            &base,
        )?;
        let next = if unlink {
            act(
                &mut desk,
                json!({"op":"unlink_clip","clip":"kick.8"}),
                &kick,
            )?
        } else {
            let snare = note(&base, "snare.1", "snare-4", json!({"velocity":41}));
            act(
                &mut desk,
                json!({"op":"notes","clip":"snare.1","set":{"snare-4":snare}}),
                &kick,
            )?
        };
        let mix = act(
            &mut desk,
            json!({"op":"track","track":"kick","gain":0.39}),
            &next,
        )?;
        let undo = reverse(&mut desk, &mix, &kick)?;
        let list = &undo["score"]["playlist"];
        assert_eq!(
            list["patterns"]["kick.1"]["events"]["kick-0"]["velocity"],
            105
        );
        let last = list["placements"]["kick.8"]["pattern"].as_str().unwrap();
        assert_eq!(last, if unlink { "kick.8" } else { "kick.1" });
        assert_eq!(
            list["patterns"][last]["events"]["kick-0"]["velocity"],
            if unlink { 18 } else { 105 }
        );
        if !unlink {
            assert_eq!(
                list["patterns"]["snare.1"]["events"]["snare-4"]["velocity"],
                41
            );
        }
        assert_eq!(undo["score"]["tracks"]["kick"]["gain"], 0.39);
    }
    Ok(())
}

#[test]
fn a_chord_in_the_last_of_eight_linked_clips() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let mut desk = Desk::default();
    let v = desk.request(
        &json!({"op":"new","path":path,"playlist":true,"bpm":120}),
        false,
    )?;
    let v = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument","file":sound(dir.path(), "Sub Bass.wav", "Bass")?}),
        &v,
    )?;
    let mut edits = vec![
        json!({"path":["playlist","patterns","bass"],"value":{"name":"Answer","events":{
        "a":{"tick":0,"duration":960,"velocity":88,"pitch":36},
        "b":{"tick":0,"duration":960,"velocity":74,"pitch":43},
        "c":{"tick":7680,"duration":960,"velocity":90,"pitch":40}
        }}}),
    ];
    for i in 0..8 {
        edits.push(json!({"path":["playlist","placements",format!("bar{i}")],"value":{"pattern":"bass","tick":i*15360,"track":"sub-bass"}}));
    }
    let v = act(&mut desk, json!({"op":"arrange","edits":edits}), &v)?;
    let scope = json!({"clip":"bar7","events":["a","b"]});
    let task = philoop_agent::harness::task(
        &path,
        &v,
        &json!({"text":"Soften this chord","selection":scope}),
    )?;
    philoop_agent::harness::verify_request(&path, &task)?;
    let listen =
        |d: &Desk, s: &Value| d.preview(s["token"].as_str().unwrap(), &json!([0, 3072000]));
    let old = listen(&desk, &v)?;
    let quiet = |id: &str| note(&v, "bar7", id, json!({"velocity":42,"pan":-100}));
    let done = act(
        &mut desk,
        json!({"op":"sequence","operations":[
            {"op":"unlink_clip","clip":task["selection"]["clip"]},
            {"op":"notes","clip":"bar7","set":{"a":quiet("a"),"b":quiet("b")}}
        ]}),
        &v,
    )?;
    let receipts = done["receipts"].as_array().unwrap().clone();
    assert_eq!(done["outcomes"][0]["id"], "bar7");
    let changed = desk.request(&json!({"op":"inspect"}), false)?;
    let after = listen(&desk, &changed)?;
    let start = 7 * 384000;
    assert!(old[..start] == after[..start]);
    assert!(after[start..start + 24000].iter().any(|s| s[0] != 0.));
    assert!(after[start..start + 24000].iter().all(|s| s[1] == 0.));
    assert!(old[start + 192000..] == after[start + 192000..]);
    let list = &changed["score"]["playlist"];
    let last = list["placements"]["bar7"]["pattern"].as_str().unwrap();
    assert_eq!(last, "bar7");
    for id in ["a", "b"] {
        assert_eq!(list["patterns"][last]["events"][id]["velocity"], 42);
    }
    for i in 0..7 {
        assert_eq!(list["placements"][format!("bar{i}")]["pattern"], "bass");
    }
    let mut fresh = Desk::default();
    let opened = fresh.request(&json!({"op":"open","path":path}), false)?;
    assert_eq!(opened["score"], changed["score"]);
    let mut restored = opened;
    for receipt in receipts.iter().rev() {
        restored = fresh.request(
            &json!({"op":"reverse_edit","target":receipt,"token":restored["token"]}),
            false,
        )?;
    }
    assert_eq!(restored["score"], v["score"]);
    let soft = |id: &str| note(&v, "bar0", id, json!({"velocity":42}));
    let shared = fresh.request(
        &json!({"op":"notes","clip":"bar0","set":{"a":soft("a"),"b":soft("b")},"token":restored["token"]}),
        false,
    )?;
    let all = listen(&fresh, &shared)?;
    for i in 0..8 {
        let a = i * 384000;
        assert!(old[a..a + 24000] != all[a..a + 24000]);
    }
    Ok(())
}

#[test]
fn prepared_mix_follows_note_and_sampler_balance() -> Result<()> {
    for (name, pitch) in [("Bass", 36), ("Kick", 60)] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let mut d = Desk::default();
        let new = d.request(
            &json!({"op":"new","playlist":true,"path":path,"bpm":120}),
            false,
        )?;
        let added = act(
            &mut d,
            json!({"op":"add_track","kind":"instrument","id":"part",
                "file":sound(dir.path(), &format!("{name}.wav"), name)?}),
            &new,
        )?;
        let clip = act(
            &mut d,
            json!({"op":"add_clip","track":"part","tick":0,"id":"p"}),
            &added,
        )?;
        let initial = act(
            &mut d,
            json!({"op":"notes","clip":"p","set":{"n":{"tick":0,"duration":1920,"pitch":pitch,"velocity":86}}}),
            &clip,
        )?;
        let prepare = |v: &Value, name: &str| {
            philoop_music::project_with_registry(
                &path,
                json!({"op":"prepare_mix","expected":v["token"],"out":dir.path().join(name),"start":0,"stop":8192}),
                philoop_music::Registry::default(),
            )
        };
        let check = |v: &Value, b: &Value, valid: bool| {
            for op in ["mix_sync", "mix_route"] {
                let r = philoop_music::project(
                    &path,
                    json!({"op":op,"expected":v["token"],"bank":b,"visits":[[0,8192]]}),
                );
                assert_eq!(r.is_ok(), valid, "{name} {op} {r:?}");
            }
        };
        let before = prepare(&initial, "center.wav")?;
        let center = d.preview(initial["token"].as_str().unwrap(), &json!([0, 8192]))?;
        assert!(center.iter().any(|f| f[0].abs() > 0.001));
        let mut v = initial.clone();
        for pan in [-100, 35] {
            let panned = note(&initial, "p", "n", json!({"pan":pan}));
            v = act(
                &mut d,
                json!({"op":"notes","clip":"p","set":{"n":panned}}),
                &v,
            )?;
            d = Desk::default();
            let opened = d.request(&json!({"op":"open","path":path}), false)?;
            check(&opened, &before, false);
            let bank = prepare(&opened, &format!("pan{pan}.wav"))?;
            check(&opened, &bank, true);
            let mut wav = hound::WavReader::open(bank["path"].as_str().unwrap())?;
            let channels = wav.spec().channels as usize;
            let ix = 2 * bank["controls"]
                .as_object()
                .unwrap()
                .keys()
                .position(|k| k == "part")
                .unwrap();
            let gain = bank["controls"]["part"]["gain"].as_f64().unwrap() as f32;
            let data = wav.samples::<f32>().collect::<Result<Vec<_>, _>>()?;
            let audio = d.preview(opened["token"].as_str().unwrap(), &json!([0, 8192]))?;
            let sides = philoop_music::mixer::PanLaw::Circular.balance(f64::from(pan) / 100.);
            for ((stereo, base), frame) in
                audio.iter().zip(&center).zip(data.chunks_exact(channels))
            {
                for (i, balance) in sides.into_iter().enumerate() {
                    let balance = balance as f32;
                    assert!((stereo[i] - base[i] * balance).abs() < 0.000001);
                    assert!((stereo[i] - frame[ix + i] * gain).abs() < 0.000001);
                }
            }
            let mixed=d.request(&json!({"op":"arrange","token":opened["token"],"edits":[{"path":["tracks","part","gain"],"value":0.37},{"path":["playlist","markers","Check"],"value":0}]}),false)?;
            check(&mixed, &bank, true);
            v = d.request(
                &json!({"op":"reverse_edit","token":mixed["token"],"target":v["edit_token"]}),
                false,
            )?;
            check(&v, &before, true);
            v = d.request(
                &json!({"op":"reverse_edit","token":v["token"],"target":mixed["edit_token"]}),
                false,
            )?;
            assert_eq!(v["score"], initial["score"]);
            eprintln!("{name} {pan}: rejected stale bank, checked 8192 frames, reused on gain and marker, restored after Undo");
        }
        let bus = act(&mut d, json!({"op":"add_track","kind":"bus"}), &v)?;
        let routed = act(
            &mut d,
            json!({"op":"track","track":"part","output":bus["id"]}),
            &bus,
        )?;
        let refused = prepare(&routed, "routed.wav").unwrap_err();
        assert!(
            format!("{refused:#}").contains("preview or export instead of a bank"),
            "{refused:#}"
        );
    }
    Ok(())
}

#[test]
fn tracks_play_through_their_strips_like_a_mixer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let bar = |d: &Desk, v: &Value| bars(d, v, 1);
    let original = bar(&desk, &v)?;
    let muted = act(
        &mut desk,
        json!({"op":"track","track":"keys","mute":true}),
        &v,
    )?;
    let no_glass = bar(&desk, &muted)?;
    assert_ne!(no_glass, original);
    let v = reverse(&mut desk, &muted, &muted)?;
    let solo = act(
        &mut desk,
        json!({"op":"track","track":"keys","solo":true}),
        &v,
    )?;
    let glass = bar(&desk, &solo)?;
    assert_ne!(glass, original);
    assert!(loud(&glass));
    let others = ["kick", "snare", "hat", "pad", "bass", "pluck"];
    let mute = |on: bool| -> Vec<Value> {
        others
            .iter()
            .map(|t| json!({"op":"track","track":t,"mute":on}))
            .collect()
    };
    let mut operations = vec![json!({"op":"track","track":"keys","solo":false})];
    operations.extend(mute(true));
    let mutes = run(&mut desk, &solo, json!(operations))?;
    assert_eq!(bar(&desk, &mutes)?, glass);
    let clear = run(&mut desk, &mutes, json!(mute(false)))?;
    assert_eq!(bar(&desk, &clear)?, original);
    let exclusive = act(&mut desk, json!({"op":"solo","tracks":["keys"]}), &clear)?;
    assert_eq!(bar(&desk, &exclusive)?, glass);
    let two = act(
        &mut desk,
        json!({"op":"solo","tracks":["keys","kick"]}),
        &exclusive,
    )?;
    assert_eq!(two["score"]["tracks"]["kick"]["solo"], true);
    assert_ne!(bar(&desk, &two)?, glass);
    let quiet = act(&mut desk, json!({"op":"solo","tracks":["keys"]}), &two)?;
    let quiet = act(
        &mut desk,
        json!({"op":"track","track":"keys","gain":0}),
        &quiet,
    )?;
    assert!(silent(&bar(&desk, &quiet)?));
    let keys_gain = v["score"]["tracks"]["keys"]["gain"].clone();
    let reset = run(
        &mut desk,
        &quiet,
        json!([
            {"op":"solo","tracks":[]},
            {"op":"track","track":"keys","gain":keys_gain}
        ]),
    )?;
    assert_eq!(bar(&desk, &reset)?, original);
    let removed = act(
        &mut desk,
        json!({"op":"remove_effect","track":"keys","slot":1}),
        &reset,
    )?;
    assert!(removed["score"]["effects"].get("colour").is_none());
    assert_ne!(bar(&desk, &removed)?, original);
    let back = reverse(&mut desk, &removed, &removed)?;
    assert_eq!(
        back["score"]["tracks"]["keys"]["effects"],
        json!(["colour"])
    );
    assert_eq!(bar(&desk, &back)?, original);
    let mut full = back;
    for _ in 0..24 {
        full = act(
            &mut desk,
            json!({"op":"add_effect","track":"keys","kind":"gain"}),
            &full,
        )?;
    }
    let chain = full["score"]["tracks"]["keys"]["effects"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(chain.len(), 25);
    assert_eq!(
        (chain[1].clone(), chain[24].clone()),
        (json!("gain"), json!("gain-24"))
    );
    assert_eq!(bar(&desk, &full)?, original);
    let error = act(
        &mut desk,
        json!({"op":"add_effect","track":"keys","kind":"gain"}),
        &full,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("slot"), "{error}");
    let off = act(
        &mut desk,
        json!({"op":"arrange","edits":[{"path":["effects","gain","graph","nodes","Gain","value"],"value":0.0}]}),
        &full,
    )?;
    assert_eq!(bar(&desk, &off)?, no_glass);
    for (cmd, reason) in [
        (
            json!({"op":"remove_effect","track":"keys","slot":26}),
            "slot from 1 to 25",
        ),
        (
            json!({"op":"track","track":"keys","pan":2}),
            "pan from -1 to 1",
        ),
        (json!({"op":"track","track":4,"gain":1}), "by its track ID"),
        (
            json!({"op":"track","track":"keys"}),
            "Supply at least one track field",
        ),
        (
            json!({"op":"track","track":"gone","gain":1}),
            "Unknown track gone",
        ),
        (
            json!({"op":"track","track":"master","solo":true}),
            "no name, solo",
        ),
        (
            json!({"op":"track","track":"keys","reset":true,"gain":1}),
            "on its own",
        ),
        (
            json!({"op":"connect","track":"keys","to":"kick"}),
            "isn't a bus",
        ),
        (
            json!({"op":"connect","track":"master","to":"kick"}),
            "Master has no outgoing connections",
        ),
        (
            json!({"op":"add_effect","track":"gone","kind":"gain"}),
            "Unknown track gone",
        ),
        (
            json!({"op":"track","track":"pad","swing_mix":2}),
            "swing mix from 0 to 1",
        ),
    ] {
        let error = format!("{:#}", act(&mut desk, cmd, &off).unwrap_err());
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(
        desk.request(&json!({"op":"inspect"}), false)?["token"],
        off["token"]
    );
    Ok(())
}

#[test]
fn buses_parallel_outputs_and_track_actions_are_heard() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let original = bars(&desk, &v, 1)?;
    let unity = act(&mut desk, json!({"op":"track","track":"keys","gain":1}), &v)?;
    let solo = act(&mut desk, json!({"op":"solo","tracks":["keys"]}), &unity)?;
    let glass = bars(&desk, &solo, 1)?;
    assert!(loud(&glass));
    let verb = act(
        &mut desk,
        json!({"op":"add_track","kind":"bus","name":"Verb"}),
        &solo,
    )?;
    assert_eq!(verb["id"], "verb");
    assert_eq!(
        verb["score"]["tracks"]["verb"],
        json!({"kind":"bus","name":"Verb","position":7})
    );
    let sent = act(
        &mut desk,
        json!({"op":"connect","track":"keys","to":"verb"}),
        &verb,
    )?;
    assert_eq!(
        sent["score"]["tracks"]["keys"]["outputs"],
        json!({"backing":1.0,"verb":1.0})
    );
    let doubled = bars(&desk, &sent, 1)?;
    for (x, y) in doubled.iter().zip(&glass) {
        assert_eq!(*x, [2. * y[0], 2. * y[1]]);
    }
    let pre = act(
        &mut desk,
        json!({"op":"connect","track":"keys","to":"verb","pre":true}),
        &sent,
    )?;
    assert_eq!(
        pre["score"]["tracks"]["keys"]["pre_outputs"],
        json!(["verb"])
    );
    let down = act(
        &mut desk,
        json!({"op":"track","track":"keys","gain":0}),
        &pre,
    )?;
    assert_eq!(bars(&desk, &down, 1)?, glass);
    let off = act(
        &mut desk,
        json!({"op":"track","track":"keys","mute":true}),
        &down,
    )?;
    assert!(silent(&bars(&desk, &off, 1)?));
    let removed = run(
        &mut desk,
        &off,
        json!([
            {"op":"track","track":"keys","mute":false,"gain":1},
            {"op":"connect","track":"keys","to":"verb","remove":true}
        ]),
    )?;
    assert_eq!(
        removed["score"]["tracks"]["keys"]["outputs"],
        json!({"backing":1.0})
    );
    assert!(removed["score"]["tracks"]["keys"]
        .get("pre_outputs")
        .is_none());
    assert_eq!(bars(&desk, &removed, 1)?, glass);
    let routed = act(
        &mut desk,
        json!({"op":"track","track":"keys","output":"verb"}),
        &removed,
    )?;
    assert_eq!(bars(&desk, &routed, 1)?, glass);
    let half = act(
        &mut desk,
        json!({"op":"track","track":"verb","gain":0.5}),
        &routed,
    )?;
    for (x, y) in bars(&desk, &half, 1)?.iter().zip(&glass) {
        assert_eq!(*x, [0.5 * y[0], 0.5 * y[1]]);
    }
    let looped = act(
        &mut desk,
        json!({"op":"connect","track":"verb","to":"verb"}),
        &half,
    );
    assert!(format!("{:#}", looped.unwrap_err()).contains("itself"));
    let drums = act(
        &mut desk,
        json!({"op":"add_track","kind":"bus","name":"Drums","output":"verb"}),
        &half,
    )?;
    assert_eq!(drums["score"]["tracks"]["drums"]["output"], "verb");
    let looped = act(
        &mut desk,
        json!({"op":"connect","track":"verb","to":"drums"}),
        &drums,
    );
    assert!(format!("{:#}", looped.unwrap_err()).contains("feedback loop"));
    let looped = act(
        &mut desk,
        json!({"op":"track","track":"verb","output":"drums"}),
        &drums,
    );
    assert!(format!("{:#}", looped.unwrap_err()).contains("feedback loop"));
    let sent = act(
        &mut desk,
        json!({"op":"connect","track":"pad","to":"verb","gain":0.25}),
        &drums,
    )?;
    let deleted = act(
        &mut desk,
        json!({"op":"delete_track","track":"verb"}),
        &sent,
    )?;
    let score = &deleted["score"]["tracks"];
    assert_eq!(score["pad"]["outputs"], json!({"backing":1.0}));
    assert_eq!(score["keys"]["outputs"], json!({}));
    assert!(score["drums"].get("output").is_none());
    assert!(silent(&bars(&desk, &deleted, 1)?));
    let history = desk.request(
        &json!({"op":"edit_history","token":deleted["token"]}),
        false,
    )?;
    let mut head = deleted.clone();
    for target in history["history"][0].as_array().unwrap().iter().rev() {
        head = desk.request(
            &json!({"op":"reverse_edit","token":head["token"],"target":target}),
            false,
        )?;
    }
    assert_eq!(head["score"]["tracks"], v["score"]["tracks"]);
    assert_eq!(bars(&desk, &head, 1)?, original);
    Ok(())
}

#[test]
fn cloned_moved_grouped_and_revoiced_tracks_are_heard() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, v) = song(dir.path())?;
    let original = hear(&desk, &v)?;
    let alone = |desk: &mut Desk, v: &Value, track: &str| -> Result<Vec<[f32; 2]>> {
        let soloed = act(desk, json!({"op":"solo","tracks":[track]}), v)?;
        let heard = bars(desk, &soloed, 2)?;
        reverse(desk, &soloed, &soloed)?;
        Ok(heard)
    };
    let keys = alone(&mut desk, &v, "keys")?;
    let v = desk.request(&json!({"op":"inspect"}), false)?;
    let cloned = act(&mut desk, json!({"op":"clone_track","track":"keys"}), &v)?;
    assert_eq!(cloned["id"], "keys-2");
    let score = &cloned["score"];
    assert_eq!(score["tracks"]["keys-2"]["name"], "Keys #2");
    assert_eq!(score["tracks"]["keys-2"]["position"], 4);
    assert_eq!(score["tracks"]["pad"]["position"], 5);
    assert_eq!(score["tracks"]["keys-2"]["effects"], json!(["colour-2"]));
    assert_eq!(
        score["playlist"]["samplers"]["keys-2"],
        score["playlist"]["samplers"]["keys"]
    );
    for n in 1..=8 {
        let copy = format!("keys-2.{n}");
        let place = &score["playlist"]["placements"][&copy];
        assert_eq!(
            (place["pattern"].as_str(), place["track"].as_str()),
            (Some(copy.as_str()), Some("keys-2"))
        );
        assert_eq!(
            score["playlist"]["patterns"][&copy]["events"],
            score["playlist"]["patterns"][format!("keys.{n}")]["events"]
        );
    }
    let cloned = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(alone(&mut desk, &cloned, "keys-2")?, keys);
    let cloned = desk.request(&json!({"op":"inspect"}), false)?;
    let both = hear(&desk, &cloned)?;
    let moved = act(
        &mut desk,
        json!({"op":"move_track","track":"keys-2","to":0}),
        &cloned,
    )?;
    assert_eq!(moved["score"]["tracks"]["keys-2"]["position"], 0);
    assert_eq!(moved["score"]["tracks"]["kick"]["position"], 1);
    assert_eq!(hear(&desk, &moved)?, both);
    let grouped = act(
        &mut desk,
        json!({"op":"group_tracks","tracks":["snare","kick","hat"],"name":"Drums"}),
        &moved,
    )?;
    assert_eq!(grouped["id"], "drums");
    let score = &grouped["score"];
    assert_eq!(
        score["tracks"]["drums"],
        json!({"kind":"bus","name":"Drums","position":1})
    );
    for t in ["kick", "snare", "hat"] {
        assert_eq!(score["tracks"][t]["output"], "drums");
    }
    assert!(close(&hear(&desk, &grouped)?, &both));
    let drums = act(&mut desk, json!({"op":"solo","tracks":["drums"]}), &grouped)?;
    let bus = bars(&desk, &drums, 2)?;
    assert!(loud(&bus));
    let kit = act(
        &mut desk,
        json!({"op":"solo","tracks":["kick","snare","hat"]}),
        &drums,
    )?;
    assert_eq!(bars(&desk, &kit, 2)?, bus);
    let grouped = act(&mut desk, json!({"op":"solo","tracks":[]}), &kit)?;
    let ungrouped = act(
        &mut desk,
        json!({"op":"delete_track","track":"drums"}),
        &grouped,
    )?;
    assert!(ungrouped["score"]["tracks"]["kick"].get("output").is_none());
    let flat = hear(&desk, &ungrouped)?;
    assert!(close(&flat, &both));
    let eq = act(
        &mut desk,
        json!({"op":"track_eq","track":"keys","band":1,"db":6.0,"hz":1200.0}),
        &ungrouped,
    )?;
    assert_eq!(eq["score"]["tracks"]["keys"]["eq"][1]["db"], 6.0);
    assert_ne!(hear(&desk, &eq)?, flat);
    let reset = act(
        &mut desk,
        json!({"op":"track_eq","track":"keys","reset":true}),
        &eq,
    )?;
    assert!(reset["score"]["tracks"]["keys"].get("eq").is_none());
    assert_eq!(hear(&desk, &reset)?, flat);
    let bass = act(
        &mut desk,
        json!({"op":"instrument","track":"keys-2","file":sound(dir.path(), "Bass.wav", "Bass")?}),
        &reset,
    )?;
    assert_eq!(
        bass["score"]["playlist"]["samplers"]["keys-2"]["take"],
        "Bass 2"
    );
    assert_eq!(
        bass["score"]["tracks"]["keys-2"]["effects"],
        json!(["colour-2"])
    );
    let bass = desk.request(&json!({"op":"inspect"}), false)?;
    let low = alone(&mut desk, &bass, "keys-2")?;
    assert!(loud(&low) && low != keys);
    let bass = desk.request(&json!({"op":"inspect"}), false)?;
    let empty = act(
        &mut desk,
        json!({"op":"instrument","track":"keys-2"}),
        &bass,
    )?;
    assert_eq!(empty["score"]["playlist"]["samplers"]["keys-2"], json!({}));
    let empty = desk.request(&json!({"op":"inspect"}), false)?;
    assert!(silent(&alone(&mut desk, &empty, "keys-2")?));
    let empty = desk.request(&json!({"op":"inspect"}), false)?;
    let same = act(
        &mut desk,
        json!({"op":"instrument","track":"keys-2"}),
        &empty,
    )?;
    assert_eq!(same["changed"], false);
    let gone = act(
        &mut desk,
        json!({"op":"delete_track","track":"keys-2"}),
        &empty,
    )?;
    assert!(close(&hear(&desk, &gone)?, &original));
    Ok(())
}

#[test]
fn clip_actions_are_heard_where_they_place_notes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("clips.phlp");
    let mut desk = Desk::default();
    let new = desk.request(
        &json!({"op":"new","path":path,"playlist":true,"bpm":120}),
        false,
    )?;
    let kick = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument","file":sound(dir.path(), "Kick.wav", "Kick")?}),
        &new,
    )?;
    let empty = act(
        &mut desk,
        json!({"op":"add_clip","track":"kick","tick":0}),
        &kick,
    )?;
    assert_eq!(empty["id"], "kick.1");
    assert_eq!(empty["frames"], BAR);
    assert!(silent(&bars(&desk, &empty, 1)?));
    let hit = |tick: u64, velocity: u8| json!({"tick":tick,"duration":240,"pitch":60,"velocity":velocity});
    let one = act(
        &mut desk,
        json!({"op":"notes","clip":"kick.1","set":{"a":hit(0, 127),"b":hit(1920, 100)}}),
        &empty,
    )?;
    let first = bars(&desk, &one, 1)?;
    assert!(loud(&first[..19200]) && loud(&first[48000..67200]));
    let at = |audio: &[[f32; 2]], bar: usize| audio[bar * BAR..(bar + 1) * BAR].to_vec();
    let copy = act(
        &mut desk,
        json!({"op":"duplicate_clip","clip":"kick.1"}),
        &one,
    )?;
    assert_eq!(copy["id"], "kick.2");
    assert_eq!(copy["frames"], 2 * BAR);
    let two = bars(&desk, &copy, 2)?;
    assert_eq!(at(&two, 1), first);
    let softer = act(
        &mut desk,
        json!({"op":"notes","clip":"kick.2","set":{"a":hit(0, 30)}}),
        &copy,
    )?;
    let own = bars(&desk, &softer, 2)?;
    assert_eq!(at(&own, 0), first);
    assert_ne!(at(&own, 1), first);
    let linked = act(
        &mut desk,
        json!({"op":"duplicate_clip","clip":"kick.1","tick":7680,"linked":true}),
        &softer,
    )?;
    assert_eq!(linked["id"], "kick.3");
    let three = bars(&desk, &linked, 3)?;
    assert_eq!(at(&three, 2), first);
    let edited = act(
        &mut desk,
        json!({"op":"notes","clip":"kick.3","remove":["b"]}),
        &linked,
    )?;
    let both = bars(&desk, &edited, 3)?;
    assert_eq!(at(&both, 0), at(&both, 2));
    assert!(silent(&at(&both, 0)[48000..]));
    let unlinked = act(
        &mut desk,
        json!({"op":"unlink_clip","clip":"kick.3"}),
        &edited,
    )?;
    assert_eq!(bars(&desk, &unlinked, 3)?, both);
    let alone = act(
        &mut desk,
        json!({"op":"notes","clip":"kick.3","set":{"b":hit(1920, 100)}}),
        &unlinked,
    )?;
    let apart = bars(&desk, &alone, 3)?;
    assert_eq!(at(&apart, 2), first);
    assert_eq!(at(&apart, 0), at(&both, 0));
    let moved = act(
        &mut desk,
        json!({"op":"move_clip","clip":"kick.3","tick":11520}),
        &alone,
    )?;
    let four = bars(&desk, &moved, 4)?;
    assert_eq!(at(&four, 3), first);
    assert!(silent(&at(&four, 2)));
    let muted = act(
        &mut desk,
        json!({"op":"mute_clip","clip":"kick.3","mute":true}),
        &moved,
    )?;
    assert!(silent(&at(&bars(&desk, &muted, 4)?, 3)));
    let moved = reverse(&mut desk, &muted, &muted)?;
    let sliced = act(
        &mut desk,
        json!({"op":"slice_clip","clip":"kick.3","tick":11520 + 960}),
        &moved,
    )?;
    let right = sliced["id"].as_str().unwrap().to_owned();
    assert_eq!(right, "kick.4");
    assert_eq!(
        sliced["score"]["playlist"]["placements"]["kick.3"]["length"],
        960
    );
    assert_eq!(
        sliced["score"]["playlist"]["placements"][&right]["offset"],
        960
    );
    assert_eq!(bars(&desk, &sliced, 4)?, four);
    let merged = act(
        &mut desk,
        json!({"op":"merge_clips","clips":["kick.3",right]}),
        &sliced,
    )?;
    let whole = merged["id"].as_str().unwrap().to_owned();
    assert!(merged["score"]["playlist"]["placements"]
        .get("kick.3")
        .is_none());
    assert_eq!(
        merged["score"]["playlist"]["placements"][&whole]["tick"],
        11520
    );
    assert_eq!(bars(&desk, &merged, 4)?, four);
    let trimmed = act(
        &mut desk,
        json!({"op":"trim_clip","clip":&whole,"length":1920}),
        &merged,
    )?;
    let half = at(&bars(&desk, &trimmed, 4)?, 3);
    assert_eq!(half[..48000], first[..48000]);
    assert!(silent(&half[48000..]));
    let slipped = act(
        &mut desk,
        json!({"op":"slip_clip","clip":&whole,"delta":1920}),
        &trimmed,
    )?;
    assert_eq!(
        slipped["score"]["playlist"]["placements"][&whole]["offset"],
        1920
    );
    let slid = bars(&desk, &slipped, 4)?;
    let shifted = at(&slid, 3);
    assert_eq!(shifted[..19200], first[48000..67200]);
    let named = act(
        &mut desk,
        json!({"op":"clip","clip":&whole,"name":"Fill","color":"#AA3311"}),
        &slipped,
    )?;
    assert_eq!(
        named["score"]["playlist"]["patterns"][&whole]["name"],
        "Fill"
    );
    let grouped = act(
        &mut desk,
        json!({"op":"group_clips","clips":["kick.1","kick.2"],"group":"verse"}),
        &named,
    )?;
    assert_eq!(
        grouped["score"]["playlist"]["placements"]["kick.2"]["group"],
        "verse"
    );
    assert_eq!(bars(&desk, &grouped, 4)?, slid);
    let deleted = act(
        &mut desk,
        json!({"op":"delete_clip","clip":"kick.2"}),
        &grouped,
    )?;
    assert!(deleted["score"]["playlist"]["placements"]
        .get("kick.2")
        .is_none());
    assert_eq!(
        deleted["score"]["playlist"]["patterns"]["kick.2"]["track"],
        "kick"
    );
    assert!(silent(&at(&bars(&desk, &deleted, 4)?, 1)));
    let history = desk.request(
        &json!({"op":"edit_history","token":deleted["token"]}),
        false,
    )?;
    let mut head = deleted.clone();
    for target in history["history"][0].as_array().unwrap().iter().rev() {
        head = desk.request(
            &json!({"op":"reverse_edit","token":head["token"],"target":target}),
            false,
        )?;
    }
    assert_eq!(head["score"]["playlist"], new["score"]["playlist"]);
    assert_eq!(head["score"]["tracks"], new["score"]["tracks"]);
    Ok(())
}

#[test]
fn samplers_play_on_their_tracks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("samplers.phlp");
    let (mut desk, v) = song_with_sampler(&path)?;
    let wav = dir.path().join("Tone.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.5; 2]; 4800], false)?,
    )?;
    let loaded = act(
        &mut desk,
        json!({"op":"load_sample","track":"sampler","file":wav}),
        &v,
    )?;
    act(
        &mut desk,
        json!({"op":"add_clip","track":"sampler","tick":0,"id":"one"}),
        &loaded,
    )?;
    let play = |desk: &mut Desk, clip: &str, n: Value| -> Result<Vec<[f32; 2]>> {
        let now = desk.request(&json!({"op":"inspect"}), false)?;
        let played = act(desk, json!({"op":"notes","clip":clip,"set":{"n":n}}), &now)?;
        desk.preview(played["token"].as_str().unwrap(), &json!([0, 12000]))
    };
    let hit = |pitch: u8, velocity: u8| json!({"tick":0,"duration":240,"pitch":pitch,"velocity":velocity});
    let sounding = |audio: &[[f32; 2]]| {
        audio
            .iter()
            .rposition(|f| *f != [0.; 2])
            .map_or(0, |i| i + 1)
    };
    let c5 = play(&mut desk, "one", hit(60, 127))?;
    assert_eq!(sounding(&c5), 4800);
    assert_eq!(c5[100], [0.5, 0.5]);
    assert_eq!(sounding(&play(&mut desk, "one", hit(72, 127))?), 2400);
    assert!((9599..=9600).contains(&sounding(&play(&mut desk, "one", hit(48, 127))?)));
    let soft = play(&mut desk, "one", hit(60, 64))?;
    assert!((soft[100][0] - 0.5 * 64. / 127.).abs() < 1e-6);
    for (name, _) in fixture::sounds() {
        let file = sound(dir.path(), &format!("{name}.wav"), name)?;
        let now = desk.request(&json!({"op":"inspect"}), false)?;
        let added = act(
            &mut desk,
            json!({"op":"add_track","kind":"instrument","file":file}),
            &now,
        )?;
        let id = added["id"].as_str().context("track")?.to_owned();
        assert_eq!(added["score"]["tracks"][&id]["name"], name);
        assert_eq!(added["score"]["tracks"][&id]["kind"], "instrument");
        assert!(added["score"]["playlist"]["samplers"][&id]["take"].is_string());
        let clip = act(
            &mut desk,
            json!({"op":"add_clip","track":id,"tick":0}),
            &added,
        )?;
        assert_eq!(
            clip["score"]["playlist"]["patterns"][clip["id"].as_str().unwrap()]["name"],
            name
        );
        let n = json!({"tick":0,"duration":960,"pitch":60,"velocity":100});
        assert!(
            loud(&play(&mut desk, clip["id"].as_str().unwrap(), n)?),
            "{name}"
        );
    }
    let now = desk.request(&json!({"op":"inspect"}), false)?;
    let empty = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument","name":"Empty"}),
        &now,
    )?;
    assert_eq!(empty["id"], "empty");
    assert_eq!(empty["score"]["playlist"]["samplers"]["empty"], json!({}));
    let clip = act(
        &mut desk,
        json!({"op":"add_clip","track":"empty","tick":0,"id":"quiet"}),
        &empty,
    )?;
    let others = desk.preview(clip["token"].as_str().unwrap(), &json!([0, 12000]))?;
    let n = json!({"tick":0,"duration":240,"pitch":60,"velocity":127});
    assert_eq!(play(&mut desk, "quiet", n)?, others);
    let now = desk.request(&json!({"op":"inspect"}), false)?;
    let forward = desk.preview(now["token"].as_str().unwrap(), &json!([0, 12000]))?;
    let reversed = act(
        &mut desk,
        json!({"op":"sampler","track":"sampler","reverse":true,"pitch_cents":200}),
        &now,
    )?;
    assert_eq!(
        reversed["score"]["playlist"]["samplers"]["sampler"]["reverse"],
        true
    );
    assert_ne!(
        desk.preview(reversed["token"].as_str().unwrap(), &json!([0, 12000]))?,
        forward
    );
    let audio = act(
        &mut desk,
        json!({"op":"add_track","kind":"audio"}),
        &reversed,
    )?;
    for (cmd, reason) in [
        (
            json!({"op":"sampler","track":"audio-1","reverse":true}),
            "Choose a Sampler track",
        ),
        (
            json!({"op":"load_sample","track":"audio-1","file":wav}),
            "Choose a Sampler track",
        ),
        (
            json!({"op":"instrument","track":"audio-1","file":wav}),
            "Instruments go on instrument tracks",
        ),
    ] {
        let refused = act(&mut desk, cmd, &audio);
        assert!(format!("{:#}", refused.unwrap_err()).contains(reason));
    }
    Ok(())
}

fn synthetic_aiff_16be(rate: u32, stereo: &[[i16; 2]]) -> Vec<u8> {
    let channels: u16 = 2;
    let frames = stereo.len() as u32;
    let bits: u16 = 16;
    let exp_bits = 63 - (rate as u64).leading_zeros();
    let exp = (16383 + exp_bits) as u16;
    let mantissa = (rate as u64) << (63 - exp_bits);
    let mut comm = Vec::with_capacity(18);
    comm.extend_from_slice(&channels.to_be_bytes());
    comm.extend_from_slice(&frames.to_be_bytes());
    comm.extend_from_slice(&bits.to_be_bytes());
    comm.extend_from_slice(&exp.to_be_bytes());
    comm.extend_from_slice(&mantissa.to_be_bytes());

    let mut ssnd = Vec::with_capacity(8 + stereo.len() * 4);
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    for &[l, r] in stereo {
        ssnd.extend_from_slice(&l.to_be_bytes());
        ssnd.extend_from_slice(&r.to_be_bytes());
    }

    let form_size = 4 + (8 + comm.len()) + (8 + ssnd.len());
    let mut out = Vec::with_capacity(8 + form_size);
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&(form_size as u32).to_be_bytes());
    out.extend_from_slice(b"AIFF");
    out.extend_from_slice(b"COMM");
    out.extend_from_slice(&(comm.len() as u32).to_be_bytes());
    out.extend_from_slice(&comm);
    out.extend_from_slice(b"SSND");
    out.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
    out.extend_from_slice(&ssnd);
    out
}

fn synthetic_wav_with_junk_and_id3(rate: u32, stereo: &[[i16; 2]]) -> Vec<u8> {
    let mut fmt = Vec::with_capacity(16);
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&2u16.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * 4).to_le_bytes());
    fmt.extend_from_slice(&4u16.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    let mut data = Vec::with_capacity(stereo.len() * 4);
    for &[l, r] in stereo {
        data.extend_from_slice(&l.to_le_bytes());
        data.extend_from_slice(&r.to_le_bytes());
    }
    let junk = [0u8; 28];
    let list = b"INFOINAM\x06\x00\x00\x00Pack\x00\x00";
    let id3 = b"ID3\x03\x00\x00\x00\x00\x00\x00";
    let chunks: &[(&[u8; 4], &[u8])] = &[
        (b"JUNK", &junk),
        (b"fmt ", &fmt),
        (b"data", &data),
        (b"LIST", list),
        (b"id3 ", id3),
    ];
    let body: usize = 4 + chunks
        .iter()
        .map(|(_, b)| 8 + b.len() + (b.len() % 2))
        .sum::<usize>();
    let mut out = Vec::with_capacity(8 + body);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    for (id, payload) in chunks {
        out.extend_from_slice(*id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

#[test]
fn native_rate_wav_and_aiff_load_like_fl_studio_without_import_resampling() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let song_path = dir.path().join("native_rate.phlp");
    let (mut desk, v) = song_with_sampler(&song_path)?;

    let sine44: Vec<[i16; 2]> = (0..11_025usize)
        .map(|i| {
            let s = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44_100.0).sin() * 0.5;
            let q = (s * i16::MAX as f64).round() as i16;
            [q, -q]
        })
        .collect();
    let wav44 = dir.path().join("Bright Pop Key (@pack).wav");
    std::fs::write(&wav44, synthetic_wav_with_junk_and_id3(44_100, &sine44))?;
    let wav44_before = std::fs::read(&wav44)?;
    let wav44_hash = philoop_agent::hash(&wav44)?;

    let wav96 = dir.path().join("HiRate.wav");
    {
        let mut w = hound::WavWriter::create(
            &wav96,
            hound::WavSpec {
                channels: 1,
                sample_rate: 96_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for _ in 0..9_600 {
            w.write_sample(0.4f32)?;
        }
        w.finalize()?;
    }
    let wav96_hash = philoop_agent::hash(&wav96)?;

    let aiff44 = dir.path().join("WarmPad.aiff");
    std::fs::write(&aiff44, synthetic_aiff_16be(44_100, &sine44[..4_410]))?;
    let aiff44_before = std::fs::read(&aiff44)?;

    let added = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument","file":wav44}),
        &v,
    )?;
    let track = added["id"].as_str().unwrap().to_owned();
    assert_eq!(
        added["score"]["playlist"]["samplers"][&track]["frames"],
        11_025
    );
    assert_eq!(
        added["score"]["playlist"]["samplers"][&track]["rate"],
        44_100
    );
    let take_key = added["score"]["playlist"]["samplers"][&track]["take"]
        .as_str()
        .unwrap();
    let take_file = added["score"]["takes"][take_key].as_str().unwrap();
    assert_eq!(added["files"][take_file], wav44_hash);
    assert_eq!(std::fs::read(dir.path().join(take_file))?, wav44_before);
    assert_eq!(take_file, "Samples/Bright Pop Key (@pack).wav");

    let clip = act(
        &mut desk,
        json!({"op":"add_clip","track":track,"tick":0}),
        &added,
    )?;
    let placed = act(
        &mut desk,
        json!({"op":"notes","clip":clip["id"],"set":{"n":{"tick":0,"duration":240,"pitch":60,"velocity":127}}}),
        &clip,
    )?;
    let audio = desk.preview(placed["token"].as_str().unwrap(), &json!([0, 12_500]))?;
    let mut max_err = 0.0f32;
    for (i, frame) in audio.iter().enumerate().take(11_500).skip(500) {
        let expected = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin() * 0.5;
        max_err = max_err.max((frame[0] - expected as f32).abs());
        max_err = max_err.max((frame[1] + expected as f32).abs());
    }
    assert!(
        max_err < 1e-3,
        "44.1 kHz native-rate Sampler error {max_err}"
    );
    assert!(audio[12_050..].iter().all(|f| *f == [0.; 2]));
    let batch = philoop_music::render(
        &song_path,
        placed["token"].as_str().unwrap(),
        0,
        12_500,
        philoop_music::Registry::default(),
    )?;
    assert_eq!(audio, batch);

    let loaded = act(
        &mut desk,
        json!({"op":"load_sample","track":"sampler","file":wav96}),
        &placed,
    )?;
    assert_eq!(
        loaded["score"]["playlist"]["samplers"]["sampler"]["frames"],
        9_600
    );
    assert_eq!(
        loaded["score"]["playlist"]["samplers"]["sampler"]["rate"],
        96_000
    );
    let take96 = loaded["score"]["playlist"]["samplers"]["sampler"]["take"]
        .as_str()
        .unwrap();
    let file96 = loaded["score"]["takes"][take96].as_str().unwrap();
    assert_eq!(loaded["files"][file96], wav96_hash);
    assert_eq!(file96, "Samples/HiRate.wav");

    let imported = act(
        &mut desk,
        json!({"op":"import","path":wav44,"start":0}),
        &loaded,
    )?;
    let clip_id = imported["id"].as_str().unwrap().to_owned();
    let audio_track = imported["track"].as_str().unwrap().to_owned();
    assert_eq!(imported["score"]["tracks"][&audio_track]["kind"], "audio");
    assert_eq!(
        imported["score"]["clips"][&clip_id]["span"],
        json!([0, 12_000])
    );
    let clip_take = imported["score"]["clips"][&clip_id]["take"]
        .as_str()
        .unwrap();
    let clip_file = imported["score"]["takes"][clip_take].as_str().unwrap();
    assert_eq!(imported["files"][clip_file], wav44_hash);
    assert_eq!(clip_file, take_file);

    let inserted = act(
        &mut desk,
        json!({"op":"add_track","kind":"instrument","file":aiff44,"at":1}),
        &imported,
    )?;
    let aiff_track = inserted["id"].as_str().unwrap().to_owned();
    assert_eq!(inserted["score"]["tracks"][&aiff_track]["position"], 1);
    assert_eq!(inserted["score"]["tracks"][&track]["position"], 2);
    assert_eq!(
        inserted["score"]["playlist"]["samplers"][&aiff_track]["frames"],
        4_410
    );
    assert_eq!(
        inserted["score"]["playlist"]["samplers"][&aiff_track]["rate"],
        44_100
    );
    let aiff_clip = act(
        &mut desk,
        json!({"op":"import","path":aiff44,"start":24_000,"track":audio_track}),
        &inserted,
    )?;
    let aiff_clip_id = aiff_clip["id"].as_str().unwrap().to_owned();
    assert_eq!(
        aiff_clip["score"]["clips"][&aiff_clip_id]["span"],
        json!([24_000, 28_800])
    );

    let aiff_take = &aiff_clip["score"]["clips"][&aiff_clip_id]["take"];
    let aiff_file = aiff_clip["score"]["takes"][aiff_take.as_str().unwrap()].clone();
    assert_eq!(aiff_file, "Samples/WarmPad.wav");
    let sampled = &aiff_clip["score"]["playlist"]["samplers"][&aiff_track]["take"];
    assert_eq!(
        aiff_clip["score"]["takes"][sampled.as_str().unwrap()],
        aiff_file
    );
    let mut samples: Vec<_> = std::fs::read_dir(dir.path().join("Samples"))?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()?;
    samples.sort();
    assert_eq!(
        samples,
        ["Bright Pop Key (@pack).wav", "HiRate.wav", "WarmPad.wav"]
    );

    assert_eq!(std::fs::read(&wav44)?, wav44_before);
    assert_eq!(std::fs::read(&aiff44)?, aiff44_before);
    Ok(())
}

#[test]
fn standalone_curve_links_resolve_plugin_parameters_and_follow_replaced_samples() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("targets.phlp");
    let mut desk = Desk::default();
    let synth = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/pact/acid-sub.pact"
    );
    let start = desk.request(&json!({"op":"new","path":path}), false)?;
    let sample = dir.path().join("quiet.wav");
    std::fs::write(&sample, fixture::wav(&[[0.25; 2]; 2400])?)?;
    let linked = run(
        &mut desk,
        &start,
        json!([
            {"op":"add_track","kind":"instrument","id":"sampler","file":sample},
            {"op":"add_track","kind":"instrument","id":"synth","pact_file":synth},
            {"op":"add_automation","id":"4"},
            {"op":"link_automation","id":"4","track":"sampler","parameter":"sampler/normalize"},
            {"op":"link_automation","id":"4","track":"synth","parameter":"instrument/filter/cutoff"}
        ]),
    )?;
    let catalog = desk.request(&json!({"op":"parameters","track":"synth"}), false)?;
    let cutoff = &catalog["parameters"]["instrument/filter/cutoff"];
    assert_eq!(cutoff["linked_curve"], "4");
    assert!(cutoff["lane"].is_null());
    assert_eq!(
        linked["score"]["playlist"]["samplers"]["sampler"]["normalize_gain"],
        4.
    );
    let next = dir.path().join("quieter.wav");
    std::fs::write(&next, fixture::wav(&[[0.125; 2]; 2400])?)?;
    let active = run(
        &mut desk,
        &linked,
        json!([
            {"op":"automation_curve","id":"4","lane":{"points":[[0,1.0]]}},
            {"op":"load_sample","track":"sampler","file":next}
        ]),
    )?;
    assert_eq!(
        active["score"]["playlist"]["samplers"]["sampler"]["normalize_gain"],
        8.
    );
    for (track, key, mode) in [
        ("sampler", "sampler/normalize", "step"),
        ("synth", "instrument/filter/cutoff", "linear"),
    ] {
        let catalog = desk.request(&json!({"op":"parameters","track":track}), false)?;
        let control = &catalog["parameters"][key];
        assert_eq!(control["linked_curve"], "4");
        assert_eq!(control["lane"]["mode"], mode);
    }
    Ok(())
}

#[test]
fn sampler_automation_latches_at_each_trigger_and_tracks_replaced_media() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("switches.phlp");
    let take = dir.path().join("stereo.wav");
    let (mut desk, mut v) = song_with_sampler(&path)?;
    assert!(act(
        &mut desk,
        json!({"op":"automation","track":"backing","parameter":"sampler/normalize",
            "lane":{"mode":"step","points":[[0,1]]}}),
        &v,
    )
    .is_err());
    for (frames, level) in [(4800, 0.25), (2400, 0.125)] {
        std::fs::write(&take, fixture::wav(&vec![[level, level * 0.5]; frames])?)?;
        v = act(
            &mut desk,
            json!({"op":"load_sample","track":"sampler","file":take}),
            &v,
        )?;
        if frames == 4800 {
            v = act(
                &mut desk,
                json!({"op":"add_clip","track":"sampler","id":"notes","tick":0}),
                &v,
            )?;
            v = act(
                &mut desk,
                json!({"op":"notes","clip":"notes","set":{
                    "one":{"tick":0,"duration":240,"pitch":60,"velocity":127},
                    "two":{"tick":960,"duration":240,"pitch":60,"velocity":127}
                }}),
                &v,
            )?;
            let ops = [
                ("swap_stereo", "step", 0., 1.),
                ("invert_phase", "step", 0., 1.),
                ("normalize", "step", 0., 1.),
                ("length", "linear", 1., 0.5),
                ("pitch_cents", "linear", 0., 1200.),
            ].map(|(key, mode, a, b)| {
                    json!({"op":"automation","track":"sampler",
                    "parameter":format!("sampler/{key}"),"lane":{"mode":mode,"points":[[0,a],[48,b]]}})
            });
            v = run(&mut desk, &v, json!(ops))?;
        }
        let audio = desk.preview(v["token"].as_str().unwrap(), &json!([0, 28000]))?;
        assert_eq!(audio[frames - 10], [level, level * 0.5]);
        assert_eq!(audio[24010], [-0.5, -1.]);
        assert_eq!(audio[24000 + frames / 4 - 10], [-0.5, -1.]);
        assert_eq!(audio[24000 + frames / 4 + 10], [0.; 2]);
    }
    Ok(())
}

#[test]
fn load_sample_recomputes_normalize_gain_when_normalize_is_on() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let write_quiet = |name: &str, level: f32| -> Result<std::path::PathBuf> {
        let p = dir.path().join(name);
        let samples = vec![[level; 2]; 2400];
        std::fs::write(&p, fixture::wav(&samples)?)?;
        Ok(p)
    };
    let a = write_quiet("quiet-a.wav", 0.1)?;
    let b = write_quiet("quiet-b.wav", 0.2)?;
    let path = dir.path().join("norm.phlp");
    let (mut desk, v) = song_with_sampler(&path)?;
    let v = act(
        &mut desk,
        json!({"op": "sampler", "track": "sampler", "normalize": true}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "add_clip", "track": "sampler", "tick": 0}),
        &v,
    )?;
    let clip = v["id"].as_str().unwrap().to_owned();
    let v = act(
        &mut desk,
        json!({"op": "notes", "clip": clip, "set": {"n": {"tick": 0, "duration": 240, "pitch": 60, "velocity": 127}}}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "load_sample", "track": "sampler", "file": a}),
        &v,
    )?;
    let peak = |audio: &[[f32; 2]]| {
        audio
            .iter()
            .flatten()
            .map(|x| x.abs())
            .fold(0.0f32, f32::max)
    };
    let audio_a = desk.preview(v["token"].as_str().unwrap(), &json!([0, 2400]))?;
    assert!(
        (peak(&audio_a) - 1.0).abs() < 1e-4,
        "loading sample into normalized empty Sampler gave peak {}",
        peak(&audio_a)
    );
    let v = act(
        &mut desk,
        json!({"op": "load_sample", "track": "sampler", "file": b}),
        &v,
    )?;
    let audio_b = desk.preview(v["token"].as_str().unwrap(), &json!([0, 2400]))?;
    assert!(
        (peak(&audio_b) - 1.0).abs() < 1e-4,
        "replacing sample on normalized Sampler gave peak {}",
        peak(&audio_b)
    );
    Ok(())
}

#[test]
fn route_effect_can_move_a_bypassed_effect_onto_master_without_a_prior_row() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("route-fx.phlp");
    let (mut desk, v) = song_with_sampler(&path)?;
    assert!(v["score"]["tracks"].get("backing").is_none());
    let v = act(
        &mut desk,
        json!({"op": "add_effect", "track": "sampler", "kind": "gain", "slot": 3}),
        &v,
    )?;
    let fx = v["id"].as_str().unwrap().to_owned();
    let v = act(
        &mut desk,
        json!({"op": "route_effect", "track": "sampler", "effect": fx, "connected": false}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "route_effect", "track": "master", "effect": fx, "connected": true}),
        &v,
    )?;
    assert_eq!(v["score"]["tracks"]["backing"]["effects"], json!([fx]));
    let v = act(
        &mut desk,
        json!({"op": "add_effect", "track": "sampler", "kind": "lowpass", "slot": 1}),
        &v,
    )?;
    let lp = v["id"].as_str().unwrap().to_owned();
    let v = act(
        &mut desk,
        json!({"op": "route_effect", "track": "master", "effect": fx, "connected": false}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "route_effect", "track": "sampler", "effect": fx, "connected": true}),
        &v,
    )?;
    assert_ne!(
        v["score"]["playlist"]["fx"][&fx]["slot"], v["score"]["playlist"]["fx"][&lp]["slot"],
        "moved effect must not collide with occupied slot on destination track"
    );
    Ok(())
}

#[test]
fn slice_clip_preserves_right_length_after_deleting_notes_and_undoes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("slice-len.phlp");
    let kick = sound(dir.path(), "Kick.wav", "Kick")?;
    let (mut desk, v) = song_with_sampler(&path)?;
    let v = act(
        &mut desk,
        json!({"op": "load_sample", "track": "sampler", "file": kick}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "add_clip", "track": "sampler", "tick": 0}),
        &v,
    )?;
    let clip = v["id"].as_str().unwrap().to_owned();
    let v = act(
        &mut desk,
        json!({
            "op": "notes",
            "clip": clip,
            "set": {
                "a": {"tick": 0, "duration": 240, "pitch": 60, "velocity": 100},
                "b": {"tick": 4800, "duration": 240, "pitch": 64, "velocity": 100}
            }
        }),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "duplicate_clip", "clip": clip, "tick": 7680, "linked": true, "id": "linked"}),
        &v,
    )?;
    assert!(v["score"]["playlist"]["placements"][&clip]
        .get("length")
        .is_none());
    let before = bars(&desk, &v, 4)?;

    let sliced = act(
        &mut desk,
        json!({"op": "slice_clip", "clip": clip, "tick": 3840}),
        &v,
    )?;
    let right = sliced["id"].as_str().unwrap().to_owned();
    assert_eq!(
        sliced["score"]["playlist"]["placements"][&clip]["length"],
        3840
    );
    assert_eq!(
        sliced["score"]["playlist"]["placements"][&right],
        json!({"pattern": right, "tick": 3840, "track": "sampler", "offset": 3840, "length": 3840})
    );
    let list = philoop_music::playlist::Playlist::read(&sliced["score"])?;
    assert!(list.linked(&clip) && !list.linked(&right));
    assert_eq!(bars(&desk, &sliced, 4)?, before);

    let emptied = act(
        &mut desk,
        json!({"op": "notes", "clip": right, "remove": ["a", "b"]}),
        &sliced,
    )?;
    let list_after = philoop_music::playlist::Playlist::read(&emptied["score"])?;
    assert_eq!(
        list_after.clip_length(&right, philoop_music::Meter::default())?,
        3840
    );

    let restored_notes = reverse(&mut desk, &emptied, &emptied)?;
    assert_eq!(bars(&desk, &restored_notes, 4)?, before);
    let restored = reverse(&mut desk, &restored_notes, &sliced)?;
    assert!(restored["score"]["playlist"]["placements"][&clip]
        .get("length")
        .is_none());
    assert!(restored["score"]["playlist"]["placements"]
        .get(&right)
        .is_none());
    assert_eq!(bars(&desk, &restored, 4)?, before);
    Ok(())
}

#[test]
fn mono_and_stereo_audio_and_sampler_tracks_interoperate_with_built_in_effects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mono_path = dir.path().join("mono.wav");
    {
        let mut w = hound::WavWriter::create(
            &mono_path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for _ in 0..4800 {
            w.write_sample(0.4)?;
        }
        w.finalize()?;
    }
    let stereo_path = dir.path().join("stereo.wav");
    {
        let mut w = hound::WavWriter::create(
            &stereo_path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for _ in 0..4800 {
            w.write_sample(0.6)?;
            w.write_sample(-0.2)?;
        }
        w.finalize()?;
    }
    let check_live = |path: &Path, desk: &Desk, v: &Value, n: usize| -> Result<Vec<[f32; 2]>> {
        let rendered = desk.preview(v["token"].as_str().unwrap(), &json!([0, n]))?;
        let mut s =
            philoop_music::Session::open_native(path, "musician", philoop_music::Stop::default())?;
        s.prepare(
            128,
            philoop_music::Output::Manual,
            philoop_music::Registry::default(),
        )?;
        s.command(json!({"op": "play", "epoch": 0}))?;
        let live = s.pull(n)?;
        assert_eq!(live, rendered, "live playback must match render");
        Ok(rendered)
    };
    let path = dir.path().join("dual-mono.phlp");
    let (mut desk, v) = song_with_sampler(&path)?;

    let v = act(
        &mut desk,
        json!({"op": "add_track", "name": "EmptyAudio", "kind": "audio", "id": "empty-audio"}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "track", "track": "empty-audio", "pan": 0.5}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "add_effect", "track": "empty-audio", "kind": "gain"}),
        &v,
    )?;
    let v1 = act(
        &mut desk,
        json!({"op": "import", "path": mono_path, "track": "empty-audio", "start": 0}),
        &v,
    )?;
    let out1 = check_live(&path, &desk, &v1, 4800)?;
    let [pl, pr] = philoop_music::mixer::PanLaw::Circular.balance(0.5);
    assert!((out1[100][0] - (0.4 * pl) as f32).abs() <= 1e-5);
    assert!((out1[100][1] - (0.4 * pr) as f32).abs() <= 1e-5);
    let v = reverse(&mut desk, &v1, &v1)?;
    assert!(silent(&check_live(&path, &desk, &v, 4800)?));

    let vs = act(
        &mut desk,
        json!({"op": "import", "path": stereo_path, "start": 0}),
        &v,
    )?;
    let st_track = vs["track"].as_str().unwrap().to_owned();
    let vs = act(
        &mut desk,
        json!({"op": "add_effect", "track": st_track, "kind": "lowpass"}),
        &vs,
    )?;
    let stereo_only = check_live(&path, &desk, &vs, 4800)?;
    let vs_both = act(
        &mut desk,
        json!({"op": "import", "path": mono_path, "track": st_track, "start": 0}),
        &vs,
    )?;
    let both = check_live(&path, &desk, &vs_both, 4800)?;
    assert!((both[1000][0] - 1.0).abs() <= 1e-4);
    assert!((both[1000][1] - 0.2).abs() <= 1e-4);
    let vs_undone = reverse(&mut desk, &vs_both, &vs_both)?;
    assert_eq!(check_live(&path, &desk, &vs_undone, 4800)?, stereo_only);
    let v = act(
        &mut desk,
        json!({"op": "track", "track": st_track, "mute": true}),
        &vs_undone,
    )?;

    let vm = act(
        &mut desk,
        json!({"op": "import", "path": mono_path, "start": 0}),
        &v,
    )?;
    let m_track = vm["track"].as_str().unwrap().to_owned();
    let vm = act(
        &mut desk,
        json!({"op": "add_effect", "track": m_track, "kind": "gain"}),
        &vm,
    )?;
    let mono_only = check_live(&path, &desk, &vm, 4800)?;
    assert!((mono_only[100][0] - 0.4).abs() <= 1e-5);
    assert_eq!(mono_only[100][0], mono_only[100][1]);
    let vm_stereo = act(
        &mut desk,
        json!({"op": "import", "path": stereo_path, "track": m_track, "start": 0}),
        &vm,
    )?;
    let with_stereo = check_live(&path, &desk, &vm_stereo, 4800)?;
    assert!((with_stereo[100][0] - 1.0).abs() <= 1e-5);
    assert!((with_stereo[100][1] - 0.2).abs() <= 1e-5);
    let vm_undone = reverse(&mut desk, &vm_stereo, &vm_stereo)?;
    assert_eq!(check_live(&path, &desk, &vm_undone, 4800)?, mono_only);
    let v = act(
        &mut desk,
        json!({"op": "track", "track": m_track, "mute": true}),
        &vm_undone,
    )?;

    let v = act(
        &mut desk,
        json!({"op": "add_effect", "track": "sampler", "kind": "gain"}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "track", "track": "sampler", "pan": -0.5}),
        &v,
    )?;
    let v = act(
        &mut desk,
        json!({"op": "add_clip", "track": "sampler", "tick": 0}),
        &v,
    )?;
    let sclip = v["id"].as_str().unwrap().to_owned();
    let v = act(
        &mut desk,
        json!({"op": "notes", "clip": sclip, "set": {"n": {"tick": 0, "duration": 240, "pitch": 60, "velocity": 127}}}),
        &v,
    )?;
    let v_mono_s = act(
        &mut desk,
        json!({"op": "load_sample", "track": "sampler", "file": mono_path}),
        &v,
    )?;
    let samp_mono = check_live(&path, &desk, &v_mono_s, 4800)?;
    let [sl, sr] = philoop_music::mixer::PanLaw::Circular.balance(-0.5);
    assert!((samp_mono[100][0] - (0.4 * sl) as f32).abs() <= 1e-5);
    assert!((samp_mono[100][1] - (0.4 * sr) as f32).abs() <= 1e-5);
    let v_stereo_s = act(
        &mut desk,
        json!({"op": "load_sample", "track": "sampler", "file": stereo_path}),
        &v_mono_s,
    )?;
    let samp_stereo = check_live(&path, &desk, &v_stereo_s, 4800)?;
    assert!((samp_stereo[100][0] - (0.6 * sl) as f32).abs() <= 1e-5);
    assert!((samp_stereo[100][1] - (-0.2 * sr) as f32).abs() <= 1e-5);
    let v_back = reverse(&mut desk, &v_stereo_s, &v_stereo_s)?;
    assert_eq!(check_live(&path, &desk, &v_back, 4800)?, samp_mono);
    Ok(())
}

#[test]
fn arrange_writes_masters_effects_on_a_new_song_and_undo_takes_them_away() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut desk = Desk::default();
    let path = dir.path().join("new.phlp");
    let v = desk.request(&json!({"op":"new","path":path,"bpm":120}), false)?;
    assert!(v["score"]["tracks"].get("backing").is_none());
    let half = json!({"op":"patch","graph":{"nodes":{
        "l":{"op":"input","channel":0},"r":{"op":"input","channel":1},
        "g":{"op":"control","value":0.5},
        "a":{"op":"mul","a":"l","b":"g"},"b":{"op":"mul","a":"r","b":"g"}
    },"outputs":["a","b"]}});
    let next = act(
        &mut desk,
        json!({"op":"arrange","edits":[
            {"path":["effects","half"],"value":half},
            {"path":["tracks","backing","effects"],"value":["half"]},
            {"path":["tracks","backing","delay_samples"],"value":13}
        ]}),
        &v,
    )?;
    assert_eq!(
        next["score"]["tracks"]["backing"],
        json!({"effects":["half"],"delay_samples":13})
    );
    let undone = desk.request(
        &json!({"op":"undo","token":next["token"],"checked":v["digest"]}),
        false,
    )?;
    assert_eq!(undone["score"], v["score"]);
    Ok(())
}
