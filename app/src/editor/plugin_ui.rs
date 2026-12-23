use super::webview;
use super::*;
use crate::controls::{Knob, Light, ORANGE};
use philoop_engine::pact::{
    self,
    spec::{AgentView, Manifest, PluginBundle, WebEditor},
};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const BACK: Color32 = rgb(0x272d31);
const HEAD: Color32 = rgb(0x21272b);
const CAPTION: Color32 = rgb(0x99a3a9);
const INK: Color32 = rgb(0xdde3e6);
const LIT: Color32 = rgb(0x8dff7d);

fn effect_slot<'a>(
    d: &'a Pages,
    effect: &str,
) -> Option<(&'a str, usize, &'a philoop::FxSlotView)> {
    std::iter::once(("backing", &d.view.master))
        .chain(d.view.tracks.iter().map(|t| (t.id.as_str(), &t.strip)))
        .find_map(|(track, strip)| {
            strip.slots.iter().enumerate().find_map(|(i, slot)| {
                slot.as_ref()
                    .filter(|fx| fx.id == effect)
                    .map(|fx| (track, i + 1, fx))
            })
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target<'a> {
    Track(&'a str),
    Effect(&'a str),
}

impl<'a> Target<'a> {
    fn id(self) -> &'a str {
        match self {
            Target::Track(id) | Target::Effect(id) => id,
        }
    }

    fn cmd_field(self) -> &'static str {
        match self {
            Target::Track(_) => "track",
            Target::Effect(_) => "effect",
        }
    }

    fn spec(self, d: &'a Pages) -> &'a Value {
        match self {
            Target::Track(id) => &d.score["instruments"][id],
            Target::Effect(id) => &d.score["effects"][id],
        }
    }
}

struct CachedBundle {
    manifest: Manifest,
    editor: Option<WebEditor>,
}

impl CachedBundle {
    fn view(&self, spec: &Value) -> Option<AgentView> {
        self.editor.as_ref()?;
        AgentView::parse(spec.get("view")?, &self.manifest).ok()
    }
}

/// Cancel any live preview still active after the project edit settles.
/// A replaced graph has its own ports and is unaffected.
struct Released {
    feedback: philoop_music::PluginFeedback,
    win: Win,
    pin: String,
    params: webview::Params,
}

impl Released {
    fn settle(self) {
        let (effect, id) = match &self.win {
            Win::Instrument(id) => (false, id),
            Win::Effect(id) => (true, id),
        };
        for key in self.params.keys() {
            self.feedback.cancel_preview(effect, id, &self.pin, key);
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) feedback: philoop_music::PluginFeedback,
    released: Vec<Released>,
    editors: HashMap<Win, (Arc<CachedBundle>, webview::Connection)>,
    #[cfg(test)]
    next_editor: Option<webview::Connection>,
    bundles: HashMap<(PathBuf, String, String), Arc<CachedBundle>>,
    graph_search: HashMap<String, String>,
    settings_open: HashSet<Win>,
}

impl State {
    #[cfg(test)]
    pub(crate) fn test_editor(&mut self, pin: &str) -> (impl Fn(&str), impl Fn() -> Value) {
        let (connection, send, receive) = webview::Connection::test_channel(pin);
        self.next_editor = Some(connection);
        (send, receive)
    }

    pub(crate) fn forget_song(&mut self) {
        self.editors.clear();
        self.released.clear();
        self.feedback = Default::default();
        self.bundles.clear();
        self.graph_search.clear();
        self.settings_open.clear();
    }

    fn load(&mut self, root: &Path, rel: &str, pin: &str) -> Result<Arc<CachedBundle>, String> {
        let key = (root.to_path_buf(), rel.to_owned(), pin.to_owned());
        if !self.bundles.contains_key(&key) {
            let full = root.join(rel);
            let mut bundle: PluginBundle = pact::pinned_metadata(&full, pin)
                .map_err(|e| format!("Could not load {rel}: {e:#}"))?;
            if let Some(defaults) = bundle.default_state.as_ref() {
                for param in bundle.manifest.params.iter_mut().filter(|p| !p.readonly) {
                    if let Some(value) = defaults["params"][&param.key].as_f64() {
                        param.default = value.clamp(param.min, param.max);
                    }
                }
            }
            self.bundles.insert(
                key.clone(),
                Arc::new(CachedBundle {
                    manifest: bundle.manifest,
                    editor: bundle.editor,
                }),
            );
        }
        Ok(Arc::clone(&self.bundles[&key]))
    }

    pub(super) fn display_name(&mut self, root: &Path, rel: &str, pin: &str) -> Option<String> {
        self.load(root, rel, pin)
            .ok()
            .map(|b| b.manifest.name.clone())
    }
}

fn current_params(manifest: &Manifest, spec: &Value) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for p in &manifest.params {
        if p.readonly {
            out.insert(p.key.clone(), p.default);
            continue;
        }
        let mut val = spec["state"]["params"][&p.key]
            .as_f64()
            .unwrap_or(p.default);
        for (key, value) in spec["params"].as_object().into_iter().flatten() {
            if key == &p.key
                || (manifest.param_by_key(key).is_none() && key.parse::<u32>() == Ok(p.id))
            {
                if let Some(n) = value
                    .as_f64()
                    .or_else(|| value.as_bool().map(|v| if v { 1. } else { 0. }))
                {
                    val = n;
                }
            }
        }
        let val = val.clamp(p.min, p.max);
        out.insert(p.key.clone(), val);
    }
    out
}

impl Studio {
    fn wrapper_gear_tool(
        &mut self,
        bar: &mut TitleBar,
        probe_key: &str,
        open: bool,
        tip: &str,
    ) -> bool {
        let mut clicked = false;
        let mut hovered = false;
        let mut center = None;
        bar.custom(22., |ui, r| {
            let resp = ui
                .interact(
                    r,
                    ui.id().with(("wrapper-gear", probe_key)),
                    Sense::CLICK | Sense::DRAG,
                )
                .on_hover_text(tip);
            center = Some(r.center());
            hovered = resp.hovered();
            clicked = resp.clicked();
            let p = ui.painter();
            if open {
                p.block(r, 3, rgb(0x273a25));
                p.outline(r, 3, rgb(0x7be86b));
            } else if hovered {
                p.block(r, 3, LINE);
            }
            p.label(
                r.center(),
                Align2::CENTER_CENTER,
                ph::GEAR_SIX,
                15.,
                if open {
                    LIT
                } else if hovered {
                    WHITE
                } else {
                    rgb(0xd5d5db)
                },
            );
        });
        if let Some(pos) = center {
            self.pages.probe(probe_key, pos);
        }
        if hovered {
            self.hint(tip);
        }
        clicked
    }

    fn wrapper_save_button(&mut self, ui: &mut Ui, rect: Rect, probe_key: &str, tip: &str) -> bool {
        let resp = target(ui, rect, ("wrapper-save", probe_key)).on_hover_text(tip);
        self.pages.probe(probe_key, rect.center());
        let p = ui.painter();
        let bg = if resp.hovered() {
            rgb(0x3a4349)
        } else {
            rgb(0x2b3237)
        };
        p.block(rect, 3, bg);
        p.outline(
            rect,
            3,
            if resp.hovered() {
                rgb(0x637079)
            } else {
                rgb(0x3f474d)
            },
        );
        p.label(
            rect.center(),
            Align2::CENTER_CENTER,
            "Save to Library…",
            11.,
            if resp.hovered() { WHITE } else { INK },
        );
        if resp.hovered() {
            self.hint(tip);
        }
        resp.clicked()
    }

    pub(super) fn wrapper_header(
        &mut self,
        ui: &mut Ui,
        bar: &mut TitleBar,
        target: Target<'_>,
        name: &str,
    ) -> Option<Rect> {
        let id = target.id();
        let (window, kind, glyph, tip) = match target {
            Target::Track(_) => (
                Win::Instrument(id.into()),
                "instrument",
                ph::SLIDERS_HORIZONTAL,
                "Wrapper settings (Cut, Swing, Save to Library)",
            ),
            Target::Effect(_) => (
                Win::Effect(id.into()),
                "effect",
                ph::WAVEFORM,
                "Wrapper settings (effect bypass, wet/dry mix, Save to Library)",
            ),
        };
        let was_open = self.editor.plugins.settings_open.contains(&window);
        let mut open = was_open;
        if self.wrapper_gear_tool(bar, &format!("{kind}-gear-{id}"), open, tip) {
            open = !open;
        }
        let mut save = false;
        bar.menu(|ui| {
            let button = ui.button("Save to Library…");
            self.pages
                .probe(&format!("{kind}-menu-save-{id}"), button.rect.center());
            if button.clicked() {
                save = true;
                ui.close_menu();
            }
            if ui.checkbox(&mut open, "Wrapper settings").changed() {
                ui.close_menu();
            }
        });
        if open != was_open {
            if open {
                self.editor.plugins.settings_open.insert(window);
            } else {
                self.editor.plugins.settings_open.remove(&window);
            }
        }
        let head = open.then(|| {
            let body = ui.max_rect();
            let height = if matches!(target, Target::Track(_)) {
                46.
            } else {
                44.
            };
            let head = Rect::from_min_size(body.min, vec2(body.width(), height));
            let p = ui.painter();
            p.block(head, 0, HEAD);
            let mut left = head.left() + 8.;
            if head.width() >= 282. || matches!(target, Target::Track(_)) {
                let badge = Rect::from_min_size(pos2(left, head.center().y - 17.), vec2(34., 34.));
                p.block(badge, 3, rgb(0x2f363b));
                p.label(badge.center(), Align2::CENTER_CENTER, glyph, 20., LIT);
                left = badge.right() + 8.;
            }
            let save_r = Rect::from_min_size(pos2(left, head.center().y - 11.), vec2(104., 22.));
            save |= self.wrapper_save_button(
                ui,
                save_r,
                &format!("pact-save-{id}"),
                &format!("Save {name} to your Philoop Library"),
            );
            head
        });
        if save {
            let save_target = match target {
                Target::Track(_) => SavePluginTarget::Track(id.into()),
                Target::Effect(_) => SavePluginTarget::Effect(id.into()),
            };
            self.open_save_plugin_prompt(save_target, name.to_owned());
        }
        head
    }

    fn pact_bundle(&mut self, song: &Song, spec: &Value) -> Result<Arc<CachedBundle>, String> {
        let pin = spec["bundle_pin"].as_str().unwrap_or_default();
        match (song.workspace.parent(), spec["files"]["bundle"].as_str()) {
            (Some(root), Some(rel)) => self.editor.plugins.load(root, rel, pin),
            _ => Err("Missing PACT bundle path.".to_owned()),
        }
    }

    fn open_pact_editor(&mut self, win: Win, spec: &Value, bundle: Arc<CachedBundle>) {
        let Some(editor) = &bundle.editor else { return };
        let pin = spec["bundle_pin"].as_str().unwrap_or_default();
        let view = bundle.view(spec);
        let plugins = &mut self.editor.plugins;
        let id = match &win {
            Win::Effect(id) | Win::Instrument(id) => id,
        };
        let params = current_params(&bundle.manifest, spec);
        #[cfg(test)]
        if let Some(mut connection) = plugins.next_editor.take() {
            assert_eq!(pin, connection.pin);
            connection.last = params;
            connection.present(view);
            plugins.editors.insert(win, (bundle, connection));
            return;
        }
        let title = format!("{} ({id})", bundle.manifest.name);
        match webview::Connection::open(pin, title, editor, params, view, self.ctx.clone()) {
            Ok(connection) => {
                plugins.editors.insert(win, (bundle, connection));
                self.ctx.request_repaint();
            }
            Err(err) => self.dialog = Dialog::Error(format!("{err:#}")),
        }
    }

    pub(crate) fn follow_agent_views(&mut self, previous: &Song, next: &Song) {
        let (Some(prev), Some(curr)) = (&previous.pages, &next.pages) else {
            return;
        };
        for collection in ["instruments", "effects"] {
            let Some(nodes) = curr.score[collection].as_object() else {
                continue;
            };
            for (id, spec) in nodes {
                if spec["op"] != "pact" || spec["view"] == prev.score[collection][id]["view"] {
                    continue;
                }
                let win = if collection == "instruments" {
                    Win::Instrument(id.clone())
                } else {
                    Win::Effect(id.clone())
                };
                let Ok(bundle) = self.pact_bundle(next, spec) else {
                    continue;
                };
                let view = bundle.view(spec);
                let focused = view.is_some();
                if focused {
                    if collection == "instruments" {
                        self.select_track(id);
                    }
                    self.open_window(win.clone());
                }
                if let Some((_, connection)) = self
                    .editor
                    .plugins
                    .editors
                    .get_mut(&win)
                    .filter(|(_, connection)| spec["bundle_pin"] == connection.pin)
                {
                    connection.present(view);
                } else if focused {
                    self.open_pact_editor(win, spec, bundle);
                }
            }
        }
    }

    pub(super) fn pact_surface(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        target: Target<'_>,
        canvas: Rect,
    ) {
        let spec = target.spec(d);
        let bundle = self.pact_bundle(s, spec);
        ui.painter().block(canvas, 0, BACK);
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(canvas)
                .layout(Layout::top_down(Align::Center)),
        );
        body.set_clip_rect(canvas.intersect(ui.clip_rect()));
        body.add_space(
            (canvas.height() * 0.5 - if spec.get("view").is_some() { 79. } else { 52. }).max(6.),
        );
        let bundle = match bundle {
            Ok(bundle) => bundle,
            Err(err) => {
                body.label(RichText::new(err).color(ORANGE));
                return;
            }
        };
        body.label(
            RichText::new(&bundle.manifest.name)
                .size(20.)
                .strong()
                .color(INK),
        );
        body.label(RichText::new(&bundle.manifest.vendor).color(CAPTION));
        body.add_space(12.);
        if bundle.editor.is_none() {
            body.label(RichText::new("This plugin has no editor.").color(CAPTION));
            return;
        }
        if let Some(view) = bundle.view(spec) {
            body.label(RichText::new(format!("Agent View · {}", view.title)).color(LIT));
            let back = body.button("Back to full editor");
            self.pages.probe(
                &format!("pact-view-{}-back", target.id()),
                back.rect.center(),
            );
            if back.clicked() {
                let field = target.cmd_field();
                self.edit(json!({"op":"plugin_view",field:target.id(),"clear":true}));
            }
        }
        let win = match target {
            Target::Track(id) => Win::Instrument(id.to_owned()),
            Target::Effect(id) => Win::Effect(id.to_owned()),
        };
        let editors = &mut self.editor.plugins.editors;
        if let Some((_, connection)) = editors.get(&win) {
            if body.button("Show editor").clicked() {
                connection.focus();
            }
        } else {
            let open = body.button("Open editor");
            self.pages
                .probe(&format!("pact-editor-{}", target.id()), open.rect.center());
            if open.clicked() {
                self.open_pact_editor(win, spec, bundle);
            }
        }
    }

    pub(crate) fn poll_plugin_editors(&mut self, ctx: &Context) {
        if !self.pending() {
            for released in self.editor.plugins.released.drain(..) {
                released.settle();
            }
        }
        if self.editor.plugins.editors.is_empty() {
            return;
        }
        let Some(song) = self.song.clone() else {
            self.editor.plugins.editors.clear();
            return;
        };
        let Some(d) = song.pages.as_ref() else { return };
        let mut editors = std::mem::take(&mut self.editor.plugins.editors);
        let feedback = self.editor.plugins.feedback.clone();
        editors.retain(|win, (bundle, connection)| {
            let target = match win {
                Win::Instrument(id) => Target::Track(id),
                Win::Effect(id) => Target::Effect(id),
            };
            let id = target.id();
            let field = target.cmd_field();
            let effect = matches!(target, Target::Effect(_));
            let spec = target.spec(d);
            if spec["op"] != "pact" || spec["bundle_pin"] != connection.pin {
                return false;
            }
            let visible = self.editor.windows.is_visible(win);
            let open = visible && connection.drain(&bundle.manifest) && !connection.bridge.invalid;
            let bridge = &mut connection.bridge;
            let pin = &connection.pin;
            let mut params = current_params(&bundle.manifest, spec);
            let cancel = self.editing_paused() || !visible || bridge.invalid;
            if !cancel && bridge.ready && !self.pending() {
                let mut changes = std::mem::take(&mut bridge.changes);
                changes.retain(|key, value| {
                    connection.last.remove(key);
                    if params.get(key) == Some(value) {
                        feedback.cancel_preview(effect, id, pin, key);
                        return false;
                    }
                    true
                });
                if !changes.is_empty() {
                    if self.edit(json!({"op":"plugin_set",field:id,"params":changes})) {
                        self.editor.plugins.released.push(Released {
                            feedback: feedback.clone(),
                            win: win.clone(),
                            pin: pin.clone(),
                            params: changes,
                        });
                    } else {
                        for key in changes.keys() {
                            feedback.cancel_preview(effect, id, pin, key);
                        }
                    }
                } else if std::mem::take(&mut bridge.close_view) {
                    if spec.get("view").is_some() {
                        self.edit(json!({"op":"plugin_view",field:id,"clear":true}));
                    }
                } else if !bridge.tools.is_empty() {
                    let (name, args) = bridge.tools.remove(0);
                    self.edit(json!({"op":"plugin_tool",field:id,"tool":name,"arguments":args}));
                }
            }
            if cancel || !open {
                for key in bridge.preview.keys().chain(bridge.changes.keys()) {
                    feedback.cancel_preview(effect, id, pin, key);
                    connection.last.remove(key);
                }
                bridge.preview.clear();
                bridge.held.clear();
                bridge.changes.clear();
                bridge.tools.clear();
                bridge.close_view = false;
            }
            if !open {
                if bridge.invalid && visible {
                    self.dialog = Dialog::Error("The plugin editor failed to render Agent View. Register a working pact.onAgentView handler in agent-view.js.".into());
                } else if !bridge.ready && visible {
                    self.dialog = Dialog::Error(
                        "Could not load the plugin editor. Check the system WebView installation."
                            .into(),
                    );
                }
                return false;
            }
            if !bridge.ready {
                return true;
            }
            if self.playing() {
                for (key, &preview) in &bridge.preview {
                    feedback.preview(effect, id, pin, key, preview);
                }
                for key in spec["automated_params"].as_array().into_iter().flatten()
                    .filter_map(|key| pact::parameter(&bundle.manifest, key.as_str()?))
                    .map(|p| &p.key) {
                    if let Some(automated) = feedback.parameter(effect, id, pin, key) {
                        params.insert(key.clone(), automated);
                    }
                }
            }
            for key in &bridge.held {
                if let Some(last) = connection.last.get(key) {
                    params.insert(key.clone(), *last);
                }
            }
            if !bridge.tools.is_empty() || !bridge.changes.is_empty() || bridge.close_view {
                ctx.request_repaint();
            }
            if !self.pending() {
                let telemetry = bridge
                    .subscriptions
                    .iter()
                    .filter_map(|key| Some((key.clone(), feedback.poll(effect, id, pin, key)?)))
                    .collect();
                if !connection.update(params, telemetry) {
                    ctx.request_repaint();
                }
            }
            true
        });
        self.editor.plugins.editors = editors;
    }

    pub(super) fn effect_window(
        &mut self,
        ui: &mut Ui,
        bar: &mut TitleBar,
        s: &Song,
        d: &Pages,
        id: &str,
    ) {
        let Some(spec) = d.score["effects"].get(id) else {
            return;
        };
        let slot_info = effect_slot(d, id);
        let owner = slot_info.map(|(track, _, _)| track);
        let title = owner.map_or_else(|| "Mixer".into(), |track| track_name(d, track));
        bar.title(format!("{id} ({title})"));

        let body = ui.max_rect();
        if spec["op"] == "pact" {
            let default_name = spec["files"]["bundle"]
                .as_str()
                .and_then(|rel| {
                    s.workspace.parent().and_then(|root| {
                        self.editor
                            .plugins
                            .display_name(root, rel, spec["bundle_pin"].as_str()?)
                    })
                })
                .unwrap_or_else(|| id.to_owned());
            let target = Target::Effect(id);
            let canvas = if let Some(head) = self.wrapper_header(ui, bar, target, &default_name) {
                let p = ui.painter().clone();
                if let Some((track_key, slot_num, fx)) = slot_info {
                    let y = head.top() + 17.;
                    let right = head.right() - 12.;
                    let slot_r = Rect::from_min_size(pos2(right - 44., y - 9.), vec2(44., 18.));
                    let mix_r =
                        Rect::from_center_size(pos2(slot_r.left() - 24., y), vec2(22., 22.));
                    let light_r =
                        Rect::from_center_size(pos2(mix_r.center().x - 30., y), vec2(11., 11.));
                    p.block(slot_r, 3, rgb(0x1b2024));
                    p.outline(slot_r, 3, rgb(0x363e44));
                    p.label(
                        slot_r.center(),
                        Align2::CENTER_CENTER,
                        &format!("S{slot_num}"),
                        11.,
                        INK,
                    );
                    for (r, cap) in [(light_r, "ON"), (mix_r, "MIX"), (slot_r, "SLOT")] {
                        p.text(
                            pos2(r.center().x, head.top() + 36.),
                            Align2::CENTER_CENTER,
                            cap,
                            FontId::proportional(8.),
                            CAPTION,
                        );
                    }
                    let lit = Light::new(fx.enabled)
                        .probe(&format!("effect-light-{id}"))
                        .show(ui, Id::new(("effect-light", id)), light_r);
                    if lit.toggle {
                        self.edit(json!({
                            "op": "route_effect",
                            "track": track_key,
                            "slot": slot_num,
                            "connected": !fx.enabled
                        }));
                    }
                    self.effect_mix_control(
                        ui,
                        fx,
                        &format!("{id} mix"),
                        Id::new(("effect-mix", id)),
                        &format!("effect-mix-{id}"),
                        mix_r,
                    );
                }

                p.line_segment(
                    [
                        pos2(body.left(), head.bottom()),
                        pos2(body.right(), head.bottom()),
                    ],
                    Stroke::new(1.0_f32, rgb(0x13171a)),
                );
                Rect::from_min_max(pos2(body.left(), head.bottom() + 1.0), body.max)
            } else {
                body
            };
            self.pact_surface(ui, s, d, target, canvas);
            return;
        }

        ui.painter().block(body, 0, BACK);
        let mut inner = ui.new_child(
            UiBuilder::new()
                .id_salt(("effect-body", id))
                .max_rect(body.shrink2(vec2(10.0, 8.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        inner.set_clip_rect(body.intersect(ui.clip_rect()));

        ScrollArea::vertical()
            .id_salt(("effect-scroll", id))
            .auto_shrink([false, false])
            .show(&mut inner, |ui| match spec["op"].as_str() {
                Some("gain") => {
                    let g = spec["gain"].as_f64().unwrap_or(1.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Gain").color(INK));
                        let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                        let live = Knob::level("Gain", g, 0.0..=2.0, 1.0)
                            .probe(&format!("fx-{id}-gain"))
                            .show(ui, Id::new(("fx-gain", id)), r);
                        ui.label(RichText::new(db(live.value as f32)).color(CAPTION));
                        if live.commit && (live.value - g).abs() > 1e-9 {
                            self.edit(json!({"op":"arrange","edits":[
                                {"path":["effects",id,"gain"],"value":live.value}
                            ]}));
                        }
                    });
                }
                Some("lowpass") => {
                    let hz = spec["cutoff_hz"].as_f64().unwrap_or(2000.0);
                    let norm = ((hz.clamp(40.0, 18000.0) / 40.0).ln() / (18000.0_f64 / 40.0).ln())
                        .clamp(0.0, 1.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Cutoff").color(INK));
                        let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                        let live = Knob::level("Cutoff", norm, 0.0..=1.0, 0.64)
                            .probe(&format!("fx-{id}-cutoff"))
                            .show(ui, Id::new(("fx-cutoff", id)), r);
                        let shown = 40.0 * (18000.0_f64 / 40.0).powf(live.value);
                        ui.label(RichText::new(format!("{shown:.0} Hz")).color(CAPTION));
                        if live.commit && (shown - hz).abs() > 1e-6 {
                            self.edit(json!({"op":"arrange","edits":[
                                {"path":["effects",id,"cutoff_hz"],"value":shown}
                            ]}));
                        }
                    });
                }
                Some("graph") => {
                    if let Some(nodes) = spec["graph"]["nodes"].as_object() {
                        let mut search = self
                            .editor
                            .plugins
                            .graph_search
                            .remove(id)
                            .unwrap_or_default();
                        ui.add(
                            TextEdit::singleline(&mut search)
                                .hint_text("Find a node…")
                                .desired_width(180.),
                        );
                        ui.add_space(6.0);
                        self.effect_graph_nodes(ui, d, id, nodes, "", &search);
                        self.editor
                            .plugins
                            .graph_search
                            .insert(id.to_owned(), search);
                    }
                }
                other => {
                    ui.label(
                        RichText::new(format!("Effect {id} ({})", other.unwrap_or("custom")))
                            .color(CAPTION),
                    );
                }
            });
    }

    fn effect_graph_nodes(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        id: &str,
        nodes: &serde_json::Map<String, Value>,
        prefix: &str,
        search: &str,
    ) {
        let mut groups = std::collections::BTreeSet::new();
        for (key, node) in nodes {
            let Some(rest) = key.strip_prefix(prefix) else {
                continue;
            };
            if let Some((part, _)) = rest.split_once('/') {
                groups.insert(part);
                continue;
            }
            if !format!("{key} {node}")
                .to_lowercase()
                .contains(&search.to_lowercase())
            {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{rest} · {}", node["op"].as_str().unwrap_or("")));
                if node["op"] == "control" {
                    let mut value = node["value"].as_f64().unwrap_or_default();
                    let response = ui.add(DragValue::new(&mut value).speed(0.01));
                    self.pages
                        .probe(&format!("node-{id}-{key}"), response.rect.center());
                    if let Some(value) = instrument::released(&response, value) {
                        self.edit(json!({"op":"arrange","edits":[
                            {"path":["effects",id,"graph","nodes",key,"value"],"value":value}
                        ]}));
                    }
                }
                if matches!(node["op"].as_str(), Some("tanh" | "sin" | "abs")) {
                    for op in ["tanh", "sin", "abs"] {
                        if ui.selectable_label(node["op"] == op, op).clicked() && node["op"] != op {
                            let mut graph = d.score["effects"][id]["graph"].clone();
                            graph["nodes"][key]["op"] = json!(op);
                            self.edit(json!({"op":"edit_patch","id":id,"graph":graph}));
                        }
                    }
                }
                for (pin, value) in node.as_object().into_iter().flatten() {
                    let Some(input) = value
                        .as_str()
                        .filter(|v| pin != "op" && nodes.contains_key(*v))
                    else {
                        continue;
                    };
                    ui.label(RichText::new(format!("{pin} ←")).color(CAPTION));
                    ComboBox::from_id_salt((id, key, pin))
                        .selected_text(input)
                        .show_ui(ui, |ui| {
                            for option in nodes.keys().filter(|n| *n != key) {
                                if ui.selectable_label(option == input, option).clicked()
                                    && option != input
                                {
                                    let mut graph = d.score["effects"][id]["graph"].clone();
                                    graph["nodes"][key][pin] = json!(option);
                                    self.edit(json!({"op":"edit_patch","id":id,"graph":graph}));
                                }
                            }
                        });
                }
            });
        }
        for part in groups {
            let path = format!("{prefix}{part}/");
            CollapsingHeader::new(part)
                .id_salt((id, &path))
                .show(ui, |ui| {
                    self.effect_graph_nodes(ui, d, id, nodes, &path, search)
                });
        }
    }
}

#[test]
fn pact_display_uses_saved_then_song_then_explicit_values() {
    let mut bundle: PluginBundle =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/seek.pact")).unwrap();
    bundle.default_state = Some(json!({"params":{"gain":0.25}}));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("gain.pact"),
        serde_json::to_vec(&bundle).unwrap(),
    )
    .unwrap();
    let mut cache = State::default();
    let pin = pact::spec::bundle::sha256_hex(&serde_json::to_vec(&bundle).unwrap());
    assert!(cache.load(dir.path(), "gain.pact", "wrong").is_err());
    let cached = cache.load(dir.path(), "gain.pact", &pin).unwrap();
    assert!(cached.editor.is_none());
    let manifest = &cached.manifest;
    assert_eq!(current_params(manifest, &json!({}))["gain"], 0.25);
    assert_eq!(
        current_params(manifest, &json!({"state":{"params":{"gain":0.5}}}))["gain"],
        0.5
    );
    assert_eq!(
        current_params(
            manifest,
            &json!({"state":{"params":{"gain":0.5}},"params":{"gain":0.75}})
        )["gain"],
        0.75
    );
}
