use anyhow::Result;
use philoop_agent::{listen::wav, Desk};
use serde_json::{json, Value};
use std::fs;

fn edit(desk: &mut Desk, previous: &Value, mut cmd: Value) -> Result<Value> {
    cmd["token"] = previous["token"].clone();
    desk.request(&cmd, false)
}

#[test]
fn a_picker_sound_survives_without_placements_and_only_its_placements_play() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let vox = dir.path().join("Vox.wav");
    fs::write(&vox, wav(24000, &[[0.25, -0.5]; 1024], false)?)?;
    let mut desk = Desk::default();
    let new = desk.request(&json!({"op":"new","path":path}), false)?;
    let empty = edit(
        &mut desk,
        &new,
        json!({"op":"add_track","kind":"audio","id":"voice"}),
    )?;
    let place = json!({"op":"place_audio","track":"voice","start":0,"row":3,"id":"a"});
    assert!(edit(&mut desk, &empty, place.clone()).is_err());
    let loaded = edit(
        &mut desk,
        &empty,
        json!({"op":"import","source":true,"track":"voice","path":vox}),
    )?;
    assert_eq!(loaded["id"], "voice");
    assert_eq!(loaded["track"], "voice");
    assert_eq!(loaded["score"]["clips"], json!({}));
    assert_eq!(loaded["frames"], new["frames"]);
    assert_eq!(
        loaded["score"]["playlist"]["audio_sources"]["voice"]["take"],
        "Vox"
    );
    let tweaked = edit(
        &mut desk,
        &loaded,
        json!({"op":"audio_source","track":"voice","gain":0.5,"speed":2.0,"reverse":true}),
    )?;
    let mut desk = Desk::default();
    let opened = desk.request(&json!({"op":"open","path":path}), false)?;
    assert_eq!(opened["score"], tweaked["score"]);
    let refresh = desk.request(&json!({"op":"refresh"}), false)?;
    assert!(refresh["song"]["pages"]["audio_waves"]["voice"]
        .as_array()
        .is_some_and(|w| !w.is_empty()));
    assert!(desk
        .preview(opened["token"].as_str().unwrap(), &json!([0, 1024]))?
        .iter()
        .flatten()
        .all(|s| *s == 0.));
    let placed = edit(
        &mut desk,
        &opened,
        json!({"op":"sequence","operations":[
            place, {"op":"place_audio","track":"voice","start":4096,"row":7,"id":"b"}
        ]}),
    )?;
    assert!(placed.get("stopped").is_none(), "{placed}");
    let before = desk.request(&json!({"op":"inspect"}), false)?;
    let a = &before["score"]["clips"]["a"];
    assert_eq!(a["span"], json!([0, 1024]));
    assert_eq!(a["row"], 3);
    assert_eq!(a["gain"], 0.5);
    assert_eq!(a["speed"], -2.);
    assert_eq!(a["offset"], 1023);
    let audio = desk.preview(before["token"].as_str().unwrap(), &json!([0, 5120]))?;
    assert!(audio[..1024].iter().flatten().any(|s| *s != 0.));
    assert_eq!(&audio[..1024], &audio[4096..]);
    let changed = edit(
        &mut desk,
        &before,
        json!({"op":"audio_source","track":"voice","speed":1.0,"reverse":false,"pan":0.3}),
    )?;
    for (id, start) in [("a", 0), ("b", 4096)] {
        let clip = &changed["score"]["clips"][id];
        assert_eq!(clip["span"], json!([start, start + 2048]));
        assert!(clip.get("offset").is_none());
        assert_eq!(clip["pan"], 0.3);
    }
    let restored = edit(
        &mut desk,
        &changed,
        json!({"op":"reverse_edit","target":changed["token"]}),
    )?;
    assert_eq!(restored["score"], before["score"]);
    let unplaced = edit(
        &mut desk,
        &restored,
        json!({"op":"arrange","edits":[{"path":["clips","a"]},{"path":["clips","b"]}]}),
    )?;
    assert_eq!(unplaced["score"], opened["score"]);
    let deleted = edit(
        &mut desk,
        &unplaced,
        json!({"op":"delete_track","track":"voice"}),
    )?;
    assert!(deleted["score"]["playlist"].get("audio_sources").is_none());
    Ok(())
}

#[test]
fn replacing_a_sound_leaves_other_recordings_on_that_track_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let a = dir.path().join("First.wav");
    let b = dir.path().join("Second.wav");
    let c = dir.path().join("Other.wav");
    fs::write(&a, wav(48000, &[[0.25; 2]; 1024], false)?)?;
    fs::write(&b, wav(48000, &[[0.75; 2]; 4096], false)?)?;
    fs::write(&c, wav(48000, &[[0.5; 2]; 1024], false)?)?;
    let mut desk = Desk::default();
    let new = desk.request(&json!({"op":"new","path":path}), false)?;
    let loaded = edit(
        &mut desk,
        &new,
        json!({"op":"import","path":a,"row":4,"start":512}),
    )?;
    let other = edit(
        &mut desk,
        &loaded,
        json!({"op":"import","path":c,"start":8000,"track":"first"}),
    )?;
    let changed = edit(
        &mut desk,
        &other,
        json!({"op":"import","path":b,"source":true,"track":"first"}),
    )?;
    assert_eq!(
        changed["score"]["clips"]["first"]["span"],
        json!([512, 4608])
    );
    assert_eq!(changed["score"]["clips"]["first"]["row"], 4);
    assert_eq!(changed["score"]["clips"]["first"]["take"], "Second");
    assert_eq!(
        changed["score"]["clips"]["other"],
        other["score"]["clips"]["other"]
    );
    assert_eq!(changed["score"]["clips"].as_object().unwrap().len(), 2);
    let another = edit(
        &mut desk,
        &changed,
        json!({"op":"import","path":b,"source":true}),
    )?;
    assert_eq!(another["id"], "second");
    assert_eq!(another["score"]["clips"], changed["score"]["clips"]);
    for invalid in [
        json!({"op":"import","path":b,"source":true,"row":1}),
        json!({"op":"audio_source","track":"first","speed":0.}),
        json!({"op":"place_audio","track":"first","row":0,"start":0}),
        json!({"op":"place_audio","track":"first","id":"other","start":0}),
    ] {
        assert!(edit(&mut desk, &another, invalid).is_err());
    }
    let unchanged = desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(unchanged["score"], another["score"]);
    Ok(())
}
