//! One fresh Agent Client Protocol session per reviewed message.
use super::*;
use transcript::{plain, step};

pub(super) fn launch(
    r: &Request<'_>,
    mcp_dir: &Path,
    mode: &'static str,
    prompt: String,
) -> Result<Invocation> {
    let setup = json!({
        "cwd":r.root,
        "mcpServers":[{"name":r.server,"command":r.host,"args":["--listen",r.folder],"env":[]}]
    });
    let protocol = Acp {
        pending: Pending::Initialize,
        setup: setup.clone(),
        session: String::new(),
        model: r.model.to_owned(),
        effort: r.effort.to_owned(),
        mode,
        prompt: prompt.clone(),
        calls: BTreeMap::new(),
    };
    Ok(Invocation {
        args: vec![
            "acp".into(),
            "--add-dir".into(),
            mcp_dir.to_str().context("Invalid MCP directory")?.into(),
        ],
        input: prompt,
        files: vec![SetupFile {
            key: "acp_session",
            path: "mcp/session.json",
            value: setup,
        }],
        protocol: Some(Box::new(protocol)),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Initialize = 1,
    Session,
    Model,
    Effort,
    Mode,
    Prompt,
}

struct Acp {
    pending: Pending,
    setup: Value,
    session: String,
    model: String,
    effort: String,
    mode: &'static str,
    prompt: String,
    calls: BTreeMap<String, Value>,
}

fn config<'a>(result: &'a Value, category: &str) -> Option<&'a Value> {
    let options = result["configOptions"].as_array()?;
    options
        .iter()
        .find(|o| o["category"] == category)
        .or_else(|| options.iter().find(|o| o["id"] == category))
}

fn offers(option: &Value, choice: &str) -> bool {
    option["options"].as_array().is_some_and(|options| {
        options.iter().any(|o| {
            o["value"] == choice
                || o["options"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["value"] == choice))
        })
    })
}

impl Acp {
    fn request(&mut self, pending: Pending, method: &str, params: Value) -> Value {
        self.pending = pending;
        json!({"jsonrpc":"2.0","id":pending as u8,"method":method,"params":params})
    }

    fn select(&mut self, result: &Value, pending: Pending, category: &str, value: &str) -> Value {
        let id = config(result, category)
            .and_then(|option| option["id"].as_str())
            .unwrap_or(category);
        let params = json!({"sessionId":self.session,"configId":id,"value":value});
        self.request(pending, "session/set_config_option", params)
    }

    fn next(&mut self, result: &Value) -> Result<Action> {
        let current = |id: &str| config(result, id).and_then(|o| o["currentValue"].as_str());
        let message = match self.pending {
            Pending::Initialize => {
                ensure!(
                    result["protocolVersion"] == 1,
                    "Antigravity requires ACP version 1"
                );
                self.request(Pending::Session, "session/new", self.setup.clone())
            }
            Pending::Session => {
                self.session = field(result, "sessionId")?.to_owned();
                if !self.effort.is_empty() {
                    let variant = format!("{}:{}", self.model, self.effort);
                    if config(result, "model")
                        .is_some_and(|m| !offers(m, &self.model) && offers(m, &variant))
                    {
                        self.model = variant;
                        self.effort.clear();
                    }
                }
                self.select(result, Pending::Model, "model", &self.model.clone())
            }
            Pending::Model | Pending::Effort => {
                ensure!(
                    current("model") == Some(self.model.as_str()),
                    "Antigravity did not select model {}",
                    self.model
                );
                if !self.effort.is_empty() {
                    if self.pending == Pending::Model {
                        return Ok(Action::Send(self.select(
                            result,
                            Pending::Effort,
                            "thought_level",
                            &self.effort.clone(),
                        )));
                    }
                    ensure!(
                        current("thought_level") == Some(self.effort.as_str()),
                        "Antigravity did not select the requested thinking level"
                    );
                }
                if self.mode == "auto" {
                    ensure!(config(result, "mode").is_some_and(|o| offers(o, "auto")),
                        "Antigravity Auto mode is unavailable. Choose another mode in the shield menu.");
                }
                self.select(result, Pending::Mode, "mode", self.mode)
            }
            Pending::Mode => {
                ensure!(
                    current("mode") == Some(self.mode),
                    "Antigravity did not confirm the requested permission mode"
                );
                let params =
                    json!({"sessionId":self.session,"prompt":[{"type":"text","text":self.prompt}]});
                self.request(Pending::Prompt, "session/prompt", params)
            }
            Pending::Prompt => {
                let reason = field(result, "stopReason")?;
                ensure!(
                    reason == "end_turn",
                    "Antigravity stopped the request ({reason})"
                );
                return Ok(Action::Finish);
            }
        };
        Ok(Action::Send(message))
    }

