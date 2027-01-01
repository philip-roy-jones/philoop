use super::*;

#[test]
fn a_midi_pattern_shares_cables_across_placements_without_changing_the_instrument() -> Result<()> {
    let original = studio();
    let (bus, edits) = connect_edits(
        &original,
        "midi/one",
        &ConnectionChange {
            new_insert: Some("Room".into()),
            ..Default::default()
        },
    )?;
    let routed = applied(&original, &edits)?;
    let first = &routed["playlist"]["patterns"]["one"];
    assert_eq!(first["outputs"], json!({"backing":1.,&bus:1.}));
    assert_eq!(routed["tracks"]["keys"], original["tracks"]["keys"]);
    assert_eq!(routed["instruments"], original["instruments"]);
    let edits = connect_edits(
        &routed,
        "midi/one",
        &ConnectionChange {
            to: Some(bus.clone()),
            gain: Some(0.4),
            pre: Some(true),
            ..Default::default()
        },
    )?
    .1;
    let routed = applied(&routed, &edits)?;
    let list = Playlist::read(&routed)?;
    let moved = applied(
        &routed,
        &list.graph_position_edits(&routed, "midi/one", Some([34., -76.]))?,
    )?;
    let list = Playlist::read(&moved)?;
    assert_eq!(
        list.placements["one"].pattern,
        list.placements["two"].pattern
    );
    let (id, edits) = list.unlink_clip_edits("two", None)?;
    let split = applied(&moved, &edits)?;
    let list = Playlist::read(&split)?;
    assert_eq!(list.patterns["one"].graph_position, Some([34., -76.]));
    assert_eq!(list.patterns[&id].graph_position, None);
    assert_eq!(list.patterns[&id].outputs, list.patterns["one"].outputs);
    let edits = connect_edits(
        &split,
        &format!("midi/{id}"),
        &ConnectionChange {
            to: Some("drums".into()),
            from: Some(bus.clone()),
            ..Default::default()
        },
    )?
    .1;
    let changed = applied(&split, &edits)?;
    let list = Playlist::read(&changed)?;
    assert_eq!(list.patterns[&id].pre_outputs, ["drums"]);
    assert_eq!(list.patterns[&id].outputs.as_ref().unwrap()["drums"], 0.4);
    assert_eq!(
        list.patterns["one"].pre_outputs.as_slice(),
        std::slice::from_ref(&bus)
    );
    let deleted = applied(&changed, &list.delete_track_edits(&changed, &bus)?)?;
    let list = Playlist::read(&deleted)?;
    assert!(list.patterns["one"].pre_outputs.is_empty());
    assert_eq!(
        list.patterns["one"].outputs,
        Some(BTreeMap::from([("backing".into(), 1.)]))
    );
    assert_eq!(
        applied(&deleted, &crate::difference(&deleted, &original))?,
        original
    );
    Ok(())
}

#[test]
fn independent_clips_can_share_a_plugin_if_concurrent_outputs_match() -> Result<()> {
    let mut score = studio();
    score["playlist"]["placements"]["low"]["track"] = json!("keys");
    let clip = &mut score["playlist"]["patterns"]["low"];
    clip["outputs"] = json!({"backing":1.});
    load(&score)?;
    for (field, setting) in [
        ("outputs", json!({})),
        ("outputs", json!({"drums":1.})),
        ("outputs", json!({"backing":0.3})),
        ("pre_outputs", json!(["backing"])),
    ] {
        let mut bad = score.clone();
        bad["playlist"]["patterns"]["low"][field] = setting;
        assert!(load(&bad).err().unwrap().to_string().contains("overlap"));
        bad["playlist"]["placements"]["low"]["mute"] = json!(true);
        load(&bad)?;
        bad["playlist"]["placements"]["low"]["mute"] = json!(false);
        bad["playlist"]["placements"]["low"]["tick"] = json!(2 * BAR);
        load(&bad)?;
    }
    for (field, setting) in [
        ("outputs", json!({"keys":1.})),
        ("outputs", json!({"missing":1.})),
        ("outputs", json!({"backing":-0.1})),
        ("pre_outputs", json!(["drums"])),
        ("graph_position", json!([0, 1000001])),
    ] {
        let mut bad = score.clone();
        bad["playlist"]["patterns"]["one"][field] = setting;
        assert!(load(&bad).is_err());
    }
    Ok(())
}

