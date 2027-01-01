use super::*;
use crate::controls::{MenuBar, Toggle};
use egui_phosphor::regular as ph;
use philoop_music::playlist::Kind;

const MENUS: [&str; 6] = ["FILE", "EDIT", "ADD", "VIEW", "OPTIONS", "HELP"];

pub(crate) const BROWSER_KEY: &str = "Alt+F8";

fn item(ui: &mut Ui, pages: &mut pages::Editor, key: &str, label: &str, keys: &str) -> bool {
    item_if(ui, pages, key, label, keys, true)
}

fn item_if(
    ui: &mut Ui,
    pages: &mut pages::Editor,
    key: &str,
    label: &str,
    keys: &str,
    enabled: bool,
) -> bool {
    let response = ui.add_enabled(enabled, Button::new(label).shortcut_text(keys));
    pages.probe(&format!("item-{key}"), response.rect.center());
    let clicked = response.clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

impl Studio {
    pub(super) fn toolbar(&mut self, ui: &mut Ui, s: &Song, r: Rect) -> Rect {
        let p = ui.painter().clone();
        p.block(r, 0, HEADER);
        p.rule(r.left_bottom(), r.right_bottom(), LINE);
        let menus = rect(r.left() + 6., r.top() + 3., 366., 26.);
        p.block(menus, 4, rgb(0x2b2c31));
        MenuBar::new(&MENUS)
            .probe("menu")
            .show(ui, Id::new("main-menu"), menus, |title, ui| {
                self.menu(title, ui, s)
            });
        let mut x = menus.right() + 10.;
        let play = rect(x, r.top() + 3., 30., 26.);
        let response = target(ui, play, "play");
        self.pages.probe("play", play.center());
        self.play_rect = play;
        p.block(
            play,
            4,
            if response.hovered() {
                LINE
            } else {
                rgb(0x2b2c31)
            },
        );
        p.label(
            play.center(),
            Align2::CENTER_CENTER,
            ph::PLAY,
            16.,
            if self.playing() {
                controls::GREEN
            } else {
                WHITE
            },
        );
        if response.hovered() {
            self.hint("Play or stop   Space");
        }
        if response.clicked() && !self.stop_pressed {
            self.play();
        }
        x += 32.;
        let stop = rect(x, r.top() + 3., 30., 26.);
        let response = target(ui, stop, "stop");
        self.pages.probe("stop", stop.center());
        p.block(
            stop,
            4,
            if response.hovered() {
                LINE
            } else {
                rgb(0x2b2c31)
            },
        );
        p.label(stop.center(), Align2::CENTER_CENTER, ph::STOP, 15., WHITE);
        if response.hovered() {
            self.hint("Stop (again to return to start)");
        }
        if response.clicked() {
            self.stop_or_rewind();
        }
        x += 34.;
        let repeat = Toggle::new(ph::REPEAT, self.repeat()).probe("repeat").show(
            ui,
            Id::new("repeat"),
            rect(x, r.top() + 3., 28., 26.),
        );
        if repeat.hovered() {
            self.hint("Repeat the song or the range");
        }
        if repeat.clicked() {
            self.set_repeat(!self.repeat());
        }
        x += 36.;
        self.tempo_control(ui, s, rect(x, r.top() + 3., 78., 26.));
        x += 86.;
        let face = rect(x, r.top() + 2., 124., 28.);
        let clock_resp = target(ui, face, "clock-toggle");
        if clock_resp.clicked() {
            self.editor.clock_bars = !self.editor.clock_bars;
        }
        if clock_resp.hovered() {
            self.hint("Click to toggle M:S:CS and Bar:Beat:Step");
        }
        p.block(face, 4, rgb(0x141518));
        p.outline(face, 4, rgb(0x3a3c43));
        let frame = self.position;
        let (clock_str, unit_str) = if self.editor.clock_bars {
            match &s.pages {
                Some(d) => (editor::clock_bars_text(&d.clock, s.meter, frame), "BAR:B:S"),
                None => (editor::clock(frame, s.rate), "M:S:CS"),
            }
        } else {
            (editor::clock(frame, s.rate), "M:S:CS")
        };
        p.text(
            pos2(face.left() + 10., face.center().y + 1.),
            Align2::LEFT_CENTER,
            clock_str,
            FontId::proportional(20.),
            rgb(0xdfe4e8),
        );
        p.text(
            pos2(face.right() - 5., face.top() + 6.),
            Align2::RIGHT_CENTER,
            unit_str,
            FontId::proportional(8.),
            QUIET,
        );
        self.pages.probe("clock", face.center());
        let mut right = r.right() - 6.;
        if self.automation_armed() {
            let label = if right - face.right() < 410. {
                "REC"
            } else {
                "Automation recording armed"
            };
            let ink = p.text(
                pos2(right - 4., face.center().y),
                Align2::RIGHT_CENTER,
                label,
                FontId::proportional(12.),
                controls::RED,
            );
            right = ink.left() - 10.;
        }
        let hints =
            Rect::from_min_max(face.right_top() + vec2(10., 0.), pos2(right, face.bottom()));
        p.block(hints, 4, rgb(0x1a1b1e));
        p.outline(hints, 4, rgb(0x2e3035));
        self.pages.probe("hint-bar", hints.center());
        if !self.pages.failed.is_empty()
            && target(ui, hints, "edit-error")
                .on_hover_text(&self.pages.failed)
                .clicked()
        {
            self.dialog = Dialog::Recovery;
        }
        hints
    }

    fn global_snap_menu(&mut self, ui: &mut Ui) {
        const SNAPS: [&str; 7] = [
            "Line", "Cell", "(none)", "1/4 beat", "1/2 beat", "Beat", "Bar",
        ];
        let menu = ui.menu_button("Global snap", |ui| {
            for (i, name) in SNAPS.iter().enumerate() {
                let choice = ui.selectable_value(&mut self.editor.global_snap, i, *name);
                self.pages
                    .probe(&format!("global-snap-{i}"), choice.rect.center());
                if choice.clicked() {
                    ui.close_menu();
                }
            }
        });
        self.pages
            .probe("item-global-snap", menu.response.rect.center());
    }

    fn add_marker(&mut self, d: &Pages) {
        let beat = d.clock.display_beat(self.position).unwrap_or_default();
        let tick = (beat * philoop_music::playlist::PPQ as f64).round().max(0.) as u64;
        let name = (1..)
            .map(|n| format!("Marker {n}"))
            .find(|n| !d.playlist.markers.contains_key(n))
            .unwrap();
        self.edit(Edit::Marker { name: &name, tick });
    }

    fn menu(&mut self, title: &str, ui: &mut Ui, s: &Song) {
        let pages = s.pages.as_ref();
        let command = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let keys = |key: &str| format!("{command}+{key}");
        match title {
            "FILE" => {
                if item(ui, &mut self.pages, "new", "New", &keys("N")) {
                    self.new_song();
                }
                if item(ui, &mut self.pages, "open", "Open…", &keys("O")) {
                    self.open();
                }
                ui.separator();
                if item(ui, &mut self.pages, "save", "Save", &keys("S")) {
                    self.save_song(None);
                }
                if item(ui, &mut self.pages, "save-as", "Save as…", &keys("Shift+S")) {
                    self.save_as(s);
                }
                if item(ui, &mut self.pages, "export", "Export WAV…", &keys("R")) {
                    self.export(s);
                }
                if item(ui, &mut self.pages, "copy-path", "Copy song path", "") {
                    self.copy_path(ui.ctx(), s);
                }
                if !self.unconfirmed.is_empty()
                    && item(
                        ui,
                        &mut self.pages,
                        "unconfirmed",
                        "Review unconfirmed edits…",
                        "",
                    )
                {
                    self.dialog = Dialog::Recovery;
                }
                let projects = self.projects.as_deref();
                let backup = philoop::untitled::backups_for(projects, self.saved_path.as_deref())
                    .and_then(|backups| philoop::untitled::last_backup(&backups, &s.title));
                let revert = "Revert to last backup";
                if item_if(ui, &mut self.pages, "revert", revert, "", backup.is_some()) {
                    if let Some(backup) = backup {
                        self.revert(backup);
                    }
                }
                ui.separator();
                if item(ui, &mut self.pages, "close", "Close", "") {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            }
            "EDIT" => {
                let (undo, redo) = (self.pages.can_reverse(true), self.pages.can_reverse(false));
                if item_if(ui, &mut self.pages, "undo", "Undo", &keys("Z"), undo) {
                    self.send(json!({"op":"undo"}));
                }
                if item_if(ui, &mut self.pages, "redo", "Redo", &keys("Y"), redo) {
                    self.send(json!({"op":"redo"}));
                }
            }
            "ADD" => {
                let Some(d) = pages else { return };
                if item(ui, &mut self.pages, "midi-clip", "MIDI clip", "") {
                    self.picker_new_midi(d, false);
                }
                let instruments = ui.menu_button("Instrument channel", |ui| {
                    if item(ui, &mut self.pages, "instrument-Sampler", "Sampler", "") {
                        self.edit(Edit::AddTrack(Kind::Instrument));
                    }
                    for (name, path) in self.editor.browser.pact_instruments() {
                        if item(
                            ui,
                            &mut self.pages,
                            &format!("instrument-{name}"),
                            &name,
                            "",
                        ) {
                            self.load_track_instrument(None, Some(path));
                        }
                    }
                });
                self.pages
                    .probe("item-instrument-track", instruments.response.rect.center());
                if item(ui, &mut self.pages, "audio-track", "New audio clip", "") {
                    self.picker_new_audio(d);
                }
                self.playlist_automation_menu(ui, d);
                if item(ui, &mut self.pages, "bus", "Mixer insert", "") {
                    self.show_pane(Pane::Mixer);
                    self.add_insert(d);
                }
                if item(ui, &mut self.pages, "marker", "Marker", "") {
                    self.add_marker(d);
                }
            }
            "VIEW" => {
                if item(ui, &mut self.pages, "view-Browser", "Browser", BROWSER_KEY) {
                    self.toggle_browser();
                }
                if pages.is_some()
                    && item(
                        ui,
                        &mut self.pages,
                        "view-Instrument rack",
                        "Instrument rack",
                        "F6",
                    )
                {
                    self.show_instrument_rack();
                }
                if let Some(d) = pages {
                    if item(
                        ui,
                        &mut self.pages,
                        "view-midi-clip",
                        "MIDI clip editor",
                        "F7",
                    ) {
                        self.toggle_midi_editor(d);
                    }
                }
                if pages.is_some() && item(ui, &mut self.pages, "view-routing", "Routing", "F8") {
                    self.toggle_window(Win::Routing);
                }
                if item(ui, &mut self.pages, "view-Mixer", "Mixer", "F9") {
                    self.toggle_mixer();
                }
                if let Some(d) = pages {
                    let label = if self.automation_open() {
                        "Hide automation clips"
                    } else {
                        "Show automation clips"
                    };
                    if item(ui, &mut self.pages, "view-automation", label, "A") {
                        self.toggle_automation(d);
                    }
                }
                ui.separator();
                if item(ui, &mut self.pages, "close-all", "Close all", "F12") {
                    self.editor.windows.close_all();
                    self.remember_layout();
                }
                if item(ui, &mut self.pages, "default-layout", "Default layout", "") {
                    self.default_layout();
                }
            }
            "OPTIONS" => {
                if item(
                    ui,
                    &mut self.pages,
                    "project-settings",
                    "Project settings",
                    "",
                ) {
                    self.dialog = Dialog::Settings;
                }
                self.global_snap_menu(ui);
                if let Some(d) = pages {
                    self.record_automation_option(ui, d);
                }
                let mut left_resize = self.editor.allow_left_resize;
                if ui
                    .checkbox(&mut left_resize, "Allow resizing from left")
                    .on_hover_text("Ctrl+Alt+Home")
                    .clicked()
                {
                    self.editor.allow_left_resize = left_resize;
                    ui.close_menu();
                }
                if item(ui, &mut self.pages, "harness", "Choose harness", "") {
                    self.scan_harnesses();
                    self.dialog = Dialog::Harness;
                }
            }
            "HELP" if item(ui, &mut self.pages, "about", "About Philoop", "") => {
                self.dialog = Dialog::About;
            }
            _ => {}
        }
    }

    pub(super) fn hint_bar(&self, ui: &Ui, song: &Song, bounds: Rect) {
        let (name, hint) = bounds
            .shrink2(vec2(8., 0.))
            .split_top_bottom_at_fraction(0.5);
        elide(
            &ui.painter().with_clip_rect(name),
            name.left_center(),
            &self.project_label(song),
            12.,
            name.width(),
            WHITE,
        );
        let failed = !self.pages.failed.is_empty();
        let text = self
            .editor
            .hint
            .as_deref()
            .unwrap_or_else(|| self.display_status());
        elide(
            &ui.painter().with_clip_rect(hint),
            hint.left_center(),
            text,
            12.,
            hint.width(),
            if failed && self.editor.hint.is_none() {
                ACCENT
            } else {
                rgb(0xb2b4be)
            },
        );
    }
}
