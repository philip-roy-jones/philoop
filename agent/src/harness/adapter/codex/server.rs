//! A single ephemeral app-server turn for human approvals.
use super::*;
use transcript::plain;

#[cfg(test)]
mod tests;

// EXTERNAL: app-server has no --ignore-user-config. Only the file-backed sign-in
//   can be shared with its private profile, never configuration or extensions.
pub(super) fn isolate(child: &mut Command, home: &Path, store: Option<&Path>) -> Result<()> {
    let profile = home.join(".codex");
    let tmp = home.join("tmp");
    fs::create_dir(&profile)?;
    fs::create_dir(&tmp)?;
    child.env("CODEX_HOME", &profile);
    for key in ["TMPDIR", "TMP", "TEMP"] {
        child.env(key, &tmp);
    }
    // EXTERNAL: Unlike exec, app-server ignores CODEX_API_KEY by default.
    //   Reference the variable by name so the key stays in the environment.
    let variable = |name: &str| {
        child
            .get_envs()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v)
            .filter(|v| !v.is_empty())
    };
    if let Some(key) = ["CODEX_API_KEY", "OPENAI_API_KEY"]
        .into_iter()
        .find(|name| variable(name).is_some())
    {
        let base = match variable("OPENAI_BASE_URL") {
            Some(url) => url.to_str().context("Invalid OPENAI_BASE_URL")?,
            None => "https://api.openai.com/v1",
        };
        let config = format!(
            "model_provider = \"philoop\"\n[model_providers.philoop]\n\
             name = \"OpenAI\"\nwire_api = \"responses\"\n\
             env_key = \"{key}\"\nbase_url = {}\n",
            json!(base)
        );
        return crate::fresh(&profile.join("config.toml"), config.as_bytes());
    }
    if let Some(store) = store {
        let auth = store.join("auth.json");
        match auth.symlink_metadata() {
            Ok(meta) => {
                ensure!(meta.is_file(), "Expected a regular Codex sign-in file");
                fs::hard_link(auth, profile.join("auth.json"))
                    .context("Cannot share the Codex sign-in with this isolated session")?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub(super) struct Server {
    model: String,
    cwd: PathBuf,
    prompt: String,
    next: u64,
    thread: Option<String>,
    turn: Option<String>,
    items: BTreeMap<String, Value>,
}

impl Server {
    pub(super) fn new(r: &Request<'_>) -> Self {
        Self {
            model: r.model.into(),
            cwd: r.root.into(),
            prompt: r.stdin.into(),
            next: 1,
            thread: None,
            turn: None,
            items: BTreeMap::new(),
        }
    }

    fn response(&mut self, event: &Value) -> Result<Action> {
        ensure!(event["id"] == self.next, "Unexpected Codex response");
        if let Some(error) = event.get("error") {
            bail!("Codex request failed. {}", plain(&error["message"]));
        }
        let result = event.get("result").context("Missing Codex response")?;
        let action = match self.next {
            1 => Action::SendMany(vec![
                json!({"method":"initialized","params":{}}),
                json!({"id":2,"method":"thread/start","params":{
                    "model":self.model,"cwd":self.cwd,"ephemeral":true,
                    "approvalPolicy":"on-request","approvalsReviewer":"user","sandbox":"read-only"
                }}),
            ]),
            2 => {
                ensure!(
                    result["approvalPolicy"] == "on-request"
                        && result["approvalsReviewer"] == "user"
                        && (result["sandbox"] == "read-only"
                            || result["sandbox"]["type"] == "readOnly"),
                    "Codex did not enable Ask for approval"
                );
                let thread = field(&result["thread"], "id")?;
                self.thread = Some(thread.into());
                Action::Send(json!({"id":3,"method":"turn/start","params":{
                    "threadId":thread,"input":[{"type":"text","text":std::mem::take(&mut self.prompt)}]
                }}))
            }
            3 => {
                self.set_turn(field(&result["turn"], "id")?)?;
                Action::Continue
            }
            _ => bail!("Unexpected Codex response"),
        };
        self.next += 1;
        Ok(action)
    }

    fn set_turn(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.turn.as_deref().is_none_or(|current| current == id),
            "Codex changed turns"
        );
        self.turn = Some(id.into());
        Ok(())
    }

    fn in_thread(&self, params: &Value) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|id| params["threadId"] == *id)
    }

    fn in_turn(&self, params: &Value) -> bool {
        self.in_thread(params) && self.turn.as_ref().is_some_and(|id| params["turnId"] == *id)
    }

    fn request(&self, id: &Value, method: &str, p: &Value) -> Result<Action> {
        ensure!(id.is_string() || id.is_number(), "Invalid Codex request ID");
        if method == "mcpServer/elicitation/request" {
            return Ok(Action::Send(json!({"id":id,"result":{"action":"decline"}})));
        }
        if !matches!(
            method,
            "item/commandExecution/requestApproval"
                | "item/fileChange/requestApproval"
                | "item/permissions/requestApproval"
        ) {
            return Ok(Action::Send(
                json!({"id":id,"error":{"code":-32601,"message":"Unsupported Codex request"}}),
            ));
        }
        ensure!(self.in_turn(p), "Approval for a different Codex turn");
        let item = p["itemId"].as_str().and_then(|key| self.items.get(key));
        let cwd = p["cwd"]
            .as_str()
            .or_else(|| item.and_then(|i| i["cwd"].as_str()))
            .or_else(|| self.cwd.to_str())
            .context("Missing Codex working folder")?;
        let mut details = format!("Working folder\n{cwd}");
        if let Some(reason) = p["reason"].as_str() {
            details += &format!("\n\n{reason}");
        }
        if method == "item/permissions/requestApproval" {
            let permissions = p["permissions"]
                .as_object()
                .context("Missing requested permissions")?;
            ensure!(!permissions.is_empty(), "Empty Codex permission request");
            details += &format!("\n\n{}", serde_json::to_string_pretty(permissions)?);
            return Ok(Action::Ask {
                title: "Allow these permissions for this turn?".into(),
                details,
                allow: json!({"id":id,"result":{"permissions":permissions,"scope":"turn"}}),
                deny: json!({"id":id,"result":{"permissions":{},"scope":"turn"}}),
            });
        }
        let offered = |decision: &str| {
            p["availableDecisions"]
                .as_array()
                .is_none_or(|decisions| decisions.iter().any(|d| d == decision))
        };
        let deny = if offered("decline") {
            "decline"
        } else {
            "cancel"
        };
        let deny = json!({"id":id,"result":{"decision":deny}});
        if !offered("accept") {
            return Ok(Action::Send(deny));
        }
        let title = if method == "item/fileChange/requestApproval" {
            let changes = item
                .and_then(|i| i["changes"].as_array())
                .filter(|v| !v.is_empty());
            let Some(changes) = changes else {
                return Ok(Action::Send(deny));
            };
            for change in changes {
                let kind = &change["kind"];
                let operation = kind.as_str().unwrap_or_else(|| plain(&kind["type"]));
                details += &format!("\n\n{operation} {}", field(change, "path")?);
                if let Some(destination) = kind
                    .get("movePath")
                    .or_else(|| kind.get("move_path"))
                    .and_then(Value::as_str)
                {
                    details += &format!(" → {destination}");
                }
                details += &format!("\n{}", plain(&change["diff"]));
            }
            "Allow these file changes?"
        } else if let Some(network) = p.get("networkApprovalContext").filter(|v| v.is_object()) {
            details += &format!("\n\n{}", serde_json::to_string_pretty(network)?);
            "Allow this network connection?"
        } else if p["kind"] == "writeStdin" {
            let Some(input) = p["command"].as_str() else {
                return Ok(Action::Send(deny));
            };
            if let Some(command) = item.and_then(|i| i["command"].as_str()) {
                details += &format!("\n\nRunning command\n{command}");
            }
            details += &format!("\n\nTerminal input\n{}", json!(input));
            "Send input to the running command?"
        } else {
            let command = p["command"]
                .as_str()
                .or_else(|| item.and_then(|i| i["command"].as_str()));
            let Some(command) = command.filter(|c| !c.trim().is_empty()) else {
                return Ok(Action::Send(deny));
            };
            details += &format!("\n\n{command}");
            "Allow this command?"
        };
        if let Some(extra) = p.get("additionalPermissions").filter(|v| !v.is_null()) {
            details += &format!("\n\n{}", serde_json::to_string_pretty(extra)?);
        }
        Ok(Action::Ask {
            title: title.into(),
            details,
            allow: json!({"id":id,"result":{"decision":"accept"}}),
            deny,
        })
    }
}

