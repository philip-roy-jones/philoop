//! Optional, one-shot local requests. No discovery step runs a program.
//! The launch plan lives only in this process and is consumed exactly once.
use super::*;
use adapter::Installation;
pub use permissions::{permission_modes, Approval, PermissionMode};
use permissions::{Action, Protocol};
use std::{
    collections::{BTreeMap, VecDeque},
    env,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use transcript::{Decoder, Transcript};

mod adapter;
mod configuration;
mod permissions;
mod transcript;

/// Default for the per-request timing control. A selection or a part-only
/// request stays local even if the musician mentions the current BPM.
pub fn keep_timing(text: &str, whole_song: bool) -> bool {
    if !whole_song {
        return true;
    }
    let mut timing = false;
    let mut adjusting = false;
    let mut composing = false;
    let mut song = false;
    let mut previous = "";
    let lower = text.to_ascii_lowercase();
    for word in lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
    {
        match word {
            "only" | "solely" | "exclusively" | "unchanged" | "preserve" | "keep" | "not"
            | "never" | "dont" => return true,
            "t" if previous == "don" => return true,
            "set" | "change" | "adjust" | "increase" | "raise" | "decrease" | "lower"
            | "reduce" | "automate" | "double" | "halve" => adjusting = true,
            "tempo" | "bpm" | "meter" | "metre" | "swing" => timing = true,
            "signature" if previous == "time" => timing = true,
            "create" | "make" | "compose" | "generate" | "write" | "produce" | "build" => {
                composing = true
            }
            "song" | "composition" if !matches!(previous, "this" | "the" | "my") => song = true,
            _ => {}
        }
        previous = word;
    }
    !(adjusting && timing || composing && song)
}

#[test]
fn timing_defaults_for_live_requests() {
    for text in [
        "Create an original 16-bar drum arrangement with a custom drum kit. Only work on drums.",
        "Create an original 16-bar piano arrangement with a custom instrument. Only work on piano",
        "Work ONLY on drums at 140 BPM in this song.",
        "Add a bass part",
        "Create a signature bass for this song",
        "Leave the song tempo unchanged and add strings",
        "Add drums at the current BPM",
        "Don't change the tempo",
        "Keep the meter and change the bass",
        "",
    ] {
        assert!(keep_timing(text, true));
    }
    for text in [
        "Create a song",
        "Write an original song with two verses",
        "Change the time signature",
        "Set tempo to 164 BPM",
        "Increase the swing",
    ] {
        assert!(!keep_timing(text, true));
        assert!(keep_timing(text, false));
    }
}

pub fn task(path: &Path, v: &Value, cmd: &Value) -> Result<Value> {
    ensure!(
        cmd.as_object()
            .is_some_and(|obj| obj.keys().all(|key| matches!(
                key.as_str(),
                "op" | "token"
                    | "path"
                    | "text"
                    | "track"
                    | "frames"
                    | "regions"
                    | "notes"
                    | "clips"
                    | "selection"
                    | "provider"
                    | "model"
                    | "custom_model"
                    | "effort"
                    | "entry"
                    | "listen"
                    | "audio_notes"
            ))),
        "Use frames or regions to select a passage"
    );
    if cmd.get("notes").is_some() || cmd.get("clips").is_some() {
        ensure!(
            cmd["frames"].is_array(),
            "Supply the exact frame range of the selected items"
        );
    }
    let request = match cmd.get("text") {
        Some(text) => text.as_str().context("Expected text")?,
        None => "",
    };
    ensure!(
        !request.trim().is_empty() || cmd.get("audio_notes").is_some(),
        "Enter a request or record an audio note"
    );
    let mut t = json!({"format":"philoop.handoff/1","workspace":path.file_name().unwrap().to_string_lossy(),"expected_token":v["token"],"project_sha256":v["project_sha256"],"digest":v["digest"],"request":request});
    ensure!(
        cmd.get("regions").is_none() || cmd.get("frames").is_none(),
        "Choose frames or sections"
    );
    ensure!(
        cmd.get("track").is_some() || (cmd.get("notes").is_none() && cmd.get("clips").is_none()),
        "Include the selected track"
    );
    if let Some(names) = cmd.get("regions") {
        let names = names
            .as_array()
            .filter(|a| !a.is_empty())
            .context("Select sections")?;
        let mut spans = vec![];
        for name in names {
            ensure!(name.is_string(), "Expected section name");
            spans.push(span(v, name)?)
        }
        if names.len() == 1 {
            t["region"] = names[0].clone();
            t["frames"] = json!(spans[0])
        } else {
            t["regions"] = json!(names);
            t["spans"] = json!(spans)
        }
    } else if let Some(interval) = cmd.get("frames") {
        ensure!(interval.is_array(), "Supply a frame pair");
        t["frames"] = json!(span(v, interval)?)
    }
    if let Some(selection) = cmd.get("selection") {
        ensure!(
            selection.as_object().is_some_and(|m| m
                .keys()
                .all(|k| matches!(k.as_str(), "clip" | "instrument" | "events"))),
            "A selection names a clip and optionally an instrument and event IDs."
        );
        let clip = field(selection, "clip")?;
        let list = music::playlist::Playlist::read(&v["score"])?;
        let (pattern_id, primary) = list.note_source(clip).context("Selected clip changed")?;
        let pattern = list
            .patterns
            .get(pattern_id)
            .context("Selected clip changed")?;
        let instrument = arrangement::instrument_arg(selection)?;
        if let Some(track) = instrument {
            ensure!(
                music::playlist::track_row(&v["score"], track)
                    .is_ok_and(|t| t.kind == music::playlist::Kind::Instrument),
                "Selected instrument changed"
            );
        }
        if let Some(ids) = selection.get("events") {
            let track = instrument.unwrap_or(primary);
            let notes = pattern
                .part(primary, track)
                .context("Selected instrument part changed")?;
            let mut selected = BTreeSet::new();
            for id in ids
                .as_array()
                .filter(|ids| !ids.is_empty())
                .context("Expected event IDs")?
            {
                ensure!(
                    selected.insert(id.as_str().context("Expected event ID")?),
                    "Duplicate event"
                );
            }
            ensure!(
                selected.iter().all(|id| notes.contains_key(*id)),
                "Selected notes changed"
            );
        }
        t["selection"] = selection.clone();
    }
    if let Some(track) = cmd.get("track") {
        let key = music::playlist::master_key(field(cmd, "track")?);
        let row = &v["score"]["tracks"][key];
        ensure!(key == "backing" || row.is_object(), "Track changed");
        t["track"] = track.clone();
        for kind in ["notes", "clips"] {
            if let Some(ids) = cmd.get(kind) {
                for id in ids
                    .as_array()
                    .filter(|ids| !ids.is_empty())
                    .context("Invalid selection")?
                {
                    let entry = &v["score"][kind][id.as_str().context("Invalid ID")?];
                    ensure!(
                        entry.is_object()
                            && if kind == "notes" {
                                if v["score"].get("playlist").is_some() {
                                    entry["instrument"] == key
                                } else {
                                    row["instruments"]
                                        .as_array()
                                        .is_some_and(|a| a.contains(&entry["instrument"]))
                                }
                            } else {
                                entry["track"].as_str().unwrap_or("backing") == key
                            },
                        "Selection changed"
                    );
                    let [left, right] = span(v, &entry["span"])?;
                    let [start, end] = span(v, &cmd["frames"])?;
                    ensure!(
                        start <= left && right <= end,
                        "Selection outside the approved interval"
                    );
                }
                t[kind] = ids.clone();
            }
        }
    }
    Ok(t)
}

/// Send a literal workspace request to an explicitly chosen local program.
/// This Rust-only entry point grants folder access, never a listening lease.
/// Choose the executable and arguments independently of all project data.
pub fn ask(
    desk: &Desk,
    request: &Value,
    executable: &Path,
    args: &[String],
) -> Result<std::process::ExitStatus> {
    ensure!(
        executable.is_absolute() && executable.is_file(),
        "Choose a trusted absolute executable path"
    );
    ensure!(
        request.get("audio_notes").is_none(),
        "Audio notes need a desktop agent session or a saved request"
    );
    let path = desk.path()?;
    let payload = task(path, &desk.view(request)?, request)?;
    let mut command = program(executable);
    configuration::detach(&mut command);
    let mut child = command
        .args(args)
        .current_dir(path.parent().context("Missing project folder")?)
        .stdin(Stdio::piped())
        .spawn()?;
    let written = writeln!(
        child.stdin.take().context("Missing input pipe")?,
        "{payload}"
    );
    let status = child.wait()?;
    written?;
    ensure!(status.success(), "Harness exited with {status}");
    Ok(status)
}

/// Authenticate a request against a workspace path supplied independently by
/// the musician. Reconstruct all focus fields through Philoop. Never follow a
/// path in a request.
pub fn verify_request(approved: &Path, data: &Value) -> Result<Value> {
    let path = editable(approved)?;
    ensure!(
        is_song_path(&path),
        "Expected an approved Philoop song (.phlp)"
    );
    let view = snapshot(&path, Some(field(data, "expected_token")?))?;
    let mut cmd = json!({"text":data["request"].as_str().context("Missing request")?});
    let saved = data.get("listening").is_none();
    let notes = data.get("audio_notes");
    if let Some(entries) = notes {
        audio_note_entries(entries, saved)?;
        cmd["audio_notes"] = json!(true);
    }
    for k in ["track", "notes", "clips", "selection"] {
        if let Some(v) = data.get(k) {
            cmd[k] = v.clone();
        }
    }
    if let Some(region) = data.get("region") {
        cmd["regions"] = json!([region]);
    } else if let Some(regions) = data.get("regions") {
        cmd["regions"] = regions.clone();
    } else if let Some(frames) = data.get("frames") {
        cmd["frames"] = frames.clone();
    }
    let mut expected = task(&path, &view, &cmd)?;
    if let Some(entries) = notes {
        expected["audio_notes"] = entries.clone();
    }
    let mut received = data.clone();
    if !saved {
        let fields = received.as_object_mut().context("Expected a request")?;
        if fields["listening"].get("activity").is_some() {
            ensure!(
                fields.remove("keep_timing").is_some_and(|v| v.is_boolean()),
                "Missing timing setting"
            );
        }
        fields.remove("listening");
        if let Some(earlier) = fields.remove("conversation") {
            conversation(earlier["earlier"].clone())?;
        }
    }
    ensure!(
        received == expected,
        "Check the requested project, revision and selection"
    );
    Ok(view)
}

fn fields(entry: &Value, keys: &[&str]) -> bool {
    entry
        .as_object()
        .is_some_and(|m| m.len() == keys.len() && m.keys().all(|k| keys.contains(&k.as_str())))
}
fn length(seconds: &Value) -> bool {
    seconds
        .as_f64()
        .is_some_and(|s| (0.0..=note::SECONDS as f64).contains(&s))
}
fn listed(notes: &Value) -> Result<&Vec<Value>> {
    notes
        .as_array()
        .filter(|a| (1..=note::MOST).contains(&a.len()))
        .with_context(|| format!("Expected 1 to {} audio notes", note::MOST))
}

/// Check a request's audio notes as data. A saved request names each WAV
/// beside it with its SHA-256. A live request offers the listening tool.
fn audio_note_entries(notes: &Value, saved: bool) -> Result<()> {
    if !saved {
        ensure!(
            fields(notes, &["tool", "seconds", "workflow"]),
            "Unexpected audio note fields"
        );
        ensure!(
            listed(&notes["seconds"])?.iter().all(length),
            "Invalid audio note length"
        );
        return Ok(());
    }
    for entry in listed(notes)? {
        ensure!(
            fields(entry, &["file", "sha256", "seconds"]) && length(&entry["seconds"]),
            "Unexpected audio note fields"
        );
        let file = field(entry, "file")?;
        ensure!(
            Path::new(file).file_name() == Some(std::ffi::OsStr::new(file))
                && file.ends_with(".wav"),
            "Expected an audio note beside the request"
        );
        let digest = field(entry, "sha256")?;
        ensure!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "Invalid audio note digest"
        );
    }
    Ok(())
}

