//! A separate input, focus, popup and paint domain per embedded editor.
//! Coordinates match the parent so hosts can associate controls with automation.
use egui::{
    CentralPanel, Context, Event, EventFilter, Frame, Id, OutputCommand, RawInput, Rect, Sense,
    Shape, Ui, ViewportId,
};

#[derive(Default)]
pub struct EditorSurface {
    context: Option<Context>,
    proxy: Option<Proxy>,
    active: bool,
    captured: bool,
    routed: Vec<Event>,
}

struct Proxy {
    viewport: ViewportId,
    id: Id,
    layer: egui::LayerId,
    clip: Rect,
}

fn keyboard(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Ime(_)
            | Event::Copy
            | Event::Cut
            | Event::Paste(_)
    )
}

impl EditorSurface {
    /// Route typing and scrolling before the host handles global shortcuts.
    /// The host only needs the ownership of the region and keyboard focus.
    pub fn route_input(&mut self, outer: &Context, input: &mut RawInput) {
        let Some(proxy) = &self.proxy else {
            return;
        };
        if proxy.viewport != input.viewport_id || !input.focused {
            return;
        }
        let focused = outer.memory(|m| m.has_focus(proxy.id));
        let mut pointer = outer.input(|i| i.pointer.latest_pos());
        input.events.retain(|event| {
            match event {
                Event::PointerMoved(pos) | Event::PointerButton { pos, .. } => pointer = Some(*pos),
                Event::PointerGone => pointer = None,
                _ => {}
            }
            let wheel = matches!(event, Event::MouseWheel { .. } | Event::Zoom(_))
                && pointer.is_some_and(|pos| {
                    proxy.clip.contains(pos) && outer.layer_id_at(pos) == Some(proxy.layer)
                });
            if wheel || (focused && keyboard(event)) {
                self.routed.push(event.clone());
                false
            } else {
                true
            }
        });
    }

    /// Render one bounded editor. No host Ui, viewport commands, raw files,
    /// modal layers or texture handles pass through to the embedded code.
    pub fn show(&mut self, parent: &mut Ui, rect: Rect, mut draw: impl FnMut(&mut Ui)) {
        let clip = rect.intersect(parent.clip_rect());
        if !clip.is_positive() || !parent.is_visible() {
            *self = Self::default();
            return;
        }
        let outer = parent.ctx();
        let id = parent.unique_id().with("pact-surface");
        let proxy = parent.interact(rect, id, Sense::click_and_drag());
        let enabled =
            parent.is_enabled() && outer.memory(|m| m.is_above_modal_layer(parent.layer_id()));
        self.proxy = enabled.then_some(Proxy {
            viewport: outer.viewport_id(),
            id,
            layer: parent.layer_id(),
            clip,
        });
        let over = enabled && parent.rect_contains_pointer(clip);
        let ctx = self.context.get_or_insert_with(|| {
            let ctx = Context::default();
            ctx.set_fonts(outer.fonts(|fonts| fonts.lock().fonts.definitions().clone()));
            ctx.set_style(outer.style());
            ctx.style_mut(|s| s.spacing.default_area_size.y = 32.);
            ctx.options_mut(|o| {
                o.zoom_with_keyboard = false;
                o.max_passes = std::num::NonZeroUsize::MIN;
            });
            ctx
        });
        let mut input = outer.input(|i| RawInput {
            screen_rect: Some(rect),
            time: Some(i.time),
            predicted_dt: i.predicted_dt,
            modifiers: i.modifiers,
            focused: i.focused && enabled,
            ..Default::default()
        });
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(outer.pixels_per_point());
        let (pressed, down, pointer) = outer.input(|i| {
            (
                i.pointer.any_pressed(),
                i.pointer.any_down(),
                i.pointer.latest_pos(),
            )
        });
        if pressed {
            self.active = over;
            self.captured = over;
        }
        if !enabled
            || !input.focused
            || (self.active && !proxy.has_focus() && outer.wants_keyboard_input())
        {
            self.active = false;
        }
        let keyboard_owner = self.active && input.focused;
        if !keyboard_owner {
            ctx.memory_mut(|m| {
                if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
                m.close_popup();
            });
        }
        let pointer_owner = enabled && (over || self.captured);
        if pointer_owner {
            if let Some(pos) = pointer {
                if ctx.input(|i| i.pointer.latest_pos().is_none()) {
                    input.events.push(Event::PointerMoved(pos));
                }
            }
        }
        input.events.extend(self.routed.drain(..).filter(|event| {
            if keyboard(event) {
                keyboard_owner
            } else {
                over
            }
        }));
        outer.input(|i| {
            for event in &i.events {
                let forward = match event {
                    Event::PointerButton {
                        pos, pressed: true, ..
                    } => over && clip.contains(*pos),
                    Event::PointerButton { pressed: false, .. } => self.captured,
                    Event::PointerMoved(_)
                    | Event::PointerGone
                    | Event::MouseMoved(_)
                    | Event::Touch { .. } => pointer_owner,
                    Event::MouseWheel { .. } | Event::Zoom(_) => over,
                    _ => keyboard_owner && keyboard(event),
                };
                if forward {
                    input.events.push(event.clone());
                }
            }
        });
        if !pointer_owner && ctx.input(|i| i.pointer.latest_pos().is_some()) {
            input.events.push(Event::PointerGone);
        }
        if !input.focused && self.captured {
            self.captured = false;
            self.context = None;
            proxy.surrender_focus();
            return;
        }
        self.captured &= down;
        let frame = ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                ui.set_clip_rect(clip);
                if !enabled {
                    ui.disable();
                }
                draw(ui);
            });
        });
        let wants_keys = keyboard_owner && ctx.wants_keyboard_input();
        if wants_keys {
            if !proxy.has_focus() {
                proxy.request_focus();
            }
            outer.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        escape: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                    },
                )
            });
        } else if proxy.has_focus() {
            proxy.surrender_focus();
        }
        for shape in frame.shapes {
            let clipped = shape.clip_rect.intersect(clip);
            if clipped.is_positive() {
                let mut paint = shape.shape;
                if remap_text(parent, &mut paint) {
                    parent.painter().with_clip_rect(clipped).add(paint);
                }
            }
        }
        let output = frame.platform_output;
        if pointer_owner {
            outer.set_cursor_icon(output.cursor_icon);
        }
        if keyboard_owner {
            outer.output_mut(|platform| {
                platform.commands.extend(
                    output
                        .commands
                        .into_iter()
                        .filter(|cmd| matches!(cmd, OutputCommand::CopyText(_))),
                );
                if wants_keys {
                    platform.ime = output.ime;
                }
            });
        }
        if let Some(request) = frame.viewport_output.get(&ViewportId::ROOT) {
            if request.repaint_delay != std::time::Duration::MAX {
                outer.request_repaint_after(request.repaint_delay);
            }
        }
    }
}

