use super::*;
use crate::arrange::rows;
use crate::score::Score;
use preview::Change;

/// Engine hit ID, onset, stop (including tail), release length.
pub(crate) type Span = (u64, u64, u64, u64);

impl SamplerNote {
    pub(crate) fn write_span(&self, row: &mut Value, end: u64) {
        let stop = self.frame.saturating_add(self.duration);
        row["span"][0] = self.frame.into();
        row["span"][1] = stop.min(end).into();
        if stop > end {
            row["sampler_stop"] = stop.into();
        } else if row.get("sampler_stop").is_some() {
            row.as_object_mut().unwrap().remove("sampler_stop");
        }
    }
}

impl Score {
    /// During playback the typed trigger is authoritative. Only consumers
    /// of an expanded JSON graph need to materialize its derived frame data.
    pub(crate) fn materialize_spans(&mut self) {
        if !self.pending_spans {
            return;
        }
        let rows = &mut self.raw["clips"];
        for hits in self.sampler_notes.values() {
            for (id, note) in hits {
                note.write_span(&mut rows[id], self.frames);
            }
        }
        self.pending_spans = false;
    }

    pub(crate) fn live_clip<'a>(&'a self, id: &str, row: &'a Value) -> std::borrow::Cow<'a, Value> {
        if self.pending_spans && generated(id) && row["sampler"] == true {
            if let Some(trigger) = row["track"]
                .as_str()
                .and_then(|track| self.sampler_notes.get(track))
                .and_then(|hits| hits.get(id))
            {
                let mut updated = row.clone();
                trigger.write_span(&mut updated, self.frames);
                return std::borrow::Cow::Owned(updated);
            }
        }
        std::borrow::Cow::Borrowed(row)
    }
}

/// A drag can move both audio and MIDI clips and change their Playlist rows.
/// A tempo change also carries the editor's new positions for audio clips.
pub fn moves(score: &Value, plan: &[Value]) -> bool {
    score["playlist"].is_object()
        && !plan.is_empty()
        && plan.iter().all(|e| {
            e["path"].as_array().is_some_and(|p| match p.as_slice() {
                [k] => k == "tempo",
                [k, id, field] => {
                    k == "clips"
                        && matches!(field.as_str(), Some("span" | "row"))
                        && id
                            .as_str()
                            .is_some_and(|id| !generated(id) && score["clips"][id].is_object())
                }
                [k, p, id, field] => {
                    k == "playlist"
                        && p == "placements"
                        && matches!(field.as_str(), Some("tick" | "row"))
                        && id
                            .as_str()
                            .is_some_and(|id| score["playlist"]["placements"][id].is_object())
                }
                _ => false,
            })
        })
}

/// Moving a placement shifts its primary and every rack part. Look at
/// declarations, not the currently audible hits: an automated swing can
/// bring a previously trimmed hit back inside the clip.
fn movable(raw: &Value, place: &Value) -> bool {
    let list = &raw["playlist"];
    let (Some(track), Some(pattern)) = (place["track"].as_str(), place["pattern"].as_str()) else {
        return false;
    };
    let sampler = |id: &str| {
        list["samplers"].get(id).is_some()
            && raw["instruments"].get(id).is_none()
            && !preview::automated_trigger(list, id)
    };
    sampler(track)
        && list["patterns"][pattern]["parts"]
            .as_object()
            .is_none_or(|parts| parts.keys().all(|id| sampler(id)))
}

/// Reschedule the same media only when a new clock or placement cannot
/// change its source, envelope, instrument settings or routing.
pub(crate) fn apply(
    score: &mut Score,
    plan: &[Value],
    audio: Option<&crate::audio::Audio>,
) -> Result<Option<Change>> {
    let raw = &score.raw;
    let tempo = plan.iter().any(|e| e["path"][0] == "tempo");
    let midi = plan.iter().any(|e| e["path"][3] == "tick");
    if rows(raw, "tracks")?.any(|(_, t)| t.get("cut_self").is_some() || t.get("cut_by").is_some())
        || score
            .sampler_notes
            .keys()
            .any(|id| score.rides.overrides("sampler_knobs", id).next().is_some())
        || (tempo || midi) && crate::mixer::has_pattern_outputs(raw)
        || tempo
            && (!score.automation.is_empty()
                || rows(raw, "instruments")?.any(|(_, v)| plays_notes(v))
                || rows(raw, "notes")?.next().is_some()
                || rows(raw, "effects")?.any(|(_, v)| v["op"] == "pact"))
    {
        return Ok(None);
    }
    let before = crate::workspace::admission::touched(raw, plan)?;
    let after = crate::project_edits(&before, plan)?;
    if !score.clock.separates_ticks()
        || tempo && !Clock::new(score.rate, u64::MAX, &after)?.separates_ticks()
    {
        return Ok(None);
    }
    let edits = crate::difference(&before, &after);
    let inverse = crate::difference(&after, &before);
    if edits.is_empty() {
        return Ok(None);
    }
    let mut moved = BTreeMap::new();
    for edit in &edits {
        let path = &edit["path"];
        if score.lanes.any_silent() {
            let pair = match (path[2].as_str(), path[3].as_str()) {
                (Some("row"), _) if path[0] == "clips" => {
                    let id = path[1].as_str().context("Expected a clip")?;
                    Some((&before["clips"][id], &after["clips"][id]))
                }
                (Some(id), Some("row")) => Some((
                    &before["playlist"]["placements"][id],
                    &after["playlist"]["placements"][id],
                )),
                _ => None,
            };
            if pair.is_some_and(|(old, new)| {
                old["mute"] != true
                    && score.lanes.silences_audio(old) != score.lanes.silences_audio(new)
            }) {
                return Ok(None);
            }
        }
        if path[0] == "playlist" {
            let id = path[2].as_str().context("Expected placement")?;
            let place = &after["playlist"]["placements"][id];
            let row = clip_row(place)?;
            ensure!(
                row.is_some() || place["track"].as_str().is_some_and(|s| !s.is_empty()),
                "Choose a Playlist row for clip {id}"
            );
            if path[3] == "tick" {
                if !tempo && !movable(raw, place) {
                    return Ok(None);
                }
                moved.insert(id, place["tick"].as_u64().context("Expected a tick")?);
            }
        }
    }
    crate::workspace::apply(&mut score.raw, &edits)?;
    match schedule(score, &after, &moved, tempo, audio) {
        Ok(spans) => Ok(Some(Change {
            edits,
            inverse,
            keys: Default::default(),
            spans,
        })),
        Err(error) => {
            crate::workspace::apply(&mut score.raw, &inverse)?;
            Err(error)
        }
    }
}

