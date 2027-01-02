use super::*;
use crate::score::Keys;

/// Keys, sub, kick and loop sit on lanes 1 to 4. The drums' gain follows lane
/// 5, the keys' pan curve lane 6, and lane 9 holds one clip of each other kind.
fn band() -> Value {
    let mut song = studio();
    song["takes"]["Loop"] = json!("loop.wav");
    song["clips"] = json!({
        "bed":{"take":"Loop","span":[0,48000],"track":"loop"},
        "lead":{"take":"Loop","span":[0,48000],"track":"loop","row":9}
    });
    song["playlist"]["placements"]["nine"] =
        json!({"pattern":"low","tick":3840,"track":"sub","row":9});
    song["playlist"]["automation"]["drums"]["gain"] = json!({"clips":[
        {"id":"1","tick":0,"length":960,"source":{"points":[[0,0.5]]}},
        {"id":"2","tick":960,"length":960,"row":9,"source":{"points":[[0,0.25]]}}
    ]});
    song["playlist"]["curves"]["1"] =
        json!({"lane":{"points":[[0,0.0],[960,1.0]]},"targets":{"keys/pan":{}}});
    song
}

fn with_rows(song: &Value, rows: Value) -> Value {
    let mut song = song.clone();
    song["playlist"]["rows"] = rows;
    song
}

fn events(live: &Score, kind: &str) -> Vec<String> {
    live.raw[kind]
        .as_object()
        .into_iter()
        .flat_map(|rows| rows.keys())
        .filter_map(|id| id.strip_prefix(PREFIX).map(str::to_owned))
        .collect()
}

#[test]
fn a_muted_lane_silences_every_kind_of_clip_without_muting_the_clips() -> Result<()> {
    let song = band();
    let notes = ["low/b", "nine/b", "one/a", "two/a"];
    let muted = |lane: u16| -> Result<Score> {
        let quiet = with_rows(&song, json!({lane.to_string():{"mute":true}}));
        let live = load(&quiet)?;
        assert_eq!(live.authored(), quiet);
        Ok(live)
    };
    let drums = |live: &Score| live.automation.get("drums").map(|m| m["gain"].points.len());
    let open = load(&song)?;
    assert_eq!(events(&open, "notes"), notes);
    assert_eq!(events(&open, "clips"), ["hit/k"]);
    assert!(open.muted_clips.is_empty());
    assert_eq!(drums(&open), Some(3));

    assert_eq!(events(&muted(1)?, "notes"), ["low/b", "nine/b"]);
    assert_eq!(events(&muted(2)?, "notes"), ["nine/b", "one/a", "two/a"]);
    assert!(events(&muted(3)?, "clips").is_empty());
    assert_eq!(muted(4)?.muted_clips, BTreeSet::from(["bed".to_owned()]));
    assert_eq!(drums(&muted(5)?), Some(1));
    assert!(muted(5)?.automation.contains_key("keys"));
    assert!(!muted(6)?.automation.contains_key("keys"));
    let nine = muted(9)?;
    assert_eq!(events(&nine, "notes"), ["low/b", "one/a", "two/a"]);
    assert_eq!(nine.muted_clips, BTreeSet::from(["lead".to_owned()]));
    assert_eq!(drums(&nine), Some(1));
    assert_eq!(nine.frames, open.frames);
    Ok(())
}

#[test]
fn soloed_lanes_play_alone_even_when_muted_and_the_mutes_come_back() -> Result<()> {
    let song = with_rows(&band(), json!({"1":{"mute":true},"2":{"mute":true}}));
    let list = Playlist::read(&song)?;
    let soloed = applied(&song, &list.solo_row_edits(&BTreeSet::from([1, 9]))?)?;
    assert_eq!(
        soloed["playlist"]["rows"],
        json!({"1":{"mute":true,"solo":true},"2":{"mute":true},"9":{"solo":true}})
    );
    let live = load(&soloed)?;
    assert_eq!(events(&live, "notes"), ["nine/b", "one/a", "two/a"]);
    assert!(events(&live, "clips").is_empty());
    assert_eq!(live.muted_clips, BTreeSet::from(["bed".to_owned()]));
    assert!(!live.automation.contains_key("keys"));
    let lanes = Playlist::read(&soloed)?.lanes(&soloed)?;
    assert_eq!(
        [1, 2, 9, 500].map(|n| lanes.heard(n)),
        [true, false, true, false]
    );

    let list = Playlist::read(&soloed)?;
    let alone = applied(&soloed, &list.solo_row_edits(&BTreeSet::from([2]))?)?;
    assert_eq!(events(&load(&alone)?, "notes"), ["low/b"]);
    let list = Playlist::read(&alone)?;
    let ended = applied(&alone, &list.solo_row_edits(&BTreeSet::new())?)?;
    assert_eq!(
        ended["playlist"]["rows"],
        json!({"1":{"mute":true},"2":{"mute":true},"9":{}})
    );
    let live = load(&ended)?;
    assert_eq!(events(&live, "notes"), ["nine/b"]);
    assert_eq!(events(&live, "clips"), ["hit/k"]);
    assert!(list.solo_row_edits(&BTreeSet::from([0])).is_err());
    Ok(())
}

