use super::*;
use crate::{project, score::Keys};

/// Nothing here has a number. The loop's track plays its own recording in
/// `bed` and another one in `lead`.
fn library() -> Value {
    let mut song = studio();
    song["takes"]["Loop"] = json!("loop.wav");
    song["takes"]["Vox"] = json!("vox.wav");
    song["clips"] = json!({
        "bed":{"take":"Loop","span":[0,48000],"track":"loop"},
        "lead":{"take":"Vox","span":[0,48000],"track":"loop"}
    });
    song["playlist"]["audio_sources"] = json!({"loop":{"take":"Loop","frames":48000,"rate":48000}});
    song["playlist"]["automation"]["drums"]["gain"] = json!({"points":[[0,0.5]]});
    song["playlist"]["curves"]["1"] = json!({"lane":{"points":[]}});
    song
}

fn shown(score: &Value) -> Result<Picker> {
    Playlist::read(score)?.picker(score, &Clock::new(48000, u64::MAX, score)?)
}

fn tabs(score: &Value) -> Result<[String; 3]> {
    let picker = shown(score)?;
    Ok([picker.midi, picker.audio, picker.automation].map(|tab| tab.join(" ")))
}

fn move_card(score: &Value, card: &str, below: Option<&str>) -> Result<(Value, usize)> {
    let clock = Clock::new(48000, u64::MAX, score)?;
    let edits = Playlist::read(score)?.move_card_edits(score, &clock, card, below)?;
    assert!(edits.iter().all(crate::score::visual));
    Ok((applied(score, &edits)?, edits.len()))
}

fn add_audio(score: &Value, id: &str) -> Result<Value> {
    let list = Playlist::read(score)?;
    let (_, edits) = list.add_track_edits(score, Some(id), id, NewTrack::Audio, None, None)?;
    applied(score, &edits)
}

fn add_midi(score: &Value, id: &str) -> Result<Value> {
    let (_, edits) = Playlist::read(score)?.add_pattern_edits(Some(id), None)?;
    applied(score, &edits)
}

#[test]
fn every_new_clip_goes_on_top_while_older_ones_keep_their_order_and_lanes() -> Result<()> {
    let song = library();
    assert_eq!(
        tabs(&song)?,
        [
            "midi:one midi:low midi:hit",
            "audio:loop clip:lead",
            "automation:drums/gain automation:/1"
        ]
    );
    let mut next = song.clone();
    for (midi, audio, curve) in [("m9", "vox", "2"), ("m10", "air", "3")] {
        next = add_audio(&add_midi(&next, midi)?, audio)?;
        let edits = Playlist::read(&next)?.add_curve_edits(&next, curve)?;
        next = applied(&next, &edits)?;
    }
    let tops = [
        "midi:m10 midi:m9 midi:one midi:low midi:hit",
        "audio:air audio:vox audio:loop clip:lead",
        "automation:/3 automation:/2 automation:drums/gain automation:/1",
    ];
    assert_eq!(tabs(&next)?, tops);
    assert_eq!(tabs(&serde_json::from_str(&next.to_string())?)?, tops);
    assert_eq!(
        next["playlist"]["placements"],
        song["playlist"]["placements"]
    );
    assert_eq!(next["clips"], song["clips"]);
    assert_eq!(
        next["playlist"]["automation"],
        song["playlist"]["automation"]
    );

    let list = Playlist::read(&next)?;
    let gone = applied(&next, &list.delete_pattern_edits("m10")?)?;
    let gone = applied(
        &gone,
        &Playlist::read(&gone)?.curve_edits(&gone, "3", None)?,
    )?;
    let list = Playlist::read(&gone)?;
    assert!(!list.picker.contains_key("midi:m10"));
    assert!(!list.picker.contains_key("automation:/3"));
    assert_eq!(
        tabs(&add_midi(&gone, "m11")?)?[0],
        "midi:m11 midi:m9 midi:one midi:low midi:hit"
    );
    Ok(())
}

