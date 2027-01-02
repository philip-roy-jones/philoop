use super::*;
use crate::score::Score;
mod lanes;
mod parts;
mod picker;
mod routing;
mod sources;

fn studio() -> Value {
    json!({
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0},
            "sub":{"kind":"instrument","name":"Sub","position":1},
            "kick":{"kind":"instrument","name":"Kick","position":2,"output":"drums"},
            "drums":{"kind":"bus","name":"Drums","position":3},
            "loop":{"kind":"audio","name":"Loop","position":4}
        },
        "instruments":{
            "keys":{"op":"native","source":"keys.rs","params":{"wave":"sine"}},
            "sub":{"op":"native","source":"sub.rs","params":{"wave":"square"}}
        },
        "takes":{"Kick":"kick.wav"},
        "playlist":{
            "samplers":{"kick":{"take":"Kick","frames":12000}},
            "patterns":{
                "one":{"name":"Riff","events":{
                    "a":{"tick":0,"duration":240,"pitch":60,"velocity":100}}},
                "low":{"name":"Low","events":{
                    "b":{"tick":480,"duration":240,"pitch":36,"velocity":90,"pan":-50}}},
                "hit":{"name":"Beat","events":{
                    "k":{"tick":0,"duration":240,"pitch":60,"velocity":127}}}
            },
            "placements":{
                "one":{"pattern":"one","tick":0,"track":"keys"},
                "two":{"pattern":"one","tick":3840,"track":"keys"},
                "low":{"pattern":"low","tick":0,"track":"sub"},
                "hit":{"pattern":"hit","tick":0,"track":"kick"}
            },
            "markers":{}
        }
    })
}

fn load(score: &Value) -> Result<Score> {
    let frames = crate::length::end(score, 48000, 1)?;
    Score::load(
        json!({"score":score,"output":"out","rate":48000,"frames":frames,"layout":{"tracks":{}}}),
    )
}

fn apply(score: &Value, edits: &[Value]) -> Result<Value> {
    crate::workspace::project_edits(score, edits)
}

fn applied(score: &Value, edits: &[Value]) -> Result<Value> {
    let next = apply(score, edits)?;
    load(&next)?;
    Ok(next)
}

/// Undo replays what an edit changed, and never numbers a card that comes back.
fn undone(after: &Value, before: &Value) -> Result<Value> {
    let mut score = after.clone();
    crate::workspace::apply(&mut score, &crate::difference(after, before))?;
    load(&score)?;
    Ok(score)
}

#[test]
fn automation_keeps_future_pact_steps_live_across_mixer_edits() -> Result<()> {
    let mut song = studio();
    song["instruments"]["keys"] = json!({"op":"pact"});
    song["playlist"]["automation"]["keys"]["instrument/gain"] =
        json!({"mode":"step","points":[[0,0.5],[9600,1.0]]});
    let before = load(&song)?;
    let steps =
        |end| before.device_automation("instruments", "keys", end)["gain"]["points"].clone();
    assert_eq!(steps(before.frames), json!([[0, 0.5]]));
    assert_eq!(steps(before.horizon()).as_array().unwrap().len(), 2);
    song["playlist"]["automation"]["keys"]["gain"] = json!({"points":[[240,0.25]]});
    let after = load(&song)?;
    assert_eq!(
        before.event_changes(&after),
        Some([("automation".into(), "keys".into())].into())
    );
    song["playlist"]["automation"]["keys"]["instrument/gain"] = json!({"mode":"step","clips":[
        {"id":"1","tick":0,"length":9600,"mute":true,"source":{"points":[[0,0.5],[9600,1.0]]}}
    ]});
    assert!(after.event_changes(&load(&song)?).is_none());
    Ok(())
}

#[test]
fn automation_time_edits_hold_insertions_and_join_cuts_across_all_lanes() -> Result<()> {
    let mut score = studio();
    score["playlist"]["automation"] = json!({
        "keys":{"gain":{"points":[[2,0.0],[6,1.0],[14,0.0]],"bends":{"2":1.0,"6":-0.4}}},
        "backing":{"pan":{"points":[[2,-1.0],[6,1.0],[14,0.0]],"mode":"step"}}
    });
    let list = Playlist::read(&score)?;
    for insert in [true, false] {
        assert!(list.automation_time_edits(2, 2, insert)?.is_empty());
        assert!(list.automation_time_edits(15, 20, insert)?.is_empty());
        for (start, stop) in [(0, 5), (1, 16), (4, 10), (5, 6), (6, 14), (8, 11), (12, 17)] {
            let mut edits = list.automation_time_edits(start, stop, insert)?;
            edits.push(json!({"path":["playlist","markers","Join"],"value":start}));
            let next = applied(&score, &edits)?;
            let updated = Playlist::read(&next)?;
            for (track, parameter) in [("keys", "gain"), ("backing", "pan")] {
                let lane = &list.automation[track][parameter];
                let after = &updated.automation[track][parameter];
                assert_eq!(after.mode, lane.mode);
                for tick in 0..32 {
                    let old_tick = if tick < start {
                        tick
                    } else if !insert {
                        tick + (stop - start)
                    } else if tick >= stop {
                        tick - (stop - start)
                    } else if lane.mode == crate::automation::Mode::Step {
                        start.saturating_sub(1)
                    } else {
                        start
                    };
                    let delta = after.value(tick).unwrap() - lane.value(old_tick).unwrap();
                    assert!(
                        delta.abs() < 1e-12,
                        "{track} insert={insert} {start}..{stop} at {tick}"
                    );
                }
            }
            assert_eq!(applied(&next, &crate::difference(&next, &score))?, score);
        }
    }
    assert!(list.automation_time_edits(1, u64::MAX, true).is_err());
    Ok(())
}

