use super::*;

pub(crate) const TABLES: &str = "CREATE TABLE workspace(identity TEXT,base TEXT NOT NULL,base_files TEXT NOT NULL,cursor INTEGER);
    CREATE TABLE history(position INTEGER PRIMARY KEY,sequence INTEGER UNIQUE NOT NULL,score TEXT NOT NULL);
    CREATE TABLE files(name TEXT PRIMARY KEY,digest TEXT NOT NULL);
    CREATE TABLE changes(sequence INTEGER PRIMARY KEY,action TEXT,actor TEXT,gesture TEXT,edits TEXT);
    CREATE TABLE evidence(digest TEXT,part INTEGER,data BLOB,PRIMARY KEY(digest,part));
    CREATE TABLE operations(id TEXT PRIMARY KEY,sequence INTEGER UNIQUE NOT NULL,actor TEXT NOT NULL,action TEXT NOT NULL,target TEXT NOT NULL,edits TEXT NOT NULL,inverse TEXT NOT NULL);
    CREATE TABLE sound_inverses(sequence INTEGER PRIMARY KEY, inverse TEXT NOT NULL);
    CREATE TABLE playlist_reversals(sequence INTEGER PRIMARY KEY, target INTEGER NOT NULL);";

pub(crate) fn schema(db: &Connection, name: &str) -> Result<()> {
    let mut q = db.prepare(&format!(
        "SELECT sql FROM {name}.sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
    ))?;
    let mut tables = q
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    tables.remove(cursor::TABLE);
    ensure!(
        tables.iter().map(String::as_str).collect::<BTreeSet<_>>()
            == TABLES.split_terminator(';').map(str::trim).collect(),
        "Incomplete {} schema",
        store::SCHEMA
    );
    Ok(())
}

pub(crate) struct Verified {
    pub identity: String,
    pub last: u64,
    pub origin: Arc<Value>,
    pub pins: Value,
    pub score: Value,
    pub position: i64,
    pub end: i64,
}

/// Note edits cannot create an instrument, pattern or part. Preserve every
/// parent and the complete touched events, including absence on insert/delete.
pub fn note_rows(score: &Value, edits: &[Value]) -> Option<Value> {
    if edits.is_empty() || !edits.iter().all(crate::is_note_edit) {
        return None;
    }
    let mut rows = json!({});
    for edit in edits {
        let path = edit["path"].as_array()?;
        let event = if path[3] == "parts" { 5 } else { 4 };
        let mut source = score;
        let mut dest = &mut rows;
        for key in &path[..event] {
            let key = key.as_str()?;
            source = source.get(key)?;
            source.as_object()?;
            dest = dest
                .as_object_mut()?
                .entry(key)
                .or_insert_with(|| json!({}));
        }
        let key = path[event].as_str()?;
        if let Some(note) = source.get(key) {
            dest[key] = note.clone();
        }
    }
    Some(rows)
}

pub(crate) fn touched(score: &Value, edits: &[Value]) -> Result<Value> {
    if let Some(rows) = note_rows(score, edits) {
        return Ok(rows);
    }
    let timing = crate::playlist::timing_edits(score, edits);
    let mut rows = json!({});
    for edit in edits {
        let path = &edit["path"];
        let kind = path[0].as_str().context("missing receipt path")?;
        if timing && kind == "playlist" {
            let id = path[2].as_str().context("Expected a placement")?;
            rows["playlist"]["placements"][id] = score["playlist"]["placements"][id].clone();
            continue;
        }
        let Some(collection) = score.get(kind) else {
            continue;
        };
        if let Some(id) = path[1].as_str() {
            if rows.get(kind).is_none() {
                rows[kind] = json!({});
            }
            if let Some(row) = collection.get(id) {
                if rows[kind].get(id).is_none() {
                    rows[kind][id] = row.clone();
                }
            }
        } else {
            rows[kind] = collection.clone();
        }
    }
    Ok(rows)
}

pub(crate) fn verify(tx: &Transaction, shift: i64) -> Result<Verified> {
    verify_at(tx, shift, None)
}