impl Protocol for Server {
    fn start(&mut self) -> Value {
        json!({"method":"initialize","id":1,"params":{
            "clientInfo":{"name":"philoop","title":"Philoop","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }})
    }

    fn receive(&mut self, event: &Value, t: &mut Transcript) -> Result<Action> {
        let Some(method) = event["method"].as_str() else {
            return self.response(event);
        };
        let p = &event["params"];
        if let Some(id) = event.get("id") {
            return self.request(id, method, p);
        }
        match method {
            "turn/started" if self.in_thread(p) => self.set_turn(field(&p["turn"], "id")?)?,
            "item/started" if self.in_turn(p) => {
                let item = &p["item"];
                if matches!(plain(&item["type"]), "fileChange" | "commandExecution") {
                    self.items.insert(field(item, "id")?.into(), item.clone());
                }
                events::started(t, item);
            }
            "item/completed" if self.in_turn(p) => {
                let item = &p["item"];
                self.items.remove(plain(&item["id"]));
                events::completed(t, item);
            }
            "error" if self.in_turn(p) => t.logged(plain(&p["error"]["message"])),
            "turn/completed" if self.in_thread(p) => {
                let turn = &p["turn"];
                ensure!(
                    self.turn.as_ref().is_some_and(|id| turn["id"] == *id),
                    "Unexpected Codex turn"
                );
                ensure!(
                    turn["status"] == "completed",
                    "Codex turn {}. {}",
                    plain(&turn["status"]),
                    plain(&turn["error"]["message"])
                );
                return Ok(Action::Finish);
            }
            _ => {}
        }
        Ok(Action::Continue)
    }
}
