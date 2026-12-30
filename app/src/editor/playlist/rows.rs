use super::*;

/// Visible Playlist rows. Only sources have a corresponding clip destination.
/// Draft curves and filtered rows never change mixer indices.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) ids: Vec<String>,
    pub(super) number: BTreeMap<String, u16>,
    pub(super) strips: BTreeMap<String, usize>,
}

#[derive(Clone, Debug)]
pub(super) struct RowLayout {
    pub(super) height: f32,
    count: usize,
    pub(super) automation: BTreeSet<u16>,
}

impl RowLayout {
    pub(super) fn bottom(&self) -> f32 {
        self.count as f32 * self.height
    }

    pub(super) fn offset(&self, row: u16) -> f32 {
        f32::from(row.saturating_sub(1)) * self.height
    }

    pub(super) fn row(&self, down: f32) -> u16 {
        ((down / self.height) as u16).saturating_add(1)
    }
}

/// Every Playlist row shares the same title, detail, light and meter positions.
pub(super) struct TrackHeader {
    bounds: Rect,
    pub(super) title: Rect,
    pub(super) detail: Rect,
    pub(super) light: Rect,
    pub(super) meter: Rect,
}

impl TrackHeader {
    pub(super) fn new(bounds: Rect) -> Self {
        let light = Rect::from_center_size(
            pos2(bounds.right() - 24., bounds.center().y),
            Vec2::splat(20.),
        );
        let right = light.left() - 1.;
        let top = bounds.top() + 21.;
        Self {
            bounds,
            title: Rect::from_min_max(bounds.min + vec2(8., 1.), pos2(right, top)),
            detail: Rect::from_min_max(
                pos2(bounds.left() + 8., top),
                pos2(right, bounds.bottom() - 2.),
            ),
            light,
            meter: Rect::from_min_max(
                pos2(bounds.right() - 11., bounds.top() + 3.),
                bounds.max - vec2(3., 3.),
            ),
        }
    }

    pub(super) fn paint(&self, p: &Painter, color: Color32, selected: bool, hovered: bool) {
        let r = self.bounds;
        let fill = blend(HEAD_FILL, color, if selected { 0.24 } else { 0.09 });
        p.block(
            r,
            3,
            if hovered {
                blend(fill, WHITE, 0.05)
            } else {
                fill
            },
        );
        p.block(
            Rect::from_min_size(r.min, vec2(STRIP_WIDTH, r.height())),
            1,
            color,
        );
        if selected {
            p.outline(r, 3, ACCENT.gamma_multiply(0.8));
        }
        p.block(self.detail, 3, Color32::from_black_alpha(54));
    }

    pub(super) fn name(&self, p: &Painter, glyph: &str, color: Color32, name: &str, ink: Color32) {
        let p = p.with_clip_rect(self.title);
        let left = self.title.left_center();
        p.label(
            left + vec2(7., 0.),
            Align2::CENTER_CENTER,
            glyph,
            13.,
            color,
        );
        let start = left + vec2(17., 0.);
        elide(&p, start, name, 12., p.clip_rect().right() - start.x, ink);
    }

    pub(super) fn detail_label(&self, p: &Painter, name: &str, color: Color32) {
        let r = self.detail.shrink2(vec2(5., 0.));
        elide(
            &p.with_clip_rect(r),
            r.left_center(),
            name,
            11.,
            r.width(),
            color,
        );
    }
}

impl Rows {
    pub(super) fn sync(&mut self, d: &Pages, panel: &automation::Panel) {
        self.ids.clear();
        self.number.clear();
        self.strips.clear();
        self.strips
            .extend(d.view.tracks.iter().map(|t| (t.id.clone(), t.index)));
        let list = &d.playlist;
        let saved = &d.view.playlist_order;
        let expanded;
        let order = if panel.hidden || panel.drafts.is_empty() {
            saved
        } else {
            expanded = list.playlist_order_with_drafts(saved, &panel.drafts);
            &expanded
        };

        for id in order {
            if panel.hidden && id.contains('/') {
                continue;
            }
            self.ids.push(id.clone());
            self.number.insert(id.clone(), self.ids.len() as u16);
        }
    }

