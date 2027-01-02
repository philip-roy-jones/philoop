//! Channel rack order, independent of Playlist lanes and Mixer routing.
use super::*;

fn source_ids(tree: &[TreeRow]) -> Vec<String> {
    tree.iter()
        .filter(|row| row.track.kind != Kind::Bus)
        .map(|row| row.id.clone())
        .collect()
}

impl Playlist {
    pub(super) fn default_order(&self, tree: &[TreeRow]) -> Vec<String> {
        self.place_curves(source_ids(tree), &BTreeSet::new())
    }

    /// Automation of buses and Master has a row even though those strips
    /// have no clip row.
    pub fn playlist_order(&self, tree: &[TreeRow]) -> Vec<String> {
        let order = self.order.clone().unwrap_or_else(|| source_ids(tree));
        self.place_curves(order, &BTreeSet::new())
    }

    /// Include unsaved curves exactly where the first point will put them.
    /// The input is the resolved order from playlist_order.
    pub fn playlist_order_with_drafts(
        &self,
        order: &[String],
        drafts: &BTreeSet<String>,
    ) -> Vec<String> {
        if drafts.is_empty() {
            return order.to_vec();
        }
        let base = self.order.clone().unwrap_or_else(|| {
            order
                .iter()
                .filter(|id| !id.contains('/'))
                .cloned()
                .collect()
        });
        self.place_curves(base, drafts)
    }

    pub(super) fn place_curves(
        &self,
        order: Vec<String>,
        drafts: &BTreeSet<String>,
    ) -> Vec<String> {
        if self.automation.is_empty() && self.curves.is_empty() && drafts.is_empty() {
            return order;
        }
        let mut pending: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        pending
            .entry("")
            .or_default()
            .extend(self.curves.keys().map(|id| format!("/{id}")));
        for (owner, lanes) in &self.automation {
            pending
                .entry(owner)
                .or_default()
                .extend(lanes.keys().map(|parameter| format!("{owner}/{parameter}")));
        }
        for id in drafts {
            if let Some((owner, _)) = id.split_once('/') {
                pending.entry(owner).or_default().insert(id.clone());
            }
        }
        for id in &order {
            if let Some((owner, _)) = id.split_once('/') {
                if let Some(lanes) = pending.get_mut(owner) {
                    lanes.remove(id);
                }
            }
        }
        let mut rows = Vec::with_capacity(order.len());
        for id in order {
            let lanes = pending.remove(id.as_str());
            rows.push(id);
            rows.extend(lanes.into_iter().flatten());
        }
        let master = pending.remove("backing");
        let curves = pending.remove("");
        rows.extend(pending.into_values().flatten());
        rows.extend(master.into_iter().flatten());
        rows.extend(curves.into_iter().flatten());
        rows
    }

    pub(super) fn validate_rows(&self, tracks: &BTreeMap<String, Track>) -> Result<()> {
        let Some(order) = &self.order else {
            return Ok(());
        };
        let mut sources: BTreeSet<_> = tracks
            .iter()
            .filter(|(_, track)| track.kind != Kind::Bus)
            .map(|(id, _)| id)
            .collect();
        let mut seen = BTreeSet::new();
        for id in order {
            let valid = if let Some(curve) = id.strip_prefix('/') {
                self.curves.contains_key(curve)
            } else if let Some((owner, parameter)) = id.split_once('/') {
                self.automation
                    .get(owner)
                    .is_some_and(|lanes| lanes.contains_key(parameter))
            } else {
                sources.remove(id)
            };
            ensure!(
                valid && seen.insert(id),
                "Unknown or duplicate Playlist row {id}"
            );
        }
        ensure!(
            sources.is_empty(),
            "Playlist order must include every instrument and audio track"
        );
        Ok(())
    }

    pub(super) fn order_edit(
        &self,
        order: Vec<String>,
        fallback: Option<Vec<String>>,
    ) -> Option<Value> {
        let saved = (Some(&order) != fallback.as_ref()).then_some(order);
        (saved != self.order).then(|| put(json!(["playlist", "order"]), saved.map(|v| json!(v))))
    }

