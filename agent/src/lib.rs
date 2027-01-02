//! Shared, device-free authoring service. Only explicit requests can build or listen.
//! Philoop owns validation, timeline, storage, history, and playback.
mod activity;
mod arrangement;
mod collaboration;
pub use arrangement::{ArrangementEdit, FILED, PLANNED};
use collaboration::Submission;
mod display;
mod monitor;
pub use display::{
    display_bpm, room, AudioClip, ConnectionView, Drawing, FxSlotView, InstrumentView, Marker,
    MidiClip, PlaylistView, Strip, TrackView,
};
pub mod harness;
pub mod listen;
pub mod mcp;
pub mod note;
pub mod pact;
mod template;
pub mod untitled;

use anyhow::{bail, ensure, Context, Result};
use philoop_music as music;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

/// Philoop's home, where working copies and settings live: in
/// each system's folder for an application's own files, or PHILOOP_HOME.
pub fn home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PHILOOP_HOME") {
        return Ok(dir.into());
    }
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = user_home().map(|home| home.join("Library/Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = xdg_home("XDG_DATA_HOME", ".local/share");
    #[cfg(not(any(windows, unix)))]
    let base: Option<PathBuf> = None;
    Ok(base
        .context("Set PHILOOP_HOME to a writable location")?
        .join("Philoop"))
}

/// Where Philoop keeps songs, as FL Studio keeps them in Documents\
/// Image-Line\FL Studio\Projects: Philoop\Projects in the system's
/// Documents folder, or Projects in PHILOOP_HOME when that is set. A first
/// save starts here, and untitled songs keep their backups in its Backup.
pub fn projects() -> Result<PathBuf> {
    let base = match std::env::var_os("PHILOOP_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => documents()
            .context("Set PHILOOP_HOME to a writable location")?
            .join("Philoop"),
    };
    Ok(base.join("Projects"))
}

#[cfg(unix)]
fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// A folder of the XDG Base Directory specification: the variable when it
/// holds an absolute path, else its default under the home folder.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_home(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| user_home().map(|home| home.join(default)))
}

/// The musician's Documents folder, wherever Windows keeps it, OneDrive
/// and other drives included.
#[cfg(windows)]
fn documents() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
    };
    let mut path = std::ptr::null_mut();
    // SAFETY: on success the shell writes a null-terminated string that the
    //   caller frees with CoTaskMemFree, as it must after a failure too.
    unsafe {
        let found = SHGetKnownFolderPath(
            &FOLDERID_Documents,
            KF_FLAG_DEFAULT as u32,
            std::ptr::null_mut(),
            &mut path,
        ) >= 0;
        let documents = found.then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(
                path, len,
            )))
        });
        CoTaskMemFree(path as *const _);
        documents
    }
}

#[cfg(target_os = "macos")]
fn documents() -> Option<PathBuf> {
    user_home().map(|home| home.join("Documents"))
}

/// The XDG Documents folder that xdg-user-dirs sets up, as `xdg-user-dir
/// DOCUMENTS` reads it: user-dirs.dirs, then the variable, else home.
#[cfg(all(unix, not(target_os = "macos")))]
fn documents() -> Option<PathBuf> {
    let home = user_home()?;
    let config = xdg_home("XDG_CONFIG_HOME", ".config")?;
    let dirs = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    user_dir(&dirs, "XDG_DOCUMENTS_DIR", &home)
        .or_else(|| {
            std::env::var_os("XDG_DOCUMENTS_DIR")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
        })
        .or(Some(home))
}

#[cfg(not(any(windows, unix)))]
fn documents() -> Option<PathBuf> {
    None
}

/// One folder from user-dirs.dirs, where each line reads like
/// `XDG_DOCUMENTS_DIR="$HOME/Documents"` and only a path under $HOME or an
/// absolute path counts.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn user_dir(dirs: &str, key: &str, home: &Path) -> Option<PathBuf> {
    dirs.lines().rev().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value
            .strip_prefix('"')
            .and_then(|quoted| quoted.strip_suffix('"'))
            .unwrap_or(value);
        match value.strip_prefix("$HOME") {
            Some("") => Some(home.to_owned()),
            Some(rest) => Some(home.join(rest.strip_prefix('/')?)),
            None => Some(PathBuf::from(value)).filter(|dir| dir.is_absolute()),
        }
    })
}

#[test]
fn user_dirs_read_like_xdg_user_dir() {
    let home = Path::new("home");
    let key = "XDG_DOCUMENTS_DIR";
    let dirs = "# Written by xdg-user-dirs-update\n\
        XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n\
        XDG_DOCUMENTS_DIR=\"$HOME/Documenten\"\n";
    assert_eq!(user_dir(dirs, key, home), Some(home.join("Documenten")));
    // EXTERNAL: Pointing at home turns the folder off, so documents go in home.
    let off = "XDG_DOCUMENTS_DIR=\"$HOME\"";
    assert_eq!(user_dir(off, key, home), Some(home.to_owned()));
    let elsewhere = std::env::temp_dir().join("Docs");
    let absolute = format!("XDG_DOCUMENTS_DIR=\"{}\"", elsewhere.display());
    assert_eq!(user_dir(&absolute, key, home), Some(elsewhere));
    // EXTERNAL: The last assignment wins, as when a shell reads the file, and a shell
    //   takes a value without quotes too.
    let twice = format!("{dirs}XDG_DOCUMENTS_DIR=\"$HOME/Papers\"");
    assert_eq!(user_dir(&twice, key, home), Some(home.join("Papers")));
    let bare = "XDG_DOCUMENTS_DIR=$HOME/Bare";
    assert_eq!(user_dir(bare, key, home), Some(home.join("Bare")));
    for ignored in [
        "",
        "# XDG_DOCUMENTS_DIR=\"$HOME/Old\"",
        "XDG_DOCUMENTS_DIR=\"Documents\"",
        "XDG_DOCUMENTS_DIR=\"$HOMEWORK/Documents\"",
        "XDG_DOCUMENTS_DIR_2=\"$HOME/Other\"",
    ] {
        assert_eq!(user_dir(ignored, key, home), None, "{ignored}");
    }
}
pub fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing {k}"))
}
/// Why the desktop refuses a song without a Playlist. It leaves the file
/// as it was.
pub const NO_PLAYLIST: &str = "This song has no Playlist, so Philoop's FL Studio windows cannot show it. Its file is unchanged. philoop-agent still reads and edits it.";

