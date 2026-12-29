use super::*;
use eframe::egui::Event;
use philoop_engine::pact::spec::ParamCurve;

use philoop_music::{
    automation::{Lane, Mode},
    parameter::{Display, Parameter as ControlTarget},
};

const LANE_HEIGHT: f32 = 80.;

#[derive(Clone, Debug)]
pub(super) struct Row {
    pub(super) top: f32,
    pub(super) bottom: f32,
}

struct Target<'a> {
    track: &'a str,
    parameter: &'a str,
    control: &'a ControlTarget,
}

impl Target<'_> {
    fn neutral(&self) -> f64 {
        self.control.spec.default
    }

    fn label(&self, value: f64) -> String {
        match self.control.display {
            Display::Percent => format!("{:.0}%", value * 100.),
            Display::Standard => self.control.spec.format_default(value),
            Display::Pan => controls::pan_text(value),
            Display::Gain => db(value as f32),
        }
    }

    fn y(&self, area: Rect, value: f64) -> f32 {
        let ratio = self.control.spec.normalize(value);
        area.bottom() - ratio as f32 * area.height()
    }

    fn value(&self, area: Rect, y: f32, free: bool) -> f64 {
        let neutral = self.neutral();
        if !free && (y - self.y(area, neutral)).abs() <= 2. {
            return neutral;
        }
        let ratio = f64::from(((area.bottom() - y) / area.height()).clamp(0., 1.));
        self.control.spec.denormalize(ratio)
    }

    fn save(&self, app: &mut Studio, lane: &Lane) {
        let mut cmd = json!({"op":"automation","track":self.track,"parameter":self.parameter});
        if lane.points.is_empty() {
            cmd["remove"] = json!(true);
        } else {
            cmd["lane"] = json!(lane);
        }
        app.edit(cmd);
    }
}

enum DragKind {
    Point(Option<usize>),
    Bend(usize),
    Segment(usize),
    Paint(Lane, Option<(u64, f64)>),
}

struct PointDrag {
    press: Pos2,
    kind: DragKind,
    before: Lane,
}

#[derive(Clone, Copy, PartialEq)]
enum Shortcut {
    Copy,
    Cut,
    Paste,
    Delete,
    Clear,
    ToggleMode,
    Bypass,
}

#[derive(Default)]
struct TrackLanes {
    order: Vec<String>,
    drafts: BTreeSet<String>,
    targets: BTreeMap<String, std::sync::Arc<ControlTarget>>,
    folded: bool,
}

impl TrackLanes {
    fn open(&mut self, parameter: &str) {
        if !self.order.iter().any(|p| p == parameter) {
            self.order.push(parameter.into());
            self.drafts.insert(parameter.into());
        }
        self.folded = false;
    }

    fn sync(&mut self, saved: Option<&BTreeMap<String, Lane>>) {
        self.targets.clear();
        let stored = |key: &String| saved.is_some_and(|m| m.contains_key(key));
        self.drafts.retain(|key| !stored(key));
        self.order
            .retain(|key| stored(key) || self.drafts.contains(key));
        if let Some(saved) = saved {
            let mut added = saved.keys().collect::<BTreeSet<_>>();
            for key in &self.order {
                added.remove(key);
            }
            self.order.extend(added.into_iter().cloned());
        }
    }

    fn visible(&self) -> &[String] {
        if self.folded {
            &[]
        } else {
            &self.order
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) enabled: bool,
    tracks: BTreeMap<String, TrackLanes>,
    target: Option<(String, String)>,
    copied: Option<(ControlTarget, Lane)>,
    drag: Option<PointDrag>,
    pub(super) focused: bool,
    selected: Option<u64>,
    armed: bool,
    draw: bool,
    reveal: bool,
    displayed_digest: String,
}

impl Panel {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    pub(super) fn sync(&mut self, s: &Song, d: &Pages) {
        if !s.digest.is_empty() && self.displayed_digest == s.digest {
            return;
        }
        self.displayed_digest.clone_from(&s.digest);
        for id in d.playlist.automation.keys() {
            self.tracks.entry(id.clone()).or_default();
        }
        self.tracks.retain(|id, lanes| {
            lanes.sync(d.playlist.automation.get(id));
            !lanes.order.is_empty() && (id == "backing" || d.score["tracks"].get(id).is_some())
        });
    }

    pub(super) fn has_lanes(&self, id: &str) -> bool {
        self.tracks
            .get(id)
            .is_some_and(|lanes| !lanes.order.is_empty())
    }

    fn reveal_track(&mut self) {
        if !self.enabled {
            for lanes in self.tracks.values_mut() {
                lanes.folded = true;
            }
            self.enabled = true;
        }
        self.reveal = true;
    }

    fn dismiss(&mut self, track: &str, parameter: &str) {
        if let Some(lanes) = self.tracks.get_mut(track) {
            lanes.order.retain(|key| key != parameter);
            lanes.drafts.remove(parameter);
            lanes.targets.remove(parameter);
        }
        if self.active(track, parameter) {
            self.unfocus();
        }
    }

    fn unfocus(&mut self) {
        self.target = None;
        self.focused = false;
        self.selected = None;
        self.cancel();
    }

