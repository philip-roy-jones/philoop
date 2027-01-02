use super::*;
use crate::controls::Live;
use crate::windows::{Dropped, TitleBar, Win, Windows};
use authoring_bridge::Pages;
use std::collections::{BTreeSet, HashMap};

mod browser;
mod instrument;
mod midi_clip;
mod mixer;
mod parameter;
pub(crate) mod webview;
use parameter::EqField;
pub(crate) use parameter::{Control, Gesture, Parameter, Ride, TypeValue};
mod playlist;
pub(crate) use playlist::combine;
mod plugin_ui;
mod roll;
mod routing;
mod toolbar;
#[cfg(test)]
pub(crate) use browser::Label;

fn stroke_points(from: Pos2, to: Pos2) -> impl Iterator<Item = Pos2> {
    let delta = to - from;
    let steps = (delta.length() / 3.).ceil().max(1.) as usize;
    (0..=steps).map(move |k| from + delta * (k as f32 / steps as f32))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Focus {
    #[default]
    None,
    Track(String),
    Notes {
        clip: String,
        instrument: Option<String>,
        events: Vec<String>,
    },
    Clip(String),
    Audio(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Open,
    Toggle,
    Close,
    Forget,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Clipboard {
    pub(crate) notes: Vec<philoop_music::playlist::Note>,
    pub(crate) clips: Vec<(philoop_music::playlist::Placement, u64)>,
    pub(crate) audio_clips: Vec<CopiedAudio>,
    pub(crate) value: Option<f64>,
}

#[derive(Clone, Debug)]
pub(crate) struct CopiedAudio {
    id: String,
    rel_tick: f64,
    len_frames: u64,
    row: Value,
    source: Option<philoop_music::playlist::AudioSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RenameTarget {
    Track(String),
    Clip(String),
    Lane(u16),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RenameColor {
    pub(crate) target: Option<RenameTarget>,
    pub(crate) text: String,
    pub(crate) color: Option<String>,
    pub(crate) focus: bool,
    pub(crate) seed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SavePluginTarget {
    Track(String),
    Effect(String),
}

#[derive(Clone, Debug)]
pub(crate) struct SavePluginPrompt {
    pub(crate) target: SavePluginTarget,
    pub(crate) name: String,
    pub(crate) bake_state: bool,
    pub(crate) focus: bool,
}

pub(crate) fn fl_palette() -> [Color32; 24] {
    [
        rgb(0xb85a5a),
        rgb(0xc47350),
        rgb(0xc7924e),
        rgb(0xc2b24e),
        rgb(0x96b856),
        rgb(0x63b06b),
        rgb(0x52a88c),
        rgb(0x52a0b5),
        rgb(0x5882ba),
        rgb(0x6f6dc2),
        rgb(0x9468bf),
        rgb(0xb865a8),
        rgb(0x8a4747),
        rgb(0x94593e),
        rgb(0x96703c),
        rgb(0x91853c),
        rgb(0x708a42),
        rgb(0x4b8551),
        rgb(0x3f7d69),
        rgb(0x3f7887),
        rgb(0x43628c),
        rgb(0x545291),
        rgb(0x6e4e8f),
        rgb(0x8a4c7e),
    ]
}

pub(crate) fn parse_hex_color(hex: &str) -> Option<Color32> {
    if hex.len() != 7 || !hex.starts_with('#') {
        return None;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).ok()?;
    let g = u8::from_str_radix(&hex[3..5], 16).ok()?;
    let b = u8::from_str_radix(&hex[5..7], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

pub(crate) fn format_hex_color(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pane {
    Playlist,
    Mixer,
}

#[derive(Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Bottom {
    pub(crate) collapsed: bool,
    pub(crate) height: Option<f32>,
}

const DIVIDER: f32 = 6.;

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct WorkspaceLayout {
    #[serde(flatten)]
    pub(crate) windows: Windows,
    pub(crate) bottom: Bottom,
    #[serde(default)]
    pub(crate) rack_width: Option<f32>,
}

pub(crate) struct State {
    pub(crate) windows: Windows,
    pub(crate) bottom: Bottom,
    pub(crate) rack_width: Option<f32>,
    active: Pane,
    pub(crate) rack_rect: Rect,
    pub(crate) picker_rect: Rect,
    pub(crate) playlist_rect: Rect,
    pub(crate) bottom_rect: Rect,
    resizing: Option<f32>,
    pub(crate) track: String,
    pub(crate) tracks: BTreeSet<String>,
    pub(crate) clip: Option<String>,
    clip_pattern: Option<String>,
    part: Option<String>,
    pub(crate) focus: Focus,
    hint: Option<String>,
    pub(crate) clipboard: Clipboard,
    pub(crate) rename: RenameColor,
    pub(crate) type_value: Option<TypeValue>,
    pub(crate) save_plugin_prompt: Option<SavePluginPrompt>,
    pub(crate) global_snap: usize,
    pub(crate) allow_left_resize: bool,
    pub(crate) clock_bars: bool,
    drawing: bool,
    queue: Vec<(Act, Win)>,
    pub(crate) roll_alt_wheel: f32,
    pub(crate) meters: Meters,
    pub(crate) browser: browser::State,
    playlist: playlist::State,
    roll: roll::State,
    mixer: mixer::State,
    routing: routing::State,
    pub(crate) plugins: plugin_ui::State,
}

impl Default for State {
    fn default() -> Self {
        Self {
            windows: Windows::default(),
            bottom: Bottom::default(),
            rack_width: None,
            active: Pane::Playlist,
            rack_rect: Rect::NOTHING,
            picker_rect: Rect::NOTHING,
            playlist_rect: Rect::NOTHING,
            bottom_rect: Rect::NOTHING,
            resizing: None,
            track: "backing".into(),
            tracks: ["backing".into()].into(),
            clip: None,
            clip_pattern: None,
            part: None,
            focus: Focus::None,
            hint: None,
            clipboard: Clipboard::default(),
            rename: RenameColor::default(),
            type_value: None,
            save_plugin_prompt: None,
            global_snap: 0,
            allow_left_resize: true,
            clock_bars: false,
            drawing: false,
            queue: vec![],
            roll_alt_wheel: 0.,
            meters: Default::default(),
            browser: Default::default(),
            playlist: Default::default(),
            roll: Default::default(),
            mixer: Default::default(),
            routing: Default::default(),
            plugins: Default::default(),
        }
    }
}

pub(crate) fn track_name(d: &Pages, id: &str) -> String {
    if id == "backing" {
        return "Master".into();
    }
    d.view
        .tracks
        .iter()
        .find(|t| t.id == id)
        .map_or_else(|| id.into(), |t| t.name.clone())
}

pub(crate) fn clip_name(d: &Pages, id: &str) -> String {
    d.view
        .midi_clip(id)
        .map_or_else(|| id.into(), |c| c.name.clone())
}

pub(crate) fn clock(frame: u64, rate: u64) -> String {
    let cs = frame.saturating_mul(100) / rate.max(1);
    format!("{}:{:02}:{:02}", cs / 6000, cs / 100 % 60, cs % 100)
}

pub(crate) fn clock_bars_text(
    clock: &philoop_music::Clock,
    meter: philoop_music::Meter,
    frame: u64,
) -> String {
    let beats = clock.display_beat(frame).unwrap_or(0.).max(0.);
    let ticks = (beats * philoop_music::playlist::PPQ as f64).round() as u64;
    let bar_ticks = meter.bar().max(1);
    let beat_ticks = philoop_music::playlist::PPQ;
    let bar = ticks / bar_ticks + 1;
    let rem = ticks % bar_ticks;
    let beat = rem / beat_ticks + 1;
    let sub = (rem % beat_ticks) * 100 / beat_ticks;
    format!("{bar}:{beat:02}:{sub:02}")
}

impl Studio {
    pub(crate) fn fl_level_track(&self, id: &str) -> [f32; 2] {
        let now = self.ctx.input(|i| i.time);
        Meters::level(&self.editor.meters.tracks, id, now)
    }

    fn save_instrument_item(&mut self, ui: &mut Ui, track: &philoop::TrackView, probe: &str) {
        if track.instrument.as_ref().is_some_and(|i| i.op == "pact") {
            let item = ui.button("Save to Library…");
            self.pages.probe(probe, item.rect.center());
            if item.clicked() {
                self.open_save_plugin_prompt(
                    SavePluginTarget::Track(track.id.clone()),
                    track.name.clone(),
                );
                ui.close_menu();
            }
        }
    }

    pub(crate) fn open_save_plugin_prompt(
        &mut self,
        target: SavePluginTarget,
        default_name: String,
    ) {
        self.editor.save_plugin_prompt = Some(SavePluginPrompt {
            target,
            name: default_name,
            bake_state: true,
            focus: true,
        });
    }

    pub(crate) fn open_rename_color(
        &mut self,
        target: RenameTarget,
        name: String,
        color: Option<String>,
    ) {
        self.editor.rename = RenameColor {
            target: Some(target),
            text: name,
            color,
            focus: true,
            seed: self.editor.rename.seed.wrapping_add(1),
        };
    }

    pub(crate) fn context_rename(&mut self, d: &Pages) {
        match self.active_pane() {
            Some(Pane::Playlist) if !d.view.playlist_order.contains(&self.editor.track) => {}
            Some(Pane::Playlist | Pane::Mixer) => {
                if let Some(t) = mixer::track(d, &self.editor.track) {
                    self.open_rename_color(
                        RenameTarget::Track(t.id.clone()),
                        t.name.clone(),
                        t.strip.color.clone(),
                    );
                }
            }
            None if self.editor.windows.focused() == Some(&Win::MidiClip) => {
                if let Some(c) = self
                    .editor
                    .clip
                    .as_deref()
                    .and_then(|id| d.view.midi_clip(id))
                {
                    self.open_rename_color(
                        RenameTarget::Clip(c.id.clone()),
                        c.name.clone(),
                        c.color.clone(),
                    );
                }
            }
            _ => {}
        }
    }

    fn show_fl_popups(&mut self, ctx: &Context) {
        if let Some(target) = self.editor.rename.target.clone() {
            let mut open = true;
            let mut save = false;
            let (title, unnamed) = match &target {
                RenameTarget::Clip(_) => ("Rename, color clip", "Name".into()),
                RenameTarget::Track(_) => ("Rename, color track", "Name".into()),
                RenameTarget::Lane(n) => {
                    ("Rename, color lane", philoop_music::playlist::lane_name(*n))
                }
            };
            let modal =
                crate::modal::Modal::new(Id::new("fl-rename-color"), title).show(ctx, |ui| {
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.editor.rename.text)
                            .desired_width(220.)
                            .hint_text(RichText::new(unnamed).color(QUIET)),
                    );
                    if self.editor.rename.focus {
                        resp.request_focus();
                        self.editor.rename.focus = false;
                    }
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        save = true;
                        open = false;
                    }
                    ui.add_space(6.);
                    let palette = fl_palette();
                    Grid::new("fl-palette-grid")
                        .spacing(vec2(3., 3.))
                        .show(ui, |ui| {
                            for (i, c) in palette.iter().enumerate() {
                                let hex = format_hex_color(*c);
                                let selected =
                                    self.editor.rename.color.as_deref() == Some(hex.as_str());
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(16., 16.), Sense::click());
                                ui.painter().rect_filled(r, 2., *c);
                                if selected {
                                    ui.painter().rect_stroke(
                                        r,
                                        2.,
                                        Stroke::new(2_f32, WHITE),
                                        StrokeKind::Inside,
                                    );
                                }
                                if resp.clicked() {
                                    self.editor.rename.color = Some(hex);
                                }
                                if (i + 1) % 12 == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        if ui.button("Random").clicked() {
                            self.editor.rename.seed = self
                                .editor
                                .rename
                                .seed
                                .wrapping_mul(1103515245)
                                .wrapping_add(12345);
                            let c = palette[self.editor.rename.seed % palette.len()];
                            self.editor.rename.color = Some(format_hex_color(c));
                        }
                        if ui.button("Default").clicked() {
                            self.editor.rename.color = None;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Cancel").clicked() {
                                open = false;
                            }
                            if ui.button("OK").clicked() {
                                save = true;
                                open = false;
                            }
                        });
                    });
                });
            if modal.dismissed {
                open = false;
            }
            if save {
                let text = self.editor.rename.text.trim().to_owned();
                let color = self.editor.rename.color.clone();
                let edit = match target {
                    RenameTarget::Lane(n) => {
                        Some(json!({"op":"lane","row":n,"name":text,"color":color}))
                    }
                    _ if text.is_empty() => None,
                    RenameTarget::Clip(id) => {
                        Some(json!({"op":"clip","clip":id,"name":text,"color":color}))
                    }
                    RenameTarget::Track(id) => {
                        Some(json!({"op":"track","track":id,"name":text,"color":color}))
                    }
                };
                if let Some(edit) = edit {
                    self.edit(edit);
                }
            }
            if !open {
                self.editor.rename.target = None;
            }
        }
        self.show_type_value(ctx);
        if let Some(target) = self
            .editor
            .save_plugin_prompt
            .as_ref()
            .map(|p| p.target.clone())
        {
            let mut open = true;
            let mut save_library = false;
            let mut export_file = false;
            let title = match &target {
                SavePluginTarget::Track(_) => "Save instrument to Library",
                SavePluginTarget::Effect(_) => "Save effect to Library",
            };
            let modal = crate::modal::Modal::new(Id::new("fl-save-plugin-prompt"), title)
                .min_width(320.)
                .show(ctx, |ui| {
                    let mut can_save = false;
                    if let Some(prompt) = &mut self.editor.save_plugin_prompt {
                        ui.label(RichText::new("Name").size(12.).color(QUIET));
                        let resp = ui.add(
                            TextEdit::singleline(&mut prompt.name)
                                .desired_width(300.)
                                .hint_text("Plugin name"),
                        );
                        self.pages.probe("save-plugin-name", resp.rect.center());
                        if prompt.focus {
                            resp.request_focus();
                            prompt.focus = false;
                        }
                        can_save = !prompt.name.trim().is_empty();
                        ui.add_space(6.);
                        let bake = ui.checkbox(&mut prompt.bake_state, "Include current settings");
                        self.pages.probe("save-plugin-bake", bake.rect.center());
                        ui.add_space(4.);
                        ui.label(
                            RichText::new(
                                "Saves to your Philoop Library so it appears in the Browser across all projects.",
                            )
                            .size(11.5)
                            .color(QUIET),
                        );
                    }
                    if can_save && ui.input(|i| i.key_pressed(Key::Enter)) {
                        save_library = true;
                        open = false;
                    }
                    ui.add_space(10.);
                    ui.horizontal(|ui| {
                        let exp = ui.add_enabled(can_save, Button::new("Export .pact…"));
                        self.pages.probe("save-plugin-export", exp.rect.center());
                        if exp.clicked() {
                            export_file = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cancel = ui.button("Cancel");
                            self.pages
                                .probe("save-plugin-cancel", cancel.rect.center());
                            if cancel.clicked() {
                                open = false;
                            }
                            let ok = ui.add_enabled(can_save, Button::new("Save to Library"));
                            self.pages.probe("save-plugin-confirm", ok.rect.center());
                            if ok.clicked() {
                                save_library = true;
                                open = false;
                            }
                        });
                    });
                });
            if modal.dismissed {
                open = false;
            }
            if save_library || export_file {
                let (name, bake_state) = self
                    .editor
                    .save_plugin_prompt
                    .as_ref()
                    .map(|p| (p.name.trim().to_owned(), p.bake_state))
                    .unwrap_or_default();
                if !name.is_empty() {
                    let (field, id) = match &target {
                        SavePluginTarget::Track(id) => ("track", id.as_str()),
                        SavePluginTarget::Effect(id) => ("effect", id.as_str()),
                    };
                    if export_file {
                        let slug: String = name
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                                    c.to_ascii_lowercase()
                                } else {
                                    '-'
                                }
                            })
                            .collect::<String>()
                            .trim_matches('-')
                            .to_owned();
                        let file_name = if slug.is_empty() {
                            "plugin.pact".to_owned()
                        } else {
                            format!("{slug}.pact")
                        };
                        #[cfg(not(test))]
                        let picked = rfd::FileDialog::new()
                            .set_title("Export PACT plugin")
                            .add_filter("PACT plugins", &["pact"])
                            .set_file_name(&file_name)
                            .save_file();
                        #[cfg(test)]
                        let picked = {
                            let _ = &file_name;
                            self.probes.save_path.take()
                        };
                        if let Some(dest) = picked {
                            self.send(json!({
                                "op": "save_plugin",
                                field: id,
                                "name": name,
                                "bake_state": bake_state,
                                "path": dest,
                                "overwrite": true,
                            }));
                            open = false;
                        }
                    } else if save_library {
                        let mut cmd = json!({
                            "op": "save_plugin",
                            field: id,
                            "name": name,
                            "bake_state": bake_state,
                        });
                        if let Some(lib_dir) = self.plugin_library_dir() {
                            cmd["library_dir"] = json!(lib_dir);
                        }
                        self.send(cmd);
                    }
                }
            }
            if !open {
                self.editor.save_plugin_prompt = None;
            }
        }
    }

    pub(crate) fn select_track(&mut self, id: &str) {
        self.editor.track = id.into();
        self.editor.tracks = [id.into()].into();
        self.focus(Focus::Track(id.into()));
    }

    pub(crate) fn open_instrument(&mut self, track: &str) {
        self.open_window(Win::Instrument(track.into()));
    }

    #[cfg(test)]
    pub(crate) fn track(&self, s: &Song) -> usize {
        s.tracks
            .iter()
            .position(|t| t.id == self.editor.track)
            .unwrap_or(0)
    }

    pub(crate) fn open_window(&mut self, win: Win) {
        self.window_do(Act::Open, win);
    }

    pub(crate) fn toggle_window(&mut self, win: Win) {
        if self.editor.drawing {
            self.editor.queue.push((Act::Toggle, win));
        } else if self.editor.windows.front() == Some(&win) {
            self.close_window(win);
        } else {
            self.open_window(win);
        }
    }

    pub(crate) fn close_window(&mut self, win: Win) {
        self.window_do(Act::Close, win);
    }

    fn window_do(&mut self, act: Act, win: Win) {
        if self.editor.drawing {
            self.editor.queue.push((act, win));
            return;
        }
        let w = &mut self.editor.windows;
        match act {
            Act::Open => {
                if !matches!(win, Win::Effect(_))
                    && w.state(&win) == Some(windows::State::Minimized)
                {
                    w.minimize(&win);
                }
                w.open(&win);
            }
            Act::Toggle => self.toggle_window(win),
            Act::Close => w.close(&win),
            Act::Forget => w.forget(&win),
        }
    }

    pub(crate) fn hint(&mut self, text: impl Into<String>) {
        self.editor.hint = Some(text.into());
    }

    /// What a light does for a channel or lane that can be soloed.
    fn solo_hint(&mut self, action: &str) {
        let modifier = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        self.hint(format!(
            "{action}   Right-click solo   {modifier}+right-click add/remove"
        ));
    }

    fn plus_button(&mut self, ui: &Ui, r: Rect, id: impl std::hash::Hash, action: &str) -> bool {
        let button = target(ui, r, id).on_hover_text(action);
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), action));
        let (fill, edge, ink) = if button.hovered() {
            self.hint(action);
            (rgb(0x34363e), DEFAULT_CLIP_COLOR, WHITE)
        } else {
            (rgb(0x212227), LINE, QUIET)
        };
        let p = ui.painter();
        p.block(r, 2, fill);
        p.outline(r, 2, edge);
        p.label(r.center(), Align2::CENTER_CENTER, ph::PLUS, 22., ink);
        button.clicked()
    }

    pub(crate) fn focus(&mut self, focus: Focus) {
        self.editor.routing.follow_focus();
        self.editor.focus = focus;
    }

    pub(crate) fn song_position(&mut self, frame: u64) {
        let Some(s) = self.song.clone() else {
            return;
        };
        if self.range.is_some() {
            self.jump(self.in_range(frame), false);
        } else {
            self.seek_to(&s, frame);
        }
    }

    fn in_range(&self, frame: u64) -> u64 {
        match self.range {
            Some([a, _]) if frame < a => a,
            Some([a, b]) if frame >= b => a + (frame - a).checked_rem(b - a).unwrap_or(0),
            _ => frame,
        }
    }

    pub(crate) fn fl_follow(&mut self) {
        let Some(d) = self.song.as_ref().and_then(|s| s.pages.as_ref()) else {
            return;
        };
        let mut next_part = None;
        let view = &d.view;
        let open_clip = self.editor.follow_clip(view);
        let exists = |id: &str| id == "backing" || d.score["tracks"].get(id).is_some();
        self.editor.tracks.retain(|id| exists(id));
        if !exists(&self.editor.track) {
            self.editor.track = self
                .editor
                .tracks
                .first()
                .cloned()
                .or_else(|| {
                    view.playlist_order
                        .iter()
                        .find(|id| !id.contains('/'))
                        .cloned()
                })
                .unwrap_or_else(|| "backing".into());
        }
        if !self.editor.tracks.contains(&self.editor.track) {
            self.editor.tracks.insert(self.editor.track.clone());
        }
        if let Some(clip) = open_clip {
            let current = midi_clip::active_part(d, clip, self.editor.part.as_ref());
            if current != self.editor.part.as_ref() {
                self.editor.part = current.cloned();
                if self.editor.windows.focused() == Some(&Win::MidiClip) {
                    next_part = self
                        .editor
                        .part
                        .as_ref()
                        .map(|id| (clip.id.clone(), id.clone()));
                }
            }
        }
        let mut gone: Vec<_> = self.editor.windows.instruments().into_iter()
            .filter(|w| matches!(w, Win::Instrument(id) if d.score["tracks"][id]["kind"] != "instrument"))
            .collect();
        gone.extend(
            self.editor
                .windows
                .effects()
                .into_iter()
                .filter(|w| matches!(w, Win::Effect(id) if d.score["effects"].get(id).is_none())),
        );
        gone.extend(
            self.editor
                .windows
                .source_editors()
                .into_iter()
                .filter(|win| match win {
                    Win::AudioClip(id) => d.score["tracks"][id]["kind"] != "audio",
                    Win::AutomationClip(id) => !d.playlist.curves.contains_key(id),
                    _ => false,
                }),
        );
        let focus_gone = match &self.editor.focus {
            Focus::None => false,
            Focus::Track(id) => !exists(id),
            Focus::Notes {
                clip,
                instrument,
                events,
            } => view
                .midi_clip(clip)
                .and_then(|p| {
                    let pattern = d.playlist.patterns.get(&p.pattern)?;
                    let id = instrument.as_ref().unwrap_or(&p.track);
                    pattern.part(&p.track, id)
                })
                .is_none_or(|part| events.iter().any(|e| !part.contains_key(e))),
            Focus::Clip(id) => view.midi_clip(id).is_none(),
            Focus::Audio(id) => !view.audio.iter().any(|a| a.id == *id),
        };
        let rename_gone = match &self.editor.rename.target {
            None | Some(RenameTarget::Lane(_)) => false,
            Some(RenameTarget::Track(id)) => !exists(id),
            Some(RenameTarget::Clip(id)) => view.midi_clip(id).is_none(),
        };
        let save_gone = self
            .editor
            .save_plugin_prompt
            .as_ref()
            .is_some_and(|prompt| {
                let spec = match &prompt.target {
                    SavePluginTarget::Track(id) => &d.score["instruments"][id],
                    SavePluginTarget::Effect(id) => &d.score["effects"][id],
                };
                spec["op"] != "pact"
            });
        let type_value_gone = self
            .editor
            .type_value
            .as_ref()
            .is_some_and(|v| !v.exists(d));
        for win in gone {
            self.window_do(Act::Forget, win);
        }
        if let Some((clip, id)) = next_part {
            self.select_track(&id);
            self.focus(Focus::Clip(clip));
        } else if focus_gone {
            self.editor.focus = Focus::None;
        }
        if rename_gone {
            self.editor.rename.target = None;
        }
        if save_gone {
            self.editor.save_plugin_prompt = None;
        }
        if type_value_gone {
            self.editor.type_value = None;
        }
    }

    pub(crate) fn fl_opened(&mut self, s: &Song) {
        let track = s
            .pages
            .as_ref()
            .and_then(|d| d.view.playlist_order.iter().find(|id| !id.contains('/')))
            .map_or("backing", String::as_str);
        self.select_track(track);
        self.editor.focus = Focus::None;
        self.editor.clip = None;
        self.editor.clip_pattern = None;
        self.editor.part = None;
        self.editor.windows.close(&Win::MidiClip);
        self.editor.clipboard.clips.clear();
        self.editor.clipboard.audio_clips.clear();
        self.editor.browser.forget_song();
        self.editor.plugins.forget_song();
        self.editor.save_plugin_prompt = None;
        self.editor.meters = Default::default();
        self.editor.rename = Default::default();
        self.editor.type_value = Default::default();
        if self.song.is_none() {
            return;
        }
        for win in self
            .editor
            .windows
            .instruments()
            .into_iter()
            .chain(self.editor.windows.effects())
            .chain(self.editor.windows.source_editors())
        {
            self.window_do(Act::Forget, win);
        }
    }

    pub(crate) fn studio(&mut self, ui: &mut Ui, s: &Song) {
        let r = ui.max_rect();
        let bar = Rect::from_min_max(r.min, pos2(r.right(), r.top() + TOP));
        let hints = self.toolbar(ui, s, bar);
        let mut space = Rect::from_min_max(pos2(r.left(), bar.bottom() + 1.), r.max);
        match &s.pages {
            Some(d) => {
                let width = self.editor.browser.width_in(space.width()).round();
                let side =
                    Rect::from_min_max(space.min, pos2(space.left() + width, space.bottom()));
                space.min.x = side.right() + 1.;
                self.browser(ui, s, d, side);
                self.workspace(ui, s, d, space)
            }
            None => {
                ui.painter().label(
                    space.center(),
                    Align2::CENTER_CENTER,
                    "This song has no Playlist.",
                    16.,
                    QUIET,
                );
            }
        }
        self.show_fl_popups(ui.ctx());
        self.hint_bar(ui, s, hints);
    }

    pub(crate) fn active_pane(&self) -> Option<Pane> {
        self.editor
            .windows
            .focused()
            .is_none()
            .then_some(self.editor.active)
    }

    pub(crate) fn show_pane(&mut self, pane: Pane) {
        self.editor.windows.blur();
        self.editor.active = pane;
        if pane == Pane::Mixer && self.editor.bottom.collapsed {
            self.editor.bottom.collapsed = false;
            self.remember_layout();
            self.ctx.request_repaint();
        }
    }

    pub(crate) fn toggle_mixer(&mut self) {
        if !self.editor.bottom.collapsed {
            self.editor.bottom.collapsed = true;
            self.show_pane(Pane::Playlist);
            self.remember_layout();
        } else {
            self.show_pane(Pane::Mixer);
        }
    }

    fn pane_at(&self, at: Pos2) -> Option<Pane> {
        if self
            .ctx
            .layer_id_at(at)
            .is_some_and(|l| l.order != Order::Background)
        {
            return None;
        }
        if self.editor.playlist_rect.contains(at) {
            Some(Pane::Playlist)
        } else if !self.editor.bottom.collapsed && self.editor.bottom_rect.contains(at) {
            Some(Pane::Mixer)
        } else {
            None
        }
    }

    fn dock_divider(
        &mut self,
        ui: &Ui,
        id: &'static str,
        split: impl Fn(f32) -> Rect,
        size: f32,
        limits: std::ops::RangeInclusive<f32>,
    ) -> Option<f32> {
        let area = split(size);
        let vertical = area.height() > area.width();
        let (cursor, handle) = if vertical {
            (CursorIcon::ResizeHorizontal, vec2(2., 38.))
        } else {
            (CursorIcon::ResizeVertical, vec2(38., 2.))
        };
        let response = ui
            .interact(area, Id::new(id), Sense::drag())
            .on_hover_cursor(cursor);
        if response.drag_started() {
            self.editor.resizing = Some(size);
        }
        let next = response.dragged().then(|| {
            let initial = self.editor.resizing.unwrap_or(size);
            let delta = ui.input(|i| {
                i.pointer
                    .interact_pos()
                    .zip(i.pointer.press_origin())
                    .map_or(Vec2::ZERO, |(now, start)| now - start)
            });
            (initial + if vertical { delta.x } else { -delta.y })
                .clamp(*limits.start(), *limits.end())
                .round()
        });
        if response.drag_stopped() {
            self.editor.resizing = None;
        }
        let divider = split(next.unwrap_or(size));
        self.pages.probe(id, divider.center());
        let p = ui.painter();
        p.block(
            divider,
            0,
            if response.dragged() || response.hovered() {
                LINE
            } else {
                BG
            },
        );
        p.block(Rect::from_center_size(divider.center(), handle), 1, QUIET);
        next
    }

    fn panes(&mut self, ui: &mut Ui, s: &Song, d: &Pages, space: Rect) {
        use windows::BAR;
        self.mixer_song(s, d);
        self.playlist_song(s, d);
        let available = (space.height() - DIVIDER).max(0.);
        let min = 145_f32.min(available / 2.);
        let bottom = self.editor.bottom;
        let mut height = if bottom.collapsed {
            BAR
        } else {
            bottom
                .height
                .unwrap_or(space.height() * 0.4)
                .clamp(min, available - min)
                .round()
        };
        let split = |h| {
            rect(
                space.left(),
                space.bottom() - h - DIVIDER,
                space.width(),
                DIVIDER,
            )
        };
        let p = ui.painter().clone();
        if !bottom.collapsed {
            if let Some(next) =
                self.dock_divider(ui, "dock-divider", split, height, min..=available - min)
            {
                self.editor.bottom.height = Some(next);
                height = next;
            }
        }
        let upper = Rect::from_min_max(space.min, split(height).right_top());
        let lower = Rect::from_min_max(split(height).left_bottom(), space.max);
        self.editor.playlist_rect = upper;
        self.editor.bottom_rect = lower;
        if !self.editing_paused() && ui.input(|i| i.pointer.any_pressed()) {
            if let Some(pane) = ui
                .ctx()
                .pointer_interact_pos()
                .and_then(|at| self.pane_at(at))
            {
                self.show_pane(pane);
            }
        }
        if upper.height() > BAR + 1. {
            self.pages
                .probe("playlist-header", upper.center_top() + vec2(0., BAR / 2.));
            TitleBar::pane(
                ui,
                "Playlist",
                upper,
                upper.left(),
                self.active_pane() == Some(Pane::Playlist),
                |ui, bar| self.playlist(ui, bar, s, d),
            );
        }
        let toggle = rect(
            lower.left(),
            lower.top(),
            if bottom.collapsed { 84. } else { BAR },
            BAR,
        );
        let button = target(ui, toggle, "mixer-toggle").on_hover_text(if bottom.collapsed {
            "Show Mixer   F9"
        } else {
            "Hide Mixer   F9"
        });
        self.pages.probe("mixer-toggle", toggle.center());
        if button.clicked() {
            self.toggle_mixer();
        }
        p.block(toggle, 0, if button.hovered() { HEADER } else { PANEL });
        p.label(
            toggle.left_center() + vec2(BAR / 2., 0.),
            Align2::CENTER_CENTER,
            if bottom.collapsed {
                ph::CARET_UP
            } else {
                ph::CARET_DOWN
            },
            14.,
            if button.hovered() { WHITE } else { QUIET },
        );
        if bottom.collapsed || lower.height() <= BAR + 1. {
            p.block(Rect::from_min_max(toggle.right_top(), lower.max), 0, PANEL);
            p.label(
                toggle.left_center() + vec2(BAR, 0.),
                Align2::LEFT_CENTER,
                "Mixer",
                13.,
                WHITE,
            );
            return;
        }
        self.pages.probe("mixer-body", lower.center());
        let focused = self.active_pane() == Some(Pane::Mixer);
        TitleBar::pane(ui, "Mixer", lower, toggle.right(), focused, |ui, bar| {
            self.mixer(ui, bar, s, d)
        });
    }

    fn workspace(&mut self, ui: &mut Ui, s: &Song, d: &Pages, space: Rect) {
        self.apply_queue();
        let resizing = self.editor.resizing.is_some();
        self.panes(ui, s, d, space);
        let ctx = ui.ctx();
        let mut windows = std::mem::take(&mut self.editor.windows);
        windows.paused = self.editing_paused();
        self.editor.drawing = true;
        self.editor.rack_rect = Rect::NOTHING;
        let shown = windows.show(ctx, space, |win, ui, bar| self.window(win, ui, bar, s, d));
        self.editor.drawing = false;
        self.editor.windows = windows;
        self.apply_queue();
        if !shown.keys.is_empty() {
            self.shortcuts(ctx, s, &shown.keys);
        }
        let had_window_drop = !shown.dropped.is_empty();
        for Dropped { win, files, at } in shown.dropped {
            let paths: Vec<PathBuf> = files.into_iter().filter_map(|f| f.path).collect();
            if !paths.is_empty() {
                self.dropped(s, d, &win, paths, at);
            }
        }
        // EXTERNAL: An unplaced drop, as Windows sends during some drags, joins the
        //   shown session's message: attaching changes nothing in the song.
        let session = self.editor.browser.shows_session() && self.agent.shown().is_some();
        if !self.editor.windows.paused && !had_window_drop {
            let files: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect()
            });
            match crate::drop_point(ctx) {
                _ if files.is_empty() => {}
                Some(at)
                    if !self.editor.browser.collapsed && self.editor.browser.rect.contains(at) =>
                {
                    if files.len() == 1 && philoop::is_song_path(&files[0]) {
                        self.prompt_open(files.into_iter().next().unwrap());
                    } else {
                        self.browser_files(files);
                    }
                }
                _ if files.len() == 1 && philoop::is_song_path(&files[0]) => {
                    self.prompt_open(files.into_iter().next().unwrap());
                }
                Some(at) => match self.pane_at(at) {
                    Some(Pane::Playlist) if self.editor.picker_rect.contains(at) => {
                        self.rack_files(browser::RackArea::Picker, d, files, at);
                    }
                    Some(Pane::Playlist) => self.playlist_drop(s, d, files, Some(at)),
                    Some(Pane::Mixer) => self.mixer_drop(d, files, Some(at)),
                    _ => {}
                },
                None if session => self.attach(files),
                _ => {}
            }
        }
        if !session && self.agent.recording() {
            if let Some(e) = self.agent.finish_recording() {
                self.dialog = Dialog::Error(e);
            }
        }
        if shown.changed || (resizing && self.editor.resizing.is_none()) {
            self.remember_layout();
        }
    }

    fn apply_queue(&mut self) {
        for (act, win) in std::mem::take(&mut self.editor.queue) {
            self.window_do(act, win);
        }
    }

    fn window(&mut self, win: &Win, ui: &mut Ui, bar: &mut TitleBar, s: &Song, d: &Pages) {
        match win {
            Win::Instrument(id) => self.instrument(id, ui, bar, s, d),
            Win::Effect(id) => self.effect_window(ui, bar, s, d, id),
            Win::MidiClip => self.midi_clip_editor(ui, bar, s, d),
            Win::AudioClip(id) => self.audio_clip_editor(ui, bar, s, d, id),
            Win::AutomationClip(id) => self.automation_clip_editor(ui, bar, s, d, id),
            Win::Routing => self.routing_window(ui, bar, s, d),
        }
    }

    fn dropped(&mut self, s: &Song, d: &Pages, win: &Win, files: Vec<PathBuf>, at: Option<Pos2>) {
        if files.len() == 1 && philoop::is_song_path(&files[0]) {
            self.prompt_open(files.into_iter().next().unwrap());
            return;
        }
        match win {
            Win::Instrument(id) => self.instrument_drop(s, d, id, files),
            Win::MidiClip => {
                if let Some(at) = at.filter(|p| self.editor.rack_rect.contains(*p)) {
                    self.rack_files(browser::RackArea::Instruments, d, files, at);
                }
            }
            Win::AudioClip(id) => match files.as_slice() {
                [file]
                    if matches!(
                        browser::Item::from_file(file.clone()),
                        Some(browser::Item::Sample(_))
                    ) =>
                {
                    self.load_audio_source(id, file);
                }
                _ => self.status = "Drop one WAV or AIFF file into the audio clip".into(),
            },
            Win::Effect(_) | Win::Routing | Win::AutomationClip(_) => {}
        }
    }

    pub(crate) fn remember_layout(&self) {
        match serde_json::to_value(WorkspaceLayout {
            windows: self.editor.windows.clone(),
            bottom: self.editor.bottom,
            rack_width: self.editor.rack_width,
        }) {
            Ok(layout) => self.remember("windows", layout),
            Err(e) => eprintln!("Could not keep the window layout: {e:#}"),
        }
    }

    pub(crate) fn default_layout(&mut self) {
        self.editor.windows = Windows::default();
        self.editor.bottom = Bottom::default();
        self.editor.rack_width = None;
        self.editor.active = Pane::Playlist;
        self.editor.resizing = None;
        self.editor.browser.default_layout();
        self.remember_layout();
        self.remember_browser();
    }

    pub(crate) fn fl_frame(&mut self) {
        self.editor.hint = None;
        if self.editor.meters.moving(self.ctx.input(|i| i.time)) {
            self.ctx.request_repaint();
        }
        self.fl_follow();
        self.retain_plugin_editors();
    }
}

