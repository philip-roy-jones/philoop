use super::*;
use crate::controls::{Knob, GREEN, ORANGE};
use philoop_music::automation::Lane;
use philoop_music::parameter::sampler::Field;
pub(crate) use philoop_music::parameter::EqField;
use philoop_music::parameter::{
    preview_path, resolve, Mixer, Parameter as BoundParameter, Scale, Slot, Strip, Unit,
};
use std::collections::BTreeMap;

pub(super) const AUTOMATED_CONTROL_HINT: &str =
    "Mute its automation clips or use Options > Record automation";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Parameter {
    Track(String, Strip),
    Connection(String, String),
    Mix(String, String),
    Eq(String, usize, EqField),
}

#[derive(Debug, Default)]
struct Movement {
    value: f64,
    points: Vec<(u64, f64)>,
}

impl Movement {
    fn update(&mut self, value: f64, tick: Option<u64>) {
        self.value = value;
        if let Some(tick) = tick {
            self.sample(tick);
        }
    }

    fn sample(&mut self, tick: u64) {
        let n = self.points.len();
        if n > 0 && self.points[n - 1].0 == tick {
            self.points[n - 1].1 = self.value;
        } else if n >= 2
            && self.points[n - 2].1 == self.value
            && self.points[n - 1].1 == self.value
            && self.points[n - 2].0 < self.points[n - 1].0
            && self.points[n - 1].0 < tick
        {
            self.points[n - 1].0 = tick;
        } else {
            self.points.push((tick, self.value));
        }
    }
}

#[derive(Debug)]
enum Source {
    Mixer(Parameter, Movement),
    Controls {
        track: String,
        params: BTreeMap<String, (BoundParameter, Movement)>,
        editor: Option<Win>,
    },
}

#[derive(Debug)]
pub(crate) struct Gesture {
    id: String,
    source: Source,
}

impl Gesture {
    pub(crate) fn webview(&self) -> Option<&Win> {
        match &self.source {
            Source::Controls { editor, .. } => editor.as_ref(),
            _ => None,
        }
    }

    fn new(source: Source) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            source,
        }
    }

    fn mixer(&self, parameter: &Parameter) -> Option<&Movement> {
        match &self.source {
            Source::Mixer(target, movement) if target == parameter => Some(movement),
            _ => None,
        }
    }
}

#[cfg(test)]
impl Gesture {
    pub(crate) fn held(&self) -> (&Parameter, f64) {
        let Source::Mixer(target, movement) = &self.source else {
            panic!("expected a mixer gesture")
        };
        (target, movement.value)
    }
}

pub(crate) struct Ride(Value);

impl Ride {
    pub(crate) fn settle() -> Self {
        Self(json!({"op":"ride","phase":"settle"}))
    }

    pub(crate) fn reject() -> Self {
        Self(json!({"op":"ride","phase":"reject"}))
    }

    pub(crate) fn into_value(self) -> Value {
        self.0
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Control<'a> {
    target: &'a Parameter,
    value: f64,
}

impl Control<'_> {
    pub(crate) fn edit(self) -> Value {
        self.target.edit(self.value)
    }

    pub(crate) fn release(self) -> Ride {
        Ride(self.target.ride("release", self.value))
    }

    pub(crate) fn reject_raw(command: &Value) -> anyhow::Result<()> {
        let has = |key: &str| command.get(key).is_some();
        let mixer = match command["op"].as_str() {
            Some("track") => Strip::ALL
                .iter()
                .any(|field| field.scale().continuous() && has(field.key())),
            Some("connect") => has("gain"),
            Some("track_eq") => EqField::ALL.iter().any(|field| has(field.key())) || has("eq"),
            Some("effect_mix") => true,
            Some("arrange") => command["edits"].as_array().is_some_and(|edits| {
                edits.iter().any(|edit| {
                    let path = &edit["path"];
                    match path[0].as_str() {
                        Some("tracks") => path[2].as_str().is_none_or(|key| {
                            matches!(key, "eq" | "outputs")
                                || Strip::parse(key).is_some_and(|p| p.scale().continuous())
                        }),
                        Some("playlist") => {
                            path[1].is_null()
                                || (path[1] == "fx"
                                    && (path[3].is_null() || path[3] == Slot::Mix.key()))
                        }
                        _ => false,
                    }
                })
            }),
            _ => false,
        };
        anyhow::ensure!(!mixer, "Use a mixer Parameter to change a live control");
        Ok(())
    }
}

