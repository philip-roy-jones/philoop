use super::{PresetAction, PresetEntry, PresetFileChoice, PresetHost, PresetInfo, ResolvedTheme};
use egui::*;
use oac_ui::theme::blend;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{mpsc::TryRecvError, Arc},
    task::Poll,
    time::Duration,
};

impl PresetFileChoice {
    fn poll(&mut self, ui: &Ui) -> Poll<Option<PathBuf>> {
        match self {
            Self::Ready(path) => Poll::Ready(path.take()),
            Self::Pending(receiver) => match receiver.try_recv() {
                Ok(path) => Poll::Ready(path),
                Err(TryRecvError::Disconnected) => Poll::Ready(None),
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                    Poll::Pending
                }
            },
        }
    }
}

pub(super) enum Prompt {
    Browse(Browser),
    Save(SaveForm),
    Problem(String),
}

#[derive(Default)]
pub(super) struct Browser {
    refresh: bool,
    query: String,
    source: &'static str,
    bank: String,
    focused: bool,
    entries: Arc<[PresetEntry]>,
    matches: Vec<usize>,
    banks: BTreeSet<String>,
    file: Option<PresetFileChoice>,
}

#[derive(Default)]
pub(super) struct SaveForm {
    name: String,
    bank: String,
    author: String,
    tags: String,
    description: String,
    focused: bool,
    conflict: bool,
    export: Option<Export>,
}

struct Export {
    info: PresetInfo,
    picker: PresetFileChoice,
}

#[derive(Default)]
struct Keys {
    escape: bool,
    submit: bool,
}

impl Keys {
    fn control(&mut self, response: &Response) {
        if response.clicked() {
            response.request_focus();
        }
        if response.has_focus() || response.lost_focus() {
            self.escape |= response
                .ctx
                .input_mut(|i| i.focused && i.consume_key(Modifiers::NONE, Key::Escape));
        }
    }

    fn field(&mut self, response: &Response) {
        if response.lost_focus() {
            self.submit |= response
                .ctx
                .input_mut(|i| i.focused && i.consume_key(Modifiers::NONE, Key::Enter));
        }
        self.control(response);
    }
}

fn initial_focus(ui: &Ui, id: Id, focused: &mut bool) {
    if !*focused {
        ui.memory_mut(|m| m.request_focus(id));
        *focused = true;
    }
}

fn style(ui: &mut Ui, theme: &ResolvedTheme) {
    let visual = ui.visuals_mut();
    visual.override_text_color = Some(theme.text);
    visual.extreme_bg_color = theme.screen;
    visual.panel_fill = theme.panel;
    visual.window_fill = theme.panel;
    visual.selection.bg_fill = blend(theme.screen, theme.accent, 0.35);
    visual.selection.stroke = Stroke::new(1_f32, theme.accent);
    for (widget, tint) in [
        (&mut visual.widgets.noninteractive, 0.),
        (&mut visual.widgets.inactive, 0.05),
        (&mut visual.widgets.hovered, 0.18),
        (&mut visual.widgets.active, 0.28),
        (&mut visual.widgets.open, 0.24),
    ] {
        widget.fg_stroke.color = theme.text;
        widget.bg_stroke.color = if tint >= 0.18 {
            theme.accent
        } else {
            theme.border
        };
        widget.bg_fill = blend(theme.screen, theme.accent, tint);
        widget.weak_bg_fill = blend(theme.background, theme.accent, tint);
    }
    ui.spacing_mut().item_spacing = vec2(7., 6.);
    ui.spacing_mut().button_padding = vec2(9., 4.);
    ui.spacing_mut().interact_size.y = 26.;
}

impl Prompt {
    fn waiting(&self) -> bool {
        match self {
            Self::Browse(browser) => browser.file.is_some(),
            Self::Save(form) => form.export.is_some(),
            Self::Problem(_) => false,
        }
    }

    pub(super) fn browse() -> Self {
        Self::Browse(Browser::default())
    }
    pub(super) fn save() -> Self {
        Self::Save(SaveForm::default())
    }

