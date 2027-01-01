use super::*;
use crate::controls::{Knob, Toggle};
use philoop::{ConnectionView, MidiClip, TrackView};
use philoop_music::parameter::Strip;
use philoop_music::playlist::{Kind, Routes};
use std::collections::BTreeMap;

mod cable;
mod controls;
mod scene;

const MASTER: &str = "backing";
const INSERT: &str = "Insert";
const METER: Color32 = rgb(0x6acdc0);
const CABLE: Color32 = rgb(0xfda06d);
const NODE: Vec2 = vec2(185., 68.);
const MIDI: Vec2 = vec2(185., 38.);

#[derive(Default)]
pub(super) struct State {
    song: PathBuf,
    camera: Option<Camera>,
    drag: Option<Drag>,
    clicked: Option<(String, f64)>,
    request: Option<String>,
    selection: Selection,
    reveal: Option<(String, String)>,
    highlight: Option<String>,
    warning: Option<(String, f64)>,
}

#[derive(Default)]
enum Selection {
    #[default]
    Follow,
    Midi(String),
    Empty,
}

impl State {
    pub(super) fn follow_focus(&mut self) {
        self.selection = Selection::Follow;
    }
}

#[derive(Clone, Copy)]
struct Camera {
    offset: Vec2,
    scale: f32,
}

impl Camera {
    fn project(self, center: Pos2, world: Pos2) -> Pos2 {
        center + self.offset + world.to_vec2() * self.scale
    }

    fn zoom(&mut self, anchor: Vec2, factor: f32) {
        let scale = (self.scale * factor).clamp(0.08, 2.);
        self.offset = anchor - (anchor - self.offset) * (scale / self.scale);
        self.scale = scale;
    }
}

enum Drag {
    Pan,
    Move {
        id: String,
        grab: Vec2,
        at: Pos2,
    },
    Wire {
        id: String,
        from: Option<String>,
    },
    Erase {
        last: Pos2,
        hit: BTreeSet<(String, String)>,
    },
}

fn track<'a>(d: &'a Pages, id: &str) -> Option<&'a TrackView> {
    d.view.routing_tracks().find(|t| t.id == id)
}

fn clip<'a>(d: &'a Pages, id: &str) -> Option<&'a MidiClip> {
    let pattern = id.strip_prefix("midi/")?;
    d.view.midi_clips().find(|c| c.pattern == pattern)
}

fn node_size(id: &str) -> Vec2 {
    if id.starts_with("midi/") {
        MIDI
    } else {
        NODE
    }
}

fn node_position(d: &Pages, id: &str) -> Option<[f32; 2]> {
    if let Some(pattern) = id.strip_prefix("midi/") {
        d.playlist.patterns.get(pattern)?.graph_position
    } else {
        d.playlist.graph_positions.get(id).copied()
    }
}

fn reason(routes: &Routes, t: &TrackView, to: &str) -> Option<&'static str> {
    if routes.would_loop(&t.id, to) {
        Some("That connection would create a feedback loop")
    } else if t.outputs.iter().any(|connection| connection.bus == to) {
        Some("Already connected to this destination")
    } else {
        None
    }
}

impl Studio {
    pub(in crate::editor) fn show_route(&mut self, id: &str) {
        self.editor.routing.request = Some(id.into());
        self.open_window(Win::Routing);
    }

    fn clip_bar(&self, midi: &MidiClip) -> u64 {
        self.song
            .as_ref()
            .map_or(1, |s| 1 + midi.tick / s.meter.bar())
    }

    fn node_name(&self, d: &Pages, t: &TrackView) -> String {
        if let Some(midi) = clip(d, &t.id) {
            if d.playlist.placements.contains_key(&midi.id) {
                format!("{} · Bar {}", t.name, self.clip_bar(midi))
            } else {
                format!("{} · Unplaced", t.name)
            }
        } else {
            t.name.clone()
        }
    }

    fn select_node(&mut self, id: &str) {
        if id.starts_with("midi/") {
            self.editor.routing.selection = Selection::Midi(id.into());
        } else {
            self.select_track(id);
        }
    }

    fn selected_node(&self) -> Option<&str> {
        match &self.editor.routing.selection {
            Selection::Follow => Some(&self.editor.track),
            Selection::Midi(id) => Some(id),
            Selection::Empty => None,
        }
    }

    fn route(&mut self, d: &Pages, id: &str, from: Option<&str>, to: &str) {
        let Some(t) = track(d, id) else { return };
        if Some(to) == from {
            return;
        }
        if to != MASTER && !track(d, to).is_some_and(|t| t.kind == Kind::Bus) {
            self.routing_warning("Connect to an insert or Master");
            return;
        }
        if let Some(why) = reason(&Routes::read(&d.score), t, to) {
            self.routing_warning(why);
            return;
        }
        let mut edit = json!({"op":"connect","track":id,"to":to});
        if let Some(from) = from {
            edit["from"] = json!(from);
        }
        if self.edit(edit) {
            self.editor.routing.warning = None;
        }
    }

