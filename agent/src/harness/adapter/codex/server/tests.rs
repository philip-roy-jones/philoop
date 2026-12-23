use super::*;

fn server() -> Server {
    Server::new(&Request {
        root: Path::new("song"),
        folder: Path::new("run"),
        host: Path::new("agent"),
        server: "philoop_test",
        tools: &["listen"],
        model: "fixture",
        effort: "low",
        mode: PermissionMode::Ask,
        stdin: "Keep the kick.",
    })
}

fn ready() -> Result<Server> {
    let mut s = server();
    let mut t = Transcript::default();
    assert_eq!(s.start()["method"], "initialize");
    let Action::SendMany(handshake) = s.receive(&json!({"id":1,"result":{}}), &mut t)? else {
        panic!("Expected a thread");
    };
    assert_eq!(handshake[0]["method"], "initialized");
    assert_eq!(
        handshake[1]["params"],
        json!({
            "model":"fixture","cwd":"song","ephemeral":true,
            "approvalPolicy":"on-request","approvalsReviewer":"user","sandbox":"read-only"
        })
    );
    let response = json!({"id":2,"result":{"thread":{"id":"thread"},
        "sandbox":{"type":"readOnly"},"approvalPolicy":"on-request","approvalsReviewer":"user"}});
    let Action::Send(turn) = s.receive(&response, &mut t)? else {
        panic!("Expected a turn");
    };
    assert_eq!(turn["params"]["threadId"], "thread");
    assert_eq!(turn["params"]["input"][0]["text"], "Keep the kick.");
    s.receive(&json!({"id":3,"result":{"turn":{"id":"turn"}}}), &mut t)?;
    Ok(s)
}

#[test]
fn ask_is_isolated_from_personal_settings_and_uses_only_the_sign_in_file() -> Result<()> {
    let store = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    fs::write(store.path().join("auth.json"), b"fixture")?;
    fs::write(store.path().join("config.toml"), b"personal")?;
    fs::write(store.path().join("hooks.json"), b"personal")?;
    let mut child = Command::new("fixture");
    child.env("CODEX_API_KEY", "").env("OPENAI_API_KEY", "");
    isolate(&mut child, home.path(), Some(store.path()))?;
    let profile = home.path().join(".codex");
    assert_eq!(fs::read_dir(&profile)?.count(), 1);
    assert!(profile.join("auth.json").is_file());
    assert!(child
        .get_envs()
        .any(|(key, value)| key == "CODEX_HOME" && value == Some(profile.as_os_str())));
    home.close()?;
    assert!(store.path().join("auth.json").is_file());
    Ok(())
}

#[test]
fn a_provided_api_key_does_not_share_the_file_sign_in() -> Result<()> {
    let store = tempfile::tempdir()?;
    fs::write(store.path().join("auth.json"), b"fixture")?;
    for key in ["CODEX_API_KEY", "OPENAI_API_KEY"] {
        let home = tempfile::tempdir()?;
        let mut child = Command::new("fixture");
        child.env(key, "private-fixture-key");
        if key == "CODEX_API_KEY" {
            child.env("OPENAI_API_KEY", "second-fixture-key");
            child.env("OPENAI_BASE_URL", "https://example.invalid/v1");
        }
        isolate(&mut child, home.path(), Some(store.path()))?;
        assert!(!home.path().join(".codex/auth.json").exists());
        let config = fs::read_to_string(home.path().join(".codex/config.toml"))?;
        assert!(!config.contains("fixture-key"));
        assert!(config.contains(&format!("env_key = \"{key}\"")));
        assert!(config.contains(if key == "CODEX_API_KEY" {
            "base_url = \"https://example.invalid/v1\""
        } else {
            "base_url = \"https://api.openai.com/v1\""
        }));
    }
    Ok(())
}

#[test]
fn command_approval_never_chooses_a_session_grant_or_changes_a_rule() -> Result<()> {
    let mut s = ready()?;
    let mut t = Transcript::default();
    let mut event = json!({"method":"item/commandExecution/requestApproval","id":"request","params":{
        "threadId":"thread","turnId":"turn","itemId":"item","command":"agent edit","cwd":"song",
        "availableDecisions":["accept","acceptForSession","decline"],
        "proposedExecpolicyAmendment":["agent"]}});
    let Action::Ask {
        details,
        allow,
        deny,
        ..
    } = s.receive(&event, &mut t)?
    else {
        panic!("Expected an approval");
    };
    assert!(details.contains("agent edit") && details.contains("song"));
    assert_eq!(
        allow,
        json!({"id":"request","result":{"decision":"accept"}})
    );
    assert_eq!(
        deny,
        json!({"id":"request","result":{"decision":"decline"}})
    );
    event["params"]["availableDecisions"] = json!(["acceptForSession", "decline"]);
    assert!(matches!(s.receive(&event, &mut t)?, Action::Send(value) if value == deny));
    event["params"]["threadId"] = json!("another");
    assert!(s.receive(&event, &mut t).is_err());
    Ok(())
}