/// Earlier messages from the desktop's conversation, checked as data. Each
/// run starts the harness fresh, so these carry the context forward.
fn conversation(earlier: Value) -> Result<Value> {
    let turns = earlier.as_array().context("Expected earlier messages")?;
    ensure!(turns.len() <= 48, "Too many earlier messages");
    for t in turns {
        ensure!(
            t.as_object().is_some_and(|m| m
                .keys()
                .all(|k| matches!(k.as_str(), "from" | "text" | "audio_notes" | "status")))
                && matches!(t["from"].as_str(), Some("musician" | "agent"))
                && t["text"].is_string()
                && t.get("audio_notes")
                    .is_none_or(|n| listed(n).is_ok_and(|n| n.iter().all(length)))
                && t.get("status").is_none_or(Value::is_string),
            "Unexpected earlier message"
        );
    }
    ensure!(
        serde_json::to_vec(&earlier)?.len() <= 256 * 1024,
        "The conversation is too long. Start a new one."
    );
    Ok(earlier)
}

/// Read a request's audio notes, in order, in the form the agent hears.
pub(super) fn audio_notes(cmd: &Value) -> Result<Vec<(note::Note, Vec<u8>)>> {
    let Some(paths) = cmd.get("audio_notes") else {
        return Ok(vec![]);
    };
    let mut notes = vec![];
    for (i, path) in listed(paths)?.iter().enumerate() {
        let path = Path::new(path.as_str().context("Expected an audio note WAV path")?);
        let note = note::Note::read(path)
            .with_context(|| format!("Could not read audio note {}", i + 1))?;
        ensure!(!note.samples.is_empty(), "Audio note {} is empty", i + 1);
        let bytes = note.wav()?;
        notes.push((note, bytes));
    }
    Ok(notes)
}