    fn disconnect_cables(&mut self, cables: &BTreeSet<(String, String)>) {
        if !cables.is_empty() && self.edit(Edit::Disconnect(cables)) {
            self.editor.routing.warning = None;
            self.editor.routing.reveal = None;
        }
    }

    pub(crate) fn routing_warning(&mut self, message: &str) {
        self.editor.routing.warning = Some((message.to_owned(), self.ctx.input(|i| i.time) + 3.));
        self.ctx
            .request_repaint_after(std::time::Duration::from_secs(3));
    }

    pub(super) fn add_insert(&mut self, d: &Pages) {
        if self.editor.mixer.pending_insert.is_some() {
            return;
        }
        let id = d.playlist.track_id(&d.score, INSERT);
        if self.edit(json!({"op":"add_track","kind":"bus","name":INSERT,"id":id})) {
            self.editor.mixer.pending_insert = Some(id);
            self.editor.routing.camera = None;
        }
    }

    fn auto_layout(&mut self, d: &Pages) {
        let ops: Vec<_> = d
            .view
            .routing_tracks()
            .map(|t| t.id.as_str())
            .chain([MASTER])
            .filter(|id| node_position(d, id).is_some())
            .map(|id| json!({"op":"graph_position","track":id}))
            .collect();
        if !ops.is_empty() {
            match combine(d, &ops) {
                Ok(Some(cmd)) => {
                    self.edit(cmd);
                }
                Err(e) => self.routing_warning(&e.to_string()),
                _ => {}
            }
        }
        self.editor.routing.camera = None;
    }

    pub(super) fn routing_window(&mut self, ui: &mut Ui, bar: &mut TitleBar, s: &Song, d: &Pages) {
        let request = self.editor.routing.request.take();
        if s.workspace != self.editor.routing.song {
            self.editor.routing = State {
                song: s.workspace.clone(),
                ..Default::default()
            };
        }
        if let Some(id) = request.filter(|id| id == MASTER || track(d, id).is_some()) {
            self.select_node(&id);
            self.editor.routing.camera = None;
        }
        if matches!(&self.editor.routing.selection, Selection::Midi(id) if track(d, id).is_none()) {
            self.editor.routing.follow_focus();
        }
        if matches!(self.editor.routing.selection, Selection::Follow) {
            if let Focus::Clip(id) | Focus::Notes { clip: id, .. } = &self.editor.focus {
                if let Some(midi) = d.view.midi_clip(id) {
                    self.select_node(&format!("midi/{}", midi.pattern));
                }
            }
        }
        bar.title("Routing");
        if bar.minimized() {
            self.editor.routing.drag = None;
            return;
        }
        let add = bar.tool(ph::PLUS, "Add empty insert", false);
        self.pages.probe("routing-add", add.rect.center());
        if add.clicked() {
            self.add_insert(d);
        }
        let fit = bar.tool(ph::CORNERS_OUT, "Fit all nodes", false);
        self.pages.probe("routing-fit", fit.rect.center());
        if fit.clicked() {
            self.editor.routing.camera = None;
        }
        let arrange = bar.tool(ph::TREE_STRUCTURE, "Arrange nodes automatically", false);
        self.pages.probe("routing-arrange", arrange.rect.center());
        if arrange.clicked() {
            self.auto_layout(d);
        }

        let r = ui.max_rect();
        let (graph, inspector) =
            r.split_left_right_at_x(r.right() - (r.width() * 0.26).clamp(205., 246.));
        let (canvas, status) = graph.split_top_bottom_at_y(graph.bottom() - 28.);
        self.pages.probe("routing-canvas", canvas.center());
        self.editor.routing.highlight = None;
        self.route_inspector(ui, d, inspector);
        let scale = self.route_canvas(ui, d, canvas);
        let p = ui.painter();
        p.block(status, 0, HEADER);
        p.rule(status.left_top(), status.right_top(), LINE);
        let now = self.ctx.input(|i| i.time);
        let warning = self
            .editor
            .routing
            .warning
            .as_ref()
            .filter(|(_, until)| *until > now);
        let (message, ink) = if let Some((text, _)) = warning {
            (text.as_str(), CABLE)
        } else if matches!(self.editor.routing.drag, Some(Drag::Wire { .. })) {
            ("Release on a destination to connect. Esc cancels.", WHITE)
        } else if matches!(self.editor.routing.drag, Some(Drag::Erase { .. })) {
            (
                "Sweep across cables and release to disconnect. Esc cancels.",
                WHITE,
            )
        } else {
            (
                "Drag + to connect  ·  Drag cable to move  ·  Right-drag to disconnect  ·  Drag canvas to pan  ·  Scroll to zoom",
                QUIET,
            )
        };
        elide(
            p,
            status.left_center() + vec2(10., 0.),
            message,
            11.5,
            status.width() - 62.,
            ink,
        );
        let percent = scale * 100.;
        p.label(
            status.right_center() - vec2(10., 0.),
            Align2::RIGHT_CENTER,
            &format!("{percent:.0}%"),
            11.,
            QUIET,
        );
    }
}
