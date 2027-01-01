use super::*;
use philoop_music::automation::Mode;

impl Studio {
    pub(in crate::editor) fn automation_clip_editor(
        &mut self,
        ui: &mut Ui,
        bar: &mut TitleBar,
        s: &Song,
        d: &Pages,
        id: &str,
    ) {
        let Some(curve) = d.playlist.curves.get(id) else {
            return;
        };
        let meter = s.meter;
        let placements = curve.lane.clips(meter.bar()).len();
        let status = match placements {
            0 => "unplaced".to_owned(),
            1 => "1 placement".to_owned(),
            n => format!("{n} placements"),
        };
        bar.title(format!("Automation clip - Automation {id} ({status})"));
        if bar.minimized() {
            return;
        }
        let mut source = curve.source_lane(meter.bar());
        let r = ui.max_rect();
        self.pages.probe(&format!("curve-editor-{id}"), r.center());
        let p = ui.painter().clone();
        let side = rect(
            r.left(),
            r.top(),
            (r.width() * 0.28).clamp(172., 230.),
            r.height(),
        );
        p.block(side, 0, PANEL);
        let list = side.shrink(10.);
        let mut targets = ui.new_child(UiBuilder::new().id_salt(("targets", id)).max_rect(list));
        targets.set_clip_rect(ui.clip_rect().intersect(side));
        self.curve_targets(&mut targets, d, id, list.width());
        p.rule(side.right_top(), side.right_bottom(), LINE);

        let main = Rect::from_min_max(side.right_top() + vec2(1., 0.), r.max);
        let header = rect(main.left(), main.top(), main.width(), 34.);
        p.block(header, 0, HEADER);
        let mut tools = ui.new_child(
            UiBuilder::new()
                .max_rect(header.shrink2(vec2(8., 4.)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        tools.spacing_mut().button_padding = vec2(7., 2.);
        tools.spacing_mut().item_spacing.x = 4.;
        tools.spacing_mut().interact_size.y = 23.;
        for (label, mode) in [("Linear", Mode::Linear), ("Step", Mode::Step)] {
            let button = tools.selectable_label(source.mode == mode, label);
            self.pages
                .probe(&format!("curve-editor-{label}"), button.rect.center());
            if button.clicked() && source.mode != mode {
                source.set_mode(mode);
                self.edit(json!({"op":"automation_curve","id":id,"source":source}));
            }
        }
        tools.separator();
        let bypass = tools.selectable_label(source.bypass, "Bypass");
        if bypass.clicked() {
            source.bypass = !source.bypass;
            self.edit(json!({"op":"automation_curve","id":id,"source":source}));
        }
        let min_bars = curve.source_length(meter.bar()) / meter.bar();
        let key = ui.id().with(("curve-bars", id));
        let mut bars = ui
            .data(|m| m.get_temp::<u64>(key))
            .unwrap_or(min_bars)
            .max(min_bars);
        tools.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(bars < 128, Button::new(ph::PLUS))
                .on_hover_text("Show another bar")
                .clicked()
            {
                bars += 1;
            }
            ui.label(if bars == 1 {
                "1 bar".into()
            } else {
                format!("{bars} bars")
            });
            if ui
                .add_enabled(bars > min_bars, Button::new(ph::MINUS))
                .on_hover_text("Show one fewer bar")
                .clicked()
            {
                bars -= 1;
            }
        });
        ui.data_mut(|m| m.insert_temp(key, bars));
        let length = bars.saturating_mul(meter.bar());
        let grid = Rect::from_min_max(main.min + vec2(49., 58.), main.max - vec2(14., 30.));
        if !grid.is_positive() {
            return;
        }
        let ppt = f64::from(grid.width()) / length as f64;
        let line = if ppt * STEP as f64 >= 8. {
            STEP
        } else {
            meter.pulse()
        };
        let view = View {
            grid,
            ppt,
            line,
            ..View::default()
        };
        p.block(grid, 0, GRID);
        let stride = if ppt * meter.pulse() as f64 >= 25. {
            line
        } else {
            meter
                .bar()
                .saturating_mul(bars.div_ceil((grid.width() / 42.).max(1.) as u64))
        };
        for tick in (0..length).step_by(stride as usize) {
            let x = view.x(tick as f64);
            let is_bar = tick % meter.bar() == 0;
            if is_bar {
                p.label(
                    pos2(x + 4., grid.top() - 11.),
                    Align2::LEFT_CENTER,
                    &(tick / meter.bar() + 1).to_string(),
                    11.,
                    WHITE,
                );
            }
            let color = if is_bar {
                QUIET
            } else if tick % meter.pulse() == 0 {
                LINE
            } else {
                blend(GRID, LINE, 0.52)
            };
            p.rule(pos2(x, grid.top()), pos2(x, grid.bottom()), color);
        }
        let plot = grid.shrink2(vec2(0., 5.));
        for n in 0..=4 {
            let y = plot.bottom() - plot.height() * (n as f32 / 4.);
            p.label(
                pos2(grid.left() - 7., y),
                Align2::RIGHT_CENTER,
                &format!("{}%", n * 25),
                11.,
                QUIET,
            );
            p.rule(pos2(grid.left(), y), pos2(grid.right(), y), LINE);
        }
        self.draw_curve_source(ui, s, id, &view, &source);
        let hint = if source.points.is_empty() {
            "Click to add a point   ·   Drag to draw a ramp"
        } else if main.width() < 490. {
            "Click to add points   ·   Right-click to delete"
        } else {
            "Click to add points   ·   Drag to move   ·   Alt-drag to bend   ·   Right-click to delete"
        };
        p.label(
            main.center_bottom() - vec2(0., 14.),
            Align2::CENTER_CENTER,
            hint,
            11.,
            QUIET,
        );
    }
}
