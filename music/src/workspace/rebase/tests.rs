use super::*;
use crate::{apply_edits, project, ConcurrentEdit};
use serde_json::json;

fn score() -> Value {
    json!({
        "tempo":[[0,120]],
        "tracks":{"piano":{"kind":"instrument","name":"Piano","position":0}},
        "playlist":{
            "samplers":{"piano":{"frames":0}},
            "patterns":{"keys":{"name":"Keys","events":{
                "first":{"tick":0,"duration":240,"velocity":75,"pitch":60}
            }}},
            "placements":{"verse":{"pattern":"keys","tick":0,"track":"piano"}}
        }
    })
}

#[test]
fn compact_receipts_replay_validate_and_bind_saves_to_the_actual_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let dest = dir.path().join("copy.phlp");
    let original = project(&db, json!({"op":"create","score":score()}))?;
    let editor = crate::ProjectEditor::default();
    let submit = |token: &Value, op: &str, edits: Vec<Value>| {
        editor.commit_delta(
            &db,
            &json!({"op":op,"token":token,"operation_id":uuid::Uuid::new_v4().to_string()}),
            "musician",
            Some(&original),
            |_, _| Ok(edits),
        )
    };
    let first = |pitch| json!({"path":["playlist","patterns","keys","events","first","pitch"],"value":pitch});
    assert!(submit(&original["token"], "notes", vec![first(128)]).is_err());
    let changed = submit(&original["token"], "notes", vec![first(65)])?.unwrap();
    let entry = json!({"path":["playlist","patterns","keys","events","added"],
        "value":{"pitch":61,"velocity":100,"tick":5000,"duration":240}});
    let added = submit(&changed["token"], "notes", vec![entry.clone()])?.unwrap();
    let read = |receipt: &Value| edit_base(&db, string(receipt, "token")?, "musician");
    let actual = read(&added)?;
    let expected = apply_edits(&score(), &[first(65), entry])?;
    assert_eq!(actual["score"], expected);
    assert_eq!(actual["frames"], added["frames"]);
    let request = json!({"token":added["token"],"checkpoint":changed["checkpoint"]});
    assert!(crate::SavedSong::save_as_revision(&db, &dest, Some(&request)).is_err());
    assert!(!dest.exists());
    let (saved, _) = crate::SavedSong::save_as_revision(&db, &dest, Some(&added))?;
    assert_eq!(actual["digest"], saved["digest"]);
    let undo = submit(&added["token"], "undo", vec![])?.unwrap();
    assert_eq!(read(&undo)?["score"], apply_edits(&score(), &[first(65)])?);
    let restored = submit(&undo["token"], "undo", vec![])?.unwrap();
    assert_eq!(restored["restored"], true);
    assert_eq!(read(&restored)?["score"], original["score"]);
    let redo = submit(&restored["token"], "redo", vec![])?.unwrap();
    assert_eq!(read(&redo)?["score"], read(&undo)?["score"]);
    Ok(())
}

#[test]
fn live_note_edits_match_verified_replay_and_reject_a_changed_checkpoint() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let original = project(&db, json!({"op":"create","score":score()}))?;
    let editor = crate::ProjectEditor::default();
    let mut token = string(&original, "token")?.to_owned();
    let path = json!(["playlist", "patterns", "keys", "events", "first", "pitch"]);
    let edit = |expected: &str, pitch| {
        editor.project(
            &db,
            json!({
                "op":"edit","actor":"musician","expected":expected,
                "edits":[{"path":path,"value":pitch}]
            }),
        )
    };
    for pitch in 61..65 {
        let cached = editor.edit_base(&db, &token, "musician")?;
        assert_eq!(*cached, edit_base(&db, &token, "musician")?);
        assert!(std::sync::Arc::ptr_eq(
            &cached,
            &editor.edit_base(&db, &token, "musician")?
        ));
        let receipt = edit(&token, pitch)?;
        token = string(&receipt, "token")?.to_owned();
        let latest = editor.edit_base(&db, &token, "musician")?;
        assert_eq!(*latest, edit_base(&db, &token, "musician")?);
    }
    let sql = rusqlite::Connection::open(&db)?;
    let checkpoints: i64 = sql.query_row(
        "SELECT count(*) FROM history WHERE position>0 AND substr(score,1,1)='['",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(checkpoints, 4);
    sql.execute("UPDATE history SET score='[]' WHERE position=1", [])?;
    assert!(edit(&token, 65).unwrap_err().is::<ConcurrentEdit>());
    assert!(editor.edit_base(&db, &token, "musician").is_err());
    Ok(())
}