    pub(super) fn layout(&self, height: f32) -> RowLayout {
        RowLayout {
            height,
            count: self.ids.len(),
            automation: self
                .ids
                .iter()
                .enumerate()
                .filter_map(|(i, id)| id.contains('/').then_some(i as u16 + 1))
                .collect(),
        }
    }

    pub(super) fn id(&self, n: u16) -> Option<&str> {
        self.ids
            .get(usize::from(n.checked_sub(1)?))
            .map(String::as_str)
    }

    pub(super) fn track<'a>(&self, d: &'a Pages, n: u16) -> Option<&'a philoop::TrackView> {
        d.view.tracks.get(*self.strips.get(self.id(n)?)?)
    }

    fn destination(&self, d: &Pages, id: &str, gap: usize) -> Option<usize> {
        let order = &d.view.playlist_order;
        let from = order.iter().position(|k| k == id)?;
        let before = self.ids[gap..]
            .iter()
            .find_map(|row| order.iter().position(|k| k == row))
            .unwrap_or(order.len());

        let to = before - usize::from(before > from);
        (to != from).then_some(to)
    }

    fn step(&self, d: &Pages, id: &str, down: bool) -> Option<usize> {
        let order = &d.view.playlist_order;
        let from = order.iter().position(|row| row == id)?;
        let visible = |&i: &usize| self.number.contains_key(&order[i]);
        if down {
            (from + 1..order.len()).find(visible)
        } else {
            (0..from).rev().find(visible)
        }
    }
}

impl Studio {
    pub(super) fn playlist_row_menu(&mut self, ui: &mut Ui, d: &Pages, id: &str) {
        let rows = &self.editor.playlist.rows;
        let up = rows.step(d, id, false);
        let down = rows.step(d, id, true);
        ui.separator();
        for (key, label, shortcut, to) in [
            ("up", "Move up", "Alt+Up", up),
            ("down", "Move down", "Alt+Down", down),
        ] {
            let b = ui.add_enabled(to.is_some(), Button::new(label).shortcut_text(shortcut));
            self.pages
                .probe(&format!("track-menu-{key}"), b.rect.center());
            if let Some(to) = to.filter(|_| b.clicked()) {
                self.playlist_reorder(d, id, to);
                ui.close_menu();
            }
        }
    }

    fn playlist_reorder(&mut self, d: &Pages, id: &str, to: usize) {
        self.playlist_send(
            d,
            vec![json!({"op":"move_playlist_track","track":id,"to":to})],
        );
    }

    pub(super) fn playlist_move_track(&mut self, d: &Pages, id: &str, down: bool) {
        if let Some(to) = self.editor.playlist.rows.step(d, id, down) {
            self.playlist_reorder(d, id, to);
        }
    }

    pub(super) fn playlist_header_drag(&mut self, ui: &Ui, d: &Pages, v: &View) {
        let (pointer, released) =
            ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_released()));
        let Some(id) = self.editor.playlist.header_drag.clone() else {
            return;
        };
        if released {
            self.editor.playlist.header_drag = None;
        }
        let Some(at) = pointer.filter(|&at| v.heads.contains(at)) else {
            return;
        };
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let rows = &self.editor.playlist.rows;
        let n = v.track(at.y).min(rows.drop_area());
        let gap = (n + u16::from(at.y >= (v.y(n) + v.y(n + 1)) / 2.)).min(rows.drop_area());
        let Some(to) = rows.destination(d, &id, usize::from(gap - 1)) else {
            return;
        };
        let y = v.y(gap);
        ui.painter().with_clip_rect(v.heads).line_segment(
            [pos2(v.heads.left(), y), pos2(v.heads.right(), y)],
            Stroke::new(2_f32, ACCENT),
        );
        self.hint("Move Playlist track");
        if released {
            self.playlist_reorder(d, &id, to);
        }
    }
}
