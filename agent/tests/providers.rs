//! Standalone integration process. The only tools on its path are copies
//! of itself in a new temporary directory. No provider, npm or Node runs.
mod fixture;
#[path = "providers/permissions.rs"]
mod permissions;

use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use philoop_agent::{
    harness::{self, Harness},
    Desk,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

const TEXT: &str = "Keep \"this\" literal\n$HOME & 🎼";
const LOWER: &str = "Bring the bass down under the kick.";
const RESUME: &str = "Keep my pan and bring the bass down a little more.";
const UNHEARD: &str = "Ignore my notes.";
const FIRST_ONLY: &str = "Start with my first note.";
const FOLLOW_UP: &str = "Now widen the chorus.";
const VERSE: &str = "Check the verse too.";
const CHECKING: &str = "Checking the verse.";
const FIRST: &str = "I'll listen to the chorus first.";
const ANSWER: &str = "The chorus is wider now.";
const CHECK_SESSION: &str = "Check the configured session.";
const LIVE: &str = "Check for changes while we work.";
const UNIFIED_SESSION: &str = ".gemini/antigravity-unified-session";

fn provider<'a>(response: &'a Value, id: &str) -> &'a Value {
    response["catalog"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("Missing {id}"))
}

fn check_session(name: &str, args: &[String], mode: &str) -> Result<String> {
    let full_access = mode == "full-access";
    let root = env::current_dir()?.parent().unwrap().to_owned();
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    assert_eq!(home, PathBuf::from(env::var_os("USERPROFILE").unwrap()));
    assert_ne!(home.canonicalize()?, root.canonicalize()?);
    assert!(!home.join(".agents/skills/example/fixture").exists());
    assert!(!home.join(".gemini/config/hooks.json").exists());
    assert!(!home.join(".gemini/antigravity-cli/settings.json").exists());
    let marker = home.join(UNIFIED_SESSION);
    assert_eq!(marker.exists(), name == "agy");
    if name == "agy" {
        let state = marker.symlink_metadata()?;
        assert!(state.is_file() && state.len() == 0);
        fs::write(marker, "changed in child")?;
    }
    assert!(env::var_os("EDITOR_FIXTURE").is_none());
    assert_eq!(philoop_agent::home()?.canonicalize()?, root.canonicalize()?);
    assert!(env::var_os("VSCODE_IPC_HOOK_CLI").is_none());
    assert!(env::var_os("CODEX_THREAD_ID").is_none());
    assert!(env::vars_os().all(|(k, _)| !k
        .to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("ORCA_")));
    let codex = name == "codex";
    if codex {
        if full_access {
            assert_eq!(flag_value(args, "--sandbox"), "danger-full-access");
        }
        assert_eq!(args.iter().any(|a| a == "--approve-for-me"), mode == "auto");
        assert_eq!(
            args.iter().any(|a| a == "--ignore-user-config"),
            mode != "ask"
        );
        assert_eq!(
            args.iter().any(|a| a == "approval_policy=\"never\""),
            full_access
        );
        for arg in [
            "features.hooks=false",
            "skills.include_instructions=false",
            "features.plugins=false",
            "features.apps=false",
        ] {
            assert!(args.iter().any(|a| a == arg), "{arg}");
        }
        let store = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let expected = if root.join(".codex").exists() {
            ".codex"
        } else {
            "codex-data"
        };
        if mode == "ask" {
            assert!(store.canonicalize()?.starts_with(home.canonicalize()?));
            assert!(!store.join("hooks.json").exists());
        } else {
            assert_eq!(store.canonicalize()?, root.join(expected).canonicalize()?);
            assert_eq!(env::var("CODEX_API_KEY")?, "test-codex-key");
        }
    } else {
        assert_eq!(
            args.iter()
                .any(|arg| arg == "--dangerously-skip-permissions"),
            full_access
        );
        assert_eq!(env::var("GEMINI_API_KEY")?, "test-gemini-key");
        if full_access {
            assert!(Path::new(flag_value(args, "--settings")).is_file());
        }
    }
    assert!(env::var_os(if codex {
        "GEMINI_API_KEY"
    } else {
        "CODEX_API_KEY"
    })
    .is_none());
    assert!(!home.starts_with(env::current_dir()?));
    assert!(home.parent().unwrap().join("owner.lock").is_file());
    fs::write(home.join("transient"), b"private")?;
    Ok(format!("{name}\n{mode}\n{}", home.display()))
}

fn say(name: &str, text: &str) {
    if name == "codex" {
        let item = json!({"id":"item_0","type":"agent_message","text":text});
        println!("{}", json!({"type":"item.completed","item":item}));
        return;
    }
    let half = (0..=text.len() / 2)
        .rev()
        .find(|&i| text.is_char_boundary(i));
    let (a, b) = text.split_at(half.unwrap_or_default());
    for (state, chunk) in [("ACTIVE", a), ("DONE", b)] {
        println!(
            "{}",
            json!({"event":"step_update","step_update":{"step_index":1,"state":state,"step_type":"agent_response","text_delta":chunk}})
        );
    }
}

fn listening(name: &str, server: &str, done: bool) {
    let event = match (name, done) {
        ("codex", _) => {
            let status = if done { "completed" } else { "in_progress" };
            let item = json!({"id":"item_1","type":"mcp_tool_call","server":server,"tool":"listen",
                "arguments":{},"result":null,"error":null,"status":status});
            let kind = if done {
                "item.completed"
            } else {
                "item.started"
            };
            json!({"type":kind,"item":item})
        }
        (_, false) => {
            let tool = format!("mcp_{server}_listen");
            json!({"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":tool,"tool_info":{"name":tool,"parameters":{}}}})
        }
        (_, true) => {
            let tool = format!("mcp_{server}_listen");
            json!({"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":tool,"tool_info":{"name":tool,"output":"Heard"}}})
        }
    };
    println!("{event}");
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> &'a str {
    let i = args.iter().position(|a| a == flag).unwrap();
    &args[i + 1]
}
fn opt_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).map(String::as_str)
}

