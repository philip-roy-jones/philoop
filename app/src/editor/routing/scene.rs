use super::*;

type Locations<'a> = BTreeMap<&'a str, Pos2>;

fn layout<'a>(d: &'a Pages) -> Locations<'a> {
    let routes = Routes::read(&d.score);
    let mut depth = BTreeMap::new();
    for id in routes.order().unwrap_or_default().into_iter().rev() {
        let level = depth.get(&id).copied().unwrap_or(0);
        let level = if track(d, &id).is_some_and(|t| t.kind == Kind::Bus) {
            level.max(1)
        } else {
            level
        };
        for dest in routes.targets(&id) {
            let column = depth.entry(dest.to_owned()).or_insert(0);
            *column = (*column).max(level + 1);
        }
    }
    let mut columns = BTreeMap::<usize, Vec<&str>>::new();
    let mut sources = vec![];
    for t in d.view.routing_tracks() {
        if t.kind == Kind::Bus {
            columns
                .entry(depth.get(&t.id).copied().unwrap_or(1))
                .or_default()
                .push(&t.id);
        } else {
            sources.push(t.id.as_str());
        }
    }
    let master = columns.keys().next_back().copied().unwrap_or(0) + 1;
    columns.insert(master, vec![MASTER]);
    let order: BTreeMap<_, _> = d
        .view
        .playlist_order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    sources.sort_by_cached_key(|id| {
        let (owner, tick) = clip(d, id).map_or((*id, 0), |c| (c.track.as_str(), c.tick));
        (order.get(owner).copied().unwrap_or(usize::MAX), tick)
    });
    let rows = (sources.len() as f32 * 5.).sqrt().ceil().max(18.) as usize;
    let count = sources.len().div_ceil(rows).max(1);
    let mut world = Locations::new();
    let mut place = |x: isize, ids: &[&'a str]| {
        let height = |id: &str| node_size(id).y + 26.;
        let mut y = -ids.iter().map(|id| height(id)).sum::<f32>() * 0.5;
        for &id in ids {
            let step = height(id);
            let auto = pos2(x as f32 * 310., y + step * 0.5);
            let pos = node_position(d, id).map_or(auto, |[x, y]| pos2(x, y));
            world.insert(id, pos);
            y += step;
        }
    };
    for (i, chunk) in sources
        .chunks(sources.len().div_ceil(count).max(1))
        .enumerate()
    {
        place(i as isize + 1 - count as isize, chunk);
    }
    for (col, ids) in columns {
        place(col as isize, &ids);
    }
    world
}

fn fit(world: &Locations<'_>, area: Rect) -> Camera {
    let extent = world.iter().fold(Rect::NOTHING, |bounds, (id, &at)| {
        bounds.union(Rect::from_center_size(at, node_size(id)))
    });
    let ratio = area.shrink(34.).size() / extent.size();
    let scale = ratio.x.min(ratio.y).clamp(0.08, 1.2);
    Camera {
        scale,
        offset: -extent.center().to_vec2() * scale,
    }
}

fn backdrop(p: &Painter, r: Rect, cam: Camera) {
    p.block(r, 0, rgb(0x191b20));
    let origin = r.center() + cam.offset;
    let mut step = 22. * cam.scale;
    while step < 14. {
        step *= 2.;
    }
    let mut dots = Vec::new();
    let mut y = r.top() + (origin.y - r.top()).rem_euclid(step);
    while y < r.bottom() {
        let mut x = r.left() + (origin.x - r.left()).rem_euclid(step);
        while x < r.right() {
            dots.push(Shape::circle_filled(pos2(x, y), 0.9, rgb(0x34363e)));
            x += step;
        }
        y += step;
    }
    p.extend(dots);
}

fn point_hit<'a>(nodes: &BTreeMap<&'a str, Rect>, at: Pos2) -> Option<(&'a str, bool)> {
    nodes.iter().rev().find_map(|(&id, &r)| {
        if id != MASTER && at.distance(r.right_center()) < (r.height() * 0.16).clamp(6., 13.) {
            return Some((id, true));
        }
        r.expand(6.).contains(at).then_some((id, false))
    })
}

impl State {
    fn double_click_node(&mut self, ui: &Ui, id: &str) -> bool {
        let now = ui.input(|i| i.time);
        let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
        if self
            .clicked
            .take()
            .is_some_and(|(node, time)| node == id && now - time <= delay)
        {
            true
        } else {
            self.clicked = Some((id.into(), now));
            false
        }
    }

