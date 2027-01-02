use super::*;

/// The portable workspace stores its history position after the complete
/// base graph. Keep that row immutable in a large private working copy.
/// Moving the cursor then dirties just one small page in the edit transaction.
pub(super) const TABLE: &str = "CREATE TABLE working_cursor(slot INTEGER PRIMARY KEY CHECK(slot=1), origin INTEGER NOT NULL, position INTEGER NOT NULL)";

pub(super) const MIN_BYTES: usize = 1024 * 1024;

pub(super) fn detached(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='working_cursor')",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn position(db: &Transaction, original: i64) -> Result<i64> {
    if !detached(db)? {
        return Ok(original);
    }
    let (origin, pos): (i64, i64) = db.query_row(
        "SELECT origin,position FROM working_cursor WHERE slot=1 AND (SELECT count(*) FROM working_cursor)=1",
        [], |r| Ok((r.get(0)?,r.get(1)?)),
    )?;
    ensure!(origin == original && pos >= 0, "invalid working cursor");
    Ok(pos)
}

pub(crate) fn advance(db: &Transaction, pos: i64, separate: bool) -> Result<()> {
    let updated = if detached(db)? {
        db.execute("UPDATE working_cursor SET position=? WHERE slot=1", [pos])?
    } else if separate {
        db.execute_batch(TABLE)?;
        db.execute(
            "INSERT INTO working_cursor SELECT 1,cursor,? FROM workspace",
            [pos],
        )?
    } else {
        db.execute("UPDATE workspace SET cursor=?", [pos])?
    };
    ensure!(updated == 1, "workspace missing");
    Ok(())
}

/// A custom trigger could silently rewrite the graph, pins or receipts
/// outside of the changes recorded by this editor.
pub(super) fn check_triggers(db: &Transaction) -> Result<()> {
    let triggers: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger')",
        [],
        |r| r.get(0),
    )?;
    ensure!(!triggers, "Unexpected workspace triggers");
    Ok(())
}