    pub(super) fn layout(
        &mut self,
        d: &Pages,
        rows: &Rows,
        height: f32,
        viewport: f32,
        top: &mut f32,
    ) -> Vec<Row> {
        if !self.enabled {
            return Vec::new();
        }
        if self.target.as_ref().is_some_and(|(id, parameter)| {
            (id != "backing" && !rows.number.contains_key(id))
                || (!parameter.is_empty()
                    && !self
                        .tracks
                        .get(id)
                        .is_some_and(|lanes| lanes.visible().contains(parameter)))
        }) {
            self.armed = false;
            self.unfocus();
        }
        let tracks = rows
            .indices
            .iter()
            .map(|&i| d.view.tracks[i].id.as_str())
            .chain(["backing"]);
        let mut layout = Vec::with_capacity(rows.indices.len() + 1);
        let mut y = 0.;
        for id in tracks {
            let visible = self.tracks.get(id).map_or(&[][..], TrackLanes::visible);
            if self.reveal {
                if let Some((_, parameter)) = self.target.as_ref().filter(|(t, _)| t == id) {
                    let end = visible
                        .iter()
                        .position(|key| key == parameter)
                        .map_or(y + height, |i| y + height + (i + 1) as f32 * LANE_HEIGHT);
                    *top = top.min(y).max(end - viewport);
                }
            }
            let bottom = y + height + LANE_HEIGHT * visible.len() as f32;
            layout.push(Row { top: y, bottom });
            y = bottom;
        }
        self.reveal = false;
        layout
    }

    fn active(&self, track: &str, parameter: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|(id, name)| id == track && name == parameter)
    }

    fn focus(&mut self, id: &str, parameter: &str) {
        if !self.active(id, parameter) {
            self.target = Some((id.into(), parameter.into()));
            self.selected = None;
            self.cancel();
        }
        self.focused = !parameter.is_empty();
    }
}

impl Studio {
    pub(crate) fn open_automation(&mut self, track: String, parameter: String) {
        if self.editor.track != track {
            self.select_track(&track);
        }
        let panel = &mut self.editor.playlist.automation;
        panel.reveal_track();
        panel
            .tracks
            .entry(track.clone())
            .or_default()
            .open(&parameter);
        panel.focus(&track, &parameter);
        self.ctx.request_repaint();
    }

    pub(crate) fn automation_armed(&self) -> bool {
        self.editor.playlist.automation.armed
    }

    pub(in crate::editor) fn automation_open(&self) -> bool {
        self.editor.playlist.automation.enabled
    }

    pub(in crate::editor) fn toggle_automation(&mut self, d: &Pages) {
        if self.gesture.is_some() {
            return;
        }
        self.playlist_cancel();
        let track = self.editor.track.clone();
        let panel = &mut self.editor.playlist.automation;
        if panel.enabled {
            panel.enabled = false;
            panel.focused = false;
            panel.armed = false;
            panel.selected = None;
            let view = &self.editor.playlist.view;
            let first = view.track(view.grid.top()).saturating_sub(1);
            self.editor.playlist.top = f32::from(first) * self.editor.playlist.track_h;
        } else {
            panel.enabled = true;
            let parameter = panel
                .tracks
                .get(&track)
                .and_then(|lanes| lanes.visible().first())
                .or_else(|| d.playlist.automation.get(&track)?.keys().next())
                .cloned()
                .unwrap_or_default();
            panel.focus(&track, &parameter);
            panel.reveal = true;
        }
    }

    pub(in crate::editor) fn automation_tools(&mut self, ui: &Ui, left: f32, y: f32) {
        if !self.automation_open() {
            return;
        }
        let panel = &self.editor.playlist.automation;
        let tools = [
            (
                "automation-write",
                "Record moves",
                ph::RECORD,
                controls::RED,
                panel.armed,
                "During playback, record changes you make to mixer and plugin controls",
            ),
            (
                "automation-draw",
                "Draw",
                ph::PENCIL_SIMPLE,
                ACCENT,
                panel.draw,
                "Drag across a curve to draw multiple points   B",
            ),
        ];
        let p = ui.painter();
        for (i, (id, label, icon, color, on, hint)) in tools.into_iter().enumerate() {
            let r = if i == 0 {
                rect(left, y, 120., 26.)
            } else {
                rect(left + 124., y, 68., 26.)
            };
            let response = target(ui, r, id);
            self.pages.probe(id, r.center());
            let ink = if on {
                color
            } else if response.hovered() {
                WHITE
            } else {
                rgb(0xc6c8d1)
            };
            p.block(
                r,
                3,
                if on {
                    blend(PANEL, color, 0.18)
                } else if response.hovered() {
                    LINE
                } else {
                    HEAD_FILL
                },
            );
            p.label(
                r.left_center() + vec2(15., 0.),
                Align2::CENTER_CENTER,
                icon,
                16.,
                ink,
            );
            p.label(
                r.left_center() + vec2(28., 0.),
                Align2::LEFT_CENTER,
                label,
                12.,
                ink,
            );
            if response.hovered() {
                self.hint(hint);
            }
            if response.clicked() && self.gesture.is_none() {
                let panel = &mut self.editor.playlist.automation;
                if i == 0 {
                    panel.armed = !on;
                } else {
                    panel.draw = !on;
                }
            }
        }
        let hint = rect(left + 206., y, ui.clip_rect().right() - left - 212., 26.);
        if hint.width() > 300. {
            let text = if self.automation_armed() {
                "Move a control during playback to record changes"
            } else {
                "Right-click a knob or fader and choose Automate"
            };
            p.with_clip_rect(hint)
                .label(hint.left_center(), Align2::LEFT_CENTER, text, 12., QUIET);
        }
    }

