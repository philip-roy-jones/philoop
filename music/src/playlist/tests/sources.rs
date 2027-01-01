use super::*;

#[test]
fn an_unplaced_pattern_keeps_notes_color_and_cables_without_affecting_playback() -> Result<()> {
    let song = studio();
    let list = Playlist::read(&song)?;
    let (id, edits) = list.add_pattern_edits(None, None)?;
    assert_eq!(id, "midi.1");
    let blank = applied(&song, &edits)?;
    let list = Playlist::read(&blank)?;
    assert_eq!(list.pattern_track(&id), Some(""));
    assert_eq!(list.patterns[&id].name, "MIDI clip 1");
    assert!(list.clips_of(&id).next().is_none());
    let source = format!("midi/{id}");
    let notes = BTreeMap::from([(
        "a".into(),
        Note {
            tick: BAR * 8,
            ..Default::default()
        },
    )]);
    assert!(list.note_edits(&source, &notes, &[]).is_err());
    let edits = list.part_note_edits(&blank, &source, Some("keys"), &notes, &[])?;
    let first = applied(&blank, &edits)?;
    let list = Playlist::read(&first)?;
    assert_eq!(list.note_source(&source)?, (id.as_str(), "keys"));
    let mut edits = list.part_note_edits(&first, &source, Some("sub"), &notes, &[])?;
    edits.extend(list.clip_edits(&source, Some("Chorus"), Some(Some("#aa8811")))?);
    edits.extend(list.graph_position_edits(&first, &source, Some([30., 25.]))?);
    edits.extend(
        connect_edits(
            &first,
            &source,
            &ConnectionChange {
                to: Some("drums".into()),
                from: Some("backing".into()),
                gain: Some(0.5),
                pre: Some(true),
                ..Default::default()
            },
        )?
        .1,
    );
    let ready = applied(&first, &edits)?;
    let list = Playlist::read(&ready)?;
    let pattern = &list.patterns[&id];
    assert_eq!(pattern.name, "Chorus");
    assert_eq!(pattern.color.as_deref(), Some("#aa8811"));
    assert_eq!(pattern.graph_position, Some([30., 25.]));
    assert_eq!(pattern.outputs.as_ref().unwrap()["drums"], 0.5);
    assert_eq!(pattern.pre_outputs, ["drums"]);
    assert_eq!(pattern.parts["sub"], notes);
    let original = load(&song)?;
    let silent = load(&ready)?;
    assert_eq!(original.frames, silent.frames);
    assert_eq!(original.raw["notes"], silent.raw["notes"]);
    assert_eq!(Routes::read(&song), Routes::read(&ready));
    assert!(!crate::mixer::has_pattern_outputs(&ready));
    assert_eq!(applied(&ready, &list.delete_pattern_edits(&id)?)?, song);
    Ok(())
}

#[test]
fn placing_and_removing_a_pattern_does_not_copy_or_trim_the_source() -> Result<()> {
    let mut song = studio();
    song["playlist"]["placements"]["low"]["offset"] = json!(240);
    song["playlist"]["placements"]["low"]["length"] = json!(540);
    song["playlist"]["placements"]["low"]["mute"] = json!(true);
    let list = Playlist::read(&song)?;
    assert!(list.delete_pattern_edits("low").is_err());
    assert!(list.note_source("midi/low").is_err());
    let kept = applied(&song, &list.delete_clip_edits("low")?)?;
    let list = Playlist::read(&kept)?;
    assert_eq!(list.pattern_track("low"), Some("sub"));
    let (id, edits) = list.place_pattern_edits("low", None, BAR, Some(21))?;
    let placed = applied(&kept, &edits)?;
    let list = Playlist::read(&placed)?;
    assert_eq!(list.pattern_track("low"), Some("sub"));
    assert!(placed["playlist"]["patterns"]["low"].get("track").is_none());
    let place = &list.placements[&id];
    assert_eq!(place.pattern, "low");
    assert_eq!(place.row, Some(21));
    assert_eq!(place.tick, BAR);
    assert_eq!(place.offset, 0);
    assert_eq!(place.length, None);
    assert!(!place.mute);
    let (next, edits) = list.place_pattern_edits("low", Some("last"), BAR * 2, None)?;
    let linked = applied(&placed, &edits)?;
    let list = Playlist::read(&linked)?;
    assert!(list.linked(&next));
    assert!(list.delete_pattern_edits("low").is_err());
    let again = applied(&linked, &list.delete_clip_edits(&id)?)?;
    let removed = applied(&again, &Playlist::read(&again)?.delete_clip_edits(&next)?)?;
    assert_eq!(removed, kept);
    assert_eq!(
        applied(&removed, &crate::difference(&removed, &song))?,
        song
    );
    Ok(())
}

#[test]
fn unplaced_sources_validate_instruments_and_promote_a_surviving_part() -> Result<()> {
    let song = studio();
    let kept = applied(&song, &Playlist::read(&song)?.delete_clip_edits("low")?)?;
    let list = Playlist::read(&kept)?;
    for track in ["", "loop", "missing", "drums"] {
        let mut invalid = kept.clone();
        invalid["playlist"]["patterns"]["low"]["track"] = json!(track);
        assert!(load(&invalid).is_err());
    }
    assert!(list
        .place_pattern_edits("low", Some("one"), 0, None)
        .is_err());
    assert!(list.place_pattern_edits("low", None, 0, Some(501)).is_err());
    let notes = BTreeMap::from([("other".into(), Note::default())]);
    let layered = applied(
        &kept,
        &list.part_note_edits(&kept, "midi/low", Some("kick"), &notes, &[])?,
    )?;
    let deleted = applied(
        &layered,
        &Playlist::read(&layered)?.delete_track_edits(&layered, "sub")?,
    )?;
    let list = Playlist::read(&deleted)?;
    assert_eq!(list.pattern_track("low"), Some("kick"));
    assert_eq!(list.patterns["low"].events, notes);
    let cleared = applied(&deleted, &list.delete_track_edits(&deleted, "kick")?)?;
    let list = Playlist::read(&cleared)?;
    assert_eq!(list.pattern_track("low"), Some(""));
    assert!(list.patterns["low"].events.is_empty());
    Ok(())
}