#[test]
fn creating_an_insert_and_its_first_cable_is_one_reversible_edit() -> Result<()> {
    let song = studio();
    let change = ConnectionChange {
        new_insert: Some("Insert".into()),
        from: Some("master".into()),
        ..Default::default()
    };
    let (id, edits) = connect_edits(&song, "keys", &change)?;
    assert_eq!(id, "insert");
    let routed = applied(&song, &edits)?;
    assert_eq!(routed["tracks"]["keys"]["outputs"], json!({&id:1.}));
    assert_eq!(routed["tracks"][&id]["name"], "Insert");
    assert_eq!(routed["tracks"][&id]["kind"], "bus");
    assert!(routed["tracks"][&id].get("insert").is_none());
    assert_eq!(routed["playlist"], song["playlist"]);
    assert_eq!(clip_rows(&routed)?, clip_rows(&song)?);
    assert_eq!(applied(&routed, &crate::difference(&routed, &song))?, song);

    let (second, edits) = connect_edits(&routed, "loop", &change)?;
    assert_eq!(second, "insert-2");
    let independent = applied(&routed, &edits)?;
    assert_eq!(independent["tracks"][&second]["name"], "Insert");
    assert_eq!(
        independent["tracks"]["loop"]["outputs"],
        json!({&second:1.})
    );
    assert_eq!(independent["tracks"]["keys"], routed["tracks"]["keys"]);

    let change = ConnectionChange {
        to: Some(id.clone()),
        from: Some(second),
        ..Default::default()
    };
    let (same, edits) = connect_edits(&independent, "loop", &change)?;
    let shared = applied(&independent, &edits)?;
    assert_eq!(same, id);
    assert_eq!(shared["tracks"]["loop"]["outputs"], json!({&id:1.}));
    Ok(())
}

#[test]
fn moving_a_cable_to_a_named_node_keeps_its_level_tap_and_automation() -> Result<()> {
    let mut song = nested();
    song["tracks"]["keys"]["pre_sends"] = json!(["verb"]);
    let lane = json!({"points":[[0,0.5],[960,0.2]]});
    song["playlist"]["automation"]["keys"]["output:verb"] = lane.clone();
    let (id, edits) = connect_edits(
        &song,
        "keys",
        &ConnectionChange {
            new_insert: Some("Wide Room".into()),
            from: Some("verb".into()),
            ..Default::default()
        },
    )?;
    let next = applied(&song, &edits)?;
    assert_eq!(id, "wide-room");
    assert_eq!(next["tracks"][&id]["name"], "Wide Room");
    assert_eq!(
        next["tracks"]["keys"]["outputs"],
        json!({"backing":1.,&id:0.5})
    );
    assert_eq!(next["tracks"]["keys"]["pre_outputs"], json!([id]));
    assert_eq!(
        next["playlist"]["automation"]["keys"],
        json!({"output:wide-room":lane})
    );
    assert_eq!(applied(&next, &crate::difference(&next, &song))?, song);
    Ok(())
}

#[test]
fn connections_require_an_existing_destination_or_a_new_bus_name() -> Result<()> {
    let song = nested();
    for (track, change) in [
        ("keys", json!({})),
        ("keys", json!({"new_insert":" "})),
        ("keys", json!({"new_insert":"Room","to":"verb"})),
        ("keys", json!({"new_insert":"Room","remove":true})),
        ("keys", json!({"new_insert":"Room","from":"missing"})),
        ("keys", json!({"to":"missing"})),
        ("master", json!({"new_insert":"Room"})),
        ("drums", json!({"to":"drums"})),
        ("drums", json!({"to":"snares"})),
    ] {
        let change: ConnectionChange = serde_json::from_value(change)?;
        assert!(
            connect_edits(&song, track, &change).is_err(),
            "{track} {change:?}"
        );
    }
    assert!(serde_json::from_value::<ConnectionChange>(json!({"insert":3})).is_err());
    Ok(())
}

