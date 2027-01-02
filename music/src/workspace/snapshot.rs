use super::*;
use std::sync::{Mutex, Weak};

type OpenedSong<V = Value> = (SavedSong, V, Option<[Vec<String>; 2]>);

struct Opened {
    stamp: [u8; 32],
    base: Weak<Value>,
    view: Weak<Value>,
}

/// The editor owns the graph. A second reader can borrow it only while the
/// exact private copy remains at the revision verified during Open.
static OPENED: Mutex<BTreeMap<PathBuf, Opened>> = Mutex::new(BTreeMap::new());

pub(crate) struct PlaybackView {
    pub stamp: [u8; 32],
    pub view: Arc<Value>,
    base: Arc<Value>,
    root: PathBuf,
}

pub(crate) fn opened_playback(path: &Path, tx: &Transaction) -> Result<Option<PlaybackView>> {
    let path = path.canonicalize()?;
    let candidate =
        OPENED.lock().unwrap().get(&path).and_then(|opened| {
            Some((opened.stamp, opened.base.upgrade()?, opened.view.upgrade()?))
        });
    let Some((stamp, base, view)) = candidate else {
        return Ok(None);
    };
    if editor::stamp(tx)? != stamp {
        return Ok(None);
    }
    Ok(Some(PlaybackView {
        stamp,
        view,
        base,
        root: root(&path)?,
    }))
}

impl PlaybackView {
    /// The checkpoint identifies the database inputs. Files and native
    /// binaries can change independently and must still be checked.
    pub fn load(self) -> Result<Value> {
        let originals = check_files(&self.base["project"], &self.root, &self.base["files"])?;
        if self.view["digest"] != self.base["digest"] {
            revision::check_inputs(
                &self.view["project"],
                &self.root,
                &self.view["files"],
                &originals,
            )?;
        }
        revision::check_pact(&self.view["project"], &self.root, &self.view["files"])?;
        layout::playback(
            &self.view,
            &self.root,
            &self.base["project"],
            self.view["score"].clone(),
        )
    }
}

impl ProjectEditor {
    /// Seed the working editor from the private copy's verified transaction.
    pub fn open_saved(
        &self,
        song: &Path,
        working: &Path,
        actor: &str,
    ) -> Result<OpenedSong<Arc<Value>>> {
        let (opened, state, stamp) = SavedSong::open_copy(song, working, Some(actor), true)?;
        let working = opened.working().canonicalize()?;
        let stamp = stamp.context("Missing editor checkpoint")?;
        let base = Arc::downgrade(&state.base);
        let (view, history) = self.install(working.clone(), actor, state, stamp);
        self.working_copy(working.clone());
        if view["score"].get("playlist").is_some() {
            let mut entries = OPENED.lock().unwrap();
            entries.retain(|_, entry| {
                entry.view.strong_count() != 0 && entry.base.strong_count() != 0
            });
            entries.insert(
                working,
                Opened {
                    stamp,
                    base,
                    view: Arc::downgrade(&view),
                },
            );
        }
        Ok((opened, view, history))
    }
}

#[derive(Debug)]
pub struct SavedSong {
    path: PathBuf,
    stamp: String,
    working: PathBuf,
    identity: String,
}

impl SavedSong {
    pub fn open(song: &Path, working: &Path) -> Result<Self> {
        Ok(Self::open_with_history(song, working, None)?.0)
    }

    /// Return the view and the requested editor's undo stacks from the same
    /// transaction that admitted the private copy.
    pub fn open_with_history(
        song: &Path,
        working: &Path,
        actor: Option<&str>,
    ) -> Result<OpenedSong> {
        let (opened, state, _) = Self::open_copy(song, working, actor, false)?;
        Ok((opened, state.view, state.history))
    }

