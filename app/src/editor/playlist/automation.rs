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
        curve_y(self.control, area, value)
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
        row: Option<u16>,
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
        let placement = match &edit {
            ClipEdit::Add { id, .. } if row.is_some() => Some(ClipEdit::Row {
                id: id.clone(),
                row,
            }),
            _ => None,
        };
        let updated = lane.edit_clip(bar, edit).and_then(|next| match placement {
            Some(edit) => next.edit_clip(bar, edit),
            None => Ok(next),
        });
        match updated {
            Ok(next) => self.save(app, &next),
            Err(error) => app.status = error.to_string(),
        }
    }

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

    fn compatible(&self, app: &Studio) -> bool {
        app.editor
            .playlist
            .automation
            .copied
            .as_ref()
            .is_some_and(|(source, _)| source.compatible(self.control))
    }

    fn menu(&self, app: &mut Studio, ui: &mut Ui, lane: &Lane, saved: bool) -> Option<Shortcut> {
        let compatible = self.compatible(app);
        let present = !lane.points.is_empty() || !lane.clips.is_empty();
        let stepped = self.control.mode() == Mode::Step;
        let mut cmd = None;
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
                if !saved {
                    continue;
                }
                ui.separator();
            }
            let item = ui.add_enabled(enabled, Button::new(text).shortcut_text(shortcut));
            self.probe(app, id, item.rect.center());
            if item.clicked() {
                cmd = Some(key);
            }
        }

        cmd
    }

    fn apply(&self, app: &mut Studio, s: &Song, lane: &Lane, saved: bool, cmd: Option<Shortcut>) {
        let present = !lane.points.is_empty() || !lane.clips.is_empty();
        if app.gesture.is_none()
            && !app.editing_paused()
            && !app.reloading
            && !app.pages.needs_refresh
        {
            match cmd {
                Some(Shortcut::ToggleMode) if present => {
                    let mut next = lane.clone();
                    next.set_mode(if next.mode == Mode::Step {
                        Mode::Linear
                    } else {
                        Mode::Step
                    });
                    self.save(app, &next);
                }
                Some(Shortcut::Paste) if self.compatible(app) => {
                    if let Some((_, copied)) = app.editor.playlist.automation.copied.clone() {
                        if copied != *lane {
                            self.save(app, &copied);
                        }
                    }
                }
                Some(Shortcut::Clear) if saved => {
                    self.delete(app);
                    app.editor.playlist.automation.selected = None;
                }
                Some(Shortcut::Cut | Shortcut::Copy) if present => {
                    app.editor.playlist.automation.copied =
                        Some((self.control.clone(), lane.clone()));
                    app.status = "Automation copied".into();
                    if cmd == Some(Shortcut::Cut) {
                        if let Some(d) = s.pages.as_ref().filter(|_| !self.track.is_empty()) {
                            let row_id = format!("{}/{}", self.track, self.parameter);
                            let card = d.playlist.card_number(&format!("automation:{row_id}"));
                            let drafts = &mut app.editor.playlist.automation.drafts;
                            drafts.insert(row_id, (card, 0));
                        }
                        self.save(
                            app,
                            &Lane {
                                mode: self.control.mode(),
                                ..Lane::default()
                            },
                        );
                        app.editor.playlist.automation.selected = None;
                    }
                }
                Some(Shortcut::Delete) => {
                    if let Some((id, tick)) = app.editor.playlist.automation.selected.take() {
                        if let Some(clip) = lane.clips(s.meter.bar()).iter().find(|c| c.id == id) {
                            let mut source = clip.visible_lane(lane.mode);
                            source.remove(tick);
                            self.save_points(app, lane, s.meter.bar(), Some(clip), source, None);
                        }
                    }
                }
                _ => {}
            }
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
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) hidden: bool,
    /// Automation without a point yet and its place in the picker: right above
    /// the card with the first number, the latest highest. Cut automation has 0
    /// and stays where its card was.
    pub(super) drafts: BTreeMap<String, (u64, u64)>,
    targets: BTreeMap<String, std::sync::Arc<ControlTarget>>,
    target: Option<(String, String)>,
    added: Option<String>,
    copied: Option<(ControlTarget, Lane)>,
    drag: Option<PointDrag>,
    pub(super) focused: bool,
    selected: Option<(String, u64)>,
    armed: bool,
    reveal: bool,
    displayed_revision: u64,
}