/// FL Studio's tempo range, in thousandths of a BPM. Philoop's clock is
/// exact for any positive tempo, so the whole range plays. Only the
/// 24-hour limit on a song's length can refuse a slow tempo for a long one.
pub const TEMPO: std::ops::RangeInclusive<u64> = 10_000..=522_000;

/// The score's tempo for a number of BPM. Like FL Studio, 10 to 522 BPM
/// with up to three decimals. A whole tempo stays an integer.
pub fn tempo(bpm: &Value) -> Result<Value> {
    let text = bpm.as_number().map(ToString::to_string).unwrap_or_default();
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let milli =
        if (1..=6).contains(&whole.len()) && part.len() <= 3 && digits(whole) && digits(part) {
            Some(whole.parse::<u64>()? * 1000 + format!("{part:0<3}").parse::<u64>()?)
        } else {
            None
        };
    let milli = milli
        .filter(|m| TEMPO.contains(m))
        .context("Choose 10 to 522 BPM, with at most three decimals")?;
    Ok(tempo_value(milli))
}

/// A tempo in thousandths of a BPM, as the score keeps it.
pub fn tempo_value(milli: u64) -> Value {
    if milli.is_multiple_of(1000) {
        json!(milli / 1000)
    } else {
        json!(milli as f64 / 1000.)
    }
}

pub fn hash(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn fresh(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("Missing folder")?)?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    f.persist_noclobber(path)?;
    Ok(())
}

fn song_file(dir: &Path) -> Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(dir)?)
    }
    #[cfg(not(unix))]
    Ok(tempfile::NamedTempFile::new_in(dir)?)
}

fn editable(path: &Path) -> Result<PathBuf> {
    let p = if path.exists() {
        path.canonicalize()?
    } else {
        let abs = std::path::absolute(path)?;
        abs.parent()
            .context("Missing folder")?
            .canonicalize()?
            .join(abs.file_name().context("Missing filename")?)
    };
    philoop_engine::batch::project::editable(&p)?;
    Ok(p)
}
/// The file extension for Philoop song workspaces.
pub const EXTENSION: &str = "phlp";

/// Whether `path` ends with Philoop's `.phlp` song extension.
pub fn is_song_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}
fn horizon(view: &Value) -> Result<u64> {
    Ok(music::length::horizon(
        view["rate"].as_u64().context("Missing rate")?.try_into()?,
    ))
}
fn span(view: &Value, interval: &Value) -> Result<[u64; 2]> {
    music::span(
        &view["score"],
        view["rate"].as_u64().context("Missing rate")? as u32,
        horizon(view)?,
        interval,
    )
}
pub fn export_bounds(view: &Value, cmd: &Value) -> Result<[u64; 2]> {
    ensure!(
        cmd.as_object().is_some_and(|obj| obj
            .keys()
            .all(|key| matches!(key.as_str(), "op" | "token" | "path" | "regions" | "tail"))),
        "Use regions with one section name or one frame pair"
    );
    let regions = match cmd.get("regions") {
        Some(v) => v
            .as_array()
            .context("Expected a list of passages")?
            .as_slice(),
        None => &[],
    };
    ensure!(regions.len() <= 1, "Choose one passage");
    span(view, regions.first().unwrap_or(&json!([0, view["frames"]])))
}
pub fn snapshot(path: &Path, expected: Option<&str>) -> Result<Value> {
    inspect_as(path, expected, "agent")
}

fn inspect_as(path: &Path, expected: Option<&str>, actor: &str) -> Result<Value> {
    let v = music::project(path, json!({"op":"inspect","actor":actor}))?;
    if let Some(t) = expected {
        ensure!(
            v["token"] == t,
            "The workspace changed. Review the latest edit and try again."
        )
    }
    Ok(v)
}

fn parameters(root: &Path, view: &Value, cmd: &Value) -> Result<Value> {
    for key in cmd
        .as_object()
        .context("Expected parameters request")?
        .keys()
    {
        ensure!(
            matches!(key.as_str(), "op" | "token" | "track"),
            "Unknown parameters field {key}"
        );
    }
    let score = &view["score"];
    ensure!(score["playlist"].is_object(), "Open a Playlist song first");
    let track = music::playlist::master_key(arrangement::track_arg(cmd, "track")?);
    let list = music::playlist::Playlist::read(score)?;
    let linked = list.linked_lanes(score)?;
    let lanes = list.automation.get(track);
    let links = linked.get(track);
    let controls =
        music::parameter::parameters(score, track, |node| pact::pinned_manifest(root, view, node))?;
    let mut entries = json!({});
    for control in controls {
        let spec = &control.spec;
        let lane = lanes
            .and_then(|lanes| lanes.get(&spec.key))
            .or_else(|| links?.get(&spec.key))
            .map(|lane| json!({"mode":lane.mode}));
        entries[&spec.key] = json!({
            "name":control.name, "source":control.source, "group":spec.group,
            "base":control.base, "min":spec.min, "max":spec.max, "default":spec.default,
            "kind":spec.kind, "unit":spec.unit, "display":control.display, "curve":spec.curve,
            "skew":spec.skew, "labels":spec.labels,
            "default_mode":control.mode(), "lane":lane,
            "linked_curve":list.linked_curve(track, &spec.key)
        });
    }
    Ok(json!({"track":track,"token":view["token"],"parameters":entries}))
}

#[derive(Default)]
enum SaveTarget {
    #[default]
    Untitled,
    Recovered(PathBuf),
    Verified(music::SavedSong),
}

