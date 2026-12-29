use super::{PresetHost, PresetSelection, ResolvedTheme};
use egui::{
    pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType,
};
use oac_ui::theme::blend;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Button {
    Previous,
    Browse,
    Next,
    Reset,
    Save,
}

fn chevron(p: &Painter, c: Pos2, x: f32, stroke: Stroke) {
    p.add(Shape::line(
        vec![c + vec2(-x, -4.), c + vec2(x, 0.), c + vec2(-x, 4.)],
        stroke,
    ));
}

fn reset(p: &Painter, c: Pos2, stroke: Stroke) {
    let arc = (0..=22)
        .map(|i| {
            let angle = -1.5 + 5.35 * i as f32 / 22.;
            c + vec2(angle.cos(), angle.sin()) * 6.
        })
        .collect();
    p.add(Shape::line(arc, stroke));
    let tip = c + vec2(-4.5, -4.);
    p.add(Shape::line(
        vec![tip + vec2(0., 4.), tip, tip + vec2(4., 0.)],
        stroke,
    ));
}

fn save(p: &Painter, c: Pos2, stroke: Stroke) {
    let outline = [
        (-6., -6.),
        (3., -6.),
        (6., -3.),
        (6., 6.),
        (-6., 6.),
        (-6., -6.),
    ];
    p.add(Shape::line(
        outline.map(|(x, y)| c + vec2(x, y)).into(),
        stroke,
    ));
    p.line_segment([c + vec2(-3., -3.), c + vec2(1., -3.)], stroke);
    p.rect_stroke(
        Rect::from_center_size(c + vec2(0., 3.), vec2(6., 5.)),
        1,
        stroke,
        StrokeKind::Inside,
    );
}

fn display(
    p: &Painter,
    panel: Rect,
    theme: &ResolvedTheme,
    name: &str,
    source: &str,
    color: Color32,
    scale: f32,
) {
    let mut field = panel.shrink2(vec2(7., 2.));
    if field.width() > 202. * scale {
        let start = field.left_center();
        p.text(
            start,
            Align2::LEFT_CENTER,
            source,
            FontId::proportional(10. * scale),
            theme.muted,
        );
        field.min.x += 62. * scale;
        p.vline(
            field.left(),
            field.shrink(5.).y_range(),
            Stroke::new(1_f32, theme.border),
        );
        field.min.x += 12.;
    }
    if field.width() > 72. {
        let c = field.right_center() - vec2(5., 0.);
        p.add(Shape::line(
            vec![c - vec2(3., 1.5), c + vec2(0., 1.5), c + vec2(3., -1.5)],
            Stroke::new(1.4_f32, theme.muted),
        ));
        field.max.x -= 16.;
    }
    if field.is_positive() {
        let mut job = egui::text::LayoutJob::simple_singleline(
            name.to_owned(),
            FontId::proportional(13.5 * scale),
            color,
        );
        job.wrap.max_width = field.width();
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = p.layout_job(job);
        let top = field.center().y - galley.size().y * 0.5;
        p.with_clip_rect(field)
            .galley(pos2(field.left(), top), galley, color);
    }
}

pub(super) fn show(
    ui: &mut Ui,
    theme: &ResolvedTheme,
    selection: Option<&PresetSelection>,
    host: &mut impl PresetHost,
) -> Option<Button> {
    let scale = theme.font_scale.clamp(0.85, 1.35);
    let height = (42. * scale).round();
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(bar));
    let base = theme.background_top.unwrap_or(theme.background);
    let radius = theme
        .spec
        .default_control
        .corner_radius
        .round()
        .clamp(0., 12.) as u8;
    p.rect_filled(bar, 0, base);
    let inset = (theme.spacing + 2.).clamp(6., 14.);
    let row = bar.shrink2(vec2(inset, 6. * scale));
    if row.width() < 70. {
        return None;
    }
    let cell = row.height().min(row.width() * 0.16);
    let wide = row.width() > 355. * scale;
    let save_width = if wide { 82. * scale } else { cell };
    let save_box = Rect::from_min_max(row.right_top() - vec2(save_width, 0.), row.max);
    let reset_box = Rect::from_min_size(
        save_box.left_top() - vec2(cell + 4., 0.),
        vec2(cell, row.height()),
    );
    let screen = Rect::from_min_max(row.min, reset_box.left_bottom() - vec2(5., 0.));
    let previous = Rect::from_min_size(screen.min, vec2(cell, screen.height()));
    let next = previous.translate(vec2(screen.width() - cell, 0.));
    let selector = Rect::from_min_max(previous.right_top(), next.left_bottom());
    p.rect_filled(screen, radius, theme.screen);
    p.rect_stroke(
        screen,
        radius,
        Stroke::new(1_f32, theme.border),
        StrokeKind::Inside,
    );
    for x in [previous.right(), next.left()] {
        p.vline(
            x,
            screen.shrink(6.).y_range(),
            Stroke::new(1_f32, theme.border),
        );
    }
    let modified = selection.is_some_and(|s| s.modified);
    let name = selection.map_or("Choose preset", |s| s.name.as_str());
    let title = if modified {
        format!("{name} *")
    } else {
        name.to_owned()
    };
    let source = match selection.map(|s| s.source.as_str()) {
        Some("factory") => "FACTORY",
        Some("user") => "USER",
        _ => "PRESET",
    };
    let browse = format!(
        "Browse presets · {name}{}",
        if modified { " (modified)" } else { "" }
    );
    let mut action = None;
    for (key, rect, kind, label) in [
        ("prev", previous, Button::Previous, "Previous preset"),
        ("browse", selector, Button::Browse, &browse),
        ("next", next, Button::Next, "Next preset"),
        (
            "reset",
            reset_box,
            Button::Reset,
            "Reset to plugin defaults",
        ),
        (
            "save",
            save_box,
            Button::Save,
            "Save the current settings as a user preset",
        ),
    ] {
        let resp = ui
            .interact(rect, ui.id().with(("preset", key)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
        let hot = resp.hovered() || resp.has_focus();
        let fill = if resp.is_pointer_button_down_on() {
            0.32
        } else if hot {
            0.18
        } else {
            0.
        };
        let c = rect.center();
        host.probe(key, c);
        if resp.clicked() {
            action = Some(kind);
        }
        let outer = matches!(kind, Button::Reset | Button::Save);
        let pad = if outer { rect } else { rect.shrink(2.) };
        if outer || hot {
            let bg = if outer { theme.panel } else { theme.screen };
            p.rect_filled(pad, radius, blend(bg, theme.accent, fill));
        }
        if outer || resp.has_focus() {
            let border = if hot { theme.accent } else { theme.border };
            p.rect_stroke(pad, radius, Stroke::new(1_f32, border), StrokeKind::Inside);
        }
        let ink = if hot { theme.accent } else { theme.text };
        let stroke = Stroke::new(1.5_f32, ink);
        match kind {
            Button::Previous => chevron(&p, c, -2., stroke),
            Button::Next => chevron(&p, c, 2., stroke),
            Button::Browse => {
                let color = if modified {
                    theme.accent_secondary
                } else {
                    theme.accent
                };
                display(&p, rect, theme, &title, source, color, scale);
            }
            Button::Reset => reset(&p, c, stroke),
            Button::Save => {
                if wide {
                    save(&p, c - vec2(23. * scale, 0.), stroke);
                    p.text(
                        c + vec2(10. * scale, 0.),
                        Align2::CENTER_CENTER,
                        "Save…",
                        FontId::proportional(12. * scale),
                        ink,
                    );
                } else {
                    save(&p, c, stroke);
                }
            }
        }
    }
    action
}
