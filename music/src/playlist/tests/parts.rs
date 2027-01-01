use super::*;

fn unassigned(score: &Value) -> Result<Value> {
    let (id, edits) = Playlist::read(score)?.add_empty_clip_edits(None, 0, None, None)?;
    assert_eq!(id, "midi.1");
    applied(score, &edits)
}

#[test]
fn unassigned_midi_clips_need_no_tracks_and_have_independent_names_and_cables() -> Result<()> {
    let song = unassigned(&json!({"tracks":{},"playlist":Playlist::default()}))?;
    assert!(song["playlist"]["placements"]["midi.1"]
        .get("track")
        .is_none());
    let list = Playlist::read(&song)?;
    let place = &list.placements["midi.1"];
    let pattern = &list.patterns["midi.1"];
    assert_eq!(pattern.name, "MIDI clip 1");
    assert_eq!(place.row, Some(1));
    assert_eq!(place.span_ticks(pattern, BAR), BAR);
    assert!(place.track.is_empty());
    assert_eq!(place.instruments(pattern).count(), 0);
    assert_eq!(place.routing_instrument(pattern), "");
    assert_eq!(
        pattern.routing(&song, "").0,
        BTreeMap::from([("backing".into(), 1.)])
    );
    let (_, edits) = connect_edits(
        &song,
        "midi/midi.1",
        &ConnectionChange {
            to: Some("backing".into()),
            gain: Some(0.5),
            ..Default::default()
        },
    )?;
    let routed = applied(&song, &edits)?;
    let (id, edits) = Playlist::read(&routed)?.add_empty_clip_edits(None, BAR, Some(BAR), None)?;
    assert_eq!(id, "midi.2");
    let more = applied(&routed, &edits)?;
    let list = Playlist::read(&more)?;
    assert_eq!(list.patterns[&id].name, "MIDI clip 2");
    assert_eq!(list.patterns["midi.1"].routing(&more, "").0["backing"], 0.5);
    assert_eq!(list.patterns[&id].routing(&more, "").0["backing"], 1.);
    assert!(load(&more)?.frames > load(&song)?.frames);
    Ok(())
}

#[test]
fn first_instrument_assigns_linked_clips_preserving_rows_and_notes() -> Result<()> {
    let song = unassigned(&studio())?;
    let list = Playlist::read(&song)?;
    let notes = BTreeMap::from([("n".into(), Note::default())]);
    assert!(list.note_edits("midi.1", &notes, &[]).is_err());
    assert!(list
        .part_note_edits(&song, "midi.1", Some("loop"), &notes, &[])
        .is_err());
    assert!(list
        .part_note_edits(&song, "midi.1", Some("keys"), &BTreeMap::new(), &[])?
        .is_empty());
    let song = applied(&song, &list.delete_track_edits(&song, "kick")?)?;
    let list = Playlist::read(&song)?;
    let (copy, mut edits) =
        list.duplicate_clip_edits(&song, "midi.1", None, None, None, true, BAR)?;
    edits.push(json!({"path":["playlist","placements",copy,"row"],"value":37}));
    let linked = applied(&song, &edits)?;
    let edits =
        Playlist::read(&linked)?.part_note_edits(&linked, &copy, Some("keys"), &notes, &[])?;
    let playing = applied(&linked, &edits)?;
    let list = Playlist::read(&playing)?;
    assert!(playing["playlist"]["patterns"]["midi.1"]
        .get("instruments")
        .is_none());
    assert_eq!(list.placements["midi.1"].row, Some(1));
    assert_eq!(list.placements[&copy].row, Some(37));
    for clip in ["midi.1", copy.as_str()] {
        let place = &list.placements[clip];
        assert_eq!(place.track, "keys");
        assert!(place.includes(&list.patterns["midi.1"], "keys"));
    }
    let live = load(&playing)?;
    assert!(live.raw["notes"]["@pattern/midi.1/n"].is_object());
    assert!(live.raw["notes"][format!("@pattern/{copy}/n")].is_object());
    assert_eq!(
        applied(&playing, &crate::difference(&playing, &linked))?,
        linked
    );
    let erased = applied(
        &playing,
        &list.note_edits(&copy, &BTreeMap::new(), &["n".into()])?,
    )?;
    let empty = Playlist::read(&erased)?;
    assert!(!empty.placements[&copy].includes(&empty.patterns["midi.1"], "keys"));
    let removed = applied(&erased, &empty.delete_track_edits(&erased, "keys")?)?;
    let kept = Playlist::read(&removed)?;
    assert!(kept.linked("midi.1"));
    assert!(kept.placements[&copy].track.is_empty());
    assert_eq!(kept.placements[&copy].row, Some(37));
    Ok(())
}

