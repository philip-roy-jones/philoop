use super::*;
use eframe::egui::Event;
use philoop_engine::pact::spec::ParamCurve;

use philoop_music::{
    automation::{AutomationClip, Lane, Mode},
    parameter::{Display, Parameter as ControlTarget},
};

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
        if self.track.is_empty() {
            app.edit(json!({"op":"automation_curve","id":self.parameter,"lane":lane}));
            return;
        }
        let mut cmd = json!({"op":"automation","track":self.track,"parameter":self.parameter});
        if lane.points.is_empty() && lane.clips.is_empty() {
            cmd["remove"] = json!(true);
        } else {
            cmd["lane"] = json!(lane);
        }
        app.edit(cmd);
    }

    fn save_points(
        &self,
        app: &mut Studio,
        lane: &Lane,
        bar: u64,
        clip: Option<&AutomationClip>,
        mut source: Lane,
    ) {
        let edit = if let Some(c) = clip {
            ClipEdit::Visible {
                id: c.id.clone(),
                source,
            }
        } else {
            let Some(&(tick, _)) = source.points.first() else {
                return;
            };
            for (t, _) in &mut source.points {
                *t -= tick;
            }
            source.bends = source
                .bends
                .into_iter()
                .map(|(t, bend)| (t - tick, bend))
                .collect();
            let span = source.points.last().unwrap().0;
            let max = lane
                .clips(bar)
                .iter()
                .find(|c| c.tick > tick)
                .map_or(u64::MAX - tick, |c| c.tick - tick);
            let length = if span == 0 { bar } else { span }.min(max);
            ClipEdit::Add {
                id: lane.next_clip_id(),
                tick,
                length,
                source,
            }
        };
        match lane.edit_clip(bar, edit) {
            Ok(next) => self.save(app, &next),
            Err(error) => app.status = error.to_string(),
        }
    }

    fn delete(&self, app: &mut Studio) {
        if self.track.is_empty() {
            app.edit(json!({"op":"automation_curve","id":self.parameter,"remove":true}));
        } else {
            app.edit(json!({"op":"automation","track":self.track,"parameter":self.parameter,"remove":true}));
        }
    }
}

enum DragKind {
    New((u64, f64)),
    Point(Option<usize>),
    Bend(usize),
    Segment(usize),
    Paint(Lane, Option<(u64, f64)>),
}

struct PointDrag {
    press: Pos2,
    clip: Option<String>,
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
pub(super) struct Panel {
    pub(super) hidden: bool,
    pub(super) drafts: BTreeSet<String>,
    targets: BTreeMap<String, std::sync::Arc<ControlTarget>>,
    target: Option<(String, String)>,
    added: Option<String>,
    copied: Option<(ControlTarget, Lane)>,
    drag: Option<PointDrag>,
    pub(super) focused: bool,
    selected: Option<(String, u64)>,
    armed: bool,
    reveal: bool,
    arrangement_top: Option<f32>,
    displayed_digest: String,
}

impl Panel {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    pub(super) fn sync(&mut self, s: &Song, d: &Pages) {
        if let Some(id) = self.added.take_if(|id| d.playlist.curves.contains_key(id)) {
            self.focus("", &id);
            self.reveal = true;
        }
        if !s.digest.is_empty() && self.displayed_digest == s.digest {
            return;
        }
        self.displayed_digest.clone_from(&s.digest);
        self.targets.clear();
        self.drafts.retain(|row| {
            row.split_once('/').is_some_and(|(id, parameter)| {
                (id == "backing" || d.score["tracks"].get(id).is_some())
                    && d.playlist.linked_curve(id, parameter).is_none()
                    && !d
                        .playlist
                        .automation
                        .get(id)
                        .is_some_and(|m| m.contains_key(parameter))
            })
        });
    }