#[test]
fn terminal_input_is_distinct_from_the_running_command() -> Result<()> {
    let mut s = ready()?;
    let mut t = Transcript::default();
    s.receive(
        &json!({"method":"item/started","params":{"threadId":"thread","turnId":"turn",
        "item":{"type":"commandExecution","id":"shell","command":"tool"}}}),
        &mut t,
    )?;
    let mut event = json!({"method":"item/commandExecution/requestApproval","id":42,
        "params":{"kind":"writeStdin","threadId":"thread","turnId":"turn","itemId":"shell"}});
    assert!(
        matches!(s.receive(&event, &mut t)?, Action::Send(v) if v["result"]["decision"] == "decline")
    );
    event["params"]["command"] = json!("y\n");
    let Action::Ask { title, details, .. } = s.receive(&event, &mut t)? else {
        panic!("Expected an input request");
    };
    assert!(title.contains("input"));
    assert!(details.contains("tool") && details.contains(r#""y\n""#));
    Ok(())
}

#[test]
fn file_changes_use_only_the_corresponding_proposal() -> Result<()> {
    let mut s = ready()?;
    let mut t = Transcript::default();
    let edit = json!({"type":"fileChange","id":"change","changes":[
        {"kind":{"type":"update"},"path":"score","diff":"-before\n+after"}
    ]});
    let event = json!({"method":"item/fileChange/requestApproval","id":88,"params":{
        "threadId":"thread","turnId":"turn","itemId":"change"}});
    let mut notification = json!({"method":"item/started","params":{
        "threadId":"thread","turnId":"turn","item":edit}});
    s.receive(&notification, &mut t)?;
    let Action::Ask { details, allow, .. } = s.receive(&event, &mut t)? else {
        panic!("Expected a file approval");
    };
    assert!(details.contains("score") && details.contains("+after"));
    assert_eq!(allow, json!({"id":88,"result":{"decision":"accept"}}));
    notification["method"] = json!("item/completed");
    s.receive(&notification, &mut t)?;
    assert!(
        matches!(s.receive(&event, &mut t)?, Action::Send(v) if v["result"]["decision"] == "decline")
    );
    Ok(())
}

#[test]
fn permission_grants_last_one_turn_and_declining_grants_nothing() -> Result<()> {
    let mut s = ready()?;
    let mut t = Transcript::default();
    let event = json!({"method":"item/permissions/requestApproval","id":90,"params":{
        "threadId":"thread","turnId":"turn","itemId":"grants","permissions":{"network":{"enabled":true}}}});
    let Action::Ask { allow, deny, .. } = s.receive(&event, &mut t)? else {
        panic!("Expected a permission request");
    };
    assert_eq!(
        allow["result"],
        json!({"permissions":{"network":{"enabled":true}},"scope":"turn"})
    );
    assert_eq!(deny["result"], json!({"permissions":{},"scope":"turn"}));
    Ok(())
}

#[test]
fn messages_and_failures_belong_to_the_current_codex_turn() -> Result<()> {
    let mut s = ready()?;
    let mut t = Transcript::default();
    let mut reply = json!({"method":"item/completed","params":{"threadId":"thread","turnId":"other",
        "item":{"type":"agentMessage","text":"The kick is unchanged."}}});
    s.receive(&reply, &mut t)?;
    assert!(t.reply.is_empty());
    reply["params"]["turnId"] = json!("turn");
    s.receive(&reply, &mut t)?;
    assert_eq!(t.reply, "The kick is unchanged.");
    let mut done = json!({"method":"turn/completed","params":{"threadId":"thread",
        "turn":{"id":"turn","status":"failed","error":{"message":"failure"}}}});
    assert!(s.receive(&done, &mut t).is_err());
    done["params"]["turn"]["status"] = json!("completed");
    assert!(matches!(s.receive(&done, &mut t)?, Action::Finish));
    Ok(())
}

#[test]
fn ask_stops_before_submitting_the_song_without_confirmation_of_its_policy() -> Result<()> {
    for (key, value) in [
        ("sandbox", json!({"type":"dangerFullAccess"})),
        ("approvalPolicy", json!("never")),
        ("approvalsReviewer", json!("auto_review")),
        ("approvalsReviewer", Value::Null),
    ] {
        let mut s = server();
        let mut t = Transcript::default();
        s.receive(&json!({"id":1,"result":{}}), &mut t)?;
        let mut result = json!({"thread":{"id":"t"},"sandbox":{"type":"readOnly"},
            "approvalPolicy":"on-request","approvalsReviewer":"user"});
        result[key] = value;
        assert!(s.receive(&json!({"id":2,"result":result}), &mut t).is_err());
    }
    Ok(())
}
