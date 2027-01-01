use super::*;
use anyhow::{ensure, Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, time::Duration};

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct History<T> {
    version: u32,
    shown: usize,
    visible: bool,
    sessions: Vec<Record<T>>,
}

#[derive(Serialize, Deserialize)]
struct Record<T> {
    name: String,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    activity_next: Option<String>,
    request: String,
    unread: bool,
    #[serde(default)]
    standard_access: bool,
    #[serde(default)]
    permission_mode: Option<PermissionMode>,
    provider: Option<picker::Choice>,
    turns: T,
}

pub(super) struct Store {
    path: PathBuf,
    revision: Option<[u8; 32]>,
    due: Option<Instant>,
}

impl Store {
    fn new(home: &Path, song: &Path) -> Self {
        Self::for_path(home, song, "")
    }

    fn untitled(home: &Path, workspace: &Path) -> Self {
        Self::for_path(home, workspace, "working-")
    }

    fn for_path(home: &Path, song: &Path, prefix: &str) -> Self {
        let key = Sha256::digest(song.as_os_str().as_encoded_bytes());
        let name = format!("{prefix}{key:x}.json");
        Self {
            path: home.join("Agent sessions").join(name),
            revision: None,
            due: None,
        }
    }

    fn read(&self) -> Result<Option<Vec<u8>>> {
        let meta = match self.path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        ensure!(meta.is_file(), "Expected a regular session history file.");
        ensure!(meta.len() <= MAX_BYTES, "Session history exceeds 64 MiB.");
        Ok(Some(fs::read(&self.path)?))
    }

    fn load(&mut self) -> Result<Option<History<Vec<Turn>>>> {
        let Some(bytes) = self.read()? else {
            return Ok(None);
        };
        let history: History<Vec<Turn>> = serde_json::from_slice(&bytes)?;
        ensure!(
            history.version == VERSION,
            "Unsupported session history version."
        );
        ensure!(
            history.shown < history.sessions.len(),
            "Missing selected session."
        );
        self.revision = Some(Sha256::digest(bytes).into());
        Ok(Some(history))
    }

    fn copy_to(&mut self, destination: &mut Store) -> Result<()> {
        if let Some(bytes) = self.read()? {
            destination.replace(Some(&bytes))?;
            self.revision = Some(Sha256::digest(bytes).into());
        }
        Ok(())
    }

    fn discard_untitled(mut self) -> Result<()> {
        self.replace(None)?;
        let _ = fs::remove_file(self.path.with_extension("lock"));
        Ok(())
    }

    fn write_lock(&self) -> Result<fs::File> {
        fs::create_dir_all(self.path.parent().unwrap())?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("lock"))?;
        lock.try_lock()?;
        Ok(lock)
    }

    fn replace(&mut self, bytes: Option<&[u8]>) -> Result<()> {
        let next = bytes.map(|b| <[u8; 32]>::from(Sha256::digest(b)));
        if next == self.revision {
            return Ok(());
        }
        let _lock = self.write_lock()?;
        let current = self.read()?.map(|b| <[u8; 32]>::from(Sha256::digest(b)));
        ensure!(current == self.revision, "Another window changed this song's session history. Reopen the song to read the latest conversations.");
        if let Some(bytes) = bytes {
            ensure!(
                bytes.len() as u64 <= MAX_BYTES,
                "Session history exceeds 64 MiB."
            );
            let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
            temp.write_all(bytes)?;
            temp.persist(&self.path)?;
        } else {
            fs::remove_file(&self.path)?;
        }
        self.revision = next;
        Ok(())
    }
}

impl Agent {
    pub(super) fn changed(&mut self) {
        if let Some(store) = &mut self.archive {
            store
                .due
                .get_or_insert_with(|| Instant::now() + Duration::from_millis(750));
        }
    }

    fn restore(&mut self, mut store: Store) -> Result<bool> {
        let mut visible = false;
        if let Some(history) = store.load()? {
            let mut sessions = Vec::with_capacity(history.sessions.len());
            let mut identities = std::collections::HashSet::new();
            for record in history.sessions {
                let id = self.made + sessions.len() as u64 + 1;
                let mut s = Session::new(id, record.name, None);
                if let Some(chat) = record
                    .chat_id
                    .and_then(|id| uuid::Uuid::parse_str(&id).ok())
                    .filter(|id| id.get_version_num() == 4 && identities.insert(*id))
                {
                    s.chat_id = chat;
                    s.activity_next = record.activity_next;
                }
                s.request = record.request;
                s.unread = record.unread;
                s.permission_mode = record.permission_mode.unwrap_or_else(|| {
                    if record.standard_access {
                        PermissionMode::Ask
                    } else {
                        PermissionMode::default()
                    }
                });
                s.pending_provider = record.provider;
                s.restore_turns(record.turns)?;
                sessions.push(s);
            }
            self.made += sessions.len() as u64;
            self.shown = Some(sessions[history.shown].id);
            self.sessions = sessions;
            visible = history.visible;
        }
        self.archive = Some(store);
        Ok(visible)
    }