#[test]
fn placement_row_preserves_a_new_start_and_trim() -> Result<()> {
    let before = score();
    let mut current = before.clone();
    let clip = &mut current["playlist"]["placements"]["verse"];
    clip["tick"] = json!(15360);
    clip["offset"] = json!(3);
    let placement = json!({"path":["playlist","placements","verse"],
        "value":{"pattern":"keys","tick":0,"track":"piano","row":1}});
    let edits = rebase_score(&before, &current, &[placement], &json!({"op":"arrange"}))?;
    assert_eq!(
        edits,
        [json!({"path":["playlist","placements","verse","row"],"value":1})]
    );
    Ok(())
}

#[test]
fn same_move_is_already_done_but_two_new_clips_need_distinct_ids() -> Result<()> {
    let before = score();
    let place = &before["playlist"]["placements"]["verse"];
    let create = json!({"path":["playlist","placements","second"],"value":place});
    let current = apply_edits(&before, std::slice::from_ref(&create))?;
    let err = rebase_score(
        &before,
        &current,
        &[create],
        &json!({"op":"duplicate_clip","clip":"verse"}),
    )
    .unwrap_err();
    assert!(err.to_string().contains("Choose a new ID"), "{err}");
    let row = json!({"path":["playlist","placements","verse","row"],"value":2});
    let moved = apply_edits(&before, std::slice::from_ref(&row))?;
    assert!(rebase_score(&before, &moved, &[row], &json!({"op":"arrange"}))?.is_empty());
    Ok(())
}

#[test]
fn independent_fields_and_new_notes_merge_but_overlap_and_relink_fail() -> Result<()> {
    let before = score();
    let mut current = before.clone();
    let mut note = before["playlist"]["patterns"]["keys"]["events"]["first"].clone();
    let events = &mut current["playlist"]["patterns"]["keys"]["events"];
    events["first"]["pitch"] = json!(65);
    events["peer"] = note.clone();
    let cmd = json!({"op":"notes","clip":"verse"});
    note["velocity"] = json!(112);
    let mut edit = json!({"path":["playlist","patterns","keys","events","first"],"value":note});
    let added = json!({"path":["playlist","patterns","keys","events","another"],"value":note});
    let merged = rebase_score(&before, &current, &[edit.clone(), added], &cmd)?;
    let result = apply_edits(&current, &merged)?;
    let events = &result["playlist"]["patterns"]["keys"]["events"];
    assert_eq!(events["first"]["pitch"], 65);
    assert_eq!(events["first"]["velocity"], 112);
    assert_eq!(events.as_object().unwrap().len(), 3);
    let try_one = |score: &Value, e: &Value, cmd: &Value| {
        rebase_score(&before, score, std::slice::from_ref(e), cmd)
    };
    assert!(try_one(&current, &edit, &json!({"op":"unlink_clip","clip":"verse"})).is_err());
    edit["value"]["pitch"] = json!(62);
    let conflict = try_one(&current, &edit, &cmd).unwrap_err().to_string();
    assert!(conflict.contains("first / pitch"), "{conflict}");
    edit["value"]["pitch"] = json!(60);
    current["playlist"]["placements"]["verse"]["pattern"] = json!("new");
    assert!(try_one(&current, &edit, &cmd).is_err());
    Ok(())
}

