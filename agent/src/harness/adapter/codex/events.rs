//! `codex exec --json` reports whole messages and tool calls.
use super::*;
use transcript::{last, plain, step};

pub(super) fn decode(t: &mut Transcript, line: &str) {
    let Some(e) = t.event(line, "type") else {
        return;
    };
    let item = &e["item"];
    let kind = plain(&item["type"]);
    match plain(&e["type"]) {
        "item.started" => t.doing(match kind {
            "mcp_tool_call" | "tool_call" => step(plain(&item["tool"]), &item["arguments"]),
            "command_execution" => "Running a command".into(),
            "web_search" => "Searching the web".into(),
            _ => return,
        }),
        // EXTERNAL: Codex sends each message whole, never in pieces.
        "item.completed" if kind == "agent_message" => {
            t.paragraph();
            t.said(plain(&item["text"]));
        }
        "item.completed" => {
            t.doing(String::new());
            if let Some(line) = activity(kind, item).filter(|l| !l.is_empty()) {
                t.logged(&line);
            }
        }
        "turn.failed" => t.logged(&format!("Turn failed: {}", plain(&e["error"]["message"]))),
        "error" => t.logged(&format!("Error: {}", plain(&e["message"]))),
        _ => {}
    }
}

fn activity(kind: &str, item: &Value) -> Option<String> {
    let list = |key: &str, each: &dyn Fn(&Value) -> String| -> Option<String> {
        let lines: Vec<String> = item[key].as_array()?.iter().map(each).collect();
        Some(lines.join("\n"))
    };
    Some(match kind {
        "reasoning" => plain(&item["text"]).to_owned(),
        "command_execution" => {
            let mut line = format!("$ {}", plain(&item["command"]));
            let output = plain(&item["aggregated_output"]).trim_end();
            if !output.is_empty() {
                line += &format!("\n{}", last(output, 600));
            }
            match item["exit_code"].as_i64() {
                Some(0) => {}
                Some(code) => line += &format!("\nExit code {code}"),
                None if item["status"] == "declined" => line += "\nDeclined",
                None => {}
            }
            line
        }
        "file_change" => list("changes", &|c| {
            format!("{} {}", plain(&c["kind"]), plain(&c["path"]))
        })?,
        "mcp_tool_call" => {
            let (server, tool) = (plain(&item["server"]), plain(&item["tool"]));
            let mut line = format!("{server} {tool}: {}", plain(&item["status"]));
            if let Some(message) = item["error"]["message"].as_str() {
                line += &format!(". {message}");
            }
            line
        }
        "web_search" => format!("Searched for {}", plain(&item["query"])),
        "todo_list" => list("items", &|t| {
            let done = if t["completed"] == true { "x" } else { " " };
            format!("[{done}] {}", plain(&t["text"]))
        })?,
        "error" => plain(&item["message"]).to_owned(),
        "tool_call" => format!("Used {}", plain(&item["tool"])),
        _ => return None,
    })
}
