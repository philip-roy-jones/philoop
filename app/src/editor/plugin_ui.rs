use super::*;
use crate::controls::{Knob, Light, GREEN, ORANGE};
use oac_spec::{LayoutKind, Manifest, ParamKind, ParamSpec, ViewNode, ViewSpec};
use oac_ui::{
    render_view_with_controls, RenderOptions, ResolvedTheme, SurfaceAction, SurfaceState,
};
use philoop_engine::pact::{
    self,
    spec::{FaceplateSpec, PluginBundle},
};
use philoop_music::parameter::pact::{
    can_automate, current_params, resolve as resolve_pact, with_defaults,
};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

mod presets;

const BACK: Color32 = rgb(0x272d31);
const HEAD: Color32 = rgb(0x21272b);
const CARD: Color32 = rgb(0x2f3539);
const CARD_LINE: Color32 = rgb(0x454d52);
const PILL_BG: Color32 = rgb(0x23292d);
const PILL_ACTIVE: Color32 = rgb(0x3a4247);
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

fn view_has_card_structure(node: &ViewNode) -> bool {
    match node {
        ViewNode::Layout {
            kind: LayoutKind::Group | LayoutKind::Tabs,
            ..
        } => true,
        ViewNode::Layout { children, .. } if !children.is_empty() => children.iter().all(|c| {
            matches!(
                c,
                ViewNode::Layout {
                    kind: LayoutKind::Group | LayoutKind::Tabs,
                    ..
                }
            )
        }),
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
    fn window(self) -> Win {
        match self {
            Self::Track(id) => Win::Instrument(id.into()),
            Self::Effect { id, .. } => Win::Effect(id.into()),
        }
    }

    fn automation(self) -> Option<(&'a str, String)> {
        match self {
            Self::Track(id) => Some((id, "instrument/".into())),
            Self::Effect { id, owner } => Some((owner?, format!("effect/{id}/"))),
        }
    }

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
    ui: Option<FaceplateSpec>,
}

struct AutomationSearch {
    window: Win,
    query: String,
    focus: bool,
}

fn automatable_controls<'a>(manifest: &'a Manifest, spec: &Value) -> BTreeMap<u32, &'a ParamSpec> {
    manifest
        .params
        .iter()
        .filter(|p| can_automate(manifest, spec, p))
        .map(|p| (p.id, p))
        .collect()
}

impl AutomationSearch {
    fn show(
        &mut self,
        ctx: &Context,
        name: &str,
        controls: &BTreeMap<u32, &ParamSpec>,
        saved: impl Fn(&str) -> bool,
    ) -> crate::modal::ModalResponse<Option<String>> {
        crate::modal::Modal::new(
            Id::new(("automation-search", &self.window)),
            format!("Automate · {name}"),
        )
        .width(340.)
        .show(ctx, |ui| {
            let edit = ui.add(
                TextEdit::singleline(&mut self.query)
                    .hint_text("Search controls")
                    .desired_width(f32::INFINITY),
            );
            if self.focus {
                edit.request_focus();
                self.focus = false;
            }
            let query = self.query.to_lowercase();
            let matches: Vec<_> = controls
                .values()
                .filter(|p| {
                    if query.is_empty() {
                        return true;
                    }
                    let label = format!("{} {} {}", p.group, p.name, p.key).to_lowercase();
                    query.split_whitespace().all(|word| label.contains(word))
                })
                .collect();
            if matches.is_empty() {
                ui.weak(if controls.is_empty() {
                    "This plug-in has no controls available for automation"
                } else {
                    "No matching controls"
                });
                return None;
            }
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                return Some(matches[0].key.clone());
            }
            let mut selected = None;
            ScrollArea::vertical()
                .id_salt(query)
                .max_height(280.)
                .show_rows(ui, 26., matches.len(), |ui, rows| {
                    for i in rows {
                        let p = matches[i];
                        let label = if p.group.is_empty() || p.name == p.group {
                            p.name.clone()
                        } else {
                            format!("{} · {}", p.group, p.name)
                        };
                        let button = Button::new(&label).selected(saved(&p.key)).truncate();
                        if ui
                            .add_sized([ui.available_width(), 26.], button)
                            .on_hover_text(label)
                            .clicked()
                        {
                            selected = Some(p.key.clone());
                        }
                    }
                });
            selected
        })
    }
}