    /// Older placements without a lane use their channel's saved rack position.
    pub fn default_clip_row(index: usize) -> u16 {
        (index.min(TRACKS - 1) + 1) as u16
    }

    /// Pin only implicit placements whose surviving channel changes its default lane.
    pub(super) fn pin_clip_rows<'a>(
        &self,
        score: &Value,
        before: &[String],
        after: impl IntoIterator<Item = &'a String>,
    ) -> Result<Vec<Value>> {
        let previous: BTreeMap<_, _> = before
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), Self::default_clip_row(i)))
            .collect();
        let rows: BTreeMap<_, _> = after
            .into_iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let row = *previous.get(id.as_str())?;
                (row != Self::default_clip_row(i)).then_some((id.as_str(), row))
            })
            .collect();
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let mut edits = Vec::new();
        for (id, clip) in &self.placements {
            if let Some(row) = rows.get(clip.track.as_str()).filter(|_| clip.row.is_none()) {
                edits.push(json!({"path":["playlist","placements",id,"row"],"value":row}));
            }
        }
        for (id, clip) in score["clips"].as_object().into_iter().flatten() {
            let Some(row) = clip["track"].as_str().and_then(|track| rows.get(track)) else {
                continue;
            };
            if clip_row(clip)?.is_none() {
                edits.push(json!({"path":["clips",id,"row"],"value":row}));
            }
        }
        let bar = Meter::read(score)?.bar();
        for (source, row) in rows {
            let Some((owner, key)) = source.split_once('/') else {
                continue;
            };
            let lane = if owner.is_empty() {
                self.curves.get(key).map(|c| &c.lane)
            } else {
                self.automation.get(owner).and_then(|lanes| lanes.get(key))
            }
            .context("Unknown automation channel")?;
            let clips = lane.clips(bar);
            if clips.iter().all(|clip| clip.row.is_some()) {
                continue;
            }
            let mut pinned = lane.flatten();
            pinned.clips = clips.into_owned();
            for clip in &mut pinned.clips {
                clip.row.get_or_insert(row);
            }
            let path = if owner.is_empty() {
                json!(["playlist", "curves", key, "lane"])
            } else {
                json!(["playlist", "automation", owner, key])
            };
            edits.push(json!({"path":path,"value":pinned}));
        }
        Ok(edits)
    }

    /// Move one instrument in the rack without changing Playlist placement or
    /// Mixer routing. The picker's cards have an order of their own.
    pub fn move_playlist_track_edits(
        &self,
        score: &Value,
        id: &str,
        to: usize,
    ) -> Result<Vec<Value>> {
        let tree = track_tree(score)?;
        ensure!(
            tree.iter()
                .any(|row| row.id == id && row.track.kind == Kind::Instrument),
            "Choose an instrument ({id}). Use move_card for audio and automation"
        );
        let order = self.playlist_order(&tree);
        let from = order
            .iter()
            .position(|row| row == id)
            .context("Missing instrument in the Playlist order")?;
        let to = to.min(order.len() - 1);
        if from == to {
            return Ok(vec![]);
        }
        let mut next = order.clone();
        let row = next.remove(from);
        next.insert(to, row);
        let mut edits = self.pin_clip_rows(score, &order, &next)?;
        let fallback = self.default_order(&tree);
        edits.extend(self.order_edit(next, Some(fallback)));
        Ok(edits)
    }

    /// Follow deleted tracks and changes to automation targets in a saved order.
    pub(super) fn remap_rows(
        &self,
        fallback: Option<Vec<String>>,
        map: impl Fn(&str) -> Option<String>,
    ) -> Option<Value> {
        let saved = self.order.as_ref()?;
        let order = saved.iter().filter_map(|id| map(id)).collect();
        self.order_edit(order, fallback)
    }
}
