use super::*;
use std::sync::mpsc::{sync_channel, SyncSender};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    Ask,
    AcceptEdits,
    Auto,
    #[default]
    FullAccess,
}

impl PermissionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask for approval",
            Self::AcceptEdits => "Accept edits",
            Self::Auto => "Approve for me",
            Self::FullAccess => "Full access",
        }
    }
}

pub fn permission_modes(provider_id: &str) -> &'static [PermissionMode] {
    adapter::find(provider_id).map_or(&[], |a| a.modes)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Approval {
    pub id: String,
    pub title: String,
    pub details: String,
}

pub(super) trait Protocol: Send {
    fn start(&mut self) -> Value;
    fn receive(&mut self, event: &Value, t: &mut Transcript) -> Result<Action>;
}

pub(super) enum Action {
    Continue,
    Send(Value),
    SendMany(Vec<Value>),
    Ask {
        title: String,
        details: String,
        allow: Value,
        deny: Value,
    },
    Finish,
}

struct Pending {
    prompt: Approval,
    shown: bool,
    allow: Value,
    deny: Value,
}

#[derive(Default)]
pub(super) struct Dialogue {
    writer: Option<SyncSender<Value>>,
    pending: VecDeque<Pending>,
    finished: Option<(Instant, Result<(), String>)>,
}

impl Dialogue {
    pub fn prompt(&mut self) -> Option<&Approval> {
        let front = self.pending.front_mut()?;
        (!std::mem::replace(&mut front.shown, true)).then_some(&front.prompt)
    }

    pub fn answer(&mut self, id: &str, allow: bool) -> Result<()> {
        ensure!(
            self.pending
                .front()
                .is_some_and(|p| p.shown && p.prompt.id == id),
            "This approval is no longer pending"
        );
        let p = self.pending.pop_front().unwrap();
        self.send(if allow { p.allow } else { p.deny })
    }

    fn send(&mut self, message: Value) -> Result<()> {
        if self
            .writer
            .as_ref()
            .context("Agent has stopped")?
            .try_send(message)
            .is_err()
        {
            self.end(Err("Agent cannot receive messages".into()));
            bail!("Agent cannot receive messages");
        }
        Ok(())
    }

    fn handle(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Continue => {}
            Action::Send(value) => self.send(value)?,
            Action::SendMany(messages) => {
                for value in messages {
                    self.send(value)?;
                }
            }
            Action::Ask {
                title,
                details,
                allow,
                deny,
            } => {
                ensure!(
                    self.pending.len() < 32,
                    "Too many simultaneous approval requests"
                );
                ensure!(
                    title.len() + details.len() <= 256 * 1024,
                    "Approval request too large to review"
                );
                self.pending.push_back(Pending {
                    prompt: Approval {
                        id: nonce(),
                        title,
                        details,
                    },
                    shown: false,
                    allow,
                    deny,
                });
            }
            Action::Finish => self.end(Ok(())),
        }
        Ok(())
    }

    fn end(&mut self, result: Result<(), String>) {
        self.writer.take();
        self.pending.clear();
        self.finished.get_or_insert((Instant::now(), result));
    }

    pub fn needs_stop(&self) -> bool {
        self.finished
            .as_ref()
            .is_some_and(|(end, _)| end.elapsed() > Duration::from_millis(500))
    }

    pub fn outcome(&self) -> Option<(bool, String)> {
        match &self.finished {
            Some((_, Ok(()))) => Some((true, "Agent finished".into())),
            Some((_, Err(message))) => Some((false, message.clone())),
            None if self.writer.is_some() => {
                Some((false, "Agent disconnected before finishing".into()))
            }
            None => None,
        }
    }
}

pub(super) fn connect(
    mut protocol: Box<dyn Protocol>,
    input: impl Write + Send + 'static,
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
) -> (Arc<Mutex<Transcript>>, thread::JoinHandle<()>) {
    let (writer, messages) = sync_channel(64);
    let mut transcript = Transcript::default();
    transcript.dialogue.writer = Some(writer);
    let shared = Arc::new(Mutex::new(transcript));
    let (out, err, sink) = (shared.clone(), shared.clone(), shared.clone());
    thread::spawn(move || {
        let mut input = std::io::BufWriter::new(input);
        for value in messages {
            if let Err(e) = writeln!(input, "{value}").and_then(|_| input.flush()) {
                let mut t = sink.lock().unwrap();
                t.dialogue
                    .end(Err(format!("Could not write to the agent. {e}")));
                break;
            }
        }
    });
    let readers = thread::spawn(move || {
        let log =
            thread::spawn(move || transcript::lines(stderr, |l| err.lock().unwrap().logged(l)));
        let _ = out.lock().unwrap().dialogue.send(protocol.start());
        transcript::lines(stdout, |line| {
            let mut t = out.lock().unwrap();
            if t.dialogue.finished.is_some() || line.trim().is_empty() {
                return;
            }
            let result = serde_json::from_str(line)
                .context("Invalid agent protocol response")
                .and_then(|event| protocol.receive(&event, &mut t))
                .and_then(|action| t.dialogue.handle(action));
            if let Err(e) = result {
                let message = format!("{e:#}");
                t.logged(&message);
                t.dialogue.end(Err(transcript::first(&message, 400)));
            }
        });
        out.lock()
            .unwrap()
            .dialogue
            .end(Err("Agent disconnected before finishing".into()));
        let _ = log.join();
    });
    (shared, readers)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Unavailable;
    impl Protocol for Unavailable {
        fn start(&mut self) -> Value {
            json!({"id":1})
        }

        fn receive(&mut self, _: &Value, _: &mut Transcript) -> Result<Action> {
            bail!("Mode unavailable")
        }
    }

    #[test]
    fn startup_errors_reach_the_chat_and_cannot_be_replaced_by_a_clean_exit() {
        for (response, reason) in [
            ("{}", "Mode unavailable"),
            ("", "Agent disconnected before finishing"),
        ] {
            let (transcript, readers) = connect(
                Box::new(Unavailable),
                std::io::sink(),
                response.as_bytes(),
                std::io::empty(),
            );
            readers.join().unwrap();
            let mut t = transcript.lock().unwrap();
            assert_eq!(t.dialogue.outcome(), Some((false, reason.into())));
            assert!(t.dialogue.prompt().is_none());
        }
    }
}