fn order(score: &Value) -> Vec<String> {
    track_order(score)
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

#[test]
fn expansion_preserves_absent_score_maps() -> Result<()> {
    for sampler in [false, true] {
        let mut score = json!({
            "tracks":{"kit":{"kind":"instrument","name":"Kit","position":0}},
            "playlist":{
                "patterns":{"beat":{"name":"Pulse","events":{
                    "one":{"tick":0,"duration":240,"pitch":36,"velocity":110}}}},
                "placements":{"first":{"pattern":"beat","tick":0,"track":"kit"}}
            }
        });
        if sampler {
            score["takes"] = json!({"Kick":"kick.wav"});
            score["playlist"]["samplers"] = json!({"kit":{"take":"Kick","frames":12000}});
        } else {
            score["instruments"] = json!({"kit":{"op":"native","source":"kit.rs"}});
        }
        let live = Score::load(
            json!({"score":score,"output":"out","rate":48000,"frames":96000,"layout":{"tracks":{}}}),
        )?;
        let kind = if sampler { "clips" } else { "notes" };
        assert!(live.raw[kind]["@pattern/first/one"].is_object());
        assert_eq!(live.authored(), score);
    }
    Ok(())
}

#[test]
fn each_note_becomes_a_row_on_its_clips_track() -> Result<()> {
    let live = load(&studio())?;
    for (copy, start) in [("one", 0), ("two", 96000)] {
        let note = &live.raw["notes"][format!("@pattern/{copy}/a")];
        assert_eq!(
            (note["instrument"].clone(), note["span"].clone()),
            (json!("keys"), json!([start, start + 6000]))
        );
    }
    let sub = &live.raw["notes"]["@pattern/low/b"];
    assert_eq!(sub["instrument"], "sub");
    assert_eq!(sub["pan"].as_f64(), Some(-0.5));
    let kick = &live.raw["clips"]["@pattern/hit/k"];
    assert_eq!(
        (
            kick["track"].clone(),
            kick["sampler"].clone(),
            kick["take"].clone(),
            kick["span"].clone()
        ),
        (json!("kick"), json!(true), json!("Kick"), json!([0, 12000]))
    );
    assert_eq!(kick["speed"].as_f64(), Some(1.));
    assert_eq!(kick["gain"].as_f64(), Some(1.));
    Ok(())
}

#[test]
fn sampler_automation_follows_each_hit_of_linked_clips_and_keeps_the_manual_settings() -> Result<()>
{
    let mut score = studio();
    let list = &mut score["playlist"];
    list["placements"]["repeat"] = json!({"pattern":"hit","tick":3840,"track":"kick"});
    list["samplers"]["kick"]["normalize_gain"] = json!(2.);
    list["patterns"]["hit"]["events"]["k"]["pan"] = json!(-20);
    let toggle = json!({"mode":"step","points":[[0,0],[3840,1]]});
    list["automation"]["kick"] = json!({
        "sampler/start":{"points":[[0,0.],[3840,0.75]]},
        "sampler/length":{"points":[[0,1.],[3840,0.5]]},
        "sampler/pitch_cents":{"points":[[0,0],[7680,2400]]},
        "sampler/reverse":toggle,
        "sampler/normalize":toggle,
        "sampler/invert_phase":toggle,
        "sampler/swap_stereo":toggle
    });
    let live = load(&score)?;
    let first = &live.raw["clips"]["@pattern/hit/k"];
    assert_eq!(first["span"], json!([0, 12000]));
    assert_eq!(first["speed"], 1.);
    assert_eq!(first["pan"], -0.2);
    assert_eq!(first["gain"], 1.);
    let second = &live.raw["clips"]["@pattern/repeat/k"];
    assert_eq!(second["span"], json!([96000, 97500]));
    assert_eq!(second["offset"], 11999);
    assert_eq!(second["speed"], -2.);
    assert_eq!(second["pan"], 0.2);
    assert_eq!(second["sampler_swap"], true);
    assert_eq!(second["gain"], -2.);
    assert_eq!(live.authored(), score);
    score["playlist"]["automation"]["kick"]["sampler/reverse"] = json!({"mode":"step","clips":[
        {"id":"1","tick":0,"length":3840,"mute":true,"source":{"points":[[0,0],[3840,1]]}}
    ]});
    let next = load(&score)?;
    let second = &next.raw["clips"]["@pattern/repeat/k"];
    assert_eq!(second["speed"], 2.);
    assert_eq!(second["offset"], 9000);
    Ok(())
}

#[test]
fn sampler_lanes_require_a_sampler_and_valid_switch_and_knob_values() -> Result<()> {
    let mut score = studio();
    for (track, key, mode, value) in [
        ("keys", "sampler/reverse", "step", 1.),
        ("kick", "sampler/reverse", "linear", 1.),
        ("kick", "sampler/normalize", "step", 0.5),
        ("kick", "sampler/start", "linear", 1.5),
        ("kick", "sampler/pitch_cents", "linear", -4801.),
        ("kick", "sampler/unknown", "step", 1.),
    ] {
        score["playlist"]["automation"] = json!({track:{key:{"mode":mode,"points":[[0,value]]}}});
        assert!(load(&score).is_err(), "{track} {key}");
    }
    Ok(())
}

#[test]
fn a_sampler_note_repitches_its_sample_from_c5() -> Result<()> {
    let mut score = studio();
    let events = &mut score["playlist"]["patterns"]["hit"]["events"];
    events["low"] = json!({"tick":960,"duration":240,"pitch":48,"velocity":127});
    events["high"] = json!({"tick":1920,"duration":240,"pitch":72,"velocity":127});
    events["soft"] = json!({"tick":2880,"duration":240,"pitch":61,"velocity":64});
    let live = load(&score)?;
    let row = |event: &str| live.raw["clips"][format!("@pattern/hit/{event}")].clone();
    let low = row("low");
    assert_eq!(low["speed"].as_f64(), Some(0.5));
    assert_eq!(low["span"], json!([24000, 48000]));
    let high = row("high");
    assert_eq!(high["speed"].as_f64(), Some(2.));
    assert_eq!(high["span"], json!([48000, 54000]));
    let soft = row("soft");
    assert!((soft["speed"].as_f64().unwrap() - 2f64.powf(1. / 12.)).abs() < 1e-15);
    assert_eq!(soft["span"], json!([72000, 72000 + 11327]));
    assert_eq!(soft["gain"].as_f64(), Some(64. / 127.));
    score["playlist"]["samplers"]["kick"] = json!({});
    let silent = load(&score)?;
    assert!(silent.raw["clips"]
        .as_object()
        .is_none_or(|clips| clips.is_empty()));
    Ok(())
}

#[test]
fn semitone_ratios_are_correctly_rounded() {
    use num_bigint::BigInt;
    use num_rational::BigRational as Q;
    let exact = |x: f64| Q::from_float(x).unwrap();
    let power = |x: &Q| (0..12).fold(Q::from_integer(1.into()), |acc, _| acc * x);
    let half = |a: f64, b: f64| (exact(a) + exact(b)) / Q::from_integer(2.into());
    let nearest = |step: u32| {
        let target = Q::from_integer(BigInt::from(1u32 << step));
        let mut x = 2f64.powf(f64::from(step) / 12.);
        loop {
            if power(&half(x, x.next_up())) < target {
                x = x.next_up();
            } else if power(&half(x, x.next_down())) > target {
                x = x.next_down();
            } else {
                return x;
            }
        }
    };
    let expected: Vec<f64> = (0..12).map(nearest).collect();
    let actual: Vec<f64> = (0..12).map(|step| speed(ROOT + step)).collect();
    assert_eq!(actual, expected);
    assert_eq!(speed(0), 1. / 32.);
    assert_eq!(speed(48), 0.5);
    assert_eq!(speed(60), 1.);
    assert_eq!(speed(72), 2.);
    assert_eq!(speed(127), 32. * speed(67));
}

#[test]
fn a_clip_is_as_long_as_the_bars_its_notes_reach() -> Result<()> {
    let list = Playlist::read(&studio())?;
    let four = Meter::default();
    let waltz = Meter::try_from([3, 4])?;
    assert_eq!(list.clip_length("one", four)?, 3840);
    assert_eq!(list.clip_length("one", waltz)?, 2880);
    let mut p = list.patterns["one"].clone();
    let note = |tick, duration| Note {
        tick,
        duration,
        ..Default::default()
    };
    p.events.insert("c".into(), note(3600, 240));
    assert_eq!(p.length(3840), 3840);
    p.events.insert("d".into(), note(3600, 241));
    assert_eq!(p.length(3840), 7680);
    assert_eq!(p.length(2880), 5760);
    p.events.clear();
    assert_eq!(p.length(3840), 3840);
    let trimmed = Placement {
        pattern: "one".into(),
        track: "keys".into(),
        offset: 960,
        ..Default::default()
    };
    assert_eq!(trimmed.span_ticks(&p, 3840), 2880);
    assert!(list.clip_length("gone", four).is_err());
    Ok(())
}

#[test]
fn a_muted_clip_or_note_is_silent_and_stays() -> Result<()> {
    let mut score = studio();
    score["takes"]["Loop"] = json!("loop.wav");
    score["clips"] = json!({
        "bed":{"take":"Loop","span":[0,48000],"track":"loop","mute":true},
        "lead":{"take":"Loop","span":[0,48000],"track":"loop"}
    });
    score["playlist"]["placements"]["one"]["mute"] = json!(true);
    score["playlist"]["patterns"]["low"]["events"]["b"]["mute"] = json!(true);
    let live = load(&score)?;
    assert!(live.raw["notes"].get("@pattern/one/a").is_none());
    assert!(live.raw["notes"]["@pattern/two/a"].is_object());
    assert!(live.raw["notes"].get("@pattern/low/b").is_none());
    assert_eq!(live.muted_clips, BTreeSet::from(["bed".to_owned()]));
    assert_eq!(live.authored(), score);
    Ok(())
}

#[test]
fn validation_checks_every_reference() -> Result<()> {
    let score = studio();
    load(&score)?;
    let broken = |edits: Value, reason: &str| {
        let bad = apply(&score, edits.as_array().unwrap()).unwrap();
        let error = format!("{:#}", load(&bad).err().expect(reason));
        assert!(error.contains(reason), "{error}");
    };
    let one = |path: Value, value: Option<Value>| {
        let mut e = json!({ "path": path });
        if let Some(v) = value {
            e["value"] = v;
        }
        json!([e])
    };
    broken(
        one(json!(["tracks", "keys", "kind"]), Some(json!("drums"))),
        "Invalid track keys",
    );
    broken(
        one(json!(["tracks", "keys", "position"]), Some(json!(1))),
        "share position 1",
    );
    broken(
        one(json!(["tracks", "keys", "name"]), Some(json!(" "))),
        "Track keys needs a name",
    );
    broken(
        one(
            json!(["tracks", "master"]),
            Some(json!({"kind":"bus","name":"M","position":9})),
        ),
        "Choose another track ID than master",
    );
    broken(
        one(
            json!(["tracks", "keys", "instruments"]),
            Some(json!(["keys"])),
        ),
        "Invalid track keys",
    );
    broken(
        one(json!(["tracks", "keys", "locked"]), Some(json!(true))),
        "Invalid track keys",
    );
    broken(
        one(json!(["tracks", "backing"]), Some(json!({"solo":true}))),
        "Master has no solo",
    );
    broken(
        one(
            json!(["tracks", "backing"]),
            Some(json!({"output":"drums"})),
        ),
        "Master has no output",
    );
    broken(
        one(
            json!(["instruments", "kick"]),
            Some(json!({"op":"native","source":"extra.rs"})),
        ),
        "Instrument track kick needs one instrument or Sampler",
    );
    broken(
        one(json!(["instruments", "keys"]), None),
        "Instrument track keys needs one instrument or Sampler",
    );
    broken(
        one(
            json!(["instruments", "drums"]),
            Some(json!({"op":"native","source":"extra.rs"})),
        ),
        "Only an instrument track has an instrument",
    );
    broken(
        one(json!(["playlist", "samplers", "loop"]), Some(json!({}))),
        "Only an instrument track has an instrument",
    );
    broken(
        one(
            json!(["instruments", "ghost"]),
            Some(json!({"op":"native","source":"extra.rs"})),
        ),
        "Instrument ghost needs an instrument track of its own",
    );
    broken(
        one(json!(["tracks", "loop", "cut_self"]), Some(json!(1))),
        "Only an instrument track has an instrument, cut groups or swing mix",
    );
    broken(
        one(json!(["tracks", "keys", "output"]), Some(json!("sub"))),
        "outputs to sub, which isn't a bus",
    );
    broken(
        one(json!(["tracks", "drums", "output"]), Some(json!("drums"))),
        "can't output to itself",
    );
    broken(
        one(
            json!(["tracks", "keys", "sends"]),
            Some(json!({"backing":1.0})),
        ),
        "sends to backing, which isn't a bus",
    );
    broken(
        one(
            json!(["tracks", "keys", "sends"]),
            Some(json!({"drums":2.0})),
        ),
        "send level from 0",
    );
    broken(
        one(
            json!(["tracks", "keys", "pre_sends"]),
            Some(json!(["drums"])),
        ),
        "pre-fader tap on a send to drums",
    );
    let mut looped = score.clone();
    looped["tracks"]["verb"] = json!({"kind":"bus","name":"Verb","position":5,"output":"drums"});
    looped["tracks"]["drums"]["sends"] = json!({"verb":0.0});
    let error = format!("{:#}", load(&looped).err().unwrap());
    assert!(error.contains("feedback loop"), "{error}");
    broken(
        one(
            json!(["playlist", "placements", "one", "track"]),
            Some(json!("drums")),
        ),
        "Clip one needs an instrument track",
    );
    broken(
        one(
            json!(["playlist", "placements", "one", "pattern"]),
            Some(json!("gone")),
        ),
        "plays unknown notes gone",
    );
    broken(
        one(
            json!(["clips", "bed"]),
            Some(json!({"take":"Kick","span":[0,100],"track":"keys"})),
        ),
        "Audio clip bed needs an audio track",
    );
    broken(
        one(
            json!(["clips", "bed"]),
            Some(json!({"take":"Kick","span":[0,100]})),
        ),
        "Audio clip bed needs an audio track",
    );
    broken(
        one(json!(["tracks", "keys", "gain"]), Some(json!(2.0))),
        "gain from 0 to",
    );
    broken(
        one(
            json!(["playlist", "samplers", "kick", "take"]),
            Some(json!("Gone")),
        ),
        "needs a take and its length",
    );
    broken(
        one(
            json!(["playlist", "patterns", "one", "events", "a", "velocity"]),
            Some(json!(0)),
        ),
        "Invalid note a in one",
    );
    broken(
        one(json!(["playlist", "markers", " "]), Some(json!(0))),
        "Invalid marker",
    );
    Ok(())
}

#[test]
fn earlier_playlists_are_rejected_with_a_reason() {
    for old in [
        json!({"playlist":{"channels":{"kick":{"name":"Kick"}}}}),
        json!({"playlist":{"tracks":{"1":{"name":"Drums"}}}}),
        json!({"playlist":{"inserts":20}}),
        json!({"playlist":{"solo_channels":{}}}),
        json!({"playlist":{"solo_tracks":{}}}),
        json!({"playlist":{"solo_inserts":{}}}),
        json!({"playlist":{"solo_insert_owners":[]}}),
        json!({"playlist":{"filter_groups":["Drums"]}}),
        json!({"playlist":{"patterns":{"p":{"name":"P","events":{
            "n":{"channel":"kick","tick":0,"duration":240,"pitch":36,"velocity":100}}}}}}),
        json!({"playlist":{"placements":{"a":{"pattern":"p","tick":0,"track":1}}}}),
        json!({"playlist":{"patterns":{"p":{"name":"P","length_steps":16,"events":{}}}}}),
        json!({"playlist":{"samplers":{"kick":{"track":"2"}}}}),
        json!({"playlist":{},"clips":{"c":{"take":"t","span":[0,1],"lane":2}}}),
        json!({"playlist":{},"tracks":{"1":{"name":"Insert"}}}),
        json!({"playlist":{"placements":{"a":{"pattern":"p","tick":0,"lane":1}}}}),
        json!({"playlist":{"lanes":{"clip":3}}}),
        json!({"playlist":{"patterns":{"p":{"name":"P","instrument":"kit","length":1,"events":{}}}}}),
        json!({"playlist":{"patterns":{"p":{"name":"P","variation_of":"q","events":{}}}}}),
        json!({"playlist":{"samplers":{"kit":{"pads":{}}}}}),
        json!({"playlist":{"renders":{}}}),
        json!({"playlist":{"recipes":{}}}),
    ] {
        let error = Playlist::read(&old).unwrap_err().to_string();
        assert_eq!(error, EARLIER, "{old}");
    }
    assert_eq!(
        Playlist::read(&json!({"playlist":{},"tracks":{"backing":{}}})).unwrap(),
        Playlist::default()
    );
}

#[test]
fn tracks_are_added_in_place_with_their_instrument() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let (id, edits) = list.add_track_edits(
        &score,
        None,
        "Sampler",
        NewTrack::Instrument(Instrument::empty_sampler()),
        None,
        None,
    )?;
    assert_eq!(id, "sampler");
    let next = applied(&score, &edits)?;
    assert_eq!(
        next["tracks"]["sampler"],
        json!({"kind":"instrument","name":"Sampler","position":4})
    );
    assert_eq!(next["playlist"]["samplers"]["sampler"], json!({}));
    let list = Playlist::read(&next)?;
    let (lead, edits) = list.add_track_edits(
        &next,
        None,
        "Glass Keys",
        NewTrack::Instrument(Instrument::Declaration(
            json!({"op":"pact","files":{"bundle":"lead.pact"}}),
        )),
        Some(0),
        Some("drums"),
    )?;
    assert_eq!(lead, "glass-keys");
    let next = applied(&next, &edits)?;
    assert_eq!(
        order(&next),
        [
            "keys",
            "sub",
            "drums",
            "glass-keys",
            "kick",
            "loop",
            "sampler"
        ]
    );
    assert_eq!(next["tracks"]["glass-keys"]["output"], "drums");
    assert_eq!(
        (
            next["tracks"]["glass-keys"]["position"].clone(),
            next["tracks"]["kick"]["position"].clone()
        ),
        (json!(0), json!(1))
    );
    assert_eq!(
        next["instruments"]["glass-keys"],
        json!({"op":"pact","files":{"bundle":"lead.pact"}})
    );
    let list = Playlist::read(&next)?;
    assert_eq!(numbered_name(&next, "Bus"), "Bus 1");
    let (bus, edits) = list.add_track_edits(
        &next,
        None,
        &numbered_name(&next, "Bus"),
        NewTrack::Bus,
        None,
        None,
    )?;
    let next = applied(&next, &edits)?;
    assert_eq!(
        (bus.as_str(), numbered_name(&next, "Bus")),
        ("bus-1", "Bus 2".into())
    );
    let list = Playlist::read(&next)?;
    assert_eq!(list.track_id(&next, "Kick"), "kick-2");
    assert_eq!(list.track_id(&next, "Master"), "master-2");
    for (id, name, output) in [
        (Some("keys"), "Again", None),
        (Some("backing"), "Again", None),
        (None, "Lead", Some("gone")),
        (None, "Lead", Some("keys")),
        (None, " ", None),
    ] {
        assert!(
            list.add_track_edits(&next, id, name, NewTrack::Audio, None, output)
                .is_err(),
            "{id:?} {name} {output:?}"
        );
    }
    let sampled = NewTrack::Instrument(Instrument::Sampler {
        take: Some("Kick".into()),
        frames: 0,
        rate: None,
    });
    assert!(list
        .add_track_edits(&next, None, "Kick", sampled, None, None)
        .is_err());
    Ok(())
}