    pub(super) fn automation_keys(&mut self, ui: &Ui, d: &Pages) {
        if self.editing_paused()
            || self.reloading
            || self.suppressed
            || ui.ctx().wants_keyboard_input()
            || self.editor.playlist.rename.is_some()
            || self.editor.playlist.props.is_some()
            || self.editor.rename.target.is_some()
            || self.editor.save_plugin_prompt.is_some()
            || self.gesture.is_some()
            || ui.memory(|m| m.any_popup_open())
            || !matches!(self.active_pane(), Some(Pane::Playlist | Pane::Mixer))
        {
            return;
        }
        let pressed = |key| {
            ui.input(|i| {
                i.events.iter().any(|event| {
                    matches!(event, Event::Key {
            key:k, pressed:true, repeat:false, modifiers, ..
        } if *k == key && modifiers.is_none())
                })
            })
        };
        if pressed(Key::A) {
            self.toggle_automation(d);
        } else if self.automation_open()
            && self.editor.playlist.automation.focused
            && pressed(Key::B)
        {
            let panel = &mut self.editor.playlist.automation;
            panel.draw = !panel.draw;
        }
    }

    fn automation_shortcut(&mut self, ui: &Ui) -> Option<Shortcut> {
        let active = self.active_pane() == Some(Pane::Playlist);
        let panel = &mut self.editor.playlist.automation;
        if !active
            || ui.input(|i| !i.focused || i.key_pressed(Key::Escape) || i.pointer.any_pressed())
        {
            panel.focused = false;
            panel.selected = None;
        }
        if !panel.focused {
            return None;
        }
        if panel.drag.is_some()
            || ui.ctx().wants_keyboard_input()
            || self.editing_paused()
            || self.gesture.is_some()
            || self.reloading
            || self.pages.needs_refresh
            || ui.memory(|m| m.any_popup_open())
        {
            return None;
        }
        ui.input(|i| {
            i.events.iter().find_map(|event| match event {
                Event::Copy => Some(Shortcut::Copy),
                Event::Cut => Some(Shortcut::Cut),
                Event::Paste(_) => Some(Shortcut::Paste),
                Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !modifiers.shift && !modifiers.alt => {
                    match (modifiers.command || modifiers.ctrl, key) {
                        (true, Key::C) => Some(Shortcut::Copy),
                        (true, Key::X) => Some(Shortcut::Cut),
                        (true, Key::V) => Some(Shortcut::Paste),
                        (true, Key::Delete | Key::Backspace) => Some(Shortcut::Clear),
                        (false, Key::Delete | Key::Backspace) => Some(Shortcut::Delete),
                        _ => None,
                    }
                }
                _ => None,
            })
        })
    }

    fn automation_control(
        &mut self,
        s: &Song,
        d: &Pages,
        track: Option<&philoop::TrackView>,
        key: &str,
    ) -> Option<ControlTarget> {
        let owner = track.map_or("backing", |t| t.id.as_str());
        match philoop_music::parameter::resolve(&d.score, owner, key).ok()? {
            Some(p) => Some(p),
            None => self.pact_automation(s, d, track, key),
        }
    }

