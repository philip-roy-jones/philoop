//! What a running harness has said so far. Readers add its output line by
//! line as it arrives, so the desktop can show a reply while it grows.
use super::*;

/// Bytes kept from the end of the reply and of the log.
const KEEP: usize = 32000;
/// A longer line is skipped. A Codex tool result can carry listening audio.
const LONGEST: usize = 64 << 20;

/// Decode one line from the selected program's standard output.
pub(super) type Decoder = fn(&mut Transcript, &str);

/// Plain text, all of it the reply.
pub(super) fn text(t: &mut Transcript, line: &str) {
    t.said(&format!("{line}\n"));
}

#[derive(Default)]
pub(super) struct Transcript {
    pub(super) dialogue: permissions::Dialogue,
    pub(super) reply: String,
    pub(super) log: String,
    step: String,
    apart: bool,
    unseen: [bool; 3],
}

/// Read both pipes into a new transcript until they close.
pub(super) fn follow(
    decode: Decoder,
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
) -> (Arc<Mutex<Transcript>>, thread::JoinHandle<()>) {
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let (out, err) = (transcript.clone(), transcript.clone());
    let readers = thread::spawn(move || {
        let log = thread::spawn(move || lines(stderr, |l| err.lock().unwrap().logged(l)));
        lines(stdout, |l| decode(&mut out.lock().unwrap(), l));
        let _ = log.join();
    });
    (transcript, readers)
}

pub(super) fn lines(mut pipe: impl Read, mut each: impl FnMut(&str)) {
    let mut line = vec![];
    let mut skipping = false;
    let mut chunk = [0; 8192];
    while let Ok(n @ 1..) = pipe.read(&mut chunk) {
        for part in chunk[..n].split_inclusive(|&b| b == b'\n') {
            if !skipping {
                line.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                if !skipping {
                    each(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']));
                }
                line.clear();
                line.shrink_to(chunk.len());
                skipping = false;
            } else if line.len() > LONGEST {
                line = vec![];
                skipping = true;
            }
        }
    }
    if !skipping && !line.is_empty() {
        each(&String::from_utf8_lossy(&line));
    }
}

impl Transcript {
    /// The parts that changed since the last update, each whole.
    pub(super) fn update(&mut self) -> serde_json::Map<String, Value> {
        let parts = [
            ("reply", &self.reply),
            ("log", &self.log),
            ("step", &self.step),
        ];
        let mut changed = serde_json::Map::new();
        if let Some(approval) = self.dialogue.prompt() {
            changed.insert("approval".into(), json!(approval));
        }
        for ((key, text), unseen) in parts.into_iter().zip(&mut self.unseen) {
            if std::mem::take(unseen) {
                changed.insert(key.into(), json!(text));
            }
        }
        changed
    }

    /// Unexpected output on a JSON stream is a diagnostic.
    pub(super) fn event(&mut self, line: &str, key: &str) -> Option<Value> {
        let event = serde_json::from_str::<Value>(line)
            .ok()
            .filter(|e| e[key].is_string());
        if event.is_none() && !line.trim().is_empty() {
            self.logged(line);
        }
        event
    }

    pub(super) fn paragraph(&mut self) {
        self.apart = true;
    }

    pub(super) fn said(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.apart) && !self.reply.is_empty() {
            self.reply.truncate(self.reply.trim_end().len());
            self.reply.push_str("\n\n");
            text = text.trim_start();
        }
        self.reply.push_str(text);
        keep(&mut self.reply);
        self.unseen[0] = true;
    }

    pub(super) fn logged(&mut self, line: &str) {
        self.log.push_str(line);
        self.log.push('\n');
        keep(&mut self.log);
        self.unseen[1] = true;
    }

    pub(super) fn doing(&mut self, step: String) {
        if self.step != step {
            self.step = step;
            self.unseen[2] = true;
        }
    }
}

pub(super) fn step(tool: &str, args: &Value) -> String {
    if tool == "call_mcp_tool" {
        let inner = plain(&args["ToolName"]);
        if !inner.is_empty() {
            return step(inner, &args["Arguments"]);
        }
    }
    let ours = |name: &str| tool == name || tool.ends_with(&format!("_{name}"));
    if ours("audio_note") {
        let number = args["number"].as_u64().unwrap_or(1);
        format!("Listening to your audio note {number}")
    } else if ours("listen") {
        "Listening to the song".into()
    } else if tool == "read_file" {
        let path = plain(&args["Path"]);
        if path.to_ascii_lowercase().ends_with(".wav") {
            if path.contains("audio-note-") {
                "Listening to your audio note".into()
            } else {
                "Listening to the song".into()
            }
        } else {
            "Reading a file".into()
        }
    } else if matches!(tool, "run_shell_command" | "run_command") {
        "Running a command".into()
    } else {
        format!("Using {tool}")
    }
}

pub(super) fn plain(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn keep(text: &mut String) {
    if text.len() > KEEP {
        let mut cut = text.len() - KEEP;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.drain(..cut);
    }
}

pub(super) fn first(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_owned(),
    }
}