#[test]
fn track_fields_change_one_at_a_time_and_refuse_loops() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let change = TrackChange {
        gain: Some(0.5),
        mute: Some(true),
        pan: Some(0.),
        color: Some(Some("#112233".into())),
        ..Default::default()
    };
    assert_eq!(
        list.track_edits(&score, "keys", &change)?,
        vec![
            json!({"path":["tracks","keys","color"],"value":"#112233"}),
            json!({"path":["tracks","keys","gain"],"value":0.5}),
            json!({"path":["tracks","keys","mute"],"value":true}),
        ]
    );
    let next = applied(&score, &list.track_edits(&score, "keys", &change)?)?;
    let back = TrackChange {
        gain: Some(1.0),
        mute: Some(false),
        color: Some(None),
        ..Default::default()
    };
    let list2 = Playlist::read(&next)?;
    assert_eq!(
        applied(&next, &list2.track_edits(&next, "keys", &back)?)?,
        score
    );
    let master = list.track_edits(
        &score,
        "master",
        &TrackChange {
            gain: Some(0.7),
            ..Default::default()
        },
    )?;
    assert_eq!(
        master,
        vec![
            json!({"path":["tracks","backing"],"value":{}}),
            json!({"path":["tracks","backing","gain"],"value":0.7}),
        ]
    );
    applied(&score, &master)?;
    for refused in [
        TrackChange {
            solo: Some(true),
            ..Default::default()
        },
        TrackChange {
            output: Some("drums".into()),
            ..Default::default()
        },
    ] {
        assert!(list.track_edits(&score, "master", &refused).is_err());
    }
    let to = |out: &str| TrackChange {
        output: Some(out.into()),
        ..Default::default()
    };
    assert_eq!(
        list.track_edits(&score, "keys", &to("drums"))?,
        vec![
            json!({"path":["tracks","sub","position"],"value":0}),
            json!({"path":["tracks","drums","position"],"value":1}),
            json!({"path":["tracks","loop","position"],"value":2}),
            json!({"path":["tracks","kick","position"],"value":0}),
            json!({"path":["tracks","keys","output"],"value":"drums"}),
            json!({"path":["tracks","keys","position"],"value":1}),
            json!({"path":["playlist","order"],"value":["keys","sub","kick","loop"]}),
        ]
    );
    assert_eq!(
        list.track_edits(&score, "kick", &to("master"))?,
        vec![
            json!({"path":["tracks","drums","position"],"value":2}),
            json!({"path":["tracks","kick","output"]}),
            json!({"path":["tracks","kick","position"],"value":3}),
        ]
    );
    for (track, out, reason) in [
        ("keys", "sub", "isn't a bus"),
        ("drums", "drums", "can't output to itself"),
    ] {
        let error = list
            .track_edits(&score, track, &to(out))
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{error}");
    }
    let mut buses = score.clone();
    buses["tracks"]["verb"] = json!({"kind":"bus","name":"Verb","position":5,"output":"drums"});
    let list = Playlist::read(&buses)?;
    let error = list
        .track_edits(&buses, "drums", &to("verb"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Routing Drums to Verb would make a feedback loop"),
        "{error}"
    );
    let cut = TrackChange {
        cut_self: Some(Some(1)),
        swing_mix: Some(0.5),
        ..Default::default()
    };
    applied(&buses, &list.track_edits(&buses, "kick", &cut)?)?;
    assert!(list.track_edits(&buses, "loop", &cut).is_err());
    Ok(())
}

#[test]
fn solo_sets_exactly_the_soloed_tracks() -> Result<()> {
    let score = studio();
    let one = applied(
        &score,
        &solo_edits(&score, &BTreeSet::from(["keys".into()]))?,
    )?;
    assert_eq!(one["tracks"]["keys"]["solo"], true);
    let two = applied(
        &one,
        &solo_edits(&one, &BTreeSet::from(["kick".into(), "sub".into()]))?,
    )?;
    assert!(two["tracks"]["keys"].get("solo").is_none());
    assert_eq!(two["tracks"]["kick"]["solo"], true);
    assert_eq!(two["tracks"]["sub"]["solo"], true);
    assert_eq!(applied(&two, &solo_edits(&two, &BTreeSet::new())?)?, score);
    assert!(solo_edits(&score, &BTreeSet::from(["master".into()])).is_err());
    assert!(solo_edits(&score, &BTreeSet::from(["gone".into()])).is_err());
    Ok(())
}

#[test]
fn a_deleted_track_takes_its_clips_instrument_effects_and_routes() -> Result<()> {
    let mut score = studio();
    score["tracks"]["keys"]["output"] = json!("drums");
    score["tracks"]["sub"]["sends"] = json!({"drums":0.5});
    score["tracks"]["sub"]["pre_sends"] = json!(["drums"]);
    score["tracks"]["drums"]["effects"] = json!(["warm"]);
    score["effects"] = json!({"warm":crate::arrange::silence()});
    score["playlist"]["fx"] = json!({"warm":{"slot":2}});
    score["takes"]["Loop"] = json!("loop.wav");
    score["clips"] = json!({"bed":{"take":"Loop","span":[0,48000],"track":"loop"}});
    load(&score)?;
    let list = Playlist::read(&score)?;
    let next = applied(&score, &list.delete_track_edits(&score, "drums")?)?;
    assert_eq!(order(&next), ["sub", "keys", "kick", "loop"]);
    assert_eq!(next["tracks"]["loop"]["position"], 3);
    for track in ["keys", "kick"] {
        assert!(next["tracks"][track].get("output").is_none());
    }
    assert!(next["tracks"]["sub"].get("sends").is_none());
    assert!(next["tracks"]["sub"].get("pre_sends").is_none());
    assert!(next["effects"].get("warm").is_none());
    assert!(next["playlist"].get("fx").is_none());
    let next = applied(&score, &list.delete_track_edits(&score, "keys")?)?;
    let after = Playlist::read(&next)?;
    assert!(after.placements.keys().all(|k| k == "low" || k == "hit"));
    assert!(!after.patterns.contains_key("one"));
    assert!(next["instruments"].get("keys").is_none());
    let next = applied(&score, &list.delete_track_edits(&score, "kick")?)?;
    assert!(Playlist::read(&next)?.samplers.is_empty());
    assert_eq!(next["takes"]["Kick"], "kick.wav");
    let next = applied(&score, &list.delete_track_edits(&score, "loop")?)?;
    assert!(next["clips"].get("bed").is_none());
    assert!(list.delete_track_edits(&score, "master").is_err());
    Ok(())
}

#[test]
fn a_cloned_track_copies_its_instrument_effects_and_clips_independently() -> Result<()> {
    let mut score = studio();
    score["tracks"]["keys"]["effects"] = json!(["warm"]);
    score["tracks"]["keys"]["gain"] = json!(0.5);
    score["tracks"]["keys"]["sends"] = json!({"drums":0.25});
    score["effects"] = json!({"warm":crate::arrange::silence()});
    score["playlist"]["fx"] = json!({"warm":{"slot":3,"mix":0.5}});
    load(&score)?;
    let list = Playlist::read(&score)?;
    let (copy, edits) = list.clone_track_edits(&score, "keys", None, None)?;
    assert_eq!(copy, "keys-2");
    let next = applied(&score, &edits)?;
    assert_eq!(
        order(&next),
        ["keys", "keys-2", "sub", "drums", "kick", "loop"]
    );
    let row = &next["tracks"]["keys-2"];
    assert_eq!(row["name"], "Keys #2");
    assert_eq!(
        (row["gain"].clone(), row["sends"].clone()),
        (json!(0.5), json!({"drums":0.25}))
    );
    assert_eq!(row["effects"], json!(["warm-2"]));
    assert_eq!(
        next["playlist"]["fx"]["warm-2"],
        json!({"slot":3,"mix":0.5})
    );
    assert_eq!(next["instruments"]["keys-2"], next["instruments"]["keys"]);
    let after = Playlist::read(&next)?;
    for clip in ["keys-2.1", "keys-2.2"] {
        assert_eq!(after.placements[clip].track, "keys-2");
        assert_eq!(after.placements[clip].pattern, clip);
        assert!(!after.linked(clip));
    }
    assert_eq!(after.placements["keys-2.2"].tick, 3840);
    assert!(after.linked("one"));
    Ok(())
}

#[test]
fn moving_a_track_keeps_positions_without_gaps() -> Result<()> {
    let mut score = studio();
    for (track, at) in [("kick", 0), ("drums", 2), ("loop", 3)] {
        score["tracks"][track]["position"] = json!(at);
    }
    let next = applied(&score, &move_track_edits(&score, "loop", 0)?)?;
    assert_eq!(order(&next), ["loop", "keys", "sub", "drums", "kick"]);
    let next = applied(&next, &move_track_edits(&next, "loop", 99)?)?;
    assert_eq!(next, score);
    assert!(move_track_edits(&score, "gone", 0).is_err());
    Ok(())
}

#[test]
fn grouping_makes_a_bus_where_the_first_track_was() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let (bus, edits) =
        list.group_tracks_edits(&score, &["kick".into(), "sub".into()], None, None)?;
    assert_eq!(bus, "insert");
    let next = applied(&score, &edits)?;
    assert_eq!(
        order(&next),
        ["keys", "insert", "sub", "kick", "drums", "loop"]
    );
    assert_eq!(next["tracks"][&bus]["kind"], "bus");
    assert_eq!(next["tracks"][&bus]["name"], "Insert");
    assert!(next["tracks"][&bus].get("output").is_none());
    assert!(next["tracks"][&bus].get("insert").is_none());
    for t in ["sub", "kick"] {
        assert_eq!(next["tracks"][t]["output"], bus);
    }
    let (bus, edits) =
        list.group_tracks_edits(&score, &["kick".into()], Some("kit"), Some("Kit"))?;
    let next = applied(&score, &edits)?;
    assert_eq!(next["tracks"][&bus]["output"], "drums");
    assert_eq!(next["tracks"]["kit"]["name"], "Kit");
    let (bus, edits) =
        list.group_tracks_edits(&score, &["kick".into(), "drums".into()], None, None)?;
    let next = applied(&score, &edits)?;
    assert!(next["tracks"][&bus].get("output").is_none());
    assert_eq!(next["tracks"]["drums"]["output"], json!(bus));
    assert_eq!(next["tracks"]["kick"]["output"], json!(bus));
    assert_eq!(
        order(&next),
        ["keys", "sub", bus.as_str(), "drums", "kick", "loop"]
    );
    assert!(list.group_tracks_edits(&score, &[], None, None).is_err());
    assert!(list
        .group_tracks_edits(&score, &["backing".into()], None, None)
        .is_err());
    Ok(())
}

fn disconnect(score: &Value, track: &str, to: &str) -> Result<Vec<Value>> {
    Ok(connect_edits(
        score,
        track,
        &ConnectionChange {
            to: Some(to.into()),
            remove: true,
            ..Default::default()
        },
    )?
    .1)
}

#[test]
fn moving_a_legacy_connection_keeps_its_automation_row_and_its_level() -> Result<()> {
    let mut song = nested();
    song["tracks"]["keys"]["pre_sends"] = json!(["verb"]);
    song["playlist"]["automation"]["keys"] = json!({
        "send:verb":{"points":[[0,0.5],[960,0.8]]}, "pan":{"points":[[0,0.3]]}
    });
    let list = Playlist::read(&song)?;
    assert_eq!(list.stored_parameter("keys", "output:verb"), "send:verb");
    let original = clip_rows(&song)?;
    let (_, edits) = connect_edits(
        &song,
        "keys",
        &ConnectionChange {
            from: Some("verb".into()),
            to: Some("drums".into()),
            ..Default::default()
        },
    )?;
    let moved = applied(&song, &edits)?;
    let row = &moved["tracks"]["keys"];
    assert_eq!(row["outputs"], json!({"backing":1.,"drums":0.5}));
    assert_eq!(row["pre_outputs"], json!(["drums"]));
    assert!(row.get("sends").is_none());
    assert_eq!(
        moved["playlist"]["automation"]["keys"]["output:drums"],
        song["playlist"]["automation"]["keys"]["send:verb"]
    );
    assert_eq!(
        clip_rows(&moved)?,
        original
            .iter()
            .map(|r| r.replace("send:verb", "output:drums"))
            .collect::<Vec<_>>()
    );
    assert_eq!(undone(&moved, &song)?, song);
    let mut conflict = song;
    conflict["playlist"]["automation"]["keys"]["output:verb"] = json!({"points":[[0,0.1]]});
    assert!(load(&conflict).is_err());
    Ok(())
}

#[test]
fn connections_are_equal_adjustable_and_refuse_loops() -> Result<()> {
    let mut score = studio();
    score["tracks"]["verb"] = json!({"kind":"bus","name":"Verb","position":5});
    let change = |score: &Value, track: &str, to: &str, gain: Option<f64>, pre: Option<bool>| {
        let (_, edits) = connect_edits(
            score,
            track,
            &ConnectionChange {
                to: Some(to.into()),
                gain,
                pre,
                ..Default::default()
            },
        )?;
        applied(score, &edits)
    };
    let next = change(&score, "keys", "verb", None, None)?;
    assert_eq!(
        next["tracks"]["keys"]["outputs"],
        json!({"backing":1.0,"verb":1.0})
    );
    let pre = change(&next, "keys", "verb", Some(0.5), Some(true))?;
    assert_eq!(
        pre["tracks"]["keys"]["outputs"],
        json!({"backing":1.0,"verb":0.5})
    );
    assert_eq!(pre["tracks"]["keys"]["pre_outputs"], json!(["verb"]));
    let post = change(&pre, "keys", "verb", None, Some(false))?;
    assert!(post["tracks"]["keys"].get("pre_outputs").is_none());
    let wet = applied(&pre, &disconnect(&pre, "keys", "master")?)?;
    assert_eq!(wet["tracks"]["keys"]["outputs"], json!({"verb":0.5}));
    let gone = applied(&wet, &disconnect(&wet, "keys", "verb")?)?;
    assert_eq!(gone["tracks"]["keys"]["outputs"], json!({}));
    assert!(disconnect(&score, "keys", "verb")?.is_empty());
    let mut fed = score.clone();
    fed["tracks"]["verb"]["output"] = json!("drums");
    for (track, to, reason) in [
        ("keys", "sub", "isn't a bus"),
        ("master", "verb", "Master has no outgoing"),
        ("verb", "verb", "can't connect to itself"),
        ("drums", "verb", "feedback loop"),
    ] {
        let err = change(&fed, track, to, Some(0.), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains(reason), "{err}");
    }
    assert!(change(&score, "keys", "verb", Some(2.), None).is_err());
    Ok(())
}

