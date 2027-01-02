use super::*;

impl Placement {
    /// Whether the placement contains notes for this rack instrument.
    pub fn includes(&self, pattern: &Pattern, instrument: &str) -> bool {
        pattern
            .part(&self.track, instrument)
            .is_some_and(|notes| !notes.is_empty())
    }

    /// Only instruments with notes participate in playback and routing.
    pub fn instruments<'a>(
        &'a self,
        pattern: &'a Pattern,
    ) -> impl Iterator<Item = (&'a str, &'a BTreeMap<String, Note>)> {
        pattern.instruments(&self.track)
    }
}

impl Pattern {
    /// A rack instrument can receive notes even when it has no part yet.
    pub fn part(&self, primary: &str, instrument: &str) -> Option<&BTreeMap<String, Note>> {
        if instrument == primary {
            Some(&self.events)
        } else {
            self.parts.get(instrument)
        }
    }

    /// Parts containing notes, starting with the primary when it has notes.
    pub fn instruments<'a>(
        &'a self,
        primary: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a BTreeMap<String, Note>)> {
        (!self.events.is_empty())
            .then_some((primary, &self.events))
            .into_iter()
            .chain(self.parts.iter().map(|(id, notes)| (id.as_str(), notes)))
    }

    /// All notes on the pattern's timeline.
    pub fn all_notes(&self) -> impl Iterator<Item = &Note> {
        self.events
            .values()
            .chain(self.parts.values().flat_map(BTreeMap::values))
    }

    pub(super) fn check_primary(&self, track: &str) -> Result<()> {
        ensure!(
            !self.parts.contains_key(track),
            "Instrument {track} already has its own part in {}. Choose a different primary instrument.",
            self.name
        );
        Ok(())
    }

    pub(super) fn validate_notes(&self, id: &str, tracks: &BTreeMap<String, Track>) -> Result<()> {
        for (event, note) in &self.events {
            ensure!(
                valid_id(event) && note.valid(),
                "Invalid note {event} in {id}"
            );
        }
        for (instrument, notes) in &self.parts {
            ensure!(
                tracks
                    .get(instrument)
                    .is_some_and(|t| t.kind == Kind::Instrument),
                "Pattern {id} needs an instrument track for part {instrument}"
            );
            ensure!(!notes.is_empty(), "Empty part {instrument} in pattern {id}");
            for (event, note) in notes {
                ensure!(
                    valid_id(event) && note.valid(),
                    "Invalid note {event} in {id} on {instrument}"
                );
            }
        }
        Ok(())
    }

    fn remove_part(&self, pattern: &str, instrument: &str) -> Value {
        if self.parts.len() == 1 {
            json!({"path":["playlist","patterns",pattern,"parts"]})
        } else {
            json!({"path":["playlist","patterns",pattern,"parts",instrument]})
        }
    }
}

pub(super) fn edit_notes(
    notes: &BTreeMap<String, Note>,
    set: &BTreeMap<String, Note>,
    remove: &[String],
    path: impl Fn(&str) -> Value,
) -> Result<Vec<Value>> {
    let remove = remove.iter().collect::<BTreeSet<_>>();
    let mut edits = vec![];
    for (event, note) in set {
        ensure!(
            valid_id(event) && !remove.contains(event),
            "Invalid note ID {event}"
        );
        ensure!(note.valid(), "Invalid note {event}");
        if notes.get(event) != Some(note) {
            edits.push(put(path(event), Some(json!(note))));
        }
    }
    for event in remove {
        ensure!(notes.contains_key(event), "Missing note {event}");
        edits.push(put(path(event), None));
    }
    Ok(edits)
}

impl Playlist {
    /// A verified placement's primary notes only depend on the touched event
    /// IDs. Assigning an instrument, editing a rack part or editing a source
    /// in the picker can depend on every linked placement.
    pub fn verified_note_edits(
        score: &Value,
        clip: &str,
        instrument: Option<&str>,
        set: &BTreeMap<String, Note>,
        remove: &[String],
    ) -> Result<Vec<Value>> {
        let list = &score["playlist"];
        if !clip.starts_with("midi/") {
            let row = list["placements"].get(clip).context("Unknown clip")?;
            let place = Placement::deserialize(row)?;
            if !place.track.is_empty() && instrument.is_none_or(|id| id == place.track) {
                let events = list["patterns"][&place.pattern]["events"]
                    .as_object()
                    .context("Unknown clip notes")?;
                let mut pattern = Pattern::default();
                for id in set.keys().chain(remove) {
                    if let Some(note) = events.get(id) {
                        pattern.events.insert(id.clone(), Note::deserialize(note)?);
                    }
                }
                let mut focused = Self::default();
                focused.patterns.insert(place.pattern.clone(), pattern);
                focused.placements.insert(clip.to_owned(), place);
                return focused.note_edits(clip, set, remove);
            }
        }
        Self::read(score)?.part_note_edits(score, clip, instrument, set, remove)
    }

    fn check_extra_instrument(
        &self,
        score: &Value,
        clip: &str,
        pattern: &str,
        instrument: &str,
    ) -> Result<()> {
        ensure!(
            track_row(score, instrument).is_ok_and(|t| t.kind == Kind::Instrument),
            "Choose an instrument track for the MIDI part. {instrument} is not an instrument."
        );
        if let Some(linked) = self
            .clips_of(pattern)
            .find(|id| self.placements[*id].track == instrument)
        {
            bail!("Instrument {instrument} is the primary instrument of linked clip {linked}. Unlink {clip} before adding this part.");
        }
        Ok(())
    }