fn program(p: &Path) -> Command {
    philoop_engine::helper(p)
}
fn nonce() -> String {
    Uuid::new_v4().simple().to_string()
}
fn plain_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = p.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            let b = rest.as_bytes();
            if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
                return PathBuf::from(rest);
            }
        }
    }
    p.to_path_buf()
}
pub fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
}
pub fn effort_label(effort: &str) -> &'static str {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        "ultra" => "Ultra",
        "" => "Default",
        _ => "Custom",
    }
}
struct Install {
    stage: tempfile::TempDir,
    destination: PathBuf,
}
impl Install {
    fn commit(self) -> Result<()> {
        let key = self
            .destination
            .file_name()
            .and_then(|v| v.to_str())
            .context("Invalid destination")?;
        let Installation::Npm { package, entries } = adapter::find(key)?.installation else {
            bail!("This harness uses a manual installer");
        };
        let prefix = self.stage.path().join("package");
        let root = prefix.canonicalize()?;
        ensure!(
            root.parent() == Some(self.stage.path().canonicalize()?.as_path())
                && !prefix.is_symlink(),
            "Invalid package folder"
        );
        let dir = prefix.join("node_modules").join(package);
        ensure!(
            entries.iter().any(|f| dir
                .join(f)
                .canonicalize()
                .is_ok_and(|p| p.is_file() && p.starts_with(&root))),
            "Missing local harness entry point"
        );
        ensure!(
            !self.destination.try_exists()? && !self.destination.is_symlink(),
            "Harness folder occupied"
        );
        fs::rename(prefix, self.destination)?;
        Ok(())
    }
}
fn installation_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(home) =
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
    {
        dirs.extend([home.join(".local/bin"), home.join(".bun/bin")]);
    }
    if cfg!(windows) {
        let extra = adapter::ALL
            .iter()
            .flat_map(|a| a.windows_dirs.iter().copied());
        for (k, rel) in extra.chain([
            ("LOCALAPPDATA", "Microsoft/WinGet/Links"),
            ("ProgramFiles", "nodejs"),
            ("LOCALAPPDATA", "Programs/nodejs"),
            ("APPDATA", "npm"),
        ]) {
            if let Some(p) = env::var_os(k) {
                dirs.push(PathBuf::from(p).join(rel))
            }
        }
    } else {
        dirs.extend([
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            "/usr/bin".into(),
        ])
    }
    dirs
}
fn scan(root: &Path, path_only: bool) -> Result<Value> {
    let dir = home()?.join("Harnesses");
    let cwd = env::current_dir()?.canonicalize()?;
    let mut dirs = if path_only {
        Vec::new()
    } else {
        installation_dirs()
    };
    dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    dirs.retain(|p| p.is_absolute() && !p.to_string_lossy().starts_with(r"\\"));
    let safe = |p: PathBuf| {
        let p = p.canonicalize().ok()?;
        (p.is_file() && !p.starts_with(root) && p.parent() != Some(cwd.as_path())).then_some(p)
    };
    let native = |id: &str| {
        dirs.iter().find_map(|d| {
            let p = safe(d.join(format!("{id}{}", env::consts::EXE_SUFFIX)))?;
            #[cfg(windows)]
            if !p.extension()?.eq_ignore_ascii_case("exe") {
                return None;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if p.metadata().ok()?.permissions().mode() & 0o111 == 0 {
                    return None;
                }
            }
            Some(p)
        })
    };
    let node = native("node");
    let mut modules = vec![];
    for p in node
        .iter()
        .filter_map(|n| n.parent())
        .chain(dirs.iter().map(PathBuf::as_path))
    {
        modules.push(p.join("node_modules"));
        if let Some(parent) = p.parent() {
            modules.push(parent.join("lib/node_modules"))
        }
    }
    let npm = node.as_ref().and_then(|_| {
        modules
            .iter()
            .find_map(|d| safe(d.join("npm/bin/npm-cli.js")))
    });
    let mut items = vec![];
    for adapter in adapter::ALL {
        let id = adapter.id;
        let mut item = adapter.catalog_item()?;
        let dest = dir.join(id);
        let (managed, entry, occupied) =
            if let Installation::Npm { package, entries } = adapter.installation {
                let package_entry = |m: &Path| {
                    node.as_ref()
                        .and_then(|_| entries.iter().find_map(|f| safe(m.join(package).join(f))))
                };
                let managed = package_entry(&dest.join("node_modules"));
                let entry = managed
                    .clone()
                    .or_else(|| native(id))
                    .or_else(|| modules.iter().find_map(|m| package_entry(m)));
                (managed.is_some(), entry, dest.symlink_metadata().is_ok())
            } else {
                (false, native(id), false)
            };
        item["entry"] = json!(entry);
        item["managed"] = json!(managed);
        item["occupied"] = json!(occupied);
        items.push(item);
    }
    Ok(json!({"ticket":nonce(),"root":dir,"items":items,"node":node,"npm":npm}))
}
fn provider<'a>(catalog: &'a Value, key: &str) -> Result<&'a Value> {
    catalog["items"]
        .as_array()
        .and_then(|a| a.iter().find(|row| row["id"] == key))
        .context("Refresh the list and choose the harness again")
}