#[test]
fn eq_changes_by_band_or_all_at_once() -> Result<()> {
    let score = studio();
    let band = EqChange {
        band: Some(0),
        db: Some(6.),
        ..Default::default()
    };
    let next = applied(&score, &track_eq_edits(&score, "keys", &band)?)?;
    assert_eq!(next["tracks"]["keys"]["eq"][0]["db"].as_f64(), Some(6.));
    let reset = EqChange {
        reset: true,
        ..Default::default()
    };
    assert_eq!(
        applied(&next, &track_eq_edits(&next, "keys", &reset)?)?,
        score
    );
    let master = applied(&score, &track_eq_edits(&score, "master", &band)?)?;
    assert_eq!(
        master["tracks"]["backing"]["eq"][0]["db"].as_f64(),
        Some(6.)
    );
    let loud = EqChange {
        band: Some(1),
        db: Some(30.),
        ..Default::default()
    };
    assert!(track_eq_edits(&score, "keys", &loud).is_err());
    Ok(())
}

#[test]
fn an_instrument_is_replaced_and_its_clips_mixer_and_effects_stay() -> Result<()> {
    let mut score = studio();
    score["tracks"]["keys"]["gain"] = json!(0.5);
    score["playlist"]["panels"] = json!({"keys":{"name":"Keys","pins":["wave"]}});
    load(&score)?;
    let list = Playlist::read(&score)?;
    let next = applied(
        &score,
        &list.instrument_edits(&score, "keys", Instrument::empty_sampler())?,
    )?;
    assert!(next["instruments"].get("keys").is_none());
    assert!(next["playlist"]["panels"].get("keys").is_none());
    assert_eq!(next["playlist"]["samplers"]["keys"], json!({}));
    assert_eq!(next["tracks"]["keys"]["gain"], 0.5);
    assert_eq!(Playlist::read(&next)?.placements["one"].track, "keys");
    let list = Playlist::read(&next)?;
    let voice = json!({"op":"pact","files":{"bundle":"voice.pact"}});
    let back = applied(
        &next,
        &list.instrument_edits(&next, "kick", Instrument::Declaration(voice.clone()))?,
    )?;
    assert_eq!(back["instruments"]["kick"], voice);
    assert!(back["playlist"]["samplers"].get("kick").is_none());
    assert!(list
        .instrument_edits(&next, "keys", Instrument::empty_sampler())?
        .is_empty());
    for track in ["drums", "loop"] {
        let error = list
            .instrument_edits(&next, track, Instrument::empty_sampler())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Instruments go on instrument tracks"),
            "{error}"
        );
    }
    let mut loaded = next.clone();
    loaded["takes"]["Snare"] = json!("snare.wav");
    let loaded = applied(&loaded, &list.sample_edits("keys", "Snare", 9600, None)?)?;
    assert_eq!(
        loaded["playlist"]["samplers"]["keys"],
        json!({"take":"Snare","frames":9600})
    );
    assert!(list.sample_edits("sub", "Snare", 9600, None).is_err());
    Ok(())
}

#[test]
fn clips_are_added_duplicated_linked_and_unlinked() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let (id, edits) = list.add_clip_edits(&score, None, "sub", 7680, None, None)?;
    assert_eq!(id, "sub.1");
    let next = applied(&score, &edits)?;
    let after = Playlist::read(&next)?;
    assert_eq!(after.placements["sub.1"].pattern, "sub.1");
    assert_eq!(after.patterns["sub.1"].name, "Sub");
    assert_eq!(after.clip_length("sub.1", Meter::default())?, 3840);
    for track in ["drums", "loop", "gone"] {
        assert!(list
            .add_clip_edits(&score, None, track, 0, None, None)
            .is_err());
    }
    let (copy, edits) = list.duplicate_clip_edits(&score, "low", None, None, None, false, BAR)?;
    let next = applied(&score, &edits)?;
    let after = Playlist::read(&next)?;
    assert_eq!(after.placements[&copy].tick, 3840);
    assert!(!after.linked(&copy) && !after.linked("low"));
    let note = Note {
        tick: 960,
        pitch: 40,
        ..Default::default()
    };
    let added = applied(
        &next,
        &after.note_edits(&copy, &BTreeMap::from([("c".into(), note.clone())]), &[])?,
    )?;
    let live = load(&added)?;
    assert!(live.raw["notes"][format!("@pattern/{copy}/c")].is_object());
    assert!(live.raw["notes"].get("@pattern/low/c").is_none());
    let (linked, edits) =
        list.duplicate_clip_edits(&score, "low", Some("echo"), Some(7680), None, true, BAR)?;
    let next = applied(&score, &edits)?;
    let after = Playlist::read(&next)?;
    assert!(after.linked(&linked) && after.linked("low"));
    let added = applied(
        &next,
        &after.note_edits(&linked, &BTreeMap::from([("c".into(), note)]), &[])?,
    )?;
    let live = load(&added)?;
    assert!(live.raw["notes"]["@pattern/echo/c"].is_object());
    assert!(live.raw["notes"]["@pattern/low/c"].is_object());
    let renamed = applied(
        &added,
        &Playlist::read(&added)?.clip_edits("echo", Some("Line"), None)?,
    )?;
    assert_eq!(renamed["playlist"]["patterns"]["low"]["name"], "Line");
    let list = Playlist::read(&added)?;
    let (own, edits) = list.unlink_clip_edits("echo", None)?;
    assert_eq!(own, "echo");
    let unlinked = applied(&added, &edits)?;
    let after = Playlist::read(&unlinked)?;
    assert!(!after.linked("echo") && !after.linked("low"));
    assert_eq!(after.patterns["echo"].events, after.patterns["low"].events);
    let (own, _) = Playlist::read(&score)?.unlink_clip_edits("one", None)?;
    assert_eq!(own, "one-2");
    let error = after
        .unlink_clip_edits("echo", None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("isn't linked"), "{error}");
    assert!(list
        .duplicate_clip_edits(&score, "low", None, None, Some("drums"), true, BAR)
        .is_err());
    Ok(())
}

#[test]
fn clips_move_slice_merge_and_leave_their_patterns_in_the_picker() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    assert_eq!(
        list.move_clip_edits(&score, "low", Some(3840), Some("keys"))?,
        vec![json!({"path":["playlist","placements","low"],
            "value":{"pattern":"low","tick":3840,"track":"keys"}})]
    );
    assert!(list
        .move_clip_edits(&score, "low", Some(0), None)?
        .is_empty());
    assert!(list
        .move_clip_edits(&score, "low", None, Some("drums"))
        .is_err());
    let next = applied(&score, &list.delete_clip_edits("two")?)?;
    assert!(Playlist::read(&next)?.patterns.contains_key("one"));
    let next = applied(&next, &Playlist::read(&next)?.delete_clip_edits("one")?)?;
    let saved = Playlist::read(&next)?;
    assert_eq!(saved.patterns["one"].track, "keys");
    assert_eq!(saved.patterns["one"].events, list.patterns["one"].events);
    let (right, edits) = list.slice_clip_edits("low", BAR, 960, None)?;
    let sliced = applied(&score, &edits)?;
    let after = Playlist::read(&sliced)?;
    assert_eq!(after.placements["low"].length, Some(960));
    assert_eq!(
        (
            after.placements[&right].tick,
            after.placements[&right].offset
        ),
        (960, 960)
    );
    assert_eq!(after.placements[&right].pattern, right);
    assert!(!after.linked("low") && !after.linked(&right));
    let (merged, edits) = after.merge_clips_edits(&["low".into(), right.clone()], BAR, None)?;
    let joined = applied(&sliced, &edits)?;
    let after = Playlist::read(&joined)?;
    assert_eq!(after.placements.len(), 4);
    assert_eq!(after.placements[&merged].track, "sub");
    for id in ["low", right.as_str()] {
        assert_eq!(after.patterns[id].track, "sub");
        assert_eq!(after.patterns[id].events, list.patterns["low"].events);
    }
    assert_eq!(after.patterns[&merged].events.len(), 1);
    assert_eq!(after.patterns[&merged].name, "Low");
    let (both, edits) = list.merge_clips_edits(&["low".into(), "hit".into()], BAR, None)?;
    let combined = applied(&score, &edits)?;
    let mixed = Playlist::read(&combined)?;
    assert_eq!(mixed.placements[&both].track, "kick");
    assert_eq!(
        mixed.patterns[&both].events["n0"],
        list.patterns["hit"].events["k"]
    );
    assert_eq!(
        mixed.patterns[&both].parts["sub"]["n0"],
        list.patterns["low"].events["b"]
    );
    let muted = applied(&score, &list.mute_clip_edits("low", true)?)?;
    assert!(Playlist::read(&muted)?.placements["low"].mute);
    let slipped = applied(&score, &list.slip_clip_edits("low", BAR, 240)?)?;
    let after = Playlist::read(&slipped)?;
    assert_eq!(
        (
            after.placements["low"].offset,
            after.placements["low"].length
        ),
        (240, Some(3840))
    );
    let grouped = applied(
        &score,
        &list.group_clips_edits(&score, &["low".into(), "hit".into()], &[], Some("g"))?,
    )?;
    assert_eq!(
        Playlist::read(&grouped)?.placements["hit"].group.as_deref(),
        Some("g")
    );
    Ok(())
}

#[test]
fn cut_groups_and_swing_follow_the_instrument_track() -> Result<()> {
    let mut score = studio();
    score["tracks"]["sub"]["cut_self"] = json!(1);
    score["tracks"]["sub"]["cut_by"] = json!(1);
    score["playlist"]["patterns"]["low"]["events"]["b"]["duration"] = json!(960);
    score["playlist"]["patterns"]["low"]["events"]["c"] =
        json!({"tick":720,"duration":240,"pitch":40,"velocity":90});
    let live = load(&score)?;
    assert_eq!(
        live.raw["notes"]["@pattern/low/b"]["span"],
        json!([12000, 18000])
    );
    assert_eq!(
        live.raw["notes"]["@pattern/one/a"]["span"],
        json!([0, 6000])
    );
    score["playlist"]["swing"] = json!(0.5);
    score["playlist"]["patterns"]["one"]["events"]["s"] =
        json!({"tick":240,"duration":240,"pitch":64,"velocity":90});
    let live = load(&score)?;
    assert_eq!(live.raw["notes"]["@pattern/one/s"]["span"][0], json!(8000));
    assert_eq!(
        live.raw["notes"]["@pattern/low/b"]["span"],
        json!([12000, 20000])
    );
    score["tracks"]["keys"]["swing_mix"] = json!(0.0);
    let live = load(&score)?;
    assert_eq!(live.raw["notes"]["@pattern/one/s"]["span"][0], json!(6000));
    assert_eq!(swing_tick(240, 0.5, 0.5), 280);
    score["playlist"]["automation"] = json!({"keys":{"swing_mix":{"points":[[0,0],[480,1]]}}});
    let live = load(&score)?;
    assert_eq!(live.raw["notes"]["@pattern/one/s"]["span"][0], json!(7000));
    Ok(())
}

#[test]
fn effects_fill_fixed_slots_on_tracks_and_master() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let spec = crate::arrange::silence();
    let (slot, edits) = list.place_effect_edits(&score, "drums", "fx1", spec.clone(), Some(4))?;
    assert_eq!(slot, 4);
    let next = applied(&score, &edits)?;
    let after = Playlist::read(&next)?;
    let slots = resolve_slots(&next, &after.bypassed, &after.fx, "drums");
    assert!(slots[0].is_none() && slots[4].as_ref().unwrap().0 == "fx1");
    let next = applied(
        &next,
        &after.replace_effect_edits(&next, "drums", 4, "fx2", spec.clone())?,
    )?;
    assert!(next["effects"].get("fx1").is_none() && next["effects"].get("fx2").is_some());
    let after = Playlist::read(&next)?;
    let next = applied(&next, &after.move_effect_slot_edits(&next, "drums", 4, 24)?)?;
    let after = Playlist::read(&next)?;
    assert_eq!(after.fx["fx2"].slot, 24);
    let next = applied(&next, &after.effect_mix_edits(&next, "fx2", 0.25)?)?;
    let after = Playlist::read(&next)?;
    assert_eq!((after.fx["fx2"].slot, after.fx["fx2"].mix), (24, 0.25));
    assert!(after.effect_mix_edits(&next, "fx2", 0.25)?.is_empty());
    let parked = applied(
        &next,
        &after.toggle_effect_slot_edits(&next, "drums", 24, Some(false))?,
    )?;
    assert_eq!(parked["tracks"]["drums"]["effects"], json!([]));
    let next = applied(&next, &after.remove_effect_slot_edits(&next, "drums", 24)?)?;
    assert!(next["effects"].get("fx2").is_none());
    assert!(next["playlist"].get("fx").is_none());
    let (_, edits) = list.place_effect_edits(&score, "master", "warm", spec.clone(), None)?;
    let master = applied(&score, &edits)?;
    assert_eq!(master["tracks"]["backing"]["effects"], json!(["warm"]));
    assert!(list
        .place_effect_edits(&score, "gone", "warm", spec, None)
        .is_err());
    Ok(())
}

