//! `agy --output-format stream-json` reports reply chunks and tool steps.
use super::*;
use transcript::{first, last, plain, step};

pub(super) fn decode(t: &mut Transcript, line: &str) {
    let Some(e) = t.event(line, "event") else {
        return;
    };
    match plain(&e["event"]) {
        "step_update" => {
            let u = &e["step_update"];
            match plain(&u["step_type"]) {
                "agent_response" => t.said(plain(&u["text_delta"])),
                "tool" => {
                    let info = &u["tool_info"];
                    let name = plain(&u["tool_name"]);
                    let name = if name.is_empty() {
                        plain(&info["name"])
                    } else {
                        name
                    };
                    match plain(&u["state"]) {
                        "ACTIVE" => {
                            t.doing(step(name, &info["parameters"]));
                            t.paragraph();
                        }
                        "DONE" => {
                            t.doing(String::new());
                            t.logged(&activity(name, info));
                            t.paragraph();
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        "result" => {
            let r = &e["result"];
            let status = plain(&r["status"]);
            if !status.is_empty() && status != "SUCCESS" {
                let message = plain(&r["error"]);
                t.logged(&format!(
                    "Error: {}",
                    if message.is_empty() {
                        "the run failed"
                    } else {
                        message
                    }
                ));
            } else if t.reply.is_empty() {
                t.said(plain(&r["response"]));
            }
        }
        _ => {}
    }
}

fn activity(name: &str, info: &Value) -> String {
    if name == "run_command" {
        let cmd = plain(&info["parameters"]["CommandLine"]);
        let mut line = if cmd.is_empty() {
            "run_command: completed".to_owned()
        } else {
            format!("$ {}", first(cmd, 300))
        };
        if let Some(message) = info["error"]["message"].as_str() {
            line += &format!("\nError: {message}");
        } else {
            let output = plain(&info["output"]).trim_end();
            if !output.is_empty() {
                line += &format!("\n{}", last(output, 600));
            }
        }
        return line;
    }
    if let Some(message) = info["error"]["message"].as_str() {
        format!("{name}: error. {message}")
    } else {
        format!("{name}: completed")
    }
}
