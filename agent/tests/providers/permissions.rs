use super::*;
use harness::PermissionMode;

fn read() -> Result<Value> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn request(method: &str, result: Value) -> Result<Value> {
    let message = read()?;
    assert_eq!(message["method"], method, "{message}");
    println!(
        "{}",
        json!({"jsonrpc":"2.0","id":message["id"],"result":result})
    );
    Ok(message["params"].clone())
}

fn codex() -> Result<Value> {
    request("initialize", json!({}))?;
    assert_eq!(read()?["method"], "initialized");
    let setup = request(
        "thread/start",
        json!({
            "thread":{"id":"t"}, "approvalPolicy":"on-request",
            "approvalsReviewer":"user","sandbox":{"type":"readOnly"}
        }),
    )?;
    assert_eq!(setup["approvalPolicy"], "on-request");
    assert_eq!(setup["approvalsReviewer"], "user");
    assert_eq!(setup["sandbox"], "read-only");
    assert_eq!(setup["ephemeral"], true);
    let turn = request("turn/start", json!({"turn":{"id":"turn"}}))?;
    assert_eq!(turn["threadId"], "t");
    Ok(serde_json::from_str(
        turn["input"][0]["text"].as_str().unwrap(),
    )?)
}

fn antigravity() -> Result<(String, Value)> {
    request("initialize", json!({"protocolVersion":1}))?;
    let mut config = json!({"sessionId":"s","configOptions":[
        {"id":"model","currentValue":"gemini-helium"},
        {"id":"thought_level","currentValue":"high"},
        {"id":"mode","currentValue":"auto","options":[{"value":"auto"},{"value":"default"},{"value":"accept-edits"}]}
    ]});
    let setup = request("session/new", config.clone())?;
    assert_eq!(setup["mcpServers"][0]["args"][0], "--listen");
    let m = request("session/set_config_option", config.clone())?;
    assert_eq!(m["configId"], "model");
    assert_eq!(m["value"], "gemini-helium");
    let e = request("session/set_config_option", config.clone())?;
    assert_eq!(e["configId"], "thought_level");
    assert_eq!(e["value"], "high");
    let select = read()?;
    assert_eq!(select["method"], "session/set_config_option");
    assert_eq!(select["params"]["configId"], "mode");
    let mode = &select["params"]["value"];
    config["configOptions"][2]["currentValue"] = mode.clone();
    println!(
        "{}",
        json!({"jsonrpc":"2.0","id":select["id"],"result":config})
    );
    let turn = read()?;
    assert_eq!(turn["method"], "session/prompt");
    assert_eq!(turn["params"]["sessionId"], "s");
    let prompt = turn["params"]["prompt"][0]["text"].as_str().unwrap();
    let body = prompt
        .strip_prefix("Follow the Philoop JSON request.\n\n")
        .unwrap();
    let choice = if mode == "default" {
        "ask"
    } else {
        mode.as_str().unwrap()
    };
    assert_eq!(turn["id"], 6);
    Ok((choice.into(), serde_json::from_str(body)?))
}

pub fn interactive(name: &str, args: &[String]) -> Result<()> {
    let (mode, data) = match name {
        "codex" => ("ask".to_string(), codex()?),
        "agy" => antigravity()?,
        _ => unreachable!(),
    };
    assert_eq!(data["request"], CHECK_SESSION);
    assert!(data.get("permission_mode").is_none());
    harness::verify_request(&env::current_dir()?.join("song.phlp"), &data)?;
    let text = check_session(name, args, &mode)?;
    if mode != "auto" {
        for id in [11, 12] {
            let command = format!("edit-{id}");
            let message = if name == "codex" {
                json!({"id":id,"method":"item/commandExecution/requestApproval","params":{
                    "threadId":"t","turnId":"turn","itemId":command,"command":command}})
            } else {
                json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
                    "sessionId":"s","toolCall":{"toolCallId":command,"title":"Execute", "rawInput":{"command":command}},
                    "options":[{"kind":"allow_always","optionId":"all"},{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}})
            };
            println!("{message}");
        }
        for (id, grant) in [(11, false), (12, true)] {
            let reply = read()?;
            assert_eq!(reply["id"], id);
            if name == "codex" {
                assert_eq!(
                    reply["result"]["decision"],
                    if grant { "accept" } else { "decline" }
                );
            } else {
                assert_eq!(
                    reply["result"]["outcome"]["optionId"],
                    if grant { "yes" } else { "no" }
                );
            }
        }
    }
    if name == "codex" {
        println!(
            "{}",
            json!({"method":"item/completed","params":{"threadId":"t","turnId":"turn",
            "item":{"id":"m","type":"agentMessage","text":text}}})
        );
        println!(
            "{}",
            json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"completed"}}})
        );
    } else {
        println!(
            "{}",
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}})
        );
        println!(
            "{}",
            json!({"jsonrpc":"2.0","id":6,"result":{"stopReason":"end_turn"}})
        );
    }
    assert_eq!(std::io::stdin().read_line(&mut String::new())?, 0);
    Ok(())
}

pub fn complete(h: &mut Harness, d: &mut Desk, p: &Value, mode: PermissionMode) -> Result<Value> {
    if !matches!(mode, PermissionMode::Ask | PermissionMode::AcceptEdits) {
        return finish(h, d);
    }
    for (number, allow) in [(11, false), (12, true)] {
        let event = loop {
            let event = wait(h, d)?;
            ensure!(
                event["finished"] != true,
                "No approval from {}: {event}",
                p["id"]
            );
            if event.get("approval").is_some() {
                break event;
            }
        };
        let prompt = &event["approval"];
        assert!(prompt["details"]
            .as_str()
            .unwrap()
            .contains(&format!("edit-{number}")));
        assert!(prompt.get("allow").is_none() && prompt.get("deny").is_none());
        let mut answer =
            json!({"op":"answer_harness","session":1,"approval_id":prompt["id"],"allow":allow});
        assert!(h.handle(d, &answer).is_err());
        answer["session"] = event["session"].clone();
        answer["allow"] = json!("yes");
        assert!(h.handle(d, &answer).is_err());
        answer["allow"] = json!(allow);
        h.handle(d, &answer)?;
        assert!(h.handle(d, &answer).is_err());
    }
    finish(h, d)
}