#[test]
fn a_bypassed_effect_returns_to_its_slot_on_master_too() -> Result<()> {
    let mut score = studio();
    score["tracks"]["backing"] = json!({"effects":["warm"]});
    score["effects"] = json!({"warm":crate::arrange::silence()});
    let list = Playlist::read(&score)?;
    let parked = list.route_effect("master", &["warm".into()], "warm", false)?;
    assert_eq!(
        parked,
        vec![
            json!({"path":["tracks","backing","effects"],"value":[]}),
            json!({"path":["playlist","bypassed"],"value":{"warm":["backing",0]}}),
        ]
    );
    let next = applied(&score, &parked)?;
    let list = Playlist::read(&next)?;
    let back = applied(&next, &list.route_effect("master", &[], "warm", true)?)?;
    assert_eq!(back, score);
    Ok(())
}

#[test]
fn validation_rejects_invalid_bypassed_effects_slot_overflow_and_non_instrument_swing_mix(
) -> Result<()> {
    let score = studio();
    let mut bad_fx = score.clone();
    bad_fx["playlist"]["bypassed"] = json!({"ghost": ["keys", 0]});
    assert!(
        load(&bad_fx).is_err(),
        "bypassed referencing missing effect must fail"
    );
    let mut bad_track = score.clone();
    bad_track["effects"] = json!({"warm": crate::arrange::silence()});
    bad_track["playlist"]["bypassed"] = json!({"warm": ["missing", 0]});
    assert!(
        load(&bad_track).is_err(),
        "bypassed referencing missing track must fail"
    );
    let mut both = score.clone();
    both["effects"] = json!({"warm": crate::arrange::silence()});
    both["tracks"]["keys"]["effects"] = json!(["warm"]);
    both["playlist"]["bypassed"] = json!({"warm": ["keys", 0]});
    assert!(
        load(&both).is_err(),
        "effect active and bypassed at once must fail"
    );
    let mut full = score.clone();
    let mut effects = serde_json::Map::new();
    let mut active = Vec::new();
    for i in 0..=FX_SLOTS {
        let id = format!("fx{i}");
        effects.insert(id.clone(), crate::arrange::silence());
        active.push(id);
    }
    full["effects"] = Value::Object(effects);
    full["tracks"]["keys"]["effects"] = json!(active);
    assert!(
        load(&full).is_err(),
        "more than {FX_SLOTS} effects on one track must fail"
    );
    for track in ["drums", "loop"] {
        let mut non_inst = score.clone();
        non_inst["tracks"][track]["swing_mix"] = json!(1.0);
        assert!(
            load(&non_inst).is_err(),
            "swing_mix on non-instrument track {track} must fail"
        );
    }
    Ok(())
}

#[test]
fn effect_slot_builders_refuse_unknown_tracks() -> Result<()> {
    let score = studio();
    let list = Playlist::read(&score)?;
    let err = list
        .move_effect_slot_edits(&score, "gone", 0, 0)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown track"), "{err}");
    let err = list
        .move_effect_slot_edits(&score, "gone", 0, 1)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown track"), "{err}");
    let err = list
        .remove_effect_slot_edits(&score, "gone", 0)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown track"), "{err}");
    let err = list
        .toggle_effect_slot_edits(&score, "gone", 0, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown track"), "{err}");
    Ok(())
}

#[test]
fn long_valid_ids_can_be_unlinked_and_cloned() -> Result<()> {
    let score = studio();
    let long_id = "x".repeat(95);
    assert!(valid_id(&long_id));
    let list = Playlist::read(&score)?;
    let (_, add) = list.add_clip_edits(&score, Some(&long_id), "keys", 7680, None, None)?;
    let with_clip = applied(&score, &add)?;
    let list = Playlist::read(&with_clip)?;
    let (_, dup) = list.duplicate_clip_edits(
        &with_clip,
        &long_id,
        Some("linked-copy"),
        None,
        None,
        true,
        BAR,
    )?;
    let with_linked = applied(&with_clip, &dup)?;
    let list = Playlist::read(&with_linked)?;
    let (own, edits) = list.unlink_clip_edits(&long_id, None)?;
    assert!(
        valid_id(&own),
        "generated pattern id too long: {}",
        own.len()
    );
    applied(&with_linked, &edits)?;
    let long_fx = "f".repeat(95);
    let long_audio = "a".repeat(95);
    let mut rich = score.clone();
    rich["effects"] = json!({&long_fx: crate::arrange::silence()});
    rich["tracks"]["loop"]["effects"] = json!([&long_fx]);
    rich["clips"] = json!({&long_audio: {"take":"Kick","span":[0,1000],"track":"loop"}});
    let list = Playlist::read(&rich)?;
    let (copy, edits) = list.clone_track_edits(&rich, "loop", None, None)?;
    let cloned = applied(&rich, &edits)?;
    let new_fx = cloned["tracks"][&copy]["effects"][0].as_str().unwrap();
    assert!(valid_id(new_fx), "cloned fx id too long: {}", new_fx.len());
    let new_audio = cloned["clips"]
        .as_object()
        .unwrap()
        .keys()
        .find(|k| k.as_str() != long_audio.as_str())
        .unwrap();
    assert!(
        valid_id(new_audio),
        "cloned audio clip id too long: {}",
        new_audio.len()
    );
    Ok(())
}

#[test]
fn slicing_an_auto_sized_clip_keeps_both_parts_lengths_when_notes_change() -> Result<()> {
    let mut score = studio();
    score["playlist"]["patterns"]["one"]["events"]["b2"] =
        json!({"tick": 4800, "duration": 240, "pitch": 67, "velocity": 90});
    let four = Meter::default();
    let list = Playlist::read(&score)?;
    assert_eq!(list.placements["one"].length, None);
    assert_eq!(list.clip_length("one", four)?, 7680);
    assert!(list.linked("one"));

    let (right, edits) = list.slice_clip_edits("one", BAR, 3840, None)?;
    let sliced = applied(&score, &edits)?;
    let after = Playlist::read(&sliced)?;
    assert_eq!(after.placements["one"].length, Some(3840));
    assert!(after.linked("one"));
    assert_eq!(after.placements[&right].tick, 3840);
    assert_eq!(after.placements[&right].offset, 3840);
    assert_eq!(after.placements[&right].length, Some(3840));
    assert!(!after.linked(&right));
    assert_eq!(after.clip_length("one", four)?, 3840);
    assert_eq!(after.clip_length(&right, four)?, 3840);

    let cleared_right = applied(
        &sliced,
        &after.note_edits(&right, &BTreeMap::new(), &["a".into(), "b2".into()])?,
    )?;
    let after_right = Playlist::read(&cleared_right)?;
    assert_eq!(after_right.clip_length(&right, four)?, 3840);

    let cleared_left = applied(
        &cleared_right,
        &after_right.note_edits("one", &BTreeMap::new(), &["a".into(), "b2".into()])?,
    )?;
    let after_left = Playlist::read(&cleared_left)?;
    assert_eq!(after_left.clip_length("one", four)?, 3840);
    Ok(())
}

fn nested() -> Value {
    json!({
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0,"sends":{"verb":0.5}},
            "drums":{"kind":"bus","name":"Drums","position":1},
            "kick":{"kind":"instrument","name":"Kick","position":0,"output":"drums"},
            "snares":{"kind":"bus","name":"Snares","position":1,"output":"drums"},
            "snare":{"kind":"instrument","name":"Snare","position":0,"output":"snares"},
            "pad":{"kind":"instrument","name":"Pad","position":2},
            "verb":{"kind":"bus","name":"Verb","position":3}
        },
        "playlist":{
            "samplers":{"keys":{},"kick":{},"snare":{},"pad":{}},
            "patterns":{},
            "placements":{},
            "markers":{}
        }
    })
}

fn places(score: &Value) -> Vec<String> {
    order(score)
        .into_iter()
        .map(|id| {
            let row = &score["tracks"][&id];
            let parent = row["output"]
                .as_str()
                .map(|bus| format!("{bus}/"))
                .unwrap_or_default();
            format!("{parent}{id}:{}", row["position"])
        })
        .collect()
}

fn to(output: &str) -> TrackChange {
    TrackChange {
        output: Some(output.into()),
        ..Default::default()
    }
}

fn clip_rows(score: &Value) -> Result<Vec<String>> {
    Ok(Playlist::read(score)?.playlist_order(&track_tree(score)?))
}

#[test]
fn clip_rows_are_reversible_and_independent_of_sources() -> Result<()> {
    let mut song = studio();
    song["clips"]["bed"] = json!({"take":"Kick","span":[0,12000],"track":"loop"});
    let mut live = load(&song)?;
    let edits = [
        json!({"path":["playlist","placements","one","row"],"value":500}),
        json!({"path":["clips","bed","row"],"value":500}),
    ];
    let mut keys = Default::default();
    let inverse = live.replay(&edits, &mut keys)?;
    assert!(keys.is_empty());
    let moved = live.authored();
    assert_eq!(moved, apply(&song, &edits)?);
    assert_eq!(load(&moved)?.authored(), moved);
    live.validate("clips", "bed")?;
    assert_eq!(clip_rows(&moved)?, clip_rows(&song)?);
    let list = Playlist::read(&moved)?;
    assert_eq!(list.placements["one"].row, Some(500));
    assert_eq!(list.placements["two"].row, None);
    for path in edits.map(|e| e["path"].clone()) {
        for value in [json!(0), json!(501), json!(1.1), json!(null)] {
            let bad = [json!({"path":path,"value":value})];
            assert!(live.replay(&bad, &mut keys).is_err());
            assert_eq!(live.authored(), moved);
            assert!(load(&apply(&song, &bad)?).is_err());
        }
    }
    live.replay(&inverse, &mut keys)?;
    assert_eq!(live.authored(), song);
    Ok(())
}

#[test]
fn explicit_clip_rows_follow_copies_slices_and_the_first_merged_clip() -> Result<()> {
    let mut song = studio();
    song["playlist"]["placements"]["low"]["row"] = json!(5);
    let list = Playlist::read(&song)?;
    for linked in [true, false] {
        let (id, duplicate) =
            list.duplicate_clip_edits(&song, "low", None, None, None, linked, BAR)?;
        let copy = Playlist::read(&applied(&song, &duplicate)?)?;
        assert_eq!(copy.placements[&id].row, Some(5));
        assert_eq!(copy.linked(&id), linked);
    }
    let (right, edits) = list.slice_clip_edits("low", BAR, 960, None)?;
    let mut sliced = applied(&song, &edits)?;
    assert_eq!(Playlist::read(&sliced)?.placements[&right].row, Some(5));
    sliced["playlist"]["placements"][&right]["row"] = json!(9);
    let (id, merged) =
        Playlist::read(&sliced)?.merge_clips_edits(&[right, "low".into()], BAR, None)?;
    assert_eq!(
        Playlist::read(&applied(&sliced, &merged)?)?.placements[&id].row,
        Some(5)
    );
    Ok(())
}

#[test]
fn rack_moves_pin_only_affected_implicit_clip_rows_and_undo_together() -> Result<()> {
    let mut song = studio();
    song["playlist"]["placements"]["hit"]["row"] = json!(415);
    song["clips"]["bed"] = json!({"take":"Kick","span":[0,12000],"track":"loop"});
    song["clips"]["echo"] = json!({"take":"Kick","span":[0,12000],"track":"loop","row":89});
    let mut live = load(&song)?;
    let edits = Playlist::read(&song)?.move_playlist_track_edits(&song, "sub", 3)?;
    assert_eq!(edits.len(), 3);
    assert!(edits.iter().all(crate::score::visual));
    let mut keys = Default::default();
    let inverse = live.replay(&edits, &mut keys)?;
    assert!(keys.is_empty());
    let moved = live.authored();
    assert_eq!(clip_rows(&moved)?, ["keys", "kick", "loop", "sub"]);
    let list = Playlist::read(&moved)?;
    assert_eq!(list.placements["one"].row, None);
    assert_eq!(list.placements["two"].row, None);
    assert_eq!(list.placements["low"].row, Some(2));
    assert_eq!(list.placements["hit"].row, Some(415));
    assert_eq!(moved["clips"]["bed"]["row"], 4);
    assert_eq!(moved["clips"]["echo"]["row"], 89);
    assert_eq!(list.move_playlist_track_edits(&moved, "sub", 1)?.len(), 1);
    live.replay(&inverse, &mut keys)?;
    assert_eq!(live.authored(), song);
    Ok(())
}

#[test]
fn inserting_or_removing_a_channel_keeps_surviving_clips_in_place() -> Result<()> {
    let song = studio();
    let list = Playlist::read(&song)?;
    let lane: Lane = serde_json::from_value(json!({"points":[[0,0.5]]}))?;
    let insert = list.automation_edits(&song, "keys", "gain", Some(&lane))?;
    let added = applied(&song, &insert)?;
    let next = Playlist::read(&added)?;
    assert_eq!(next.placements["low"].row, Some(2));
    assert_eq!(next.placements["hit"].row, Some(3));
    assert_eq!(next.placements["one"].row, None);
    assert_eq!(next.automation["keys"]["gain"], lane);
    assert_eq!(applied(&added, &crate::difference(&added, &song))?, song);

    let mut legacy = song.clone();
    legacy["playlist"]["automation"]["keys"]["gain"] = json!(lane);
    let remove = Playlist::read(&legacy)?.automation_edits(&legacy, "keys", "gain", None)?;
    let next = Playlist::read(&applied(&legacy, &remove)?)?;
    assert_eq!(next.placements["low"].row, Some(3));
    assert_eq!(next.placements["hit"].row, Some(4));

    let (_, clone) = list.clone_track_edits(&song, "keys", None, None)?;
    let copy = Playlist::read(&applied(&song, &clone)?)?;
    assert_eq!(copy.placements["low"].row, Some(2));
    let deleted = Playlist::read(&applied(&song, &list.delete_track_edits(&song, "keys")?)?)?;
    assert_eq!(deleted.placements["low"].row, Some(2));
    assert_eq!(deleted.placements["hit"].row, Some(3));
    Ok(())
}

