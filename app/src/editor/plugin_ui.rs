use super::faceplate::{ResolvedTheme, SurfaceAction};
use super::*;
use crate::controls::{Knob, Light, ORANGE};
use philoop_engine::pact::{
    self,
    spec::{FaceplateNode, FaceplateSpec, Manifest, PluginBundle, TelemetryKind},
};
use philoop_engine::plugin_ui::{auto_view, FocusedView};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const BACK: Color32 = rgb(0x272d31);
const HEAD: Color32 = rgb(0x21272b);
const CAPTION: Color32 = rgb(0x99a3a9);
const INK: Color32 = rgb(0xdde3e6);
const LIT: Color32 = rgb(0x8dff7d);

fn rgba(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn push_quad(
    mesh: &mut Mesh,
    a: (Pos2, Color32),
    b: (Pos2, Color32),
    c: (Pos2, Color32),
    d: (Pos2, Color32),
) {
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(a.0, a.1);
    mesh.colored_vertex(b.0, b.1);
    mesh.colored_vertex(c.0, c.1);
    mesh.colored_vertex(d.0, d.1);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
}

fn paint_plugin_backdrop(p: &Painter, rect: Rect, theme: &ResolvedTheme, is_agent_view: bool) {
    let top = theme.background_top.unwrap_or(theme.background);
    let bottom = theme.background;
    if top == bottom {
        p.rect_filled(rect, CornerRadius::ZERO, top);
    } else {
        let mut mesh = Mesh::default();
        push_quad(
            &mut mesh,
            (rect.left_top(), top),
            (rect.right_top(), top),
            (rect.right_bottom(), bottom),
            (rect.left_bottom(), bottom),
        );
        p.add(Shape::mesh(mesh));
    }
    if is_agent_view {
        let wash_h = rect.height().min(96.0);
        if wash_h > 2.0 {
            let wash_top = rgba(theme.accent, 22);
            let wash_bot = rgba(theme.accent, 0);
            let mut wash = Mesh::default();
            push_quad(
                &mut wash,
                (rect.left_top(), wash_top),
                (rect.right_top(), wash_top),
                (pos2(rect.right(), rect.top() + wash_h), wash_bot),
                (pos2(rect.left(), rect.top() + wash_h), wash_bot),
            );
            p.add(Shape::mesh(wash));
        }
    }
    p.line_segment(
        [
            pos2(rect.left(), rect.top() + 0.5),
            pos2(rect.right(), rect.top() + 0.5),
        ],
        Stroke::new(1.0_f32, rgba(Color32::WHITE, 18)),
    );
}

fn view_has_card_structure(node: &FaceplateNode) -> bool {
    use FaceplateNode::*;
    match node {
        Section { .. } | Tabs { .. } => true,
        Row { children, .. } | Column { children, .. } | Grid { children, .. } => {
            !children.is_empty()
                && children
                    .iter()
                    .all(|c| matches!(c, Section { .. } | Tabs { .. }))
        }
        _ => false,
    }
}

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
    Effect { id: &'a str, owner: Option<&'a str> },
}

impl<'a> Target<'a> {
    fn id(self) -> &'a str {
        match self {
            Target::Track(id) | Target::Effect { id, .. } => id,
        }
    }

    fn cmd_field(self) -> &'static str {
        match self {
            Target::Track(_) => "track",
            Target::Effect { .. } => "effect",
        }
    }

    fn spec(self, d: &'a Pages) -> &'a Value {
        match self {
            Target::Track(id) => &d.score["instruments"][id],
            Target::Effect { id, .. } => &d.score["effects"][id],
        }
    }
}

struct CachedBundle {
    manifest: Manifest,
    theme: ResolvedTheme,
    ui: FaceplateSpec,
    has_faceplate: bool,
}

#[derive(Default)]
pub(crate) struct State {
    bundles: HashMap<(PathBuf, String, String), Arc<CachedBundle>>,
    graph_search: HashMap<String, String>,
    settings_open: HashSet<Win>,
}

