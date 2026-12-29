use super::*;

fn invocation(mode: PermissionMode) -> Result<Invocation> {
    let folder = Path::new("test/session");
    super::super::launch(&Request {
        root: Path::new("test/My song"),
        host: Path::new("bin/philoop-agent"),
        folder,
        server: "philoop_abc",
        tools: &["listen", "audio_note"],
        model: "gemini-helium",
        effort: "high",
        mode,
        stdin: "Keep \"this\" literal\n--dangerously-skip-permissions",
    })
}

fn answer(protocol: &mut dyn Protocol, id: u8, result: Value) -> Result<Value> {
    let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
    let Action::Send(message) = protocol.receive(&reply, &mut Transcript::default())? else {
        bail!("Expected a request");
    };
    Ok(message)
}

fn configuring(mode: PermissionMode) -> Result<Box<dyn Protocol>> {
    let launch = invocation(mode)?;
    assert_eq!(launch.args[0], "acp");
    assert_eq!(launch.args[1], "--add-dir");
    assert_eq!(Path::new(&launch.args[2]), Path::new("test/session/mcp"));
    assert_eq!(launch.args.len(), 3);
    let mut p = launch.protocol.unwrap();
    let init = p.start();
    assert_eq!(init["method"], "initialize");
    let new = answer(&mut *p, 1, json!({"protocolVersion":1}))?;
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"], launch.files[0].value);
    assert_eq!(
        new["params"]["mcpServers"],
        json!([{
            "name":"philoop_abc","command":"bin/philoop-agent","args":["--listen","test/session"],"env":[]
        }])
    );
    let model = answer(&mut *p, 2, json!({"sessionId":"song"}))?;
    assert_eq!(model["method"], "session/set_config_option");
    assert_eq!(
        model["params"],
        json!({"sessionId":"song","configId":"model","value":"gemini-helium"})
    );
    let effort = answer(
        &mut *p,
        3,
        json!({"configOptions":[
            {"id":"model","currentValue":"gemini-helium"}
        ]}),
    )?;
    assert_eq!(
        effort["params"],
        json!({"sessionId":"song","configId":"thought_level","value":"high"})
    );
    Ok(p)
}

fn choose(p: &mut dyn Protocol, modes: Value) -> Result<Value> {
    answer(
        p,
        4,
        json!({"configOptions":[
            {"id":"mode","options":modes},
            {"id":"model","currentValue":"gemini-helium"},
            {"id":"thought_level","currentValue":"high"}
        ]}),
    )
}

fn ready(mode: PermissionMode, expected: &str) -> Result<Box<dyn Protocol>> {
    let mut p = configuring(mode)?;
    let choice = choose(&mut *p, json!([{"value":"auto"}]))?;
    assert_eq!(
        choice["params"],
        json!({"sessionId":"song","configId":"mode","value":expected})
    );
    let prompt = answer(
        &mut *p,
        5,
        json!({"configOptions":[{"id":"mode","currentValue":expected}]}),
    )?;
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["sessionId"], "song");
    assert_eq!(
        prompt["params"]["prompt"][0]["text"],
        invocation(mode)?.input
    );
    Ok(p)
}

#[test]
fn uses_the_option_ids_advertised_by_this_session() -> Result<()> {
    let mut p = invocation(PermissionMode::Auto)?.protocol.unwrap();
    p.start();
    answer(&mut *p, 1, json!({"protocolVersion":1}))?;
    let result = json!({"sessionId":"song","configOptions":[
        {"category":"model","id":"model_id","currentValue":"gemini-helium"},
        {"category":"thought_level","id":"reasoning","currentValue":"high"},
        {"category":"mode","id":"permissions","currentValue":"auto","options":[{"value":"auto"}]}
    ]});
    for (id, option, value) in [
        (2, "model_id", "gemini-helium"),
        (3, "reasoning", "high"),
        (4, "permissions", "auto"),
    ] {
        let next = answer(&mut *p, id, result.clone())?;
        assert_eq!(next["params"]["configId"], option);
        assert_eq!(next["params"]["value"], value);
    }
    assert_eq!(answer(&mut *p, 5, result)?["method"], "session/prompt");
    Ok(())
}

