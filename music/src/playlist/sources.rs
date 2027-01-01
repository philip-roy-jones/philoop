use super::*;

impl Playlist {
    /// The primary of the first placement or the saved primary of an
    /// unplaced pattern. A blank pattern has an empty primary.
    pub fn pattern_track(&self, pattern: &str) -> Option<&str> {
        let p = self.patterns.get(pattern)?;
        Some(
            self.placements
                .values()
                .find(|place| place.pattern == pattern)
                .map_or(p.track.as_str(), |place| place.track.as_str()),
        )
    }

    /// Resolve a placement ID or an unplaced source's graph ID to the
    /// pattern and primary instrument used when editing its notes.
    pub fn note_source(&self, clip: &str) -> Result<(&str, &str)> {
        if let Some(pattern) = clip.strip_prefix("midi/") {
            let (id, p) = self
                .patterns
                .get_key_value(pattern)
                .context("Unknown MIDI pattern")?;
            if let Some(placed) = self.clips_of(id).next() {
                bail!("Edit placed MIDI pattern {id} through clip {placed}");
            }
            Ok((id, &p.track))
        } else {
            let place = self.placement(clip)?;
            Ok((&place.pattern, &place.track))
        }
    }

    /// Make a new pattern in the picker without placing it in the song.
    pub fn add_pattern_edits(
        &self,
        id: Option<&str>,
        name: Option<&str>,
    ) -> Result<(String, Vec<Value>)> {
        let id = id.map_or_else(|| self.clip_id(""), str::to_owned);
        self.fresh(&id)?;
        let name = name.map_or_else(
            || free_name(self.patterns.values().map(|p| p.name.as_str()), "MIDI clip"),
            str::to_owned,
        );
        ensure!(!name.trim().is_empty(), "A clip needs a name");
        let pattern = Pattern {
            name,
            ..Default::default()
        };
        let edit = json!({"path":["playlist","patterns",id],"value":pattern});
        Ok((id, vec![edit]))
    }

    /// Place the full pattern on a fresh Playlist lane position. Every
    /// placement shares notes, name, color and routing with the source.
    pub fn place_pattern_edits(
        &self,
        pattern: &str,
        id: Option<&str>,
        tick: u64,
        row: Option<u16>,
    ) -> Result<(String, Vec<Value>)> {
        let track = self
            .pattern_track(pattern)
            .context("Unknown MIDI pattern")?;
        let id = id.map_or_else(|| self.clip_id(track), str::to_owned);
        self.fresh(&id)?;
        validate_clip_row(row)?;
        let place = Placement {
            track: track.into(),
            pattern: pattern.into(),
            tick,
            row: row.or(Some(1)),
            ..Default::default()
        };
        let mut edits = vec![];
        if !self.patterns[pattern].track.is_empty() {
            edits.push(json!({"path":["playlist","patterns",pattern,"track"]}));
        }
        edits.push(json!({"path":["playlist","placements",id],"value":place}));
        Ok((id, edits))
    }

    /// Delete only a pattern that no longer appears in the Playlist.
    pub fn delete_pattern_edits(&self, pattern: &str) -> Result<Vec<Value>> {
        self.pattern(pattern)?;
        if let Some(clip) = self.clips_of(pattern).next() {
            bail!("MIDI pattern {pattern} is still used by clip {clip}. Remove its placements before deleting it.");
        }
        Ok(vec![json!({"path":["playlist","patterns",pattern]})])
    }

    /// Keep each pattern in the picker when its last placement goes away.
    pub(super) fn unplace_edits(&self, clips: &BTreeSet<&str>) -> Result<Vec<Value>> {
        let mut edits = vec![];
        let mut removed = BTreeMap::new();
        for clip in clips {
            let place = self.placement(clip)?;
            removed.entry(&place.pattern).or_insert(&place.track);
            edits.push(json!({"path":["playlist","placements",clip]}));
        }
        for (pattern, track) in removed {
            if !track.is_empty() && self.clips_of(pattern).all(|id| clips.contains(id)) {
                edits.push(json!({"path":["playlist","patterns",pattern,"track"],"value":track}));
            }
        }
        Ok(edits)
    }
}
