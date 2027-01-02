use super::*;
use crate::score::{unchanged_timing, Keys, Score};

pub(crate) fn lane_edits(edits: &[Value]) -> bool {
    !edits.is_empty()
        && edits.iter().all(|edit| {
            edit["path"].as_array().is_some_and(|path| {
                path.first().is_some_and(|k| k == "playlist")
                    && path.get(1).is_some_and(|k| k == "rows")
                    && match &path[2..] {
                        [] => true,
                        [id] => id.is_string(),
                        [id, field] => {
                            id.is_string()
                                && matches!(
                                    field.as_str(),
                                    Some("name" | "color" | "mute" | "solo")
                                )
                        }
                        _ => false,
                    }
            })
        })
}

/// Lane defaults depend on the source and automation order, never on notes.
pub(crate) fn lane_state(score: &Value, after: &Value) -> Result<Lanes> {
    let mut list = if lanes_switched(after) {
        Playlist::read_fields(score, &["order", "automation", "curves"])?
    } else {
        Playlist::default()
    };
    if let Some(rows) = after["playlist"].get("rows") {
        list.rows = BTreeMap::deserialize(rows)?;
    }
    list.validate_lanes(after)?;
    list.lanes(score)
}

/// A light can switch existing sampler hits in and out only if it leaves
/// their sound, routing, cuts and clock alone. Bound even the all-on case
/// by counting events in each part without reading the events themselves.
pub(crate) fn can_fast_lane(score: &Value) -> bool {
    let list = &score["playlist"];
    if ["automation", "curves"]
        .iter()
        .any(|k| list[*k].as_object().is_some_and(|m| !m.is_empty()))
        || crate::mixer::has_pattern_outputs(score)
        || score["tracks"].as_object().is_some_and(|tracks| {
            tracks
                .values()
                .any(|t| t.get("cut_self").is_some() || t.get("cut_by").is_some())
        })
    {
        return false;
    }
    let sampler = |track: &str| {
        list["samplers"].get(track).is_some() && score["instruments"].get(track).is_none()
    };
    let mut left = LIMIT;
    for (_, placement) in list["placements"].as_object().into_iter().flatten() {
        if placement["mute"] == true {
            continue;
        }
        let Some(id) = placement["pattern"].as_str() else {
            return false;
        };
        let pattern = &list["patterns"][id];
        let mut count = pattern["events"].as_object().map_or(0, |m| m.len());
        if count != 0 && !placement["track"].as_str().is_some_and(sampler) {
            return false;
        }
        for (part, notes) in pattern["parts"].as_object().into_iter().flatten() {
            if !sampler(part) {
                return false;
            }
            count += notes.as_object().map_or(0, |m| m.len());
        }
        let Some(rest) = left.checked_sub(count) else {
            return false;
        };
        left = rest;
    }
    true
}

pub(crate) fn initial_gates(score: &Value) -> Result<BTreeSet<String>> {
    if !lanes_switched(score) || !can_fast_lane(score) {
        return Ok(BTreeSet::new());
    }
    let lanes = lane_state(score, score)?;
    Ok(score["playlist"]["placements"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, place)| place["mute"] != true && lanes.silences_audio(place))
        .map(|(id, _)| id.clone())
        .collect())
}

pub(crate) struct Change {
    pub edits: Vec<Value>,
    pub inverse: Vec<Value>,
    pub keys: Keys,
    pub spans: Vec<timing::Span>,
}

impl Score {
    pub(crate) fn gated_clip(&self, id: &str) -> bool {
        !self.gated.is_empty()
            && id
                .strip_prefix(PREFIX)
                .and_then(|key| key.split_once('/'))
                .is_some_and(|(placement, _)| self.gated.contains(placement))
    }
}