    pub(super) fn show(
        &mut self,
        parent: &mut Ui,
        theme: &ResolvedTheme,
        host: &mut impl PresetHost,
        active: &str,
    ) -> (Option<PresetAction>, bool) {
        let title = match self {
            Self::Browse(_) => "Browse presets",
            Self::Save(_) => "Save preset",
            Self::Problem(_) => "Preset unavailable",
        };
        let bounds = parent.available_rect_before_wrap();
        let mut keys = Keys::default();
        let backdrop = parent.id().with(("pact-preset-view", title));
        let focus_close =
            matches!(self, Self::Problem(_)) && parent.ctx().read_response(backdrop).is_none();
        parent.advance_cursor_after_rect(bounds);
        keys.control(&parent.interact(bounds, backdrop, Sense::click()));
        let inset = if bounds.width() < 260. { 6. } else { 12. };
        let mut panel = parent.new_child(
            UiBuilder::new()
                .id_salt(("pact-presets", title))
                .max_rect(bounds.shrink2(vec2(inset, 8.)))
                .layout(Layout::top_down(Align::Min)),
        );
        panel.set_clip_rect(bounds.intersect(parent.clip_rect()));
        panel.painter().rect_filled(bounds, 0, theme.background);
        style(&mut panel, theme);
        let waiting = self.waiting();
        let close = panel
            .horizontal(|ui| {
                let heading = if ui.available_width() < 166. {
                    "Presets"
                } else {
                    title
                };
                ui.label(
                    RichText::new(heading)
                        .size(15.)
                        .strong()
                        .color(theme.accent),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let button =
                        ui.add_sized([28., 26.], Button::new(RichText::new("×").size(17.)));
                    host.probe("close", button.rect.center());
                    if focus_close {
                        button.request_focus();
                    }
                    keys.control(&button);
                    button
                })
                .inner
            })
            .inner;
        if close.clicked() || keys.escape {
            return (None, true);
        }
        panel.separator();
        let action = ScrollArea::vertical()
            .id_salt("preset-content")
            .min_scrolled_height(1.)
            .auto_shrink([false, false])
            .show(&mut panel, |ui| match self {
                Self::Browse(browser) => browser.show(ui, host, theme, active, &mut keys),
                Self::Save(form) => form.show(ui, host, theme, &mut keys),
                Self::Problem(message) => {
                    ui.label(message.as_str());
                    None
                }
            })
            .inner;
        if !waiting && self.waiting() {
            close.request_focus();
        }
        if keys.escape {
            (None, true)
        } else {
            (action, false)
        }
    }
}

impl Browser {
    pub(super) fn set_entries(&mut self, entries: Arc<[PresetEntry]>) {
        if !Arc::ptr_eq(&entries, &self.entries) {
            self.entries = entries;
            self.refresh = true;
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        host: &mut impl PresetHost,
        theme: &ResolvedTheme,
        active: &str,
        keys: &mut Keys,
    ) -> Option<PresetAction> {
        let id = ui.make_persistent_id("query");
        initial_focus(ui, id, &mut self.focused);
        let hint = if ui.available_width() < 300. {
            "Search presets"
        } else {
            "Search names, banks, tags and authors"
        };
        let edit = ui.add(
            TextEdit::singleline(&mut self.query)
                .id(id)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        host.probe("search", edit.rect.center());
        keys.field(&edit);
        let in_source = |p: &PresetEntry, source: &str| source.is_empty() || p.source == source;
        ui.horizontal_wrapped(|ui| {
            if ui.available_width() < 210. {
                ui.spacing_mut().button_padding.x = 4.;
            }
            for (key, label) in [("", "All"), ("factory", "Factory"), ("user", "User")] {
                let button = ui.selectable_value(&mut self.source, key, label);
                keys.control(&button);
                host.probe(&format!("source-{key}"), button.rect.center());
                if button.changed() {
                    self.bank.clear();
                    self.refresh = true;
                }
            }
        });
        let refresh = std::mem::take(&mut self.refresh);
        if refresh {
            self.banks = self
                .entries
                .iter()
                .filter(|p| in_source(p, self.source) && !p.bank.is_empty())
                .map(|p| p.bank.clone())
                .collect();
            if !self.banks.contains(&self.bank) {
                self.bank.clear();
            }
        }
        let mut filter_changed = edit.changed() || refresh;
        if !self.banks.is_empty() {
            ScrollArea::horizontal()
                .id_salt(("banks", self.source))
                .min_scrolled_width(1.)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for bank in std::iter::once("").chain(self.banks.iter().map(String::as_str))
                        {
                            let label = if bank.is_empty() { "All banks" } else { bank };
                            let button = ui.selectable_label(self.bank == bank, label);
                            keys.control(&button);
                            host.probe(&format!("bank-{bank}"), button.rect.center());
                            if button.clicked() {
                                self.bank = bank.into();
                                filter_changed = true;
                            }
                        }
                    })
                });
        }
        ui.separator();
        if filter_changed {
            self.matches = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    in_source(p, self.source)
                        && (self.bank.is_empty() || p.bank == self.bank)
                        && p.matches(&self.query)
                })
                .map(|(index, _)| index)
                .collect();
        }
        let files = self.file.is_some() || host.files().is_some();
        let mut chosen = None;
        let height = (ui.available_height() - 36.).max(94.);
        ScrollArea::vertical()
            .id_salt((&self.query, self.source, &self.bank))
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show_rows(ui, 30., self.matches.len(), |ui, rows| {
                if self.matches.is_empty() {
                    ui.weak("No presets match these filters.");
                }
                for i in rows {
                    let entry = &self.entries[self.matches[i]];
                    let source = match entry.source.as_str() {
                        "factory" => "Factory",
                        "user" => "User",
                        _ => "Reset to plugin settings",
                    };
                    let tags = entry.tags.join(", ");
                    let detail = [
                        source,
                        &entry.bank,
                        &entry.author,
                        &tags,
                        &entry.description,
                    ]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                    let mut text = text::LayoutJob::default();
                    text.append(
                        &entry.name,
                        0.,
                        TextFormat::simple(FontId::proportional(14.), theme.text),
                    );
                    text.append(
                        &detail,
                        12.,
                        TextFormat::simple(FontId::proportional(12.), theme.muted),
                    );
                    let button = ui.add(
                        Button::new(text)
                            .min_size(vec2(ui.available_width(), 30.))
                            .selected(active == entry.id)
                            .truncate(),
                    );
                    keys.control(&button);
                    host.probe(&format!("item-{}", entry.id), button.rect.center());
                    if button.clicked() {
                        chosen = Some(PresetAction::load(entry));
                    }
                }
            });
        if keys.submit {
            chosen = self
                .matches
                .first()
                .map(|&i| PresetAction::load(&self.entries[i]));
        }
        ui.horizontal(|ui| {
            if files {
                let waiting = self.file.is_some();
                let label = if waiting {
                    "Choosing…"
                } else {
                    "Open file…"
                };
                let open = ui.add_enabled(!waiting, Button::new(label));
                keys.control(&open);
                host.probe("open-file", open.rect.center());
                if open.clicked() {
                    self.file = host.files().map(|files| files.open());
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.weak(format!("{} of {}", self.matches.len(), self.entries.len()));
            });
        });
        if let Some(picker) = &mut self.file {
            if let Poll::Ready(path) = picker.poll(ui) {
                self.file = None;
                return chosen.or_else(|| path.map(PresetAction::Open));
            }
        }
        chosen
    }
}