#[test]
fn rack_moves_take_only_instruments_and_ignore_mixer_folds() -> Result<()> {
    let mut score = nested();
    score["tracks"]["drums"]["folded"] = json!(true);
    score["tracks"]["vox"] = json!({"kind":"audio","name":"Vox","position":4});
    score["playlist"]["automation"]["drums"]["gain"] = json!({"points":[[0,0.5]]});
    let list = Playlist::read(&score)?;
    assert_eq!(
        clip_rows(&score)?,
        ["keys", "kick", "snare", "pad", "vox", "drums/gain"]
    );
    for id in [
        "drums",
        "verb",
        "backing",
        "master",
        "missing",
        "vox",
        "drums/gain",
    ] {
        assert!(list.move_playlist_track_edits(&score, id, 0).is_err());
    }
    assert!(list
        .move_playlist_track_edits(&score, "kick", 1)?
        .is_empty());
    let edits = list.move_playlist_track_edits(&score, "pad", 4)?;
    assert_eq!(edits.len(), 1);
    assert!(crate::score::visual(&edits[0]));
    let next = applied(&score, &edits)?;
    assert_eq!(
        clip_rows(&next)?,
        ["keys", "kick", "snare", "vox", "pad", "drums/gain"]
    );
    assert_eq!(next["tracks"], score["tracks"]);
    assert_eq!(
        next["playlist"]["automation"],
        score["playlist"]["automation"]
    );
    let list = Playlist::read(&next)?;
    let edits = list.move_playlist_track_edits(&next, "pad", 3)?;
    assert_eq!(applied(&next, &edits)?, score);
    Ok(())
}

#[test]
fn legacy_source_order_and_draft_curves_resolve_to_one_row_each() -> Result<()> {
    let mut score = studio();
    score["playlist"]["order"] = json!(["loop", "keys", "kick", "sub"]);
    score["playlist"]["automation"] = json!({
        "drums":{"pan":{"points":[[0,0.1]]}},
        "keys":{"pan":{"clips":[
            {"id":"1","tick":0,"length":960,"source":{"points":[[0,0.0]]}},
            {"id":"2","tick":1920,"length":960,"row":180,"source":{"points":[[0,0.5]]}}
        ]}},
        "backing":{"gain":{"points":[[0,1.0]]}}
    });
    load(&score)?;
    let list = Playlist::read(&score)?;
    let initial = clip_rows(&score)?;
    assert_eq!(
        initial,
        [
            "loop",
            "keys",
            "keys/pan",
            "kick",
            "sub",
            "drums/pan",
            "backing/gain"
        ]
    );
    let drafts = BTreeSet::from(["keys/gain".into(), "keys/pan".into()]);
    let rows = list.playlist_order_with_drafts(&initial, &drafts);
    score["playlist"]["automation"]["keys"]["gain"] = json!({"points":[[0,0.5]]});
    assert_eq!(rows, clip_rows(&score)?);
    let list = Playlist::read(&score)?;
    let edits = list.move_playlist_track_edits(&score, "keys", 7)?;
    let moved = applied(&score, &edits)?;
    assert_eq!(
        clip_rows(&moved)?,
        [
            "loop",
            "keys/gain",
            "keys/pan",
            "kick",
            "sub",
            "drums/pan",
            "backing/gain",
            "keys"
        ]
    );
    assert_eq!(moved["tracks"], score["tracks"]);
    let next = Playlist::read(&moved)?;
    for (owner, key, row) in [
        ("keys", "gain", 3),
        ("keys", "pan", 4),
        ("drums", "pan", 7),
        ("backing", "gain", 8),
    ] {
        let lane = &next.automation[owner][key];
        assert_eq!(lane.flatten(), list.automation[owner][key].flatten());
        assert_eq!(lane.clips[0].row, Some(row));
    }
    assert_eq!(next.automation["keys"]["pan"].clips[1].row, Some(180));
    assert_eq!(applied(&moved, &crate::difference(&moved, &score))?, score);
    Ok(())
}

#[test]
fn legacy_group_metadata_keeps_all_rows_visible_and_independently_movable() -> Result<()> {
    let mut score = studio();
    score["playlist"]["automation"]["drums"]["gain"] = json!({"points":[[0,0.8]]});
    score["playlist"]["order"] = json!(["kick", "drums/gain", "loop", "keys", "sub"]);
    score["playlist"]["grouped"] = json!(["drums/gain", "loop"]);
    score["playlist"]["collapsed"] = json!(["kick"]);
    load(&score)?;
    let list = Playlist::read(&score)?;
    assert_eq!(
        clip_rows(&score)?,
        ["kick", "drums/gain", "loop", "keys", "sub"]
    );
    let serialized = serde_json::to_value(&list)?;
    assert!(serialized.get("grouped").is_none());
    assert!(serialized.get("collapsed").is_none());
    assert_eq!(serialized["order"], score["playlist"]["order"]);

    let moved = applied(&score, &list.move_playlist_track_edits(&score, "kick", 3)?)?;
    assert_eq!(
        clip_rows(&moved)?,
        ["drums/gain", "loop", "keys", "kick", "sub"]
    );
    let list = Playlist::read(&moved)?;
    let moved = applied(&moved, &list.move_playlist_track_edits(&moved, "sub", 0)?)?;
    assert_eq!(
        clip_rows(&moved)?,
        ["sub", "drums/gain", "loop", "keys", "kick"]
    );
    assert_eq!(moved["tracks"], score["tracks"]);
    let pinned = Playlist::read(&moved)?;
    let lane = &pinned.automation["drums"]["gain"];
    assert_eq!(lane.clips[0].row, Some(2));
    assert_eq!(
        lane.flatten(),
        Playlist::read(&score)?.automation["drums"]["gain"]
    );
    assert_eq!(applied(&moved, &crate::difference(&moved, &score))?, score);
    let list = Playlist::read(&moved)?;
    let removed = applied(
        &moved,
        &list.automation_edits(&moved, "drums", "gain", None)?,
    )?;
    assert_eq!(clip_rows(&removed)?, ["sub", "loop", "keys", "kick"]);
    score["playlist"]["unrecognized"] = json!(true);
    assert!(Playlist::read(&score).is_err());
    Ok(())
}

fn link(score: &Value, track: &str, key: &str) -> Result<Value> {
    let control = crate::parameter::resolve(score, master_key(track), key)?.unwrap();
    applied(
        score,
        &Playlist::read(score)?.link_curve_edits(score, "1", track, key, Some(&control))?,
    )
}

#[test]
fn linked_automation_clips_map_once_and_keep_editable_sources_when_cloned() -> Result<()> {
    let mut song = studio();
    let original_length = load(&song)?.frames;
    song["playlist"]["curves"]["1"]["lane"] = json!({"clips":[
        {"id":"1","tick":960,"length":960,"source":{"points":[[0,0.0],[480,1.0]]}},
        {"id":"2","tick":3840,"length":7680,"source":{"points":[[0,0.5]]}}
    ]});
    let song = link(
        &link(&link(&song, "master", "pan")?, "drums", "gain")?,
        "kick",
        "mute",
    )?;
    let live = load(&song)?;
    assert_eq!(live.authored(), song);
    assert_eq!(live.frames, original_length);
    let pan = &live.automation["backing"]["pan"];
    assert!(pan.clips.is_empty());
    let frame = |tick| frame(&song, 48000, tick).unwrap();
    assert_eq!(pan.value(frame(1200)), Some(0.0));
    assert_eq!(pan.value(frame(3000)), Some(1.0));
    assert_eq!(pan.value(frame(3840)), Some(0.0));
    let mute = &live.automation["kick"]["mute"];
    assert_eq!(mute.value(frame(1200)), Some(0.0));
    assert_eq!(mute.value(frame(1440)), Some(1.0));
    let list = Playlist::read(&song)?;
    let (id, edits) = list.clone_track_edits(&song, "drums", None, None)?;
    let cloned = applied(&song, &edits)?;
    let mapped = &Playlist::read(&cloned)?.automation[&id]["gain"];
    assert_eq!(mapped.clips.len(), 2);
    assert_eq!(mapped.clips[0].source.points[1], (480, MAX_VOLUME));
    assert_eq!(mapped.value(1440), Some(MAX_VOLUME));
    let pinned = Playlist::read(&cloned)?;
    let mut expected = list.curves["1"].clone();
    for clip in &mut expected.lane.clips {
        clip.row = Some(5);
    }
    assert_eq!(pinned.curves["1"], expected);
    Ok(())
}

#[test]
fn muted_and_empty_automation_rows_keep_their_assignments_without_driving_controls() -> Result<()> {
    let mut song = studio();
    song["playlist"]["automation"] = json!({
        "backing":{"tempo":{"points":[]}},
        "drums":{"pan":{"clips":[{"id":"1","mute":true,"tick":0,"length":960,
            "source":{"points":[[0,0.0],[1920,0.5]]}}]}}
    });
    song["playlist"]["curves"]["1"]["lane"] =
        song["playlist"]["automation"]["drums"]["pan"].clone();
    let mut song = link(&song, "master", "gain")?;
    assert!(load(&song)?.automation.is_empty());
    assert!(crate::time::automated_tempo(&song)?.is_none());
    let rows = clip_rows(&song)?;
    for row in ["backing/tempo", "drums/pan", "/1"] {
        assert!(rows.iter().any(|id| id == row));
    }
    let mut bad = song.clone();
    bad["playlist"]["curves"]["1"]["lane"]["clips"][0]["source"]["points"][1][1] = json!(1.1);
    assert!(load(&bad).is_err());
    song["playlist"]["automation"]["drums"]["pan"]["clips"][0]["source"]["points"][1][1] =
        json!(1.1);
    assert!(load(&song).is_err());
    Ok(())
}

#[test]
fn song_time_edits_shift_automation_clip_bounds_and_preserve_trimmed_points() -> Result<()> {
    let mut song = studio();
    let lane = json!({"clips":[{"id":"1","tick":960,"length":960,"offset":240,
        "source":{"points":[[0,0.0],[960,1.0],[1920,0.0]]}}]});
    song["playlist"]["automation"]["drums"]["pan"] = lane.clone();
    song["playlist"]["curves"]["1"]["lane"] = lane;
    let list = Playlist::read(&song)?;
    let shifted = applied(&song, &list.automation_time_edits(0, 480, true)?)?;
    let next = Playlist::read(&shifted)?;
    let pan = &next.automation["drums"]["pan"];
    assert_eq!(pan, &next.curves["1"].lane);
    assert_eq!(pan.clips[0].tick, 1440);
    assert_eq!(pan.clips[0].offset, 240);
    assert_eq!(pan.clips[0].source.points.len(), 3);
    assert_eq!(pan.value(1440), Some(0.25));
    let restored = applied(&shifted, &next.automation_time_edits(0, 480, false)?)?;
    assert_eq!(Playlist::read(&restored)?, list);
    let removed = applied(&song, &list.automation_time_edits(960, 1920, false)?)?;
    assert!(load(&removed)?.automation.is_empty());
    assert_eq!(clip_rows(&removed)?, clip_rows(&song)?);
    Ok(())
}

#[test]
fn tempo_automation_clips_hold_in_gaps_and_fall_back_to_the_authored_map_when_muted() -> Result<()>
{
    let mut song = studio();
    song["tempo"] = json!([[0, 100]]);
    song["playlist"]["automation"]["backing"]["tempo"] = json!({
        "mode":"step","clips":[
            {"id":"1","tick":0,"length":960,"source":{"points":[[0,120]]}},
            {"id":"2","tick":1920,"length":960,"source":{"points":[[0,60]]}}
        ]
    });
    assert_eq!(frame(&song, 48000, 2880)?, 96000);
    for clip in song["playlist"]["automation"]["backing"]["tempo"]["clips"]
        .as_array_mut()
        .unwrap()
    {
        clip["mute"] = json!(true);
    }
    assert!(crate::time::automated_tempo(&song)?.is_none());
    assert!(load(&song)?.automation.is_empty());
    assert_eq!(frame(&song, 48000, 2880)?, 86400);
    Ok(())
}