#[test]
fn only_full_access_uses_the_unattended_cli() -> Result<()> {
    let full = invocation(PermissionMode::FullAccess)?;
    assert!(full.protocol.is_none());
    assert!(full
        .args
        .iter()
        .any(|a| a == "--dangerously-skip-permissions"));
    for (mode, id) in [
        (PermissionMode::Ask, "default"),
        (PermissionMode::AcceptEdits, "accept-edits"),
        (PermissionMode::Auto, "auto"),
    ] {
        let mut p = ready(mode, id)?;
        let mut t = Transcript::default();
        let update = json!({"method":"session/update","params":{"sessionId":"song","update":{
            "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done"}
        }}});
        assert!(matches!(p.receive(&update, &mut t)?, Action::Continue));
        assert_eq!(t.reply, "Done");
        let finish = json!({"id":6,"result":{"stopReason":"end_turn"}});
        assert!(matches!(p.receive(&finish, &mut t)?, Action::Finish));
    }
    Ok(())
}

#[test]
fn unavailable_or_unconfirmed_modes_never_reach_the_prompt() -> Result<()> {
    let mut auto = configuring(PermissionMode::Auto)?;
    assert!(choose(&mut *auto, json!([{"value":"default"}])).is_err());
    let mut ask = configuring(PermissionMode::Ask)?;
    choose(&mut *ask, json!([{"value":"default"}]))?;
    assert!(answer(
        &mut *ask,
        5,
        json!({"configOptions":[{"id":"mode","currentValue":"auto"}]})
    )
    .is_err());
    Ok(())
}

#[test]
fn permission_prompts_keep_the_command_and_only_offer_once() -> Result<()> {
    let mut p = ready(PermissionMode::Ask, "default")?;
    let mut t = Transcript::default();
    let call = json!({"method":"session/update","params":{"sessionId":"song","update":{
        "sessionUpdate":"tool_call","toolCallId":"call_1","title":"Run this command?",
        "rawInput":{"CommandLine":"philoop-agent \"My song.phlp\"","Cwd":"C:\\My song"}
    }}});
    p.receive(&call, &mut t)?;
    let mut request = json!({"method":"session/request_permission","id":"req-1","params":{
        "sessionId":"song","toolCall":{"toolCallId":"call_1"},
        "options":[{"optionId":"always","kind":"allow_always"},
                   {"optionId":"no","kind":"reject_once"},
                   {"optionId":"ok","kind":"allow_once"}]
    }});
    let Action::Ask {
        title,
        details,
        allow,
        deny,
    } = p.receive(&request, &mut t)?
    else {
        bail!("Expected a permission request");
    };
    assert_eq!(title, "Run this command?");
    assert!(details.starts_with("Working folder\nC:\\My song\n\nphiloop-agent \"My song.phlp\""));
    for (reply, choice) in [(allow, "ok"), (deny, "no")] {
        assert_eq!(
            reply,
            json!({"jsonrpc":"2.0","id":"req-1",
            "result":{"outcome":{"outcome":"selected","optionId":choice}}})
        );
    }
    request["params"]["options"][2]["optionId"] = json!("always");
    assert!(p.receive(&request, &mut t).is_err());
    request["params"]["options"] = json!([{"optionId":"always","kind":"allow_always"}]);
    let Action::Send(refusal) = p.receive(&request, &mut t)? else {
        bail!("Expected a refusal");
    };
    assert_eq!(refusal["result"]["outcome"]["outcome"], "cancelled");
    request["params"]["sessionId"] = json!("different");
    assert!(p.receive(&request, &mut t).is_err());
    Ok(())
}
