use super::*;
use std::borrow::Cow;
mod links;

const TURNS: usize = 24;
const CHARS: usize = 4000;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum Turn {
    Musician(Sent),
    Agent(Reply),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Sent {
    text: String,
    #[serde(skip)]
    notes: Vec<AudioNote>,
    seconds: Vec<f64>,
    context: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Reply {
    harness: String,
    #[serde(skip)]
    sent: Value,
    text: String,
    #[serde(skip)]
    log: String,
    #[serde(skip)]
    step: String,
    #[serde(skip)]
    approval: Option<Approval>,
    listening: Option<String>,
    outcome: Option<Outcome>,
    #[serde(skip)]
    started: bool,
    stopped: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Outcome {
    Answered,
    Interrupted,
    Exited(String),
    Failed(String),
}

fn tail(text: &str, chars: usize) -> String {
    let n = text.chars().count();
    if n <= chars {
        return text.to_owned();
    }
    format!("…{}", text.chars().skip(n - chars).collect::<String>())
}

impl Reply {
    fn summary(&self) -> Option<String> {
        match self.outcome.as_ref()? {
            Outcome::Answered => None,
            Outcome::Interrupted => Some("Interrupted before finishing.".into()),
            _ if self.stopped => Some("Stopped before finishing.".into()),
            Outcome::Exited(status) => Some(status.clone()),
            Outcome::Failed(error) => Some(error.clone()),
        }
    }

    fn has_details(&self) -> bool {
        self.sent["stdin"].is_string() || !self.log.is_empty()
    }

    fn details(&self) -> Vec<(&'static str, Cow<'_, str>)> {
        let sent = &self.sent;
        let listening = &sent["listening"];
        let mut keys = vec!["environment"];
        if let Some(files) = sent["configuration_files"].as_array() {
            keys.extend(
                files
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|&key| key != "environment"),
            );
        } else {
            keys.extend(["mcp_config", "settings"]);
        }
        let settings: Vec<String> = keys
            .into_iter()
            .filter_map(|key| listening.get(key))
            .filter(|v| !v.is_null())
            .map(ToString::to_string)
            .collect();
        let settings = (!settings.is_empty()).then(|| settings.join("\n").into());
        let log = Some(Cow::from(self.log.as_str())).filter(|l| !l.is_empty());
        [
            (
                "Agent configuration",
                sent["isolation"].as_str().map(Cow::from),
            ),
            (
                "Access",
                serde_json::from_value::<PermissionMode>(sent["permission_mode"].clone())
                    .ok()
                    .map(|mode| Cow::Borrowed(mode.label())),
            ),
            (
                "Program and arguments",
                sent.get("argv").map(|a| a.to_string().into()),
            ),
            ("Working folder", sent["cwd"].as_str().map(Cow::from)),
            ("Temporary listening configuration", settings),
            (
                "Standard input",
                sent["stdin"].as_str().map(|s| s.trim_end().into()),
            ),
            ("Activity", log),
        ]
        .into_iter()
        .filter_map(|(title, text)| Some((title, text?)))
        .collect()
    }
}

impl Session {
    pub(super) fn restore_turns(&mut self, mut turns: Vec<Turn>) -> anyhow::Result<()> {
        for pair in turns.chunks_mut(2) {
            let [Turn::Musician(sent), Turn::Agent(reply)] = pair else {
                anyhow::bail!("Expected a message and reply in the saved conversation");
            };
            anyhow::ensure!(
                !sent.text.trim().is_empty() || !sent.seconds.is_empty(),
                "Empty message in the saved conversation"
            );
            anyhow::ensure!(
                sent.seconds.len() <= philoop::note::MOST
                    && sent
                        .seconds
                        .iter()
                        .all(|s| (0.0..=philoop::note::SECONDS as f64).contains(s)),
                "Invalid audio note lengths in the saved conversation"
            );
            reply.text = links::readable(&reply.text);
            reply.outcome.get_or_insert(Outcome::Interrupted);
        }
        self.turns = turns;
        Ok(())
    }

    pub(crate) fn title(&self) -> String {
        let custom = self.name.trim();
        if !custom.is_empty() {
            return custom.to_owned();
        }
        let first = self.turns.iter().find_map(|turn| match turn {
            Turn::Musician(s) => Some(s),
            Turn::Agent(_) => None,
        });
        match first {
            Some(s) => s
                .text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("Audio note")
                .to_owned(),
            None => match &self.provider {
                Some(p) => format!("{} · {}", p.name, p.model_name),
                None => "Untitled session".into(),
            },
        }
    }

    pub(crate) fn mentions(&self, words: &str) -> bool {
        let words = words.to_lowercase();
        self.title().to_lowercase().contains(&words)
            || self.turns.iter().any(|turn| match turn {
                Turn::Musician(s) => s.text.to_lowercase().contains(&words),
                Turn::Agent(r) => r.text.to_lowercase().contains(&words),
            })
    }

    fn conversation(&self) -> Option<Value> {
        let earlier: Vec<Value> = self
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::Musician(s) => {
                    let mut m = json!({"from":"musician","text":tail(&s.text, CHARS)});
                    if !s.seconds.is_empty() {
                        m["audio_notes"] = json!(s.seconds);
                    }
                    Some(m)
                }
                Turn::Agent(r) => r.outcome.as_ref().map(|_| {
                    let mut m = json!({"from":"agent","text":tail(&r.text, CHARS)});
                    if let Some(status) = r.summary() {
                        m["status"] = json!(status);
                    }
                    m
                }),
            })
            .collect();
        let earlier = &earlier[earlier.len().saturating_sub(TURNS)..];
        (!earlier.is_empty()).then(|| json!(earlier))
    }

    pub(crate) fn post(&mut self, review: &Value) {
        self.keep_timing = None;
        let sent: Value =
            serde_json::from_str(review["stdin"].as_str().unwrap_or_default()).unwrap_or_default();
        let text = sent["request"].as_str().unwrap_or_default().to_owned();
        if self.request.trim() == text.trim() {
            self.request.clear();
        }
        let seconds: Vec<f64> = review["listening"]["audio_notes"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        let (mut notes, mut rest) = (vec![], vec![]);
        for n in std::mem::take(&mut self.notes) {
            if notes.len() < seconds.len() && !n.recording() && !n.note.samples.is_empty() {
                notes.push(n);
            } else {
                rest.push(n);
            }
        }
        self.notes = rest;
        self.turns.push(Turn::Musician(Sent {
            text,
            notes,
            seconds,
            context: self.context.take().unwrap_or_default(),
        }));
        self.turns.push(Turn::Agent(Reply {
            harness: format!(
                "{}   ·   {}",
                review["harness"].as_str().unwrap_or_default(),
                review["model"].as_str().unwrap_or_default()
            ),
            sent: review.clone(),
            text: String::new(),
            log: String::new(),
            step: String::new(),
            approval: None,
            listening: None,
            outcome: None,
            started: false,
            stopped: false,
        }));
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.turns.last(), Some(Turn::Agent(r)) if r.outcome.is_none())
    }

    fn current(&mut self) -> Option<&mut Reply> {
        match self.turns.last_mut() {
            Some(Turn::Agent(r)) if r.outcome.is_none() => Some(r),
            _ => None,
        }
    }

    pub(crate) fn finished(&mut self, end: Finished) {
        let Some(r) = self.current() else { return };
        r.approval = None;
        r.text = links::readable(end.reply.as_deref().unwrap_or_default().trim());
        r.log = end.log.unwrap_or_default().trim().to_owned();
        if end.listening.is_some() {
            r.listening = end.listening;
        }
        r.outcome = Some(match (end.error, end.success) {
            (Some(error), _) => Outcome::Failed(error),
            (None, Some(false)) => Outcome::Exited(end.status.unwrap_or_default()),
            _ => Outcome::Answered,
        });
        let unsent = !r.started && matches!(r.outcome, Some(Outcome::Failed(_)));
        if unsent && matches!(self.turns.last(), Some(Turn::Agent(r)) if !r.started) {
            self.turns.pop();
            if let Some(Turn::Musician(s)) = self.turns.pop() {
                if self.request.trim().is_empty() {
                    self.request = s.text;
                }
                self.notes.splice(0..0, s.notes);
            }
        }
    }

    pub fn started(&mut self) {
        if let Some(r) = self.current() {
            r.started = true;
        }
    }

    pub fn progress(&mut self, listening: String) {
        if let Some(r) = self.current() {
            r.listening = Some(listening);
        }
    }

    pub fn streamed(&mut self, reply: Option<String>, log: Option<String>, step: Option<String>) {
        let Some(r) = self.current() else {
            return;
        };
        if let Some(reply) = reply {
            r.text = links::readable(reply.trim());
        }
        if let Some(log) = log {
            r.log = log.trim().to_owned();
        }
        if let Some(step) = step {
            r.step = step;
        }
    }

    pub fn stopping(&mut self) {
        if let Some(r) = self.current() {
            r.stopped = true;
            r.approval = None;
        }
    }

    pub(crate) fn approval(&self) -> Option<&Approval> {
        match self.turns.last()? {
            Turn::Agent(r) => r.approval.as_ref(),
            Turn::Musician(_) => None,
        }
    }

    pub(super) fn request_approval(&mut self, approval: Approval) {
        if let Some(r) = self.current().filter(|r| !r.stopped) {
            r.approval = Some(approval);
        }
    }

    pub(super) fn answer_approval(&mut self, allow: bool) -> Option<Value> {
        let approval = self.current()?.approval.take()?;
        Some(
            json!({"op":"answer_harness","session":self.id,"approval_id":approval.id,"allow":allow}),
        )
    }
}