impl SaveForm {
    fn show(
        &mut self,
        ui: &mut Ui,
        host: &mut impl PresetHost,
        theme: &ResolvedTheme,
        keys: &mut Keys,
    ) -> Option<PresetAction> {
        for (label, key, value, hint) in [
            ("Name", "name", &mut self.name, "Preset name"),
            ("Bank", "bank", &mut self.bank, "Optional"),
            ("Author", "author", &mut self.author, "Optional"),
            ("Tags", "tags", &mut self.tags, "Separate tags with commas"),
            (
                "Description",
                "description",
                &mut self.description,
                "Optional",
            ),
        ] {
            ui.label(RichText::new(label).color(theme.muted).size(12.));
            let id = ui.make_persistent_id(key);
            if key == "name" {
                initial_focus(ui, id, &mut self.focused);
            }
            let field = ui.add(
                TextEdit::singleline(value)
                    .id(id)
                    .desired_width(f32::INFINITY)
                    .hint_text(hint),
            );
            keys.field(&field);
            host.probe(&format!("save-{key}"), field.rect.center());
            if field.changed() {
                self.conflict = false;
            }
        }
        let valid = !self.name.trim().is_empty();
        let waiting = self.export.is_some();
        if self.conflict {
            ui.colored_label(theme.warn, "This file already exists. Choose a new name.");
        }
        ui.add_space((ui.available_height() - 44.).max(0.));
        ui.separator();
        let (export, save) = ui
            .horizontal_wrapped(|ui| {
                let compact = ui.available_width() < 185.;
                if compact {
                    ui.spacing_mut().button_padding.x = 5.;
                }
                let export = if waiting || host.files().is_some() {
                    let label = if waiting { "Choosing…" } else { "Export…" };
                    let export = ui.add_enabled(valid && !waiting, Button::new(label));
                    keys.control(&export);
                    host.probe("save-export", export.rect.center());
                    export.clicked()
                } else {
                    false
                };
                let label = if compact { "Save" } else { "Save preset" };
                let save = ui.add_enabled(
                    valid && !waiting,
                    Button::new(RichText::new(label).strong())
                        .fill(blend(theme.panel, theme.accent, 0.26))
                        .stroke(Stroke::new(1_f32, theme.accent)),
                );
                keys.control(&save);
                host.probe("save-confirm", save.rect.center());
                (export, save.clicked())
            })
            .inner;
        if waiting {
            return self.poll_export(ui);
        }
        if !valid || !(save || export || keys.submit) {
            return None;
        }

        let info = PresetInfo {
            name: self.name.trim().to_owned(),
            bank: self.bank.trim().to_owned(),
            author: self.author.trim().to_owned(),
            description: self.description.trim().to_owned(),
            tags: self
                .tags
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        };
        if export {
            let picker = host.files()?.export(&info.name);
            self.conflict = false;
            self.export = Some(Export { info, picker });
            self.poll_export(ui)
        } else {
            Some(PresetAction::Save { info, path: None })
        }
    }

    fn poll_export(&mut self, ui: &Ui) -> Option<PresetAction> {
        let Poll::Ready(path) = self.export.as_mut()?.picker.poll(ui) else {
            return None;
        };
        let info = self.export.take()?.info;
        let dest = path?;
        if dest.exists() {
            self.conflict = true;
            return None;
        }
        Some(PresetAction::Save {
            info,
            path: Some(dest),
        })
    }
}