#[test]
fn a_lane_changes_one_field_at_a_time_and_undoes_exactly() -> Result<()> {
    let song = studio();
    let edits = Playlist::read(&song)?.row_edits(
        3,
        &RowChange {
            name: Some("  Drums ".into()),
            color: Some(Some("#51c090".into())),
            ..Default::default()
        },
    )?;
    assert_eq!(
        edits,
        [json!({"path":["playlist","rows","3"],"value":{"name":"Drums","color":"#51c090"}})]
    );
    let named = applied(&song, &edits)?;
    assert_eq!(applied(&named, &crate::difference(&named, &song))?, song);
    let list = Playlist::read(&named)?;
    let one = |change: RowChange| list.row_edits(3, &change);
    let path = |field: &str| json!(["playlist", "rows", "3", field]);
    let mute = RowChange {
        mute: Some(true),
        ..Default::default()
    };
    assert_eq!(one(mute)?, [json!({"path":path("mute"),"value":true})]);
    for name in ["", "   ", "Lane 3"] {
        let change = RowChange {
            name: Some(name.into()),
            ..Default::default()
        };
        assert_eq!(one(change)?, [json!({"path":path("name")})], "{name:?}");
    }
    let plain = RowChange {
        color: Some(None),
        ..Default::default()
    };
    let edits = one(plain)?;
    assert_eq!(edits, [json!({"path":path("color")})]);
    assert_eq!(
        applied(&named, &edits)?["playlist"]["rows"]["3"],
        json!({"name":"Drums"})
    );
    let same = RowChange {
        name: Some("Drums".into()),
        mute: Some(false),
        ..Default::default()
    };
    assert!(one(same.clone())?.is_empty());
    assert!(list
        .row_edits(8, &RowChange { name: None, ..same })?
        .is_empty());
    let red = RowChange {
        color: Some(Some("red".into())),
        ..Default::default()
    };
    assert!(one(red).is_err());
    for lane in [0, 501] {
        assert!(list.row_edits(lane, &RowChange::default()).is_err());
    }
    Ok(())
}