#[test]
fn concurrent_first_parts_keep_both_note_maps_and_reject_id_collisions() -> Result<()> {
    let before = score();
    let note = &before["playlist"]["patterns"]["keys"]["events"]["first"];
    let mut current = before.clone();
    current["playlist"]["patterns"]["keys"]["parts"] = json!({"bass":{"a":note}});
    let add = |key: &str| {
        let edit = json!({"path":["playlist","patterns","keys","parts"],
            "value":{"bass":{key:{"pitch":33,"velocity":64,"duration":240,"tick":0}}}});
        rebase_score(
            &before,
            &current,
            &[edit],
            &json!({"op":"notes","clip":"verse"}),
        )
    };
    let merged = apply_edits(&current, &add("b")?)?;
    assert_eq!(
        merged["playlist"]["patterns"]["keys"]["parts"]["bass"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert!(add("a").is_err());
    Ok(())
}

#[test]
fn plugin_knobs_are_independent_but_the_plugin_must_match() -> Result<()> {
    let spec = json!({"op":"pact","files":{"plugin":"tone.pact"},"params":{"gain":1,"cutoff":60}});
    let before = json!({"instruments":{"lead":spec}});
    let mut current = before.clone();
    current["instruments"]["lead"]["params"]["cutoff"] = json!(80);
    let set = |current: &Value| {
        rebase_score(
            &before,
            current,
            &[json!({"path":["instruments","lead","params"],"value":{"gain":0,"cutoff":60}})],
            &json!({"op":"plugin_set","track":"lead","params":{"gain":0}}),
        )
    };
    let merged = apply_edits(&current, &set(&current)?)?;
    assert_eq!(
        merged["instruments"]["lead"]["params"],
        json!({"gain":0,"cutoff":80})
    );
    current["instruments"]["lead"]["files"]["plugin"] = json!("organ.pact");
    assert!(set(&current).is_err());
    Ok(())
}

#[test]
fn watching_a_field_allows_sibling_edits_but_watching_the_whole_note_conflicts() -> Result<()> {
    let before = score();
    let mut current = before.clone();
    current["playlist"]["patterns"]["keys"]["events"]["first"]["pitch"] = json!(64);
    let pan = json!({"path":["tracks","piano","pan"],"value":0.5});
    let mut cmd = json!({"op":"edit","watch":[
        ["tempo"],["playlist","patterns","keys","events","first","velocity"]
    ]});
    let edits = std::slice::from_ref(&pan);
    let rebase = |cmd: &Value| rebase_score(&before, &current, edits, cmd);
    assert_eq!(rebase(&cmd)?, edits);
    cmd["watch"][1].as_array_mut().unwrap().pop();
    let conflict = rebase(&cmd).unwrap_err().to_string();
    assert!(conflict.contains("events / first"), "{conflict}");
    Ok(())
}

#[test]
fn history_rejects_reused_ids_and_wrong_songs_and_exact_commit_still_guards_races() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let original = project(&db, json!({"op":"create","score":score()}))?;
    let token = string(&original, "token")?;
    assert_eq!(edit_base(&db, token, "agent")?["score"], original["score"]);
    assert!(edit_base(&db, "other.0", "agent").is_err());
    assert!(edit_base(&db, &format!("{token}1"), "agent").is_err());
    let write = |view: &Value, edit: Value| {
        project(
            &db,
            json!({"op":"edit","actor":"musician",
        "expected":view["token"],"edits":[edit]}),
        )
    };
    let path = json!(["playlist", "patterns", "keys", "events", "first"]);
    let removed = write(&original, json!({"path":path}))?;
    let latest = write(
        &removed,
        json!({"path":path,
        "value":original["score"]["playlist"]["patterns"]["keys"]["events"]["first"]}),
    )?;
    let stale = edit_base(&db, string(&removed, "token")?, "agent")?;
    assert_eq!(stale["digest"], removed["digest"]);
    let change =
        json!({"path":["playlist","patterns","keys","events","first","velocity"],"value":42});
    let command = json!({"op":"notes","clip":"verse"});
    let rebase = |v: &Value| {
        rebase_edits(
            &db,
            &original,
            v,
            std::slice::from_ref(&change),
            &command,
            true,
        )
    };
    assert!(rebase(&removed).is_err());
    assert!(rebase(&latest).unwrap_err().to_string().contains("first"));
    assert!(rebase_edits(
        &db,
        &original,
        &latest,
        &[json!({"path":["tracks","piano","pan"],"value":0.5})],
        &json!({"op":"edit","watch":[["playlist","patterns","keys"]]}),
        true
    )
    .is_err());
    let delete_parent = json!({"path":["playlist","patterns","keys"]});
    assert!(rebase_edits(
        &db,
        &original,
        &latest,
        &[delete_parent],
        &json!({"op":"edit"}),
        true
    )
    .is_err());
    assert!(write(&original, change).unwrap_err().is::<ConcurrentEdit>());
    Ok(())
}

#[test]
fn a_musician_can_supersede_an_agent_knob_but_not_another_musician() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("song.phlp");
    let original = project(&db, json!({"op":"create","score":score()}))?;
    let edit = |pan: f64| json!({"path":["tracks","piano","pan"],"value":pan});
    let write = |v: &Value, actor: &str, pan: f64| {
        project(
            &db,
            json!({
                "op":"edit","expected":v["token"],"actor":actor,"edits":[edit(pan)]
            }),
        )
    };
    let agent = write(&original, "agent/session", 0.4)?;
    let rebase = |v: &Value, musician: bool| {
        rebase_edits(
            &db,
            &original,
            v,
            &[edit(0.2)],
            &json!({"op":"track","track":"piano","pan":0.2}),
            musician,
        )
    };
    assert!(rebase(&agent, false).is_err());
    assert_eq!(rebase(&agent, true)?, [edit(0.2)]);
    let local = write(&agent, "musician", 0.6)?;
    assert!(rebase(&local, true).is_err());
    let other = write(&local, "agent", 0.8)?;
    assert!(rebase(&other, true).is_err());
    Ok(())
}