    pub(super) fn automation_fold(
        &mut self,
        ui: &Ui,
        v: &View,
        id: &str,
        slot: Rect,
        color: Color32,
    ) {
        let panel = &self.editor.playlist.automation;
        let Some(lanes) = panel.tracks.get(id).filter(|l| !l.order.is_empty()) else {
            return;
        };
        let open = panel.enabled && !lanes.folded;
        let count = lanes.order.len();
        let fold = ui
            .interact(
                slot.intersect(v.heads),
                ui.id().with(("automation-fold", id)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        fold.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, fold.enabled(), open, "Automation lanes")
        });
        self.pages
            .probe(&format!("automation-fold-{id}"), slot.center());
        let p = ui.painter().with_clip_rect(v.heads);
        if open || fold.hovered() {
            p.block(
                slot,
                4,
                Color32::from_black_alpha(if fold.hovered() { 92 } else { 54 }),
            );
        }
        if fold.hovered() {
            let noun = if count == 1 { "lane" } else { "lanes" };
            self.hint(if open {
                format!("Collapse {count} automation {noun} · Playback continues")
            } else {
                format!("Show {count} automation {noun}")
            });
        }
        let ink = if fold.hovered() { WHITE } else { color };
        p.label(
            slot.left_center() + vec2(12., 0.),
            Align2::CENTER_CENTER,
            ph::BEZIER_CURVE,
            18.,
            ink,
        );
        p.label(
            slot.right_center() - vec2(8., 0.),
            Align2::CENTER_CENTER,
            if open {
                ph::CARET_DOWN
            } else {
                ph::CARET_RIGHT
            },
            11.,
            ink,
        );
        if fold.clicked() && self.gesture.is_none() {
            let panel = &mut self.editor.playlist.automation;
            if !open {
                panel.reveal_track();
            }
            if let Some(lanes) = panel.tracks.get_mut(id) {
                lanes.folded = open;
                if open {
                    if panel.target.as_ref().is_some_and(|(track, _)| track == id) {
                        panel.unfocus();
                    }
                } else if let Some(first) = lanes.order.first().cloned() {
                    panel.focus(id, &first);
                }
            }
            self.ctx.request_repaint();
        }
    }

    pub(super) fn automation_panel(&mut self, ui: &mut Ui, s: &Song, d: &Pages, v: &View) {
        if v.automation.is_empty() || !self.automation_open() {
            return;
        }
        let shortcut = self.automation_shortcut(ui);
        let viewport = v.heads.union(v.grid);
        for n in v.tracks() {
            let track = self.editor.playlist.rows.track(d, n);
            let id = track.map_or("backing", |t| t.id.as_str());
            if !self.editor.playlist.automation.has_lanes(id) {
                continue;
            }
            let color = track.map_or(COLORS[2], track_color);
            let left = v.header_left(track);
            if track.is_none() {
                let header = rect(
                    left,
                    v.y(n) + 1.,
                    v.heads.right() - left - 2.,
                    v.track_h - 2.,
                );
                if header.intersects(v.heads) {
                    let p = ui.painter().with_clip_rect(v.heads);
                    p.block(header, 3, blend(HEAD_FILL, color, 0.15));
                    p.block(
                        rect(left, header.top(), STRIP_WIDTH, header.height()),
                        1,
                        color,
                    );
                    p.bold(
                        header.left_center() + vec2(12., 0.),
                        Align2::LEFT_CENTER,
                        "Master",
                        12.,
                        WHITE,
                    );
                    self.automation_fold(ui, v, id, fold_slot(header), color);
                }
            }
            let panel = &self.editor.playlist.automation;
            let visible = panel.tracks[id].visible();
            let row = &v.automation[usize::from(n) - 1];
            if visible.is_empty() || row.bottom <= row.top + v.track_h {
                continue;
            }
            let start = v.y(n) + v.track_h;
            let strip = rect(left, v.y(n) + 1., STRIP_WIDTH, row.bottom - row.top - 1.);
            ui.painter().with_clip_rect(v.heads).block(strip, 1, color);
            let first = ((viewport.top() - start) / LANE_HEIGHT).floor() as usize;
            let end = ((viewport.bottom() - start) / LANE_HEIGHT).ceil() as usize;
            let keys = visible[first.min(visible.len())..end.min(visible.len())].to_vec();
            for (i, parameter) in keys.iter().enumerate() {
                let y = start + LANE_HEIGHT * (first + i) as f32;
                let row = rect(left, y, v.grid.right() - left, LANE_HEIGHT);
                let shown = row.intersect(viewport);
                let cached = self.editor.playlist.automation.tracks[id]
                    .targets
                    .get(parameter);
                let param = if let Some(cached) = cached {
                    cached.clone()
                } else if let Some(control) = self.automation_control(s, d, track, parameter) {
                    let control = std::sync::Arc::new(control);
                    if let Some(lanes) = self.editor.playlist.automation.tracks.get_mut(id) {
                        lanes.targets.insert(parameter.clone(), control.clone());
                    }
                    control
                } else {
                    let panel = &mut self.editor.playlist.automation;
                    if panel.active(id, parameter) {
                        panel.armed = false;
                    }
                    panel.dismiss(id, parameter);
                    continue;
                };
                let mut lane_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("envelope", id, parameter))
                        .max_rect(row),
                );
                lane_ui.set_clip_rect(ui.clip_rect().intersect(shown));
                if lane_ui.input(|input| input.pointer.primary_pressed())
                    && lane_ui.rect_contains_pointer(shown)
                    && self.gesture.is_none()
                    && self.editor.playlist.drag.is_none()
                {
                    self.editor.playlist.automation.focus(id, parameter);
                }
                let band = Band {
                    track: id,
                    parameter,
                    header: rect(left, y, v.heads.right() - left - 2., LANE_HEIGHT),
                    area: Rect::from_min_max(pos2(v.grid.left(), y), row.max),
                    color,
                    param: &param,
                    view: v,
                };
                band.show(self, &mut lane_ui, s, d, shortcut);
            }
        }
    }
}

pub(super) fn fold_slot(header: Rect) -> Rect {
    Rect::from_center_size(header.right_center() - vec2(54., 0.), vec2(36., 24.))
}

struct Band<'a> {
    track: &'a str,
    parameter: &'a str,
    header: Rect,
    area: Rect,
    color: Color32,
    param: &'a ControlTarget,
    view: &'a View,
}