#[test]
fn one_edit_that_adds_several_clips_lists_them_in_id_order_on_top() -> Result<()> {
    let song = library();
    let edits = ["midi.10", "midi.9", "midi.2"]
        .map(|id| json!({"path":["playlist","patterns",id],"value":{"name":"Riff","events":{}}}));
    let next = applied(&song, &edits)?;
    assert_eq!(
        tabs(&next)?[0],
        "midi:midi.2 midi:midi.9 midi:midi.10 midi:one midi:low midi:hit"
    );
    Ok(())
}

#[test]
fn a_clip_gets_a_card_on_top_when_it_stops_sharing_one() -> Result<()> {
    let song = library();
    let (own, edits) = Playlist::read(&song)?.unlink_clip_edits("two", None)?;
    let next = applied(&song, &edits)?;
    assert_eq!(
        tabs(&next)?[0],
        format!("midi:{own} midi:one midi:low midi:hit")
    );
    let next = add_audio(&next, "vox")?;
    let moved = applied(
        &next,
        &[json!({"path":["clips","bed","track"],"value":"vox"})],
    )?;
    assert_eq!(tabs(&moved)?[1], "clip:bed audio:loop clip:lead");
    Ok(())
}

#[test]
fn moving_a_card_leaves_the_others_their_order_and_undoes_exactly() -> Result<()> {
    let song = add_audio(&add_audio(&library(), "vox")?, "air")?;
    let audio = |score: &Value| Ok::<_, anyhow::Error>(tabs(score)?[1].clone());
    assert_eq!(audio(&song)?, "audio:air audio:vox audio:loop clip:lead");
    for (card, below, edits, order) in [
        (
            "clip:lead",
            None,
            1,
            "clip:lead audio:air audio:vox audio:loop",
        ),
        (
            "clip:lead",
            Some("audio:vox"),
            3,
            "audio:air audio:vox clip:lead audio:loop",
        ),
        (
            "audio:air",
            Some("clip:lead"),
            1,
            "audio:vox audio:loop clip:lead audio:air",
        ),
        (
            "audio:air",
            Some("audio:vox"),
            1,
            "audio:vox audio:air audio:loop clip:lead",
        ),
        (
            "audio:air",
            None,
            0,
            "audio:air audio:vox audio:loop clip:lead",
        ),
        (
            "clip:lead",
            Some("audio:loop"),
            0,
            "audio:air audio:vox audio:loop clip:lead",
        ),
    ] {
        let (moved, count) = move_card(&song, card, below)?;
        assert_eq!(audio(&moved)?, order, "{card} below {below:?}");
        assert_eq!(count, edits, "{card} below {below:?}");
        assert_eq!(undone(&moved, &song)?, song);
        let others = |score: &Value| -> Result<_> {
            let mut cards = shown(score)?.audio;
            cards.retain(|id| id != card);
            Ok(cards)
        };
        assert_eq!(others(&moved)?, others(&song)?);
    }
    for (card, below) in [
        ("midi:one", None),
        ("audio:gone", None),
        ("loop", None),
        ("audio:loop", Some("audio:loop")),
        ("audio:loop", Some("automation:/1")),
    ] {
        assert!(move_card(&song, card, below).is_err(), "{card} {below:?}");
    }
    Ok(())
}

#[test]
fn a_playing_song_takes_card_numbers_in_place_and_gives_the_map_back() -> Result<()> {
    let song = library();
    let (moved, _) = move_card(&song, "automation:/1", None)?;
    let edits = crate::difference(&song, &moved);
    let mut live = load(&song)?;
    let mut keys = Keys::default();
    let inverse = live.replay(&edits, &mut keys)?;
    assert!(keys.is_empty());
    assert_eq!(live.authored(), moved);
    live.replay(&inverse, &mut keys)?;
    assert_eq!(live.authored(), song);
    Ok(())
}