    fn open_copy(
        song: &Path,
        working: &Path,
        actor: Option<&str>,
        editing: bool,
    ) -> Result<(Self, Checkpoint, Option<[u8; 32]>)> {
        let path = song.canonicalize()?;
        // EXTERNAL: SQLite may roll back a hot journal before the first read.
        if admission::journal(&path).try_exists()? {
            drop(admission::open(&path, Access::Read)?);
        }
        ensure!(
            !store::check_header(&path)?,
            "Use Save As to publish the active working copy before opening it as a saved project."
        );
        let stamp = philoop_engine::batch::sha(&path)?;
        let working = destination(working)?;
        let copy = publish(
            &path,
            &working,
            Snapshot::Open {
                stamp,
                actor,
                editing,
            },
        )?;
        let opened = Self {
            path,
            stamp: copy.stamp,
            working,
            identity: copy.identity,
        };
        Ok((opened, copy.state, copy.editor_stamp))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn working(&self) -> &Path {
        &self.working
    }

    pub fn restored_from(&self, backup: Self) -> Self {
        Self {
            path: self.path.clone(),
            stamp: self.stamp.clone(),
            working: backup.working,
            identity: backup.identity,
        }
    }

    pub fn save(&mut self) -> Result<Value> {
        self.save_revision(None)
    }

    /// Check the desktop's digest or token against the actual snapshot.
    pub fn save_revision(&mut self, request: Option<&Value>) -> Result<Value> {
        let saved = publish(
            self.working(),
            self.path(),
            Snapshot::Save {
                existing: Some(self),
                request,
            },
        )?;
        self.stamp = saved.stamp;
        Ok(saved.state.view)
    }

    pub fn save_as_revision(
        src: &Path,
        dest: &Path,
        request: Option<&Value>,
    ) -> Result<(Value, Self)> {
        let path = destination(dest)?;
        let working = src.canonicalize()?;
        let saved = publish(
            &working,
            &path,
            Snapshot::Save {
                existing: None,
                request,
            },
        )?;
        let song = Self {
            path,
            stamp: saved.stamp,
            working,
            identity: saved.identity,
        };
        Ok((saved.state.view, song))
    }
}

fn destination(path: &Path) -> Result<PathBuf> {
    graph::editable(path)?;
    Ok(root(path)?.join(path.file_name().context("Missing song filename")?))
}

pub fn save_as(src: &Path, dest: &Path) -> Result<(Value, SavedSong)> {
    SavedSong::save_as_revision(src, dest, None)
}

pub fn copy_workspace(src: &Path, dest: &Path) -> Result<Value> {
    Ok(publish(src, dest, Snapshot::Copy)?.state.view)
}

enum Snapshot<'a> {
    Copy,
    Open {
        stamp: String,
        actor: Option<&'a str>,
        editing: bool,
    },
    Save {
        existing: Option<&'a SavedSong>,
        request: Option<&'a Value>,
    },
}

struct Published {
    state: Checkpoint,
    stamp: String,
    identity: String,
    editor_stamp: Option<[u8; 32]>,
}