#[test]
fn unassigned_copies_can_move_slice_merge_or_pick_their_own_instrument() -> Result<()> {
    let song = unassigned(&studio())?;
    let list = Playlist::read(&song)?;
    let moved = applied(
        &song,
        &list.move_clip_edits(&song, "midi.1", Some(BAR), None)?,
    )?;
    assert!(Playlist::read(&moved)?.placements["midi.1"]
        .track
        .is_empty());
    let (right, edits) = list.slice_clip_edits("midi.1", BAR, STEP, None)?;
    let sliced = applied(&song, &edits)?;
    let (merged, edits) =
        Playlist::read(&sliced)?.merge_clips_edits(&["midi.1".into(), right], BAR, None)?;
    assert!(
        Playlist::read(&applied(&sliced, &edits)?)?.placements[&merged]
            .track
            .is_empty()
    );
    let (copy, edits) =
        list.duplicate_clip_edits(&song, "midi.1", None, None, Some("sub"), false, BAR)?;
    let independent = applied(&song, &edits)?;
    let next = Playlist::read(&independent)?;
    assert!(next.placements["midi.1"].track.is_empty());
    assert_eq!(next.placements[&copy].track, "sub");
    assert!(!next.placements[&copy].includes(&next.patterns[&copy], "sub"));
    let (merged, edits) = next.merge_clips_edits(&["midi.1".into(), copy], BAR, None)?;
    let joined = Playlist::read(&applied(&independent, &edits)?)?;
    assert_eq!(joined.placements[&merged].track, "sub");
    let (linked, edits) =
        list.duplicate_clip_edits(&song, "midi.1", None, None, Some("keys"), true, BAR)?;
    let next = Playlist::read(&applied(&song, &edits)?)?;
    assert_eq!(next.placements["midi.1"].track, "keys");
    assert_eq!(next.placements[&linked].track, "keys");
    Ok(())
}

#[test]
fn only_parts_with_notes_claim_routing_and_conflicts_are_atomic() -> Result<()> {
    let mut song = unassigned(&studio())?;
    song["playlist"]["patterns"]["midi.1"]["outputs"] = json!({"drums":1.});
    let notes = BTreeMap::from([("n".to_owned(), Note::default())]);
    let add = |score: &Value, track| {
        Playlist::read(score)?.part_note_edits(score, "midi.1", Some(track), &notes, &[])
    };
    load(&song)?;
    assert!(applied(&song, &add(&song, "keys")?).is_err());
    let playing = applied(&song, &add(&song, "kick")?)?;
    assert!(applied(&playing, &add(&playing, "sub")?).is_err());
    assert_eq!(Playlist::read(&playing)?.patterns["midi.1"].events, notes);
    let erased = applied(
        &playing,
        &Playlist::read(&playing)?.note_edits("midi.1", &BTreeMap::new(), &["n".into()])?,
    )?;
    let mut different = erased;
    different["playlist"]["patterns"]["midi.1"]["outputs"] = json!({});
    load(&different)?;
    assert!(applied(&different, &add(&different, "kick")?).is_err());
    Ok(())
}

fn add_part(score: &Value, track: &str, tick: u64) -> Result<Value> {
    let note = Note {
        tick,
        pitch: 43,
        ..Default::default()
    };
    let notes = BTreeMap::from([("a".to_owned(), note)]);
    let edits = Playlist::read(score)?.part_note_edits(score, "one", Some(track), &notes, &[])?;
    applied(score, &edits)
}

