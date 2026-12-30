//! One Playlist order for clips and automation, independent of Mixer routing.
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

    /// Move one source or automation row without changing any Mixer routing.
    pub fn move_playlist_track_edits(
        &self,
        score: &Value,
        id: &str,
        to: usize,
    ) -> Result<Vec<Value>> {
        let tree = track_tree(score)?;
        let mut order = self.playlist_order(&tree);
        let from = order.iter().position(|row| row == id).with_context(|| {
            format!(
                "Choose an instrument or audio track or an automation row in the Playlist ({id})"
            )
        })?;
        let to = to.min(order.len() - 1);
        if from == to {
            return Ok(vec![]);
        }
        let row = order.remove(from);
        order.insert(to, row);
        let fallback = self.default_order(&tree);
        Ok(self.order_edit(order, Some(fallback)).into_iter().collect())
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