    fn erase_stroke(
        &mut self,
        input: &InputState,
        area: Rect,
        nodes: &BTreeMap<&str, Rect>,
        lines: &[cable::Cable<'_>],
    ) {
        use eframe::egui::Event;
        let exposed = |p| area.contains(p) && point_hit(nodes, p).is_none();
        for event in &input.events {
            let (at, released) = match *event {
                Event::PointerButton {
                    button: PointerButton::Secondary,
                    pos,
                    pressed,
                    ..
                } => {
                    if pressed && exposed(pos) {
                        self.warning = None;
                        self.drag = Some(Drag::Erase {
                            last: pos,
                            hit: BTreeSet::new(),
                        });
                    }
                    (pos, !pressed)
                }
                Event::PointerMoved(pos) => (pos, false),
                Event::PointerGone => {
                    self.drag = None;
                    break;
                }
                _ => continue,
            };
            if let Some(Drag::Erase { last, hit }) = &mut self.drag {
                for p in stroke_points(*last, at).filter(|&p| exposed(p)) {
                    if let Some((source, output)) = cable::pick(lines, p) {
                        hit.insert((source.id.clone(), output.bus.clone()));
                    }
                }
                *last = at;
            }
            if released {
                break;
            }
        }
    }
}

impl Studio {
    pub(super) fn route_canvas(&mut self, ui: &mut Ui, d: &Pages, area: Rect) -> f32 {
        if !area.is_positive() {
            return 1.;
        }
        let world = layout(d);
        let p = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        let response = ui.interact(area, ui.id().with("graph"), Sense::click_and_drag());
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let mut cam = self
            .editor
            .routing
            .camera
            .unwrap_or_else(|| fit(&world, area));
        if let Some(at) = pointer.filter(|p| area.contains(*p) && ui.rect_contains_pointer(area)) {
            let zoom = ui.input(|i| {
                if i.zoom_delta() != 1. {
                    i.zoom_delta()
                } else {
                    (i.smooth_scroll_delta.y * 0.0035).exp()
                }
            });
            if zoom != 1. && !matches!(self.editor.routing.drag, Some(Drag::Erase { .. })) {
                cam.zoom(at - area.center(), zoom);
                self.editor.routing.camera = Some(cam);
            }
        }
        let mut nodes: BTreeMap<_, _> = world
            .iter()
            .map(|(&id, &c)| {
                (
                    id,
                    Rect::from_center_size(
                        cam.project(area.center(), c),
                        node_size(id) * cam.scale,
                    ),
                )
            })
            .collect();
        let st = &mut self.editor.routing;
        if response.drag_started()
            || ui.input(|i| i.pointer.any_pressed()) && !response.is_pointer_button_down_on()
        {
            st.clicked = None;
        }
        if response.clicked() || response.drag_started() {
            st.warning = None;
        }
        if response.drag_started_by(PointerButton::Primary) && st.drag.is_none() {
            st.drag =
                ui.input(|i| i.pointer.press_origin())
                    .map(|at| match point_hit(&nodes, at) {
                        Some((id, true)) => Drag::Wire {
                            id: id.into(),
                            from: None,
                        },
                        Some((id, false)) => Drag::Move {
                            id: id.into(),
                            grab: at - nodes[id].center(),
                            at: world[id],
                        },
                        None => {
                            let lines = cable::all(d, &nodes, cam.scale);
                            match cable::pick(&lines, at) {
                                Some((t, output)) => Drag::Wire {
                                    id: t.id.clone(),
                                    from: Some(output.bus.clone()),
                                },
                                None => Drag::Pan,
                            }
                        }
                    });
        }
        let cancel = ui.input(|i| i.key_pressed(Key::Escape) || !i.focused);
        let right_press = ui.input(|i| i.pointer.secondary_pressed());
        let cancelling_drag = st.drag.is_some() || ui.input(|i| i.pointer.primary_down());
        if cancel || right_press {
            st.drag = None;
        }
        if let Some(Drag::Move { id, grab, at }) = &mut st.drag {
            if let (Some(pointer), Some(r)) = (pointer, nodes.get_mut(id.as_str())) {
                *at = ((pointer - *grab - area.center() - cam.offset) / cam.scale).to_pos2();
                r.set_center(pointer - *grab);
                st.camera = Some(cam);
            }
        } else if response.dragged() && matches!(st.drag, Some(Drag::Pan)) {
            let delta = response.drag_delta();
            cam.offset += delta;
            st.camera = Some(cam);
            for r in nodes.values_mut() {
                *r = r.translate(delta);
            }
        }
        backdrop(&p, area, cam);
        let pointer_in = pointer.filter(|pos| area.contains(*pos));
        let hit = pointer_in.and_then(|pos| point_hit(&nodes, pos));
        let lines = cable::all(d, &nodes, cam.scale);
        let start_erase = right_press
            && !cancel
            && !cancelling_drag
            && (response.hovered() || response.is_pointer_button_down_on());
        if start_erase || matches!(st.drag, Some(Drag::Erase { .. })) {
            ui.input(|i| st.erase_stroke(i, area.intersect(p.clip_rect()), &nodes, &lines));
        }
        let erasing = matches!(st.drag, Some(Drag::Erase { .. }));
        let hovered = pointer_in
            .filter(|_| hit.is_none() && st.drag.is_none() && response.hovered())
            .and_then(|pos| cable::pick(&lines, pos));
        if response.clicked() && !erasing {
            if let Some((id, false)) = hit {
                self.select_node(id);
                if self.editor.routing.double_click_node(ui, id) {
                    if let Some(midi) = clip(d, id) {
                        self.open_clip(&midi.id);
                    } else {
                        self.inspect_mixer(id);
                        self.close_window(Win::Routing);
                    }
                }
            } else {
                self.editor.routing.clicked = None;
                if let Some((id, _)) = hit {
                    self.select_node(id);
                } else if let Some((source, output)) = hovered {
                    self.select_node(&source.id);
                    self.editor.routing.reveal = Some((source.id.clone(), output.bus.clone()));
                } else {
                    self.editor.routing.selection = Selection::Empty;
                    self.editor.routing.reveal = None;
                    if response.double_clicked() {
                        self.editor.routing.camera = None;
                    }
                }
            }
        }
        if erasing {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        } else if response.hovered() {
            if let Some((_, true)) = hit {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                self.hint("Drag to add an output to an insert or Master");
            } else if let Some((source, output)) = hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                self.hint(format!(
                    "{} → {}   {}   Drag to change destination   Right-drag to disconnect",
                    source.name,
                    output.name,
                    db(output.gain as f32)
                ));
            } else if let Some(midi) = hit.and_then(|(id, _)| clip(d, id)) {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
                self.hint(format!("{}   Double-click to edit MIDI clip", midi.name));
            } else {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
        }
        for line in lines {
            let src = &line.source.id;
            let to = &line.output.bus;
            if let Some(Drag::Erase { hit, .. }) = &self.editor.routing.drag {
                if hit.contains(&(src.clone(), to.clone())) {
                    continue;
                }
            }
            self.pages
                .probe(&format!("routing-cable-{src}-{to}"), line.handle);
            if matches!(&self.editor.routing.drag, Some(Drag::Wire { id, from: Some(from) }) if id == src && to == from)
            {
                continue;
            }
            let selected = self.selected_node() == Some(src) || self.selected_node() == Some(to);
            let hover = hovered.is_some_and(|(t, out)| t.id == *src && out.bus == *to)
                || (self.selected_node() == Some(src)
                    && self.editor.routing.highlight.as_deref() == Some(to));
            line.draw(&p, cam.scale, selected, hover);
        }
        let mut destination = None;
        if let Some(Drag::Wire { id, from }) = &self.editor.routing.drag {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            if let (Some(start), Some(end)) = (nodes.get(id.as_str()), pointer) {
                let mut b = end;
                let mut ink = CABLE;
                if let Some((to, _)) = hit {
                    let valid = from.as_deref() == Some(to)
                        || (to == MASTER || track(d, to).is_some_and(|t| t.kind == Kind::Bus))
                            && track(d, id)
                                .is_some_and(|t| reason(&Routes::read(&d.score), t, to).is_none());
                    ink = if valid { rgb(0x99e7b0) } else { rgb(0xff6464) };
                    b = nodes[to].left_center();
                    destination = Some((to, ink));
                }
                let path = cable::tail(&nodes, start.right_center(), b, cam.scale);
                p.add(Shape::line(path, Stroke::new(2.7_f32, ink)));
                p.circle_filled(b, 5., ink);
            }
        }
        for (&id, &r) in &nodes {
            if !area.intersects(r.expand(10.)) {
                continue;
            }
            let border = destination
                .filter(|(to, _)| *to == id)
                .map(|(_, ink)| ink)
                .or_else(|| {
                    (self.editor.routing.highlight.as_deref() == Some(id)).then_some(WHITE)
                });
            let mut child = ui.new_child(UiBuilder::new().id_salt(("node", id)).max_rect(r));
            child.set_clip_rect(ui.clip_rect().intersect(area));
            self.routing_node(&mut child, d, id, r, border);
        }
        if erasing {
            if ui.input(|i| i.pointer.secondary_released()) {
                if let Some(Drag::Erase { hit, .. }) = self.editor.routing.drag.take() {
                    self.disconnect_cables(&hit);
                }
            } else if !ui.input(|i| i.pointer.secondary_down()) {
                self.editor.routing.drag = None;
            }
        } else if ui.input(|i| i.pointer.primary_released()) {
            match self.editor.routing.drag.take() {
                Some(Drag::Move { id, at, .. }) if world.contains_key(id.as_str()) => {
                    self.edit(json!({"op":"graph_position","track":id,"x":at.x,"y":at.y}));
                }
                Some(Drag::Wire { id, from }) => {
                    if let Some((to, _)) = hit.filter(|(to, _)| *to != id) {
                        self.select_node(&id);
                        self.route(d, &id, from.as_deref(), to);
                    }
                }
                _ => {}
            }
        } else if !ui.input(|i| i.pointer.primary_down()) {
            self.editor.routing.drag = None;
        }
        cam.scale
    }