impl SaveTarget {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Untitled => None,
            Self::Recovered(path) => Some(path),
            Self::Verified(song) => Some(song.path()),
        }
    }

    fn recover(&self, original: Option<&str>, backup: music::SavedSong) -> Self {
        let Some(path) = original.map(Path::new) else {
            return Self::Untitled;
        };
        match self {
            Self::Verified(song) if song.path() == path && path != backup.path() => {
                Self::Verified(song.restored_from(backup))
            }
            _ => Self::Recovered(path.to_owned()),
        }
    }

    fn save(&mut self, requested: &Path, cmd: &Value) -> Result<Value> {
        let Self::Verified(song) = self else {
            bail!("Use Save As for a new song");
        };
        ensure!(song.path() == requested, "Use Save As for another song");
        untitled::save(song, cmd)
    }
}

struct DesktopOpen {
    editor: music::ProjectEditor,
    view: Arc<Value>,
    history: Option<[Vec<String>; 2]>,
}

type PreparePlayback = Box<dyn Fn(Option<(&Path, &str)>) + Send>;

#[derive(Default)]
pub struct Desk {
    prepare_playback: Option<PreparePlayback>,
    drawing: Option<Drawing>,
    saved_state: Option<Arc<Value>>,
    editor: music::ProjectEditor,
    agent: collaboration::Agent,
    seen: Option<String>,
    monitor: Option<monitor::Monitor>,
    path: Option<PathBuf>,
    saved: SaveTarget,
    listener: Option<listen::Listener>,
    working: Option<untitled::Working>,
}

impl Desk {
    /// The in-process host can start its independent reader as soon as
    /// admission succeeds. A failed projection cancels that reader.
    pub fn native_open(&mut self, prepare: impl Fn(Option<(&Path, &str)>) + Send + 'static) {
        self.prepare_playback = Some(Box::new(prepare));
    }

    pub fn take_drawing(&mut self) -> Option<Drawing> {
        self.drawing.take()
    }

    fn remember_saved(&mut self, mut view: Value) {
        view.as_object_mut()
            .unwrap()
            .retain(|k, _| matches!(k.as_str(), "score" | "files" | "digest"));
        self.saved_state = Some(Arc::new(view));
    }

    /// Desktop only. The bridge already has the projected score, so confirm
    /// an exact local proposal with its journal checkpoint and inverse.
    pub fn commit_projected(
        &self,
        command: &Value,
        before_write: &mut dyn FnMut(),
    ) -> Result<Option<Value>> {
        if command["direct"] != true
            || !matches!(
                command["op"].as_str(),
                Some(
                    "notes"
                        | "tempo"
                        | "track"
                        | "lane"
                        | "move_card"
                        | "solo"
                        | "arrange"
                        | "move_clip"
                        | "trim_clip"
                        | "mute_clip"
                        | "slip_clip"
                        | "delete_clip"
                        | "place_pattern"
                        | "undo"
                        | "redo"
                )
            )
            || command.get("operation_id").is_none()
            || ["strict", "watch", "preview_origin", "verify_delivery"]
                .iter()
                .any(|k| command.get(*k).is_some())
        {
            return Ok(None);
        }
        let (cmd, _) = collaboration::options(command, true)?;
        let op = field(&cmd, "op")?;
        if matches!(op, "undo" | "redo")
            && cmd
                .as_object()
                .unwrap()
                .keys()
                .any(|k| !matches!(k.as_str(), "op" | "token" | "direct"))
        {
            return Ok(None);
        }
        if arrangement::fields(op).is_some_and(|fields| {
            cmd.as_object().unwrap().keys().any(|k| {
                !matches!(k.as_str(), "op" | "token" | "direct") && !fields.contains(&k.as_str())
            })
        }) {
            return Ok(None);
        }
        let base = field(&cmd, "token")?;
        let operation = field(command, "operation_id")?;
        let path = self.path()?;
        let Some(mut delta) = self.editor.commit_delta_after(
            path,
            command,
            "musician",
            self.saved_state.as_deref(),
            before_write,
            |score, rate| {
                let clock = music::Clock::new(rate, u64::MAX, score)?;
                let plan = ArrangementEdit::plan_verified(score, &clock, &cmd, None)?;
                Ok(if plan.playable { vec![] } else { plan.edits })
            },
        )?
        else {
            return Ok(None);
        };
        let mut reply = json!({"receipt":{
            "op":op, "base":base, "token":delta["token"], "operation_id":operation,
            "reversible":true, "path":path, "frames":delta["frames"],"target":delta["target"]
        }});
        reply["receipt"]["proposal"] = delta["proposal"].take();
        reply["receipt"]["inverse"] = delta["inverse"].take();
        if delta["restored"] == true {
            reply["digest"] = self.saved_state.as_ref().unwrap()["digest"].clone();
        } else {
            reply["checkpoint"] = delta["checkpoint"].take();
        }
        Ok(Some(reply))
    }

