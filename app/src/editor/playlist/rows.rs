use super::*;

/// Map rack channels to mixer strips and to fallback lanes for older clips.
/// Drafts and filters never change a clip's default lane.
#[derive(Default)]
pub(super) struct Rows {
    revision: u64,
    drafts: BTreeMap<String, (u64, u64)>,
    pub(super) items: Option<CachedItems>,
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
        if self.revision == d.revision && self.hidden == panel.hidden && self.drafts == panel.drafts
        {
            return;
        }
        self.revision = d.revision;
        self.drafts.clone_from(&panel.drafts);
        self.items = None;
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
            let drafts = panel.drafts.keys().cloned().collect();
            expanded = list.playlist_order_with_drafts(saved, &drafts);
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

pub(super) fn move_instrument(d: &Pages, id: &str, to: &str) -> Value {
    let to = d.view.playlist_order.iter().position(|row| row == to);
    json!({"op":"move_playlist_track","track":id,"to":to})
}

/// Put a card right below another one, or on top of its tab.
pub(super) fn move_card(card: &str, below: Option<&String>) -> Value {
    json!({"op":"move_card","card":card,"below":below})
}

/// The edit that moves an instrument past the next one in its rack.
pub(super) fn rack_step(d: &Pages, id: &str, down: bool) -> Option<Value> {
    let instruments: BTreeSet<_> = d
        .view
        .tracks
        .iter()
        .filter(|track| track.kind == Kind::Instrument)
        .map(|track| &track.id)
        .collect();
    let rack: Vec<_> = d
        .view
        .playlist_order
        .iter()
        .filter(|row| instruments.contains(*row))
        .collect();
    let from = rack.iter().position(|row| *row == id)?;
    let to = rack.get(if down { from + 1 } else { from.checked_sub(1)? })?;
    Some(move_instrument(d, id, to))
}

/// The edit that moves an audio or automation card past the next one in its
/// tab. Automation without a point yet isn't in the song to move.
pub(super) fn card_step(d: &Pages, card: &str, down: bool) -> Option<Value> {
    let picker = &d.view.picker;
    let (tab, from) = [&picker.audio, &picker.automation]
        .into_iter()
        .find_map(|tab| Some((tab, tab.iter().position(|id| id == card)?)))?;
    let below = if down {
        Some(tab.get(from + 1)?)
    } else {
        from.checked_sub(1)?.checked_sub(1).map(|i| &tab[i])
    };
    Some(move_card(card, below))
}

#[test]
fn layout_cache_tracks_drafts_visibility_and_reprojected_audio() -> anyhow::Result<()> {
    let score = json!({
        "playlist":{},
        "tracks":{"loop":{"kind":"audio","name":"Loop","position":0}},
        "clips":{"sample":{"track":"loop","take":"hit","span":[0,24000]}}
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut pages = Pages::new(score, clock, view)?;
    let mut rows = Rows::default();
    let mut panel = automation::Panel::default();
    let cached = || {
        Some(CachedItems {
            selected: Default::default(),
            items: Default::default(),
        })
    };
    rows.sync(&pages, &panel);
    rows.items = cached();
    rows.sync(&pages, &panel);
    assert!(rows.items.is_some());
    panel.drafts.insert("loop/gain".to_owned(), (0, 0));
    rows.sync(&pages, &panel);
    assert!(rows.items.is_none() && rows.number.contains_key("loop/gain"));
    rows.items = cached();
    panel.hidden = true;
    rows.sync(&pages, &panel);
    assert!(rows.items.is_none() && !rows.number.contains_key("loop/gain"));
    rows.items = cached();
    let (next, _) = pages.project(&[json!({"path":["clips","sample","row"],"value":4})])?;
    rows.sync(&next, &panel);
    assert!(rows.items.is_none());
    Ok(())
}

impl Studio {
    pub(super) fn playlist_row_menu(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        step: impl Fn(bool) -> Option<Value>,
    ) {
        ui.separator();
        for (key, label, shortcut, down) in [
            ("up", "Move up", "Alt+Up", false),
            ("down", "Move down", "Alt+Down", true),
        ] {
            let edit = step(down);
            let b = ui.add_enabled(edit.is_some(), Button::new(label).shortcut_text(shortcut));
            self.pages
                .probe(&format!("track-menu-{key}"), b.rect.center());
            if b.clicked() {
                self.playlist_step(d, edit);
                ui.close_menu();
            }
        }
    }

    pub(super) fn playlist_step(&mut self, d: &Pages, edit: Option<Value>) {
        if let Some(edit) = edit {
            self.playlist_send(d, vec![edit]);
        }
    }
}