#[test]
fn legacy_insert_numbers_are_inert_and_do_not_follow_new_nodes() -> Result<()> {
    let mut song = nested();
    song["tracks"]["verb"]["insert"] = json!(1);
    song["tracks"]["drums"]["insert"] = json!(1);
    song["tracks"]["verb"]["color"] = json!("#237abc");
    let mut live = load(&song)?;
    assert_eq!(Routes::read(&song), Routes::read(&nested()));
    let legacy = track_row(&song, "verb")?;
    assert!(serde_json::to_value(legacy)?.get("insert").is_none());
    let mut keys = Default::default();
    assert!(live
        .replay(
            [&json!({"path":["tracks","verb","insert"],"value":2})],
            &mut keys
        )
        .is_err());
    let list = Playlist::read(&song)?;
    let (id, add) = list.add_track_edits(
        &song,
        Some("wide"),
        "Wide",
        NewTrack::Bus,
        Some(0),
        Some("drums"),
    )?;
    let added = applied(&song, &add)?;
    assert_eq!(id, "wide");
    assert_eq!(
        added["tracks"][&id],
        json!({"kind":"bus","name":"Wide","position":0,"output":"drums"})
    );
    let moved = applied(&added, &move_track_edits(&added, "verb", 0)?)?;
    let list = Playlist::read(&moved)?;
    let (_, clone) = list.clone_track_edits(&moved, "verb", Some("copy"), None)?;
    let cloned = applied(&moved, &clone)?;
    assert!(cloned["tracks"]["copy"].get("insert").is_none());
    assert_eq!(cloned["tracks"]["copy"]["color"], "#237abc");
    let removed = applied(&moved, &list.delete_track_edits(&moved, "drums")?)?;
    assert_eq!(removed["tracks"]["verb"], moved["tracks"]["verb"]);
    assert!(removed["tracks"]["snares"].get("insert").is_none());
    Ok(())
}

#[test]
fn graph_positions_are_visual_reversible_and_follow_track_identity() -> Result<()> {
    let song = studio();
    let mut live = load(&song)?;
    let node = [12.5, -20.];
    let positions = Playlist::read(&song)?.graph_position_edits(&song, "master", Some(node))?;
    let mut keys = Default::default();
    let undo_master = live.replay(&positions, &mut keys)?;
    let master = live.authored();
    assert_eq!(
        master["playlist"]["graph_positions"],
        json!({"backing":node})
    );
    let list = Playlist::read(&master)?;
    assert!(list
        .graph_position_edits(&master, "backing", Some(node))?
        .is_empty());
    assert_eq!(
        applied(
            &master,
            &list.graph_position_edits(&master, "backing", None)?
        )?,
        song
    );
    let edit = list.graph_position_edits(&master, "drums", Some([40., 30.]))?;
    let undo_drums = live.replay(&edit, &mut keys)?;
    assert!(keys.is_empty());
    let positioned = live.authored();
    let list = Playlist::read(&positioned)?;
    assert_eq!(list.graph_positions["drums"], [40., 30.]);
    let (id, edits) = list.clone_track_edits(&positioned, "drums", None, None)?;
    let cloned = applied(&positioned, &edits)?;
    assert!(!Playlist::read(&cloned)?.graph_positions.contains_key(&id));
    let deleted = applied(&positioned, &list.delete_track_edits(&positioned, "drums")?)?;
    assert_eq!(
        deleted["playlist"]["graph_positions"],
        master["playlist"]["graph_positions"]
    );
    live.replay(&undo_drums, &mut keys)?;
    live.replay(&undo_master, &mut keys)?;
    assert_eq!(live.authored(), song);
    assert!(keys.is_empty());
    Ok(())
}

#[test]
fn invalid_graph_positions_are_rejected_by_editor_load_and_replay() -> Result<()> {
    let song = nested();
    let list = Playlist::read(&song)?;
    assert!(list
        .graph_position_edits(&song, "gone", Some([0., 0.]))
        .is_err());
    assert!(list
        .graph_position_edits(&song, "verb", Some([f32::NAN, 0.]))
        .is_err());
    let mut live = load(&song)?;
    let mut keys = Default::default();
    for edit in [
        json!({"path":["playlist","graph_positions"],"value":{"gone":[0,0]}}),
        json!({"path":["playlist","graph_positions"],"value":{"master":[0,0]}}),
        json!({"path":["playlist","graph_positions"],"value":{"keys":[0]}}),
        json!({"path":["playlist","graph_positions"],"value":{"verb":[1000001,0]}}),
    ] {
        assert!(
            load(&apply(&song, std::slice::from_ref(&edit))?).is_err(),
            "{edit}"
        );
        assert!(live.replay([&edit], &mut keys).is_err(), "{edit}");
        assert_eq!(live.authored(), song);
    }
    Ok(())
}