struct Review {
    live_focus: Option<Value>,
    info: Value,
    scope: Value,
    folder: PathBuf,
    pins: Vec<(PathBuf, String)>,
    notes: Vec<Vec<u8>>,
    invocation: adapter::Invocation,
    cwd: PathBuf,
    adapter: &'static adapter::Adapter,
    mode: PermissionMode,
}
fn pin(path: &Path) -> Result<(PathBuf, String)> {
    Ok((path.into(), hash(path)?))
}
fn verify(pins: &[(PathBuf, String)]) -> Result<()> {
    for (path, digest) in pins {
        ensure!(hash(path)? == *digest, "Tools changed. Try again.")
    }
    Ok(())
}
fn review(desk: &Desk, mut request: Value, path_only: bool, chat: &mut Chat) -> Result<Review> {
    let fields = request.as_object_mut().context("Expected a request")?;
    let earlier = fields
        .remove("conversation")
        .map(conversation)
        .transpose()?;
    let mode = match fields.remove("permission_mode") {
        Some(value) => serde_json::from_value(value).context("Unknown permission mode")?,
        None => PermissionMode::Ask,
    };
    let live = fields.remove("live");
    let timing_override = if live.is_some() {
        fields
            .remove("keep_timing")
            .map(|v| {
                v.as_bool()
                    .context("Expected keep_timing to be true or false")
            })
            .transpose()?
    } else {
        None
    };
    let archived = if live.is_some() {
        if let Some(label) = fields.remove("chat_id") {
            let id = Uuid::parse_str(label.as_str().context("Invalid chat ID")?)?;
            ensure!(id.get_version_num() == 4, "Invalid chat ID");
            ensure!(*chat.id.get_or_insert(id) == id, "Chat changed");
        }
        fields.remove("activity_since")
    } else {
        None
    };
    let cmd = &request;
    let path = desk.path()?;
    let root = path.parent().unwrap();
    let v = if live.is_some() {
        ensure!(
            cmd.get("token").is_none(),
            "Choose live or an exact revision"
        );
        snapshot(path, None)?
    } else {
        desk.view(cmd)?
    };
    let mut data = task(path, &v, cmd)?;
    let notes = audio_notes(cmd)?;
    let described: Vec<Value> = notes.iter().map(|(n, b)| note::describe(n, b)).collect();
    let cat = scan(root, path_only)?;
    let key = field(cmd, "provider")?;
    let p = provider(&cat, key)?;
    ensure!(
        cmd["listen"] == true && p["entry"] == cmd["entry"],
        "Choose the harness again"
    );
    let adapter = adapter::find(key)?;
    ensure!(
        adapter.modes.contains(&mode),
        "Permission mode unavailable for {}",
        adapter.name
    );
    let (model, effort, model_display) = adapter.selection(cmd)?;
    let entry = field(p, "entry")?;
    let mut pins = vec![pin(Path::new(entry))?];
    let mut argv = vec![entry.to_owned()];
    if Path::new(entry).extension().is_some_and(|s| s == "js") {
        let node = field(&cat, "node")?;
        pins.push(pin(Path::new(node))?);
        argv.insert(0, node.to_owned());
    }
    let host = philoop_engine::bundled("philoop-agent")?;
    ensure!(!host.starts_with(root), "Keep the app outside the song");
    pins.push(pin(&host)?);
    let run = nonce();
    let folder = env::temp_dir()
        .canonicalize()?
        .join(format!("{}{run}", note::RUN_FOLDER));
    ensure!(
        !folder.starts_with(root),
        "Choose a temporary directory outside the song"
    );
    let server = format!("philoop_{}", &run[..10]);
    let spans = data.get("spans").cloned().unwrap_or_else(|| {
        json!([data
            .get("frames")
            .cloned()
            .unwrap_or(json!([0, v["frames"]]))])
    });
    let mut scope = listen::Listener::new(path, &v, spans.clone())
        .scope()
        .clone();
    let mut tools = vec!["listen"];
    if !notes.is_empty() {
        tools.push("audio_note");
        scope["audio_notes"] = json!(described);
    }
    let mut listening = json!({"rate":v["rate"],"spans":spans,"seconds":15});
    let cwd = adapter.path(root);
    let agent_host = adapter.path(&host);
    let cli_folder = adapter.path(&folder);
    let workflow = concat!(
        "Verify the approved .phlp song file independently in the working directory. ",
        "Use philoop_agent JSON lines on stdin with op describe for Playlist operations, the PACT ABI and pact.editor. ",
        "Use op open with the absolute path. Check the workspace identity and call listen before editing. ",
        "For a pinned request verify expected_token and digest. In live chat, listening.activity is present and expected_token marks the reviewed revision. ",
        "Other sessions may edit the song while you work. Review listening.activity and each listen's first excerpt for updates. ",
        "Live activity skips this chat's edits. Stay within the requested parts. Preserve other tracks and shared settings unless asked to change them. ",
        "With keep_timing true, tempo, meter, main swing and tempo automation are locked. Use note timing or the instrument's swing_mix for groove. ",
        "For musical sections use ticks so boundaries follow tempo. ",
        "For more updates send {\"op\":\"activity\",\"since\":\"T\"} to philoop_agent using the last next token. ",
        "Continue while more is true. For full edits use op changes from the same starting token. ",
        "On a conflict inspect and listen again. Keep independent edits and ask before replacing another writer's work. ",
        "Use pact_pack with absolute wasm_file and out paths and optional editor_dir to package compiled PACT WebAssembly and a local web editor into a new .pact file. ",
        "Each web editor needs index.html and agent-view.js. ",
        "Add instruments and effects with add_track (kind instrument), instrument or add_effect using pact_file. ",
        "Use plugin_inspect, plugin_set and plugin_tool to control plugins headlessly. ",
        "For a plugin with has_editor, use plugin_view with a title and a selection of manifest controls or clear:true for the full editor. ",
        "Preserve IDs. Repeat listen on the new revision and compare audio. Explain the changes and controls. ",
        "Name tracks, instruments and controls directly. Link only durable project files, never temporary, run, profile or working-copy paths. Never use a device or send other files."
    );
    data["listening"] = json!({
        "server":server,"tool":"listen","rate":v["rate"],"max_windows":64,
        "max_seconds":15,"philoop_agent":agent_host,"workflow":workflow
    });
    if let Some(live) = &live {
        let displayed = live.as_str().context("Missing live workspace")?;
        let current = field(&v, "token")?;
        same_song(displayed, current)?;
        let since = chat
            .seen
            .as_deref()
            .or_else(|| archived.as_ref().and_then(Value::as_str))
            .filter(|since| same_song(since, current).is_ok())
            .unwrap_or(displayed);
        let actor = collaboration::Agent::session(*chat.id.get_or_insert_with(Uuid::new_v4));
        let activity = crate::activity::since(path, since, current, Some(&actor))?;
        let locked = timing_override.unwrap_or_else(|| {
            let whole_song = ["track", "selection", "frames", "regions"]
                .iter()
                .all(|key| cmd.get(*key).is_none());
            keep_timing(cmd["text"].as_str().unwrap_or_default(), whole_song)
        });
        data["keep_timing"] = json!(locked);
        scope["keep_timing"] = json!(locked);
        scope["activity_actor"] = json!(actor);
        scope["activity_since"] = activity["next"].clone();
        data["listening"]["activity"] = activity;
        data["listening"]["spans"] = spans.clone();
    }
    adapter
        .audio
        .describe(&mut data["listening"], &mut scope, &cli_folder);
    if let Some(earlier) = earlier {
        data["conversation"] = json!({"earlier":earlier,
            "about":"Earlier messages between the musician and you in this song, oldest first. Each run starts you fresh, so read them before acting on the new request. Only the newest message's audio notes can be played."});
    }
    if !notes.is_empty() {
        let seconds: Vec<Value> = described.iter().map(|d| d["seconds"].clone()).collect();
        let note_workflow = adapter.audio.note_workflow();
        data["audio_notes"] =
            json!({"tool":"audio_note","seconds":seconds,"workflow":note_workflow});
        listening["audio_notes"] = json!(seconds);
    }
    let stdin = format!("{}\n", serde_json::to_string_pretty(&data)?);
    let mut invocation = (adapter.launch)(&adapter::Request {
        root: &cwd,
        host: &agent_host,
        folder: &cli_folder,
        server: &server,
        tools: &tools,
        model,
        effort,
        mode,
        stdin: &stdin,
    })?;
    invocation.args.splice(..0, argv);
    let mut files = vec![];
    for file in &invocation.files {
        ensure!(
            listening.get(file.key).is_none(),
            "Duplicate harness settings"
        );
        listening[file.key] = file.value.clone();
        files.push(file.key);
    }
    let info = json!({"id":run,"argv":invocation.args,"cwd":cwd,"harness":adapter.name,"model":model_display,
        "permission_mode":mode,"isolation":adapter.isolation.description,"configuration_files":files,"listening":listening,"stdin":stdin});
    Ok(Review {
        live_focus: live.map(|_| request),
        info,
        scope,
        folder,
        adapter,
        mode,
        pins,
        notes: notes.into_iter().map(|(_, bytes)| bytes).collect(),
        invocation,
        cwd,
    })
}