const METER_FALL: f32 = 24.;

#[derive(Default)]
pub(crate) struct Meters {
    tracks: HashMap<String, [Fall; 2]>,
}

#[derive(Clone, Copy)]
struct Fall {
    db: f32,
    at: f64,
}

impl Default for Fall {
    fn default() -> Self {
        Self {
            db: controls::FLOOR,
            at: 0.,
        }
    }
}

impl Fall {
    fn at(&self, now: f64) -> f32 {
        (self.db - METER_FALL * (now - self.at).max(0.) as f32).max(controls::FLOOR)
    }
    fn hear(&mut self, gain: f32, now: f64) {
        let db = controls::meter_db(gain);
        if db >= self.at(now) {
            *self = Self { db, at: now };
        }
    }
}

impl Meters {
    pub(crate) fn hear(&mut self, levels: philoop_music::Levels, now: f64) {
        self.tracks.retain(|key, _| levels.tracks.contains_key(key));
        for (key, [l, r]) in levels.tracks {
            let sides = self.tracks.entry(key).or_default();
            sides[0].hear(l, now);
            sides[1].hear(r, now);
        }
    }

    fn level(map: &HashMap<String, [Fall; 2]>, key: &str, now: f64) -> [f32; 2] {
        map.get(key).map_or([0.; 2], |sides| {
            sides.map(|side| match side.at(now) {
                db if db <= controls::FLOOR => 0.,
                db => 10f32.powf(db / 20.),
            })
        })
    }
    fn moving(&self, now: f64) -> bool {
        self.tracks
            .values()
            .flatten()
            .any(|side| side.at(now) > controls::FLOOR)
    }
}