#[test]
fn automation_that_follows_a_cable_or_an_effect_keeps_its_place() -> Result<()> {
    let mut song = library();
    song["tracks"]["keys"]["sends"] = json!({"drums":0.5});
    song["tracks"]["verb"] = json!({"kind":"bus","name":"Verb","position":5});
    song["tracks"]["loop"]["effects"] = json!(["warm"]);
    song["effects"] = json!({"warm":crate::arrange::silence()});
    song["playlist"]["automation"]["keys"]["send:drums"] = json!({"points":[[0,0.5]]});
    song["playlist"]["automation"]["loop"]["slot/warm/mix"] = json!({"points":[[0,0.5]]});
    let numbered = move_card(&song, "automation:keys/send:drums", None)?.0;
    let numbered = move_card(
        &numbered,
        "automation:loop/slot/warm/mix",
        Some("automation:keys/send:drums"),
    )?
    .0;
    for song in [song, numbered] {
        let before = tabs(&song)?[2].clone();
        let cable = ConnectionChange {
            from: Some("drums".into()),
            to: Some("verb".into()),
            ..Default::default()
        };
        let moved = applied(&song, &connect_edits(&song, "keys", &cable)?.1)?;
        let renamed = before.replace("send:drums", "output:verb");
        assert_eq!(tabs(&moved)?[2], renamed);

        let list = Playlist::read(&moved)?;
        let parked = applied(
            &moved,
            &list.route_effect("loop", &["warm".into()], "warm", false)?,
        )?;
        let list = Playlist::read(&parked)?;
        let moved = applied(&parked, &list.route_effect("kick", &[], "warm", true)?)?;
        assert_eq!(
            tabs(&moved)?[2],
            renamed.replace("loop/slot/warm/mix", "kick/slot/warm/mix")
        );
        assert_eq!(
            moved["playlist"].get("picker").is_some(),
            song["playlist"].get("picker").is_some()
        );
    }
    Ok(())
}

#[test]
fn numbers_without_a_card_never_matter_and_leave_with_the_next_edit() -> Result<()> {
    let mut song = library();
    song["playlist"]["picker"] = json!({"midi:gone":7,"audio:loop":3,"automation:/1":3});
    load(&song)?;
    assert_eq!(tabs(&song)?[2], "automation:/1 automation:drums/gain");
    let next = add_midi(&song, "new")?;
    assert_eq!(
        next["playlist"]["picker"],
        json!({"audio:loop":3,"automation:/1":3,"midi:new":4})
    );
    Ok(())
}

#[test]
fn undo_and_redo_keep_each_writers_cards_where_they_were() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let mut score = studio();
    score["takes"] = json!({});
    score["instruments"] = json!({});
    for id in ["keys", "sub"] {
        score["playlist"]["samplers"][id] = json!({});
    }
    score["playlist"]["samplers"]["kick"] = json!({});
    let start = project(&db, json!({"op":"create","score":score}))?;
    let add = |view: &Value, actor: &str, id: &str| {
        let list = Playlist::read(&view["score"])?;
        let (_, edits) = list.add_pattern_edits(Some(id), None)?;
        project(
            &db,
            json!({"op":"edit","expected":view["token"],"actor":actor,"edits":edits}),
        )
    };
    let revert = |view: &Value, target: &Value| {
        let plan = project(
            &db,
            json!({"op":"preview_revert","expected":view["token"],"target":target}),
        )?;
        project(
            &db,
            json!({"op":"revert","expected":view["token"],"actor":"musician","target":target,
                "checked":plan["digest"]}),
        )
    };
    let midi = |view: &Value| Ok::<_, anyhow::Error>(tabs(&view["score"])?[0].clone());
    let mine = add(&start, "musician", "mine")?;
    let theirs = add(&mine, "agent", "theirs")?;
    assert_eq!(
        midi(&theirs)?,
        "midi:theirs midi:mine midi:one midi:low midi:hit"
    );
    let undone = revert(&theirs, &mine["token"])?;
    assert_eq!(midi(&undone)?, "midi:theirs midi:one midi:low midi:hit");
    let redone = revert(&undone, &undone["token"])?;
    assert_eq!(redone["score"], theirs["score"]);
    Ok(())
}