/// The chat cursor follows updates actually sent to this conversation. A
/// cancelled review must not mark other musicians' edits as seen.
#[derive(Default)]
struct Chat {
    id: Option<Uuid>,
    seen: Option<String>,
}

pub(super) fn same_song(previous: &str, current: &str) -> Result<()> {
    let (id, seq) = crate::activity::position(previous)?;
    let (song, head) = crate::activity::position(current)?;
    ensure!(id == song, "different workspace");
    ensure!(seq <= head, "future token");
    Ok(())
}

impl Review {
    fn check(&self, desk: &Desk, cmd: &Value) -> Result<()> {
        let path = desk.path()?;
        ensure!(
            cmd["id"] == self.info["id"]
                && cmd["listen"] == true
                && self.scope["workspace"] == json!(path),
            "The song changed. Send the message again."
        );
        let reviewed = field(&self.scope, "token")?;
        if let Some(focus) = &self.live_focus {
            ensure!(
                cmd.get("token").is_none(),
                "Choose live or an exact revision"
            );
            let view = snapshot(path, None)?;
            let token = field(&view, "token")?;
            same_song(field(cmd, "live")?, token)?;
            same_song(reviewed, token)?;
            ensure!(self.scope["rate"] == view["rate"], "Rate changed");
            if token != reviewed {
                let task = task(path, &view, focus)?;
                if focus.get("regions").is_some() {
                    let spans = task
                        .get("spans")
                        .cloned()
                        .unwrap_or_else(|| json!([task["frames"]]));
                    ensure!(
                        spans == self.scope["spans"],
                        "Selected sections moved. Select them again."
                    );
                }
                return Ok(());
            }
            ensure!(
                view["digest"] == self.scope["digest"],
                "Song contents changed"
            );
        } else {
            let view = desk.view(cmd)?;
            ensure!(
                view["token"] == reviewed && view["digest"] == self.scope["digest"],
                "The song changed. Send the message again."
            );
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Harness {
    path_only: bool,
    catalog: Value,
    tools: Vec<(PathBuf, String)>,
    active: VecDeque<Active>,
    chats: BTreeMap<u64, Chat>,
    installer: Option<Job>,
    fence: Fence,
}

struct Active {
    session: u64,
    job: Job,
    listening_path: PathBuf,
    notes: usize,
    reviewed_activity: Option<String>,
}

/// Independent of the serial authoring queue. Dropping the exclusive lock
/// revokes both existing and freshly started listeners, even after a crash.
#[derive(Default, Clone)]
pub struct Fence(Arc<Mutex<BTreeMap<u64, Run>>>);

enum Run {
    Preparing,
    Reviewed(Box<Review>),
    Listening(fs::File, PathBuf, Arc<Mutex<Child>>),
}
impl Run {
    fn revoke(self) {
        if let Self::Listening(file, scope, child) = self {
            // EXTERNAL: A concurrent fork can keep the locked file open until exec.
            let _ = file.unlock();
            drop(file);
            let _ = fs::remove_file(&scope);
            let _ = fs::remove_dir_all(scope.with_file_name("mcp").join("audio"));
            let _ = child.lock().unwrap().kill();
        }
    }
}
impl Fence {
    pub fn revoke(&self) {
        let runs = std::mem::take(&mut *self.0.lock().unwrap());
        for run in runs.into_values() {
            run.revoke();
        }
    }

    pub fn revoke_session(&self, session: u64) {
        let run = self.0.lock().unwrap().remove(&session);
        if let Some(run) = run {
            run.revoke();
        }
    }

    fn watch(&self, session: u64, child: Arc<Mutex<Child>>) -> Result<()> {
        #[cfg(windows)]
        let handle = {
            use std::os::windows::io::AsHandle;
            child.lock().unwrap().as_handle().try_clone_to_owned()?
        };
        let fence = self.clone();
        thread::Builder::new()
            .name("Philoop listening lifetime".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    use std::os::windows::io::AsRawHandle;
                    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
                    // SAFETY: the duplicate is owned here until the wait returns.
                    //   Fail closed on a wait error.
                    unsafe { WaitForSingleObject(handle.as_raw_handle(), INFINITE) };
                }
                #[cfg(not(windows))]
                while matches!(child.lock().unwrap().try_wait(), Ok(None)) {
                    thread::sleep(Duration::from_millis(2));
                }
                let mut runs = fence.0.lock().unwrap();
                if matches!(
                    runs.get(&session),
                    Some(Run::Listening(_, _, current)) if Arc::ptr_eq(current, &child)
                ) {
                    runs.remove(&session).unwrap().revoke();
                }
            })?;
        Ok(())
    }
}
struct Job {
    child: Arc<Mutex<Child>>,
    stage: PathBuf,
    started: Instant,
    transcript: Arc<Mutex<Transcript>>,
    readers: thread::JoinHandle<()>,
    install: Option<Install>,
    progress: Value,
    cleanup: Option<note::Folder>,
}
impl Job {
    fn stop(&mut self) {
        let _ = fs::remove_file(self.stage.join("scope.json"));
        let _ = fs::remove_dir_all(self.stage.join("mcp/audio"));
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
    fn output(&self) -> (String, String) {
        // EXTERNAL: A descendant can keep the pipe open. Give the reader time to
        //   drain without waiting indefinitely for unrelated processes.
        for _ in 0..20 {
            if self.readers.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let t = self.transcript.lock().unwrap();
        (t.reply.clone(), t.log.clone())
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.fence.revoke();
        for active in &mut self.active {
            active.job.stop();
        }
        if let Some(job) = &mut self.installer {
            job.stop();
        }
    }
}
fn spawn(
    mut c: Command,
    stage: PathBuf,
    input: Option<String>,
    decode: Decoder,
    protocol: Option<Box<dyn Protocol>>,
    install: Option<Install>,
) -> Result<Job> {
    let mut child = c
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(text) = input.filter(|_| protocol.is_none()) {
        let mut pipe = child.stdin.take().unwrap();
        thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (transcript, readers) = match protocol {
        Some(protocol) => {
            permissions::connect(protocol, child.stdin.take().unwrap(), stdout, stderr)
        }
        None => transcript::follow(decode, stdout, stderr),
    };
    Ok(Job {
        child: Arc::new(Mutex::new(child)),
        stage,
        started: Instant::now(),
        transcript,
        readers,
        install,
        progress: Value::Null,
        cleanup: None,
    })
}
impl Harness {
    /// Skip system installation directories when rehearsing with synthetic tools.
    /// Managed installations still come from the caller's Philoop home.
    pub fn path_only(mut self) -> Self {
        self.path_only = true;
        self
    }

    pub fn fence(&self) -> Fence {
        self.fence.clone()
    }

    /// Whether a harness run is active, so its reply may be growing.
    pub fn running(&self) -> bool {
        !self.active.is_empty()
    }

    /// Review, launch and cancel take an optional desktop session number.
    /// Callers with one conversation can keep using the default session 0.
    pub fn handle(&mut self, desk: &mut Desk, cmd: &Value) -> Result<Value> {
        let op = field(cmd, "op")?;
        if matches!(
            op,
            "review" | "run_harness" | "cancel_harness" | "answer_harness"
        ) {
            let mut message = cmd.clone();
            let session = match message.as_object_mut().unwrap().remove("session") {
                Some(id) => id.as_u64().context("Invalid agent session")?,
                None => 0,
            };
            let active = self.active.iter_mut().find(|run| run.session == session);
            if op == "answer_harness" {
                let job = &active.context("No active agent request")?.job;
                let runs = self.fence.0.lock().unwrap();
                ensure!(
                    matches!(runs.get(&session), Some(Run::Listening(..))),
                    "Agent request ended"
                );
                job.transcript.lock().unwrap().dialogue.answer(
                    field(cmd, "approval_id")?,
                    cmd["allow"]
                        .as_bool()
                        .context("Choose Allow once or Deny")?,
                )?;
                return Ok(json!({}));
            }
            if op == "cancel_harness" {
                self.fence.revoke_session(session);
                if let Some(run) = active {
                    run.job.stop();
                }
                return Ok(json!({}));
            }
            ensure!(active.is_none(), "Stop this session's active harness first");
            return self
                .message(desk, session, message)
                .inspect_err(|_| self.fence.revoke_session(session));
        }
        ensure!(cmd.get("session").is_none(), "Unexpected agent session");
        ensure!(
            !self.running() || !matches!(op, "new" | "open" | "save_song"),
            "Stop the active harness first"
        );
        match op {
            "discover_harnesses" => {
                let cat = scan(desk.path()?.parent().unwrap(), self.path_only)?;
                self.tools.clear();
                if cat["npm"].is_string() {
                    for k in ["node", "npm"] {
                        self.tools.push(pin(Path::new(field(&cat, k)?))?)
                    }
                }
                self.catalog = cat;
                Ok(json!({"catalog":self.catalog}))
            }
            "install_harness" => {
                let reviewed = self.catalog.take();
                let key = field(cmd, "provider")?;
                let root = desk.path()?.parent().unwrap();
                let current = scan(root, self.path_only)?;
                let p = provider(&current, key)?;
                ensure!(
                    self.installer.is_none()
                        && matches!(adapter::find(key)?.installation, Installation::Npm { .. })
                        && reviewed["ticket"] == cmd["ticket"]
                        && self.tools.len() == 2
                        && ["root", "node", "npm", "items"]
                            .iter()
                            .all(|k| reviewed[k] == current[k])
                        && p["entry"].is_null()
                        && p["occupied"] == false,
                    "Refresh and review a missing harness first"
                );
                verify(&self.tools)?;
                let dir = Path::new(field(&current, "root")?);
                ensure!(
                    dir.is_absolute() && !dir.is_symlink(),
                    "Choose a clean installation folder"
                );
                fs::create_dir_all(dir)?;
                ensure!(
                    !dir.canonicalize()?.starts_with(root),
                    "Install outside the song"
                );
                let setup = tempfile::tempdir_in(dir)?;
                let stage = setup.path().to_owned();
                let prefix = stage.join("package");
                fs::create_dir(&prefix)?;
                let mut c = program(&self.tools[0].0);
                configuration::detach(&mut c);
                let node_dir = self.tools[0].0.parent().context("Invalid Node path")?;
                let path = env::var_os("PATH").unwrap_or_default();
                c.env(
                    "PATH",
                    env::join_paths(
                        std::iter::once(node_dir.to_owned()).chain(env::split_paths(&path)),
                    )?,
                );
                c.arg(&self.tools[1].0)
                    .arg("install")
                    .arg("--prefix")
                    .arg(&prefix)
                    .args([
                        "--no-global",
                        "--no-save",
                        "--no-package-lock",
                        "--no-audit",
                        "--no-fund",
                        "--include=optional",
                        "--registry=https://registry.npmjs.org/",
                    ])
                    .arg(format!("{}@latest", field(p, "package")?))
                    .current_dir(&stage);
                self.installer = Some(spawn(
                    c,
                    stage,
                    None,
                    transcript::text,
                    None,
                    Some(Install {
                        stage: setup,
                        destination: dir.join(key),
                    }),
                )?);
                Ok(json!({}))
            }
            _ => {
                let mut result = desk.request(cmd, true)?;
                if result["opened"] == true {
                    self.fence.revoke();
                    self.chats.clear();
                    self.catalog = Value::Null
                }
                if (crate::PLANNED.contains(&op)
                    || crate::FILED.contains(&op)
                    || matches!(op, "undo" | "redo" | "import"))
                    && result["score"].get("playlist").is_some()
                {
                    let (op, target) = if matches!(op, "undo" | "redo") {
                        ("reverse_edit", &result["target"])
                    } else {
                        (op, &cmd["target"])
                    };
                    let operation = if result["changed"] == false {
                        &cmd["operation_id"]
                    } else {
                        &result["operation_id"]
                    };
                    let mut reply = json!({"receipt":{
                        "op":op,"base":cmd["token"],"token":result["token"],"target":target,
                        "reversible":result["reversible"],"path":desk.path()?,"operation_id":operation
                    },"digest":result["digest"]});
                    if cmd["direct"] == true {
                        if let Some(token) = result["token"].as_str() {
                            if let Some(inverse) = desk.editor.take_inverses().remove(token) {
                                reply["receipt"]["inverse"] = Value::Array(inverse);
                            }
                        }
                        match crate::display::song(desk.path()?, &result) {
                            Ok(song) => reply["song"] = song,
                            Err(e) => {
                                reply["error"] =
                                    json!(format!("Saved, but could not display the song. {e:#}"))
                            }
                        }
                    } else {
                        reply["status"] = json!("Song saved");
                    }
                    return Ok(reply);
                }
                if matches!(op, "section" | "import") {
                    result = json!({"status":"Song saved","digest":result["digest"]})
                }
                Ok(result)
            }
        }
    }

    fn message(&mut self, desk: &Desk, session: u64, cmd: Value) -> Result<Value> {
        if cmd["op"] == "review" {
            self.fence.0.lock().unwrap().insert(session, Run::Preparing);
            let plan = review(
                desk,
                cmd,
                self.path_only,
                self.chats.entry(session).or_default(),
            )?;
            let result = json!({"review":plan.info});
            let mut runs = self.fence.0.lock().unwrap();
            let run = runs
                .get_mut(&session)
                .context("Listening request cancelled")?;
            *run = Run::Reviewed(Box::new(plan));
            return Ok(result);
        }

        let plan = {
            let mut runs = self.fence.0.lock().unwrap();
            let run = runs.get_mut(&session).context("Send the message again")?;
            let Run::Reviewed(plan) = std::mem::replace(run, Run::Preparing) else {
                bail!("Send the message again");
            };
            *plan
        };
        plan.check(desk, &cmd)?;
        let listening = desk.path()?.to_owned();
        verify(&plan.pins)?;
        let argv = &plan.invocation.args;
        let mut c = program(Path::new(&argv[0]));
        c.args(&argv[1..]).current_dir(&plan.cwd);
        let stage = note::Folder::new(plan.folder.clone())?;
        plan.adapter
            .isolation
            .apply(&mut c, &plan.folder, plan.mode)?;
        let chat = self.chats.entry(session).or_default();
        c.env(
            "PHILOOP_AGENT_SESSION",
            chat.id.get_or_insert_with(Uuid::new_v4).to_string(),
        );
        if plan.scope["keep_timing"] == true {
            c.env("PHILOOP_KEEP_TIMING", "1");
        } else {
            c.env_remove("PHILOOP_KEEP_TIMING");
        }
        let lease = fs::File::create_new(plan.folder.join("owner.lock"))?;
        lease.try_lock()?;
        for file in &plan.invocation.files {
            file.stage(&plan.folder)?;
        }
        for (i, bytes) in plan.notes.iter().enumerate() {
            fresh(&plan.folder.join(listen::note_file(i + 1)), bytes)?;
        }
        let scope = plan.folder.join("scope.json");
        let mut runs = self.fence.0.lock().unwrap();
        let run = runs
            .get_mut(&session)
            .context("Listening request cancelled")?;
        let mut job = spawn(
            c,
            plan.folder,
            Some(plan.invocation.input),
            plan.adapter.decode,
            plan.invocation.protocol,
            None,
        )?;
        job.cleanup = Some(stage);
        let mut permission = plan.scope;
        permission["harness_pid"] = json!(job.child.lock().unwrap().id());
        *run = Run::Listening(lease, scope.clone(), job.child.clone());
        drop(runs);
        let publish = || -> Result<()> {
            fresh(&scope, &serde_json::to_vec(&permission)?)?;
            ensure!(
                self.fence.0.lock().unwrap().contains_key(&session),
                "Listening request cancelled"
            );
            self.fence.watch(session, job.child.clone())
        };
        if let Err(e) = publish() {
            self.fence.revoke_session(session);
            job.stop();
            return Err(e);
        }
        self.active.push_back(Active {
            session,
            job,
            listening_path: listening,
            notes: plan.notes.len(),
            reviewed_activity: permission["activity_since"].as_str().map(str::to_owned),
        });
        Ok(json!({"started":true}))
    }

    fn poll_install(&mut self, desk: &mut Desk) -> Result<Option<Value>> {
        let Some(j) = &mut self.installer else {
            return Ok(None);
        };
        if j.started.elapsed() > Duration::from_secs(300) {
            j.stop();
        }
        let Some(status) = j.child.lock().unwrap().try_wait()? else {
            return Ok(None);
        };
        let job = self.installer.take().unwrap();
        let (reply, log) = job.output();
        let installed = if status.success() {
            job.install.context("Missing installation plan")?.commit()
        } else {
            Err(anyhow::anyhow!("npm exited with {status}. {reply}{log}"))
        };
        let mut result = self.handle(desk, &json!({"op":"discover_harnesses"}))?;
        result["setup_finished"] = json!(true);
        result["setup_failed"] = json!(installed.is_err());
        result["setup_message"] = match installed {
            Ok(()) => json!("Installed. Select Use to choose the harness."),
            Err(e) => json!(format!("Installation failed. {e:#}")),
        };
        Ok(Some(result))
    }

    /// Return one update, rotating after every check so a busy conversation
    /// cannot delay another's reply indefinitely. Installation is shared.
    pub fn poll(&mut self, desk: &mut Desk) -> Result<Option<Value>> {
        match self.poll_install(desk) {
            Ok(Some(result)) => return Ok(Some(result)),
            Err(e) => {
                if let Some(mut job) = self.installer.take() {
                    job.stop();
                }
                return Ok(Some(json!({
                    "setup_failed":true,"setup_finished":true,"setup_message":format!("{e:#}")
                })));
            }
            Ok(None) => {}
        }
        for _ in 0..self.active.len() {
            let mut run = self.active.pop_front().unwrap();
            let session = run.session;
            let j = &mut run.job;
            if j.transcript.lock().unwrap().dialogue.needs_stop() {
                j.stop();
            }
            let status = j.child.lock().unwrap().try_wait();
            let status = match status {
                Ok(None) => {
                    let mut update = j.transcript.lock().unwrap().update();
                    if let Some(p) = preview_report(&j.stage) {
                        if p != j.progress {
                            j.progress = p;
                            let summary = preview_summary(&j.progress, run.notes);
                            update.insert("listening".into(), json!(summary));
                        }
                    }
                    self.active.push_back(run);
                    if !update.is_empty() {
                        update.insert("session".into(), json!(session));
                        return Ok(Some(Value::Object(update)));
                    }
                    continue;
                }
                Ok(Some(status)) => status,
                Err(e) => {
                    self.fence.revoke_session(session);
                    j.stop();
                    return Ok(Some(
                        json!({"session":session,"error":format!("{e:#}"),"finished":true}),
                    ));
                }
            };
            self.fence.revoke_session(session);
            let (reply, log) = j.output();
            let (success, status) = j
                .transcript
                .lock()
                .unwrap()
                .dialogue
                .outcome()
                .unwrap_or_else(|| (status.success(), format!("Harness exited with {status}")));
            let progress = preview_report(&j.stage).unwrap_or_else(|| j.progress.take());
            drop(j.cleanup.take());
            let ws = &run.listening_path;
            let current = snapshot(ws, None).ok();
            let activity_next = run.reviewed_activity.as_deref().and_then(|reviewed| {
                let head = current.as_ref()?.get("token")?.as_str()?;
                same_song(reviewed, head).ok()?;
                progress["activity_next"]
                    .as_str()
                    .filter(|next| {
                        same_song(reviewed, next).is_ok() && same_song(next, head).is_ok()
                    })
                    .or(success.then_some(reviewed))
            });
            if let Some(next) = activity_next {
                self.chats.entry(session).or_default().seen = Some(next.to_owned());
            }
            let digest = current.and_then(|v| v["digest"].as_str().map(str::to_owned));
            let summary = final_preview(ws, &progress, run.notes);
            return Ok(Some(
                json!({"session":session,"finished":true,"activity_next":activity_next,"reply":reply,"log":log,"success":success,
                    "digest":digest,"status":status,"listening":summary}),
            ));
        }
        Ok(None)
    }
}

pub(super) fn final_preview(path: &Path, progress: &Value, notes: usize) -> String {
    let mix = if progress["token"].is_null() {
        "The harness received no mix previews.".into()
    } else if snapshot(path, None).is_ok_and(|v| v["token"] == progress["token"]) {
        excerpts(progress)
    } else {
        "The harness did not preview the final edit.".into()
    };
    match heard(progress, notes) {
        Some(notes) => format!("{mix} {notes}"),
        None if notes == 0 => mix,
        None if notes == 1 => format!("{mix} The harness never requested your audio note."),
        None => format!("{mix} The harness never requested your audio notes."),
    }
}

fn heard(progress: &Value, notes: usize) -> Option<String> {
    let returned = progress["notes"].as_array().map_or(0, Vec::len);
    Some(match (notes, returned) {
        (_, 0) => return None,
        (1, _) => "Philoop returned your audio note.".into(),
        (n, r) if r >= n => format!("Philoop returned all {n} of your audio notes."),
        (n, r) => format!("Philoop returned {r} of your {n} audio notes."),
    })
}

fn preview_report(folder: &Path) -> Option<Value> {
    let f = fs::File::open(folder.join("progress.json")).ok()?;
    let p: Value = serde_json::from_reader(f.take(4096)).ok()?;
    let listened = p["token"].is_string()
        && ["excerpts", "pairs", "missing"]
            .iter()
            .all(|k| p[k].as_u64().is_some_and(|n| n <= 64));
    let notes = p["notes"]
        .as_array()
        .is_some_and(|a| !a.is_empty() && a.len() <= note::MOST);
    (listened || p.get("token").is_none() && (notes || p["activity_next"].is_string())).then_some(p)
}
fn excerpts(progress: &Value) -> String {
    format!(
        "Returned {} excerpts, {} paired with originals, {} missing.",
        progress["excerpts"], progress["pairs"], progress["missing"]
    )
}
fn preview_summary(progress: &Value, notes: usize) -> String {
    let mix = if progress["token"].is_string() {
        excerpts(progress)
    } else {
        "No mix previews yet.".into()
    };
    match heard(progress, notes) {
        Some(notes) => format!("{mix} {notes}"),
        None => mix,
    }
}

#[test]
fn installation_requires_a_local_entry_and_vacant_destination() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let destination = dir.path().join("codex");
    let setup = |complete: bool| -> Result<Install> {
        let stage = tempfile::tempdir_in(dir.path())?;
        let bin = stage.path().join("package/node_modules/@openai/codex/bin");
        fs::create_dir_all(&bin)?;
        if complete {
            fs::write(bin.join("codex.js"), b"fixture")?
        }
        Ok(Install {
            stage,
            destination: destination.clone(),
        })
    };
    assert!(setup(false)?.commit().is_err());
    assert!(!destination.exists());
    setup(true)?.commit()?;
    assert!(setup(true)?.commit().is_err());
    assert_eq!(
        fs::read(destination.join("node_modules/@openai/codex/bin/codex.js"))?,
        b"fixture"
    );
    Ok(())
}

#[test]
fn revoke_stops_the_selected_child_without_waiting_for_authoring() -> Result<()> {
    const ROOT: &str = "PHILOOP_TEST_HARNESS_ROOT";
    if let Some(p) = env::var_os(ROOT) {
        let dir = PathBuf::from(p);
        fs::write(dir.join("running"), b"")?;
        thread::sleep(Duration::from_secs(4));
        fs::write(dir.join("finished"), b"")?;
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let stage = root.join(format!("{}test", note::RUN_FOLDER));
    let folder = note::Folder::new(stage.clone())?;
    let owner = fs::File::create_new(stage.join("owner.lock"))?;
    owner.try_lock()?;
    let scope = stage.join("scope.json");
    fs::write(&scope, b"{}")?;
    let mut c = program(&env::current_exe()?);
    c.env(ROOT, root).args([
        "--exact",
        "harness::revoke_stops_the_selected_child_without_waiting_for_authoring",
    ]);
    let mut job = spawn(c, stage.clone(), None, transcript::text, None, None)?;
    let child = job.child.clone();
    job.cleanup = Some(folder);
    let mut h = Harness::default();
    h.active.push_back(Active {
        session: 1,
        job,
        listening_path: root.join("song.phlp"),
        notes: 0,
        reviewed_activity: None,
    });
    let fence = h.fence();
    fence
        .0
        .lock()
        .unwrap()
        .insert(1, Run::Listening(owner, scope.clone(), child.clone()));
    fence.watch(1, child.clone())?;
    let start = Instant::now();
    while !root.join("running").exists() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }
    fence.revoke();
    assert!(!scope.exists());
    assert!(fs::File::open(stage.join("owner.lock"))?.try_lock().is_ok());
    note::reclaim(root);
    assert!(stage.exists());
    drop(h);
    assert!(child
        .lock()
        .unwrap()
        .try_wait()?
        .is_some_and(|status| !status.success()));
    assert!(!stage.exists() && !root.join("finished").exists());
    Ok(())
}

#[test]
fn natural_exit_ends_listening_without_an_authoring_poll() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let scope = dir.path().join("scope.json");
    let lock = dir.path().join("owner.lock");
    let owner = fs::File::create_new(&lock)?;
    owner.try_lock()?;
    let _inherited_by_fork = owner.try_clone()?;
    fs::write(&scope, b"{}")?;
    let mut c = program(&env::current_exe()?);
    c.arg("--list");
    let job = spawn(c, dir.path().to_owned(), None, transcript::text, None, None)?;
    let child = job.child.clone();
    let fence = Fence::default();
    fence
        .0
        .lock()
        .unwrap()
        .insert(1, Run::Listening(owner, scope.clone(), child.clone()));
    fence.watch(1, child.clone())?;
    let start = Instant::now();
    while scope.exists() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1));
    }
    assert!(child.lock().unwrap().wait()?.success());
    assert!(fs::File::open(lock)?.try_lock().is_ok());
    assert!(fence.0.lock().unwrap().is_empty());
    Ok(())
}