impl Agent {
    pub(super) fn conversation(&self) -> Option<Value> {
        self.shown().and_then(Session::conversation)
    }
}

#[derive(Default)]
pub struct Finished {
    pub reply: Option<String>,
    pub log: Option<String>,
    pub listening: Option<String>,
    pub status: Option<String>,
    pub success: Option<bool>,
    pub error: Option<String>,
}

fn chip(ui: &mut Ui, note: &AudioNote, played: Option<f32>) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(170., 28.), Sense::hover());
    let p = ui.painter();
    let playing = played.is_some();
    let clicked = tool(
        ui,
        pos2(r.left() + 14., r.center().y),
        if playing { ph::STOP } else { ph::PLAY },
        if playing {
            "Stop"
        } else {
            "Play the audio note"
        },
        playing,
    );
    let wave = Rect::from_min_max(
        pos2(r.left() + 32., r.top() + 5.),
        pos2(r.right() - 44., r.bottom() - 5.),
    );
    bars(p, wave, &note.bars(), false, played);
    p.label(
        pos2(r.right(), r.center().y),
        Align2::RIGHT_CENTER,
        &recorder::clock(note.note.seconds()),
        13.,
        WHITE,
    );
    clicked
}

impl Studio {
    pub(super) fn thread(&mut self, ui: &mut Ui, w: f32) {
        let Some(shown) = self.agent.shown() else {
            return;
        };
        let mut play = None;
        let playing = self.audio_note();
        for (i, turn) in shown.turns.iter().enumerate() {
            match turn {
                Turn::Musician(s) => {
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        Frame::NONE
                            .fill(blend(PANEL, ACCENT, 0.18))
                            .corner_radius(12)
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_max_width(w * 0.82);
                                if !s.text.is_empty() {
                                    ui.label(RichText::new(&s.text).color(WHITE));
                                }
                                for (j, n) in s.notes.iter().enumerate() {
                                    if let Some(name) = &n.name {
                                        ui.label(RichText::new(name).size(12.).color(QUIET));
                                    }
                                    let played =
                                        playing.filter(|(f, _)| *f == n.file).map(|(_, t)| {
                                            t.elapsed().as_secs_f32()
                                                / n.note.seconds().max(0.001) as f32
                                        });
                                    if chip(ui, n, played) {
                                        play = Some((i, j, played.is_some()));
                                    }
                                }
                                for seconds in s.seconds.iter().skip(s.notes.len()) {
                                    ui.label(format!(
                                        "{}   Audio note   {}",
                                        ph::MICROPHONE,
                                        recorder::clock(*seconds)
                                    ));
                                }
                            });
                        if !s.context.is_empty() {
                            ui.label(RichText::new(&s.context).size(12.).color(QUIET));
                        }
                    });
                }
                Turn::Agent(r) => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        if let Some(id) = brand::id_for_name(&r.harness) {
                            brand::widget(ui, 13., Some(id), false);
                        }
                        ui.label(RichText::new(&r.harness).size(12.).color(QUIET));
                    });
                    if !r.text.is_empty() {
                        markdown::show(ui, &r.text, ("reply", i));
                    } else if r.outcome.is_some() && r.summary().is_none() {
                        ui.label(
                            RichText::new("The harness finished without a reply.").color(QUIET),
                        );
                    }
                    if r.outcome.is_none() && r.approval.is_none() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(match (r.stopped, r.step.as_str()) {
                                (true, _) => "Stopping…".into(),
                                (false, "") => "Working…".into(),
                                (false, step) => format!("{step}…"),
                            });
                        });
                    }
                    if let Some(listening) = &r.listening {
                        ui.label(RichText::new(listening).size(12.).color(QUIET));
                    }
                    if let Some(summary) = r.summary() {
                        ui.label(RichText::new(summary).size(12.).color(ACCENT));
                    }
                    if r.has_details() {
                        CollapsingHeader::new(RichText::new("Details").size(12.).color(QUIET))
                            .id_salt(("reply-log", i))
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt(("reply-log-scroll", i))
                                    .max_height(240.)
                                    .show(ui, |ui| {
                                        for (title, text) in r.details() {
                                            ui.label(RichText::new(title).size(12.).strong());
                                            ui.label(RichText::new(text).monospace().size(11.));
                                        }
                                    });
                            });
                    }
                }
            }
            ui.add_space(10.);
        }
        if let Some((i, j, stop)) = play {
            if stop {
                self.stop();
            } else if let Some(Turn::Musician(s)) =
                self.agent.shown().and_then(|shown| shown.turns.get(i))
            {
                if let Some(n) = s.notes.get(j) {
                    let file = n.file.clone();
                    self.play_audio_note(file);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(text: &str, notes: &[f64]) -> Value {
        let mut r = json!({"harness":"Codex","model":"GPT-6.3 Astra",
            "stdin":json!({"request":text}).to_string(),"listening":{}});
        if !notes.is_empty() {
            r["listening"]["audio_notes"] = json!(notes);
        }
        r
    }

    fn recorded() -> AudioNote {
        let mut note = AudioNote::new().unwrap();
        note.note = philoop::note::Note {
            rate: 8000,
            samples: vec![9; 80],
        };
        std::fs::write(&note.file, note.note.wav().unwrap()).unwrap();
        note
    }

    fn files(notes: &[AudioNote]) -> Vec<PathBuf> {
        notes.iter().map(|n| n.file.clone()).collect()
    }

    #[test]
    fn details_show_the_harness_files_in_order_and_keep_older_reviews_readable() {
        let mut request = review("Ease the bass", &[]);
        request["listening"] = json!({
            "environment":{"env":1}, "mcp_config":{"mcp":2}, "settings":{"settings":3},
            "extra":{"extra":4}, "unused":{"unused":5}
        });
        let displayed = |request: &Value| {
            let mut agent = Session::new(1, String::new(), None);
            agent.post(request);
            agent
                .current()
                .unwrap()
                .details()
                .into_iter()
                .find(|(title, _)| *title == "Temporary listening configuration")
                .unwrap()
                .1
                .into_owned()
        };
        assert_eq!(
            displayed(&request),
            "{\"env\":1}\n{\"mcp\":2}\n{\"settings\":3}"
        );
        request["configuration_files"] = json!(["environment", "extra", "mcp_config"]);
        assert_eq!(
            displayed(&request),
            "{\"env\":1}\n{\"extra\":4}\n{\"mcp\":2}"
        );
        request["configuration_files"] = json!([]);
        assert_eq!(displayed(&request), "{\"env\":1}");
    }

    #[test]
    fn details_keep_the_reviewed_configuration_out_of_the_conversation() {
        let mut agent = Session::new(1, String::new(), None);
        let mut request = review("Ease the bass", &[]);
        request["isolation"] = json!("Isolated");
        request["permission_mode"] = json!("auto");
        agent.post(&request);
        request["permission_mode"] = json!("ask");
        let reply = agent.current().unwrap();
        assert!(reply.has_details());
        assert!(reply
            .details()
            .contains(&("Access", Cow::Borrowed("Approve for me"))));
        assert!(reply
            .details()
            .contains(&("Agent configuration", Cow::Borrowed("Isolated"))));
        assert_eq!(
            agent.conversation(),
            Some(json!([{"from":"musician","text":"Ease the bass"}]))
        );
    }

    #[test]
    fn approvals_apply_once_to_the_current_turn_and_are_never_saved_or_replayed() {
        let mut s = Session::new(17, String::new(), None);
        let prompt = || Approval {
            id: "nonce".into(),
            title: "Run command".into(),
            details: "exact arguments".into(),
        };
        s.post(&review("Check the lead", &[]));
        s.started();
        for allow in [true, false] {
            s.request_approval(prompt());
            s.streamed(Some("Listening".into()), None, None);
            assert_eq!(s.approval().unwrap().details, "exact arguments");
            assert!(!serde_json::to_string(&s.turns)
                .unwrap()
                .contains("exact arguments"));
            assert!(!s
                .conversation()
                .unwrap()
                .to_string()
                .contains("exact arguments"));
            assert_eq!(
                s.answer_approval(allow).unwrap(),
                json!({"op":"answer_harness","session":17,"approval_id":"nonce","allow":allow})
            );
            assert!(s.answer_approval(allow).is_none());
        }
        s.request_approval(prompt());
        s.stopping();
        s.request_approval(prompt());
        assert!(s.answer_approval(true).is_none());
        s.finished(Finished::default());
        s.post(&review("Check the kick", &[]));
        s.started();
        s.request_approval(prompt());
        s.finished(Finished::default());
        assert!(s.approval().is_none());
        assert!(s.answer_approval(true).is_none());
    }

    #[test]
    fn local_history_keeps_full_turns_and_note_lengths_without_launch_details() {
        let mut s = Session::new(1, String::new(), None);
        let request = format!("Keep the kick. {}", "a".repeat(CHARS));
        let answer = format!("Kept the kick. {}", "b".repeat(CHARS));
        s.notes.push(recorded());
        s.context = Some("Whole song".into());
        let mut checked = review(&request, &[0.01]);
        checked["listening"]["settings"] = json!({"secret":"private-config"});
        s.post(&checked);
        s.started();
        s.finished(Finished {
            reply: Some(answer.clone()),
            log: Some("private-log".into()),
            listening: Some("Heard one note.".into()),
            success: Some(true),
            ..Default::default()
        });
        let saved = serde_json::to_string(&s.turns).unwrap();
        assert!(!saved.contains("private-") && !saved.contains("stdin"));
        let mut restored = Session::new(2, String::new(), None);
        restored
            .restore_turns(serde_json::from_str(&saved).unwrap())
            .unwrap();
        let [Turn::Musician(sent), Turn::Agent(reply)] = restored.turns.as_slice() else {
            panic!("expected a message and reply");
        };
        assert_eq!(sent.text, request);
        assert_eq!(sent.context, "Whole song");
        assert!(sent.notes.is_empty());
        assert_eq!(sent.seconds, [0.01]);
        assert_eq!(reply.harness, "Codex   ·   GPT-6.3 Astra");
        assert_eq!(reply.text, answer);
        assert_eq!(reply.listening.as_deref(), Some("Heard one note."));
        assert!(!reply.has_details());
        assert_eq!(restored.conversation(), s.conversation());
    }

    #[test]
    fn temporary_agent_links_never_reach_the_archive_or_later_turns() {
        let original = "Try [Warm Keys](file:///tmp/run/keys.pact) and file:///tmp/run/pad.pact.";
        let expected = "Try Warm Keys and pad.pact.";
        let mut s = Session::new(1, String::new(), None);
        s.post(&review(original, &[]));
        s.started();
        s.streamed(Some(original.into()), None, None);
        let mut saved = serde_json::to_value(&s.turns).unwrap();
        assert_eq!(saved[1]["Agent"]["text"], expected);
        s.finished(Finished {
            reply: Some(original.into()),
            ..Default::default()
        });
        let conversation = s.conversation().unwrap();
        assert_eq!(conversation[0]["text"], original);
        assert_eq!(conversation[1]["text"], expected);
        saved[1]["Agent"]["text"] = json!(original);
        let mut old = Session::new(2, String::new(), None);
        old.restore_turns(serde_json::from_value(saved).unwrap())
            .unwrap();
        let earlier = old.conversation().unwrap();
        assert_eq!(earlier[0]["text"], original);
        assert_eq!(earlier[1]["text"], expected);
        assert_eq!(
            serde_json::to_value(&old.turns).unwrap()[1]["Agent"]["text"],
            expected
        );
    }

    #[test]
    fn restoring_a_partial_reply_keeps_its_text_and_ends_the_run() {
        let mut s = Session::new(1, String::new(), None);
        s.post(&review("Widen the chorus", &[]));
        s.started();
        s.streamed(
            Some("I heard the doubles.".into()),
            None,
            Some("Editing".into()),
        );
        let saved = serde_json::to_vec(&s.turns).unwrap();
        let mut restored = Session::new(2, String::new(), None);
        restored
            .restore_turns(serde_json::from_slice(&saved).unwrap())
            .unwrap();
        assert!(!restored.busy());
        let earlier = restored.conversation().unwrap();
        assert_eq!(earlier[1]["text"], "I heard the doubles.");
        assert_eq!(earlier[1]["status"], "Interrupted before finishing.");
    }

    #[test]
    fn malformed_turns_cannot_replace_a_conversation() {
        let mut s = Session::new(1, String::new(), None);
        s.post(&review("Keep the bass", &[]));
        s.finished(Finished::default());
        let earlier = s.conversation();
        let mut bad = Session::new(2, String::new(), None);
        bad.post(&review("Try this", &[-1.]));
        assert!(s.restore_turns(bad.turns).is_err());
        let mut broken = Session::new(3, String::new(), None);
        broken.post(&review("Try this", &[]));
        broken.turns.pop();
        assert!(s.restore_turns(broken.turns).is_err());
        assert_eq!(s.conversation(), earlier);
    }

    #[test]
    fn sending_clears_the_composer_and_the_next_message_carries_the_conversation() {
        let mut agent = Agent::new();
        agent.new_session();
        let s = agent.shown_mut().unwrap();
        s.request = "Make the bass rounder".into();
        s.notes = vec![recorded(), recorded()];
        let sent = files(&s.notes);
        s.context = Some("Whole song".into());
        agent
            .shown_mut()
            .unwrap()
            .post(&review("Make the bass rounder", &[0.01, 0.01]));
        let s = agent.shown().unwrap();
        assert!(s.request.is_empty() && s.notes.is_empty() && agent.busy());
        assert!(matches!(&s.turns[0], Turn::Musician(s)
            if files(&s.notes) == sent && s.context == "Whole song"));
        let first =
            json!({"from":"musician","text":"Make the bass rounder","audio_notes":[0.01,0.01]});
        assert_eq!(agent.conversation(), Some(json!([first])));
        agent.shown_mut().unwrap().started();
        agent
            .shown_mut()
            .unwrap()
            .progress("Returned 1 excerpts.".into());
        agent.shown_mut().unwrap().finished(Finished {
            reply: Some("I lowered the cutoff.\n".into()),
            log: Some("listen\n".into()),
            success: Some(true),
            ..Default::default()
        });
        assert!(!agent.busy());
        assert_eq!(
            agent.conversation(),
            Some(json!([first, {"from":"agent","text":"I lowered the cutoff."}]))
        );
        let s = agent.shown_mut().unwrap();
        s.request = "And brighter, please".into();
        s.notes = vec![recorded(), recorded()];
        let later = s.notes[1].file.clone();
        agent
            .shown_mut()
            .unwrap()
            .post(&review("And brighter", &[0.01]));
        let s = agent.shown().unwrap();
        assert_eq!(s.request, "And brighter, please");
        assert_eq!(files(&s.notes), [later]);
        assert_eq!(s.turns.len(), 4);
        agent.shown_mut().unwrap().finished(Finished {
            reply: Some("Done".into()),
            success: Some(true),
            ..Default::default()
        });
        let first_session = agent.shown().unwrap().id;
        agent.new_session();
        assert!(agent.shown().unwrap().turns.is_empty() && agent.conversation().is_none());
        assert_eq!(agent.sessions().len(), 2);
        assert_eq!(agent.sessions()[0].id, first_session);
        assert_eq!(agent.sessions()[0].title(), "Make the bass rounder");
        assert_eq!(agent.shown().unwrap().title(), "Untitled session");
    }

    #[test]
    fn a_reply_grows_while_the_harness_runs_and_joins_the_conversation_when_done() {
        let mut agent = Agent::new();
        agent.new_session();
        agent
            .shown_mut()
            .unwrap()
            .post(&review("Widen the chorus", &[]));
        agent.shown_mut().unwrap().started();
        let step = Some("Listening to the song".to_owned());
        agent
            .shown_mut()
            .unwrap()
            .streamed(Some("I'll listen first.\n".into()), None, step);
        agent
            .shown_mut()
            .unwrap()
            .streamed(None, Some("listen: success\n".into()), None);
        let Some(Turn::Agent(r)) = agent.shown().unwrap().turns.last() else {
            panic!("expected a reply")
        };
        assert_eq!(
            [&r.text, &r.log, &r.step],
            [
                "I'll listen first.",
                "listen: success",
                "Listening to the song"
            ]
        );
        assert_eq!(agent.conversation().unwrap().as_array().unwrap().len(), 1);
        agent.shown_mut().unwrap().finished(Finished {
            reply: Some("I'll listen first.\n\nIt is wider.".into()),
            success: Some(true),
            ..Default::default()
        });
        assert_eq!(
            agent.conversation().unwrap()[1]["text"],
            "I'll listen first.\n\nIt is wider."
        );
    }

    #[test]
    fn a_message_that_never_started_returns_to_the_composer() {
        let mut agent = Agent::new();
        agent.new_session();
        let s = agent.shown_mut().unwrap();
        s.request = "Try this".into();
        s.notes = vec![recorded(), recorded()];
        let sent = files(&s.notes);
        agent
            .shown_mut()
            .unwrap()
            .post(&review("Try this", &[0.01, 0.01]));
        agent.shown_mut().unwrap().notes.push(recorded());
        let newer = agent.shown().unwrap().notes[0].file.clone();
        agent.shown_mut().unwrap().finished(Finished {
            error: Some("Review the changed request".into()),
            ..Default::default()
        });
        let s = agent.shown().unwrap();
        assert_eq!(s.request, "Try this");
        assert_eq!(files(&s.notes), [sent[0].clone(), sent[1].clone(), newer]);
        assert!(s.turns.is_empty() && !agent.busy());
    }

    #[test]
    fn a_run_reports_to_the_session_that_sent_it() {
        let mut agent = Agent::new();
        assert!(agent.sessions().is_empty() && agent.shown().is_none());
        let drums = agent.new_session();
        agent.write("Rework the drums");
        agent.shown_mut().unwrap().sending = true;
        assert!(!agent.delete_session(drums));
        agent.shown_mut().unwrap().sending = false;
        agent
            .shown_mut()
            .unwrap()
            .post(&review("Rework the drums", &[]));
        let bass = agent.create_session("Bass mix".into(), None);
        assert_eq!(agent.shown().unwrap().title(), "Bass mix");
        agent.write("Round the bass");
        assert!(agent.busy());
        assert!(!agent.delete_session(drums));
        let hidden = agent.session_mut(drums).unwrap();
        hidden.started();
        hidden.streamed(Some("Listening first.".into()), None, None);
        hidden.finished(Finished {
            reply: Some("The kick is tighter.".into()),
            success: Some(true),
            ..Default::default()
        });
        assert!(!agent.busy());
        assert_eq!(agent.draft(), ("Round the bass", 0));
        assert_eq!(agent.shown().unwrap().id, bass);
        let drums_session = &agent.sessions()[0];
        assert_eq!(drums_session.title(), "Rework the drums");
        assert!(matches!(drums_session.turns.last(),
            Some(Turn::Agent(r)) if r.text == "The kick is tighter."));
        assert!(drums_session.mentions("KICK") && !agent.shown().unwrap().mentions("kick"));
        assert!(agent.delete_session(bass));
        assert_eq!(agent.shown().unwrap().id, drums);
        assert!(agent.delete_session(drums));
        assert!(agent.sessions().is_empty());
        assert!(agent.shown().is_none());
        agent.new_session();
        assert!(agent.switch().is_none());
        assert!(agent.sessions().is_empty());
        assert!(agent.shown().is_none());
        assert_eq!(agent.draft(), ("", 0));
    }

    #[test]
    fn stopping_one_of_two_runs_keeps_the_other_session_active() {
        let mut agent = Agent::new();
        let drums = agent.new_session();
        let first = agent.shown_mut().unwrap();
        first.post(&review("Rework the drums", &[]));
        first.started();
        let bass = agent.new_session();
        let second = agent.shown_mut().unwrap();
        second.post(&review("Round the bass", &[]));
        second.started();
        second.stopping();
        agent
            .session_mut(drums)
            .unwrap()
            .streamed(Some("Checking the kick".into()), None, None);
        assert!(!agent.delete_session(drums));
        assert!(!agent.delete_session(bass));
        agent.session_mut(bass).unwrap().finished(Finished {
            success: Some(false),
            ..Default::default()
        });
        assert_eq!(
            agent.conversation().unwrap()[1]["status"],
            "Stopped before finishing."
        );
        assert!(agent.busy());
        assert!(agent.delete_session(bass));
        let first = agent.session_mut(drums).unwrap();
        assert!(
            matches!(first.turns.last(), Some(Turn::Agent(r)) if r.text == "Checking the kick" && !r.stopped)
        );
        first.finished(Finished {
            success: Some(true),
            reply: Some("Kick sounds tighter.".into()),
            ..Default::default()
        });
        assert_eq!(
            agent.conversation().unwrap()[1]["text"],
            "Kick sounds tighter."
        );
        assert!(!agent.busy());
    }

    #[test]
    fn a_stopped_run_stays_with_its_reason_and_long_replies_keep_their_ending() {
        let mut agent = Agent::new();
        agent.new_session();
        agent
            .shown_mut()
            .unwrap()
            .post(&review("Rework the drums", &[]));
        agent.shown_mut().unwrap().started();
        agent.shown_mut().unwrap().stopping();
        agent.shown_mut().unwrap().finished(Finished {
            reply: Some(format!("{}the end", "x".repeat(CHARS))),
            success: Some(false),
            status: Some("Harness exited with exit code: 1".into()),
            ..Default::default()
        });
        let earlier = agent.conversation().unwrap();
        assert_eq!(earlier[1]["status"], "Stopped before finishing.");
        let text = earlier[1]["text"].as_str().unwrap();
        assert!(text.starts_with('…') && text.ends_with("the end"));
        assert_eq!(text.chars().count(), CHARS + 1);
    }
}