    fn dismiss(&mut self, track: &str, parameter: &str) {
        let row = format!("{track}/{parameter}");
        self.drafts.remove(&row);
        self.targets.remove(&row);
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

    fn target_row(&self) -> Option<String> {
        self.target
            .as_ref()
            .map(|(id, parameter)| format!("{id}/{parameter}"))
    }

    pub(super) fn scroll_to_target(
        &mut self,
        rows: &Rows,
        layout: &RowLayout,
        viewport: f32,
        top: &mut f32,
    ) {
        if self.hidden {
            if let Some(previous) = self.arrangement_top.take() {
                *top = previous;
            }
        } else if let Some(target) = self.target_row() {
            if let Some(&n) = rows.number.get(&target) {
                if self.reveal {
                    let mut first = n;
                    let mut last = n;
                    while layout.automation.contains(&(first - 1)) {
                        first -= 1;
                    }
                    while layout.automation.contains(&(last + 1)) {
                        last += 1;
                    }
                    if f32::from(last - first + 1) * layout.height > viewport {
                        first = n;
                        last = n;
                    }
                    let next = top
                        .min(layout.offset(first))
                        .max(layout.offset(last + 1) - viewport);
                    if *top != next {
                        self.arrangement_top.get_or_insert(*top);
                        *top = next;
                    }
                }
            } else {
                self.armed = false;
                self.unfocus();
            }
        }
        self.reveal = false;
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
    pub(super) fn add_automation_curve(&mut self, d: &Pages) {
        let id = d.playlist.next_curve_id();
        if self.edit(json!({"op":"add_automation","id":id})) {
            self.show_pane(Pane::Playlist);
            self.editor.playlist.selected.clear();
            let panel = &mut self.editor.playlist.automation;
            panel.hidden = false;
            panel.added = Some(id);
        }
    }

    pub(crate) fn open_automation(&mut self, track: String, parameter: String) {
        if self.editor.track != track {
            self.select_track(&track);
        }
        let panel = &mut self.editor.playlist.automation;
        panel.hidden = false;
        panel.reveal = true;
        let pages = self.song.as_ref().and_then(|s| s.pages.as_ref());
        if let Some(id) = pages.and_then(|d| d.playlist.linked_curve(&track, &parameter)) {
            panel.focus("", id);
        } else {
            let row = format!("{track}/{parameter}");
            if !pages.is_some_and(|d| d.view.playlist_order.contains(&row)) {
                panel.drafts.insert(row);
            }
            panel.focus(&track, &parameter);
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn automation_armed(&self) -> bool {
        self.editor.playlist.automation.armed
    }

    pub(in crate::editor) fn automation_open(&self) -> bool {
        !self.editor.playlist.automation.hidden
    }

    pub(in crate::editor) fn toggle_automation(&mut self, d: &Pages) {
        if self.gesture.is_some() {
            return;
        }
        self.playlist_cancel();
        let track = self.editor.track.clone();
        let panel = &mut self.editor.playlist.automation;
        panel.unfocus();
        panel.hidden = !panel.hidden;
        panel.reveal = !panel.hidden;
        if panel.hidden {
            panel.armed = false;
        } else if let Some(parameter) = d
            .playlist
            .automation
            .get(&track)
            .and_then(|lanes| lanes.keys().next())
            .cloned()
            .or_else(|| {
                panel.drafts.iter().find_map(|row| {
                    let (id, key) = row.split_once('/')?;
                    (id == track).then(|| key.to_owned())
                })
            })
        {
            panel.focus(&track, &parameter);
        }
    }

    pub(in crate::editor) fn record_automation_option(&mut self, ui: &mut Ui, d: &Pages) {
        let response = ui
            .add_enabled(
                self.gesture.is_none(),
                Checkbox::new(
                    &mut self.editor.playlist.automation.armed,
                    "Record automation",
                ),
            )
            .on_hover_text("Record mixer and plug-in control changes during playback");
        self.pages
            .probe("item-record-automation", response.rect.center());
        if response.changed() {
            if self.automation_armed() && !self.automation_open() {
                self.toggle_automation(d);
            }
            ui.close_menu();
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
        let pressed = |key, held| {
            ui.input(|i| {
                i.events.iter().any(|event| {
                    matches!(event, Event::Key {
                    key:k, pressed:true, repeat:false, modifiers, ..
                } if *k == key && *modifiers == held)
                })
            })
        };
        if pressed(Key::A, Modifiers::NONE) {
            self.toggle_automation(d);
            return;
        }
        if !self.automation_open() || !self.editor.playlist.automation.focused {
            return;
        }
        if self.active_pane() == Some(Pane::Playlist)
            && (pressed(Key::ArrowUp, Modifiers::ALT) || pressed(Key::ArrowDown, Modifiers::ALT))
        {
            if let Some(id) = self.editor.playlist.automation.target_row() {
                self.playlist_move_track(d, &id, pressed(Key::ArrowDown, Modifiers::ALT));
            }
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
        owner: &str,
        key: &str,
    ) -> Option<ControlTarget> {
        if owner.is_empty() {
            return Some(ControlTarget::automation_curve());
        }
        match philoop_music::parameter::resolve(&d.score, owner, key).ok()? {
            Some(p) => Some(p),
            None => {
                let track = d.view.tracks.iter().find(|t| t.id == owner);
                self.pact_automation(s, d, track, key)
            }
        }
    }

    pub(super) fn curve_input(&self, ui: &Ui, v: &View, items: &[Item]) -> bool {
        let st = &self.editor.playlist;
        if st.automation.drag.is_some() {
            return true;
        }
        if st.drag.is_some() || !matches!(st.tool, Tool::Draw | Tool::Paint) {
            return false;
        }
        ui.input(|i| {
            let Some(at) = i
                .pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos())
            else {
                return false;
            };
            if !v.grid.contains(at)
                || !v.over_automation(at)
                || i.pointer.middle_down()
                || i.modifiers.command
                || i.modifiers.ctrl
            {
                return false;
            }
            let track = v.track(at.y);
            let tick = v.tick(at.x);
            if let Some(item) = items
                .iter()
                .find(|item| item.track == track && item.span[0] <= tick && tick < item.span[1])
            {
                let r = v.clip(track, item.span);
                if at.y <= r.top() + HEAD {
                    return false;
                }
                if at.y >= r.bottom() - 8.
                    && clip_edge(r, at, self.editor.allow_left_resize).is_some()
                {
                    return false;
                }
            }
            true
        })
    }

    pub(super) fn automation_rows(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        v: &View,
        grid: &Response,
        curve_input: bool,
    ) {
        if v.layout.automation.is_empty() {
            return;
        }
        let shortcut = self.automation_shortcut(ui);
        let viewport = v.heads.union(v.grid);
        for &n in v.layout.automation.range(v.tracks()) {
            let rows = &self.editor.playlist.rows;
            let Some(row_id) = rows.id(n).map(str::to_owned) else {
                continue;
            };
            let Some((id, parameter)) = row_id.split_once('/') else {
                continue;
            };
            let track = rows.strips.get(id).map(|&i| &d.view.tracks[i]);
            let color = ac::color(d, &row_id);
            let y = v.y(n);
            let header = v.header(n);
            let row = rect(
                header.left(),
                y,
                v.grid.right() - header.left(),
                v.layout.height,
            );
            let shown = row.intersect(viewport);
            if !shown.is_positive() {
                continue;
            }
            let cached = self.editor.playlist.automation.targets.get(&row_id);
            let param = if let Some(cached) = cached {
                cached.clone()
            } else if let Some(control) = self.automation_control(s, d, id, parameter) {
                let control = std::sync::Arc::new(control);
                self.editor
                    .playlist
                    .automation
                    .targets
                    .insert(row_id.clone(), control.clone());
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
                && lane_ui.rect_contains_pointer(header)
                && self.gesture.is_none()
                && self.editor.playlist.drag.is_none()
            {
                self.editor.playlist.automation.focus(id, parameter);
            }
            let band = Band {
                grid,
                curve_input,
                track: id,
                owner: track.map_or("Master", |t| t.name.as_str()),
                parameter,
                header,
                area: Rect::from_min_max(pos2(v.grid.left(), y), row.max),
                color,
                param: &param,
                view: v,
            };
            band.show(self, &mut lane_ui, s, d, shortcut);
        }
    }
}

struct Band<'a> {
    grid: &'a Response,
    curve_input: bool,
    track: &'a str,
    owner: &'a str,
    parameter: &'a str,
    header: Rect,
    area: Rect,
    color: Color32,
    param: &'a ControlTarget,
    view: &'a View,
}

impl Band<'_> {
    fn probe(&self, app: &mut Studio, id: &str, at: Pos2) {
        let owner = if self.track.is_empty() {
            "curve"
        } else {
            self.track
        };
        app.pages
            .probe(&format!("{id}-{owner}-{}", self.parameter), at);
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

    fn title(
        &self,
        app: &mut Studio,
        ui: &Ui,
        header: &Response,
        layout: &TrackHeader,
        saved: bool,
    ) {
        let mut title = layout.title;
        title.max.x -= 18.;
        let p = ui.painter().with_clip_rect(title);
        let standalone = self.track.is_empty();
        let name = if standalone {
            format!("Automation {}", self.parameter)
        } else {
            self.owner.to_owned()
        };
        layout.name(&p, ph::BEZIER_CURVE, self.color, &name, WHITE);
        if standalone {
            app.pages
                .probe(&format!("curve-title-{}", self.parameter), title.center());
        } else {
            self.probe(app, "automation-owner", title.center());
        }
        if ui.rect_contains_pointer(title) {
            if standalone {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
                app.hint("Drag to reorder this automation track");
            } else {
                if header.clicked() && app.gesture.is_none() {
                    app.editor.playlist.selected.clear();
                    app.select_track(self.track);
                    app.show_pane(Pane::Mixer);
                    app.editor.playlist.automation.reveal = true;
                }
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                app.hint(format!(
                    "Show {} in the Mixer   Drag to reorder",
                    self.owner
                ));
            }
        }
        if !saved
            && self
                .button(
                    app,
                    ui,
                    Self::menu_slot(layout),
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

    fn menu_slot(layout: &TrackHeader) -> Rect {
        rect(
            layout.title.right() - 18.,
            layout.title.top(),
            18.,
            layout.title.height(),
        )
    }

    fn actions(
        &self,
        app: &mut Studio,
        ui: &Ui,
        lane: &Lane,
        layout: &TrackHeader,
        compatible: bool,
        saved: bool,
    ) -> Option<Shortcut> {
        let present = !lane.points.is_empty() || !lane.clips.is_empty();
        if !saved && !compatible {
            return None;
        }
        let stepped = self.param.mode() == Mode::Step;
        let slot = if saved {
            Self::menu_slot(layout)
        } else {
            layout.light
        };
        let more = self.button(
            app,
            ui,
            slot,
            "automation-more",
            ph::CARET_DOWN,
            "Set the curve shape or edit all clips on this track",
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
                    "Copy all clips",
                    "Ctrl+C",
                    Shortcut::Copy,
                    present,
                ),
                (
                    "automation-cut",
                    "Cut all clips",
                    "Ctrl+X",
                    Shortcut::Cut,
                    present,
                ),
                (
                    "automation-paste",
                    "Replace clips from clipboard",
                    "Ctrl+V",
                    Shortcut::Paste,
                    compatible,
                ),
                (
                    "automation-delete",
                    "Delete automation",
                    "Ctrl+Del",
                    Shortcut::Clear,
                    saved,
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

    fn clips(
        &self,
        app: &mut Studio,
        ui: &mut Ui,
        s: &Song,
        key: &Target<'_>,
        lane: &Lane,
        color: Color32,
    ) {
        let v = self.view;
        let mut area = self.area;
        area.min.y += 1. + HEAD;
        area.max.y -= 1.;
        let panel = &app.editor.playlist.automation;
        let drag = panel
            .drag
            .as_ref()
            .filter(|_| panel.active(self.track, self.parameter));
        let at = drag.map(|drag| drag.press).or_else(|| {
            ui.input(|i| {
                i.pointer
                    .press_origin()
                    .or_else(|| i.pointer.interact_pos())
            })
        });
        let hit = at.filter(|p| self.curve_input && self.area.contains(*p) && v.grid.contains(*p));
        let plot = area.shrink2(vec2(0., 5.));
        let tick = hit.map(|p| v.tick(p.x));
        let clips = lane.clips(s.meter.bar());
        let under = if let Some(drag) = drag {
            drag.clip.clone()
        } else {
            hit.and_then(|p| {
                let t = v.tick(p.x);
                let inside = clips
                    .iter()
                    .find(|c| c.tick as f64 <= t && t < (c.tick + c.length) as f64);
                let end_point = clips.iter().find(|c| {
                    let end = c.tick + c.length;
                    (v.x(end as f64) - p.x).abs() < 5.
                        && c.source
                            .points
                            .binary_search_by_key(&(c.offset + c.length), |p| p.0)
                            .is_ok_and(|i| (key.y(plot, c.source.points[i].1) - p.y).abs() <= 7.)
                });
                end_point.or(inside).map(|c| c.id.clone())
            })
        };
        self.probe(app, "automation-plot-top", plot.center_top());
        self.probe(app, "automation-plot-bottom", plot.center_bottom());
        let mut gap = [0, u64::MAX];
        for clip in clips.iter() {
            let bounds = [clip.tick, clip.tick + clip.length];
            if let Some(t) = tick {
                if bounds[1] as f64 <= t {
                    gap[0] = bounds[1];
                }
                if bounds[0] as f64 > t {
                    gap[1] = gap[1].min(bounds[0]);
                }
            }
            let span = Rect::from_x_y_ranges(
                v.x(bounds[0] as f64)..=v.x(bounds[1] as f64),
                area.y_range(),
            );
            let visible = span.intersect(area);
            if !visible.is_positive() {
                continue;
            }
            let graph = Graph {
                view: v,
                area: visible,
                key,
                color: if clip.mute { QUIET } else { color },
                base: self.param.base,
                clip: Some(clip),
                bounds,
                lane,
            };
            let mut part = clip.visible_lane(lane.mode);
            part.bypass = clip.mute || lane.bypass;
            graph.show(
                app,
                ui,
                s,
                &part,
                self.grid,
                under.as_ref() == Some(&clip.id),
            );
        }
        if under.is_none() && hit.is_some() && gap[0] < gap[1] {
            let mut visible = area;
            visible.min.x = visible.min.x.max(v.x(gap[0] as f64));
            visible.max.x = visible.max.x.min(v.x(gap[1] as f64));
            let graph = Graph {
                view: v,
                area: visible,
                key,
                color,
                base: self.param.base,
                clip: None,
                bounds: gap,
                lane,
            };
            graph.show(
                app,
                ui,
                s,
                &Lane {
                    mode: lane.mode,
                    ..Lane::default()
                },
                self.grid,
                true,
            );
        } else if clips.is_empty() {
            let tip = "Click to place a clip · Drag to draw a ramp";
            ui.painter().label(
                area.left_center() + vec2(14., -5.),
                Align2::LEFT_CENTER,
                tip,
                12.,
                QUIET,
            );
        }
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
        let layout = TrackHeader::new(head);
        let key = Target {
            track: self.track,
            parameter: self.parameter,
            control: param,
        };
        let empty = Lane {
            mode: param.mode(),
            ..Lane::default()
        };
        let standalone = self.track.is_empty();
        let stored = if standalone {
            &d.playlist.curves[self.parameter].lane
        } else {
            d.playlist
                .automation
                .get(self.track)
                .and_then(|m| m.get(self.parameter))
                .unwrap_or(&empty)
        };
        let preview = if standalone {
            app.curve_preview(d, self.parameter)
        } else {
            app.automation_samples(self.track, self.parameter)
                .filter(|points| !points.is_empty())
                .map(|points| param.record(Some(stored), points))
        };
        let lane = preview.as_ref().unwrap_or(stored);
        let present = !lane.points.is_empty() || !lane.clips.is_empty();
        let row_id = format!("{}/{}", self.track, self.parameter);
        let saved = ac::row_lane(d, &row_id).is_some();
        let header = ui.interact(
            head.intersect(ui.clip_rect()),
            ui.id().with("automation-header"),
            Sense::click_and_drag(),
        );
        layout.paint(&p, self.color, focused, header.hovered());
        self.probe(
            app,
            "automation-header",
            layout.title.left_center() + vec2(41., 0.),
        );
        if saved {
            if header.drag_started_by(PointerButton::Primary) {
                app.editor.playlist.header_drag = Some(row_id.clone());
            }
            header.context_menu(|ui| {
                if ui.button("Delete automation").clicked() {
                    key.delete(app);
                    ui.close_menu();
                }
                app.playlist_row_menu(ui, d, &row_id);
            });
        } else if header.hovered() {
            app.hint("Place a clip to save this automation track");
        }
        self.title(app, ui, &header, &layout, saved);

        let compatible = app
            .editor
            .playlist
            .automation
            .copied
            .as_ref()
            .is_some_and(|(source, _)| source.compatible(param));
        let mut cmd = self
            .actions(app, ui, lane, &layout, compatible, saved)
            .or(shortcut.filter(|_| focused));
        let recording = preview.is_some();
        let color = if recording {
            controls::RED
        } else if lane.bypass {
            QUIET
        } else {
            ink
        };
        let level = lane
            .value(app.position_tick(d))
            .filter(|_| !lane.bypass)
            .unwrap_or(param.base);
        if saved || !compatible {
            let enabled = present && !recording;
            let lit = controls::Light::new(present && !lane.bypass)
                .enabled(enabled)
                .show_padded(ui, ui.id().with("automation-bypass"), layout.light, 2.5);
            if enabled {
                self.probe(app, "automation-bypass", layout.light.center());
                let (action, detail) = if lane.bypass {
                    ("Re-enable automation", "Follow the curve")
                } else {
                    (
                        "Bypass automation",
                        "Keep the curve and use the manual value",
                    )
                };
                lit.response
                    .widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, action));
                if lit.response.hovered() {
                    app.hint(action);
                }
                lit.response.on_hover_text(format!("{action}\n{detail}"));
                if lit.toggle {
                    cmd = Some(Shortcut::Bypass);
                }
            }
        }

        let mut detail = layout.detail.shrink2(vec2(5., 0.));
        let mut label_color = WHITE;
        let label = if standalone {
            let links = app.curve_links(ui, d, self.parameter, layout.detail);
            if links.hovered() {
                label_color = ACCENT;
            }
            let count = d.playlist.curves[self.parameter].targets.len();
            if count == 0 {
                format!("{}  Unlinked", ph::LINK)
            } else {
                format!("{}  Links  {count}", ph::LINK)
            }
        } else {
            if ui.rect_contains_pointer(layout.detail) {
                let source = param.source.as_deref().unwrap_or("Mixer");
                app.hint(format!(
                    "{} · {source} · {} · {}   Right-click for menu",
                    self.owner,
                    param.name,
                    key.label(level)
                ));
            }
            param.name.clone()
        };
        let value = if standalone && !present {
            if d.playlist.curves[self.parameter].targets.is_empty() {
                ph::PLUS.into()
            } else {
                String::new()
            }
        } else {
            key.label(level)
        };
        let value_rect = p.with_clip_rect(detail).text(
            detail.right_center(),
            Align2::RIGHT_CENTER,
            &value,
            FontId::proportional(11.),
            color,
        );
        detail.max.x = (value_rect.left() - 4.).max(detail.left());
        let p_detail = p.with_clip_rect(detail);
        let mut at = detail.left_center();
        if let Some(source) = &param.source {
            if detail.height() >= 25. {
                elide(
                    &p_detail,
                    at - vec2(0., 6.),
                    source,
                    10.,
                    detail.width(),
                    QUIET,
                );
                at.y += 6.;
            }
        }
        elide(&p_detail, at, &label, 11., detail.width(), label_color);
        p.block(layout.meter, 1, rgb(0x0c0d0f));
        if present {
            let mut bar = layout.meter.shrink(1.);
            bar.min.y = key.y(bar, level).clamp(bar.top(), bar.bottom() - 2.);
            p.block(bar, 1, color);
        }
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
                        next.set_mode(if next.mode == Mode::Step {
                            Mode::Linear
                        } else {
                            Mode::Step
                        });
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
                Some(Shortcut::Clear) if saved => {
                    key.delete(app);
                    app.editor.playlist.automation.selected = None;
                }
                Some(Shortcut::Cut | Shortcut::Copy) if present => {
                    app.editor.playlist.automation.copied = Some((param.clone(), lane.clone()));
                    app.status = "Automation copied".into();
                    if cmd == Some(Shortcut::Cut) {
                        if !standalone {
                            app.editor.playlist.automation.drafts.insert(row_id);
                        }
                        key.save(app, &empty);
                        app.editor.playlist.automation.selected = None;
                    }
                }
                Some(Shortcut::Delete) => {
                    if let Some((id, tick)) = app.editor.playlist.automation.selected.take() {
                        if let Some(clip) = lane.clips(s.meter.bar()).iter().find(|c| c.id == id) {
                            let mut source = clip.visible_lane(lane.mode);
                            source.remove(tick);
                            key.save_points(app, lane, s.meter.bar(), Some(clip), source);
                        }
                    }
                }
                _ => {}
            }
        }
        self.probe(app, "automation-grid", self.area.center());
        self.clips(app, ui, s, &key, lane, color);
        p.block(
            rect(
                self.area.left(),
                self.area.bottom() - 1.,
                self.area.width(),
                1.,
            ),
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
    clip: Option<&'a AutomationClip>,
    lane: &'a Lane,
    bounds: [u64; 2],
    view: &'a View,
    area: Rect,
    key: &'a Target<'a>,
    color: Color32,
    base: f64,
}

impl Graph<'_> {
    fn plot(&self) -> Rect {
        self.area.shrink2(vec2(0., 5.))
    }

    fn pos(&self, (tick, value): (u64, f64)) -> Pos2 {
        pos2(self.view.x(tick as f64), self.key.y(self.plot(), value))
    }

    fn point(&self, at: Pos2, unit: Option<u64>, alt: bool) -> (u64, f64) {
        (
            nearest(self.view.tick(at.x), unit).clamp(self.bounds[0], self.bounds[1]),
            self.key.value(self.plot(), at.y, alt),
        )
    }

    /// Cropping may interpolate an endpoint where there is no editable point.
    fn authored(&self, tick: u64) -> bool {
        let Some(c) = self.clip else { return true };
        if !self.bounds.contains(&tick) {
            return true;
        }
        let local = c.offset + (tick - c.tick);
        c.source
            .points
            .binary_search_by_key(&local, |p| p.0)
            .is_ok()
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
            .filter(|(_, p)| self.authored(p.0))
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

    fn show(
        &self,
        app: &mut Studio,
        ui: &mut Ui,
        s: &Song,
        lane: &Lane,
        response: &Response,
        interactive: bool,
    ) {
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
        let drawing = app.editor.playlist.tool == Tool::Paint;
        let selected = |app: &Studio| {
            app.editor
                .playlist
                .automation
                .active(self.key.track, self.key.parameter)
        };
        if interactive
            && !app.editing_paused()
            && !app.editor.playlist.automation.hidden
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
                    self.key
                        .save_points(app, self.lane, s.meter.bar(), self.clip, next);
                }
            } else if let Some(at) = pointer {
                if pressed && response.is_pointer_button_down_on() {
                    app.editor.playlist.selected.clear();
                    if !self.key.track.is_empty() {
                        app.select_track(self.key.track);
                    }
                    let panel = &mut app.editor.playlist.automation;
                    panel.focus(self.key.track, self.key.parameter);
                    let kind = if drawing {
                        DragKind::Paint(lane.clone(), None)
                    } else if self.clip.is_none() {
                        let mut point = self.point(at, unit, alt);
                        point.0 = floor(self.view.tick(at.x), unit)
                            .clamp(self.bounds[0], self.bounds[1] - 1);
                        DragKind::New(point)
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
                        clip: self.clip.map(|c| c.id.clone()),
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
                            DragKind::New(first) => {
                                next.set(first.0, first.1);
                                if delta.x.abs() < STILL {
                                    point = *first;
                                } else {
                                    next.set(point.0, point.1);
                                }
                                select = Some(point.0);
                            }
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
                                point.0 = floor(self.view.tick(at.x), unit).clamp(
                                    self.bounds[0],
                                    self.bounds[1] - u64::from(self.clip.is_none()),
                                );
                                if *last != Some(point) {
                                    painted.paint(last.unwrap_or(point), point, unit);
                                    *last = Some(point);
                                }
                                next = painted.clone();
                                next.points
                                    .retain(|p| p.0 >= self.bounds[0] && p.0 <= self.bounds[1]);
                                next.bends.retain(|t, _| {
                                    next.points
                                        .last()
                                        .is_some_and(|p| *t >= self.bounds[0] && *t < p.0)
                                });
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
                            panel.selected = select.map(|t| {
                                (
                                    self.clip
                                        .map_or_else(|| self.lane.next_clip_id(), |c| c.id.clone()),
                                    t,
                                )
                            });
                            if next != *lane {
                                self.key.save_points(
                                    app,
                                    self.lane,
                                    s.meter.bar(),
                                    self.clip,
                                    next.clone(),
                                );
                            }
                        }
                        edit = Some(next);
                    }
                }
                if hover.is_none() && response.hovered() {
                    let mut point = self.point(at, unit, alt);
                    if drawing {
                        point.0 = floor(self.view.tick(at.x), unit).clamp(
                            self.bounds[0],
                            self.bounds[1] - u64::from(self.clip.is_none()),
                        );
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
        let lane = edit.as_ref().unwrap_or(lane);
        let mut draw_area = self.area;
        if self.clip.is_none() {
            let Some(mut point) = hover else { return };
            if edit.is_none() {
                if let Some(at) = pointer {
                    point.0 =
                        floor(self.view.tick(at.x), unit).clamp(self.bounds[0], self.bounds[1] - 1);
                }
            }
            let first = lane.points.first().copied().unwrap_or(point);
            let last = lane.points.last().copied().unwrap_or(point);
            let end = if first.0 == last.0 {
                first.0.saturating_add(s.meter.bar())
            } else {
                last.0
            };
            draw_area.min.x = draw_area.min.x.max(self.view.x(first.0 as f64));
            draw_area.max.x = draw_area.max.x.min(self.view.x(end as f64));
            let ghost = ui.painter().with_clip_rect(self.view.grid);
            let mut outline = draw_area;
            outline.min.y -= HEAD;
            ghost.block(outline, 2, self.color.gamma_multiply(0.12));
            ghost.outline(outline, 2, self.color.gamma_multiply(0.85));
            if edit.is_none() {
                let y = self.pos(point).y;
                ghost.rule(
                    pos2(draw_area.left(), y),
                    pos2(draw_area.right(), y),
                    self.color,
                );
                app.hint("Click to place an automation clip · Drag to draw a ramp");
                return;
            }
        }
        let p = ui.painter().with_clip_rect(draw_area);
        let highlighted = interactive || selected(app);
        if !lane.points.is_empty() {
            let y = self.key.y(self.plot(), self.key.neutral());
            p.rule(
                pos2(self.area.left(), y),
                pos2(self.area.right(), y),
                WHITE.gamma_multiply(0.12),
            );
        }
        self.curve(&p, lane, highlighted, draw_area);
        if selected(app) {
            if let Some((id, tick)) = &app.editor.playlist.automation.selected {
                if self.clip.is_some_and(|c| c.id == *id) {
                    if let Ok(i) = lane.points.binary_search_by_key(tick, |p| p.0) {
                        p.circle_filled(self.pos(lane.points[i]), 3., WHITE);
                    }
                }
            }
        }
        if let Some(point) = hover {
            let tip = if drawing {
                "Paint · Alt for freehand"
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
            let p = ui.painter().with_clip_rect(self.view.grid);
            let w = (label.chars().count() as f32 * 7. + 14.).max(50.);
            let left = (at.x + 10.).min(self.view.grid.right() - w);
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

    fn curve(&self, p: &Painter, lane: &Lane, highlighted: bool, area: Rect) {
        let v = self.view;
        let start = v.tick(area.left()) as u64;
        let end = v.tick(area.right()).ceil() as u64;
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
        let mut handles = p.clone();
        handles.set_clip_rect(area.expand2(vec2(5., 0.)).intersect(self.view.grid));
        let p = &handles;
        let mut last_x = f32::NEG_INFINITY;
        for &point in visible {
            let pos = self.pos(point);
            if pos.x - last_x >= 5. && self.authored(point.0) {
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