fn publish(src: &Path, dest: &Path, target: Snapshot<'_>) -> Result<Published> {
    let (existing, actor, request) = match target {
        Snapshot::Open { actor, .. } => (None, actor, None),
        Snapshot::Save { existing, request } => (existing, None, request),
        Snapshot::Copy => (None, None, None),
    };
    let shared = matches!(target, Snapshot::Save { .. });
    let editing = matches!(target, Snapshot::Open { editing: true, .. });
    let src = src.canonicalize()?;
    graph::editable(dest)?;
    let src_dir = root(&src)?;
    let dest_dir = root(dest)?;
    let check_target = || -> Result<()> {
        let Some(song) = existing else {
            return vacant_workspace(dest);
        };
        ensure!(
            src == song.working,
            "The working copy moved. Reopen the song or use Save As."
        );
        no_sidecars(dest)?;
        ensure!(
            dest.symlink_metadata().is_ok_and(|m| m.is_file())
                && philoop_engine::batch::sha(dest).is_ok_and(|digest| digest == song.stamp),
            "The saved song changed. Your working copy is intact. Use Save As."
        );
        ensure!(
            dest.canonicalize()? != src,
            "Destination must differ from the active working copy"
        );
        Ok(())
    };
    check_target()?;
    let _reservation = existing.map(|_| reserve(dest)).transpose()?;

    // EXTERNAL: SQLite's VACUUM INTO includes edits committed before it
    //   acquires its read lock. Verify the staged revision itself.
    let staged = staged_file(&dest_dir, shared)?;
    {
        let db = admission::open(&src, Access::Read)?;
        db.execute(
            "VACUUM INTO ?1",
            [staged.path().to_str().context("snapshot path")?],
        )?;
    }
    if !editing {
        super::cursor::pack(staged.path())?;
    }
    staged.as_file().sync_all()?;

    let mut assets = None;
    let mut created_files = vec![];
    let mut created_dirs: Vec<PathBuf> = vec![];
    let sync = (|| -> Result<Published> {
        let (state, identity, editor_stamp) = {
            let mut snap_db = admission::open(staged.path(), Access::Read)?;
            let tx = snap_db.transaction()?;
            let verified = admission::verify(&tx, 0)?;
            let editor_stamp = editing.then(|| editor::stamp(&tx)).transpose()?;
            if let Some(checkpoint) = request.and_then(|r| r.get("checkpoint")) {
                let expected: [u8; 32] = serde_json::from_value(checkpoint.clone())?;
                ensure!(
                    editor::stamp(&tx)? == expected,
                    "The workspace changed. Review the latest edit and try again."
                );
            }
            let identity = verified.identity.clone();
            if let Some(song) = existing {
                ensure!(
                    identity == song.identity,
                    "The working copy was replaced. Reopen the song or use Save As."
                );
            }
            let pins = object(&verified.pins)?;
            let mut reused = Vec::new();
            // SAFETY: Take the song reservation first (for overwrite), then the folder.
            //   Even different song names can adopt each other's staged inputs.
            if !pins.is_empty() {
                assets = Some(asset_lock::acquire(&dest_dir)?);
                ensure!(root(dest)? == dest_dir, "Song folder changed. Try again.");
                check_target()?;
            }
            if src_dir != dest_dir {
                for (name, digest_val) in pins {
                    let digest = digest_val.as_str().context("pin hash")?;
                    ensure!(
                        Path::new(name)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_))),
                        "invalid pinned file path: {name}"
                    );
                    let to = dest_dir.join(name);
                    match std::fs::symlink_metadata(&to) {
                        Ok(meta) => {
                            ensure!(
                                meta.is_file() && !meta.file_type().is_symlink(),
                                "{} already exists and is not a regular file",
                                to.display()
                            );
                            ensure!(
                                evidence::verify(None, &dest_dir, name, digest, &mut [0; 65536])?,
                                "{} already exists with different contents. Choose another folder.",
                                to.display()
                            );
                            reused.push(name.clone());
                            continue;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                    if let Some(parent) = to.parent() {
                        let mut missing = vec![];
                        let mut cur = parent;
                        while cur != dest_dir && !cur.exists() {
                            missing.push(cur.to_owned());
                            cur = cur.parent().context("asset parent")?;
                        }
                        ensure!(
                            cur == dest_dir || cur.canonicalize()?.starts_with(&dest_dir),
                            "invalid pinned file path: {name}"
                        );
                        for dir in missing.into_iter().rev() {
                            std::fs::create_dir(&dir)?;
                            created_dirs.push(dir);
                        }
                    }
                    let mut staged_asset =
                        staged_file(to.parent().context("asset parent")?, shared)?;
                    let src_file = src_dir.join(name);
                    if src_file.is_file() {
                        let from = src_file.canonicalize()?;
                        ensure!(
                            from.starts_with(&src_dir),
                            "invalid pinned file path: {name}"
                        );
                        std::io::copy(&mut std::fs::File::open(from)?, &mut staged_asset)?;
                    } else {
                        reused.push(name.clone());
                        let mut q = tx.prepare(
                            "SELECT part,data FROM evidence WHERE digest=? ORDER BY part",
                        )?;
                        let mut rows = q.query([digest])?;
                        let mut pos = 0_i64;
                        while let Some(row) = rows.next()? {
                            ensure!(row.get::<_, i64>(0)? == pos, "archive gap for {name}");
                            staged_asset.write_all(row.get_ref(1)?.as_blob()?)?;
                            pos += 1;
                        }
                        ensure!(pos > 0, "missing pinned file {name}");
                    }
                    staged_asset.flush()?;
                    staged_asset.as_file().sync_all()?;
                    ensure!(
                        philoop_engine::batch::sha(staged_asset.path())? == digest,
                        "workspace input changed: {name}"
                    );
                    staged_asset.persist_noclobber(&to)?;
                    created_files.push((to, name.clone(), digest.to_owned()));
                }
            }
            #[cfg(test)]
            saving::after_assets()?;
            let state = finish_read(
                staged.path(),
                tx,
                verified,
                if editing {
                    actor
                } else {
                    actor.map(|_| "agent")
                },
                actor.map(Some),
                None,
                0,
            )?;
            if actor.is_some() || request.is_some() {
                for name in reused {
                    if let Some(hash) = state.view["files"]
                        .get(&name)
                        .or_else(|| state.base["files"].get(&name))
                    {
                        ensure!(
                            evidence::verify(
                                None,
                                &src_dir,
                                &name,
                                hash.as_str().context("pin hash")?,
                                &mut [0; 65536]
                            )?,
                            "workspace input changed: {name}"
                        );
                    }
                }
            }
            (state, identity, editor_stamp)
        };

        let stamp = match target {
            Snapshot::Open { stamp, .. } => {
                ensure!(
                    stamp == philoop_engine::batch::sha(&src)?,
                    "Song changed while opening. Try again."
                );
                stamp
            }
            Snapshot::Save { request, .. } => {
                if let Some(r) = request {
                    let key = if r["digest"].is_string() {
                        "digest"
                    } else {
                        "token"
                    };
                    ensure!(
                        state.view[key] == string(r, key)?,
                        "The workspace changed. Review the latest edit and try again."
                    );
                }
                philoop_engine::batch::sha(staged.path())?
            }
            Snapshot::Copy => String::new(),
        };
        check_target()?;
        if existing.is_some() {
            staged.persist(dest)?;
        } else {
            staged.persist_noclobber(dest)?;
        }
        Ok(Published {
            state,
            stamp,
            identity,
            editor_stamp,
        })
    })();
    if let Err(mut e) = sync {
        for (file, name, digest) in created_files.into_iter().rev() {
            if !(file.symlink_metadata().is_ok_and(|m| m.is_file())
                && evidence::verify(None, &dest_dir, &name, &digest, &mut [0; 65536])
                    .unwrap_or(false))
            {
                e = e.context(format!("Could not verify staged input {}", file.display()));
            } else if let Err(err) = std::fs::remove_file(&file) {
                e = e.context(format!(
                    "Cannot remove staged input {}: {err}",
                    file.display()
                ));
            }
        }
        for dir in created_dirs.into_iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
        return Err(e);
    }
    sync
}

