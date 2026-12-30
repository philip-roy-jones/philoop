//! IPC for one floating PACT editor. The parent selects the target, validates
//! every message, and owns the lifetime of the editor process.
use anyhow::{Context, Result};
use philoop_engine::pact::spec::{AgentView, Manifest, WebEditor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
};

mod worker;
pub(crate) use worker::run;

const MAX_MESSAGE: usize = 64 * 1024;
pub(super) type Params = BTreeMap<String, f64>;

#[derive(Serialize, Deserialize)]
struct Launch {
    title: String,
    params: Params,
    editor: WebEditor,
    view: Option<AgentView>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Presentation {
    pub view: Option<AgentView>,
}

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Update {
    pub params: Params,
    pub telemetry: BTreeMap<String, Vec<f32>>,
    pub focus: bool,
    pub presentation: Option<Presentation>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Message {
    Ready,
    Invalid,
    CloseView,
    Automate { key: String },
    Cancel,
    Begin { key: String },
    Set { key: String, value: Value },
    End { key: String },
    Subscribe { key: String, enabled: bool },
    Tool { name: String, args: Value },
}

#[derive(Default)]
pub(super) struct Bridge {
    pub ready: bool,
    pub invalid: bool,
    pub close_view: bool,
    pub subscriptions: BTreeSet<String>,
    pub held: BTreeSet<String>,
    pub moved: bool,
    pub cancel: bool,
    pub automation: Option<String>,
    cancelled: BTreeSet<String>,
    pub preview: Params,
    pub changes: Params,
    pub tools: Vec<(String, Value)>,
}

impl Bridge {
    pub fn discard(&mut self) {
        self.cancelled.append(&mut self.held);
        self.preview.clear();
        self.changes.clear();
        self.tools.clear();
        self.close_view = false;
        self.moved = false;
        self.cancel = false;
        self.automation = None;
    }

    fn receive(&mut self, manifest: &Manifest, msg: Message) {
        let writable = |key: &str| manifest.param_by_key(key).filter(|p| !p.readonly);
        match msg {
            Message::Ready => self.ready = true,
            Message::Invalid => self.invalid = true,
            Message::CloseView => self.close_view = true,
            Message::Cancel if !self.held.is_empty() => self.cancel = true,
            Message::Automate { key } if writable(&key).is_some_and(|p| p.automatable) => {
                self.automation = Some(key);
            }
            Message::Begin { key } if writable(&key).is_some() => {
                self.cancelled.remove(&key);
                self.held.insert(key);
            }
            Message::Set { key, value } if !self.cancelled.contains(&key) => {
                if let (Some(p), Some(value)) = (writable(&key), value.as_f64()) {
                    if value.is_finite() && (p.min..=p.max).contains(&value) {
                        self.moved = true;
                        if self.held.contains(&key) {
                            self.preview.insert(key, value);
                        } else {
                            self.changes.insert(key, value);
                        }
                    }
                }
            }
            Message::End { key } => {
                self.cancelled.remove(&key);
                self.held.remove(&key);
                if let Some(value) = self.preview.remove(&key) {
                    self.changes.insert(key, value);
                }
            }
            Message::Subscribe { key, enabled }
                if manifest.telemetry.iter().any(|t| t.key == key) =>
            {
                if !enabled {
                    self.subscriptions.remove(&key);
                } else if self.subscriptions.len() < 32 {
                    self.subscriptions.insert(key);
                }
            }
            Message::Tool { name, args }
                if self.tools.len() < 8
                    && args.is_object()
                    && manifest.tools.iter().any(|t| t.name == name) =>
            {
                self.tools.push((name, args));
            }
            _ => {}
        }
    }
}

pub(super) struct Connection {
    pub bridge: Bridge,
    pub last: Params,
    pub pin: String,
    presentation: Option<Presentation>,
    updates: SyncSender<Update>,
    messages: Receiver<Message>,
}

impl Connection {
    pub fn open(
        pin: &str,
        title: String,
        editor: &WebEditor,
        params: Params,
        view: Option<AgentView>,
        ctx: eframe::egui::Context,
    ) -> Result<Self> {
        anyhow::ensure!(!cfg!(test), "Missing test WebView");
        let mut command = Command::new(std::env::current_exe()?);
        #[cfg(windows)]
        let profile = tempfile::tempdir()?;
        #[cfg(windows)]
        command.env("WEBVIEW2_USER_DATA_FOLDER", profile.path());
        let mut child = command
            .arg("--pact-editor")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Could not start the PACT editor")?;
        let mut input = child.stdin.take().context("Missing editor input")?;
        let output = child.stdout.take().context("Missing editor output")?;
        let (updates, recv) = mpsc::sync_channel::<Update>(2);
        let (send, messages) = mpsc::sync_channel(64);
        let launch = Launch {
            title,
            params: params.clone(),
            editor: editor.clone(),
            view,
        };
        thread::Builder::new()
            .name("pact-editor-send".into())
            .spawn(move || -> Result<()> {
                let mut input = std::io::BufWriter::new(&mut input);
                serde_json::to_writer(&mut input, &launch)?;
                drop(launch);
                input.write_all(b"\n")?;
                input.flush()?;
                for update in recv {
                    serde_json::to_writer(&mut input, &update)?;
                    input.write_all(b"\n")?;
                    input.flush()?;
                }
                Ok(())
            })?;
        thread::Builder::new()
            .name("pact-editor-receive".into())
            .spawn(move || {
                let mut reader = BufReader::new(output);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    let mut bounded = reader.by_ref().take(MAX_MESSAGE as u64 + 1);
                    if bounded.read_until(b'\n', &mut line).is_err() || !line.ends_with(b"\n") {
                        break;
                    }
                    if let Ok(msg) = serde_json::from_slice(&line) {
                        if send.send(msg).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
                drop(send);
                ctx.request_repaint();
                let _ = child.wait();
                #[cfg(windows)]
                drop(profile);
            })?;
        Ok(Self {
            bridge: Bridge::default(),
            last: params,
            pin: pin.to_owned(),
            presentation: None,
            updates,
            messages,
        })
    }

    pub fn drain(&mut self, manifest: &Manifest) -> bool {
        for _ in 0..64 {
            match self.messages.try_recv() {
                Ok(msg) => self.bridge.receive(manifest, msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        true
    }

    pub fn focus(&self) {
        let _ = self.updates.try_send(Update {
            focus: true,
            ..Update::default()
        });
    }

    pub fn present(&mut self, view: Option<AgentView>) {
        self.presentation = Some(Presentation { view });
    }

    /// Return false when a reliable update needs to be retried next frame.
    pub fn update(&mut self, params: Params, telemetry: BTreeMap<String, Vec<f32>>) -> bool {
        if self.bridge.ready
            && (params != self.last || !telemetry.is_empty() || self.presentation.is_some())
        {
            let changed = params
                .iter()
                .filter(|(k, v)| self.last.get(*k) != Some(*v))
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            let update = Update {
                params: changed,
                telemetry,
                focus: self.presentation.as_ref().is_some_and(|p| p.view.is_some()),
                presentation: self.presentation.take(),
            };
            if let Err(mpsc::TrySendError::Full(update)) = self.updates.try_send(update) {
                self.presentation = update.presentation;
                return self.presentation.is_none() && params == self.last;
            }
            self.last = params;
        }
        true
    }
}

#[cfg(test)]
mod tests;