    pub fn path(&self) -> Result<&Path> {
        self.path.as_deref().context("Open a workspace first.")
    }
    pub fn take_working(&mut self) -> Option<untitled::Working> {
        self.working.take()
    }
    pub fn view(&self, cmd: &Value) -> Result<Value> {
        inspect_as(self.path()?, Some(field(cmd, "token")?), &self.agent.0)
    }
    /// The folders a new sound's name must be free in: the song's own, then
    /// the saved song's, which other songs may share.
    fn folders<'a>(&'a self, song: &'a Path) -> Vec<&'a Path> {
        let saved = self.saved.path().and_then(Path::parent);
        std::iter::once(song).chain(saved).collect()
    }
    fn open(
        &mut self,
        path: PathBuf,
        saved: SaveTarget,
        title: Option<String>,
        cmd: &Value,
        desktop: Option<DesktopOpen>,
    ) -> Result<Value> {
        let (mut response, editor) = if let Some(DesktopOpen {
            editor,
            view,
            history,
        }) = desktop
        {
            ensure!(view["score"].get("playlist").is_some(), NO_PLAYLIST);
            let mut song = if let Some(prepare) = &self.prepare_playback {
                prepare(Some((&path, field(&view, "token")?)));
                display::project_song(&path, &view, Some(&mut self.drawing))
                    .inspect_err(|_| prepare(None))?
            } else {
                display::song(&path, &view)?
            };
            song["inverses"] = json!(editor.take_inverses());
            if let Some(title) = title {
                song["title"] = json!(title);
            }
            if let Some(path) = saved.path() {
                song["saved_path"] = json!(path);
            }
            if let Some(history) = history {
                song["history"] = json!(history);
            }
            self.saved_state = Some(editor.unchanged_base(&view).unwrap_or_else(|| {
                let mut saved_state = json!({});
                for field in ["score", "files", "digest"] {
                    saved_state[field] = view[field].clone();
                }
                Arc::new(saved_state)
            }));
            let mut response =
                json!({"opened":true,"load_id":cmd["load_id"],"status":"Song opened"});
            response["song"] = song;
            (response, editor)
        } else {
            let mut view = inspect_as(&path, None, &self.agent.0)?;
            self.saved_state = None;
            view["workspace"] = json!(path);
            (view, music::ProjectEditor::default())
        };
        self.retire_monitor(&mut response);
        self.path = Some(path);
        self.editor = editor;
        self.seen = None;
        self.saved = saved;
        self.listener = None;
        Ok(response)
    }
    /// Render one named section or frame pair, preserving in-song state.
    /// Returns stereo frames without opening an output device.
    pub fn preview(&self, token: &str, section: &Value) -> Result<Vec<[f32; 2]>> {
        let path = self.path()?;
        let view = snapshot(path, Some(token))?;
        let [left, right] = span(&view, section)?;
        let frames = music::render(path, token, left, right, music::Registry::default())?;
        snapshot(path, Some(token))?;
        Ok(frames)
    }

    /// Execute one local authoring operation. For the standalone JSON-lines
    /// interface pass false. The desktop requests display projections with true.
    pub fn request(&mut self, cmd: &Value, desktop: bool) -> Result<Value> {
        let (cmd, options) = collaboration::options(cmd, desktop)?;
        let mut reply = self.execute(&cmd, desktop, options)?;
        if !desktop && reply["score"].is_object() {
            self.observe(&mut reply);
        }
        Ok(reply)
    }