/// Stage all fallible checks before swapping a clock or moving a single trigger.
fn schedule(
    score: &mut Score,
    after: &Value,
    moved: &BTreeMap<&str, u64>,
    tempo: bool,
    audio: Option<&crate::audio::Audio>,
) -> Result<Vec<Span>> {
    let frames = score.frames;
    let capacity = if tempo || (!moved.is_empty() && moved.len() == score.placement_spans.len()) {
        score
            .sampler_notes
            .values()
            .map(BTreeMap::len)
            .sum::<usize>()
    } else {
        0
    };
    let mut spans = Vec::with_capacity(if audio.is_some() { capacity } else { 0 });
    let end = crate::length::retimed_end(
        &score.raw,
        score.rate,
        score.floor,
        &score.placement_spans,
        &score.authored_events,
    )?;
    let clock = Clock::new(score.rate, end, &score.raw)?;
    let mut find = audio.map(crate::audio::Audio::clip_lookup);
    let horizon = score.horizon();
    let rebuilt = !score.gated.is_empty() && audio.is_some_and(|a| !a.retains_gates());
    let mut stage = |id: &str, [start, visible]: [u64; 2], natural| -> Result<()> {
        if let Some(lookup) = find.as_mut() {
            if (rebuilt || score.muted_clips.contains(id))
                && audio.is_some_and(|a| !a.active_clip(id))
            {
                return Ok(());
            }
            let hit = lookup(id).with_context(|| format!("unknown clip {id}"))?;
            let stop = crate::audio::Audio::clip_stop(end, horizon, visible, natural);
            spans.push((hit, start, stop, stop - visible));
        }
        Ok(())
    };
    for id in &score.authored_events.clips {
        if tempo || after["clips"].get(id).is_some() {
            let row = &score.raw["clips"][id];
            let span = clock.span(&score.raw, &row["span"])?;
            score.clip_at_checked(id, row, span)?;
            stage(id, span, span[1])?;
        }
    }
    let mut updates = Vec::with_capacity(capacity);
    if tempo || !moved.is_empty() || frames != end {
        let only = if !tempo && frames == end && moved.len() == 1 {
            Some(format!("{PREFIX}{}/", moved.first_key_value().unwrap().0))
        } else {
            None
        };
        let prefix = only.as_deref().unwrap_or(PREFIX);
        for notes in score.sampler_notes.values_mut() {
            let mut last = None;
            for (id, note) in notes
                .range_mut(prefix.to_owned()..)
                .take_while(|(id, _)| id.starts_with(prefix))
            {
                let place = id[PREFIX.len()..]
                    .split_once('/')
                    .context("Expected a placement")?
                    .0;
                let tick = match last {
                    Some((prev, start)) if prev == place => start,
                    _ => {
                        let tick = if tempo {
                            Some(
                                score.raw["playlist"]["placements"][place]["tick"]
                                    .as_u64()
                                    .context("Expected a tick")?,
                            )
                        } else {
                            moved.get(place).copied()
                        };
                        last = Some((place, tick));
                        tick
                    }
                };
                let start = match tick {
                    Some(tick) => clock.tick_frame(
                        tick.checked_add(note.tick)
                            .context("Clip position overflow")?,
                    )?,
                    None => note.frame,
                };
                let stop = start.saturating_add(note.duration);
                if start == note.frame && stop.min(frames) == stop.min(end) {
                    continue;
                }
                ensure!(start < end, "Event outside the song in clip {place}");
                stage(id, [start, stop.min(end)], stop)?;
                updates.push((note, start));
            }
        }
    }
    let changed = !updates.is_empty();
    for (note, start) in updates {
        note.frame = start;
    }
    score.pending_spans |= changed;
    score.frames = end;
    score.clock = clock;
    if audio.is_none() {
        score.materialize_spans();
    }
    Ok(spans)
}
