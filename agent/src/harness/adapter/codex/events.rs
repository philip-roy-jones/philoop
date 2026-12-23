//! Codex messages and activity from exec and app-server.
use super::*;
use transcript::{last, plain, step};

pub(super) fn decode(t: &mut Transcript, line: &str) {
    let Some(e) = t.event(line, "type") else {
        return;
    };
    match plain(&e["type"]) {
        "item.started" => started(t, &e["item"]),
        "item.completed" => completed(t, &e["item"]),
        "turn.failed" => t.logged(&format!("Turn failed: {}", plain(&e["error"]["message"]))),
        "error" => t.logged(&format!("Error: {}", plain(&e["message"]))),
        _ => {}
    }
}

pub(super) fn started(t: &mut Transcript, item: &Value) {
    t.doing(match plain(&item["type"]) {
        "mcp_tool_call" | "mcpToolCall" | "tool_call" => {
            step(plain(&item["tool"]), &item["arguments"])
        }
        "command_execution" | "commandExecution" => "Running a command".into(),
        "web_search" | "webSearch" => "Searching the web".into(),
        _ => return,
    });
}

pub(super) fn completed(t: &mut Transcript, item: &Value) {
    let kind = plain(&item["type"]);
    if matches!(kind, "agent_message" | "agentMessage") {
        t.paragraph();
        t.said(plain(&item["text"]));
    } else {
        t.doing(String::new());
        if let Some(line) = activity(kind, item).filter(|l| !l.is_empty()) {
            t.logged(&line);
        }
    }
}

fn activity(kind: &str, item: &Value) -> Option<String> {
    let list = |key: &str, each: &dyn Fn(&Value) -> String| -> Option<String> {
        let lines: Vec<String> = item[key].as_array()?.iter().map(each).collect();
        Some(lines.join("\n"))
    };
    Some(match kind {
        "reasoning" => plain(&item["text"]).to_owned(),
        "command_execution" | "commandExecution" => {
            let mut line = format!("$ {}", plain(&item["command"]));
            let output = plain(
                item.get("aggregatedOutput")
                    .unwrap_or(&item["aggregated_output"]),
            )
            .trim_end();
            if !output.is_empty() {
                line += &format!("\n{}", last(output, 600));
            }
            match item.get("exitCode").unwrap_or(&item["exit_code"]).as_i64() {
                Some(0) => {}
                Some(code) => line += &format!("\nExit code {code}"),
                None if item["status"] == "declined" => line += "\nDeclined",
                None => {}
            }
            line
        }
        "file_change" | "fileChange" => list("changes", &|c| {
            let kind = &c["kind"];
            format!(
                "{} {}",
                kind.as_str().unwrap_or_else(|| plain(&kind["type"])),
                plain(&c["path"])
            )
        })?,
        "mcp_tool_call" | "mcpToolCall" => {
            let (server, tool) = (plain(&item["server"]), plain(&item["tool"]));
            let mut line = format!("{server} {tool}: {}", plain(&item["status"]));
            if let Some(message) = item["error"]["message"].as_str() {
                line += &format!(". {message}");
            }
            line
        }
        "web_search" | "webSearch" => format!("Searched for {}", plain(&item["query"])),
        "todo_list" => list("items", &|t| {
            let done = if t["completed"] == true { "x" } else { " " };
            format!("[{done}] {}", plain(&t["text"]))
        })?,
        "error" => plain(&item["message"]).to_owned(),
        "tool_call" => format!("Used {}", plain(&item["tool"])),
        _ => return None,
    })
}