    fn execute(
        &mut self,
        cmd: &Value,
        desktop: bool,
        options: collaboration::Options<'_>,
    ) -> Result<Value> {
        let op = field(cmd, "op")?;
        if let Some(fields) = arrangement::fields(op) {
            for k in cmd.as_object().into_iter().flat_map(|m| m.keys()) {
                ensure!(
                    matches!(k.as_str(), "op" | "token" | "direct") || fields.contains(&k.as_str()),
                    "Unexpected field {k} for {op}. It takes {}.",
                    fields.join(", ")
                );
            }
        }
        if matches!(op, "open" | "new") {
            self.check_monitor_replacement()?;
        }
        let target = || -> Result<PathBuf> { editable(Path::new(field(cmd, "path")?)) };
        match op {
            "describe" => return mcp::describe_request(cmd),
            "pact_pack" => return pact::pack_op(cmd),
            "list_presets" if cmd.get("pact_file").is_some() => {
                ensure!(
                    ["track", "effect", "token"]
                        .iter()
                        .all(|key| cmd.get(*key).is_none()),
                    "Use pact_file alone for standalone preset discovery"
                );
                let path = Path::new(field(cmd, "pact_file")?);
                let bundle = philoop_engine::pact::bundle_metadata(path)?;
                return pact::catalog_response(&bundle, cmd);
            }
            "plugin_inspect" if cmd.get("plugin_path").is_some() => {
                if cmd.get("token").is_some() {
                    snapshot(self.path()?, Some(field(cmd, "token")?))?;
                }
                return pact::inspect_op(None, None, cmd);
            }
            "new" | "open" => {
                ensure!(
                    cmd.get("playlist").is_none_or(Value::is_boolean),
                    "Expected a Playlist flag"
                );
                let work_root = cmd["work_root"]
                    .as_str()
                    .map(PathBuf::from)
                    .unwrap_or_else(untitled::fallback_root);
                if desktop && op == "new" && cmd["untitled"] == true {
                    let mut work = untitled::Working::create(&work_root)?;
                    let ws = untitled::workspace(work.dir());
                    template::create(&ws, cmd)?;
                    let editor = music::ProjectEditor::default();
                    let (view, history) = editor.open_workspace(&ws, "musician")?;
                    work.journal = Some(editor.start_working_journal(&ws)?);
                    let reply = self.open(
                        ws,
                        SaveTarget::Untitled,
                        Some(untitled::NAME.into()),
                        cmd,
                        Some(DesktopOpen {
                            editor,
                            view,
                            history,
                        }),
                    )?;
                    let _ = work.describe(untitled::NAME, reply["song"]["digest"].as_str(), None);
                    self.working = Some(work);
                    return Ok(reply);
                }
                let path = target()?;
                if op == "new" {
                    ensure!(
                        is_song_path(&path) && path.symlink_metadata().is_err(),
                        "Choose a new .{EXTENSION} name"
                    );
                    template::create(&path, cmd)?;
                } else {
                    ensure!(is_song_path(&path), "Open a Philoop song (.{EXTENSION}).");
                }
                if desktop {
                    let mut work = untitled::Working::create(&work_root)?;
                    let file_name = path.file_name().context("Missing song filename")?;
                    let title = path
                        .file_stem()
                        .context("Missing song name")?
                        .to_string_lossy()
                        .into_owned();
                    let ws = work.dir().join(file_name);
                    let editor = music::ProjectEditor::default();
                    let (opened, view, history) = editor.open_saved(&path, &ws, "musician")?;
                    work.journal = Some(editor.start_working_journal(&ws)?);
                    let revert = cmd.get("revert").filter(|_| op == "open");
                    let recovering = revert.is_some() || untitled::is_backup(&path);
                    let (title, saved) = match revert {
                        Some(song) => (
                            field(song, "title")?.to_owned(),
                            self.saved.recover(song["saved_path"].as_str(), opened),
                        ),
                        None if recovering => (title, SaveTarget::Untitled),
                        None => (title, SaveTarget::Verified(opened)),
                    };
                    let mut reply = self.open(
                        ws,
                        saved,
                        Some(title.clone()),
                        cmd,
                        Some(DesktopOpen {
                            editor,
                            view,
                            history,
                        }),
                    )?;
                    let digest = reply["song"]["digest"].as_str();
                    let digest = digest.filter(|_| !recovering);
                    let _ = work.describe(&title, digest, self.saved.path());
                    if recovering {
                        self.saved_state = None;
                        reply["reverted"] = json!(true);
                        if self.saved.path().is_none() {
                            reply["untitled_backup"] = json!(path);
                        }
                    }
                    self.working = Some(work);
                    return Ok(reply);
                }
                return self.open(path, SaveTarget::Untitled, None, cmd, None);
            }
            "save_song" if desktop => {
                let overwrite = cmd["overwrite"] == true;
                let requested = Path::new(field(cmd, "path")?);
                let made = if overwrite {
                    None
                } else {
                    untitled::make_folder(requested)
                };
                let saved = target().and_then(|dest| {
                    let view = if overwrite {
                        self.saved.save(&dest, cmd)?
                    } else {
                        let (view, song) =
                            untitled::save_as_revision(self.path()?, &dest, Some(cmd))?;
                        self.saved = SaveTarget::Verified(song);
                        view
                    };
                    Ok((view, dest))
                });
                if let (Err(_), Some(folder)) = (&saved, &made) {
                    let _ = fs::remove_dir(folder);
                }
                let (saved, dest) = saved?;
                let title = dest
                    .file_stem()
                    .context("Missing song name")?
                    .to_string_lossy()
                    .into_owned();
                let response = json!({
                    "saved_song": dest,
                    "saved_digest": saved["digest"],
                    "saved_token": saved["token"],
                    "title": title,
                    "status": format!("Saved {}", dest.display()),
                });
                self.remember_saved(saved);
                return Ok(response);
            }
            "start_monitor" | "audition" | "release" | "monitor_status" | "cancel" | "pull"
            | "commit" | "stop_monitor"
                if !desktop =>
            {
                return self.monitor(cmd)
            }
            "sequence" if !desktop => {
                let mut token = field(cmd, "token")?.to_owned();
                let operations = cmd["operations"]
                    .as_array()
                    .filter(|v| !v.is_empty())
                    .context("Supply musical operations")?;
                let mut receipts = vec![];
                let mut outcomes = vec![];
                let mut chain = collaboration::Chain::default();
                for operation in operations {
                    let op = operation["op"].as_str().unwrap_or_default();
                    ensure!(
                        (PLANNED.contains(&op) || FILED.contains(&op) || op == "edit")
                            && operation.get("token").is_none(),
                        "Expected musical operations with one outer token"
                    );
                }
                for mut operation in operations.clone() {
                    operation["token"] = json!(token);
                    let apply = |desk: &mut Self| -> Result<Value> {
                        let (command, mut options) = collaboration::options(&operation, false)?;
                        ensure!(
                            chain.before.is_none() || options.merge,
                            "Inspect the updated song before continuing this sequence"
                        );
                        options.chain = Some(&chain);
                        desk.execute(&command, false, options)
                    };
                    match apply(self) {
                        Ok(result) => {
                            chain.before = chain.after.take();
                            let next = field(&result, "token")?;
                            let edit = result["edit_token"]
                                .as_str()
                                .filter(|t| *t == next && *t != token);
                            if let Some(t) = edit {
                                receipts.push(t.to_owned());
                            }
                            let mut outcome = json!({"edit_token":edit,"changed":edit.is_some()});
                            if let Some(id) = result.get("id") {
                                outcome["id"] = id.clone();
                            }
                            if let Some(id) = result.get("operation_id") {
                                outcome["operation_id"] = id.clone();
                            }
                            outcomes.push(outcome);
                            token = next.to_owned();
                        }
                        Err(e) => {
                            return Ok(
                                json!({"token":token,"receipts":receipts,"outcomes":outcomes,"failed_index":outcomes.len(),"stopped":format!("{e:#}")}),
                            )
                        }
                    }
                }
                return Ok(json!({"token":token,"receipts":receipts,"outcomes":outcomes}));
            }
            "inspect" => return inspect_as(self.path()?, None, &self.agent.0),
            "activity" | "changes" => return self.activity(cmd),
            "plugin_inspect" | "parameters" => {
                let path = self.path()?;
                let expected = cmd.get("token").map(|_| field(cmd, "token")).transpose()?;
                let view = snapshot(path, expected)?;
                let root = path.parent().context("Missing folder")?;
                if op == "parameters" {
                    return parameters(root, &view, cmd);
                }
                return pact::inspect_op(Some(root), Some(&view), cmd);
            }
            "save_plugin" | "save_preset" | "list_presets" => {
                let path = self.path()?;
                let expected = cmd.get("token").map(|_| field(cmd, "token")).transpose()?;
                let view = snapshot(path, expected)?;
                let root = path.parent().context("Missing folder")?;
                if op == "list_presets" {
                    return pact::list_presets(root, &view, cmd);
                }
                let songs: Vec<_> = std::iter::once(path).chain(self.saved.path()).collect();
                if op == "save_preset" {
                    return pact::save_preset(root, &view, cmd, &songs);
                }
                return pact::save_op(root, &view, cmd, &songs);
            }
            "refresh" => {
                let path = self.path()?;
                let (v, history) = self.editor.open_workspace(path, "musician")?;
                let mut song = display::song(path, &v)?;
                song["inverses"] = json!(self.editor.take_inverses());
                if let Some(history) = history {
                    song["history"] = json!(history);
                }
                let mut reply = json!({"status":"Shared edit received"});
                reply["song"] = song;
                return Ok(reply);
            }
            _ => {}
        }
        let path = self.path()?.to_owned();
        let keys: &[&str] = match op {
            "undo" | "redo" if desktop && cmd["direct"] == true => {
                &["op", "token", "direct", "checked"]
            }
            "undo" | "redo" => &["op", "token", "checked", "global"],
            "preview_revert" => &["op", "token", "target"],
            "revert" => &["op", "token", "target", "checked"],
            "tempo" => &["op", "token", "bpm", "direct"],
            _ => &[],
        };
        if !keys.is_empty() {
            ensure!(
                cmd.as_object()
                    .is_some_and(|m| m.keys().all(|k| keys.contains(&k.as_str()))),
                "Unexpected fields for {op}"
            );
        }
        let actor = if desktop { "musician" } else { &self.agent.0 };
        let mut view = if op == "preview_revert" && cmd.get("target").is_some() {
            Arc::new(music::project(
                &path,
                json!({"op":"preview_revert","expected":field(cmd,"token")?,"target":field(cmd,"target")?}),
            )?)
        } else if options.merge {
            self.editor.edit_base(&path, field(cmd, "token")?, actor)?
        } else {
            Arc::new(self.view(cmd)?)
        };
        if let Some((origin, score)) = options.chain.and_then(|chain| chain.before.as_ref()) {
            ensure!(
                view["score"]["playlist"].is_object(),
                "The Playlist was replaced"
            );
            Arc::make_mut(&mut view)["token"] = origin.clone();
            Arc::make_mut(&mut view)["score"] = score.clone();
        }
        let token = field(&view, "token")?;
        let root = path.parent().context("Missing folder")?;
        options.validate_inputs(&view["score"])?;
        let submission = Submission::new(&self.editor, &path, &view, cmd, actor, options);
        let run = |req| submission.run(req);
        match op {
            _ if PLANNED.contains(&op) || FILED.contains(&op) => self.arrangement(&submission),
            "preview_revert" => {
                field(cmd, "target")?;
                Ok(Arc::unwrap_or_clone(view))
            }
            "revert" => run(
                json!({"op":"revert","target":field(cmd,"target")?,"checked":field(cmd,"checked")?}),
            ),
            "edit_history" => {
                Ok(json!({"history":music::edit_history(&path,token,Some(actor))?,"token":token}))
            }
            "preview_preset" => {
                let edits = pact::load_preset_edits(root, &view, cmd)?;
                let mut request = json!({"op":"preview","edits":edits});
                for key in ["start", "stop", "targets", "region"] {
                    if let Some(value) = cmd.get(key) {
                        request[key] = value.clone();
                    }
                }
                run(request)
            }
            "preview" | "render" | "play_graph" => {
                let mut request = cmd.clone();
                request.as_object_mut().unwrap().remove("token");
                run(request)
            }
            "undo" | "redo"
                if desktop && cmd["direct"] == true && view["score"].get("playlist").is_some() =>
            {
                let history = music::edit_history(&path, token, Some(actor))?;
                let target = history[usize::from(op == "redo")]
                    .last()
                    .context("No matching edit to reverse")?;
                let preview = run(json!({"op":"preview_revert","target":target}))?;
                run(json!({"op":op,"checked":preview["digest"]}))
            }
            "undo" | "redo" => {
                let mut req = json!({"op":op,"playable":true});
                if let Some(checked) = cmd.get("checked") {
                    req["checked"] = checked.clone();
                }
                if let Some(global) = cmd.get("global") {
                    req["global"] = global.clone();
                }
                run(req)
            }
            "edit" => run(json!({"op":"edit","edits":cmd["edits"],"playable":true})),
            "handoff" => {
                let out = target()?;
                ensure!(out.symlink_metadata().is_err(), "Choose a new request path");
                let mut task = harness::task(&path, &view, cmd)?;
                let notes = harness::audio_notes(cmd)?;
                let files: Vec<PathBuf> = (1..=notes.len())
                    .map(|n| out.with_extension(format!("note-{n}.wav")))
                    .collect();
                ensure!(
                    files
                        .iter()
                        .all(|f| *f != out && f.symlink_metadata().is_err()),
                    "Choose a new request name"
                );
                if !notes.is_empty() {
                    let mut entries = vec![];
                    for ((recorded, bytes), file) in notes.iter().zip(&files) {
                        fresh(file, bytes)?;
                        let mut entry = note::describe(recorded, bytes);
                        entry["file"] = json!(file.file_name().unwrap().to_string_lossy());
                        entries.push(entry);
                    }
                    task["audio_notes"] = json!(entries);
                }
                fresh(&out, &serde_json::to_vec_pretty(&task)?)?;
                Ok(json!({"saved":out,"status":"Saved local request"}))
            }
            "export" => {
                let out = target()?;
                let [a, b] = export_bounds(&view, cmd)?;
                let tail = music::length::Tail::parse(cmd.get("tail"))?;
                let mut request = json!({"op":"export","out":out,"tail":tail.name()});
                if a != 0 || view["frames"] != b {
                    request["start"] = json!(a);
                    request["stop"] = json!(b);
                }
                let mut result = run(request)?;
                result["exported"] = json!(true);
                result["saved"] = json!(out);
                result["status"] = json!(format!("Exported {}", out.display()));
                Ok(result)
            }
            "listen" => {
                let tail =
                    music::length::MAX_TAIL_SECONDS * view["rate"].as_u64().context("rate")?;
                let spans = json!([[0, view["frames"].as_u64().context("frames")? + tail]]);
                let mut listener = self
                    .listener
                    .take()
                    .unwrap_or_else(|| listen::Listener::new(&path, &view, spans.clone()));
                listener.follow(spans);
                let result = listener.call(
                    cmd.get("arguments").unwrap_or(&json!({})),
                    None,
                    Some(token),
                );
                if listener.has_audio() {
                    self.listener = Some(listener);
                }
                Ok(result?.0)
            }
            "section" => {
                let mut regions = view["score"].get("regions").cloned().unwrap_or(json!({}));
                let name = field(cmd, "name")?;
                let flag = |key| match cmd.get(key) {
                    None => Ok(false),
                    Some(v) => v
                        .as_bool()
                        .with_context(|| format!("Expected a boolean for {key}")),
                };
                let remove = flag("remove")?;
                let replace = flag("replace")?;
                let fixed = flag("fixed")?;
                let name = if remove || replace { name } else { name.trim() };
                let mut edits = vec![];
                if remove {
                    ensure!(
                        !replace
                            && !fixed
                            && cmd.get("span").is_none()
                            && cmd.get("ticks").is_none(),
                        "Remove a section by name without new bounds"
                    );
                    let bounds = regions
                        .as_object_mut()
                        .and_then(|r| r.remove(name))
                        .context("Section missing")?;
                    for kind in ["notes", "clips"] {
                        for (key, item) in view["score"][kind].as_object().into_iter().flatten() {
                            if item["span"] == name {
                                edits.push(json!({"path":[kind,key,"span"],"value":bounds}))
                            }
                        }
                    }
                } else {
                    if replace {
                        ensure!(regions.get(name).is_some(), "Section missing");
                    } else {
                        ensure!(
                            !name.is_empty() && regions.get(name).is_none(),
                            "Choose a new section name or use replace:true"
                        );
                    }
                    let bounds = match (cmd.get("span"), cmd.get("ticks")) {
                        (Some(span), None) => span.clone(),
                        (None, Some(ticks)) => {
                            let ticks: [u64; 2] = serde_json::from_value(ticks.clone())
                                .context("Expected a pair of nonnegative ticks")?;
                            json!(ticks.map(|tick| json!({"beat":music::playlist::beat(tick)})))
                        }
                        _ => bail!("Supply either span or ticks for the section"),
                    };
                    let clock = music::Clock::new(
                        view["rate"].as_u64().context("Missing rate")?.try_into()?,
                        horizon(&view)?,
                        &view["score"],
                    )?;
                    regions[name] = clock.section_span(&view["score"], &bounds, fixed)?;
                }
                edits.push(json!({"path":["regions"],"value":regions}));
                run(json!({"op":"edit","edits":edits}))
            }
            "import" => {
                let playlist = view["score"].get("playlist").is_some();
                for k in cmd.as_object().into_iter().flat_map(|m| m.keys()) {
                    ensure!(
                        matches!(
                            k.as_str(),
                            "op" | "token" | "direct" | "path" | "start" | "track" | "row" | "source"
                        ),
                        "Unexpected field {k} for import. Use path, optional track and either source:true or start and an optional Playlist row."
                    );
                }
                let row = music::playlist::clip_row(cmd)?;
                ensure!(playlist || row.is_none(), "Only a Playlist has rows");
                let source = cmd
                    .get("source")
                    .map(|v| v.as_bool().context("source must be a boolean"))
                    .transpose()?
                    .unwrap_or(false);
                ensure!(!source || playlist, "Only a Playlist has audio sources");
                ensure!(
                    !source || (row.is_none() && cmd.get("start").is_none()),
                    "Omit start and row to load a source without placing it"
                );
                let track = cmd
                    .get("track")
                    .map(|v| v.as_str().context("Name the track by its ID"))
                    .transpose()?;
                ensure!(
                    track.is_none_or(|id| view["score"]["tracks"][id].is_object()),
                    "Unknown track"
                );
                let src = Path::new(field(cmd, "path")?);
                let start = match cmd.get("start") {
                    None | Some(Value::Null) => 0,
                    Some(start) => start.as_u64().context("Choose a start frame")?,
                };
                let bound = horizon(&view)?;
                ensure!(start < bound, "Place the playhead inside the song");
                let rate = view["rate"].as_u64().context("rate")?;
                let title = src
                    .file_stem()
                    .context("Missing filename")?
                    .to_string_lossy();
                let import = arrangement::Import::copy(root, src, rate, playlist)?.named(
                    &view["files"],
                    &self.folders(root),
                    &title,
                );
                let key = Uuid::new_v4().simple().to_string();
                let name = &import.name;
                let before = &import.pin;
                let song_frames = if import.rate as u64 == rate {
                    import.frames
                } else {
                    ((import.frames as u128 * rate as u128).div_ceil(import.rate as u128)).max(1)
                        as u64
                };
                let end = bound.min(start.saturating_add(song_frames));

                let mut clip = key.clone();
                let mut on = track.unwrap_or(&key).to_owned();
                let mut edits = vec![];
                if playlist {
                    let (id, lane, rows) = arrangement::audio_clip(
                        &view["score"],
                        track,
                        &title,
                        &import,
                        rate.try_into()?,
                        (!source).then_some([start, end]),
                    )?;
                    clip = id;
                    on = lane;
                    edits = rows;
                    if let Some(n) = row {
                        edits.push(json!({"path":["clips",clip,"row"],"value":n}));
                    }
                } else {
                    if track.is_none() {
                        edits.push(json!({"path":["tracks",key],"value":{"name":title}}));
                    }
                    edits.extend([
                        json!({"path":["takes",key],"value":name}),
                        json!({"path":["clips",key],"value":{"take":key,"track":on,"span":[start,end]}}),
                    ]);
                }
                let mut result = finish_import(&path, name, before, import.file, || {
                    run(
                        json!({"op":"edit","actor":actor,"expected":token,"files":{name.clone():before},"edits":edits,
                        "prepare":playlist}),
                    )
                })?;
                result["id"] = json!(clip);
                result["track"] = json!(on);
                Ok(result)
            }
            _ => bail!("Unknown authoring operation {op}"),
        }
    }
}