#[test]
fn removing_the_only_placement_of_a_continuous_curve_keeps_local_points_and_bends() -> Result<()> {
    use crate::automation::ClipEdit;

    let mut song = studio();
    song["meter"] = json!([3, 4]);
    song["playlist"]["curves"]["1"]["lane"] = json!({
        "points":[[3120,0.1],[5760,0.9]],"bends":{"3120":0.35}
    });
    let song = link(&song, "master", "pan")?;
    let bar = Meter::read(&song)?.bar();
    let list = Playlist::read(&song)?;
    let lane = &list.curves["1"].lane;
    assert!(lane.clips.is_empty());
    let next = lane.edit_clip(bar, ClipEdit::Delete { id: "1".into() })?;
    let empty = applied(&song, &list.curve_edits(&song, "1", Some(&next))?)?;
    assert!(load(&empty)?.automation.is_empty());
    let list = Playlist::read(&empty)?;
    assert_eq!(list.linked_curve("master", "pan"), Some("1"));
    let saved = list.curves["1"].source_lane(bar);
    assert_eq!(saved.points, [(240, 0.1), (2880, 0.9)]);
    assert_eq!(saved.bends[&240], 0.35);
    let place = ClipEdit::Add {
        id: "1".into(),
        tick: bar,
        length: bar,
        source: Lane::default(),
    };
    let restored = applied(&empty, &list.place_curve_edits("1", bar, place)?)?;
    assert_eq!(Playlist::read(&restored)?.curves["1"].lane.flatten(), *lane);
    Ok(())
}

#[test]
fn automation_source_survives_placing_trimming_and_deleting_every_instance() -> Result<()> {
    use crate::automation::ClipEdit;

    let original = studio();
    let empty = applied(
        &original,
        &Playlist::read(&original)?.add_curve_edits(&original, "1")?,
    )?;
    let mut song = link(&empty, "master", "pan")?;
    let source: Lane =
        serde_json::from_value(json!({"points":[[0,0.1],[7680,0.9]],"bends":{"0":0.35}}))?;
    let edits = Playlist::read(&song)?.curve_source_edits("1", 3840, source.clone())?;
    song = applied(&song, &edits)?;
    let unplaced = load(&song)?;
    assert_eq!(unplaced.authored(), song);
    assert!(unplaced.automation.is_empty());
    assert_eq!(unplaced.frames, load(&original)?.frames);

    let mut invalid = song.clone();
    invalid["playlist"]["curves"]["1"]["unplaced"]["points"][0][1] = json!(-0.1);
    assert!(load(&invalid).is_err());
    for (id, tick) in [("1", 0), ("2", 7680)] {
        let list = Playlist::read(&song)?;
        assert_eq!(list.curves["1"].source_lane(3840), source);
        let length = list.curves["1"].source_length(3840);
        assert_eq!(length, 7680);
        let edit = ClipEdit::Add {
            id: id.to_owned(),
            tick,
            length,
            source: Lane::default(),
        };
        song = applied(&song, &list.place_curve_edits("1", 3840, edit)?)?;
    }
    let list = Playlist::read(&song)?;
    assert!(list.curves["1"].unplaced.is_none());
    let trimmed = list.curves["1"].lane.edit_clip(
        3840,
        ClipEdit::Trim {
            id: "2".into(),
            tick: 8640,
            length: 1920,
        },
    )?;
    song = applied(&song, &list.curve_edits(&song, "1", Some(&trimmed))?)?;
    let mut edit = source;
    edit.points[1].1 = 0.2;
    song = applied(
        &song,
        &Playlist::read(&song)?.curve_source_edits("1", 3840, edit.clone())?,
    )?;
    let list = Playlist::read(&song)?;
    let clips = &list.curves["1"].lane.clips;
    assert_eq!(clips[0].source, clips[1].source);
    assert_eq!(clips[1].source.points, edit.points);
    assert_eq!(
        (clips[1].tick, clips[1].offset, clips[1].length),
        (8640, 960, 1920)
    );
    assert!(load(&song)?.automation["backing"].contains_key("pan"));

    let erased = applied(&song, &list.automation_time_edits(0, 15360, false)?)?;
    let list = Playlist::read(&erased)?;
    assert_eq!(list.linked_curve("master", "pan"), Some("1"));
    assert_eq!(list.curves["1"].source_lane(3840), edit);
    assert!(list.curves["1"].lane.clips.is_empty());
    assert!(load(&erased)?.automation.is_empty());
    Ok(())
}

#[test]
fn free_curve_can_be_drawn_before_linking_and_controls_multiple_ranges() -> Result<()> {
    let original = studio();
    let list = Playlist::read(&original)?;
    assert_eq!(list.next_curve_id(), "1");
    let empty = applied(&original, &list.add_curve_edits(&original, "1")?)?;
    let list = Playlist::read(&empty)?;
    assert_eq!(list.next_curve_id(), "2");
    assert_eq!(clip_rows(&empty)?, ["keys", "sub", "kick", "loop", "/1"]);
    assert!(load(&link(&empty, "master", "pan")?)?.automation.is_empty());
    let lane: Lane = serde_json::from_value(
        json!({"points":[[0,0.0],[960,0.5],[1920,1.0]],"bends":{"0":0.35}}),
    )?;
    let drawn = applied(&empty, &list.curve_edits(&empty, "1", Some(&lane))?)?;
    assert!(load(&drawn)?.automation.is_empty());
    let linked = link(
        &link(&link(&drawn, "master", "pan")?, "drums", "gain")?,
        "kick",
        "mute",
    )?;
    assert_eq!(clip_rows(&linked)?, clip_rows(&empty)?);
    assert_eq!(linked["tracks"], original["tracks"]);
    assert!(linked["playlist"].get("automation").is_none());
    let list = Playlist::read(&linked)?;
    assert_eq!(list.linked_curve("master", "pan"), Some("1"));
    let mapped = list.linked_lanes(&linked)?;
    assert_eq!(
        mapped["backing"]["pan"].points,
        [(0, -1.), (960, 0.), (1920, 1.)]
    );
    assert_eq!(mapped["drums"]["gain"].points[2].1, MAX_VOLUME);
    assert_eq!(mapped["drums"]["gain"].bends, lane.bends);
    assert_eq!(mapped["kick"]["mute"].mode, crate::automation::Mode::Step);
    assert!(mapped["kick"]["mute"].bends.is_empty());
    assert_eq!(
        load(&linked)?.automation["backing"]["pan"].points[1],
        (24000, 0.)
    );
    let unlinked = applied(
        &linked,
        &list.link_curve_edits(&linked, "1", "master", "pan", None)?,
    )?;
    assert_eq!(Playlist::read(&unlinked)?.curves["1"].lane, lane);
    assert!(!load(&unlinked)?.automation.contains_key("backing"));
    let moved = applied(
        &linked,
        &list.move_playlist_track_edits(&linked, "keys", 4)?,
    )?;
    assert_eq!(clip_rows(&moved)?, ["sub", "kick", "loop", "/1", "keys"]);
    let after = Playlist::read(&moved)?;
    assert_eq!(after.curves["1"].lane.flatten(), lane);
    assert_eq!(after.curves["1"].lane.clips[0].row, Some(5));
    assert_eq!(after.curves["1"].targets, list.curves["1"].targets);
    let removed = applied(&moved, &after.curve_edits(&moved, "1", None)?)?;
    let mut pinned = original;
    for (id, row) in [("one", 1), ("two", 1), ("low", 2), ("hit", 3)] {
        pinned["playlist"]["placements"][id]["row"] = json!(row);
    }
    pinned["playlist"]["order"] = json!(["sub", "kick", "loop", "keys"]);
    assert_eq!(removed, pinned);
    assert_eq!(
        applied(&removed, &crate::difference(&removed, &moved))?,
        moved
    );
    Ok(())
}

#[test]
fn free_curve_links_do_not_steal_existing_automation_and_follow_targets() -> Result<()> {
    let mut song = studio();
    song["playlist"]["curves"] =
        json!({"1":{"lane":{"points":[[0,0.1],[960,0.9]]}},"2":{"lane":{"points":[]}}});
    song["tracks"]["keys"]["sends"] = json!({"drums":0.5});
    song["playlist"]["automation"]["keys"]["pan"] = json!({"points":[[0,-0.5]]});
    assert!(link(&song, "keys", "pan").is_err());
    let song = link(&link(&song, "keys", "send:drums")?, "drums", "gain")?;
    let list = Playlist::read(&song)?;
    let gain = crate::parameter::resolve(&song, "drums", "gain")?.unwrap();
    assert!(list
        .link_curve_edits(&song, "2", "drums", "gain", Some(&gain))
        .is_err());
    assert!(list
        .automation_edits(&song, "drums", "gain", Some(&list.curves["1"].lane))
        .is_err());
    let shifted = applied(&song, &list.automation_time_edits(480, 960, true)?)?;
    assert_eq!(
        Playlist::read(&shifted)?.curves["1"]
            .lane
            .points
            .last()
            .unwrap()
            .0,
        1440
    );
    let no_send = applied(&song, &disconnect(&song, "keys", "drums")?)?;
    assert_eq!(Playlist::read(&no_send)?.curves["1"].targets.len(), 1);
    let no_bus = applied(&song, &list.delete_track_edits(&song, "drums")?)?;
    assert!(Playlist::read(&no_bus)?.curves["1"].targets.is_empty());
    assert_eq!(
        Playlist::read(&no_bus)?.curves["1"].lane,
        list.curves["1"].lane
    );
    let mut bad = song.clone();
    bad["playlist"]["curves"]["1"]["lane"]["points"] = json!([[0, 1.1]]);
    assert!(load(&bad).is_err());
    Ok(())
}

#[test]
fn free_curve_follows_effect_routes_and_drives_the_same_tempo_clock() -> Result<()> {
    let mut song = studio();
    song["playlist"]["curves"] = json!({"1":{"lane":{"points":[[0,0.5]]}}});
    song["tracks"]["loop"]["effects"] = json!(["warm"]);
    song["effects"] = json!({"warm":crate::arrange::silence()});
    let song = link(&link(&song, "loop", "slot/warm/mix")?, "master", "tempo")?;
    assert_eq!(crate::time::automated_tempo(&song)?.unwrap()[0][1], 266.0);
    let parked = applied(
        &song,
        &Playlist::read(&song)?.route_effect("loop", &["warm".into()], "warm", false)?,
    )?;
    let moved = applied(
        &parked,
        &Playlist::read(&parked)?.route_effect("kick", &[], "warm", true)?,
    )?;
    assert_eq!(
        Playlist::read(&moved)?.linked_curve("kick", "slot/warm/mix"),
        Some("1")
    );
    let removed = applied(
        &moved,
        &Playlist::read(&moved)?.remove_effect_slot_edits(&moved, "kick", 0)?,
    )?;
    assert_eq!(Playlist::read(&removed)?.curves["1"].targets.len(), 1);
    Ok(())
}

#[test]
fn moving_an_effect_preserves_its_automation_row_and_removing_it_cleans_up() -> Result<()> {
    let mut song = studio();
    song["tracks"]["loop"]["effects"] = json!(["warm"]);
    song["effects"] = json!({"warm":crate::arrange::silence()});
    song["playlist"]["automation"]["loop"]["slot/warm/mix"] = json!({"points":[[0,0.5]]});
    song["playlist"]["order"] = json!(["keys", "loop/slot/warm/mix", "kick", "sub", "loop"]);
    let park = Playlist::read(&song)?.route_effect("loop", &["warm".into()], "warm", false)?;
    let parked = applied(&song, &park)?;
    let change = Playlist::read(&parked)?.route_effect("kick", &[], "warm", true)?;
    let moved = applied(&parked, &change)?;
    assert_eq!(clip_rows(&moved)?[1], "kick/slot/warm/mix");
    let edits = Playlist::read(&moved)?.remove_effect_slot_edits(&moved, "kick", 0)?;
    let removed = applied(&moved, &edits)?;
    assert_eq!(clip_rows(&removed)?, ["keys", "kick", "sub", "loop"]);
    Ok(())
}

#[test]
fn deleting_a_bus_cleans_up_its_automation_and_dependent_send_rows() -> Result<()> {
    let mut song = studio();
    song["tracks"]["keys"]["sends"] = json!({"drums":0.5});
    song["playlist"]["automation"]["keys"]["send:drums"] = json!({"points":[[0,0.5]]});
    song["playlist"]["automation"]["drums"]["gain"] = json!({"points":[[0,0.7]]});
    song["playlist"]["order"] = json!([
        "drums/gain",
        "keys/send:drums",
        "keys",
        "kick",
        "sub",
        "loop"
    ]);
    load(&song)?;
    let list = Playlist::read(&song)?;
    let gone = applied(&song, &list.delete_track_edits(&song, "drums")?)?;
    assert_eq!(clip_rows(&gone)?, ["keys", "kick", "sub", "loop"]);
    for edit in [
        disconnect(&song, "keys", "drums")?,
        list.track_reset_edits(&song, "keys")?,
    ] {
        let next = applied(&song, &edit)?;
        assert_eq!(
            clip_rows(&next)?,
            ["drums/gain", "keys", "kick", "sub", "loop"]
        );
        assert!(!clip_rows(&next)?.contains(&"keys/send:drums".into()));
    }
    Ok(())
}

#[test]
fn invalid_automation_row_ids_are_refused() {
    let mut song = studio();
    song["playlist"]["automation"]["keys"]["pan"] = json!({"points":[[0,0.0]]});
    for suffix in [
        vec!["keys/pan", "keys/pan"],
        vec!["keys/gain"],
        vec!["drums"],
        vec!["sub/pan"],
    ] {
        song["playlist"]["order"] = json!(["keys", "sub", "kick", "loop"]
            .into_iter()
            .chain(suffix)
            .collect::<Vec<_>>());
        assert!(load(&song).is_err());
    }
}