/// Glyph UVs belong to a single font atlas. Reuse the host's cached layout
/// for the same job and accept only PACT's vector drawing primitives.
fn remap_text(parent: &Ui, shape: &mut Shape) -> bool {
    match shape {
        Shape::Text(text) => text.galley = parent.painter().layout_job((*text.galley.job).clone()),
        Shape::Vec(shapes) => shapes.retain_mut(|child| remap_text(parent, child)),
        Shape::Callback(_) => return false,
        Shape::Rect(rect) => return rect.brush.is_none(),
        Shape::Mesh(mesh) => return mesh.texture_id == egui::TextureId::default(),
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Color32, LayerId, Modifiers, MouseWheelUnit, Order, ViewportCommand};

    #[test]
    fn editor_cannot_cover_the_host_or_send_it_window_commands() {
        let outer = Context::default();
        let mut editor = EditorSurface::default();
        let bounds = Rect::from_min_size(pos2(80., 90.), vec2(310., 260.));
        let marker = Id::new("same control");
        let output = outer.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.data_mut(|d| d.insert_temp(marker, 13_u32));
                editor.show(ui, bounds, |ui| {
                    assert_eq!(ui.ctx().screen_rect(), bounds);
                    assert_eq!(ui.data(|d| d.get_temp::<u32>(marker)), None);
                    ui.data_mut(|d| d.insert_temp(marker, 23_u32));
                    let layer = LayerId::new(Order::Foreground, marker);
                    ui.memory_mut(|m| m.set_modal_layer(layer));
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab("https://example.org/"));
                    ui.ctx().layer_painter(layer).rect_filled(
                        bounds.expand(500.),
                        0.,
                        Color32::RED,
                    );
                });
                assert_eq!(ui.data(|d| d.get_temp::<u32>(marker)), Some(13));
            });
        });
        assert!(outer.memory(|m| m.top_modal_layer().is_none()));
        assert!(output.platform_output.commands.is_empty());
        assert!(output.viewport_output[&ViewportId::ROOT]
            .commands
            .is_empty());
        let red = output
            .shapes
            .iter()
            .find(|s| matches!(&s.shape, Shape::Rect(r) if r.fill == Color32::RED))
            .unwrap();
        assert_eq!(red.clip_rect, bounds);
    }

    #[test]
    fn wheel_goes_only_to_the_region_under_the_pointer() {
        let outer = Context::default();
        let mut editor = EditorSurface::default();
        let rect = Rect::from_min_size(pos2(120., 130.), vec2(300., 270.));
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., 20.),
            modifiers: Modifiers::ALT,
        };
        for pos in [pos2(30., 30.), rect.center(), pos2(45., 60.)] {
            let mut raw = RawInput {
                events: vec![Event::PointerMoved(pos), wheel.clone()],
                ..Default::default()
            };
            editor.route_input(&outer, &mut raw);
            let inside = rect.contains(pos);
            assert_eq!(raw.events.contains(&wheel), !inside);
            let _ = outer.run(raw, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    editor.show(ui, rect, |ui| {
                        assert_eq!(ui.input(|i| i.events.contains(&wheel)), inside);
                    });
                });
            });
        }
    }
}