fn finish_import(
    path: &Path,
    name: &str,
    before: &str,
    copy: Option<tempfile::NamedTempFile>,
    commit: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    let Some(copy) = copy else {
        return commit();
    };
    let _assets = music::reserve_import(path)?;
    let dst = path.parent().context("Missing song folder")?.join(name);
    let folder = dst.parent().context("Missing folder")?;
    let made = !folder.exists();
    fs::create_dir_all(folder)?;
    if let Err(e) = copy.persist_noclobber(&dst) {
        if made {
            let _ = fs::remove_dir(folder);
        }
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            bail!("Another sound took this name. Try again.");
        }
        return Err(e.into());
    }
    let result = commit();
    // SAFETY: Never delete an ambiguous or replaced recording. Clean only a
    //   verified private copy when a fresh read confirms rejection.
    if result.is_err()
        && snapshot(path, None).is_ok_and(|fresh| fresh["files"].get(name).is_none())
        && !dst.is_symlink()
        && hash(&dst).is_ok_and(|d| d == before)
    {
        fs::remove_file(&dst)
            .with_context(|| format!("Import rejected. The copy remains at {}", dst.display()))?;
        if made {
            let _ = fs::remove_dir(folder);
        }
    }
    result
}

#[test]
fn imported_audio_can_share_a_playlist_row_without_changing_its_track() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("Hit.wav");
    fs::write(&file, listen::wav(48000, &[[0.5; 2]; 64], false)?)?;
    for playlist in [false, true] {
        let path = dir.path().join(format!("song-{playlist}.phlp"));
        let mut desk = Desk::default();
        let empty = desk.request(&json!({"op":"new","playlist":playlist,"path":path}), false)?;
        let mut cmd = json!({"op":"import","token":empty["token"],"path":file,"row":1});
        if !playlist {
            assert!(desk.request(&cmd, false).is_err());
            continue;
        }
        for invalid in [json!(0), json!(501), json!("2"), json!(null)] {
            cmd["row"] = invalid;
            assert!(desk.request(&cmd, false).is_err());
        }
        cmd["row"] = json!(1);
        let first = desk.request(&cmd, false)?;
        let id = field(&first, "id")?;
        assert_eq!(first["score"]["clips"][id]["row"], 1);
        cmd["token"] = first["token"].clone();
        cmd["track"] = first["track"].clone();
        cmd["row"] = json!(500);
        let next = desk.request(&cmd, false)?;
        let copy = &next["score"]["clips"][field(&next, "id")?];
        assert_eq!(copy["row"], 500);
        assert_eq!(copy["track"], first["track"]);
        assert_eq!(next["score"]["clips"][id]["row"], 1);
    }
    Ok(())
}