pub(super) fn last(text: &str, chars: usize) -> String {
    let n = text.chars().count();
    match text.char_indices().nth(n.saturating_sub(chars)) {
        Some((i, _)) if i > 0 => format!("…{}", &text[i..]),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_adapter_can_turn_stdout_into_a_reply() {
        let codex = r#"{"type":"item.completed","item":{"type":"agent_message","text":"Bass"}}"#;
        let agy = r#"{"event":"result","result":{"status":"SUCCESS","response":"Piano"}}"#;
        for (decode, reply, diagnostic) in [
            (adapter::find("codex").unwrap().decode, "Bass", agy),
            (adapter::find("agy").unwrap().decode, "Piano", codex),
        ] {
            let stream = format!("\r\n{codex}\r\n{agy}\n\ninvalid JSON");
            let (t, readers) = follow(decode, std::io::Cursor::new(stream), std::io::empty());
            readers.join().unwrap();
            let t = t.lock().unwrap();
            assert_eq!(t.reply, reply);
            assert_eq!(t.log, format!("{diagnostic}\ninvalid JSON\n"));
        }
    }

    fn read(decode: Decoder, lines: &[Value]) -> Transcript {
        let mut t = Transcript::default();
        for l in lines {
            decode(&mut t, &l.to_string());
        }
        t
    }

    #[test]
    fn codex_messages_arrive_whole_with_the_current_step_and_activity() {
        let decode = adapter::find("codex").unwrap().decode;
        let mut t = read(
            decode,
            &[
                json!({"type":"thread.started","thread_id":"t"}),
                json!({"type":"turn.started"}),
                json!({"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"I'll hear the chorus first.\n"}}),
                json!({"type":"item.started","item":{"id":"item_1","type":"mcp_tool_call","server":"philoop_1","tool":"audio_note","arguments":{"number":2},"result":null,"error":null,"status":"in_progress"}}),
            ],
        );
        let seen = t.update();
        assert_eq!(seen["reply"], "I'll hear the chorus first.\n");
        assert_eq!(seen["step"], "Listening to your audio note 2");
        assert!(seen.get("log").is_none());
        assert!(t.update().is_empty());
        for l in [
            json!({"type":"item.completed","item":{"id":"item_1","type":"mcp_tool_call","server":"philoop_1","tool":"audio_note","arguments":{"number":2},"result":{"content":[{"type":"audio","data":"AAAA"}]},"error":null,"status":"completed"}}),
            json!({"type":"item.started","item":{"id":"item_2","type":"command_execution","command":"philoop-agent","aggregated_output":"","exit_code":null,"status":"in_progress"}}),
            json!({"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"philoop-agent","aggregated_output":"{\"error\":\"Changed take\"}\n","exit_code":1,"status":"failed"}}),
            json!({"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"The chorus is **wider**."}}),
            json!({"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":2}}),
        ] {
            decode(&mut t, &l.to_string());
        }
        decode(&mut t, "Reading prompt from stdin...");
        let seen = t.update();
        assert_eq!(
            seen["reply"],
            "I'll hear the chorus first.\n\nThe chorus is **wider**."
        );
        assert_eq!(seen["step"], "");
        assert_eq!(
            seen["log"],
            "philoop_1 audio_note: completed\n$ philoop-agent\n{\"error\":\"Changed take\"}\nExit code 1\nReading prompt from stdin...\n"
        );
    }

    #[test]
    fn antigravity_chunks_join_and_tool_steps_separate_paragraphs() {
        let decode = adapter::find("agy").unwrap().decode;
        let mut t = read(
            decode,
            &[
                json!({"event":"init","conversation_id":"c","init":{"model":"gemini-helium-high"}}),
                json!({"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}),
                json!({"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"I'll listen "}}),
                json!({"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"first."}}),
                json!({"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"mcp_philoop_1_listen","tool_info":{"name":"mcp_philoop_1_listen","parameters":{}}}}),
            ],
        );
        assert_eq!(t.reply, "I'll listen first.");
        assert_eq!(t.update()["step"], "Listening to the song");
        for l in [
            json!({"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"mcp_philoop_1_listen","tool_info":{"name":"mcp_philoop_1_listen","error":{"type":"TOOL_ERROR","message":"Lease ended"}}}}),
            json!({"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/tmp/mcp/audio/audio-note-1.wav"}}}}),
        ] {
            decode(&mut t, &l.to_string());
        }
        assert_eq!(t.update()["step"], "Listening to your audio note");
        for l in [
            json!({"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/tmp/mcp/audio/audio-note-1.wav"}}}}),
            json!({"event":"step_update","step_update":{"step_index":4,"state":"ACTIVE","step_type":"agent_response","text_delta":"\nThe lease "}}),
            json!({"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","text_delta":"ended."}}),
            json!({"event":"result","result":{"status":"ERROR","error":"Run stopped"}}),
        ] {
            decode(&mut t, &l.to_string());
        }
        assert_eq!(t.reply, "I'll listen first.\n\nThe lease ended.");
        assert_eq!(
            t.log,
            "mcp_philoop_1_listen: error. Lease ended\nread_file: completed\nError: Run stopped\n"
        );
        assert!(t.step.is_empty());
    }

    #[test]
    fn plain_output_is_the_reply_and_lines_arrive_before_the_pipe_closes() {
        let mut t = Transcript::default();
        text(&mut t, "added 1 package");
        text(&mut t, "{\"type\":\"message\"}");
        assert_eq!(t.reply, "added 1 package\n{\"type\":\"message\"}\n");
        let mut seen = vec![];
        lines(&b"one\r\ntwo\n\nthree"[..], |l| seen.push(l.to_owned()));
        assert_eq!(seen, ["one", "two", "", "three"]);
        let mut long = "é".repeat(KEEP) + "a";
        keep(&mut long);
        assert!(long.len() == KEEP - 1 && long.starts_with('é'));
        assert_eq!(first("abcdef", 3), "abc…");
        assert_eq!(last("abcdef", 3), "…def");
        assert_eq!(last("abc", 3), "abc");
    }
}