#[derive(Default)]
pub(crate) struct State {
    bundles: HashMap<(PathBuf, String, String), CachedBundle>,
    editors: HashMap<Win, EmbeddedEditor>,
    graph_search: HashMap<String, String>,
    automation_search: Option<AutomationSearch>,
    settings_open: HashSet<Win>,
}

#[derive(Default)]
struct EmbeddedEditor {
    pin: String,
    surface: pact_ui::EditorSurface,
    presets: pact_ui::PresetEditor,
}

impl State {
    pub(crate) fn forget_song(&mut self) {
        self.bundles.clear();
        self.editors.clear();
        self.graph_search.clear();
        self.automation_search = None;
        self.settings_open.clear();
    }

    fn load(&mut self, root: &Path, rel: &str, pin: &str) -> Result<&CachedBundle, String> {
        let key = (root.to_path_buf(), rel.to_owned(), pin.to_owned());
        if !self.bundles.contains_key(&key) {
            let full = root.join(rel);
            let bundle: PluginBundle = pact::pinned_metadata(&full, pin)
                .map_err(|e| format!("Could not load {rel}: {e:#}"))?;
            self.bundles.insert(
                key.clone(),
                CachedBundle {
                    manifest: with_defaults(bundle.manifest, bundle.default_state.as_ref()),
                    theme: ResolvedTheme::from_spec(bundle.theme),
                    ui: bundle.ui,
                },
            );
        }
        Ok(self.bundles.get(&key).unwrap())
    }

    pub(super) fn display_name(&mut self, root: &Path, rel: &str, pin: &str) -> Option<String> {
        self.load(root, rel, pin)
            .ok()
            .map(|b| b.manifest.name.clone())
    }
}

enum SurfaceMode {
    Monolithic(Box<FaceplateSpec>),
    Stock,
    AgentOac(Box<ViewSpec>),
}

fn resolve_mode(ui: Option<&FaceplateSpec>, spec: &Value) -> SurfaceMode {
    if let Some(obj @ Value::Object(_)) = spec.get("view") {
        if let Ok(v) = serde_json::from_value::<ViewSpec>(obj.clone()) {
            return SurfaceMode::AgentOac(Box::new(v));
        }
    }
    if let Some(fp) = ui {
        SurfaceMode::Monolithic(Box::new(fp.clone()))
    } else {
        SurfaceMode::Stock
    }
}

