use super::*;

/// Visible Playlist rows. Only sources have a corresponding clip destination.
/// Draft curves and filtered rows never change mixer indices.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) ids: Vec<String>,
    pub(super) number: BTreeMap<String, u16>,
    pub(super) strips: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct RowLayout {
    bottoms: Vec<f32>,
    pub(super) automation: BTreeSet<u16>,
}

impl RowLayout {
    pub(super) fn bottom(&self) -> f32 {
        self.bottoms.last().copied().unwrap_or_default()
    }

    pub(super) fn offset(&self, row: u16, height: f32) -> f32 {
        let index = usize::from(row.saturating_sub(1));
        if index == 0 {
            return 0.;
        }
        self.bottoms
            .get(index - 1)
            .copied()
            .unwrap_or_else(|| self.bottom() + (index - self.bottoms.len()) as f32 * height)
    }

    pub(super) fn row(&self, down: f32, height: f32) -> u16 {
        let index = self.bottoms.partition_point(|&y| y <= down);
        let extra = ((down - self.bottom()) / height).max(0.);
        (index as f32 + 1. + extra) as u16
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
        let mut layout = RowLayout::default();
        let mut y = 0.;
        for (i, id) in self.ids.iter().enumerate() {
            y += if id.contains('/') {
                layout.automation.insert(i as u16 + 1);
                automation::LANE_HEIGHT
            } else {
                height
            };
            layout.bottoms.push(y);
        }
        layout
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