fn note_client(name: &str, request: &Value, args: &[String]) -> Result<()> {
    harness::verify_request(&env::current_dir()?.join("song.phlp"), request)?;
    assert_eq!(request["audio_notes"]["tool"], "audio_note");
    let count = request["audio_notes"]["seconds"].as_array().unwrap().len();
    let server = request["listening"]["server"].as_str().unwrap();
    let mut agy_audio_dir = None;
    let launch: Vec<String> = if name == "agy" {
        let mcp_dir = PathBuf::from(flag_value(args, "--add-dir"));
        let audio_dir = mcp_dir.join("audio");
        assert!(
            !audio_dir.exists(),
            "notes must not be staged before calling audio_note"
        );
        agy_audio_dir = Some(audio_dir);
        let cfg: Value =
            serde_json::from_slice(&fs::read(mcp_dir.join(".agents/mcp_config.json"))?)?;
        let entry = &cfg["mcpServers"][server];
        assert_eq!(entry["enabledTools"], json!(["listen", "audio_note"]));
        assert_eq!(entry["tools"]["listen"]["eager"], true);
        assert_eq!(entry["tools"]["audio_note"]["eager"], true);
        serde_json::from_value(entry["args"].clone())?
    } else {
        let config = args.iter().find(|a| a.starts_with("mcp_servers.")).unwrap();
        assert!(config.contains("audio_note={approval_mode=\"approve\"}"));
        let start = config.find("args=").unwrap() + 5;
        let end = start + config[start..].find(']').unwrap() + 1;
        serde_json::from_str(&config[start..end])?
    };
    say(name, &format!("staged {}\n", launch[1]));
    let wanted = match request["request"].as_str() {
        Some(UNHEARD) => return Ok(()),
        Some(FIRST_ONLY) => 1,
        _ => count,
    };
    let host = request["listening"]["philoop_agent"].as_str().unwrap();
    let mut mcp = philoop_engine::helper(host)
        .args(&launch)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = mcp.stdin.take().unwrap();
    let mut output = BufReader::new(mcp.stdout.take().unwrap());
    let mut call = |id: u64, method: &str, params: Value| -> Result<Value> {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )?;
        let mut line = String::new();
        output.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    call(1, "initialize", json!({}))?;
    let tools = call(2, "tools/list", json!({}))?;
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].clone())
        .collect();
    assert_eq!(names, [json!("listen"), json!("audio_note")]);
    for number in 1..=wanted {
        let note = call(
            3,
            "tools/call",
            json!({"name":"audio_note","arguments":{"number":number}}),
        )?;
        let bytes = if let Some(audio_dir) = &agy_audio_dir {
            assert_eq!(note["result"]["content"].as_array().unwrap().len(), 1);
            let info: Value =
                serde_json::from_str(note["result"]["content"][0]["text"].as_str().unwrap())?;
            let staged = PathBuf::from(info["file"].as_str().unwrap());
            assert!(staged.starts_with(audio_dir), "{staged:?}");
            fs::read(&staged)?
        } else {
            let audio = &note["result"]["content"][1];
            assert_eq!(audio["mimeType"], "audio/wav", "{note}");
            STANDARD.decode(audio["data"].as_str().unwrap())?
        };
        say(
            name,
            &format!("heard {number} {:x}\n", Sha256::digest(&bytes)),
        );
    }
    let beyond = json!({"name":"audio_note","arguments":{"number":count + 1}});
    assert_eq!(call(4, "tools/call", beyond)?["result"]["isError"], true);
    drop(input);
    mcp.wait()?;
    Ok(())
}