impl Parameter {
    fn binding(&self) -> (&str, Mixer<'_>) {
        match self {
            Self::Track(track, field) => (track, Mixer::Track(*field)),
            Self::Connection(track, bus) => (track, Mixer::Output(bus)),
            Self::Mix(track, id) => (track, Mixer::Slot(id, Slot::Mix)),
            Self::Eq(track, i, field) => (track, Mixer::Eq(*i, *field)),
        }
    }

    fn automation(&self) -> (&str, String) {
        let (track, binding) = self.binding();
        (track, binding.key())
    }

    fn find<'a>(
        &self,
        studio: &'a Studio,
        lane: fn(&'a Pages, &str, &str) -> Option<&'a Lane>,
    ) -> Option<&'a Lane> {
        let d = studio.song.as_ref()?.pages.as_ref()?;
        let (track, binding) = self.binding();
        if !d.has_automation(track) {
            return None;
        }
        lane(d, track, &binding.key())
    }

    fn held<'a>(&self, studio: &'a Studio) -> Option<&'a Lane> {
        self.find(studio, Pages::playing)
    }

    pub(super) fn reading(&self, studio: &Studio, base: f64) -> f64 {
        self.held(studio)
            .and_then(|lane| lane.value(studio.automation_tick()?))
            .unwrap_or(base)
    }

    fn path(&self) -> Value {
        let (track, binding) = self.binding();
        binding.path(track)
    }

    fn edit(&self, value: f64) -> Value {
        let (track, binding) = self.binding();
        binding.edit(track, value)
    }

    fn scale(&self) -> Scale {
        self.binding().1.scale()
    }

    pub(super) fn knob<'a>(&self, label: &'a str, value: f64) -> Knob<'a> {
        let scale = self.scale();
        let level = || Knob::level(label, value, scale.min..=scale.max, scale.default);
        match scale.unit {
            Unit::Pan => Knob::pan(label, value),
            Unit::Percent if scale.min < 0. => Knob::stereo_sep(label, value),
            Unit::Hz => Knob::eq_freq(label, value, scale.default),
            Unit::Db => level().format(controls::eq_db_text),
            Unit::Gain => level().format(|v| db(v as f32)),
            _ => level(),
        }
    }

    fn ride(&self, phase: &str, value: f64) -> Value {
        json!({"op":"ride","phase":phase,"edits":[{"path":self.path(),"value":value}]})
    }

    fn control(&self, value: f64) -> Option<Control<'_>> {
        (value.is_finite() && self.scale().continuous()).then(|| Control {
            target: self,
            value: self.scale().clamp(value),
        })
    }

    pub(crate) fn hold(&self, studio: &mut Studio, value: f64) {
        if studio.reloading || studio.pages.needs_refresh || studio.suppressed || studio.opening() {
            return;
        }
        let Some(control) = self.control(value) else {
            studio.cancel_preview();
            return;
        };
        let value = control.value;
        let record = studio.playing() && studio.automation_armed();
        let tick = record.then(|| studio.automation_tick()).flatten();
        if tick.is_some() && studio.gesture.is_none() {
            let (track, parameter) = self.automation();
            studio.open_automation(track.into(), parameter);
        }
        let id = match &mut studio.gesture {
            Some(Gesture {
                id,
                source: Source::Mixer(target, held),
            }) if target == self => {
                if held.value == value {
                    return;
                }
                held.update(value, tick);
                &*id
            }
            previous => {
                let mut held = Movement::default();
                held.update(value, tick);
                &previous
                    .insert(Gesture::new(Source::Mixer(self.clone(), held)))
                    .id
            }
        };
        let mut cmd = self.ride("hold", value);
        cmd["gesture"] = json!(id);
        cmd["preview"] = json!(true);
        studio.send_ride(Ride(cmd));
    }

    pub(crate) fn finish(&self, studio: &mut Studio, initial: f64, value: f64) -> bool {
        {
            let (track, parameter) = self.automation();
            let writing = studio.automation_armed();
            let recording = studio
                .gesture
                .as_ref()
                .and_then(|g| g.mixer(self))
                .is_some_and(|held| !held.points.is_empty());
            if recording || (writing && studio.playing()) {
                let Some(control) = self.control(value).filter(|_| writing) else {
                    studio.cancel_preview();
                    return false;
                };
                let mut points = studio
                    .gesture
                    .as_ref()
                    .and_then(|g| g.mixer(self))
                    .map(|held| held.points.clone())
                    .unwrap_or_default();
                if let Some(tick) = studio.automation_tick().filter(|_| studio.playing()) {
                    points.push((tick, control.value));
                }
                studio.cancel_preview();
                if points.is_empty() {
                    return false;
                }
                let Some(d) = studio.song.as_ref().and_then(|s| s.pages.as_ref()) else {
                    return false;
                };
                let Ok(Some(bound)) = resolve(&d.score, track, &parameter) else {
                    return false;
                };
                let command = record_command(d, track, &bound, &points);
                if !recording {
                    studio.open_automation(track.into(), parameter.clone());
                }
                return studio.edit(command);
            }
            if self.held(studio).is_some() {
                studio.cancel_preview();
                studio.status = AUTOMATED_CONTROL_HINT.into();
                return false;
            }
        }
        let changed = self.control(value).filter(|c| {
            (c.value - initial).abs() >= 1e-9
                && studio
                    .gesture
                    .as_ref()
                    .is_none_or(|held| held.mixer(self).is_some())
        });
        let Some(control) = changed else {
            studio.cancel_preview();
            return false;
        };
        studio.edit(Edit::Control(control))
    }

    pub(super) fn show(&self, studio: &mut Studio, ui: &mut Ui, label: &str, live: Live) {
        let automated = self.find(studio, Pages::lane).is_some();
        if self.held(studio).is_some() || studio.automation_armed() {
            let color = if studio.automation_armed() {
                ORANGE
            } else {
                GREEN
            };
            ui.painter()
                .circle_filled(live.response.rect.right_top() + vec2(-2., 2.), 2.5, color);
        }
        if let Some(hint) = live.hint {
            studio.automation_hint(&hint, automated);
        }
        if live.cancel {
            studio.cancel_preview();
        } else if live.commit {
            self.finish(studio, live.initial, live.value);
        } else if live.changed {
            self.hold(studio, live.value);
        }
        if !live.menu && !live.response.context_menu_opened() {
            return;
        }
        live.response.context_menu(|ui| {
            ui.set_min_width(136.);
            let (track, parameter) = self.automation();
            studio.automation_menu(ui, track, &parameter, automated);
            ui.separator();
            if ui.button("Reset").clicked() {
                self.finish(studio, live.initial, self.scale().default);
                ui.close_menu();
            }
            if ui.button("Copy value").clicked() {
                studio.editor.clipboard.value = Some(live.value);
                ui.close_menu();
            }
            let copied = studio.editor.clipboard.value;
            if ui
                .add_enabled(copied.is_some(), Button::new("Paste value"))
                .clicked()
            {
                if let Some(value) = copied {
                    self.finish(studio, live.initial, value);
                }
                ui.close_menu();
            }
            if ui.button("Type in value…").clicked() {
                studio.editor.type_value = Some(TypeValue::new(self.clone(), label, live.value));
                ui.close_menu();
            }
        });
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TypeValue {
    target: Parameter,
    initial: f64,
    label: String,
    text: String,
    focus: bool,
}

impl TypeValue {
    pub(crate) fn new(target: Parameter, label: &str, initial: f64) -> Self {
        Self {
            text: target.scale().text(initial),
            target,
            initial,
            label: label.to_owned(),
            focus: true,
        }
    }

    pub(super) fn exists(&self, d: &Pages) -> bool {
        let (track, key) = self.target.automation();
        resolve(&d.score, track, &key).is_ok()
    }
}

pub(super) struct ControlChange {
    pub control: BoundParameter,
    pub value: f64,
}

fn record_command(
    d: &Pages,
    track: &str,
    control: &BoundParameter,
    points: &[(u64, f64)],
) -> Value {
    let parameter = &control.spec.key;
    if let Some(id) = d.playlist.linked_curve(track, parameter) {
        let lane = d.playlist.curves[id].record(control, points);
        json!({"op":"automation_curve","id":id,"lane":lane})
    } else {
        let lane = control.record(d.lane(track, parameter), points);
        json!({"op":"automation","track":track,"parameter":parameter,"lane":lane})
    }
}

impl Studio {
    pub(crate) fn automation_value(&self, track: &str, key: &str) -> Option<f64> {
        let d = self.song.as_ref()?.pages.as_ref()?;
        d.playing(track, key)?.value(self.position_tick(d))
    }

    pub(super) fn automate_mute_menu(&mut self, ui: &mut Ui, d: &Pages, track: &str) {
        let saved = d.lane(track, Strip::Mute.key()).is_some()
            || d.playlist.linked_curve(track, Strip::Mute.key()).is_some();
        let item = ui.button(if saved {
            "Edit mute automation"
        } else {
            "Automate mute"
        });
        self.pages
            .probe(&format!("automate-{track}-mute"), item.rect.center());
        if item.clicked() {
            self.open_automation(track.into(), Strip::Mute.key().into());
            ui.close_menu();
        }
        self.control_links(ui, track, Strip::Mute.key(), saved);
    }

    /// Route native controls through the same gesture recorder as plugin
    /// parameters. Return true if automation owns this edit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn automate_control(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        track: &str,
        key: &str,
        value: f64,
        commit: bool,
        changed: bool,
    ) -> bool {
        let Some(song) = self.song.clone() else {
            return false;
        };
        let Some(d) = song.pages.as_ref() else {
            return false;
        };
        let saved = d.lane(track, key);
        let active = d.playing(track, key).is_some();
        if active || self.automation_armed() {
            let color = if self.automation_armed() {
                ORANGE
            } else {
                GREEN
            };
            ui.painter()
                .circle_filled(response.rect.right_top() + vec2(-2., 2.), 2.5, color);
        }
        if key != Strip::Mute.key() || track == "backing" {
            if response.hovered() {
                if let Ok(Some(target)) = resolve(&d.score, track, key) {
                    self.automation_hint(&target.name, saved.is_some());
                }
            }
            response.context_menu(|ui| {
                self.automation_menu(ui, track, key, saved.is_some());
                if key == Field::Length.key() {
                    let reset = ui.add_enabled(!active, Button::new("Reset"));
                    self.pages
                        .probe("sampler-length-reset", reset.rect.center());
                    if reset.clicked() {
                        self.edit(
                            json!({"op":"sampler","track":track,(Field::Length.field()):null}),
                        );
                        ui.close_menu();
                    }
                }
            });
        }
        if !commit && !changed {
            return false;
        }
        if self.automation_samples(track, key).is_some()
            || (self.automation_armed() && self.playing())
        {
            if !self.automation_armed() {
                self.cancel_preview();
            } else if let Ok(Some(target)) = resolve(&d.score, track, key) {
                self.write_controls(
                    d,
                    track,
                    &[ControlChange {
                        value: value.clamp(target.spec.min, target.spec.max),
                        control: target,
                    }],
                    commit,
                    None,
                );
            }
            return true;
        }
        if active && commit {
            self.status = AUTOMATED_CONTROL_HINT.into();
        }
        active
    }

    pub(super) fn switch_value(&self, track: &str, binding: Mixer<'_>, base: bool) -> bool {
        self.automation_value(track, &binding.key())
            .map_or(base, |v| v >= 0.5)
    }

    pub(super) fn manual_switch(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        track: &str,
        binding: Mixer<'_>,
        current: bool,
    ) -> bool {
        let clicked = response.clicked();
        !self.automate_control(
            ui,
            response,
            track,
            &binding.key(),
            f64::from(!current),
            clicked,
            clicked,
        ) && clicked
    }

    pub(super) fn strip_switch(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        track: &str,
        field: Strip,
        current: bool,
    ) {
        let binding = Mixer::Track(field);
        if self.manual_switch(ui, response, track, binding, current) {
            self.edit(binding.edit(track, f64::from(!current)));
        }
    }

    pub(crate) fn bind_live(
        &mut self,
        ui: &mut Ui,
        track: &str,
        key: &str,
        live: &Live,
        value: f64,
    ) -> bool {
        if live.cancel {
            self.cancel_preview();
            return true;
        }
        self.automate_control(
            ui,
            &live.response,
            track,
            key,
            value,
            live.commit,
            live.changed,
        )
    }

    pub(super) fn automation_hint(&mut self, label: &str, automated: bool) {
        let action = if self.automation_armed() {
            "Write automation during playback"
        } else if automated {
            "Right-click to edit automation"
        } else {
            "Right-click to automate"
        };
        self.hint(format!("{label} · {action}"));
    }

    pub(super) fn automation_menu(
        &mut self,
        ui: &mut Ui,
        track: &str,
        parameter: &str,
        saved: bool,
    ) {
        let linked = self
            .song
            .as_ref()
            .and_then(|song| song.pages.as_ref())
            .is_some_and(|d| d.playlist.linked_curve(track, parameter).is_some());
        let (id, label) = if saved || linked {
            ("edit-automation", "Edit automation")
        } else {
            ("automate", "Automate")
        };
        let button = ui
            .button(label)
            .on_hover_text("Edit how this control changes over time in the Playlist");
        self.pages.probe(id, button.rect.center());
        self.pages
            .probe(&format!("{id}-{track}-{parameter}"), button.rect.center());
        if button.clicked() {
            self.open_automation(track.into(), parameter.into());
            ui.close_menu();
        }
        self.control_links(ui, track, parameter, saved);
    }

    fn control_links(&mut self, ui: &mut Ui, track: &str, parameter: &str, saved: bool) {
        let Some(song) = self.song.clone() else {
            return;
        };
        let Some(d) = song
            .pages
            .as_ref()
            .filter(|d| !d.playlist.curves.is_empty())
        else {
            return;
        };
        let enabled = self.can_queue_edit() && self.gesture.is_none() && !self.editing_paused();
        let mute = parameter == Strip::Mute.key();
        if let Some(id) = d.playlist.linked_curve(track, parameter) {
            let label = if mute {
                "Unlink mute automation"
            } else {
                "Unlink automation"
            };
            let unlink = ui
                .add_enabled(enabled, Button::new(label))
                .on_hover_text(format!(
                    "Keep Automation {id} and restore this control's manual value"
                ));
            self.pages.probe(
                &format!("unlink-automation-{track}-{parameter}"),
                unlink.rect.center(),
            );
            if unlink.clicked() {
                self.edit(json!({"op":"link_automation","id":id,"track":track,"parameter":parameter,"remove":true}));
                ui.close_menu();
            }
        } else if !saved {
            let label = if mute {
                "Link mute to automation"
            } else {
                "Link to automation"
            };
            let choose = ui.menu_button(label, |ui| {
                ui.set_min_width(144.);
                ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                    for id in d.view.picker.automation.iter().filter_map(|card| card.strip_prefix("automation:/")) {
                        let item = ui.add_enabled(enabled, Button::new(format!("Automation {id}")));
                        self.pages.probe(&format!("link-automation-{track}-{parameter}-{id}"), item.rect.center());
                        if item.clicked() {
                            self.edit(json!({"op":"link_automation","id":id,"track":track,"parameter":parameter}));
                            ui.close_menu();
                        }
                    }
                });
            });
            self.pages.probe(
                &format!("link-automation-{track}-{parameter}"),
                choose.response.rect.center(),
            );
        }
    }

    pub(super) fn curve_preview(&self, d: &Pages, id: &str) -> Option<Lane> {
        let curve = d.playlist.curves.get(id)?;
        let linked = |track: &str, key: &str, held: &Movement| {
            !held.points.is_empty() && curve.targets.contains_key(&format!("{track}/{key}"))
        };
        match &self.gesture.as_ref()?.source {
            Source::Mixer(target, held) => {
                let (track, parameter) = target.automation();
                if !linked(track, &parameter, held) {
                    return None;
                }
                let control = resolve(&d.score, track, &parameter).ok()??;
                Some(curve.record(&control, &held.points))
            }
            Source::Controls { track, params, .. } => params
                .values()
                .find(|(control, held)| linked(track, &control.spec.key, held))
                .map(|(control, held)| curve.record(control, &held.points)),
        }
    }

    pub(super) fn automation_samples(&self, track: &str, parameter: &str) -> Option<&[(u64, f64)]> {
        let movement = match &self.gesture.as_ref()?.source {
            Source::Mixer(target, movement) => {
                let (owner, id) = target.automation();
                if track != owner || parameter != id {
                    return None;
                }
                movement
            }
            Source::Controls {
                track: owner,
                params,
                ..
            } if owner == track => &params.get(parameter)?.1,
            _ => return None,
        };
        (!movement.points.is_empty()).then_some(&movement.points)
    }

    pub(super) fn write_controls(
        &mut self,
        d: &Pages,
        track: &str,
        changes: &[ControlChange],
        commit: bool,
        editor: Option<&Win>,
    ) {
        if self.suppressed || self.reloading || self.pages.needs_refresh || self.editing_paused() {
            self.cancel_preview();
            return;
        }
        let tick = (self.playing() && self.automation_armed()).then(|| self.position_tick(d));
        if tick.is_some() && self.gesture.is_none() {
            for change in changes {
                self.open_automation(track.into(), change.control.spec.key.clone());
            }
        }
        let held = self.gesture.get_or_insert_with(|| {
            Gesture::new(Source::Controls {
                track: track.into(),
                params: BTreeMap::new(),
                editor: editor.cloned(),
            })
        });
        let Source::Controls {
            track: owner,
            params,
            editor: source,
        } = &mut held.source
        else {
            return;
        };
        if track != owner || editor != source.as_ref() {
            return;
        }
        let mut edits = Vec::new();
        for change in changes {
            let parameter = &change.control.spec.key;
            let (_, movement) = params
                .entry(parameter.clone())
                .or_insert_with(|| (change.control.clone(), Movement::default()));
            movement.update(change.value, tick);
            if !commit {
                if let Some(path) = preview_path(&d.score, track, parameter) {
                    edits.push(json!({"path":path,"value":change.value}));
                }
            }
        }
        if !commit {
            if edits.is_empty() {
                return;
            }
            let cmd =
                json!({"op":"ride","phase":"hold","gesture":held.id,"preview":true,"edits":edits});
            self.send_ride(Ride(cmd));
            return;
        }
        let mut ops = Vec::new();
        let mut recorded = std::collections::BTreeSet::new();
        for (parameter, (control, movement)) in params {
            if movement.points.is_empty()
                || d.playlist
                    .linked_curve(track, parameter)
                    .is_some_and(|id| !recorded.insert(id))
            {
                continue;
            }
            ops.push(record_command(d, track, control, &movement.points));
        }
        self.cancel_preview();
        match ops.len() {
            0 => (),
            1 => {
                self.edit(ops.pop().unwrap());
            }
            _ => match playlist::combine(d, &ops) {
                Ok(Some(command)) => {
                    self.edit(command);
                }
                Ok(None) => (),
                Err(e) => self.status = format!("{e:#}"),
            },
        }
    }

    fn automation_tick(&self) -> Option<u64> {
        let d = self.song.as_ref()?.pages.as_ref()?;
        Some(self.position_tick(d))
    }

    pub(crate) fn sample_automation(&mut self) {
        if !self.playing() || !self.automation_armed() || self.gesture.is_none() {
            return;
        }
        let Some(tick) = self.automation_tick() else {
            return;
        };
        let Some(gesture) = self.gesture.as_mut() else {
            return;
        };
        match &mut gesture.source {
            Source::Mixer(_, held) if !held.points.is_empty() => held.sample(tick),
            Source::Controls { params, .. } => {
                for (_, movement) in params.values_mut() {
                    movement.sample(tick);
                }
            }
            _ => (),
        }
    }

    pub(crate) fn cancel_preview(&mut self) {
        if self.gesture.take().is_some() {
            self.send_ride(Ride(json!({"op":"ride","phase":"cancel"})));
        }
    }

    pub(super) fn effect_mix_control(
        &mut self,
        ui: &mut Ui,
        (track, fx): (&str, &philoop::FxSlotView),
        label: &str,
        id: Id,
        probe: &str,
        rect: Rect,
    ) {
        let mix = Parameter::Mix(track.into(), fx.id.clone());
        let live = mix
            .knob(label, mix.reading(self, fx.mix))
            .probe(probe)
            .show(ui, id, rect);
        mix.show(self, ui, label, live);
    }

    pub(super) fn show_type_value(&mut self, ctx: &Context) {
        let Some(dialog) = &mut self.editor.type_value else {
            return;
        };
        let mut close = false;
        let mut commit = None;
        let modal = crate::modal::Modal::new(
            Id::new("fl-type-value"),
            format!("Type in value — {}", dialog.label),
        )
        .min_width(240.)
        .show(ctx, |ui| {
            let resp = ui.add(TextEdit::singleline(&mut dialog.text).desired_width(180.));
            if dialog.focus {
                resp.request_focus();
                dialog.focus = false;
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(6.);
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() || enter {
                    let scale = dialog.target.scale();
                    if dialog.text != scale.text(dialog.initial) {
                        commit = scale.parse(&dialog.text);
                    }
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if close || modal.dismissed {
            let dialog = self.editor.type_value.take().unwrap();
            if let Some(value) = commit {
                dialog.target.finish(self, dialog.initial, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_units_determine_scale_and_clamping() {
        let gain = Parameter::Track("kick".into(), Strip::Gain).scale();
        let db = Parameter::Eq("kick".into(), 0, EqField::Db).scale();
        let hz = Parameter::Eq("kick".into(), 1, EqField::Hz).scale();
        let pan = Parameter::Track("kick".into(), Strip::Pan).scale();
        let mix = Parameter::Mix("keys".into(), "colour".into()).scale();
        assert!((gain.parse("-6 dB").unwrap() - 0.501187).abs() < 1e-6);
        assert_eq!(db.parse("-6 dB"), Some(-6.));
        assert_eq!(hz.parse("1500 Hz"), Some(1500.));
        assert_eq!(hz.clamp(1.), philoop_music::playlist::EQ_MIN_HZ);
        assert_eq!(pan.parse("-35%"), Some(-0.35));
        assert_eq!(mix.parse("110"), Some(1.));
        assert_eq!(mix.parse("-6 dB"), None);
        assert_eq!(mix.parse("nan"), None);
    }

    #[test]
    fn a_ride_saves_as_the_matching_operation() {
        for (target, path, op) in [
            (
                Parameter::Track("backing".into(), Strip::Gain),
                json!(["tracks", "backing", "gain"]),
                json!({"op":"track","track":"backing","gain":0.5}),
            ),
            (
                Parameter::Track("keys".into(), Strip::Pan),
                json!(["tracks", "keys", "pan"]),
                json!({"op":"track","track":"keys","pan":0.5}),
            ),
            (
                Parameter::Track("keys".into(), Strip::Separation),
                json!(["tracks", "keys", "stereo_sep"]),
                json!({"op":"track","track":"keys","stereo_sep":0.5}),
            ),
            (
                Parameter::Connection("keys".into(), "room".into()),
                json!(["tracks", "keys", "outputs", "room"]),
                json!({"op":"connect","track":"keys","to":"room","gain":0.5}),
            ),
            (
                Parameter::Eq("keys".into(), 1, EqField::Db),
                json!(["tracks", "keys", "eq", "1", "db"]),
                json!({"op":"track_eq","track":"keys","band":1,"db":0.5}),
            ),
            (
                Parameter::Mix("keys".into(), "verb".into()),
                json!(["playlist", "fx", "verb", "mix"]),
                json!({"op":"effect_mix","effect":"verb","mix":0.5}),
            ),
        ] {
            let control = target.control(0.5).unwrap();
            assert_eq!(control.edit(), op);
            assert_eq!(
                control.release().into_value(),
                json!({"op":"ride","phase":"release","edits":[{"path":path,"value":0.5}]})
            );
            assert!(Control::reject_raw(&op).is_err());
            assert!(Control::reject_raw(&json!({
                "op":"arrange","edits":[{"path":["clips","hit","gain"],"value":0.75},{"path":path,"value":0.5}]
            })).is_err());
        }
    }

    #[test]
    fn strip_and_eq_resets_are_distinct_from_live_control_changes() {
        for cmd in [
            json!({"op":"track","track":"keys","reset":true}),
            json!({"op":"track_eq","track":"keys","reset":true}),
            json!({"op":"connect","track":"keys","to":"room","pre":true}),
            json!({"op":"arrange","edits":[
                {"path":["clips","hit","gain"],"value":0.75},
                {"path":["effects","boost","gain"],"value":1.5},
                {"path":["tracks","keys","mute"],"value":true}
            ]}),
        ] {
            Control::reject_raw(&cmd).unwrap();
        }
        for cmd in [
            json!({"op":"track_eq","track":"keys","eq":[]}),
            json!({"op":"track_eq","track":"keys","band":1,"hz":1000}),
            json!({"op":"track_eq","track":"keys","band":2,"width":0.2}),
            json!({"op":"arrange","edits":[{"path":["tracks","keys"],"value":{"pan":1}}]}),
            json!({"op":"arrange","edits":[{"path":["playlist","fx"],"value":{"room":{"mix":1}}}]}),
        ] {
            assert!(Control::reject_raw(&cmd).is_err(), "{cmd}");
        }
    }
}