    fn update(&mut self, u: &Value, t: &mut Transcript) -> Result<()> {
        match plain(&u["sessionUpdate"]) {
            "agent_message_chunk" if u["content"]["type"] == "text" => {
                t.said(plain(&u["content"]["text"]));
            }
            "tool_call" | "tool_call_update" => {
                let id = field(u, "toolCallId")?;
                let call = self.calls.entry(id.to_owned()).or_default();
                merge(call, u);
                let name = call["name"]
                    .as_str()
                    .unwrap_or_else(|| plain(&call["title"]));
                t.paragraph();
                if matches!(plain(&u["status"]), "completed" | "failed") {
                    t.doing(String::new());
                    t.logged(&format!("{name} {}", plain(&u["status"])));
                    self.calls.remove(id);
                } else {
                    t.doing(step(name, &call["rawInput"]));
                }
            }
            "current_mode_update" => {
                ensure!(
                    u["currentModeId"] == self.mode,
                    "Antigravity changed permission mode"
                );
            }
            "config_option_update" => {
                if let Some(mode) = config(u, "mode") {
                    ensure!(
                        mode["currentValue"] == self.mode,
                        "Antigravity changed permission mode"
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn permission(&mut self, id: &Value, params: &Value) -> Result<Action> {
        let update = &params["toolCall"];
        let key = field(update, "toolCallId")?;
        let call = self.calls.entry(key.to_owned()).or_default();
        merge(call, update);
        let options = params["options"]
            .as_array()
            .context("Missing Antigravity permission options")?;
        let mut ids = BTreeSet::new();
        for option in options {
            ensure!(
                ids.insert(field(option, "optionId")?),
                "Ambiguous Antigravity permission options"
            );
        }
        let option = |kind: &str| {
            options
                .iter()
                .find(|o| o["kind"] == kind)
                .and_then(|o| o["optionId"].as_str())
        };
        let response = |choice: Option<&str>| {
            let outcome = match choice {
                Some(choice) => json!({"outcome":"selected","optionId":choice}),
                None => json!({"outcome":"cancelled"}),
            };
            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}})
        };
        let deny = response(option("reject_once"));
        let Some(allow) = option("allow_once") else {
            return Ok(Action::Send(deny));
        };
        ensure!(
            !call.is_null(),
            "Antigravity did not describe the requested action"
        );
        let title = call["title"]
            .as_str()
            .unwrap_or("Allow this Antigravity action?")
            .to_owned();
        let mut details = describe(call, plain(&self.setup["cwd"]))?;
        if let Some(warning) = options.iter().find_map(|o| {
            let w = &o["_meta"]["agy.security.warning"];
            w["message"].as_str().or_else(|| w["title"].as_str())
        }) {
            details = format!("{warning}\n\n{details}");
        }
        Ok(Action::Ask {
            title,
            details,
            allow: response(Some(allow)),
            deny,
        })
    }
}

fn describe(call: &Value, folder: &str) -> Result<String> {
    let mut extra = call.as_object().context("Missing action")?.clone();
    extra.remove("title");
    let mut cwd = folder.to_owned();
    let mut command = None;
    if let Some(args) = extra.get_mut("rawInput").and_then(Value::as_object_mut) {
        let mut take = |keys: &[&str]| {
            let key = keys
                .iter()
                .find(|&&k| args.get(k).is_some_and(Value::is_string))?;
            args.remove(*key)
        };
        if let Some(value) = take(&["Cwd", "cwd", "WorkingDirectory", "workingDirectory"]) {
            cwd = plain(&value).into();
        }
        command = take(&["CommandLine", "commandLine", "command"]);
        if args.is_empty() {
            extra.remove("rawInput");
        }
    }
    let mut details = format!("Working folder\n{cwd}");
    if let Some(command) = command {
        details += &format!("\n\n{}", plain(&command));
    }
    if !extra.is_empty() {
        details += &format!("\n\n{}", serde_json::to_string_pretty(&extra)?);
    }
    Ok(details)
}

fn merge(call: &mut Value, update: &Value) {
    for key in ["title", "name", "kind", "rawInput", "locations", "content"] {
        if !update[key].is_null() {
            call[key] = update[key].clone();
        }
    }
}

impl Protocol for Acp {
    fn start(&mut self) -> Value {
        self.request(
            Pending::Initialize,
            "initialize",
            json!({
                "protocolVersion":1,"clientCapabilities":{},
                "clientInfo":{"name":"philoop","version":env!("CARGO_PKG_VERSION")}
            }),
        )
    }

    fn receive(&mut self, event: &Value, t: &mut Transcript) -> Result<Action> {
        let id = &event["id"];
        if let Some(method) = event["method"].as_str() {
            let params = &event["params"];
            if id.is_null() {
                if method == "session/update"
                    && self.pending == Pending::Prompt
                    && params["sessionId"] == self.session
                {
                    self.update(&params["update"], t)?;
                }
                return Ok(Action::Continue);
            }
            if method == "session/request_permission" {
                ensure!(
                    self.pending == Pending::Prompt && params["sessionId"] == self.session,
                    "Unexpected Antigravity permission request"
                );
                return self.permission(id, params);
            }
            return Ok(Action::Send(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not supported"}}),
            ));
        }
        ensure!(*id == self.pending as u8, "Unexpected Antigravity response");
        if let Some(error) = event.get("error") {
            bail!("Antigravity: {}", plain(&error["message"]));
        }
        self.next(&event["result"])
    }
}

#[cfg(test)]
mod tests;