/// Keep prepared media when a lane is muted. If an earlier graph omitted
/// those triggers, go through ordinary expansion and admission on unmute.
pub(crate) fn switch(
    score: &mut Score,
    plan: &[Value],
    audio: Option<&mut crate::audio::Audio>,
    version: u64,
) -> Result<Option<Change>> {
    if !score.raw["playlist"].is_object() {
        return Ok(None);
    }
    let before = crate::workspace::admission::touched(&score.raw, plan)?;
    let mut after = before.clone();
    crate::workspace::apply(&mut after, plan)?;
    let edits = crate::difference(&before, &after);
    if edits.is_empty() {
        return Ok(None);
    }
    let inverse = crate::difference(&after, &before);
    if picker_edits(plan) {
        if check_picker(&score.raw, &after).is_err() {
            return Ok(None);
        }
    } else {
        let lanes = lane_state(&score.raw, &after)?;
        if lanes != score.lanes {
            if !can_fast_lane(&score.raw) {
                return Ok(None);
            }
            let mut gated = BTreeSet::new();
            for (id, place) in score.raw["playlist"]["placements"]
                .as_object()
                .into_iter()
                .flatten()
            {
                if place["mute"] == true {
                    continue;
                }
                let retained = !score.lanes.silences_audio(place) || score.gated.contains(id);
                if lanes.silences_audio(place) {
                    if retained {
                        gated.insert(id.clone());
                    }
                } else if !retained {
                    return Ok(None);
                }
            }
            let muted: BTreeSet<_> = score
                .authored_events
                .clips
                .iter()
                .filter(|id| {
                    let row = &score.raw["clips"][*id];
                    row["mute"] == true || lanes.silences_audio(row)
                })
                .cloned()
                .collect();
            if gated != score.gated || muted != score.muted_clips {
                if let Some(audio) = audio {
                    if !audio.gates(score, version, &gated, &muted)? {
                        return Ok(None);
                    }
                } else if gated != score.gated {
                    return Ok(None);
                }
                score.gated = gated;
                score.muted_clips = muted;
            }
            score.lanes = lanes;
        }
    }
    crate::workspace::apply(&mut score.raw, &edits)?;
    Ok(Some(Change {
        edits,
        inverse,
        keys: Keys::new(),
        spans: Vec::new(),
    }))
}

struct Occurrence {
    id: String,
    row: Value,
    sampler: Option<(String, SamplerNote)>,
}

pub(crate) fn same_window(
    score: &Value,
    after: &Value,
    edits: &[Value],
    rate: u32,
    frames: u64,
) -> bool {
    Clock::new(rate, frames, score)
        .and_then(|clock| {
            reschedule(
                score,
                after,
                edits,
                &clock,
                frames,
                &lane_state(score, score)?,
            )
        })
        .is_ok_and(|hits| hits.is_some())
}

fn group<'a>(pattern: &'a Value, part: Option<&str>) -> &'a Value {
    match part {
        None => &pattern["events"],
        Some(id) => &pattern["parts"][id],
    }
}

/// The mixer applies gain, pan and sends after a hit. Only automation
/// sampled when placing a hit can change the generated row. Check both
/// lane formats as the journal has no resolved playback automation.
pub(super) fn automated_trigger(list: &Value, instrument: &str) -> bool {
    let affects = |key: &str| {
        key.starts_with("sampler/") || key == crate::parameter::Performance::Swing.key()
    };
    list["automation"][instrument]
        .as_object()
        .is_some_and(|lanes| lanes.keys().any(|key| affects(key)))
        || list["automation"]["backing"].get("tempo").is_some()
        || list["curves"].as_object().is_some_and(|curves| {
            curves.values().any(|curve| {
                curve["targets"].as_object().is_some_and(|targets| {
                    targets.keys().any(|key| {
                        key == "backing/tempo"
                            || key.split_once('/').is_some_and(|(owner, parameter)| {
                                owner == instrument && affects(parameter)
                            })
                    })
                })
            })
        })
}