#[test]
fn independent_parts_share_timing_and_linked_copies_but_not_note_ids() -> Result<()> {
    let before = studio();
    let score = add_part(&add_part(&before, "sub", BAR)?, "kick", STEP)?;
    let list = Playlist::read(&score)?;
    let p = &list.patterns["one"];
    assert_eq!(p.instruments("keys").count(), 3);
    assert_eq!(p.all_notes().count(), 3);
    assert_eq!(p.part("keys", "keys").unwrap()["a"].pitch, 60);
    assert_eq!(p.part("keys", "sub").unwrap()["a"].pitch, 43);
    assert_eq!(p.length(BAR), BAR * 2);
    assert_eq!(list.placements["two"].span_ticks(p, BAR), BAR * 2);
    let live = load(&score)?;
    assert_eq!(live.frames, 288000);
    for (clip, start) in [("one", 0), ("two", 96000)] {
        assert_eq!(
            live.raw["notes"][format!("@pattern/{clip}/a")]["instrument"],
            "keys"
        );
        let sub = &live.raw["notes"][format!("@pattern/{clip}/sub/a")];
        assert_eq!(sub["instrument"], "sub");
        assert_eq!(sub["span"][0], start + 96000);
        assert_eq!(
            live.raw["clips"][format!("@pattern/{clip}/kick/a")]["track"],
            "kick"
        );
    }
    let mut changed = p.parts["sub"].clone();
    changed.get_mut("a").unwrap().pitch = 55;
    let edits = list.part_note_edits(&score, "two", Some("sub"), &changed, &[])?;
    let edited = applied(&score, &edits)?;
    assert_eq!(
        load(&edited)?.raw["notes"]["@pattern/one/sub/a"]["pitch"],
        55
    );
    let mut next = edited;
    for target in ["sub", "kick"] {
        let remove = Playlist::read(&next)?.part_note_edits(
            &next,
            "two",
            Some(target),
            &BTreeMap::new(),
            &["a".into()],
        )?;
        next = applied(&next, &remove)?;
    }
    assert_eq!(next, before);
    Ok(())
}

#[test]
fn swing_automation_mute_and_midi_export_belong_to_the_playing_instrument() -> Result<()> {
    let mut score = add_part(&studio(), "sub", STEP)?;
    score["playlist"]["patterns"]["one"]["events"]["a"]["tick"] = json!(STEP);
    score["playlist"]["swing"] = json!(0.5);
    score["tracks"]["keys"]["swing_mix"] = json!(0.);
    score["playlist"]["automation"] = json!({"sub":{"swing_mix":{"points":[[0,0.5]]}}});
    score["playlist"]["placements"]["two"]["mute"] = json!(true);
    let live = load(&score)?;
    let keys = crate::note_events(&score, 48000, live.frames, "keys")?;
    let sub = crate::note_events(&score, 48000, live.frames, "sub")?;
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0]["frame"], 6000);
    assert_eq!(sub[0]["frame"], 7000);
    assert_eq!(sub[0]["note_id"], "@pattern/one/sub/a");
    assert_eq!(sub[0]["midi"], json!([144, 43, 100]));
    assert_eq!(sub.len(), 4);
    score["playlist"]["patterns"]["one"]["parts"]["sub"]["a"]["mute"] = json!(true);
    assert_eq!(
        crate::note_events(&score, 48000, live.frames, "sub")?.len(),
        2
    );
    assert_eq!(
        crate::note_events(&score, 48000, live.frames, "keys")?,
        keys
    );
    Ok(())
}

#[test]
fn invalid_instruments_notes_and_link_collisions_are_rejected() -> Result<()> {
    let mut score = studio();
    for target in ["loop", "drums", "missing", "backing"] {
        assert!(add_part(&score, target, 0).is_err());
    }
    let list = Playlist::read(&score)?;
    let notes = BTreeMap::from([("a".to_owned(), Note::default())]);
    for primary in [None, Some("keys")] {
        assert_eq!(
            list.part_note_edits(&score, "one", primary, &notes, &[])?,
            list.note_edits("one", &notes, &[])?
        );
    }
    let extra = add_part(&score, "sub", 0)?;
    let parts = Playlist::read(&extra)?;
    assert!(parts
        .move_clip_edits(&extra, "two", None, Some("sub"))
        .is_err());
    assert!(parts
        .duplicate_clip_edits(&extra, "one", None, None, Some("sub"), true, BAR)
        .is_err());
    score["playlist"]["placements"]["two"]["track"] = json!("sub");
    assert!(add_part(&score, "sub", 0)
        .unwrap_err()
        .to_string()
        .contains("linked clip two"));
    for (target, value) in [
        ("sub", json!(notes)),
        ("loop", json!(notes)),
        ("keys", json!(notes)),
        ("kick", json!({})),
        (
            "kick",
            json!({"a":{"tick":0,"duration":0,"pitch":60,"velocity":127}}),
        ),
        ("kick", json!({"a/b":Note::default()})),
    ] {
        score["playlist"]["patterns"]["one"]["parts"] = json!({target:value});
        assert!(load(&score).is_err(), "{target}");
    }
    Ok(())
}

