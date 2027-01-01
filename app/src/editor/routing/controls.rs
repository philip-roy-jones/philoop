use super::*;

impl Studio {
    fn destination_popup(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        t: &TrackView,
        from: &str,
        button: &Response,
    ) {
        let popup = button.id.with("destinations");
        if button.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        popup_below_widget(
            ui,
            popup,
            button,
            PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_width(190.);
                ui.spacing_mut().interact_size.y = 23.;
                ui.spacing_mut().item_spacing.y = 2.;
                ui.spacing_mut().button_padding = vec2(6., 2.);
                let buses: Vec<_> = mixer::inserts(d).collect();
                let routes = Routes::read(&d.score);
                let mut choice = |ui: &mut Ui, id: &str, label: &str| {
                    let current = id == from;
                    let why = reason(&routes, t, id);
                    let item = Button::new(label)
                        .selected(current)
                        .frame(current)
                        .truncate()
                        .min_size(vec2(ui.available_width(), 23.));
                    let button = ui.add_enabled(why.is_none(), item);
                    if ui.is_rect_visible(button.rect) {
                        self.pages
                            .probe(&format!("routing-destination-{id}"), button.rect.center());
                    }
                    if button.contains_pointer() {
                        self.editor.routing.highlight = Some(id.into());
                    }
                    if let Some(why) = why {
                        button.on_disabled_hover_text(why);
                    } else if button.clicked() {
                        self.route(d, &t.id, Some(from), id);
                        self.editor.routing.camera = None;
                        ui.memory_mut(|m| m.close_popup());
                    } else {
                        button.on_hover_text(label);
                    }
                };
                choice(ui, MASTER, "Master");
                if buses.is_empty() {
                    return;
                }
                ui.separator();
                ScrollArea::vertical()
                    .id_salt(popup)
                    .max_height(286.)
                    .show_rows(ui, 23., buses.len(), |ui, range| {
                        for bus in &buses[range] {
                            choice(ui, &bus.id, &bus.name);
                        }
                    });
            },
        );
    }

    fn output_row(&mut self, ui: &mut Ui, d: &Pages, t: &TrackView, output: &ConnectionView) {
        let bus = output.bus.as_str();
        let name = &output.name;
        let cid = ui.id().with(("output", bus));
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 59.), Sense::hover());
        if self
            .editor
            .routing
            .reveal
            .as_ref()
            .is_some_and(|(id, dst)| *id == t.id && dst == bus)
        {
            ui.scroll_to_rect(row, None);
            self.editor.routing.reveal = None;
        }
        let p = ui.painter().clone();
        p.block(row, 4, BG);
        let (top, controls) = row.split_top_bottom_at_y(row.top() + 26.);
        let (label, remove) = top.split_left_right_at_x(top.right() - 25.);
        let button = ui
            .interact(label, cid.with("destination"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("{name}   Change destination"));
        p.block(label, 4, if button.hovered() { LINE } else { HEADER });
        elide(
            &p,
            label.left_center() + vec2(8., 0.),
            name,
            13.,
            label.width() - 34.,
            WHITE,
        );
        p.label(
            label.right_center() - vec2(12., 0.),
            Align2::CENTER_CENTER,
            ph::CARET_DOWN,
            13.,
            QUIET,
        );
        self.pages
            .probe(&format!("routing-change-{bus}"), label.center());
        if button.hovered() {
            self.editor.routing.highlight = Some(bus.into());
        }
        self.destination_popup(ui, d, t, bus, &button);
        let cut = Toggle::new(ph::X, false)
            .probe(&format!("routing-remove-{bus}"))
            .show(ui, cid.with("remove"), remove.shrink(3.))
            .on_hover_text(format!("Disconnect from {name}"));
        if cut.clicked() {
            self.disconnect_cables(&BTreeSet::from([(t.id.clone(), output.bus.clone())]));
        }
        let label = format!("Level to {}", output.name);
        let knob = Rect::from_center_size(controls.left_center() + vec2(18., 0.), Vec2::splat(24.));
        let parameter = (t.kind != Kind::Instrument)
            .then(|| Parameter::Connection(t.id.clone(), output.bus.clone()));
        let level = match &parameter {
            Some(p) => p.knob(&label, p.reading(self, output.gain)),
            None => Knob::level(
                &label,
                output.gain,
                0.0..=philoop_music::mixer::MAX_VOLUME,
                1.,
            )
            .format(|v| db(v as f32)),
        };
        let live = level
            .probe(&format!("routing-gain-{bus}"))
            .show(ui, cid.with("level"), knob);
        p.label(
            knob.right_center() + vec2(7., 0.),
            Align2::LEFT_CENTER,
            &db(live.value as f32),
            12.,
            WHITE,
        );
        if let Some(p) = parameter {
            p.show(self, ui, &label, live);
        } else {
            if let Some(hint) = live.hint {
                self.hint(hint);
            }
            if live.commit && !live.cancel && live.value != output.gain {
                self.edit(Edit::MidiCableLevel {
                    source: &t.id,
                    to: bus,
                    gain: live.value,
                });
            }
        }
        let pre = Rect::from_center_size(controls.right_center() - vec2(27., 0.), vec2(42., 20.));
        let toggle = Toggle::new(if output.pre { "Pre" } else { "Post" }, output.pre)
            .probe(&format!("routing-pre-{bus}"))
            .show(ui, cid.with("pre"), pre)
            .on_hover_text(if output.pre {
                "Pre-fader   Click to follow the fader"
            } else {
                "Post-fader   Click to route before the fader"
            });
        if toggle.clicked() {
            self.edit(json!({"op":"connect","track":t.id,"to":bus,"pre":!output.pre}));
        }
    }

    fn route_inputs(&mut self, ui: &mut Ui, d: &Pages, id: &str) {
        heading(ui, "Inputs", QUIET);
        let mut empty = true;
        for input in d.view.routing_tracks() {
            let Some(output) = input.outputs.iter().find(|o| o.bus == id) else {
                continue;
            };
            empty = false;
            let (row, btn) =
                ui.allocate_exact_size(vec2(ui.available_width(), 23.), Sense::click());
            let name = self.node_name(d, input);
            let btn = btn
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(format!("Show {name}"));
            self.pages
                .probe(&format!("routing-source-{}", input.id), row.center());
            let p = ui.painter();
            if btn.hovered() {
                p.block(row, 3, LINE);
            }
            p.circle_filled(
                row.left_center() + vec2(6., 0.),
                3.,
                playlist::track_color(input),
            );
            elide(
                p,
                row.left_center() + vec2(16., 0.),
                &name,
                12.,
                row.width() - 80.,
                WHITE,
            );
            p.label(
                row.right_center() - vec2(4., 0.),
                Align2::RIGHT_CENTER,
                &db(output.gain as f32),
                11.,
                QUIET,
            );
            if btn.clicked() {
                self.select_node(&input.id);
                self.editor.routing.reveal = Some((input.id.clone(), id.into()));
            }
        }
        if empty {
            ui.weak("No inputs");
        }
    }

    pub(super) fn route_inspector(&mut self, ui: &mut Ui, d: &Pages, r: Rect) {
        let p = ui.painter();
        p.block(r, 0, PANEL);
        p.rule(r.left_top(), r.left_bottom(), LINE);
        let current = self.selected_node();
        let t = current.and_then(|id| track(d, id));
        if t.is_none() && current != Some(MASTER) {
            let r = r.shrink(13.);
            let add = ui.put(
                Rect::from_min_size(r.min, vec2(r.width(), 27.)),
                Button::new(format!("{}  Add empty insert", ph::PLUS)),
            );
            self.pages.probe("routing-empty-insert", add.rect.center());
            if add.clicked() {
                self.add_insert(d);
            }
            return;
        }
        let id = t.map_or(MASTER, |t| t.id.as_str());
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("routes", id))
                .max_rect(r.shrink(13.)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(r));
        ScrollArea::vertical()
            .drag_to_scroll(false)
            .auto_shrink([false, true])
            .show(&mut child, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(6., 6.);
                ui.spacing_mut().interact_size.y = 23.;
                ui.spacing_mut().button_padding = vec2(6., 2.);
                let strip = t.map_or(&d.view.master, |t| &t.strip);
                let title = t.map_or_else(|| "Master".to_string(), |t| self.node_name(d, t));
                ui.label(RichText::new(title).font(strong(16.)).color(WHITE));
                if let Some(midi) = clip(d, id) {
                    let names: Vec<_> = midi
                        .instruments
                        .iter()
                        .map(|id| {
                            d.view
                                .tracks
                                .iter()
                                .find(|t| t.id == *id)
                                .map_or(id.as_str(), |t| t.name.as_str())
                        })
                        .collect();
                    let sources = if names.is_empty() {
                        "No instrument".to_owned()
                    } else {
                        names.join(", ")
                    };
                    ui.label(RichText::new(format!("{}  {sources}", ph::PIANO_KEYS)).color(QUIET));
                    let repeats = d
                        .view
                        .clips
                        .iter()
                        .filter(|c| c.pattern == midi.pattern)
                        .count();
                    if repeats > 1 {
                        ui.weak(format!("{}  {repeats} linked placements", ph::LINK));
                    }
                    let open =
                        ui.add_sized([ui.available_width(), 25.], Button::new("Edit MIDI clip"));
                    self.pages
                        .probe(&format!("routing-open-{id}"), open.rect.center());
                    if open.clicked() {
                        self.open_clip(&midi.id);
                    }
                } else {
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 31.), Sense::hover());
                    for (x, field, key, value) in [
                        (14., Strip::Gain, "Volume", strip.gain),
                        (row.width() / 2. + 16., Strip::Pan, "Pan", strip.pan),
                    ] {
                        let parameter = Parameter::Track(id.into(), field);
                        let knob = Rect::from_center_size(
                            row.left_center() + vec2(x, 0.),
                            Vec2::splat(26.),
                        );
                        let live = parameter
                            .knob(key, parameter.reading(self, value))
                            .probe(&format!("routing-{key}-{id}"))
                            .show(ui, ui.id().with(key), knob);
                        parameter.show(self, ui, key, live);
                        ui.painter().label(
                            knob.right_center() + vec2(6., 0.),
                            Align2::LEFT_CENTER,
                            key,
                            11.5,
                            QUIET,
                        );
                    }
                    let inspect =
                        ui.add_sized([ui.available_width(), 25.], Button::new("Show in mixer"));
                    self.pages.probe("routing-inspect", inspect.rect.center());
                    if inspect.clicked() {
                        self.inspect_mixer(id);
                        self.close_window(Win::Routing);
                    }
                }
                ui.separator();
                if let Some(t) = t {
                    ui.horizontal(|ui| {
                        heading(ui, "Outputs", CABLE);
                        let add = ui
                            .add_sized(
                                [ui.available_width(), 23.],
                                Button::new(format!("{}  Add insert", ph::PLUS)),
                            )
                            .on_hover_text("Create an insert and connect another output");
                        self.pages.probe("routing-output", add.rect.center());
                        if add.clicked()
                            && self.edit(json!({"op":"connect","track":t.id,"new_insert":INSERT}))
                        {
                            self.editor.routing.warning = None;
                            self.editor.routing.camera = None;
                        }
                    });
                    if t.outputs.is_empty() {
                        ui.weak("No outputs connected");
                    }
                    for output in &t.outputs {
                        self.output_row(ui, d, t, output);
                    }
                }
                if t.is_none_or(|t| t.kind == Kind::Bus) {
                    ui.separator();
                    self.route_inputs(ui, d, id);
                }
            });
    }
}

fn heading(ui: &mut Ui, text: &str, color: Color32) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(10., 16.), Sense::hover());
        ui.painter().circle_filled(dot.center(), 4., color);
        ui.label(RichText::new(text).color(WHITE).font(strong(13.)));
    });
}