/// Only modify the unpublished snapshot. Both layouts identify the same
/// revision and a portable copy must remain readable by older editors.
pub(super) fn pack(path: &Path) -> Result<()> {
    let mut db = admission::open(path, Access::Read)?;
    if !detached(&db)? {
        return Ok(());
    }
    let before = editor::stamp(&db.transaction()?)?;
    drop(db);
    let mut db = admission::open(path, Access::Write)?;
    // SAFETY: The unpublished copy is disposable until publish syncs the
    //   complete file. Never change journal mode on the working or saved song.
    db.execute_batch("PRAGMA journal_mode=MEMORY")?;
    let tx = db.transaction()?;
    check_triggers(&tx)?;
    let saved: i64 = tx.query_row("SELECT cursor FROM workspace", [], |r| r.get(0))?;
    let live = position(&tx, saved)?;
    tx.execute_batch("DROP TABLE working_cursor")?;
    advance(&tx, live, false)?;
    ensure!(
        editor::stamp(&tx)? == before,
        "working copy changed during snapshot"
    );
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(dir: &Path) -> Result<(ProjectEditor, SavedSong, Value)> {
        let path = dir.join("song.phlp");
        let working = dir.join("private.phlp");
        project(
            &path,
            json!({"op":"create","score":{
                "tempo":[[0,120]],"tracks":{"backing":{}},"playlist":{}
            }}),
        )?;
        Connection::open(&path)?.execute(
            "UPDATE workspace SET base=base||?",
            [" ".repeat(1024 * 1024)],
        )?;
        let editor = ProjectEditor::default();
        let (song, view, _) = editor.open_saved(&path, &working, "musician")?;
        let result = edit(&editor, song.working(), &view["token"], "track")?.unwrap();
        Ok((editor, song, result))
    }

    fn edit(editor: &ProjectEditor, path: &Path, token: &Value, op: &str) -> Result<Option<Value>> {
        editor.commit_delta(
            path,
            &json!({"op":op, "token":token, "operation_id":uuid::Uuid::new_v4().to_string()}),
            "musician",
            None,
            |_, _| {
                Ok(vec![
                    json!({"path":["tracks","backing","gain"],"value":0.5}),
                ])
            },
        )
    }

    #[test]
    fn switching_copies_retires_the_previous_writer_even_for_the_same_song() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir(&dir)?;
        let lock = std::fs::File::create_new(dir.join("session.lock"))?;
        lock.try_lock()?;
        let (editor, first, initial) = start(&dir)?;
        let path = first.working();
        let _lease = editor.start_working_journal(path)?;
        let current = edit(&editor, path, &initial["token"], "undo")?.unwrap();
        let saved = root.path().join("copy.phlp");
        copy_workspace(path, &saved)?;
        let other = root.path().join("new.phlp");
        let (_, view, _) = editor.open_saved(&saved, &other, "musician")?;
        assert_eq!(view["token"], current["token"]);
        let next = edit(&editor, &other, &view["token"], "redo")?.unwrap();
        assert_eq!(read(path, 0)?.0["token"], current["token"]);
        assert_eq!(read(&other, 0)?.0["token"], next["token"]);
        Ok(())
    }

    #[test]
    fn recovery_finishes_after_planning_before_the_first_write() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (editor, song, first) = start(dir.path())?;
        let path = song.working();
        let phase = std::cell::Cell::new(0);
        let next = editor.commit_delta_after(
            path,
            &json!({"op":"track","token":first["token"],"operation_id":uuid::Uuid::new_v4().to_string()}),
            "musician",
            None,
            &mut || {
                assert_eq!(phase.replace(2), 1);
                assert!(!admission::journal(path).exists());
            },
            |_, _| {
                assert_eq!(phase.replace(1), 0);
                Ok(vec![json!({"path":["tracks","backing","gain"],"value":0.25})])
            },
        )?.unwrap();
        assert_eq!(phase.get(), 2);
        let mut db = admission::open(path, Access::Read)?;
        assert_eq!(
            json!(editor::stamp(&db.transaction()?)?),
            next["checkpoint"]
        );
        Ok(())
    }

    #[test]
    fn journal_appends_and_adjacent_reversals_match_a_complete_read() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (editor, song, first) = start(dir.path())?;
        let path = song.working();
        let mut current = editor.commit_delta(
            path,
            &json!({"op":"track","token":first["token"],"operation_id":uuid::Uuid::new_v4().to_string()}),
            "musician",
            None,
            |_, _| Ok(vec![json!({"path":["tracks","backing","gain"],"value":0.25})]),
        )?.unwrap();
        for (action, gain) in [
            ("undo", json!(0.5)),
            ("undo", Value::Null),
            ("redo", json!(0.5)),
            ("redo", json!(0.25)),
        ] {
            current = edit(&editor, path, &current["token"], action)?.unwrap();
            let mut db = admission::open(path, Access::Read)?;
            let tx = db.transaction()?;
            assert_eq!(json!(editor::stamp(&tx)?), current["checkpoint"]);
            assert_eq!(
                admission::verify(&tx, 0)?.score["tracks"]["backing"]["gain"],
                gain
            );
        }
        Ok(())
    }

    #[test]
    fn same_token_same_size_fork_cannot_reuse_the_previous_inverse() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (editor, song, first) = start(dir.path())?;
        let path = song.working();
        let prior = path.metadata()?;
        let fork = dir.path().join("fork.phlp");
        std::fs::copy(path, &fork)?;
        Connection::open(&fork)?
            .execute("UPDATE changes SET actor='outsider' WHERE sequence=1", [])?;
        std::fs::copy(&fork, path)?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_modified(prior.modified()?)?;
        assert_eq!(path.metadata()?.len(), prior.len());
        assert!(edit(&editor, path, &first["token"], "undo")?.is_none());
        let view = read(path, 0)?.0;
        assert_eq!(view["token"], first["token"]);
        assert_eq!(view["score"]["tracks"]["backing"]["gain"], 0.5);
        Ok(())
    }

    #[test]
    fn a_live_writer_rechecks_the_base_after_a_peer_rewrites_the_same_revision() -> Result<()> {
        for rewrite in [
            "UPDATE workspace SET base=substr(base,1,length(base)-1)||char(9)",
            "UPDATE history SET score=score||' ' WHERE position=0",
        ] {
            let root = tempfile::tempdir()?;
            let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
            std::fs::create_dir(&dir)?;
            let lock = std::fs::File::create_new(dir.join("session.lock"))?;
            lock.try_lock()?;
            let (editor, song, mut current) = start(&dir)?;
            let path = song.working();
            let _journal = editor.start_working_journal(path)?;
            let mut peer = Connection::open(path)?;
            assert!(detached(&peer)?);
            assert_eq!(
                peer.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
                "wal"
            );
            for (op, gain) in [("undo", Value::Null), ("redo", json!(0.5))] {
                current = edit(&editor, path, &current["token"], op)?.unwrap();
                let tx = peer.transaction()?;
                assert_eq!(json!(editor::stamp(&tx)?), current["checkpoint"]);
                assert_eq!(
                    admission::verify(&tx, 0)?.score["tracks"]["backing"]["gain"],
                    gain
                );
            }
            assert_eq!(peer.execute(rewrite, [])?, 1);
            let changed = {
                let tx = peer.transaction()?;
                assert_eq!(token(&tx)?, current["token"]);
                editor::stamp(&tx)?
            };
            assert_ne!(json!(changed), current["checkpoint"]);
            assert!(edit(&editor, path, &current["token"], "undo")?.is_none());
            let tx = peer.transaction()?;
            assert_eq!(token(&tx)?, current["token"]);
            assert_eq!(editor::stamp(&tx)?, changed);
        }
        Ok(())
    }

    #[test]
    fn private_edits_do_not_rewrite_the_graph_and_publish_portable_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (editor, mut song, first) = start(dir.path())?;
        let work = song.working().to_owned();
        let undo = edit(&editor, &work, &first["token"], "undo")?.unwrap();
        let redo = edit(&editor, &work, &undo["token"], "redo")?.unwrap();
        let mut db = admission::open(&work, Access::Read)?;
        assert!(detached(&db)?);
        let frozen: i64 = db.query_row("SELECT cursor FROM workspace", [], |r| r.get(0))?;
        assert_eq!(frozen, 0);
        assert_eq!(position(&db.transaction()?, frozen)?, 3);
        drop(db);
        assert!(song.save_revision(Some(&first)).is_err());
        let saved = song.save_revision(Some(&redo))?;
        assert_eq!(saved["score"]["tracks"]["backing"]["gain"], 0.5);
        let copy = dir.path().join("copy.phlp");
        copy_workspace(&work, &copy)?;
        for portable in [song.path(), copy.as_path()] {
            let mut db = admission::open(portable, Access::Read)?;
            assert!(!detached(&db)?);
            let tx = db.transaction()?;
            assert_eq!(admission::verify(&tx, 0)?.position, 3);
            assert_eq!(json!(editor::stamp(&tx)?), redo["checkpoint"]);
        }
        assert!(detached(&admission::open(&work, Access::Read)?)?);
        Ok(())
    }

    #[test]
    fn a_trigger_cannot_replace_the_base_during_a_commit_or_snapshot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (editor, mut song, first) = start(dir.path())?;
        let db = Connection::open(song.working())?;
        db.execute_batch("CREATE TRIGGER rewrite AFTER INSERT ON changes BEGIN UPDATE workspace SET base=base||' '; END;")?;
        assert!(edit(&editor, song.working(), &first["token"], "undo").is_err());
        assert!(song.save_revision(Some(&first)).is_err());
        db.execute_batch("DROP TRIGGER rewrite")?;
        let saved = song.save_revision(Some(&first))?;
        assert_eq!(saved["token"], first["token"]);
        Ok(())
    }

    #[test]
    fn detached_cursor_detects_invalid_positions_and_base_changes() -> Result<()> {
        for corrupt in [
            "UPDATE working_cursor SET position=999",
            "UPDATE workspace SET cursor=99",
            "DELETE FROM working_cursor",
            "UPDATE history SET score='{}' WHERE position=0",
        ] {
            let dir = tempfile::tempdir()?;
            let (editor, mut song, first) = start(dir.path())?;
            Connection::open(song.working())?.execute(corrupt, [])?;
            assert!(!matches!(
                edit(&editor, song.working(), &first["token"], "undo"),
                Ok(Some(_))
            ));
            assert!(song.save_revision(Some(&first)).is_err());
            assert_eq!(
                read(song.path(), 0)?.0["score"]["tracks"]["backing"]["gain"],
                Value::Null
            );
        }
        Ok(())
    }
}