    fn routing_node(&mut self, ui: &mut Ui, d: &Pages, id: &str, r: Rect, border: Option<Color32>) {
        let t = track(d, id);
        let (name, kind, icon, tint) = match t {
            None => ("Master".into(), "MASTER", ph::SPEAKER_HIGH, rgb(0xf2bf79)),
            Some(t) => {
                let (kind, icon) = match t.kind {
                    Kind::Instrument => ("MIDI", ph::PIANO_KEYS),
                    Kind::Audio => ("AUDIO", ph::WAVEFORM),
                    Kind::Bus => ("INSERT", ph::SLIDERS_HORIZONTAL),
                };
                (t.name.clone(), kind, icon, playlist::track_color(t))
            }
        };
        let s = r.width() / node_size(id).x;
        let selected = self.selected_node() == Some(id);
        let p = ui.painter().clone();
        p.block(r.translate(vec2(0., 3.)), 6, rgb(0x101114));
        p.block(
            r,
            6,
            blend(rgb(0x272a30), tint, if selected { 0.16 } else { 0.05 }),
        );
        p.outline(
            r,
            6,
            border.unwrap_or(if selected {
                tint
            } else {
                blend(LINE, tint, 0.4)
            }),
        );
        self.pages.probe(&format!("routing-node-{id}"), r.center());
        let at = |x, y| r.min + vec2(x, y) * s;
        if let Some(midi) = clip(d, id) {
            let bar = self.clip_bar(midi);
            let mark = if !d.playlist.placements.contains_key(&midi.id) {
                "—".to_owned()
            } else if midi.linked {
                format!("{} {bar}", ph::LINK)
            } else {
                bar.to_string()
            };
            let middle = r.left_center();
            p.label(
                middle + vec2(18. * s, 0.),
                Align2::CENTER_CENTER,
                icon,
                (18. * s).max(12.),
                tint,
            );
            elide(
                &p,
                middle + vec2(34. * s, 0.),
                &name,
                (16. * s).max(11.5),
                95. * s,
                WHITE,
            );
            p.label(
                r.right_center() - vec2(16. * s, 0.),
                Align2::RIGHT_CENTER,
                &mark,
                (13. * s).max(10.),
                tint,
            );
        } else {
            p.label(at(19., 17.), Align2::CENTER_CENTER, icon, 15. * s, tint);
            p.bold(
                at(33., 17.),
                Align2::LEFT_CENTER,
                kind,
                (10. * s).max(7.5),
                tint,
            );
            elide(&p, at(15., 41.), &name, (14. * s).max(9.), 150. * s, WHITE);
            let levels = self.fl_level_track(id);
            for (i, level) in levels.into_iter().enumerate() {
                let line = Rect::from_min_size(at(15., 55. + i as f32 * 3.), vec2(142., 2.) * s);
                p.block(line, 0, BG);
                let fill = ((20. * level.max(0.001).log10() + 60.) / 60.).clamp(0., 1.);
                p.block(
                    Rect::from_min_size(line.min, vec2(line.width() * fill, line.height())),
                    0,
                    if level > 1. { ACCENT } else { METER },
                );
            }
        }
        if t.is_none_or(|t| t.kind == Kind::Bus) {
            if s > 0.32 {
                let button =
                    Rect::from_center_size(at(146., 17.), Vec2::splat((20. * s).clamp(14., 23.)));
                self.track_light(ui, d, t, button, &format!("routing-mute-{id}"));
            }
            p.circle_filled(r.left_center(), 6. * s, BG);
            p.circle_stroke(r.left_center(), 5. * s, Stroke::new(1.7_f32, WHITE));
            self.pages
                .probe(&format!("routing-input-{id}"), r.left_center());
        }
        if t.is_some() {
            let port = r.right_center();
            self.pages.probe(&format!("routing-Output-{id}"), port);
            p.circle_filled(port, 9. * s, BG);
            p.circle_filled(port, 7. * s, CABLE);
            p.bold(port, Align2::CENTER_CENTER, "+", 13. * s, BG);
        }
    }
}
