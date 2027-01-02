use super::*;
use philoop_music::playlist::{commit_slots_edits, resolve_slots, Kind};
use std::collections::BTreeSet;
use std::path::Path;
mod recovery;
mod saves;

pub(crate) enum Edit<'a> {
    AddTrack(Kind),
    Disconnect(&'a BTreeSet<(String, String)>),
    MidiCableLevel {
        source: &'a str,
        to: &'a str,
        gain: f64,
    },
    LoadSample {
        track: &'a str,
        file: &'a Path,
    },
    Import {
        path: &'a Path,
        start: u64,
        track: Option<&'a str>,
        row: Option<u16>,
    },
    EffectSwitches {
        track: &'a str,
        enabled: &'a [bool],
    },
    CloneTrack(&'a str),
    DeleteTrack(&'a str),
    Marker {
        name: &'a str,
        tick: u64,
    },
    Tempo(u64),
    Control(editor::Control<'a>),
    Command(Value),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditKind {
    Planned,
    Control,
    File,
    History,
}

pub(crate) struct PendingEdit {
    kind: EditKind,
    command: Value,
    id: String,
    delivery: Option<Value>,
    projection: Option<Vec<Value>>,
    before: Option<Vec<Value>>,
    reverse: Option<Value>,
}

impl PendingEdit {
    fn new(command: Value) -> anyhow::Result<Self> {
        let kind = match command["op"].as_str().unwrap_or_default() {
            "undo" | "redo" => EditKind::History,
            op if op == "import" || philoop::FILED.contains(&op) => EditKind::File,
            op if philoop::PLANNED.contains(&op) => EditKind::Planned,
            op => anyhow::bail!("Unknown Playlist edit {op}"),
        };
        for field in [
            "direct",
            "token",
            "gesture",
            "preview",
            "operation_id",
            "verify_delivery",
            "preview_origin",
        ] {
            anyhow::ensure!(
                command.get(field).is_none(),
                "The Playlist editor manages {field}"
            );
        }
        Ok(Self {
            kind,
            command,
            id: uuid::Uuid::now_v7().to_string(),
            delivery: None,
            projection: None,
            before: None,
            reverse: None,
        })
    }

    pub(crate) fn request(&self, token: &str) -> Value {
        let mut request = self.delivery.as_ref().unwrap_or(&self.command).clone();
        request["token"] = json!(token);
        request["direct"] = json!(true);
        request["operation_id"] = json!(self.id);
        request
    }

    fn previewable(&self) -> bool {
        self.reverse.is_some()
            || self.kind == EditKind::Control
            || philoop::ArrangementEdit::can_preview(&self.command)
    }
}

impl From<Value> for Edit<'_> {
    fn from(cmd: Value) -> Self {
        Self::Command(cmd)
    }
}

impl Edit<'_> {
    fn prepare(self, pages: &authoring_bridge::Pages) -> anyhow::Result<PendingEdit> {
        let cmd = match self {
            Self::AddTrack(kind) => json!({"op":"add_track","kind":kind}),
            Self::MidiCableLevel { source, to, gain } => {
                json!({"op":"connect","track":source,"to":to,"gain":gain})
            }
            Self::Disconnect(cables) => {
                let ops: Vec<_> = cables
                    .iter()
                    .map(
                        |(source, to)| json!({"op":"connect","track":source,"to":to,"remove":true}),
                    )
                    .collect();
                if let [one] = ops.as_slice() {
                    one.clone()
                } else {
                    editor::combine(pages, &ops)?
                        .ok_or_else(|| anyhow::anyhow!("No cables to disconnect"))?
                }
            }
            Self::LoadSample { track, file } => {
                json!({"op":"load_sample","track":track,"file":file})
            }
            Self::Import {
                path,
                start,
                track,
                row,
            } => {
                let mut cmd = json!({"op":"import","path":path,"start":start});
                if let Some(row) = row {
                    cmd["row"] = json!(row);
                }
                if let Some(track) = track {
                    cmd["track"] = json!(track);
                }
                cmd
            }
            Self::EffectSwitches { track, enabled } => {
                let list = &pages.playlist;
                let mut slots = resolve_slots(&pages.score, &list.bypassed, &list.fx, track);
                for (slot, &on) in slots.iter_mut().zip(enabled) {
                    if let Some((_, active, _)) = slot {
                        *active = on;
                    }
                }
                let edits = commit_slots_edits(track, &slots, &list.bypassed, &list.fx);
                json!({"op":"arrange","edits":edits})
            }
            Self::CloneTrack(track) => json!({"op":"clone_track","track":track}),
            Self::DeleteTrack(track) => json!({"op":"delete_track","track":track}),
            Self::Marker { name, tick } => {
                json!({"op":"arrange","edits":[{"path":["playlist","markers",name],"value":tick}]})
            }
            Self::Tempo(milli) => json!({"op":"tempo","bpm":philoop::tempo_value(milli)}),
            Self::Control(control) => {
                return Ok(PendingEdit {
                    kind: EditKind::Control,
                    command: control.edit(),
                    id: uuid::Uuid::now_v7().to_string(),
                    delivery: None,
                    projection: None,
                    before: None,
                    reverse: None,
                });
            }
            Self::Command(cmd) => {
                editor::Control::reject_raw(&cmd)?;
                cmd
            }
        };
        PendingEdit::new(cmd)
    }
}

#[derive(Default)]
pub struct Editor {
    pub(crate) saves: saves::Saves,
    pub(crate) failed: String,
    pub(crate) needs_refresh: bool,
    undo: Vec<String>,
    redo: Vec<String>,
    inverses: std::collections::BTreeMap<String, Vec<Value>>,
    gesture_epoch: u64,
    pressed: Option<u64>,
    #[cfg(test)]
    pub probes: std::collections::HashMap<String, Pos2>,
}

impl Editor {
    pub(super) fn cancel_drag(&mut self) {
        self.gesture_epoch = self.gesture_epoch.wrapping_add(1);
    }
    pub(crate) fn track_press(&mut self, ctx: &Context) {
        ctx.input(|i| {
            if i.pointer.any_pressed() {
                self.pressed = Some(self.gesture_epoch);
            } else if !i.pointer.any_down() && !i.pointer.any_released() {
                self.pressed = None;
            }
        });
    }
    pub fn restore_history(
        &mut self,
        undo: Vec<String>,
        redo: Vec<String>,
        inverses: std::collections::BTreeMap<String, Vec<Value>>,
    ) {
        self.inverses = inverses;
        self.undo = undo;
        self.redo = redo;
    }
    pub fn history(&self, undo: bool) -> Option<String> {
        if undo {
            self.undo.last()
        } else {
            self.redo.last()
        }
        .cloned()
    }
    pub fn record(&mut self, v: &Value) {
        if v["reversible"] != true || v["base"] == v["token"] {
            return;
        }
        let Some(token) = v["token"].as_str() else {
            return;
        };
        if let Some(inverse) = v["inverse"].as_array() {
            self.inverses.insert(token.to_owned(), inverse.clone());
        }
        if let Some(target) = v["target"].as_str() {
            self.inverses.remove(target);
        } else {
            for token in &self.redo {
                self.inverses.remove(token);
            }
        }
        philoop_music::advance_history(
            &mut self.undo,
            &mut self.redo,
            token.into(),
            v["target"].as_str(),
        );
    }
    pub(crate) fn probe(&mut self, _key: &str, _pos: Pos2) {
        #[cfg(test)]
        self.probes.insert(_key.into(), _pos);
    }
}