#[test]
fn rejected_import_removes_only_its_own_unchanged_copy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("song.phlp");
    let mut peer = Desk::default();
    let original = peer.request(&json!({"op":"new","playlist":false,"path":path}), false)?;
    let dst = root.join("test.wav");
    for replaced in [false, true] {
        let mut copy = tempfile::NamedTempFile::new_in(root)?;
        copy.write_all(&listen::wav(48000, &[[0.5; 2]; 16], false)?)?;
        let before = hash(copy.path())?;
        let result = finish_import(&path, "test.wav", &before, Some(copy), || {
            if replaced {
                fs::write(&dst, b"independent recording")?;
            } else {
                peer.request(&json!({"op":"section","name":"other","span":[0,100],"token":original["token"]}),false)?;
            }
            peer.request(
                &json!({"op":"section","name":"stale","span":[0,100],"token":original["token"]}),
                false,
            )
        });
        assert!(result.is_err());
        assert_eq!(dst.exists(), replaced);
    }
    assert_eq!(fs::read(dst)?, b"independent recording");
    assert_eq!(
        snapshot(&path, None)?["score"]["regions"],
        json!({"other":[0,100]})
    );
    Ok(())
}

#[test]
fn a_new_sound_takes_a_name_no_other_sound_has() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let shared = dir.path().join("Shared");
    fs::create_dir_all(shared.join("Samples"))?;
    fs::write(
        shared.join("Samples").join("Kick.wav"),
        b"another song's kick",
    )?;
    let song = shared.join("Song.phlp");
    Desk::default().request(&json!({"op":"new","playlist":true,"path":song}), false)?;
    let wav = |name: &str, level: f32| -> Result<PathBuf> {
        let folder = dir.path().join(format!("{level}"));
        fs::create_dir_all(&folder)?;
        let path = folder.join(name);
        fs::write(&path, listen::wav(48_000, &[[level; 2]; 64], false)?)?;
        Ok(path)
    };
    let (kick, other) = (wav("Kick.wav", 0.5)?, wav("Kick.wav", 0.25)?);
    let mut desk = Desk::default();
    let open = json!({"op":"open","path":song,"work_root":dir.path().join("Unsaved")});
    let opened = desk.request(&open, true)?;
    let work = desk.take_working().context("a working copy")?;
    let mut token = opened["song"]["token"].clone();
    let mut load = |file: &Path| -> Result<Value> {
        let track = json!({"op":"add_track","kind":"instrument","file":file,"token":token});
        let v = desk.request(&track, false)?;
        token = v["token"].clone();
        Ok(v)
    };
    let take = |v: &Value| {
        v["score"]["takes"][v["score"]["playlist"]["samplers"][v["id"].as_str().unwrap()]["take"]
            .as_str()
            .unwrap()]
        .clone()
    };
    let first = load(&kick)?;
    assert_eq!(take(&first), "Samples/Kick_2.wav");
    assert_eq!(take(&load(&other)?), "Samples/Kick_3.wav");
    let again = load(&kick)?;
    assert_eq!(take(&again), "Samples/Kick_2.wav");
    let samples = work.dir().join("Samples");
    assert_eq!(fs::read_dir(&samples)?.count(), 2);
    assert_eq!(
        fs::read(shared.join("Samples").join("Kick.wav"))?,
        b"another song's kick"
    );
    drop(desk);
    drop(work);
    Ok(())
}