    fn save(&mut self, visible: bool) -> Result<()> {
        let Some(store) = &mut self.archive else {
            return Ok(());
        };
        if self.sessions.is_empty() {
            if store.due.is_some() {
                store.replace(None)?;
                store.due = None;
            }
            return Ok(());
        }
        let shown = self
            .sessions
            .iter()
            .position(|s| Some(s.id) == self.shown)
            .context("Missing selected session.")?;
        let sessions = self
            .sessions
            .iter()
            .map(|s| Record {
                name: s.name.clone(),
                chat_id: Some(s.chat_id.to_string()),
                activity_next: s.activity_next.clone(),
                request: s.request.clone(),
                unread: s.unread,
                standard_access: s.permission_mode != PermissionMode::FullAccess,
                permission_mode: Some(s.permission_mode),
                provider: s
                    .provider
                    .as_ref()
                    .map(picker::Choice::from)
                    .or_else(|| s.pending_provider.clone()),
                turns: &s.turns,
            })
            .collect();
        let bytes = serde_json::to_vec(&History {
            version: VERSION,
            shown,
            visible,
            sessions,
        })?;
        store.replace(Some(&bytes))?;
        store.due = None;
        Ok(())
    }
}

impl Studio {
    pub(crate) fn recover_untitled(home: &Path, projects: Option<&Path>) -> Vec<String> {
        let keep = |workspace: &Path, backup: &Path| -> Result<()> {
            let mut source = Store::untitled(home, &workspace.canonicalize()?);
            source.copy_to(&mut Store::new(home, &backup.canonicalize()?))?;
            source.discard_untitled()
        };
        philoop::untitled::recover_with(
            &philoop::untitled::root(home),
            projects,
            |workspace, backup| {
                if let Err(e) = keep(workspace, backup) {
                    eprintln!(
                        "Could not recover local conversations for {}. {e}",
                        backup.display()
                    );
                }
            },
        )
    }

    pub(crate) fn restore_sessions(&mut self, backup: Option<&Path>) {
        let (Some(home), Some(song)) = (&self.home, &self.song) else {
            return;
        };
        let store = if let Some(path) = &self.saved_path {
            Store::new(home, path)
        } else {
            let mut working = Store::untitled(home, &song.workspace);
            if let Some(path) = backup {
                if let Err(e) = Store::new(home, path).copy_to(&mut working) {
                    self.agent.history_error =
                        Some(format!("Could not restore local conversations. {e}"));
                    return;
                }
            }
            working
        };
        match self.agent.restore(store) {
            Ok(visible) => {
                if visible {
                    if let Some(id) = self.agent.shown {
                        self.show_session(id);
                    }
                }
                if self
                    .agent
                    .sessions
                    .iter()
                    .any(|s| s.pending_provider.is_some())
                {
                    self.scan_harnesses();
                }
            }
            Err(e) => {
                self.agent.history_error = Some(format!("Could not load local conversations. {e}"))
            }
        }
    }