/// Select an edit's original score during the same verified replay, including
/// revisions that no longer have a checkpoint after undo or a grouped gesture.
pub(super) fn verify_at(tx: &Transaction, shift: i64, expected: Option<&str>) -> Result<Verified> {
    let (identity, last) = store::head(tx)?;
    let revision = expected
        .map(|token| rebase::sequence(token, &identity, last))
        .transpose()?;
    ensure!(
        identity.len() == 32 && identity.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid workspace identity"
    );
    let (base_json, base_files_json, cursor, end, count): (String, String, i64, i64, i64) = tx
        .query_row(
            "SELECT base,base_files,cursor,(SELECT max(position) FROM history),(SELECT count(*) FROM history) FROM workspace WHERE (SELECT count(*) FROM workspace)=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
    let cursor = cursor::position(tx, cursor)?;
    ensure!(
        cursor >= 0 && cursor <= end && end.checked_add(1) == Some(count),
        "invalid history cursor"
    );
    let position = cursor
        .checked_add(shift)
        .filter(|p| (0..=end).contains(p))
        .context("nothing to undo or redo")?;
    let origin = revision::base_view(base_json, base_files_json)?;
    let pins = evidence::pins(tx)?;
    for (name, hash) in object(&origin["files"])? {
        ensure!(&pins[name] == hash, "workspace base pin changed: {name}");
    }
    let mut score = origin["score"].clone();
    let mut next = 0;
    let mut selected = None;
    let mut current = None;
    let mut current_is_last = false;
    let mut select_last = revision == Some(last);
    let mut query = tx.prepare(
        "SELECT c.seq,c.edits,h.position,h.score,i.inverse FROM
    (SELECT 0 AS seq,'[]' AS edits UNION ALL SELECT sequence,edits FROM changes) c
    LEFT JOIN history h ON h.sequence=c.seq
    LEFT JOIN sound_inverses i ON i.sequence=c.seq ORDER BY c.seq",
    )?;
    let mut rows = query.query([])?;
    for seq in 0..=last {
        let row = rows.next()?.context("missing history")?;
        ensure!(row.get::<_, u64>(0)? == seq, "history gap");
        let edits: Vec<Value> = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let inverse = row.get::<_, Option<String>>(4)?;
        let before = inverse
            .as_ref()
            .map(|_| touched(&score, &edits))
            .transpose()?;
        apply(&mut score, &edits)?;
        if let (Some(before), Some(encoded)) = (before, inverse) {
            let after = touched(&score, &edits)?;
            let prior: Vec<Value> = serde_json::from_str(&encoded)?;
            ensure!(
                seq > 0
                    && difference(&before, &after) == edits
                    && difference(&after, &before) == prior,
                "sound receipt differs from revision {seq}"
            );
        } else {
            ensure!(
                seq == 0 || score.get("playlist").is_none(),
                "missing Playlist receipt for revision {seq}"
            );
        }
        if let Some(pos) = row.get::<_, Option<i64>>(2)? {
            ensure!(
                pos == next && (pos == 0) == (seq == 0),
                "invalid history position"
            );
            next += 1;
            let encoded = row.get_ref(3)?.as_str()?;
            if seq != 0 || encoded != serde_json::to_string(&score)? {
                let saved: Value = serde_json::from_str(encoded)?;
                ensure!(
                    if saved.is_array() {
                        seq > 0 && saved.as_array() == Some(&edits)
                    } else {
                        saved == score
                    },
                    "checkpoint differs from revision {seq}"
                );
            }
            if pos == cursor {
                current_is_last = seq == last;
                current = (!current_is_last).then(|| score.clone());
            }
            if revision.is_none() && pos == position {
                select_last = seq == last;
                selected = (!select_last).then(|| score.clone());
            }
        }
        if revision == Some(seq) && seq != last {
            selected = Some(score.clone());
        }
    }
    ensure!(
        rows.next()?.is_none()
            && next == count
            && (current_is_last || current.as_ref() == Some(&score)),
        "history differs from current revision"
    );
    Ok(Verified {
        identity,
        last,
        origin,
        pins,
        score: if select_last {
            score
        } else {
            selected.context("missing revision")?
        },
        position,
        end,
    })
}

fn probe(path: &Path, access: Access) -> Result<Connection> {
    let live = store::check_header(path)?;
    let mode = if access == Access::Write && !live {
        Access::Read
    } else {
        access
    };
    let db = open_database(path, mode)?;
    if live {
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )?;
    }
    store::check_schema(&db, "main")?;
    Ok(db)
}

pub(super) fn journal(path: &Path) -> PathBuf {
    let mut file = path.as_os_str().to_os_string();
    file.push("-journal");
    file.into()
}

// EXTERNAL: A read-only connection cannot roll back a hot journal. Validate the
//   recovered copy first, resolving immutable inputs beside the original.
//   Leave the original rollback to SQLite under its own locking protocol.
pub(crate) fn open(path: &Path, access: Access) -> Result<Connection> {
    graph::editable(path)?;
    let read = match store::retry_journal(|| probe(path, access)) {
        Ok(db) => db,
        Err(e) if store::needs_rollback(&e) => {
            use std::io::Read;
            let mut magic = [0; 8];
            std::fs::File::open(journal(path))?.read_exact(&mut magic)?;
            ensure!(
                magic == [0xd9, 0xd5, 5, 0xf9, 0x20, 0xa1, 0x63, 0xd7],
                "Unsupported journal. Preserve the original workspace."
            );
            let temp = tempfile::tempdir()?;
            let copy = temp.path().join("recovery.phlp");
            std::fs::copy(path, &copy)?;
            std::fs::copy(journal(path), journal(&copy))?;
            let mut candidate = open_database(&copy, Access::Write)?;
            verify(&candidate.transaction()?, 0)?;
            store::check_header(path)?;
            store::check_schema(&open_database(path, Access::Write)?, "main")?;
            probe(path, access)?
        }
        Err(e) => return Err(e),
    };
    if access != Access::Write || !read.is_readonly("main")? {
        return Ok(read);
    }
    drop(read);
    store::check_header(path)?;
    let db = open_database(path, Access::Write)?;
    store::check_schema(&db, "main")?;
    Ok(db)
}