impl Studio {
    pub(super) fn pact_automation(
        &mut self,
        s: &Song,
        d: &Pages,
        owner: Option<&philoop::TrackView>,
        parameter: &str,
    ) -> Option<philoop_music::parameter::Parameter> {
        let track = owner.map_or("backing", |t| t.id.as_str());
        let (kind, id, key) = philoop_music::automation::device_target(track, parameter)?;
        let spec = &d.score[kind][id];
        let label = if kind == "effects" {
            let strip = owner.map_or(&d.view.master, |t| &t.strip);
            let slot = strip
                .slots
                .iter()
                .position(|fx| fx.as_ref().is_some_and(|fx| fx.id == id))?;
            format!("FX {}", slot + 1)
        } else {
            "Instrument".to_string()
        };
        let bundle = self
            .editor
            .plugins
            .load(
                s.workspace.parent()?,
                spec["files"]["bundle"].as_str()?,
                spec["bundle_pin"].as_str().unwrap_or_default(),
            )
            .ok()?;
        let manifest = &bundle.manifest;
        let mut control = resolve_pact(manifest, spec, key)
            .ok()?
            .bind(parameter.into());
        control.source = Some(format!("{label} · {}", manifest.name));
        Some(control)
    }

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
        let window = target.window();
        let (kind, glyph, tip) = match target {
            Target::Track(_) => (
                "instrument",
                ph::SLIDERS_HORIZONTAL,
                "Wrapper settings (Cut, Swing, Save to Library)",
            ),
            Target::Effect { .. } => (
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
            if target.automation().is_some() {
                let find = ui.button("Find control to automate…");
                self.pages
                    .probe(&format!("{kind}-menu-automate-{id}"), find.rect.center());
                if find.clicked() {
                    self.editor.plugins.automation_search = Some(AutomationSearch {
                        window: window.clone(),
                        query: String::new(),
                        focus: true,
                    });
                    ui.close_menu();
                }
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

    pub(crate) fn route_plugin_input(&mut self, ctx: &Context, input: &mut RawInput) {
        for editor in self.editor.plugins.editors.values_mut() {
            editor.surface.route_input(ctx, input);
        }
    }

    pub(super) fn pact_surface(
        &mut self,
        ui: &mut Ui,
        s: &Song,
        d: &Pages,
        target: Target<'_>,
        canvas_rect: Rect,
    ) {
        let win = target.window();
        let pin = target.spec(d)["bundle_pin"].as_str().unwrap_or_default();
        let editor = self.editor.plugins.editors.entry(win.clone()).or_default();
        if editor.pin != pin {
            *editor = EmbeddedEditor {
                pin: pin.into(),
                ..Default::default()
            };
        }
        let mut surface = std::mem::take(&mut editor.surface);
        surface.show(ui, canvas_rect, |child| {
            self.draw_plugin(child, s, d, target, canvas_rect);
        });
        if let Some(editor) = self.editor.plugins.editors.get_mut(&win) {
            editor.surface = surface;
        }
        if self
            .editor
            .plugins
            .automation_search
            .as_ref()
            .is_some_and(|search| search.window == win)
        {
            self.show_automation_search(ui.ctx(), s, d, target);
        }
    }

    fn show_automation_search(&mut self, ctx: &Context, s: &Song, d: &Pages, target: Target<'_>) {
        let spec = target.spec(d);
        let (Some((track, prefix)), Some(root), Some(rel)) = (
            target.automation(),
            s.workspace.parent(),
            spec["files"]["bundle"].as_str(),
        ) else {
            return;
        };
        let Some(mut search) = self.editor.plugins.automation_search.take() else {
            return;
        };
        let pin = spec["bundle_pin"].as_str().unwrap_or_default();
        let Ok(bundle) = self.editor.plugins.load(root, rel, pin) else {
            return;
        };
        let eligible = automatable_controls(&bundle.manifest, spec);
        let result = search.show(ctx, &bundle.manifest.name, &eligible, |key| {
            d.playlist
                .automation
                .get(track)
                .is_some_and(|lanes| lanes.contains_key(&format!("{prefix}{key}")))
        });
        if let Some(key) = result.inner {
            self.open_automation(track.into(), format!("{prefix}{key}"));
        } else if !result.dismissed {
            self.editor.plugins.automation_search = Some(search);
        }
    }

    fn draw_plugin(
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

        let (manifest, plugin_theme, faceplate_opt) = match self.editor.plugins.load(
            root,
            rel,
            spec["bundle_pin"].as_str().unwrap_or_default(),
        ) {
            Ok(b) => (b.manifest.clone(), b.theme.clone(), b.ui.clone()),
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
        let mut params = current_params(&manifest, spec);
        let automation = target
            .automation()
            .and_then(|(track, prefix)| Some((d.playlist.automation.get(track)?, prefix)));
        let saved = |key: &str| {
            let (lanes, prefix) = automation.as_ref()?;
            lanes.get(&format!("{prefix}{key}"))
        };
        let automated = |key: &str| saved(key).filter(|lane| !lane.bypass);
        if automation.is_some() {
            let tick = self.position_tick(d);
            for (key, value) in &mut params {
                if let Some(current) = automated(key).and_then(|lane| lane.value(tick)) {
                    *value = current;
                }
            }
        }
        let mode = resolve_mode(faceplate_opt.as_ref(), spec);
        let has_faceplate = faceplate_opt.is_some();
        let id = target.id();
        let field = target.cmd_field();

        let mut telemetry: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        let levels = match target {
            Target::Track(id) => self.fl_level_track(id),
            Target::Effect { owner, .. } => owner.map_or([0.; 2], |id| self.fl_level_track(id)),
        };
        for t in &manifest.telemetry {
            if t.kind == oac_spec::TelemetryKind::Meter {
                telemetry.insert(t.key.clone(), levels.to_vec());
            }
        }

        let header = match &mode {
            SurfaceMode::Monolithic(fp) => {
                fp.header.as_ref().map(|header| (header, levels.as_slice()))
            }
            _ => None,
        };
        let canvas_rect =
            self.plugin_header(ui, target, spec, root, &plugin_theme, canvas_rect, header);
        if !canvas_rect.is_positive() {
            return;
        }
        let mut switch_cmd: Option<Value> = None;
        let prefix = format!("pact-{id}");
        let clip = canvas_rect.intersect(ui.clip_rect());
        let mut controls = Vec::new();
        let mut register = |response: &Response, first: &ParamSpec, second: Option<&ParamSpec>| {
            controls.push((response.clone(), first.id, second.map(|p| p.id)));
        };

        let actions = match &mode {
            SurfaceMode::Monolithic(fp) => {
                paint_plugin_backdrop(
                    &ui.painter().with_clip_rect(clip),
                    canvas_rect,
                    &plugin_theme,
                    false,
                );
                let mut body_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("pact-mono", id))
                        .max_rect(canvas_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                body_ui.set_clip_rect(clip);
                let mut recorded_probes: Vec<(String, Pos2)> = Vec::new();
                let acts = ScrollArea::both()
                    .id_salt(("pact-mono-scroll", id))
                    .auto_shrink([false, false])
                    .show(&mut body_ui, |ui| {
                        pact_ui::render_faceplate_body(
                            ui,
                            fp,
                            &plugin_theme,
                            &manifest,
                            &params,
                            &telemetry,
                            &prefix,
                            |name, at| recorded_probes.push((name.to_owned(), at)),
                            &mut register,
                        )
                    })
                    .inner;
                for (name, at) in recorded_probes {
                    self.pages.probe(&name, at);
                }
                acts
            }
            SurfaceMode::AgentOac(av) => {
                let p = ui.painter().with_clip_rect(clip);
                paint_plugin_backdrop(&p, canvas_rect, &plugin_theme, true);

                const AGENT_BAR_H: f32 = 36.0;
                let bar_rect = Rect::from_min_size(
                    canvas_rect.min,
                    vec2(canvas_rect.width(), AGENT_BAR_H.min(canvas_rect.height())),
                );
                let bar_fill = oac_ui::theme::blend(plugin_theme.panel, plugin_theme.accent, 0.14);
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

                let body_rect = Rect::from_min_max(
                    pos2(canvas_rect.left(), bar_rect.bottom()),
                    canvas_rect.max,
                );
                let mut body_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("pact-agent-body", id))
                        .max_rect(body_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                body_ui.set_clip_rect(body_rect.intersect(clip));

                let size_key = Id::new(("oac-agent-size", id, &av.id));
                let prev_size = ui.ctx().data(|m| m.get_temp::<Vec2>(size_key));
                let avail = body_rect.size();
                let pad_x = prev_size
                    .map(|sz| ((avail.x - sz.x) * 0.5).max(16.0))
                    .unwrap_or(16.0);
                let pad_y = prev_size
                    .map(|sz| ((avail.y - sz.y) * 0.36).clamp(16.0, 72.0))
                    .unwrap_or(18.0);

                let needs_bay = !view_has_card_structure(&av.root);
                let radius = plugin_theme
                    .spec
                    .default_control
                    .corner_radius
                    .round()
                    .clamp(4.0, 10.0) as u8;
                let state = SurfaceState {
                    manifest: &manifest,
                    params: &params,
                    telemetry: &telemetry,
                    probe_prefix: &prefix,
                };
                let mut recorded_probes: Vec<(String, Pos2)> = Vec::new();
                let mut measured = Vec2::ZERO;

                let acts = ScrollArea::both()
                    .id_salt(("pact-agent-scroll", id))
                    .auto_shrink([false, false])
                    .show(&mut body_ui, |ui| {
                        ui.add_space(pad_y);
                        let out = ui
                            .horizontal(|ui| {
                                ui.add_space(pad_x);
                                let mut probe_cb = |name: &str, at: Pos2| {
                                    recorded_probes.push((name.to_owned(), at));
                                };
                                let (acts, content_rect) = if needs_bay {
                                    let resp = Frame::NONE
                                        .fill(plugin_theme.panel)
                                        .stroke(Stroke::new(1.0_f32, plugin_theme.border))
                                        .corner_radius(CornerRadius::same(radius))
                                        .inner_margin(Margin {
                                            left: 20,
                                            right: 20,
                                            top: 16,
                                            bottom: 18,
                                        })
                                        .show(ui, |ui| {
                                            render_view_with_controls(
                                                ui,
                                                av,
                                                &state,
                                                &plugin_theme,
                                                RenderOptions { framed: false },
                                                Some(&mut probe_cb),
                                                &mut register,
                                            )
                                        });
                                    let r = resp.response.rect;
                                    let top_bar = Rect::from_min_max(
                                        pos2(r.left() + radius as f32, r.top() + 0.5),
                                        pos2(r.right() - radius as f32, r.top() + 2.5),
                                    );
                                    ui.painter().rect_filled(
                                        top_bar,
                                        CornerRadius::same(1),
                                        rgba(plugin_theme.accent, 215),
                                    );
                                    (resp.inner, r)
                                } else {
                                    let resp = ui.scope(|ui| {
                                        render_view_with_controls(
                                            ui,
                                            av,
                                            &state,
                                            &plugin_theme,
                                            RenderOptions { framed: false },
                                            Some(&mut probe_cb),
                                            &mut register,
                                        )
                                    });
                                    (resp.inner, resp.response.rect)
                                };
                                measured = content_rect.size();
                                ui.add_space(16.0);
                                acts
                            })
                            .inner;
                        ui.add_space(16.0);
                        out
                    })
                    .inner;

                if measured.x > 0.0 && prev_size.is_none_or(|prev| (prev - measured).length() > 1.0)
                {
                    ui.ctx().data_mut(|m| m.insert_temp(size_key, measured));
                    ui.ctx().request_repaint();
                }
                for (name, at) in recorded_probes {
                    self.pages.probe(&name, at);
                }
                acts
            }
            SurfaceMode::Stock => {
                ui.painter()
                    .with_clip_rect(clip)
                    .block(canvas_rect, 0, BACK);
                let mut body_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("pact-stock", id))
                        .max_rect(canvas_rect.shrink2(vec2(12., 10.)))
                        .layout(Layout::top_down(Align::Min)),
                );
                body_ui.set_clip_rect(clip);
                ScrollArea::vertical()
                    .id_salt(("pact-stock-scroll", id))
                    .auto_shrink([false, false])
                    .show(&mut body_ui, |ui| {
                        self.render_stock_ui(ui, id, &manifest, &params, &mut register)
                    })
                    .inner
            }
        };

        if let Some(cmd) = switch_cmd {
            self.edit(cmd);
        }

        if let Some((track, prefix)) = target.automation() {
            let eligible = automatable_controls(&manifest, spec);
            for (response, first, second) in controls {
                let mut keys = std::iter::once(first)
                    .chain(second)
                    .filter_map(|id| eligible.get(&id).copied());
                let Some(p) = keys.next() else { continue };
                let other = keys.next();
                let automated = automated(&p.key).is_some()
                    || other.is_some_and(|p| automated(&p.key).is_some());
                if self.automation_armed() || automated {
                    let color = if self.automation_armed() {
                        ORANGE
                    } else {
                        GREEN
                    };
                    let at = response.rect.right_top() + vec2(-2., 2.);
                    if response.interact_rect.contains(at) {
                        ui.painter().circle_filled(at, 2.5, color);
                    }
                }
                if response.hovered() && !response.dragged() {
                    let label = if let Some(other) = other {
                        format!("{} / {}", p.name, other.name)
                    } else {
                        format!("{} · {}", p.name, p.format_default(params[&p.key]))
                    };
                    let has_lane =
                        saved(&p.key).is_some() || other.is_some_and(|p| saved(&p.key).is_some());
                    self.automation_hint(&label, has_lane);
                }
                response.context_menu(|ui| {
                    for param in std::iter::once(p).chain(other) {
                        if second.is_some() {
                            let axis = if param.id == first { "X" } else { "Y" };
                            ui.weak(format!("{axis} · {}", param.name));
                        }
                        self.automation_menu(
                            ui,
                            track,
                            &format!("{prefix}{}", param.key),
                            saved(&param.key).is_some(),
                        );
                    }
                });
            }
        }
        let mut writes = Vec::new();
        let mut commit_write = false;
        let mut changes = serde_json::Map::new();
        for act in actions {
            match act {
                SurfaceAction::SetParam { key, value, commit } => {
                    if self.suppressed
                        || self.editing_paused()
                        || ui.input(|i| !i.focused || i.key_pressed(Key::Escape))
                    {
                        continue;
                    }
                    let Some(param) = pact::parameter(&manifest, &key).filter(|p| !p.readonly)
                    else {
                        continue;
                    };
                    let key = &param.key;
                    if let (Some((track, prefix)), Ok(control)) =
                        (target.automation(), resolve_pact(&manifest, spec, key))
                    {
                        let name = format!("{prefix}{key}");
                        let recording = self.automation_samples(track, &name).is_some();
                        if recording && !self.automation_armed() {
                            self.cancel_preview();
                            continue;
                        }
                        if recording || (self.automation_armed() && self.playing()) {
                            commit_write |= commit;
                            writes.push(parameter::ControlChange {
                                control: control.bind(name),
                                value,
                            });
                            continue;
                        }
                    }
                    if !commit || (value - params[key]).abs() < 1e-9 {
                        continue;
                    }
                    if automated(key).is_some() {
                        self.status = format!(
                            "Bypass automation to change {}, or arm automation and move the control during playback.",
                            param.name
                        );
                        continue;
                    }
                    changes.insert(key.clone(), json!(value));
                }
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
        if !writes.is_empty() {
            if let Some((track, _)) = target.automation() {
                self.write_controls(d, track, &writes, commit_write);
            }
        }
        if !changes.is_empty() {
            self.edit(json!({"op":"plugin_set",field:id,"params":changes}));
        }
    }

    fn render_stock_ui(
        &mut self,
        ui: &mut Ui,
        id: &str,
        manifest: &Manifest,
        params: &BTreeMap<String, f64>,
        register: oac_ui::ControlFn<'_>,
    ) -> Vec<SurfaceAction> {
        let mut actions = Vec::new();
        if manifest.params.is_empty() && manifest.tools.is_empty() {
            ui.label(
                RichText::new("This plugin exposes no adjustable parameters.")
                    .size(12.5)
                    .color(CAPTION),
            );
            return actions;
        }

        let mut group_order: Vec<String> = Vec::new();
        let mut grouped: BTreeMap<String, Vec<&ParamSpec>> = BTreeMap::new();
        for p in &manifest.params {
            let g = if p.group.trim().is_empty() {
                "Controls".to_owned()
            } else {
                p.group.clone()
            };
            if !grouped.contains_key(&g) {
                group_order.push(g.clone());
            }
            grouped.entry(g).or_default().push(p);
        }

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for group_name in &group_order {
                let specs = &grouped[group_name];
                Frame::NONE
                    .fill(CARD)
                    .stroke(Stroke::new(1.0_f32, CARD_LINE))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(group_name).strong().size(11.0).color(CAPTION));
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
                                for spec in specs {
                                    let val = params
                                        .get(&spec.key)
                                        .copied()
                                        .unwrap_or(spec.default)
                                        .clamp(spec.min, spec.max);
                                    if let Some(act) = self.stock_param(ui, id, spec, val, register)
                                    {
                                        actions.push(act);
                                    }
                                }
                            });
                        });
                    });
            }
        });

        if !manifest.tools.is_empty() {
            ui.add_space(8.0);
            Frame::NONE
                .fill(CARD)
                .stroke(Stroke::new(1.0_f32, CARD_LINE))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Actions").strong().size(11.0).color(CAPTION));
                        for tool in &manifest.tools {
                            let btn = ui
                                .add(
                                    Button::new(RichText::new(&tool.name).size(11.5).color(INK))
                                        .fill(PILL_ACTIVE)
                                        .stroke(Stroke::new(1.0_f32, ORANGE)),
                                )
                                .on_hover_text(&tool.description);
                            self.pages
                                .probe(&format!("pact-{id}-tool-{}", tool.name), btn.rect.center());
                            if btn.hovered() && !tool.description.is_empty() {
                                self.hint(format!("{}: {}", tool.name, tool.description));
                            }
                            if btn.clicked() {
                                actions.push(SurfaceAction::InvokeTool {
                                    tool: tool.name.clone(),
                                    args: json!({}),
                                });
                            }
                        }
                    });
                });
        }

        actions
    }

    fn stock_param(
        &mut self,
        ui: &mut Ui,
        id: &str,
        spec: &ParamSpec,
        value: f64,
        register: oac_ui::ControlFn<'_>,
    ) -> Option<SurfaceAction> {
        let probe_key = format!("pact-{id}-param-{}", spec.key);
        match spec.kind {
            ParamKind::Bool => {
                let on = spec.normalize(value) >= 0.5;
                let mut out = None;
                ui.vertical(|ui| {
                    ui.set_min_width(64.0);
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        let resp = ui.add(
                            Button::new(
                                RichText::new(if on { "ON" } else { "OFF" })
                                    .size(11.0)
                                    .color(if on { LIT } else { CAPTION }),
                            )
                            .fill(if on { rgb(0x3a4f38) } else { PILL_BG })
                            .stroke(Stroke::new(1.0_f32, if on { GREEN } else { CARD_LINE }))
                            .min_size(vec2(42.0, 26.0)),
                        );
                        self.pages.probe(&probe_key, resp.rect.center());
                        register(&resp, spec, None);
                        if resp.clicked() && !spec.readonly {
                            out = Some(SurfaceAction::SetParam {
                                key: spec.key.clone(),
                                value: if on { spec.min } else { spec.max },
                                commit: true,
                            });
                        }
                        ui.label(RichText::new(&spec.name).size(10.5).color(INK));
                    });
                });
                out
            }
            ParamKind::Enum => {
                let idx = (value.round() as isize).max(0) as usize;
                let count = spec.labels.len().max(1);
                let mut picked = None;
                ui.vertical(|ui| {
                    ui.label(RichText::new(&spec.name).size(10.5).color(CAPTION));
                    let resp = ComboBox::from_id_salt(("stock-enum", id, &spec.key))
                        .selected_text(spec.format_default(value))
                        .show_ui(ui, |ui| {
                            for i in 0..count {
                                let label =
                                    spec.labels.get(i).cloned().unwrap_or_else(|| i.to_string());
                                if ui.selectable_label(i == idx, label).clicked() && i != idx {
                                    picked = Some(i as f64);
                                }
                            }
                        });
                    self.pages.probe(&probe_key, resp.response.rect.center());
                    register(&resp.response, spec, None);
                });
                picked
                    .filter(|_| !spec.readonly)
                    .map(|v| SurfaceAction::SetParam {
                        key: spec.key.clone(),
                        value: v.clamp(spec.min, spec.max),
                        commit: true,
                    })
            }
            ParamKind::Float | ParamKind::Int => {
                let norm = spec.normalize(value);
                let default_norm = spec.normalize(spec.default);
                let mut out = None;
                ui.vertical(|ui| {
                    ui.set_min_width(68.0);
                    ui.set_max_width(68.0);
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                        let live = Knob::level(&spec.name, norm, 0.0..=1.0, default_norm)
                            .enabled(!spec.readonly)
                            .probe(&probe_key)
                            .show(ui, Id::new(("stock-knob", id, &spec.key)), rect);
                        self.pages.probe(&probe_key, rect.center());
                        register(&live.response, spec, None);
                        let shown = spec.denormalize(live.value);
                        if live.response.hovered() || live.changed {
                            self.hint(format!("{}: {}", spec.name, spec.format_default(shown)));
                        }
                        ui.label(RichText::new(&spec.name).size(10.5).color(INK));
                        ui.label(
                            RichText::new(spec.format_default(shown))
                                .size(9.5)
                                .color(CAPTION),
                        );
                        if !live.cancel && (live.changed || live.commit) {
                            out = Some(SurfaceAction::SetParam {
                                key: spec.key.clone(),
                                value: shown,
                                commit: live.commit,
                            });
                        }
                    });
                });
                out
            }
        }
    }

    /// The control node ID is shared by the editor, graph and Playlist.
    /// Device-generated controls need no widget-specific automation code.
    pub(super) fn patch_controls(&mut self, ui: &mut Ui, d: &Pages, target: Target<'_>) {
        let id = target.id();
        let kind = match target {
            Target::Track(_) => "instruments",
            Target::Effect { .. } => "effects",
        };
        let (owner, prefix) = target.automation().unzip();
        let lanes = owner.map_or(&Value::Null, |track| {
            &d.score["playlist"]["automation"][track]
        });
        let source = if kind == "effects" { id } else { "Instrument" };
        let controls = philoop_music::parameter::patch::parameters(
            target.spec(d),
            lanes,
            &prefix.unwrap_or_default(),
            source,
        );
        if controls.is_empty() {
            ui.weak("This patch has no available controls");
            return;
        }
        let mut query = String::new();
        if controls.len() > 8 {
            let search = self
                .editor
                .plugins
                .graph_search
                .entry(id.into())
                .or_default();
            ui.add(
                TextEdit::singleline(search)
                    .hint_text("Find a control…")
                    .desired_width(180.),
            );
            query = search.trim().to_lowercase();
        }
        for parameter in controls {
            let control = &parameter.spec;
            let key = &control.name;
            if !query.is_empty() && !key.to_lowercase().contains(&query) {
                continue;
            }
            let current = owner
                .and_then(|track| self.automation_value(track, &control.key))
                .unwrap_or(parameter.base);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                let format = |v: f64| {
                    let mut text = format!("{v:.3}");
                    text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
                    if !control.unit.is_empty() {
                        text.push(' ');
                        text.push_str(&control.unit);
                    }
                    text
                };
                let live = Knob::level(key, current, control.min..=control.max, control.default)
                    .format(format)
                    .probe(&format!("node-{id}-{key}"))
                    .show(ui, Id::new(("patch", kind, id, key)), rect);
                let value = if parameter.mode() == philoop_music::automation::Mode::Step {
                    live.value.round()
                } else {
                    live.value
                };
                ui.vertical(|ui| {
                    ui.label(RichText::new(&control.name).color(INK));
                    ui.label(RichText::new(format(value)).color(CAPTION));
                });
                if live.cancel {
                    self.cancel_preview();
                    return;
                }
                if owner.is_some_and(|track| self.bind_live(ui, track, &control.key, &live, value))
                {
                    return;
                }
                if live.commit && value != parameter.base {
                    self.edit(json!({"op":"arrange","edits":[
                        {"path":[kind,id,"graph","nodes",key,"value"],"value":value}
                    ]}));
                }
            });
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
                    let bypass = philoop_music::parameter::Mixer::Slot(
                        id,
                        philoop_music::parameter::Slot::Bypass,
                    );
                    let bypassed = self.switch_value(track_key, bypass, !fx.enabled);
                    let lit = Light::new(!bypassed)
                        .probe(&format!("effect-light-{id}"))
                        .show(ui, Id::new(("effect-light", id)), light_r);
                    if self.manual_switch(ui, &lit.response, track_key, bypass, bypassed) {
                        self.edit(json!({
                            "op": "route_effect",
                            "track": track_key,
                            "slot": slot_num,
                            "connected": bypassed
                        }));
                    }
                    self.effect_mix_control(
                        ui,
                        (track_key, fx),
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
                Some("patch") => self.patch_controls(ui, d, Target::Effect { id, owner }),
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
    let src = r#"plugin "Gain" {id:"org.test.gain",kind:effect}
param gain: pct = 1.0 (0.0..1.0)
fn process(l:f32,r:f32)->(f32,f32){(l*gain,r*gain)}"#;
    let mut bundle = pact::lang::compile(src).unwrap().bundle;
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
    let manifest = &cache.load(dir.path(), "gain.pact", &pin).unwrap().manifest;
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