#[test]
fn previewing_a_saved_curve_retires_only_its_own_draft() -> anyhow::Result<()> {
    let score = json!({
        "tracks":{"loop":{"kind":"audio","name":"Loop","position":0}},
        "playlist":{}
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut pages = Pages::new(score, clock, view)?;
    let mut panel = Panel::default();
    panel.sync(&pages);
    panel.draft(&pages, "loop/gain");
    panel.draft(&pages, "loop/pan");
    let (preview, _) = pages.project(&[json!({
        "path":["playlist","automation"],"value":{"loop":{"gain":{"points":[[0,0.8]]}}}
    })])?;
    panel.sync(&preview);
    assert!(!panel.drafts.contains_key("loop/gain"));
    assert!(panel.drafts.contains_key("loop/pan"));
    assert_eq!(preview.view.picker.automation, ["automation:loop/gain"]);
    Ok(())
}

impl Panel {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    fn sync(&mut self, d: &Pages) {
        if self.displayed_revision == d.picker_revision {
            return;
        }
        self.displayed_revision = d.picker_revision;
        self.targets.clear();
        self.drafts.retain(|row, _| {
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

    /// Add a draft on top of the picker, unless the row already is one.
    fn draft(&mut self, d: &Pages, row: &str) -> bool {
        let new = !self.drafts.contains_key(row);
        if new {
            let top = d.playlist.picker.values().copied().max().unwrap_or(0);
            let last = self.drafts.values().map(|place| place.1).max().unwrap_or(0);
            self.drafts.insert(row.into(), (top, last + 1));
        }
        new
    }

    fn dismiss(&mut self, track: &str, parameter: &str) {
        let row = format!("{track}/{parameter}");
        self.drafts.remove(&row);
        self.targets.remove(&row);
        if self.active(track, parameter) {
            self.unfocus();
        }
    }

    pub(super) fn unfocus(&mut self) {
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

    pub(super) fn active(&self, track: &str, parameter: &str) -> bool {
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

    pub(super) fn reveal(&mut self, id: &str, parameter: &str) {
        self.hidden = false;
        self.reveal = true;
        self.focus(id, parameter);
    }
}

impl Studio {
    pub(super) fn draw_curve_source(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        id: &str,
        view: &View,
        lane: &Lane,
    ) {
        let control = ControlTarget::automation_curve();
        let key = Target {
            track: "",
            parameter: id,
            control: &control,
        };
        let grid = view.grid;
        let response = ui.interact(
            grid.expand(4.),
            ui.id().with(("source", id)),
            Sense::click_and_drag(),
        );
        let graph = Graph {
            local: true,
            silent: false,
            clip: None,
            lane,
            bounds: [0, view.tick(grid.right()).round() as u64],
            view,
            area: grid,
            key: &key,
            color: COLORS[4],
            base: control.base,
        };
        let panel = &mut self.editor.playlist.automation;
        let dragging = panel.active("", id) && panel.drag.is_some();
        if dragging
            && ui.input(|i| {
                !i.focused
                    || i.key_pressed(Key::Escape)
                    || (!i.pointer.primary_down() && !i.pointer.primary_released())
            })
        {
            panel.cancel();
        }
        self.pages
            .probe("curve-editor-start", graph.plot().left_center());
        self.pages
            .probe("curve-editor-end", graph.plot().right_center());
        self.pages
            .probe("curve-editor-top", graph.plot().center_top());
        self.pages
            .probe("curve-editor-bottom", graph.plot().center_bottom());
        let interactive = response.hovered() || response.is_pointer_button_down_on() || dragging;
        graph.show(self, ui, s, lane, &response, interactive);
    }

    pub(super) fn sync_automation(&mut self, d: &Pages) {
        let st = &mut self.editor.playlist;
        let panel = &mut st.automation;
        panel.sync(d);
        if let Some(id) = panel.added.take_if(|id| d.playlist.curves.contains_key(id)) {
            panel.reveal("", &id);
            st.rack.arm_curve(Some(format!("/{id}")));
            st.rack.reveal = Some(format!("automation:/{id}"));
            st.tool = Tool::Draw;
        }
        if panel
            .target_row()
            .is_some_and(|row| !panel.drafts.contains_key(&row) && ac::row_lane(d, &row).is_none())
        {
            panel.armed = false;
            panel.unfocus();
        }
        if panel.reveal && st.view.grid.is_positive() {
            panel.reveal = false;
            if let Some(row) = panel.target_row() {
                self.reveal_channel(d, &row, None);
            }
        }
    }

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
        let st = &mut self.editor.playlist;
        let panel = &mut st.automation;
        let pages = self.song.as_ref().and_then(|s| s.pages.as_ref());
        if let Some(id) = pages.and_then(|d| d.playlist.linked_curve(&track, &parameter)) {
            panel.reveal("", id);
        } else {
            let parameter = pages.map_or(parameter.as_str(), |d| {
                d.playlist.stored_parameter(&track, &parameter)
            });
            let row = format!("{track}/{parameter}");
            if pages.is_some_and(|d| !d.view.playlist_order.contains(&row) && panel.draft(d, &row))
            {
                st.rack.reveal = Some(format!("automation:{row}"));
            }
            panel.reveal(&track, parameter);
        }
        st.rack.arm_curve(panel.target_row());
        st.tool = Tool::Draw;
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
        let st = &mut self.editor.playlist;
        let panel = &mut st.automation;
        panel.hidden = !panel.hidden;
        if panel.hidden {
            panel.armed = false;
            panel.reveal = false;
            panel.focused = false;
            panel.selected = None;
            if st.rack.armed.take_if(|id| id.contains('/')).is_none() {
                panel.unfocus();
            }
            return;
        }
        if let Some((id, key)) = panel.target.take() {
            panel.reveal(&id, &key);
        } else if let Some(parameter) = d
            .playlist
            .automation
            .get(&track)
            .and_then(|lanes| lanes.keys().next())
            .cloned()
            .or_else(|| {
                panel.drafts.keys().find_map(|row| {
                    let (id, key) = row.split_once('/')?;
                    (id == track).then(|| key.to_owned())
                })
            })
        {
            panel.reveal(&track, &parameter);
        }
        if panel.focused {
            st.rack.arm_curve(panel.target_row());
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
        let toggle = ui.input(|i| {
            i.events.iter().any(|event| {
                matches!(event, Event::Key {
                    key: Key::A, pressed: true, repeat: false, modifiers, ..
                } if *modifiers == Modifiers::NONE)
            })
        });
        if toggle {
            self.toggle_automation(d);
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

    pub(super) fn curve_control(
        &mut self,
        s: &Song,
        d: &Pages,
        row: &str,
    ) -> Option<Arc<ControlTarget>> {
        if let Some(cached) = self.editor.playlist.automation.targets.get(row) {
            return Some(cached.clone());
        }
        let (owner, key) = row.split_once('/')?;
        let control = Arc::new(self.automation_control(s, d, owner, key)?);
        self.editor
            .playlist
            .automation
            .targets
            .insert(row.into(), control.clone());
        Some(control)
    }

    pub(super) fn rack_automation_menu(&mut self, ui: &mut Ui, s: &Song, d: &Pages, row: &str) {
        self.automation_action(s, d, row, |app, key, lane, saved| {
            let cmd = key.menu(app, ui, lane, saved);
            if cmd.is_some() {
                ui.close_menu();
            } else if !saved {
                let button = ui.button("Close empty channel");
                key.probe(app, "automation-remove", button.rect.center());
                if button.clicked() {
                    app.editor
                        .playlist
                        .automation
                        .dismiss(key.track, key.parameter);
                    ui.close_menu();
                }
            }
            cmd
        });
    }

    fn automation_action(
        &mut self,
        s: &Song,
        d: &Pages,
        row: &str,
        action: impl FnOnce(&mut Studio, &Target<'_>, &Lane, bool) -> Option<Shortcut>,
    ) {
        let Some((track, parameter)) = row.split_once('/') else {
            return;
        };
        let Some(control) = self.curve_control(s, d, row) else {
            return;
        };
        let target = Target {
            track,
            parameter,
            control: &control,
        };
        let stored = ac::row_lane(d, row);
        let empty = Lane {
            mode: control.mode(),
            ..Lane::default()
        };
        let lane = stored.unwrap_or(&empty);
        let cmd = action(self, &target, lane, stored.is_some());
        target.apply(self, s, lane, stored.is_some(), cmd);
    }

    fn curve_input(&self, ui: &Ui, d: &Pages, v: &View, items: &[Item]) -> Option<(u16, String)> {
        let st = &self.editor.playlist;
        if let Some(drag) = &st.automation.drag {
            let row = st.automation.target_row()?;
            return (!row.starts_with('/')).then(|| (v.track(drag.press.y), row));
        }
        if st.drag.is_some() || !matches!(st.tool, Tool::Draw | Tool::Paint) {
            return None;
        }
        ui.input(|i| {
            let at = i
                .pointer
                .press_origin()
                .or_else(|| i.pointer.interact_pos())?;
            if !v.grid.contains(at)
                || i.pointer.middle_down()
                || i.modifiers.command
                || i.modifiers.ctrl
            {
                return None;
            }
            let n = v.track(at.y);
            let tick = v.tick(at.x);
            if let Some(item) = items
                .iter()
                .rev()
                .find(|item| item.track == n && item.span[0] <= tick && tick < item.span[1])
            {
                let Pick::Automation(row, _) = &item.pick else {
                    return None;
                };
                if row.starts_with('/') {
                    return None;
                }
                let r = v.clip(n, item.span);
                if at.y <= r.top() + HEAD
                    || (at.y >= r.bottom() - 8.
                        && clip_edge(r, at, self.editor.allow_left_resize).is_some())
                {
                    return None;
                }
                return Some((n, row.clone()));
            }
            if usize::from(n) > LANES {
                return None;
            }
            for item in items
                .iter()
                .rev()
                .filter(|i| i.track == n && (v.x(i.span[1]) - at.x).abs() < 5.)
            {
                let Pick::Automation(row, id) = &item.pick else {
                    continue;
                };
                if row.starts_with('/') {
                    continue;
                }
                let Some(control) = st.automation.targets.get(row) else {
                    continue;
                };
                let Some(clip) = ac::clip(d, row, id) else {
                    continue;
                };
                let mut plot = v.clip(n, item.span).shrink2(vec2(0., 5.));
                plot.min.y += HEAD;
                if endpoint_hit(&clip, control, v, plot, at) {
                    return Some((n, row.clone()));
                }
            }
            let row = st.rack.armed.as_ref()?;
            (row.contains('/') && st.rows.number.contains_key(row)).then(|| (n, row.clone()))
        })
    }

    pub(super) fn automation_rows(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        v: &View,
        grid: &Response,
        items: &[Item],
    ) -> bool {
        if self.editor.playlist.automation.hidden {
            return false;
        }
        if let Some(cmd) = self.automation_shortcut(ui) {
            if let Some(row) = self.editor.playlist.automation.target_row() {
                self.automation_action(s, d, &row, |_, _, _, _| Some(cmd));
            }
        }
        let input = self.curve_input(ui, d, v, items);
        let inline = input.as_ref().filter(|(_, row)| !row.starts_with('/'));
        let mut bands = BTreeSet::new();
        for item in items {
            if let Pick::Automation(row, _) = &item.pick {
                if v.tracks().contains(&item.track) {
                    bands.insert((item.track, row.clone()));
                }
            }
        }
        if let Some(at) = &input {
            bands.insert(at.clone());
        }
        if self.automation_armed() && self.gesture.is_some() {
            let panel = &self.editor.playlist.automation;
            let rows = &self.editor.playlist.rows;
            let target = panel.target_row();
            for row in panel.drafts.keys().chain(&target) {
                if let Some(n) = rows
                    .position(row, None)
                    .or_else(|| rows.number.get(row).copied())
                {
                    bands.insert((n, row.clone()));
                }
            }
        }
        for (n, row) in bands {
            let Some((track, parameter)) = row.split_once('/') else {
                continue;
            };
            let area = rect(v.grid.left(), v.y(n), v.grid.width(), v.layout.height);
            let shown = area.intersect(v.grid);
            if !shown.is_positive() {
                continue;
            }
            let Some(control) = self.curve_control(s, d, &row) else {
                let panel = &mut self.editor.playlist.automation;
                if panel.active(track, parameter) {
                    panel.armed = false;
                }
                panel.dismiss(track, parameter);
                continue;
            };
            let mut lane_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(("envelope", &row, n))
                    .max_rect(area),
            );
            lane_ui.set_clip_rect(ui.clip_rect().intersect(shown));
            let key = Target {
                track,
                parameter,
                control: &control,
            };
            let empty = Lane {
                mode: control.mode(),
                ..Lane::default()
            };
            let stored = ac::row_lane(d, &row).unwrap_or(&empty);
            let preview = if track.is_empty() {
                self.curve_preview(d, parameter)
            } else {
                self.automation_samples(track, parameter)
                    .map(|samples| control.record(Some(stored), samples))
            };
            let lane = preview.as_ref().unwrap_or(stored);
            let color = if preview.is_some() {
                controls::RED
            } else {
                blend(ac::color(d, &row), WHITE, 0.14)
            };
            let band = Band {
                grid,
                curve_input: inline.is_some_and(|(at, source)| *at == n && source == &row),
                number: n,
                silent: !d.lanes.heard(n),
                default: self.editor.playlist.rows.position(&row, None).unwrap_or(n),
                area,
                view: v,
            };
            key.probe(self, "automation-grid", area.center());
            band.clips(self, &mut lane_ui, s, &key, lane, color);
        }
        inline.is_some()
    }
}

fn curve_y(control: &ControlTarget, area: Rect, value: f64) -> f32 {
    area.bottom() - control.spec.normalize(value) as f32 * area.height()
}

fn endpoint_hit(
    clip: &AutomationClip,
    control: &ControlTarget,
    v: &View,
    plot: Rect,
    at: Pos2,
) -> bool {
    let end = clip.tick + clip.length;
    (v.x(end as f64) - at.x).abs() < 5.
        && clip
            .source
            .points
            .binary_search_by_key(&(clip.offset + clip.length), |p| p.0)
            .is_ok_and(|i| {
                let y = curve_y(control, plot, clip.source.points[i].1);
                (y - at.y).abs() <= 7.
            })
}

struct Band<'a> {
    grid: &'a Response,
    curve_input: bool,
    number: u16,
    silent: bool,
    default: u16,
    area: Rect,
    view: &'a View,
}

impl Band<'_> {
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
            .filter(|_| self.curve_input && panel.active(key.track, key.parameter));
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
        let assigned = |c: &AutomationClip| c.row.unwrap_or(self.default) == self.number;
        let under = if let Some(drag) = drag {
            drag.clip.clone()
        } else {
            hit.and_then(|p| {
                let t = v.tick(p.x);
                let inside = clips
                    .iter()
                    .find(|c| assigned(c) && c.tick as f64 <= t && t < (c.tick + c.length) as f64);
                let end_point = clips
                    .iter()
                    .find(|c| assigned(c) && endpoint_hit(c, key.control, v, plot, p));
                end_point.or(inside).map(|c| c.id.clone())
            })
        };
        key.probe(app, "automation-plot-top", plot.center_top());
        key.probe(app, "automation-plot-bottom", plot.center_bottom());
        let mut gap = [0, u64::MAX];
        let mut occupied = false;
        for clip in clips.iter() {
            let bounds = [clip.tick, clip.tick + clip.length];
            if let Some(t) = tick {
                if bounds[1] as f64 <= t {
                    gap[0] = bounds[1];
                }
                if bounds[0] as f64 > t {
                    gap[1] = gap[1].min(bounds[0]);
                }
                if bounds[0] as f64 <= t && t < bounds[1] as f64 {
                    occupied = true;
                }
            }
            if !assigned(clip) {
                continue;
            }
            let span = Rect::from_x_y_ranges(
                v.x(bounds[0] as f64)..=v.x(bounds[1] as f64),
                area.y_range(),
            );
            let visible = span.intersect(area);
            if !visible.is_positive() {
                continue;
            }
            let silent = clip.mute || self.silent;
            let graph = Graph {
                local: false,
                silent,
                view: v,
                area: visible,
                key,
                color: if silent { QUIET } else { color },
                base: key.control.base,
                clip: Some(clip),
                bounds,
                lane,
            };
            let part = clip.visible_lane(lane.mode);
            graph.show(
                app,
                ui,
                s,
                &part,
                self.grid,
                under.as_ref() == Some(&clip.id),
            );
        }
        if under.is_none() && occupied {
            app.hint("This channel already has automation here on another lane");
        } else if under.is_none() && hit.is_some() && gap[0] < gap[1] {
            let mut visible = area;
            visible.min.x = visible.min.x.max(v.x(gap[0] as f64));
            visible.max.x = visible.max.x.min(v.x(gap[1] as f64));
            let graph = Graph {
                local: false,
                silent: self.silent,
                view: v,
                area: visible,
                key,
                color,
                base: key.control.base,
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
        }
    }
}

struct Graph<'a> {
    local: bool,
    silent: bool,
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
    fn gap(&self) -> bool {
        !self.local && self.clip.is_none()
    }

    fn save(&self, app: &mut Studio, s: &Song, source: Lane, row: Option<u16>) {
        if self.local {
            app.edit(json!({"op":"automation_curve","id":self.key.parameter,"source":source}));
        } else {
            self.key
                .save_points(app, self.lane, s.meter.bar(), self.clip, source, row);
        }
    }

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
        let drawing = !self.local && app.editor.playlist.tool == Tool::Paint;
        let selected = |app: &Studio| {
            let panel = &app.editor.playlist.automation;
            (self.local || panel.focused) && panel.active(self.key.track, self.key.parameter)
        };
        if interactive
            && !app.editing_paused()
            && (self.local || !app.editor.playlist.automation.hidden)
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
                    self.save(app, s, next, None);
                }
            } else if let Some(at) = pointer {
                if pressed && response.is_pointer_button_down_on() {
                    app.editor.playlist.selected.clear();
                    app.editor
                        .playlist
                        .rack
                        .arm_curve(Some(format!("{}/{}", self.key.track, self.key.parameter)));
                    if !self.key.track.is_empty() {
                        app.select_track(self.key.track);
                    }
                    let panel = &mut app.editor.playlist.automation;
                    panel.focus(self.key.track, self.key.parameter);
                    let kind = if drawing {
                        DragKind::Paint(lane.clone(), None)
                    } else if self.local && lane.points.is_empty() {
                        DragKind::New(self.point(at, unit, alt))
                    } else if self.gap() {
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
                                self.save(
                                    app,
                                    s,
                                    next.clone(),
                                    Some(self.view.track(self.area.center().y)),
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
        if self.gap() {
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
        let color = self.color;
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
        if !self.silent {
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