#[test]
fn playback_shares_the_exact_open_revision_but_reads_its_own_history() -> Result<()> {
    use crate::{Session, Stop};

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("song.phlp");
    let working = dir.path().join("working.phlp");
    let actor = "musician";
    let initial = project(
        &source,
        json!({"op":"create","score":{"tracks":{"backing":{}},"playlist":{}}}),
    )?;
    let changed = project(
        &source,
        json!({"op":"edit","expected":initial["token"],"actor":actor,
            "edits":[{"path":["tracks","backing","gain"],"value":0.75}]}),
    )?;
    let editor = ProjectEditor::default();
    let (_, opened, _) = editor.open_saved(&source, &working, actor)?;
    let candidate = || -> Result<_> {
        let mut db = admission::open(&working, Access::Read)?;
        let tx = db.transaction()?;
        opened_playback(&working, &tx)
    };
    assert!(Arc::ptr_eq(&opened, &candidate()?.unwrap().view));
    let owner = Session::open_native(&working, actor, Stop::default())?.snapshot();
    let other = Session::open_native(&working, "collaborator", Stop::default())?.snapshot();
    assert_eq!(owner["score"], changed["score"]);
    assert_eq!(owner["undo_target"], changed["token"]);
    assert_eq!(other["score"], owner["score"]);
    assert_eq!(other["can_undo"], false);

    Connection::open(&working)?.execute("UPDATE changes SET edits='[]' WHERE sequence=1", [])?;
    assert!(candidate()?.is_none());
    assert!(Session::open_native(&working, actor, Stop::default()).is_err());
    Ok(())
}

#[test]
fn playback_checks_external_files_again_after_editor_open() -> Result<()> {
    use crate::{Session, Stop};

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("song.phlp");
    let working = dir.path().join("working.phlp");
    let attachment = dir.path().join("take.bin");
    std::fs::write(&attachment, b"original")?;
    project(
        &source,
        json!({"op":"create","files":{"take.bin":philoop_engine::batch::sha(&attachment)?},
        "project":{"format":"philoop.graph/1","rate":48000,"frames":1,"output":"silence",
        "attachments":{"take":"take.bin"},"nodes":{"silence":{"op":"patch","graph":{
            "nodes":{"zero":{"op":"control","value":0}},"outputs":["zero","zero"]}}}},
        "score":{"tracks":{"backing":{}},"playlist":{}}}),
    )?;
    let editor = ProjectEditor::default();
    editor.open_saved(&source, &working, "musician")?;
    std::fs::write(&attachment, b"replaced")?;
    let error = Session::open_native(&working, "musician", Stop::default())
        .err()
        .context("playback accepted a changed attachment")?;
    assert!(format!("{error:#}").contains("take.bin"));
    Ok(())
}