impl Band<'_> {
    fn probe(&self, app: &mut Studio, id: &str, at: Pos2) {
        app.pages
            .probe(&format!("{id}-{}-{}", self.track, self.parameter), at);
        if app
            .editor
            .playlist
            .automation
            .active(self.track, self.parameter)
        {
            app.pages.probe(id, at);
        }
    }

    fn button(
        &self,
        app: &mut Studio,
        ui: &Ui,
        r: Rect,
        id: &str,
        name: &str,
        tip: &str,
    ) -> Response {
        let response = target(ui, r, id);
        self.probe(app, id, r.center());
        let p = ui.painter();
        if response.hovered() {
            p.block(r, 4, blend(HEADER, WHITE, 0.09));
            app.hint(tip);
        }
        p.label(
            r.center(),
            Align2::CENTER_CENTER,
            name,
            12.,
            if response.hovered() {
                WHITE
            } else {
                rgb(0xc6c8cf)
            },
        );
        response
    }

    fn action_top(&self) -> f32 {
        self.header.top() + if self.param.source.is_none() { 10. } else { 4. }
    }

    fn title(&self, app: &mut Studio, ui: &Ui, empty: bool) {
        let h = self.header;
        let title = rect(h.left() + 11., h.top() + 6., h.width() - 18., 37.);
        let p = ui.painter().with_clip_rect(title);
        let first = p.with_clip_rect(rect(
            title.left(),
            self.action_top(),
            title.width() - if empty { 24. } else { 41. },
            24.,
        ));
        let at = pos2(title.left(), self.action_top() + 12.);
        let (label, pos) = if let Some(source) = &self.param.source {
            first.label(at, Align2::LEFT_CENTER, source, 11., QUIET);
            (p, at + vec2(0., 16.))
        } else {
            (first, at)
        };
        label.bold(pos, Align2::LEFT_CENTER, &self.param.name, 13., WHITE);
        if ui.rect_contains_pointer(title) {
            let source = self.param.source.as_deref().unwrap_or("Mixer");
            app.hint(format!("{source} · {}", self.param.name));
        }
        if empty
            && self
                .button(
                    app,
                    ui,
                    rect(h.right() - 27., self.action_top(), 23., 24.),
                    "automation-remove",
                    ph::X,
                    "Close this empty lane",
                )
                .clicked()
            && app.gesture.is_none()
        {
            app.editor
                .playlist
                .automation
                .dismiss(self.track, self.parameter);
        }
    }

    fn actions(
        &self,
        app: &mut Studio,
        ui: &Ui,
        lane: &Lane,
        stepped: bool,
        compatible: bool,
    ) -> Option<Shortcut> {
        let present = !lane.points.is_empty();
        if !present && !compatible {
            return None;
        }
        let slot = rect(
            self.header.right() - 48.,
            if present {
                self.action_top()
            } else {
                self.header.top() + 46.
            },
            45.,
            24.,
        );
        let more = self.button(
            app,
            ui,
            slot,
            "automation-more",
            &format!("Edit  {}", ph::CARET_DOWN),
            "Curve shape, copy, paste and delete",
        );
        let mut cmd = None;
        popup(app, ui, &more, |app, ui| {
            ui.set_min_width(200.);

            let mode = ui.add_enabled(
                present && !stepped,
                Button::new(if lane.mode == Mode::Step && !stepped {
                    "Connect points with lines"
                } else {
                    "Switch to steps"
                }),
            );
            self.probe(app, "automation-mode", mode.rect.center());
            if mode.clicked() {
                cmd = Some(Shortcut::ToggleMode);
            }
            ui.separator();
            for (id, text, shortcut, key, enabled) in [
                (
                    "automation-copy",
                    "Copy points",
                    "Ctrl+C",
                    Shortcut::Copy,
                    present,
                ),
                (
                    "automation-cut",
                    "Cut points",
                    "Ctrl+X",
                    Shortcut::Cut,
                    present,
                ),
                (
                    "automation-paste",
                    "Paste points",
                    "Ctrl+V",
                    Shortcut::Paste,
                    compatible,
                ),
                (
                    "automation-delete",
                    "Delete automation",
                    "Ctrl+Del",
                    Shortcut::Clear,
                    present,
                ),
            ] {
                if key == Shortcut::Clear {
                    ui.separator();
                }
                let item = ui.add_enabled(enabled, Button::new(text).shortcut_text(shortcut));
                self.probe(app, id, item.rect.center());
                if item.clicked() {
                    cmd = Some(key);
                }
            }
        });
        cmd
    }

    fn show(&self, app: &mut Studio, ui: &mut Ui, s: &Song, d: &Pages, shortcut: Option<Shortcut>) {
        let p = ui.painter().clone();
        let head = self.header;
        let active = app
            .editor
            .playlist
            .automation
            .active(self.track, self.parameter);
        let focused = active && app.editor.playlist.automation.focused;
        let param = self.param;
        let ink = blend(self.color, WHITE, 0.14);
        let body = Rect::from_min_max(head.min + vec2(STRIP_WIDTH, 0.), head.max);
        p.block(
            body,
            0,
            blend(BG, self.color, if active { 0.065 } else { 0.02 }),
        );
        let key = Target {
            track: self.track,
            parameter: self.parameter,
            control: param,
        };
        let stepped = param.mode() == Mode::Step;
        let empty = Lane {
            mode: param.mode(),
            ..Lane::default()
        };
        let stored = d
            .playlist
            .automation
            .get(self.track)
            .and_then(|m| m.get(self.parameter))
            .unwrap_or(&empty);
        let preview = app
            .automation_samples(self.track, self.parameter)
            .filter(|points| !points.is_empty())
            .map(|points| param.record(Some(stored), points));
        let lane = preview.as_ref().unwrap_or(stored);
        let present = !lane.points.is_empty();
        self.title(app, ui, !present);

        let compatible = app
            .editor
            .playlist
            .automation
            .copied
            .as_ref()
            .is_some_and(|(source, _)| source.compatible(param));
        let mut cmd = self
            .actions(app, ui, lane, stepped, compatible)
            .or(shortcut.filter(|_| focused));
        let recording = preview.is_some();
        let color = if recording {
            controls::RED
        } else if lane.bypass {
            QUIET
        } else {
            ink
        };
        let x = head.left() + 10.;
        let y = head.top() + 46.;
        let mut value = rect(
            x,
            y,
            head.right() - if !present && compatible { 49. } else { 10. } - x,
            24.,
        );
        let level = lane
            .value(app.position_tick(d))
            .filter(|_| !lane.bypass)
            .unwrap_or(param.base);
        if present && !recording {
            let r = rect(x, y, 26., 24.);
            self.probe(app, "automation-bypass", r.center());
            let resp = target(ui, r, "automation-bypass");
            let (action, detail) = if lane.bypass {
                ("Re-enable automation", "Follow the curve")
            } else {
                (
                    "Bypass automation",
                    "Keep the curve and use the manual value",
                )
            };
            resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, resp.enabled(), action));
            if resp.hovered() || !lane.bypass {
                p.block(
                    r,
                    4,
                    color.gamma_multiply(if resp.hovered() { 0.24 } else { 0.1 }),
                );
            }
            p.label(
                r.center(),
                Align2::CENTER_CENTER,
                ph::POWER,
                18.,
                if resp.hovered() { WHITE } else { color },
            );
            if resp.hovered() {
                app.hint(action);
            }
            if resp.on_hover_text(format!("{action}\n{detail}")).clicked() {
                cmd = Some(Shortcut::Bypass);
            }
            value.min.x = r.right() + 8.;
        }
        let label = if recording {
            format!("Recording · {}", key.label(level))
        } else {
            key.label(level)
        };
        p.with_clip_rect(value)
            .label(value.left_center(), Align2::LEFT_CENTER, &label, 12., color);
        if app.gesture.is_none()
            && !app.editing_paused()
            && !app.reloading
            && !app.pages.needs_refresh
        {
            match cmd {
                Some(Shortcut::Bypass | Shortcut::ToggleMode) if present => {
                    let mut next = lane.clone();
                    if cmd == Some(Shortcut::Bypass) {
                        next.bypass = !next.bypass;
                    } else {
                        next.mode = if next.mode == Mode::Step {
                            Mode::Linear
                        } else {
                            Mode::Step
                        };
                        next.bends.clear();
                    }
                    key.save(app, &next);
                }
                Some(Shortcut::Paste) if compatible => {
                    if let Some((_, copied)) = app.editor.playlist.automation.copied.clone() {
                        if copied != *lane {
                            key.save(app, &copied);
                        }
                    }
                }
                Some(Shortcut::Cut | Shortcut::Copy | Shortcut::Clear) if present => {
                    if cmd != Some(Shortcut::Clear) {
                        app.editor.playlist.automation.copied = Some((param.clone(), lane.clone()));
                        app.status = "Automation copied".into();
                    }
                    if cmd != Some(Shortcut::Copy) {
                        if cmd == Some(Shortcut::Cut) {
                            if let Some(lanes) =
                                app.editor.playlist.automation.tracks.get_mut(self.track)
                            {
                                lanes.drafts.insert(self.parameter.into());
                            }
                        }
                        key.save(app, &empty);
                        app.editor.playlist.automation.selected = None;
                    }
                }
                Some(Shortcut::Delete) => {
                    if let Some(tick) = app.editor.playlist.automation.selected.take() {
                        let mut next = lane.clone();
                        next.remove(tick);
                        if next != *lane {
                            key.save(app, &next);
                        }
                    }
                }
                _ => {}
            }
        }
        self.probe(app, "automation-grid", self.area.center());
        let graph = Graph {
            view: self.view,
            area: self.area,
            key: &key,
            color,
            base: param.base,
        };

        self.probe(app, "automation-plot-top", graph.plot().center_top());
        self.probe(app, "automation-plot-bottom", graph.plot().center_bottom());
        graph.show(app, ui, s, lane);
        p.block(
            rect(body.left(), body.top(), self.area.right() - body.left(), 1.),
            0,
            ROW_LINE,
        );
    }
}