/// A note can change timing inside an existing clip window without
/// disturbing any other hit. Keep the same validation for saving and hearing it.
fn reschedule(
    score: &Value,
    after: &Value,
    edits: &[Value],
    clock: &Clock,
    frames: u64,
    lanes: &Lanes,
) -> Result<Option<Vec<Occurrence>>> {
    let Some(key @ (pattern, part, event)) = edits.first().and_then(crate::score::note_key) else {
        return Ok(None);
    };
    let list = &score["playlist"];
    if !edits.iter().all(|e| crate::score::note_key(e) == Some(key))
        || object(&score["tracks"])?
            .values()
            .any(|t| t.get("cut_self").is_some() || t.get("cut_by").is_some())
    {
        return Ok(None);
    }
    let p = &list["patterns"][pattern];
    let original = object(group(p, part))?;
    let note: Option<Note> = group(&after["playlist"]["patterns"][pattern], part)
        .get(event)
        .cloned()
        .map(serde_json::from_value)
        .transpose()?;
    ensure!(
        note.as_ref().is_none_or(Note::valid),
        "Invalid note {event}"
    );
    let inserted = !original.contains_key(event);
    let empty = original.len() == 1 && note.is_none();
    if (part.is_some() && empty)
        || ((original.is_empty() || empty) && crate::mixer::has_pattern_outputs(score))
    {
        return Ok(None);
    }
    let bar = Meter::read(score)?.bar();
    let end = |n: &Value| {
        n["tick"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(n["duration"].as_u64().unwrap_or_default())
    };
    let old_end = original.get(event).map_or(0, end);
    let new_end = note.as_ref().map_or(0, |n| n.tick + n.duration);
    let length = if old_end <= bar && new_end.saturating_add(STEP) <= bar {
        bar
    } else {
        let mut other = 0;
        let groups = std::iter::once((None, &p["events"])).chain(
            p["parts"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(id, v)| (Some(id.as_str()), v)),
        );
        for (name, notes) in groups {
            for (id, n) in object(notes)? {
                if name != part || id != event {
                    other = other.max(end(n));
                }
            }
        }
        let length = Pattern::round_length(other.max(old_end), bar);
        if Pattern::round_length(other.max(new_end), bar) != length {
            return Ok(None);
        }
        length
    };
    let mut hits = Vec::new();
    let mut assigned = p["track"].as_str().is_some_and(|s| !s.is_empty());
    let mut budget = LIMIT;
    for (key, raw) in list["placements"].as_object().into_iter().flatten() {
        let linked = raw["pattern"] == pattern;
        if inserted && raw["mute"] != true {
            let source = &list["patterns"][raw["pattern"].as_str().context("pattern")?];
            let total = std::iter::once(&source["events"])
                .chain(
                    source["parts"]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.values()),
                )
                .filter_map(Value::as_object)
                .map(|m| m.len())
                .sum::<usize>();
            let Some(left) = budget.checked_sub(total + usize::from(linked)) else {
                return Ok(None);
            };
            budget = left;
        }
        if !linked {
            continue;
        }
        let place: Placement = serde_json::from_value(raw.clone())?;
        if place.track.is_empty() {
            return Ok(None);
        }
        assigned = true;
        if place.mute || lanes.silences_audio(raw) {
            continue;
        }
        let instrument = part.unwrap_or(&place.track);
        if automated_trigger(list, instrument)
            || list["samplers"].get(instrument).is_some()
                && score["instruments"].get(instrument).is_some()
        {
            return Ok(None);
        }
        let id = part_id(key, part, event);
        let mut hit = Occurrence {
            id,
            row: Value::Null,
            sampler: None,
        };
        let window = place
            .length
            .unwrap_or_else(|| length.saturating_sub(place.offset).max(1));
        if let Some(n) = note.as_ref().filter(|n| !n.mute) {
            let mix = score["tracks"][instrument]["swing_mix"]
                .as_f64()
                .unwrap_or(1.);
            let swung = swing_tick(n.tick, list["swing"].as_f64().unwrap_or_default(), mix);
            if let Some([a, b]) = place.note_window(window, swung, n.duration) {
                let at = |tick| {
                    clock.tick_frame(
                        place
                            .tick
                            .checked_add(tick)
                            .context("clip position overflow")?,
                    )
                };
                let tick = a;
                let a = at(tick)?;
                ensure!(a < frames, "Event outside the song");
                if let Some(spec) = list["samplers"].get(instrument) {
                    let s: Sampler = serde_json::from_value(spec.clone())?;
                    if let Some((row, trigger)) = n.sampler_row(
                        instrument,
                        &s,
                        &s,
                        Onset { tick, frame: a },
                        frames,
                        clock.rate(),
                    ) {
                        hit.row = row;
                        hit.sampler = Some((instrument.to_owned(), trigger));
                    }
                } else if plays_notes(&score["instruments"][instrument]) {
                    let b = at(b)?.min(frames);
                    if a < b {
                        hit.row = n.voice_row(instrument, [a, b]);
                    }
                }
            }
        }
        hits.push(hit);
    }
    Ok(assigned.then_some(hits))
}