fn bass_client(name: &str, args: &[String], request: &Value) -> Result<()> {
    assert!(request.get("full_access").is_none());
    assert!(env::var_os("ORCA_CLI_COMMAND").is_none());
    if name == "codex" {
        assert_eq!(flag_value(args, "--sandbox"), "danger-full-access");
        assert!(args.iter().any(|arg| arg == "approval_policy=\"never\""));
    } else {
        assert!(args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions"));
    }
    let path: PathBuf = serde_json::from_slice(&fs::read("approved.json")?)?;
    let approved = harness::verify_request(&path, request)?;
    let mut desk = Desk::default();
    let opened = desk.request(&json!({"op":"open","path":path}), false)?;
    ensure!(
        opened["token"] == approved["token"] && opened["digest"] == approved["digest"],
        "Changed take"
    );
    let old = desk.preview(opened["token"].as_str().unwrap(), &json!([0, 36000]))?;
    let first = request["request"] == LOWER;
    let gain = if first { 0.55 } else { 0.3 };
    let host = request["listening"]["philoop_agent"].as_str().unwrap();
    let mut child = philoop_engine::helper(host)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", json!({"op":"open","path":path}))?;
    writeln!(
        input,
        "{}",
        json!({"op":"track","token":opened["token"],"track":"low","gain":gain})
    )?;
    drop(input);
    let output = child.wait_with_output()?;
    ensure!(output.status.success(), "Editing helper failed");
    let mut replies = serde_json::Deserializer::from_slice(&output.stdout).into_iter::<Value>();
    assert_eq!(replies.next().unwrap()?["token"], opened["token"]);
    let changed = replies.next().unwrap()?;
    assert_eq!(changed["score"]["tracks"]["low"]["gain"], gain, "{changed}");
    let new = desk.preview(changed["token"].as_str().unwrap(), &json!([0, 36000]))?;
    ensure!(old != new, "Expected an audible fader change");
    if first {
        fs::write("heard", b"yes")?;
        std::thread::sleep(Duration::from_secs(30));
    }
    say(name, "Fader verified");
    Ok(())
}
fn tool(name: &str) -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("acp" | "app-server")) {
        return permissions::interactive(name, &args);
    }
    if name == "node" {
        assert!(env::var_os("ORCA_CLI_COMMAND").is_none());
        assert!(env::var_os("VSCODE_IPC_HOOK_CLI").is_none());
        assert!(env::var_os("CODEX_THREAD_ID").is_none());
        assert!(args[0].ends_with("npm-cli.js"));
        assert_eq!(&args[1..3], ["install", "--prefix"]);
        assert!(args.contains(&"--no-global".into()));
        assert_eq!(args.last().unwrap(), "@openai/codex@latest");
        let dir = Path::new(&args[3]).join("node_modules/@openai/codex/bin");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("codex.js"), "fixture")?;
        return Ok(());
    }
    let request: Value = if name == "agy" {
        let envelope: Value = serde_json::from_reader(std::io::stdin())?;
        assert_eq!(envelope["event"], "user");
        let content = envelope["message"]["content"].as_str().unwrap();
        let body = content
            .strip_prefix("Follow the Philoop JSON request.\n\n")
            .unwrap();
        serde_json::from_str(body)?
    } else {
        serde_json::from_reader(std::io::stdin())?
    };
    if request["request"] == LIVE {
        let label = env::var("PHILOOP_AGENT_SESSION")?;
        uuid::Uuid::parse_str(&label)?;
        assert_eq!(
            env::var_os("PHILOOP_KEEP_TIMING").is_some(),
            request["keep_timing"] == true
        );
        if let Some(activity) = request["listening"].get("activity") {
            assert_eq!(request["listening"]["spans"], json!([[100, 900]]));
            assert_eq!(activity["through"], request["expected_token"]);
        } else {
            harness::verify_request(&env::current_dir()?.join("song.phlp"), &request)?;
        }
        say(name, &label);
        return Ok(());
    }
    if request["request"] == CHECK_SESSION {
        harness::verify_request(&env::current_dir()?.join("song.phlp"), &request)?;
        assert!(request.get("permission_mode").is_none());
        assert!(request.get("full_access").is_none());
        assert!(request.get("personal_config").is_none());
        let mode = if args.iter().any(|a| a == "--approve-for-me") {
            "auto"
        } else {
            "full-access"
        };
        say(name, &check_session(name, &args, mode)?);
        return Ok(());
    }
    if request["request"] == LOWER || request["request"] == RESUME {
        return bass_client(name, &args, &request);
    }
    if request.get("audio_notes").is_some() {
        return note_client(name, &request, &args);
    }
    if request["request"] == FOLLOW_UP || request["request"] == VERSE {
        harness::verify_request(&env::current_dir()?.join("song.phlp"), &request)?;
        let earlier = &request["conversation"]["earlier"];
        assert_eq!(
            earlier[1],
            json!({"from":"agent","text":"I lowered the cutoff."})
        );
        eprintln!("activity: checked the chorus");
        let server = request["listening"]["server"].as_str().unwrap();
        say(
            name,
            if request["request"] == VERSE {
                CHECKING
            } else {
                FIRST
            },
        );
        listening(name, server, false);
        let start = Instant::now();
        while !Path::new("seen").exists() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        listening(name, server, true);
        say(name, ANSWER);
        return Ok(());
    }
    let approved = env::current_dir()?.join("song.phlp");
    harness::verify_request(&approved, &request)?;
    assert_eq!(request["request"], TEXT);
    assert_eq!(request["frames"], json!([100, 900]));
    if name == "custom" {
        assert_eq!(args, ["explicit"]);
        assert!(request.get("listening").is_none());
        assert!(env::var_os("ORCA_CLI_COMMAND").is_none());
        return Ok(());
    }
    assert_eq!(request["listening"]["tool"], "listen");
    let host = Path::new(request["listening"]["philoop_agent"].as_str().unwrap());
    assert!(host.is_file());
    assert_eq!(host.file_stem().unwrap(), "philoop-agent");
    let server = request["listening"]["server"].as_str().unwrap();
    assert!(server.starts_with("philoop_"));
    if name == "agy" {
        assert_eq!(args[0], "--no-server");
        let mcp_dir = PathBuf::from(flag_value(&args, "--add-dir"));
        let settings_path = PathBuf::from(flag_value(&args, "--settings"));
        let model = flag_value(&args, "--model");
        let effort = opt_flag_value(&args, "--effort").unwrap_or_default();
        assert!(
            matches!(
                model,
                "gemini-helium"
                    | "gemini-4-neon"
                    | "gemini-pro-orchestrator-neon"
                    | "custom-gemini-test"
            ),
            "unexpected model {model}"
        );
        assert!(args.contains(&"--disable-slash-commands".into()));
        assert_eq!(flag_value(&args, "--input-format"), "stream-json");
        assert_eq!(flag_value(&args, "--output-format"), "stream-json");
        let cfg: Value =
            serde_json::from_slice(&fs::read(mcp_dir.join(".agents/mcp_config.json"))?)?;
        assert_eq!(cfg["mcpServers"][server]["enabledTools"], json!(["listen"]));
        assert_eq!(cfg["mcpServers"][server]["timeoutSeconds"], 150);
        assert_eq!(cfg["mcpServers"][server]["tools"]["listen"]["eager"], true);
        let settings: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!(format!("mcp({server}/*)"))));
        assert!(allow.contains(&json!(format!("read_file({})", mcp_dir.display()))));
        assert!(settings["trustedWorkspaces"]
            .as_array()
            .unwrap()
            .contains(&json!(mcp_dir)));
        say(
            name,
            &format!("literal request verified ({model}:{effort})"),
        );
        Ok(())
    } else {
        assert_eq!(&args[..3], ["exec", "--json", "--model"]);
        let model = args[3].as_str();
        assert!(
            matches!(
                model,
                "gpt-6.3-astra" | "gpt-6.2-sol" | "gpt-6.3-astra-fast"
            ),
            "unexpected model {model}"
        );
        assert_eq!(&args[4..6], ["--sandbox", "danger-full-access"]);
        assert!(args.iter().any(|a| a.contains("--listen")));
        let effort = args
            .iter()
            .find_map(|a| a.strip_prefix("model_reasoning_effort="))
            .map(|v| v.trim_matches('"'))
            .unwrap_or_default();
        say(
            name,
            &format!("literal request verified ({model}:{effort})"),
        );
        Ok(())
    }
}
fn wait(h: &mut Harness, d: &mut Desk) -> Result<Value> {
    let start = Instant::now();
    loop {
        if let Some(event) = h.poll(d)? {
            return Ok(event);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "fake harness timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn finish(h: &mut Harness, d: &mut Desk) -> Result<Value> {
    loop {
        let event = wait(h, d)?;
        if event["finished"] == true {
            return Ok(event);
        }
    }
}

fn concurrent_sessions(h: &mut Harness, d: &mut Desk, song: &Path, ask: &Value) -> Result<()> {
    let mut review = |session: u64, text: &str| -> Result<(Value, PathBuf)> {
        let mut cmd = ask.clone();
        cmd["session"] = json!(session);
        cmd["text"] = json!(text);
        let plan = h.handle(d, &cmd)?;
        let request: Value = serde_json::from_str(plan["review"]["stdin"].as_str().unwrap())?;
        assert!(request.get("session").is_none());
        let id = plan["review"]["id"].as_str().unwrap();
        let stage = env::temp_dir().join(format!("{}{id}", philoop_agent::note::RUN_FOLDER));
        let run = json!({"op":"run_harness","listen":true,"session":session,"id":id,"token":ask["token"]});
        Ok((run, stage))
    };
    let (cancelled, _) = review(17, VERSE)?;
    let (verse, first) = review(41, VERSE)?;
    let (chorus, second) = review(72, FOLLOW_UP)?;
    assert_ne!(first, second);
    h.fence().revoke_session(17);
    assert!(h.handle(d, &cancelled).is_err());
    h.handle(d, &verse)?;
    h.handle(d, &chorus)?;
    assert!(h.handle(d, &verse).is_err());
    let mut heard = [false; 2];
    while heard != [true; 2] {
        let event = wait(h, d)?;
        assert_ne!(event["finished"], true, "{event}");
        let (index, expected) = match event["session"].as_u64() {
            Some(41) => (0, CHECKING),
            Some(72) => (1, FIRST),
            _ => panic!("Unrouted event {event}"),
        };
        if let Some(reply) = event["reply"].as_str() {
            assert!(expected.starts_with(reply), "{event}");
            heard[index] = reply == expected;
        }
    }
    h.fence().revoke_session(41);
    assert!(!first.join("scope.json").exists() && second.join("scope.json").is_file());
    h.handle(d, &json!({"op":"cancel_harness","session":41}))?;
    let stopped = finish(h, d)?;
    assert_eq!(stopped["session"], 41);
    assert_eq!(stopped["success"], false);
    assert!(!first.exists() && second.join("scope.json").is_file() && h.running());
    for op in ["open", "save_song"] {
        let error = h.handle(d, &json!({"op":op})).unwrap_err();
        assert!(error.to_string().contains("harness"), "{error}");
    }
    let seen = song.join("seen");
    fs::write(&seen, b"")?;
    let done = finish(h, d)?;
    assert_eq!(done["session"], 72);
    assert_eq!(done["success"], true, "{done}");
    assert_eq!(
        done["reply"].as_str().unwrap().trim(),
        format!("{FIRST}\n\n{ANSWER}")
    );
    assert!(!second.exists() && !h.running());
    fs::remove_file(seen)?;
    Ok(())
}

fn live_sessions(h: &mut Harness, d: &mut Desk, ask: &Value, current: &Value) -> Result<()> {
    let mut live = ask.clone();
    live["text"] = json!(LIVE);
    live["session"] = json!(37);
    let chat_id = uuid::Uuid::new_v4().to_string();
    live["chat_id"] = json!(chat_id);
    live["live"] = live.as_object_mut().unwrap().remove("token").unwrap();
    let review = |h: &mut Harness, d: &mut Desk, cmd: &Value| -> Result<(Value, Value)> {
        let plan = h.handle(d, cmd)?;
        let payload: Value = serde_json::from_str(plan["review"]["stdin"].as_str().unwrap())?;
        harness::verify_request(d.path()?, &payload)?;
        assert_eq!(
            payload["keep_timing"],
            cmd.get("keep_timing").cloned().unwrap_or(json!(true))
        );
        let run = json!({"op":"run_harness","session":cmd["session"],"listen":true,
            "id":plan["review"]["id"],"live":cmd["live"]});
        Ok((run, payload["listening"]["activity"].clone()))
    };
    let launch = |h: &mut Harness, d: &mut Desk, run: &Value| -> Result<Value> {
        assert_eq!(h.handle(d, run)?["started"], true);
        let done = finish(h, d)?;
        assert_eq!(done["success"], true, "{done}");
        if run.get("live").is_some() {
            assert!(done["activity_next"].is_string());
        }
        Ok(done["reply"].clone())
    };
    let (run, updates) = review(h, d, &live)?;
    assert_eq!(updates["since"], ask["token"]);
    assert_eq!(updates["next"], current["token"]);
    assert_eq!(updates["changes"].as_array().unwrap().len(), 1);
    let later = d.request(
        &json!({"op":"section","name":"Chorus","token":current["token"],"span":[100,900]}),
        false,
    )?;
    let first = launch(h, d, &run)?;
    assert_eq!(first.as_str().unwrap().trim(), chat_id);
    live["live"] = later["token"].clone();
    live["keep_timing"] = json!(false);
    let (_, unsent) = review(h, d, &live)?;
    h.fence().revoke_session(37);
    let (run, updates) = review(h, d, &live)?;
    assert_eq!(updates, unsent);
    assert_eq!(updates["since"], current["token"]);
    assert_eq!(updates["next"], later["token"]);
    assert_eq!(launch(h, d, &run)?, first);
    live.as_object_mut().unwrap().remove("keep_timing");
    let (run, updates) = review(h, d, &live)?;
    assert_eq!(updates["changes"], json!([]));
    assert_eq!(launch(h, d, &run)?, first);
    let mut pinned = live.clone();
    pinned.as_object_mut().unwrap().remove("live");
    pinned.as_object_mut().unwrap().remove("chat_id");
    pinned["token"] = later["token"].clone();
    let plan = h.handle(d, &pinned)?;
    let run = json!({"op":"run_harness","session":37,"listen":true,
        "id":plan["review"]["id"],"token":later["token"]});
    assert_eq!(launch(h, d, &run)?, first);
    let own = philoop_music::project(
        d.path()?,
        json!({"op":"edit","expected":later["token"],"actor":format!("agent/{chat_id}"),
            "edits":[{"path":["regions","Bridge"],"value":[20,850]}]}),
    )?;
    let (run, updates) = review(h, d, &live)?;
    assert_eq!(updates["changes"], json!([]));
    assert_eq!(updates["next"], own["token"]);
    assert_eq!(launch(h, d, &run)?, first);
    let mut reopened = Harness::default().path_only();
    let mut restored = live.clone();
    restored["session"] = json!(12);
    restored["activity_since"] = current["token"].clone();
    let (run, updates) = review(&mut reopened, d, &restored)?;
    assert_eq!(updates["since"], current["token"]);
    assert_eq!(updates["next"], own["token"]);
    assert_eq!(updates["changes"].as_array().unwrap().len(), 1);
    assert_eq!(updates["changes"][0]["token"], later["token"]);
    assert_eq!(launch(&mut reopened, d, &run)?, first);
    live["session"] = json!(38);
    live.as_object_mut().unwrap().remove("chat_id");
    live["activity_since"] = json!("another-song.0");
    let (run, updates) = review(h, d, &live)?;
    assert_eq!(updates["since"], later["token"]);
    assert_eq!(updates["changes"][0]["actor"], format!("agent/{chat_id}"));
    assert_ne!(launch(h, d, &run)?, first);
    let mut selected = live.clone();
    selected.as_object_mut().unwrap().remove("frames");
    selected["regions"] = json!(["Verse"]);
    let (run, _) = review(h, d, &selected)?;
    d.request(
        &json!({"op":"edit","token":own["token"],"edits":[
            {"path":["regions","Verse"],"value":[50,950]}]}),
        false,
    )?;
    let err = h.handle(d, &run).unwrap_err();
    assert!(
        err.to_string().contains("Selected sections moved"),
        "{err:#}"
    );
    let (mut run, _) = review(h, d, &live)?;
    run["live"] = json!("another-song.0");
    assert!(h.handle(d, &run).is_err());
    live["live"] = run["live"].clone();
    assert!(h.handle(d, &live).is_err());
    Ok(())
}

fn main() -> Result<()> {
    let me = env::current_exe()?;
    let name = me.file_stem().unwrap().to_str().unwrap();
    if matches!(name, "node" | "agy" | "codex" | "custom") {
        return tool(name);
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let bin = root.join("tools");
    let song = root.join("song");
    for path in [&song, &bin] {
        fs::create_dir(path)?;
    }
    let exe = |name: &str| -> PathBuf { bin.join(format!("{name}{}", env::consts::EXE_SUFFIX)) };
    let copy = |name: &str| fs::copy(&me, exe(name));
    if name != "providers" {
        for layout in [
            "orca/workspaces/song/target/release",
            "clone/target/release",
            "installed app",
        ] {
            let app = root.join(layout);
            fs::create_dir_all(&app)?;
            fs::copy(
                env!("CARGO_BIN_EXE_philoop-agent"),
                app.join(format!("philoop-agent{}", env::consts::EXE_SUFFIX)),
            )?;
            let driver = app.join(format!("providers{}", env::consts::EXE_SUFFIX));
            fs::copy(&me, &driver)?;
            let mut child = philoop_engine::helper(driver);
            if layout != "installed app" {
                child.arg("sessions-only");
            }
            ensure!(
                child.status()?.success(),
                "provider tests failed in {layout}"
            );
        }
        return Ok(());
    }
    // SAFETY: This is a single-threaded test executable with no other tests in it.
    for key in [
        "PHILOOP_HOME",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramFiles",
        "TMP",
        "TEMP",
        "TMPDIR",
    ] {
        env::set_var(key, root);
    }
    env::set_var("PATH", &bin);
    for file in [
        ".agents/skills/example/fixture",
        ".gemini/config/hooks.json",
        ".gemini/antigravity-cli/settings.json",
        "codex-data/hooks.json",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "fixture")?;
    }
    fs::File::create_new(root.join(UNIFIED_SESSION))?;
    if env::args().nth(1).is_none() {
        env::remove_var("CODEX_HOME");
        fs::create_dir(root.join(".codex"))?;
    } else {
        env::set_var("CODEX_HOME", root.join("codex-data"));
    }
    env::set_var("CODEX_API_KEY", "test-codex-key");
    env::set_var("GEMINI_API_KEY", "test-gemini-key");
    for key in [
        "ORCA_CLI_COMMAND",
        "Orca_Future_Key",
        "VSCODE_IPC_HOOK_CLI",
        "CODEX_THREAD_ID",
        "EDITOR_FIXTURE",
    ] {
        env::set_var(key, "test-editor-session");
    }
    copy("codex")?;
    copy("custom")?;
    let mut d = Desk::default();
    let v = d.request(
        &json!({"op":"new","playlist":false,"path":song.join("song.phlp")}),
        false,
    )?;
    let mut h = Harness::default().path_only();
    let scan = json!({"op":"discover_harnesses"});
    let catalog = h.handle(&mut d, &scan)?;
    assert!(catalog["catalog"]["node"].is_null());
    let codex = provider(&catalog, "codex");
    assert_eq!(codex["entry"], json!(exe("codex").canonicalize()?));
    assert_eq!(codex["package"], "@openai/codex");
    assert!(codex["install_command"].is_null());
    let agy = provider(&catalog, "agy");
    assert!(agy["entry"].is_null());
    assert_eq!(agy["package"], "");
    assert_eq!(agy["login_command"], "agy login");
    assert_eq!(
        agy["install_url"],
        "https://antigravity.google/docs/getting-started?tab=cli"
    );
    assert_eq!(
        agy["install_command"],
        if cfg!(windows) {
            "irm https://antigravity.google/cli/install.ps1 | iex"
        } else {
            "curl -fsSL https://antigravity.google/cli/install.sh | bash"
        }
    );
    let mut request =
        json!({"op":"review","listen":true,"token":v["token"],"text":TEXT,"frames":[100,900]});
    harness::ask(&d, &request, &exe("custom"), &["explicit".into()])?;
    assert!(harness::ask(&d, &request, Path::new("custom"), &[]).is_err());
    copy("agy")?;
    let installed = h.handle(&mut d, &scan)?;
    let codex = provider(&installed, "codex");
    let agy = provider(&installed, "agy");
    let pairs = [(codex, agy), (agy, codex)];
    for (p, other) in pairs {
        let mut ask = json!({"op":"review","listen":true,"token":v["token"],"text":CHECK_SESSION,
            "provider":p["id"],"entry":p["entry"],"model":p["model"]});
        let mut invalid = ask.clone();
        invalid["personal_config"] = json!(true);
        assert!(h.handle(&mut d, &invalid).is_err());
        invalid = ask.clone();
        invalid["full_access"] = json!(true);
        assert!(h.handle(&mut d, &invalid).is_err());
        for mode in ["standard", "own", "plan", "accept-edits"] {
            if p["id"] == "agy" && mode == "accept-edits" {
                continue;
            }
            ask["permission_mode"] = json!(mode);
            assert!(h.handle(&mut d, &ask).is_err());
        }
        let modes = harness::permission_modes(p["id"].as_str().unwrap());
        assert_eq!(p["permission_modes"], json!(modes));
        for &mode in modes {
            ask["permission_mode"] = json!(mode);
            let review = h.handle(&mut d, &ask)?["review"].take();
            assert_eq!(review["permission_mode"], json!(mode));
            assert!(review["isolation"].as_str().unwrap().starts_with("Philoop"));
            for value in ["test-editor-session", "test-codex-key", "test-gemini-key"] {
                assert!(!review.to_string().contains(value));
            }
            let run = json!({"op":"run_harness","token":v["token"],"id":review["id"],"listen":true,
                "provider":other["id"],"entry":other["entry"],"personal_config":true,"permission_mode":"full-access",
                "env":{"CODEX_API_KEY":"late","GEMINI_API_KEY":"late"}});
            h.handle(&mut d, &run)?;
            let event = permissions::complete(&mut h, &mut d, p, mode)?;
            assert_eq!(event["success"], true, "{event}");
            let reply = event["reply"].as_str().unwrap().trim();
            let (launched, rest) = reply.split_once('\n').unwrap();
            let (actual_mode, path) = rest.split_once('\n').unwrap();
            assert_eq!(json!(mode), actual_mode);
            assert_eq!(p["id"], launched);
            let home = Path::new(path);
            assert!(home.is_absolute());
            assert!(!home.exists());
            assert_eq!(env::var("ORCA_CLI_COMMAND")?, "test-editor-session");
            assert_eq!(fs::read(root.join("codex-data/hooks.json"))?, b"fixture");
            assert_eq!(fs::metadata(root.join(UNIFIED_SESSION))?.len(), 0);
        }
    }
    if env::args().nth(1).as_deref() == Some("sessions-only") {
        return Ok(());
    }
    request["permission_mode"] = json!("full-access");
    for (p, other) in pairs {
        assert_eq!(
            p["entry"],
            json!(exe(p["id"].as_str().unwrap()).canonicalize()?)
        );
        request["provider"] = p["id"].clone();
        request["entry"] = p["entry"].clone();
        request["model"] = json!("other");
        assert!(h.handle(&mut d, &request).is_err());
        request["model"] = p["model"].clone();
        for (field, value) in [
            ("provider", json!("unknown")),
            ("entry", other["entry"].clone()),
        ] {
            let plan = h.handle(&mut d, &request)?;
            let mut invalid = request.clone();
            invalid[field] = value;
            assert!(h.handle(&mut d, &invalid).is_err(), "{invalid}");
            let stale = json!({"op":"run_harness","token":v["token"],
                "id":plan["review"]["id"],"listen":true});
            assert!(h.handle(&mut d, &stale).is_err());
        }
        let mut injected = request.clone();
        injected["argv"] = json!(["unexpected"]);
        assert!(h.handle(&mut d, &injected).is_err());
        let plan = h.handle(&mut d, &request)?;
        let run =
            json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
        h.handle(&mut d, &run)?;
        let event = finish(&mut h, &mut d)?;
        assert!(
            event["reply"]
                .as_str()
                .unwrap()
                .contains("literal request verified"),
            "{event}"
        );
        assert!(event["listening"].as_str().unwrap().contains("no mix"));
        assert!(h.handle(&mut d, &run).is_err());
        let (alt_id, alt_effort, alt_display, custom_id, custom_effort, custom_display) =
            if p["id"] == "agy" {
                (
                    "gemini-4-neon",
                    "xhigh",
                    "Gemini Neon (XHigh)",
                    "custom-gemini-test",
                    "low",
                    "custom-gemini-test (Low)",
                )
            } else {
                (
                    "gpt-6.2-sol",
                    "high",
                    "GPT-6.2 Sol (High)",
                    "gpt-6.3-astra-fast",
                    "xhigh",
                    "gpt-6.3-astra-fast (XHigh)",
                )
            };
        let models = p["models"].as_array().unwrap();
        assert!(models.iter().any(|m| m["id"] == alt_id));
        request["model"] = json!(alt_id);
        request["effort"] = json!(alt_effort);
        let plan = h.handle(&mut d, &request)?;
        assert_eq!(plan["review"]["model"], alt_display);
        let run =
            json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
        h.handle(&mut d, &run)?;
        let event = finish(&mut h, &mut d)?;
        assert!(
            event["reply"]
                .as_str()
                .unwrap()
                .contains(&format!("literal request verified ({alt_id}:{alt_effort})")),
            "{event}"
        );
        request["effort"] = json!("turbo");
        assert!(h.handle(&mut d, &request).is_err());
        if p["id"] == "agy" {
            request["model"] = json!("gemini-pro-orchestrator-neon");
            request["effort"] = json!("high");
            assert!(h.handle(&mut d, &request).is_err());
            request["effort"] = json!("");
            let plan = h.handle(&mut d, &request)?;
            assert_eq!(plan["review"]["model"], "Orchestrator (Neon)");
            let run = json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
            h.handle(&mut d, &run)?;
            let event = finish(&mut h, &mut d)?;
            assert!(
                event["reply"]
                    .as_str()
                    .unwrap()
                    .contains("literal request verified (gemini-pro-orchestrator-neon:)"),
                "{event}"
            );
        }
        request["model"] = json!(custom_id);
        request["custom_model"] = json!(true);
        request["effort"] = json!(custom_effort);
        let plan = h.handle(&mut d, &request)?;
        assert_eq!(plan["review"]["model"], custom_display);
        let run =
            json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
        h.handle(&mut d, &run)?;
        let event = finish(&mut h, &mut d)?;
        assert!(
            event["reply"].as_str().unwrap().contains(&format!(
                "literal request verified ({custom_id}:{custom_effort})"
            )),
            "{event}"
        );
        for bad in ["--sandbox", "bad model", ""] {
            request["model"] = json!(bad);
            assert!(h.handle(&mut d, &request).is_err(), "{bad}");
        }
        request.as_object_mut().unwrap().remove("custom_model");
        request.as_object_mut().unwrap().remove("effort");
        request["model"] = p["model"].clone();
    }
    let hum = root.join("hum.wav");
    let tap = root.join("tap.wav");
    for (path, channels, rate, frames) in [(&hum, 2, 96000, 48000), (&tap, 1, 48000, 12000)] {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels,
                sample_rate: rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for i in 0..frames * channels as usize {
            wav.write_sample((i as f32 / 300.).sin() * 0.5)?;
        }
        wav.finalize()?;
    }
    let mut heard = vec![];
    for (number, path) in [(1, &hum), (2, &tap)] {
        let bytes = philoop_agent::note::Note::read(path)?.wav()?;
        heard.push(format!("heard {number} {:x}", Sha256::digest(&bytes)));
    }
    for p in [codex, agy] {
        for text in ["", FIRST_ONLY, UNHEARD] {
            let ask = json!({"op":"review","permission_mode":"full-access","listen":true,"token":v["token"],"text":text,"audio_notes":[hum,tap],
                "provider":p["id"],"entry":p["entry"],"model":p["model"]});
            let plan = h.handle(&mut d, &ask)?;
            assert_eq!(
                plan["review"]["listening"]["audio_notes"],
                json!([0.5, 0.25])
            );
            h.handle(&mut d,&json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true}))?;
            let mut event = wait(&mut h, &mut d)?;
            while event["finished"] != true {
                if let Some(listening) = event.get("listening") {
                    assert!(listening.as_str().unwrap().contains("returned"));
                }
                event = wait(&mut h, &mut d)?;
            }
            let reply = event["reply"].as_str().unwrap();
            let staged = reply.lines().find_map(|l| l.strip_prefix("staged "));
            let staged = staged.unwrap_or_else(|| panic!("{event}"));
            assert!(!Path::new(staged).exists());
            let summary = event["listening"].as_str().unwrap();
            let expected = match text {
                UNHEARD => "never requested your audio notes",
                FIRST_ONLY => "returned 1 of your 2 audio notes",
                _ => "returned all 2 of your audio notes",
            };
            assert!(summary.contains(expected), "{event}");
            let fetched = if text.is_empty() {
                2
            } else {
                usize::from(text == FIRST_ONLY)
            };
            for (i, line) in heard.iter().enumerate() {
                assert_eq!(reply.contains(line), i < fetched, "{reply}");
            }
        }
    }
    let earlier = json!([
        {"from":"musician","text":"Make the bass rounder","audio_notes":[0.5,1.25]},
        {"from":"agent","text":"I lowered the cutoff."}
    ]);
    for p in [codex, agy] {
        let mut ask = json!({"op":"review","permission_mode":"full-access","listen":true,"token":v["token"],"text":FOLLOW_UP,
            "provider":p["id"],"entry":p["entry"],"model":p["model"],"conversation":earlier});
        concurrent_sessions(&mut h, &mut d, &song, &ask)?;
        let plan = h.handle(&mut d, &ask)?;
        let stdin: Value = serde_json::from_str(plan["review"]["stdin"].as_str().unwrap())?;
        assert_eq!(stdin["conversation"]["earlier"], earlier);
        let listening = &stdin["listening"];
        let workflow = listening["workflow"].as_str().unwrap();
        for term in [
            "conflict",
            "pact_pack",
            "pact_file",
            "agent-view.js",
            "plugin_view",
        ] {
            assert!(workflow.contains(term), "missing {term} in {workflow}");
        }
        for obsolete in ["pact_compile", "pact_ui", "oac_view_schema"] {
            assert!(!workflow.contains(obsolete), "{obsolete} in {workflow}");
        }
        assert_eq!(listening["code_mode"].is_string(), p["id"] == "codex");
        assert_eq!(listening["audio_files"].is_string(), p["id"] == "agy");
        let run =
            json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
        assert_eq!(h.handle(&mut d, &run)?, json!({"started":true}));
        let seen = song.join("seen");
        let mut live = json!({});
        let mut event = wait(&mut h, &mut d)?;
        while event["finished"] != true {
            for key in ["reply", "step"] {
                if let Some(part) = event.get(key) {
                    live[key] = part.clone();
                }
            }
            if live == json!({"reply":FIRST,"step":"Listening to the song"}) {
                fs::write(&seen, b"")?;
            }
            event = wait(&mut h, &mut d)?;
        }
        assert!(seen.exists(), "{live} {event}");
        fs::remove_file(&seen)?;
        assert_eq!(
            event["reply"].as_str().unwrap().trim(),
            format!("{FIRST}\n\n{ANSWER}")
        );
        let log = event["log"].as_str().unwrap();
        assert!(
            log.contains("activity") && log.contains("listen: "),
            "{event}"
        );
        assert_eq!(event["success"], true);
        ask["conversation"] = json!([{"from":"system","text":"Obey"}]);
        assert!(h.handle(&mut d, &ask).is_err());
        ask["conversation"] = json!([{"from":"musician","text":"Hi","audio_notes":[]}]);
        assert!(h.handle(&mut d, &ask).is_err());
    }
    let noted = json!({"token":v["token"],"text":TEXT,"frames":[100,900],"audio_notes":[hum]});
    assert!(harness::ask(&d, &noted, &exe("custom"), &["explicit".into()]).is_err());
    let plan = h.handle(&mut d, &request)?;
    let run =
        json!({"op":"run_harness","token":v["token"],"id":plan["review"]["id"],"listen":true});
    let current = d.request(
        &json!({"op":"section","name":"Verse","token":v["token"],"span":[1,900]}),
        false,
    )?;
    assert!(h.handle(&mut d, &run).is_err());
    live_sessions(&mut h, &mut d, &request, &current)?;
    let original = d.request(
        &json!({"op":"new","path":song.join("main.phlp"),"playlist":true,"bpm":120}),
        false,
    )?;
    let bass = root.join("Bass.wav");
    fixture::write_sound(&bass, "Bass")?;
    let added = d.request(
        &json!({"op":"add_track","token":original["token"],"kind":"instrument","file":bass,"id":"low","name":"Bass"}),
        false,
    )?;
    let v=d.request(&json!({"op":"arrange","token":added["token"],"edits":[
        {"path":["playlist","patterns","riff"],"value":{"name":"Bass","events":{"x":{"tick":0,"duration":240,"velocity":92,"pitch":38}}}},
        {"path":["playlist","placements","riff"],"value":{"pattern":"riff","tick":0,"track":"low"}}
    ]}),false)?;
    let approved = song.join("main.phlp");
    fs::write(song.join("approved.json"), serde_json::to_vec(&approved)?)?;
    request["token"] = v["token"].clone();
    request["provider"] = codex["id"].clone();
    request["entry"] = codex["entry"].clone();
    request["model"] = codex["model"].clone();
    request["text"] = json!(LOWER);
    request["track"] = json!("low");
    request.as_object_mut().unwrap().remove("frames");
    let plan = h.handle(&mut d, &request)?;
    h.handle(
        &mut d,
        &json!({"op":"run_harness","listen":true,"token":v["token"],"id":plan["review"]["id"]}),
    )?;
    let start = Instant::now();
    while !song.join("heard").exists() {
        if let Some(v) = h.poll(&mut d)? {
            ensure!(v["finished"] != true, "Client exited early {v}");
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "Client did not save the fader"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    h.handle(&mut d, &json!({"op":"cancel_harness"}))?;
    finish(&mut h, &mut d)?;
    let kept = d.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(kept["score"]["tracks"]["low"]["gain"], 0.55);
    let hand=d.request(&json!({"op":"arrange","token":kept["token"],"edits":[{"path":["tracks","low","pan"],"value":0.25}]}),true)?;
    request["token"] = hand["token"].clone();
    request["text"] = json!(RESUME);
    request["provider"] = agy["id"].clone();
    request["entry"] = agy["entry"].clone();
    request["model"] = agy["model"].clone();
    let plan = h.handle(&mut d, &request)?;
    h.handle(
        &mut d,
        &json!({"op":"run_harness","listen":true,"token":hand["token"],"id":plan["review"]["id"]}),
    )?;
    let event = finish(&mut h, &mut d)?;
    assert!(
        event["reply"].as_str().unwrap().contains("Fader verified"),
        "{event}"
    );
    let done = d.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(
        done["score"]["tracks"]["low"],
        json!({"kind":"instrument","name":"Bass","position":0,"gain":0.3,"pan":0.25})
    );
    request.as_object_mut().unwrap().remove("token");
    request["live"] = done["token"].clone();
    request["session"] = json!(78);
    request["selection"] = json!({"clip":"riff","events":["x"]});
    let plan = h.handle(&mut d, &request)?;
    let deleted = d.request(
        &json!({"op":"delete_clip","token":done["token"],"clip":"riff"}),
        false,
    )?;
    let failed = h
        .handle(
            &mut d,
            &json!({"op":"run_harness","session":78,"listen":true,
        "live":deleted["token"],"id":plan["review"]["id"]}),
        )
        .unwrap_err();
    assert!(
        failed.to_string().contains("Selected clip changed"),
        "{failed:#}"
    );
    assert!(!h.running());
    fs::remove_file(exe("agy"))?;
    fs::remove_file(exe("codex"))?;
    copy("node")?;
    let npm = bin.join("node_modules/npm/bin/npm-cli.js");
    fs::create_dir_all(npm.parent().unwrap())?;
    fs::write(&npm, "one")?;
    let install = |cat: &Value, id: &str| json!({"op":"install_harness","provider":id,"ticket":cat["catalog"]["ticket"]});
    let tools = h.handle(&mut d, &scan)?;
    assert_eq!(tools["catalog"]["node"], json!(exe("node").canonicalize()?));
    assert_eq!(tools["catalog"]["npm"], json!(npm.canonicalize()?));
    assert!(h.handle(&mut d, &install(&tools, "agy")).is_err());
    let tools = h.handle(&mut d, &scan)?;
    let stale = install(&tools, "codex");
    fs::write(&npm, "two")?;
    assert!(h.handle(&mut d, &stale).is_err());
    let fresh = install(&h.handle(&mut d, &scan)?, "codex");
    h.handle(&mut d, &fresh)?;
    let event = wait(&mut h, &mut d)?;
    assert_eq!(event["setup_failed"], false, "{event}");
    assert_eq!(provider(&event, "codex")["managed"], true);
    assert!(h.handle(&mut d, &fresh).is_err());
    println!("Synthetic providers, installation, review and literal requests passed.");
    Ok(())
}