#[test]
fn split_merge_and_copy_keep_each_instruments_notes_separate() -> Result<()> {
    let score = add_part(&studio(), "sub", 960)?;
    let list = Playlist::read(&score)?;
    let (copy, edits) = list.duplicate_clip_edits(&score, "one", None, None, None, false, BAR)?;
    let copied = Playlist::read(&applied(&score, &edits)?)?;
    assert_eq!(copied.patterns[&copy], list.patterns["one"]);
    assert!(!copied.linked(&copy));
    let (right, edits) = list.slice_clip_edits("one", BAR, 720, None)?;
    let sliced = applied(&score, &edits)?;
    let next = Playlist::read(&sliced)?;
    let raw = load(&sliced)?.raw;
    assert!(raw["notes"].get("@pattern/one/sub/a").is_none());
    assert_eq!(
        raw["notes"][format!("@pattern/{right}/sub/a")]["span"][0],
        24000
    );
    let (merged, edits) =
        next.merge_clips_edits(&[right, "one".into(), "hit".into()], BAR, None)?;
    let joined = Playlist::read(&applied(&sliced, &edits)?)?;
    let p = &joined.patterns[&merged];
    assert_eq!(joined.placements[&merged].track, "kick");
    assert_eq!(p.all_notes().count(), 3);
    assert_eq!(p.parts["keys"]["n0"], list.patterns["one"].events["a"]);
    assert_eq!(p.parts["sub"]["n0"], list.patterns["one"].parts["sub"]["a"]);
    assert_eq!(joined.patterns["one"], list.patterns["one"]);
    Ok(())
}

#[test]
fn deleting_or_cloning_an_instrument_keeps_other_parts_playing_once() -> Result<()> {
    let score = add_part(&studio(), "sub", 960)?;
    let list = Playlist::read(&score)?;
    for id in ["keys", "sub"] {
        let (copy, edits) = list.clone_track_edits(&score, id, None, None)?;
        let cloned = applied(&score, &edits)?;
        let notes = load(&cloned)?.raw["notes"].clone();
        let count = |key: &str| {
            notes
                .as_object()
                .unwrap()
                .values()
                .filter(|n| n["instrument"] == key)
                .count()
        };
        assert_eq!(count("keys"), 2);
        assert_eq!(count("sub"), 3);
        assert_eq!(count(&copy), count(id));
        let removed = applied(&score, &list.delete_track_edits(&score, id)?)?;
        let next = Playlist::read(&removed)?;
        let other = if id == "keys" { "sub" } else { "keys" };
        assert!(next.linked("one"));
        assert_eq!(next.placements["one"].track, other);
        assert_eq!(next.placements["two"].track, other);
        assert!(next.patterns["one"].parts.is_empty());
        assert_eq!(
            &next.patterns["one"].events,
            list.patterns["one"].part("keys", other).unwrap()
        );
        assert_eq!(
            applied(&removed, &crate::difference(&removed, &score))?,
            score
        );
    }
    let mut mixed = score;
    mixed["playlist"]["placements"]["two"]["track"] = json!("kick");
    let removed = applied(
        &mixed,
        &Playlist::read(&mixed)?.delete_track_edits(&mixed, "keys")?,
    )?;
    let promoted = Playlist::read(&removed)?;
    assert!(!promoted.linked("one"));
    assert_eq!(promoted.placements["one"].track, "sub");
    assert_eq!(promoted.placements["two"].track, "kick");
    assert!(promoted.patterns["one"].parts.contains_key("sub"));
    Ok(())
}