#[test]
fn playlist_order_survives_mixer_edits_with_and_without_a_saved_order() -> Result<()> {
    let original = nested();
    let moved = Playlist::read(&original)?.move_playlist_track_edits(&original, "snare", 0)?;
    for score in [original.clone(), applied(&original, &moved)?] {
        let list = Playlist::read(&score)?;
        let before = clip_rows(&score)?;
        for edits in [
            connect_edits(
                &score,
                "keys",
                &ConnectionChange {
                    from: Some("master".into()),
                    to: Some("drums".into()),
                    ..Default::default()
                },
            )?
            .1,
            list.track_reset_edits(&score, "kick")?,
            list.group_tracks_edits(&score, &["keys".into(), "pad".into()], None, None)?
                .1,
            move_track_edits(&score, "drums", usize::MAX)?,
            move_track_edits(&score, "pad", 2)?,
            list.clone_track_edits(&score, "drums", None, None)?.1,
            list.delete_track_edits(&score, "drums")?,
        ] {
            let next = applied(&score, &edits)?;
            assert_eq!(clip_rows(&next)?, before);
            assert_eq!(applied(&next, &crate::difference(&next, &score))?, score);
        }
    }
    Ok(())
}

#[test]
fn deleting_a_moved_clone_restores_implicit_source_order() -> Result<()> {
    let score = nested();
    let (id, clone) = Playlist::read(&score)?.clone_track_edits(&score, "pad", None, None)?;
    let copied = applied(&score, &clone)?;
    let moved = applied(&copied, &move_track_edits(&copied, &id, 0)?)?;
    assert!(moved["playlist"]["order"].is_array());
    let deleted = applied(
        &moved,
        &Playlist::read(&moved)?.delete_track_edits(&moved, &id)?,
    )?;
    assert_eq!(deleted["playlist"], score["playlist"]);
    Ok(())
}

#[test]
fn playlist_appends_new_sources_inserts_copies_and_prunes_deleted_rows() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let (_, add) = list.add_track_edits(
        &score,
        Some("vox"),
        "Vox",
        NewTrack::Audio,
        Some(0),
        Some("drums"),
    )?;
    let added = applied(&score, &add)?;
    assert_eq!(clip_rows(&added)?, ["keys", "kick", "snare", "pad", "vox"]);
    let (_, copy) = Playlist::read(&added)?.clone_track_edits(&added, "snare", None, None)?;
    let cloned = applied(&added, &copy)?;
    assert_eq!(
        clip_rows(&cloned)?,
        ["keys", "kick", "snare", "snare-2", "pad", "vox"]
    );
    let delete = Playlist::read(&cloned)?.delete_track_edits(&cloned, "kick")?;
    assert_eq!(
        clip_rows(&applied(&cloned, &delete)?)?,
        ["keys", "snare", "snare-2", "pad", "vox"]
    );
    Ok(())
}

#[test]
fn a_saved_playlist_order_requires_exactly_the_instrument_and_audio_tracks() {
    let mut score = studio();
    for order in [
        json!(["keys", "sub", "loop"]),
        json!(["keys", "sub", "loop", "loop"]),
        json!(["keys", "sub", "kick", "missing"]),
        json!(["keys", "sub", "kick", "drums"]),
        json!(["keys", "sub", "kick", "loop", "backing"]),
        Value::Null,
    ] {
        score["playlist"]["order"] = order;
        assert!(load(&score).is_err());
    }
}

#[test]
fn tracks_nest_under_the_bus_they_output_to() -> Result<()> {
    let score = nested();
    load(&score)?;
    assert_eq!(
        places(&score),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "pad:2",
            "verb:3"
        ]
    );
    let mut clash = score.clone();
    clash["tracks"]["kick"]["position"] = json!(1);
    let error = format!("{:#}", load(&clash).err().expect("a clash"));
    assert!(error.contains("share position 1"), "{error}");
    Ok(())
}

#[test]
fn choosing_an_output_joins_a_bus_last_or_leaves_it_after_its_group() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let next = applied(&score, &list.track_edits(&score, "pad", &to("snares"))?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "snares/pad:1",
            "verb:2"
        ]
    );
    let next = applied(&score, &list.track_edits(&score, "snare", &to("master"))?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snare:2",
            "pad:3",
            "verb:4"
        ]
    );
    let next = applied(&score, &list.track_edits(&score, "snares", &to("master"))?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "snares:2",
            "snares/snare:0",
            "pad:3",
            "verb:4"
        ]
    );
    assert!(list.track_edits(&score, "keys", &to("drums")).is_err());
    let mut single = score.clone();
    single["tracks"]["keys"]
        .as_object_mut()
        .unwrap()
        .remove("sends");
    let next = applied(&single, &list.track_edits(&single, "keys", &to("drums"))?)?;
    assert_eq!(
        places(&next),
        [
            "drums:0",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "drums/keys:2",
            "pad:1",
            "verb:2"
        ]
    );
    assert!(list.track_edits(&score, "kick", &to("drums"))?.is_empty());
    let error = list
        .track_edits(&score, "drums", &to("snares"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("feedback loop"), "{error}");
    let next = applied(&score, &list.track_reset_edits(&score, "kick")?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/snares:0",
            "snares/snare:0",
            "kick:2",
            "pad:3",
            "verb:4"
        ]
    );
    Ok(())
}

#[test]
fn moving_a_track_into_a_bus_block_joins_it_and_out_of_it_leaves_it() -> Result<()> {
    let score = nested();
    let next = applied(&score, &move_track_edits(&score, "pad", 2)?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/pad:0",
            "drums/kick:1",
            "drums/snares:2",
            "snares/snare:0",
            "verb:2"
        ]
    );
    let next = applied(&score, &move_track_edits(&score, "kick", 0)?)?;
    assert_eq!(
        places(&next),
        [
            "kick:0",
            "keys:1",
            "drums:2",
            "drums/snares:0",
            "snares/snare:0",
            "pad:3",
            "verb:4"
        ]
    );
    let next = applied(&score, &move_track_edits(&score, "snare", 4)?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snare:2",
            "pad:3",
            "verb:4"
        ]
    );
    let next = applied(&score, &move_track_edits(&score, "drums", 99)?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "pad:1",
            "verb:2",
            "drums:3",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0"
        ]
    );
    assert_eq!(
        applied(&next, &move_track_edits(&next, "drums", 1)?)?,
        score
    );
    let mut sends = score.clone();
    sends["tracks"]["snares"]["sends"] = json!({"verb":0.5});
    let error = move_track_edits(&sends, "verb", 4).unwrap_err().to_string();
    assert!(error.contains("feedback loop"), "{error}");
    assert!(move_track_edits(&score, "gone", 0).is_err());
    Ok(())
}

#[test]
fn grouping_nests_the_selected_tracks_where_the_first_was() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let (bus, edits) = list.group_tracks_edits(
        &score,
        &["snare".into(), "kick".into()],
        Some("hits"),
        Some("Hits"),
    )?;
    assert_eq!(bus, "hits");
    let next = applied(&score, &edits)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/hits:0",
            "hits/kick:0",
            "hits/snare:1",
            "drums/snares:1",
            "pad:2",
            "verb:3"
        ]
    );
    let (bus, edits) =
        list.group_tracks_edits(&score, &["pad".into(), "keys".into()], None, None)?;
    let next = applied(&score, &edits)?;
    assert_eq!(
        places(&next),
        [
            format!("{bus}:0"),
            format!("{bus}/keys:0"),
            format!("{bus}/pad:1"),
            "drums:1".into(),
            "drums/kick:0".into(),
            "drums/snares:1".into(),
            "snares/snare:0".into(),
            "verb:2".into()
        ]
    );
    let mut sends = score.clone();
    sends["tracks"]["drums"]["sends"] = json!({"verb":0.5});
    let list = Playlist::read(&sends)?;
    let (bus, edits) =
        list.group_tracks_edits(&sends, &["verb".into(), "kick".into()], Some("mix"), None)?;
    let next = applied(&sends, &edits)?;
    assert!(next["tracks"][&bus].get("output").is_none());
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/snares:0",
            "snares/snare:0",
            "mix:2",
            "mix/kick:0",
            "mix/verb:1",
            "pad:3"
        ]
    );
    Ok(())
}

#[test]
fn a_deleted_bus_leaves_its_members_in_its_place() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let next = applied(&score, &list.delete_track_edits(&score, "snares")?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snare:1",
            "pad:2",
            "verb:3"
        ]
    );
    let next = applied(&score, &list.delete_track_edits(&score, "drums")?)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "kick:1",
            "snares:2",
            "snares/snare:0",
            "pad:3",
            "verb:4"
        ]
    );
    Ok(())
}

#[test]
fn a_new_or_cloned_track_takes_its_place_among_its_siblings() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let clap = |at: Option<usize>, output: Option<&str>| -> Result<Vec<String>> {
        let (_, edits) =
            list.add_track_edits(&score, Some("clap"), "Clap", NewTrack::Audio, at, output)?;
        Ok(places(&applied(&score, &edits)?))
    };
    assert_eq!(
        clap(None, Some("snares"))?,
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "snares/clap:1",
            "pad:2",
            "verb:3"
        ]
    );
    assert_eq!(
        clap(Some(0), Some("snares"))?,
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/clap:0",
            "snares/snare:1",
            "pad:2",
            "verb:3"
        ]
    );
    assert_eq!(
        clap(Some(2), None)?,
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "clap:2",
            "pad:3",
            "verb:4"
        ]
    );
    let mut folded = score.clone();
    folded["tracks"]["snares"]["folded"] = json!(true);
    let list = Playlist::read(&folded)?;
    let (copy, edits) = list.clone_track_edits(&folded, "snares", None, None)?;
    assert_eq!(copy, "snares-2");
    let next = applied(&folded, &edits)?;
    assert_eq!(
        places(&next),
        [
            "keys:0",
            "drums:1",
            "drums/kick:0",
            "drums/snares:1",
            "snares/snare:0",
            "drums/snares-2:2",
            "pad:2",
            "verb:3"
        ]
    );
    assert!(next["tracks"]["snares-2"].get("folded").is_none());
    Ok(())
}

#[test]
fn a_bus_folds_as_a_display_only_field() -> Result<()> {
    let score = nested();
    let list = Playlist::read(&score)?;
    let fold = |on: bool| -> TrackChange {
        serde_json::from_value(json!({ "folded": on })).expect("a fold change")
    };
    let edits = list.track_edits(&score, "drums", &fold(true))?;
    assert_eq!(
        edits,
        vec![json!({"path":["tracks","drums","folded"],"value":true})]
    );
    assert!(edits.iter().all(crate::score::visual));
    let next = applied(&score, &edits)?;
    assert_eq!(places(&next), places(&score));
    let list2 = Playlist::read(&next)?;
    assert!(list2.track_reset_edits(&next, "drums")?.is_empty());
    assert_eq!(
        applied(&next, &list2.track_edits(&next, "drums", &fold(false))?)?,
        score
    );
    for track in ["kick", "master"] {
        assert!(
            list.track_edits(&score, track, &fold(true)).is_err(),
            "{track}"
        );
    }
    let mut odd = score.clone();
    odd["tracks"]["kick"]["folded"] = json!(true);
    assert!(load(&odd).is_err());
    Ok(())
}

#[test]
fn undo_puts_a_track_back_in_its_place_and_bus_together() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("nest.phlp");
    let mut score = nested();
    for (key, value) in [
        ("tempo", json!([[0, 120]])),
        ("takes", json!({})),
        ("clips", json!({})),
        ("regions", json!({})),
        ("instruments", json!({})),
        ("effects", json!({})),
        ("notes", json!({})),
    ] {
        score[key] = value;
    }
    let v = crate::project(
        &db,
        json!({"op":"create","rate":48000,"score":score,"files":{}}),
    )?;
    let edit = |v: &Value, edits: Vec<Value>| {
        crate::project(
            &db,
            json!({"op":"edit","expected":v["token"],"actor":"agent","edits":edits}),
        )
    };
    let undo = |v: &Value, back: &Value| {
        crate::project(
            &db,
            json!({"op":"undo","expected":v["token"],"actor":"agent","checked":back["digest"]}),
        )
    };
    let list = Playlist::read(&v["score"])?;
    let changes = [
        move_track_edits(&v["score"], "kick", 99)?,
        move_track_edits(&v["score"], "pad", 2)?,
        list.track_edits(&v["score"], "snare", &to("master"))?,
        connect_edits(
            &v["score"],
            "keys",
            &ConnectionChange {
                from: Some("backing".into()),
                to: Some("drums".into()),
                ..Default::default()
            },
        )?
        .1,
        list.group_tracks_edits(&v["score"], &["pad".into(), "kick".into()], None, None)?
            .1,
        list.delete_track_edits(&v["score"], "drums")?,
    ];
    let mut head = v.clone();
    for edits in changes {
        let changed = edit(&head, edits)?;
        if changed["score"]["tracks"]["keys"]["outputs"].is_object() {
            assert_eq!(places(&changed["score"]), places(&v["score"]));
            assert_eq!(
                changed["score"]["tracks"]["keys"]["outputs"],
                json!({"drums":1., "verb":0.5})
            );
        } else {
            assert_ne!(places(&changed["score"]), places(&v["score"]));
        }
        head = undo(&changed, &head)?;
        assert_eq!(head["score"], v["score"]);
    }
    Ok(())
}