    pub(super) fn assign_primary(&self, pattern: &str, instrument: &str) -> Vec<Value> {
        let mut edits: Vec<_> = self.clips_of(pattern)
            .map(|linked| json!({"path":["playlist","placements",linked,"track"],"value":instrument}))
            .collect();
        if edits.is_empty() {
            edits.push(json!({"path":["playlist","patterns",pattern,"track"],"value":instrument}));
        }
        edits
    }

    /// Keep the other instruments audible when removing one from a shared pattern.
    /// Only split linked placements if some use another primary instrument.
    pub(super) fn remove_instrument(&self, score: &Value, id: &str) -> Result<Vec<Value>> {
        let mut edits = vec![];
        let mut primary: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut other = BTreeSet::new();
        for (clip, place) in &self.placements {
            if place.track == id {
                primary.entry(&place.pattern).or_default().push(clip);
            } else {
                other.insert(place.pattern.as_str());
            }
        }
        let row = self
            .playlist_order(&track_tree(score)?)
            .iter()
            .position(|source| source == id)
            .map(Self::default_clip_row);
        let mut used = BTreeSet::new();
        for (pattern, p) in &self.patterns {
            if p.parts.contains_key(id) {
                edits.push(p.remove_part(pattern, id));
                continue;
            }
            if p.track == id {
                let mut source = p.clone();
                (source.track, source.events) = source.parts.pop_first().unwrap_or_default();
                edits.push(json!({"path":["playlist","patterns",pattern],"value":source}));
                continue;
            }
            let Some(clips) = primary.get(pattern.as_str()) else {
                continue;
            };
            let shared = other.contains(pattern.as_str());
            if p.events.is_empty() && p.parts.is_empty() {
                let retained = self
                    .clips_of(pattern)
                    .map(|key| &self.placements[key].track)
                    .find(|track| *track != id)
                    .cloned()
                    .unwrap_or_default();
                for clip in clips {
                    let mut place = self.placements[*clip].clone();
                    place.track.clone_from(&retained);
                    place.row = place.row.or(row);
                    edits.push(json!({"path":["playlist","placements",clip],"value":place}));
                }
                continue;
            }
            let Some(instrument) = p.parts.keys().next() else {
                for clip in clips {
                    edits.push(json!({"path":["playlist","placements",clip]}));
                }
                if !shared {
                    edits.push(json!({"path":["playlist","patterns",pattern]}));
                }
                continue;
            };
            let mut promoted = p.clone();
            promoted.events = promoted.parts.remove(instrument).unwrap_or_default();
            let target = if shared {
                let new_id = numbered(truncate_id(clips[0], 80), |key| {
                    self.patterns.contains_key(key)
                        || self.placements.contains_key(key)
                        || used.contains(key)
                });
                used.insert(new_id.clone());
                new_id
            } else {
                pattern.clone()
            };
            edits.push(json!({"path":["playlist","patterns",target],"value":promoted}));
            for clip in clips {
                let mut place = self.placements[*clip].clone();
                place.track = instrument.to_owned();
                place.pattern.clone_from(&target);
                place.row = place.row.or(row);
                edits.push(json!({"path":["playlist","placements",clip],"value":place}));
            }
        }
        Ok(edits)
    }

    /// Edit one instrument's notes without changing any other part.
    /// The first note creates a part and removing its last note clears it.
    pub fn part_note_edits(
        &self,
        score: &Value,
        clip: &str,
        instrument: Option<&str>,
        set: &BTreeMap<String, Note>,
        remove: &[String],
    ) -> Result<Vec<Value>> {
        let (pattern, track) = self.note_source(clip)?;
        let Some(instrument) = instrument.filter(|id| *id != track) else {
            return self.note_edits(clip, set, remove);
        };
        let p = self.pattern(pattern)?;
        self.check_extra_instrument(score, clip, pattern, instrument)?;
        if track.is_empty() {
            let notes = edit_notes(&p.events, set, remove, |event| {
                json!(["playlist", "patterns", pattern, "events", event])
            })?;
            if notes.is_empty() {
                return Ok(notes);
            }
            let mut edits = self.assign_primary(pattern, instrument);
            edits.extend(notes);
            return Ok(edits);
        }
        let empty = BTreeMap::new();
        let notes = p.parts.get(instrument).unwrap_or(&empty);
        let edits = edit_notes(notes, set, remove, |event| {
            json!(["playlist", "patterns", pattern, "parts", instrument, event])
        })?;
        if edits.is_empty() {
            return Ok(edits);
        }
        if notes.is_empty() {
            return Ok(vec![if p.parts.is_empty() {
                json!({"path":["playlist","patterns",pattern,"parts"],"value":{instrument:set}})
            } else {
                json!({"path":["playlist","patterns",pattern,"parts",instrument],"value":set})
            }]);
        }
        if set.is_empty() && edits.len() == notes.len() {
            return Ok(vec![p.remove_part(pattern, instrument)]);
        }
        Ok(edits)
    }
}