/// Stable note edits keep all placement windows, swung start times, clip
/// routing and automation intact. Prepare every linked hit before swapping
/// any of them. Cuts and automated sampler settings use ordinary expansion.
pub(crate) fn apply(score: &mut Score, edits: &[Value]) -> Result<Option<Change>> {
    let Some(before) = crate::workspace::admission::note_rows(&score.raw, edits) else {
        return Ok(None);
    };
    let after = crate::project_edits(&before, edits)?;
    let hits = if let Some(ids) = unchanged_timing(&score.raw, &after, edits) {
        unchanged_hits(score, &after, ids)?
    } else {
        if score
            .gated
            .iter()
            .any(|id| score.raw["playlist"]["placements"][id]["pattern"] == edits[0]["path"][2])
        {
            return Ok(None);
        }
        reschedule(
            &score.raw,
            &after,
            edits,
            &score.clock,
            score.frames,
            &score.lanes,
        )?
    };
    let Some(hits) = hits else {
        return Ok(None);
    };
    let edits = crate::difference(&before, &after);
    let inverse = crate::difference(&after, &before);
    crate::workspace::apply(&mut score.raw, &edits)?;
    let keys = update(score, hits);
    Ok(Some(Change {
        edits,
        inverse,
        keys,
        spans: Vec::new(),
    }))
}

fn unchanged_hits(
    score: &Score,
    after: &Value,
    ids: crate::score::EditedNotes<'_>,
) -> Result<Option<Vec<Occurrence>>> {
    let mut hits = vec![];
    let list = &score.raw["playlist"];
    for (pattern, part, event) in ids {
        let p = &after["playlist"]["patterns"][pattern];
        let row = match part {
            Some(id) => &p["parts"][id][event],
            None => &p["events"][event],
        };
        let note: Note = serde_json::from_value(row.clone())?;
        ensure!(note.valid(), "Invalid note {event}");
        if note.mute {
            continue;
        }
        for (key, place) in list["placements"].as_object().into_iter().flatten() {
            if place["pattern"] != pattern {
                continue;
            }
            let id = part_id(key, part, event);
            if let Some(v) = score.raw["clips"].get(&id) {
                let instrument = v["track"].as_str().context("instrument")?;
                if score
                    .automation
                    .get(instrument)
                    .is_some_and(|lanes| lanes.keys().any(|key| key.starts_with("sampler/")))
                {
                    return Ok(None);
                }
                let base: Sampler = serde_json::from_value(list["samplers"][instrument].clone())?;
                let frame = score.sampler_notes[instrument][&id].frame;
                let tick = score.sampler_notes[instrument][&id].tick;
                let Some((row, hit)) = note.sampler_row(
                    instrument,
                    &base,
                    &base,
                    Onset { tick, frame },
                    score.frames,
                    score.rate,
                ) else {
                    return Ok(None);
                };
                hits.push(Occurrence {
                    id,
                    row,
                    sampler: Some((instrument.to_owned(), hit)),
                });
            } else if let Some(v) = score.raw["notes"].get(&id) {
                let instrument = v["instrument"].as_str().context("instrument")?;
                let span = serde_json::from_value(v["span"].clone())?;
                hits.push(Occurrence {
                    id,
                    row: note.voice_row(instrument, span),
                    sampler: None,
                });
            }
        }
    }
    Ok(Some(hits))
}

fn update(score: &mut Score, hits: Vec<Occurrence>) -> Keys {
    let mut keys = Keys::new();
    for hit in hits {
        if hit.row.is_null() {
            for (kind, absent) in ["notes", "clips"].into_iter().zip(score.omitted_maps) {
                let Some(rows) = score.raw.get_mut(kind).and_then(Value::as_object_mut) else {
                    continue;
                };
                let Some(row) = rows.remove(&hit.id) else {
                    continue;
                };
                if absent && rows.is_empty() {
                    score.raw.as_object_mut().unwrap().remove(kind);
                }
                if let Some(track) = row["track"].as_str() {
                    if let Some(notes) = score.sampler_notes.get_mut(track) {
                        notes.remove(&hit.id);
                        if notes.is_empty() {
                            score.sampler_notes.remove(track);
                        }
                    }
                }
                keys.insert((kind.to_owned(), hit.id));
                break;
            }
            continue;
        }
        let kind = if let Some((instrument, note)) = hit.sampler {
            score
                .sampler_notes
                .entry(instrument)
                .or_default()
                .insert(hit.id.clone(), note);
            "clips"
        } else {
            "notes"
        };
        if (score.pending_spans && kind == "clips") || score.raw[kind][&hit.id] != hit.row {
            score.raw[kind][&hit.id] = hit.row;
            keys.insert((kind.to_owned(), hit.id));
        }
    }
    keys
}