    pub(crate) fn autosave_sessions(&mut self, ctx: &Context) {
        if let Some(due) = self.agent.archive.as_ref().and_then(|s| s.due) {
            let now = Instant::now();
            if due <= now {
                self.flush_sessions();
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
    }

    pub(crate) fn flush_sessions(&mut self) {
        if self.agent.archive.is_none() {
            return;
        }
        self.agent.history_error = self
            .agent
            .save(self.editor.browser.shows_session())
            .err()
            .map(|e| {
                if let Some(store) = &mut self.agent.archive {
                    store.due = Some(Instant::now() + Duration::from_secs(5));
                    self.ctx.request_repaint_after(Duration::from_secs(5));
                }
                format!("Could not save local conversations. {e}")
            });
    }

    pub(crate) fn close_sessions(&mut self) {
        if self.saved_path.is_some() {
            self.flush_sessions();
        } else {
            let previous = self.agent.archive.take();
            self.release_untitled(previous);
        }
    }

    fn release_untitled(&mut self, previous: Option<Store>) {
        if self.saved_path.is_none() && self.agent.history_error.is_none() {
            if let Some(store) = previous {
                if let Err(e) = store.discard_untitled() {
                    self.agent.history_error =
                        Some(format!("Could not clear untitled conversations. {e}"));
                }
            }
        }
    }

    pub(crate) fn sessions_saved_as(&mut self, path: &Path) {
        self.flush_sessions();
        if self.saved_path.as_deref() == Some(path) {
            return;
        }
        let Some(home) = &self.home else { return };
        let previous = self.agent.archive.replace(Store::new(home, path));
        self.flush_sessions();
        self.release_untitled(previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(home: &Path) -> Store {
        Store::untitled(home, Path::new("first/Untitled.phlp"))
    }

    #[test]
    fn discarding_an_untitled_chat_only_removes_its_own_files() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut app = Studio::start(
            &Context::default(),
            Value::Null,
            philoop_music::Output::Manual,
        )?;
        let mut saved = Store::new(home.path(), Path::new("first/Untitled.phlp"));
        saved.replace(Some(b"saved"))?;
        app.agent.restore(first(home.path()))?;
        app.agent.write("Just this project");
        app.flush_sessions();
        let path = first(home.path()).path;
        assert!(path.is_file() && path.with_extension("lock").is_file());
        app.close_sessions();
        assert!(!path.exists() && !path.with_extension("lock").exists());
        assert_eq!(saved.read()?.unwrap(), b"saved");
        Ok(())
    }

    #[test]
    fn restoring_a_draft_respects_the_opt_out_and_ignores_injected_permissions() {
        let home = tempfile::tempdir().unwrap();
        let store = || first(home.path());
        let mut original = Agent::new();
        original.restore(store()).unwrap();
        original.write("Revise the chorus");
        let first = original.shown.unwrap();
        original.new_session();
        original.write("Leave the tempo alone");
        original.shown_mut().unwrap().permission_mode = PermissionMode::Auto;
        original.save(true).unwrap();
        let bytes = store().read().unwrap().unwrap();
        let mut history: Value = serde_json::from_slice(&bytes).unwrap();
        let session = &mut history["sessions"][1];
        assert!(session.get("permissions").is_none());
        assert_eq!(session["standard_access"], true);
        assert_eq!(session["permission_mode"], "auto");
        session["permissions"] = json!({"full_access":true,"personal_config":true});
        fs::write(store().path, serde_json::to_vec(&history).unwrap()).unwrap();
        let mut restored = Agent::new();
        restored.restore(store()).unwrap();
        assert_eq!(restored.draft(), ("Leave the tempo alone", 0));
        assert_eq!(
            restored.shown().unwrap().permission_mode,
            PermissionMode::Auto
        );
        restored.show(first);
        assert_eq!(restored.draft(), ("Revise the chorus", 0));
        assert_eq!(
            restored.shown().unwrap().permission_mode,
            PermissionMode::FullAccess
        );
        for session in history["sessions"].as_array_mut().unwrap() {
            session.as_object_mut().unwrap().remove("permission_mode");
        }
        history["sessions"][0]
            .as_object_mut()
            .unwrap()
            .remove("standard_access");
        fs::write(store().path, serde_json::to_vec(&history).unwrap()).unwrap();
        let mut migrated = Agent::new();
        migrated.restore(store()).unwrap();
        assert_eq!(
            migrated.shown().unwrap().permission_mode,
            PermissionMode::Ask
        );
        migrated.show(first);
        assert_eq!(
            migrated.shown().unwrap().permission_mode,
            PermissionMode::FullAccess
        );
    }

    #[test]
    fn reopened_chats_keep_their_own_actor_and_cursor_but_get_fresh_reply_ids() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = || first(home.path());
        let mut agent = Agent::new();
        agent.restore(store())?;
        let old = agent.new_session();
        let first = agent.shown().unwrap().chat_id;
        agent.shown_mut().unwrap().activity_next = Some("song.3".into());
        agent.new_session();
        let second = agent.shown().unwrap().chat_id;
        assert_ne!(first, second);
        agent.shown_mut().unwrap().activity_next = Some("song.6".into());
        agent.save(true)?;
        agent.switch();
        agent.restore(store())?;
        assert!(agent.session_mut(old).is_none());
        assert_eq!(agent.sessions[0].chat_id, first);
        assert_eq!(agent.sessions[0].activity_next.as_deref(), Some("song.3"));
        assert_eq!(agent.sessions[1].chat_id, second);
        assert_eq!(agent.sessions[1].activity_next.as_deref(), Some("song.6"));

        let mut history: Value = serde_json::from_slice(&store().read()?.unwrap())?;
        history["sessions"][1]["chat_id"] = json!(first.to_string());
        fs::write(store().path, serde_json::to_vec(&history)?)?;
        agent.switch();
        agent.restore(store())?;
        assert_eq!(agent.sessions[0].chat_id, first);
        assert_ne!(agent.sessions[1].chat_id, first);
        assert!(agent.sessions[1].activity_next.is_none());

        for session in history["sessions"].as_array_mut().unwrap() {
            let fields = session.as_object_mut().unwrap();
            fields.remove("chat_id");
            fields.remove("activity_next");
        }
        fs::write(store().path, serde_json::to_vec(&history)?)?;
        agent.switch();
        agent.restore(store())?;
        let migrated = agent.shown().unwrap().chat_id;
        assert_ne!(migrated, first);
        assert!(agent.shown().unwrap().activity_next.is_none());
        agent.save(true)?;
        agent.switch();
        agent.restore(store())?;
        assert_eq!(agent.shown().unwrap().chat_id, migrated);
        Ok(())
    }

    #[test]
    fn autosave_keeps_a_partial_reply_without_restarting_the_request() {
        let home = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = Studio::start(&ctx, Value::Null, philoop_music::Output::Manual).unwrap();
        app.home = Some(home.path().to_owned());
        app.agent.restore(first(home.path())).unwrap();
        let id = app.agent.new_session();
        let session = app.agent.shown_mut().unwrap();
        session.post(&json!({"stdin":json!({"request":"Hear the bass?"}).to_string()}));
        session.started();
        session.streamed(Some("I hear".into()), None, None);
        app.agent.write("Check the bridge too");
        let store = app.agent.archive.as_mut().unwrap();
        assert!(store.due.is_some() && !store.path.exists());
        store.due = Some(Instant::now());
        app.autosave_sessions(&ctx);
        assert!(app.agent.busy());
        assert!(app.agent.history_error.is_none());

        let mut recovered = Agent::new();
        recovered.restore(first(home.path())).unwrap();
        assert!(!recovered.busy());
        assert_eq!(recovered.draft(), ("Check the bridge too", 2));
        let earlier = recovered.conversation().unwrap();
        assert_eq!(earlier[1]["text"], "I hear");
        assert_eq!(earlier[1]["status"], "Interrupted before finishing.");
        app.agent.switch();
        app.agent.restore(first(home.path())).unwrap();
        assert!(app.agent.session_mut(id).is_none());
    }

    #[test]
    fn a_late_reply_after_new_cannot_clear_the_last_untitled_chat() {
        let home = tempfile::tempdir().unwrap();
        let mut app = Studio::start(
            &Context::default(),
            Value::Null,
            philoop_music::Output::Manual,
        )
        .unwrap();
        app.home = Some(home.path().to_owned());
        app.agent.restore(first(home.path())).unwrap();
        let old = app.agent.new_session();
        app.agent.write("Keep the brushes");
        app.flush_sessions();
        app.agent.switch();
        app.agent
            .restore(Store::untitled(
                home.path(),
                Path::new("second/Untitled.phlp"),
            ))
            .unwrap();
        let mut event = authoring_bridge::Event::default();
        event.reply = Some("Too late".into());
        app.agent_event(old, &mut event);
        app.flush_sessions();
        assert!(app.agent.sessions().is_empty());
        app.agent.switch();
        app.agent.restore(first(home.path())).unwrap();
        assert_eq!(app.agent.draft(), ("Keep the brushes", 0));
    }

    #[test]
    fn a_busy_writer_does_not_block_saving_another_song() {
        let home = tempfile::tempdir().unwrap();
        let mut first = first(home.path());
        let mut second = Store::untitled(home.path(), Path::new("second/Untitled.phlp"));
        let _held = first.write_lock().unwrap();
        assert!(first.replace(Some(b"busy")).is_err());
        second.replace(Some(b"ready")).unwrap();
        assert_eq!(second.read().unwrap().unwrap(), b"ready");
    }

    #[test]
    fn a_stale_window_cannot_restore_a_deleted_chat() {
        let home = tempfile::tempdir().unwrap();
        let store = || first(home.path());
        let mut first = Agent::new();
        first.restore(store()).unwrap();
        let id = first.new_session();
        first.write("Keep only the hats");
        first.save(true).unwrap();
        let mut second = Agent::new();
        assert!(second.restore(store()).unwrap());
        assert!(first.delete_session(id));
        first.save(false).unwrap();
        second.write("Double the hats");
        assert!(second.save(true).is_err());
        assert!(!store().path.exists());
    }

    #[test]
    fn unreadable_or_newer_history_stays_intact() {
        let home = tempfile::tempdir().unwrap();
        let store = || first(home.path());
        let path = store().path;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bytes in [
            "{",
            r#"{"version":2,"shown":0,"visible":true,"sessions":[]}"#,
            r#"{"version":1,"shown":4,"visible":true,"sessions":[]}"#,
        ] {
            fs::write(&path, bytes).unwrap();
            let mut agent = Agent::new();
            assert!(agent.restore(store()).is_err());
            agent.write("Still usable");
            agent.save(true).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
    }
}