impl State {
    pub(crate) fn forget_song(&mut self) {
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
                    has_faceplate: bundle.ui.is_some(),
                    ui: bundle.ui.unwrap_or_else(|| auto_view(&bundle.manifest).ui),
                    manifest: bundle.manifest,
                    theme: ResolvedTheme::from_spec(bundle.theme),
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
            Target::Effect { .. } => (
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
                Target::Effect { .. } => SavePluginTarget::Effect(id.into()),
            };
            self.open_save_plugin_prompt(save_target, name.to_owned());
        }
        head
    }

    pub(super) fn pact_surface(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        target: Target<'_>,
        canvas_rect: Rect,
    ) {
        let spec = target.spec(d);
        let Some(rel) = spec["files"]["bundle"].as_str() else {
            ui.painter().block(canvas_rect, 0, BACK);
            let mut inner = ui.new_child(
                UiBuilder::new()
                    .id_salt(("pact-missing", target.id()))
                    .max_rect(canvas_rect.shrink2(vec2(12., 10.))),
            );
            inner.label(RichText::new("Missing PACT bundle path.").color(CAPTION));
            return;
        };
        let Some(root) = s.workspace.parent() else {
            ui.painter().block(canvas_rect, 0, BACK);
            return;
        };

        let bundle = match self.editor.plugins.load(
            root,
            rel,
            spec["bundle_pin"].as_str().unwrap_or_default(),
        ) {
            Ok(b) => b,
            Err(err) => {
                ui.painter().block(canvas_rect, 0, BACK);
                let mut inner = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("pact-err", target.id()))
                        .max_rect(canvas_rect.shrink2(vec2(12., 10.))),
                );
                inner.label(RichText::new(err).color(ORANGE));
                return;
            }
        };
        let manifest = &bundle.manifest;
        let plugin_theme = &bundle.theme;
        let params = current_params(manifest, spec);
        let focused = FocusedView::from_saved(spec, manifest, &plugin_theme.spec);
        let fp = focused.as_ref().map_or(&bundle.ui, |view| &view.ui);
        let has_faceplate = bundle.has_faceplate;
        let id = target.id();
        let field = target.cmd_field();

        let mut telemetry: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        let levels = match target {
            Target::Track(id) => self.fl_level_track(id),
            Target::Effect { owner, .. } => owner.map_or([0.; 2], |id| self.fl_level_track(id)),
        };
        for t in &manifest.telemetry {
            if t.kind == TelemetryKind::Meter {
                telemetry.insert(t.key.clone(), levels.to_vec());
            }
        }

        let mut switch_cmd: Option<Value> = None;
        let prefix = format!("pact-{id}");
        let clip = canvas_rect.intersect(ui.clip_rect());

        let actions = {
            let p = ui.painter().with_clip_rect(clip);
            paint_plugin_backdrop(&p, canvas_rect, plugin_theme, focused.is_some());
            let mut body_rect = canvas_rect;
            if let Some(av) = &focused {
                const AGENT_BAR_H: f32 = 36.0;
                let bar_rect = Rect::from_min_size(
                    canvas_rect.min,
                    vec2(canvas_rect.width(), AGENT_BAR_H.min(canvas_rect.height())),
                );
                let bar_fill = faceplate::blend(plugin_theme.panel, plugin_theme.accent, 0.14);
                p.rect_filled(bar_rect, CornerRadius::ZERO, bar_fill);
                p.line_segment(
                    [bar_rect.left_bottom(), bar_rect.right_bottom()],
                    Stroke::new(1.0_f32, rgba(plugin_theme.accent, 95)),
                );
                let mut bar_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("pact-agent-bar", id))
                        .max_rect(bar_rect.shrink2(vec2(14.0, 4.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                bar_ui.set_clip_rect(bar_rect.intersect(clip));
                bar_ui.spacing_mut().item_spacing.x = 8.0;

                let (spark_r, _) = bar_ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                if plugin_theme.glow {
                    bar_ui.painter().circle_filled(
                        spark_r.center(),
                        9.0,
                        rgba(plugin_theme.accent, 38),
                    );
                }
                bar_ui.painter().text(
                    spark_r.center(),
                    Align2::CENTER_CENTER,
                    ph::SPARKLE,
                    FontId::proportional(14.5),
                    plugin_theme.accent,
                );
                let lbl = bar_ui.label(
                    RichText::new(&av.title)
                        .strong()
                        .size(13.5)
                        .color(plugin_theme.text),
                );
                self.pages
                    .probe(&format!("pact-view-{id}-jit"), lbl.rect.center());
                Frame::NONE
                    .fill(rgba(plugin_theme.accent, 28))
                    .stroke(Stroke::new(1.0_f32, rgba(plugin_theme.accent, 105)))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(5, 1))
                    .show(&mut bar_ui, |ui| {
                        ui.label(
                            RichText::new("AGENT VIEW")
                                .size(9.0)
                                .strong()
                                .color(plugin_theme.accent),
                        );
                    });

                bar_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let back_label = if has_faceplate { "Plugin UI" } else { "Back" };
                    let back = ui.add(
                        Button::new(
                            RichText::new(back_label)
                                .size(11.0)
                                .strong()
                                .color(plugin_theme.text),
                        )
                        .fill(plugin_theme.background)
                        .stroke(Stroke::new(1.0_f32, plugin_theme.border))
                        .corner_radius(CornerRadius::same(4))
                        .min_size(vec2(72.0, 22.0)),
                    );
                    self.pages
                        .probe(&format!("pact-view-{id}-back"), back.rect.center());
                    if back.hovered() {
                        self.hint(if has_faceplate {
                            "Return to the full plugin faceplate"
                        } else {
                            "Return to all plugin controls"
                        });
                    }
                    if back.clicked() {
                        switch_cmd = Some(json!({
                            "op": "plugin_view",
                            field: id,
                            "clear": true
                        }));
                    }
                });

                body_rect.min.y = bar_rect.bottom();
            }
            let view_id = focused.as_ref().map(|v| &v.id);
            let mut body_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(("pact-body", id, view_id))
                    .max_rect(body_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            body_ui.set_clip_rect(body_rect.intersect(clip));
            let mut render = |ui: &mut Ui| {
                faceplate::render_faceplate(
                    ui,
                    fp,
                    plugin_theme,
                    manifest,
                    &params,
                    &telemetry,
                    &prefix,
                    |name, at| self.pages.probe(name, at),
                )
            };
            ScrollArea::both()
                .id_salt(("pact-scroll", id, view_id))
                .auto_shrink([false, false])
                .show(&mut body_ui, |ui| {
                    let Some(view_id) = view_id else {
                        return render(ui);
                    };
                    let size_key = Id::new(("focused-size", id, view_id));
                    let prev_size = ui.ctx().data(|m| m.get_temp::<Vec2>(size_key));
                    let avail = body_rect.size();
                    let pad_x = prev_size.map_or(16.0, |sz| ((avail.x - sz.x) * 0.5).max(16.0));
                    let pad_y =
                        prev_size.map_or(18.0, |sz| ((avail.y - sz.y) * 0.36).clamp(16.0, 72.0));
                    ui.add_space(pad_y);
                    let response = ui
                        .horizontal(|ui| {
                            ui.add_space(pad_x);
                            if view_has_card_structure(&fp.body) {
                                return ui.scope(render);
                            }
                            let radius = plugin_theme
                                .spec
                                .default_control
                                .corner_radius
                                .round()
                                .clamp(4.0, 10.0) as u8;
                            let panel = Frame::NONE
                                .fill(plugin_theme.panel)
                                .stroke(Stroke::new(1.0_f32, plugin_theme.border))
                                .corner_radius(CornerRadius::same(radius))
                                .inner_margin(Margin::symmetric(6, 3))
                                .show(ui, render);
                            let r = panel.response.rect;
                            let top_bar = Rect::from_min_max(
                                pos2(r.left() + radius as f32, r.top() + 0.5),
                                pos2(r.right() - radius as f32, r.top() + 2.5),
                            );
                            ui.painter().rect_filled(
                                top_bar,
                                CornerRadius::same(1),
                                rgba(plugin_theme.accent, 215),
                            );
                            panel
                        })
                        .inner;
                    let measured = response.response.rect.size();
                    if measured.x > 0.0
                        && prev_size.is_none_or(|prev| (prev - measured).length() > 1.0)
                    {
                        ui.ctx().data_mut(|m| m.insert_temp(size_key, measured));
                        ui.ctx().request_repaint();
                    }
                    ui.add_space(16.0);
                    response.inner
                })
                .inner
        };

        if let Some(cmd) = switch_cmd {
            self.edit(cmd);
        }

        let mut changes = BTreeMap::new();
        for act in actions {
            match act {
                SurfaceAction::SetParam {
                    key,
                    value,
                    commit: true,
                } => {
                    changes.insert(key, value);
                }
                SurfaceAction::SetParam { commit: false, .. } => {}
                SurfaceAction::InvokeTool { tool, args } => {
                    self.edit(json!({
                        "op": "plugin_tool",
                        field: id,
                        "tool": tool,
                        "arguments": args
                    }));
                }
            }
        }
        if !changes.is_empty() {
            self.edit(json!({"op":"plugin_set",field:id,"params":changes}));
        }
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
            let target = Target::Effect { id, owner };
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
    assert!(!cached.has_faceplate);
    assert_eq!(cached.ui, auto_view(&bundle.manifest).ui);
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