fn popup(app: &mut Studio, ui: &Ui, response: &Response, show: impl FnOnce(&mut Studio, &mut Ui)) {
    let popup = response.id.with("menu");
    if response.clicked() && app.gesture.is_none() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let direction = if response.rect.top() - ui.ctx().screen_rect().top() >= 265. {
        AboveOrBelow::Above
    } else {
        AboveOrBelow::Below
    };
    popup_above_or_below_widget(
        ui,
        popup,
        response,
        direction,
        PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(160.);
            ui.spacing_mut().interact_size.y = 22.;
            ui.spacing_mut().item_spacing.y = 1.;
            ScrollArea::vertical()
                .max_height(230.)
                .show(ui, |ui| show(app, ui));
        },
    );
}

struct Graph<'a> {
    view: &'a View,
    area: Rect,
    key: &'a Target<'a>,
    color: Color32,
    base: f64,
}

impl Graph<'_> {
    fn plot(&self) -> Rect {
        self.area.shrink2(vec2(0., 8.))
    }

    fn pos(&self, (tick, value): (u64, f64)) -> Pos2 {
        pos2(self.view.x(tick as f64), self.key.y(self.plot(), value))
    }

    fn point(&self, at: Pos2, unit: Option<u64>, alt: bool) -> (u64, f64) {
        (
            nearest(self.view.tick(at.x), unit),
            self.key.value(self.plot(), at.y, alt),
        )
    }

    fn hit(&self, lane: &Lane, at: Pos2) -> Option<usize> {
        let lo = self.view.tick(at.x - 7.) as u64;
        let hi = self.view.tick(at.x + 7.).ceil() as u64;
        let start = lane.points.partition_point(|&(t, _)| t < lo);
        lane.points
            .iter()
            .enumerate()
            .skip(start)
            .take_while(|(_, p)| p.0 <= hi)
            .map(|(i, p)| (i, self.pos(*p).distance(at)))
            .filter(|(_, distance)| *distance <= 7.)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    fn segment(&self, lane: &Lane, at: Pos2) -> Option<usize> {
        let tick = self.view.tick(at.x);
        let i = lane.points.partition_point(|p| p.0 as f64 <= tick);
        if i == 0 || i == lane.points.len() {
            return None;
        }
        let y = self.key.y(self.plot(), lane.value(tick.round() as u64)?);
        ((y - at.y).abs() <= 6.).then_some(i - 1)
    }

    fn show(&self, app: &mut Studio, ui: &mut Ui, s: &Song, lane: &Lane) {
        let response = ui.interact(
            self.area.intersect(ui.clip_rect()),
            ui.id().with("automation-grid"),
            Sense::click_and_drag(),
        );
        let (pointer, pressed, released, mods) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.modifiers,
            )
        });
        let alt = mods.alt;
        let hit = pointer.and_then(|p| self.hit(lane, p));
        let segment = pointer.and_then(|p| self.segment(lane, p));
        let unit = app.playlist_unit(s, self.view, alt || mods.mac_cmd);
        let mut hover = None;
        let mut edit = None;
        let mut bending = false;
        let drawing = app.editor.playlist.automation.draw;
        let selected = |app: &Studio| {
            app.editor
                .playlist
                .automation
                .active(self.key.track, self.key.parameter)
        };
        if !app.editing_paused()
            && !app.suppressed
            && !app.reloading
            && !app.pages.needs_refresh
            && app.gesture.is_none()
            && app.editor.playlist.drag.is_none()
        {
            if response.secondary_clicked() {
                if let Some(i) = hit {
                    let mut next = lane.clone();
                    next.remove(lane.points[i].0);
                    app.editor.playlist.automation.selected = None;
                    self.key.save(app, &next);
                }
            } else if let Some(at) = pointer {
                if pressed && response.is_pointer_button_down_on() {
                    app.editor.playlist.selected.clear();
                    app.select_track(self.key.track);
                    let panel = &mut app.editor.playlist.automation;
                    panel.focus(self.key.track, self.key.parameter);
                    let kind = if drawing {
                        DragKind::Paint(lane.clone(), None)
                    } else if let Some(i) = segment.filter(|_| hit.is_none()) {
                        if alt
                            && lane.mode == Mode::Linear
                            && lane.points[i].1 != lane.points[i + 1].1
                        {
                            DragKind::Bend(i)
                        } else if !alt {
                            DragKind::Segment(i)
                        } else {
                            DragKind::Point(None)
                        }
                    } else {
                        DragKind::Point(hit)
                    };
                    panel.drag = Some(PointDrag {
                        press: at,
                        kind,
                        before: lane.clone(),
                    });
                }
                if selected(app) {
                    let panel = &mut app.editor.playlist.automation;
                    if panel.drag.as_ref().is_some_and(|drag| drag.before != *lane) {
                        panel.cancel();
                    }
                    if let Some(drag) = &mut panel.drag {
                        let delta = at - drag.press;
                        let mut next = lane.clone();
                        let mut point = self.point(at, unit, alt);
                        let mut select = None;
                        let dy = if mods.shift { delta.y * 0.15 } else { delta.y };
                        match &mut drag.kind {
                            DragKind::Point(index) => {
                                if let Some(i) = *index {
                                    let old = lane.points[i];
                                    point =
                                        self.point(self.pos(old) + vec2(delta.x, dy), unit, alt);
                                    if delta.x.abs() < STILL {
                                        point.0 = old.0;
                                    }
                                    if delta.y.abs() < STILL
                                        || (mods.shift && delta.x.abs() > delta.y.abs())
                                    {
                                        point.1 = old.1;
                                    }
                                    if old.0 != point.0 {
                                        next.relocate(old.0, point.0);
                                    }
                                }
                                if index.is_some()
                                    && released
                                    && response.clicked()
                                    && delta.length() < STILL
                                {
                                    next.remove(point.0);
                                } else {
                                    next.set(point.0, point.1);
                                    select = Some(point.0);
                                }
                            }
                            DragKind::Bend(i) => {
                                bending = true;
                                let (a, b) = (lane.points[*i], lane.points[*i + 1]);
                                let current = lane.bends.get(&a.0).copied().unwrap_or_default();
                                let change = f64::from(-dy / self.plot().height())
                                    * 2.
                                    * (b.1 - a.1).signum();
                                next.bend(
                                    a.0,
                                    if response.double_clicked() {
                                        0.
                                    } else {
                                        current + change
                                    },
                                );
                                let tick = (self.view.tick(at.x).round() as u64).clamp(a.0, b.0);
                                point = (tick, next.value(tick).unwrap());
                            }
                            DragKind::Segment(i) => {
                                if delta.length() < STILL {
                                    if released {
                                        next.set(point.0, point.1);
                                        select = Some(point.0);
                                    }
                                } else {
                                    for &p in &lane.points[*i..=*i + 1] {
                                        let y = self.pos(p).y + dy;
                                        next.set(p.0, self.key.value(self.plot(), y, true));
                                    }
                                    point.1 = next.value(point.0).unwrap();
                                }
                            }
                            DragKind::Paint(painted, last) => {
                                point.0 = floor(self.view.tick(at.x), unit);
                                if *last != Some(point) {
                                    painted.paint(last.unwrap_or(point), point, unit);
                                    *last = Some(point);
                                }
                                next = painted.clone();
                                if self.key.control.mode() == Mode::Step {
                                    for p in &mut next.points {
                                        p.1 = p.1.round();
                                    }
                                }
                                select = Some(point.0);
                            }
                        }
                        hover = Some(point);
                        if released {
                            panel.cancel();
                            panel.selected = select;
                            if next != *lane {
                                self.key.save(app, &next);
                            }
                        }
                        edit = Some(next);
                    }
                }
                if hover.is_none() && response.hovered() {
                    let mut point = self.point(at, unit, alt);
                    if drawing {
                        point.0 = floor(self.view.tick(at.x), unit);
                    } else if let Some(i) = hit {
                        point = lane.points[i];
                    } else if segment.is_some() {
                        point.0 = self.view.tick(at.x).round() as u64;
                        point.1 = lane.value(point.0).unwrap();
                    }
                    hover = Some(point);
                }
            }
        }
        let p = ui.painter().with_clip_rect(self.area);
        p.block(self.area, 0, Color32::from_black_alpha(60));
        let lane = edit.as_ref().unwrap_or(lane);
        let highlighted = selected(app) || response.hovered();
        if !lane.points.is_empty() {
            let y = self.key.y(self.plot(), self.key.neutral());
            p.rule(
                pos2(self.area.left(), y),
                pos2(self.area.right(), y),
                WHITE.gamma_multiply(0.12),
            );
        }
        self.curve(&p, lane, highlighted);
        if highlighted && lane.points.is_empty() && hover.is_none() && self.area.width() >= 230. {
            let tip = if drawing {
                "Drag on the grid to draw a curve"
            } else {
                "Click the grid to add your first point"
            };
            let badge = Rect::from_center_size(self.area.center(), vec2(220., 27.));
            p.block(badge, 5, HEADER);
            p.label(badge.center(), Align2::CENTER_CENTER, tip, 12.5, WHITE);
        }
        if selected(app) {
            if let Some(tick) = app.editor.playlist.automation.selected {
                if let Ok(i) = lane.points.binary_search_by_key(&tick, |p| p.0) {
                    p.circle_filled(self.pos(lane.points[i]), 3., WHITE);
                }
            }
        }
        if let Some(point) = hover {
            let tip = if drawing {
                "Draw · Alt for freehand"
            } else if bending {
                "Bend · Alt+double-click to straighten"
            } else if hit.is_some() {
                "Drag to move · Click to delete"
            } else if segment.is_some() && lane.mode == Mode::Linear {
                "Drag to move · Alt-drag to bend"
            } else {
                "Click to add · Alt for free placement"
            };
            app.hint(format!(
                "{}   {}   {tip}",
                when(s.meter, point.0 as f64),
                self.key.label(point.1)
            ));
            ui.ctx().set_cursor_icon(if segment.is_some() && !drawing {
                CursorIcon::ResizeVertical
            } else if hit.is_some() || edit.is_some() {
                CursorIcon::Grab
            } else {
                CursorIcon::Crosshair
            });
            let at = self.pos(point);
            p.circle_filled(at, 4., WHITE);
            p.circle_stroke(at, 6., Stroke::new(1_f32, self.color));
            let label = self.key.label(point.1);
            let w = (label.chars().count() as f32 * 7. + 14.).max(50.);
            let left = (at.x + 10.).min(self.area.right() - w);
            let y = if at.y < self.area.top() + 28. {
                at.y + 9.
            } else {
                at.y - 26.
            };
            let tag = rect(left, y, w, 19.);
            p.block(tag, 3, BG);
            p.label(tag.center(), Align2::CENTER_CENTER, &label, 11., WHITE);
        }
    }

    fn curve(&self, p: &Painter, lane: &Lane, highlighted: bool) {
        let v = self.view;
        let start = v.tick(self.area.left()) as u64;
        let end = v.tick(self.area.right()).ceil() as u64;
        if lane.points.is_empty() {
            let y = self.key.y(self.plot(), self.base);
            p.extend(Shape::dashed_line(
                &[pos2(self.area.left(), y), pos2(self.area.right(), y)],
                Stroke::new(1.4_f32, self.color.gamma_multiply(0.72)),
                6.,
                4.,
            ));
            return;
        }
        let color = if lane.bypass { QUIET } else { self.color };
        let first = lane.points.partition_point(|p| p.0 < start);
        let last = lane.points.partition_point(|p| p.0 <= end);
        let visible = &lane.points[first..last];
        let mut line = vec![self.pos((start, lane.value(start).unwrap()))];
        let mut t = start;
        let endpoint = (end, lane.value(end).unwrap());
        for &point in visible.iter().chain([&endpoint]) {
            let at = self.pos(point);
            if lane.mode == Mode::Step {
                line.push(pos2(at.x, line.last().unwrap().y));
            } else if !lane.bends.is_empty() || self.key.control.spec.curve != ParamCurve::Linear {
                let n = ((at.x - line.last().unwrap().x) / 3.).ceil() as u64;
                for j in 1..n {
                    let tick = t + (point.0 - t) * j / n;
                    line.push(self.pos((tick, lane.value(tick).unwrap())));
                }
            }
            line.push(at);
            t = point.0;
        }
        if !lane.bypass {
            let base = if self.key.parameter == "pan" {
                self.key.y(self.plot(), 0.)
            } else {
                self.area.bottom()
            };
            let fill = color.gamma_multiply(if highlighted { 0.23 } else { 0.15 });
            let mut mesh = eframe::egui::epaint::Mesh::default();
            for &at in &line {
                mesh.colored_vertex(at, fill);
                mesh.colored_vertex(pos2(at.x, base), fill);
            }
            for (i, segment) in line.windows(2).enumerate() {
                let n = (i * 2) as u32;
                let (a, b) = (segment[0], segment[1]);
                if (a.y - base) * (b.y - base) < 0. {
                    let f = (base - a.y) / (b.y - a.y);
                    let cross = mesh.vertices.len() as u32;
                    mesh.colored_vertex(a.lerp(b, f), fill);
                    mesh.add_triangle(n, n + 1, cross);
                    mesh.add_triangle(n + 2, n + 3, cross);
                } else {
                    mesh.add_triangle(n, n + 1, n + 2);
                    mesh.add_triangle(n + 1, n + 3, n + 2);
                }
            }
            p.add(mesh);
        }
        let width: f32 = if highlighted { 2. } else { 1.6 };
        p.add(Shape::line(line, Stroke::new(width, color)));
        let mut last_x = f32::NEG_INFINITY;
        for &point in visible {
            let pos = self.pos(point);
            if pos.x - last_x >= 5. {
                if highlighted {
                    p.circle(pos, 3.4, GRID, Stroke::new(1.6_f32, color));
                } else {
                    p.circle_filled(pos, 2.6, color);
                }
                last_x = pos.x;
            }
        }
    }
}
