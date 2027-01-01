use super::*;

/// Map rack channels to mixer strips and to fallback lanes for older clips.
/// Drafts and filters never change a clip's default lane.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) ids: Vec<String>,
    pub(super) number: BTreeMap<String, u16>,
    pub(super) strips: BTreeMap<String, usize>,
    hidden: bool,
    defaults: BTreeMap<String, u16>,
}

#[derive(Clone, Debug)]
pub(super) struct RowLayout {
    pub(super) height: f32,
}

impl RowLayout {
    pub(super) fn bottom(&self) -> f32 {
        LANES as f32 * self.height
    }

    pub(super) fn offset(&self, row: u16) -> f32 {
        f32::from(row.saturating_sub(1)) * self.height
    }

    pub(super) fn row(&self, down: f32) -> u16 {
        ((down / self.height) as u16)
            .saturating_add(1)
            .min(LANES as u16)
    }
}

impl Rows {
    pub(super) fn matches_layout(&self, panel: &automation::Panel) -> bool {
        self.hidden == panel.hidden
    }

    pub(super) fn sync(&mut self, d: &Pages, panel: &automation::Panel) {
        self.hidden = panel.hidden;
        self.defaults.clear();
        self.ids.clear();
        self.number.clear();
        self.strips.clear();
        self.strips
            .extend(d.view.tracks.iter().map(|t| (t.id.clone(), t.index)));
        let list = &d.playlist;
        let saved = &d.view.playlist_order;
        self.defaults
            .extend(saved.iter().enumerate().map(|(i, id)| {
                (
                    id.clone(),
                    philoop_music::playlist::Playlist::default_clip_row(i),
                )
            }));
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

    pub(super) fn position(&self, source: &str, row: Option<u16>) -> Option<u16> {
        row.or_else(|| self.defaults.get(source).copied())
    }
}

impl State {
    fn rack_step(&self, d: &Pages, id: &str, down: bool) -> Option<usize> {
        let order = &d.view.playlist_order;
        let from = order.iter().position(|row| row == id)?;
        let kind = |i: usize| {
            self.rows
                .strips
                .get(&order[i])
                .map(|&index| d.view.tracks[index].kind)
        };
        let visible = |&i: &usize| kind(i) == kind(from);
        if down {
            (from + 1..order.len()).find(visible)
        } else {
            (0..from).rev().find(visible)
        }
    }
}

impl Studio {
    pub(super) fn playlist_row_menu(&mut self, ui: &mut Ui, d: &Pages, id: &str) {
        let st = &self.editor.playlist;
        let up = st.rack_step(d, id, false);
        let down = st.rack_step(d, id, true);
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

    pub(super) fn playlist_reorder(&mut self, d: &Pages, id: &str, to: usize) {
        self.playlist_send(
            d,
            vec![json!({"op":"move_playlist_track","track":id,"to":to})],
        );
    }

    pub(super) fn playlist_move_track(&mut self, d: &Pages, id: &str, down: bool) {
        if let Some(to) = self.editor.playlist.rack_step(d, id, down) {
            self.playlist_reorder(d, id, to);
        }
    }
}