#[test]
fn a_lane_takes_a_name_from_one_writer_and_a_mute_from_another() -> Result<()> {
    let before = score();
    let mut current = before.clone();
    current["playlist"]["rows"] = json!({"3":{"mute":true},"8":{"solo":true}});
    let name = [json!({"path":["playlist","rows","3"],"value":{"name":"Drums"}})];
    let command = json!({"op":"lane","row":3,"name":"Drums"});
    assert_eq!(
        rebase_score(&before, &current, &name, &command)?,
        [json!({"path":["playlist","rows","3","name"],"value":"Drums"})]
    );
    current["playlist"]["rows"]["3"]["name"] = json!("Bass");
    let conflict = rebase_score(&before, &current, &name, &command).unwrap_err();
    assert!(
        conflict.to_string().contains("rows / 3 / name"),
        "{conflict}"
    );
    Ok(())
}

#[test]
fn a_musicians_lane_light_wins_over_an_agents() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = score();
    song["playlist"]["rows"] = json!({"3":{"name":"Drums"}});
    for field in ["mute", "solo"] {
        let db = dir.path().join(format!("{field}.phlp"));
        let original = project(&db, json!({"op":"create","score":song}))?;
        let edit = |on: bool| json!({"path":["playlist","rows","3",field],"value":on});
        let agent = project(
            &db,
            json!({"op":"edit","expected":original["token"],"actor":"agent","edits":[edit(false)]}),
        )?;
        let rebase = |musician: bool| {
            rebase_edits(
                &db,
                &original,
                &agent,
                &[edit(true)],
                &json!({"op":"lane","row":3,(field):true}),
                musician,
            )
        };
        assert!(rebase(false).is_err(), "{field}");
        assert_eq!(rebase(true)?, [edit(true)]);
    }
    Ok(())
}

#[test]
fn clips_added_at_once_both_go_on_top_and_the_last_move_of_a_card_wins() -> Result<()> {
    let before = score();
    let riff = &before["playlist"]["patterns"]["keys"];
    let add = |id: &str| [json!({"path":["playlist","patterns",id],"value":riff})];
    let current = apply_edits(&before, &add("theirs"))?;
    let command = json!({"op":"add_pattern","id":"mine"});
    let merged = rebase_score(&before, &current, &add("mine"), &command)?;
    assert_eq!(merged, add("mine"));
    let both = apply_edits(&current, &merged)?;
    assert_eq!(
        both["playlist"]["picker"],
        json!({"midi:theirs":1,"midi:mine":2})
    );

    let place = |number: u64| [json!({"path":["playlist","picker","midi:keys"],"value":number})];
    let command = json!({"op":"move_card","card":"midi:keys"});
    for (base, current) in [
        (&before, &both),
        (&both, &before),
        (&both, &apply_edits(&both, &place(5))?),
    ] {
        let merged = rebase_score(base, current, &place(9), &command)?;
        assert_eq!(merged, place(9));
        let next = apply_edits(current, &merged)?;
        assert_eq!(next["playlist"]["picker"]["midi:keys"], 9);
    }
    Ok(())
}