#[test]
fn saved_lanes_need_a_plain_number_and_valid_fields() -> Result<()> {
    let song = studio();
    for rows in [
        json!({}),
        json!({"1":{},"500":{"name":"Vocals","mute":true,"solo":true}}),
    ] {
        let good = with_rows(&song, rows);
        assert_eq!(load(&good)?.authored(), good);
    }
    for bad in [
        json!({"0":{}}),
        json!({"501":{}}),
        json!({"03":{}}),
        json!({"3":{},"03":{}}),
        json!({"drums":{}}),
        json!({"3":{"name":" "}}),
        json!({"3":{"color":"green"}}),
        json!({"3":{"mute":1}}),
        json!({"3":{"volume":1}}),
    ] {
        assert!(load(&with_rows(&song, bad.clone())).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn a_silent_lane_gives_the_tempo_and_cables_back() -> Result<()> {
    let mut song = studio();
    song["tempo"] = json!([[0, 100]]);
    let lane = |value: f64| {
        json!({"mode":"step","clips":[
            {"id":"1","tick":0,"length":960,"row":8,"source":{"points":[[0,value]]}}]})
    };
    let mut direct = song.clone();
    direct["playlist"]["automation"]["backing"]["tempo"] = lane(200.);
    let mut linked = song.clone();
    linked["playlist"]["curves"]["1"]["lane"] = lane(0.5);
    let linked = link(&linked, "master", "tempo")?;
    for automated in [direct, linked] {
        assert!(crate::time::automated_tempo(&automated)?.is_some());
        let muted = with_rows(&automated, json!({"8":{"mute":true}}));
        assert!(crate::time::automated_tempo(&muted)?.is_none());
        assert_eq!(frame(&muted, 48000, 960)?, frame(&song, 48000, 960)?);
        assert_ne!(frame(&automated, 48000, 960)?, frame(&song, 48000, 960)?);
        let elsewhere = with_rows(&automated, json!({"7":{"mute":true}}));
        assert_eq!(
            crate::time::automated_tempo(&elsewhere)?,
            crate::time::automated_tempo(&automated)?
        );
    }

    song["playlist"]["patterns"]["low"]["outputs"] = json!({"drums":1.});
    let feeds = |song: &Value| {
        let routes = Routes::read(song);
        routes.targets("sub").map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(feeds(&song), ["drums"]);
    assert_eq!(
        feeds(&with_rows(&song, json!({"2":{"mute":true}}))),
        ["backing"]
    );
    assert_eq!(
        feeds(&with_rows(&song, json!({"1":{"mute":true}}))),
        ["drums"]
    );
    Ok(())
}

#[test]
fn a_silent_lane_still_refuses_clashing_cables_so_its_light_can_always_return() {
    let mut song = studio();
    song["playlist"]["placements"]["low"] =
        json!({"pattern":"low","tick":0,"track":"keys","row":7});
    song["playlist"]["patterns"]["low"]["outputs"] = json!({"drums":1.});
    for rows in [
        json!({}),
        json!({"7":{"mute":true}}),
        json!({"2":{"solo":true}}),
    ] {
        let error = load(&with_rows(&song, rows)).err().unwrap().to_string();
        assert!(error.contains("overlap"), "{error}");
    }
}

#[test]
fn lights_and_lane_changes_update_only_the_clips_they_reach() -> Result<()> {
    let key = |kind: &str, id: &str| (kind.to_owned(), id.to_owned());
    let quiet = with_rows(&band(), json!({"9":{"mute":true}}));
    let nine = [
        key("automation", "drums"),
        key("clips", "lead"),
        key("notes", "@pattern/nine/b"),
    ];
    let (open, live) = (load(&band())?, load(&quiet)?);
    assert_eq!(open.event_changes(&live), Some(Keys::from(nine.clone())));
    assert_eq!(live.event_changes(&open), Some(Keys::from(nine)));

    let mut live = live;
    let mut keys = Keys::new();
    let lead = BTreeSet::from(["lead".to_owned()]);
    let out = json!({"path":["clips","lead","row"],"value":2});
    let back = live.replay([&out], &mut keys)?;
    assert_eq!(keys, Keys::from([key("clips", "lead")]));
    assert!(live.muted_clips.is_empty());
    keys.clear();
    live.replay(&back, &mut keys)?;
    assert_eq!(keys, Keys::from([key("clips", "lead")]));
    assert_eq!(live.muted_clips, lead);
    for (field, value) in [("gain", json!(0.5)), ("mute", json!(false))] {
        let edit = json!({"path":["clips","lead",field],"value":value});
        let undo = live.replay([&edit], &mut keys)?;
        assert_eq!(live.muted_clips, lead, "{field}");
        live.replay(&undo, &mut keys)?;
    }
    keys.clear();
    for field in ["name", "color"] {
        let edit = json!({"path":["playlist","rows","9",field],"value":"#51c090"});
        assert!(crate::score::visual(&edit));
        let undo = live.replay([&edit], &mut keys)?;
        live.replay(&undo, &mut keys)?;
    }
    assert!(keys.is_empty());

    for edit in [
        json!({"path":["tracks","keys","position"],"value":2}),
        json!({"path":["playlist","placements","one","row"],"value":9}),
        json!({"path":["playlist","order"],"value":["sub","keys","kick","loop","drums/gain","/1"]}),
    ] {
        assert!(crate::score::changes_lane(&edit));
        assert!(live.replay([&edit], &mut keys).is_err());
        assert_eq!(live.authored(), quiet);
        load(&band())?.replay([&edit], &mut keys)?;
    }
    let moved = apply(
        &quiet,
        &[json!({"path":["playlist","placements","one","row"],"value":9})],
    )?;
    assert_eq!(
        live.event_changes(&load(&moved)?),
        Some(Keys::from([key("notes", "@pattern/one/a")]))
    );
    Ok(())
}