pub(crate) const TOP: f32 = 32.;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_rises_at_once_and_falls_24_db_a_second() {
        let mut meters = Meters::default();
        let level = |m: &Meters, now| Meters::level(&m.tracks, "backing", now)[0];
        let heard = |l: f32| philoop_music::Levels {
            tracks: [
                ("backing".to_owned(), [l, l / 2.]),
                ("kick".to_owned(), [l, l]),
            ]
            .into(),
        };
        meters.hear(heard(0.5), 1.);
        assert!((level(&meters, 1.) - 0.5).abs() < 1e-6);
        meters.hear(heard(0.01), 2.);
        let db = 20. * level(&meters, 2.).log10();
        assert!((db - (20. * 0.5f32.log10() - 24.)).abs() < 0.01, "{db}");
        assert!(meters.moving(2.));
        assert_eq!(level(&meters, 5.), 0.);
        assert!(!meters.moving(5.));
        assert!((Meters::level(&meters.tracks, "kick", 1.)[1] - 0.5).abs() < 1e-6);
        meters.hear(philoop_music::Levels::default(), 6.);
        assert!(meters.tracks.is_empty());
    }

    #[test]
    fn the_clock_counts_minutes_seconds_and_hundredths() {
        assert_eq!(clock(0, 48000), "0:00:00");
        assert_eq!(clock(48000 * 62 + 24000, 48000), "1:02:50");
        assert_eq!(clock(479, 48000), "0:00:00");
        assert_eq!(clock(480, 48000), "0:00:01");
    }
}
