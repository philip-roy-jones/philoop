use super::*;
use music::automation::{ClipEdit, Lane};
use music::playlist::{
    self, EqChange, Instrument, NewTrack, Note, Playlist, RowChange, Sampler, TrackChange,
};
use std::collections::BTreeMap;

pub(crate) const SLOTS: usize = playlist::FX_SLOTS;
pub(crate) const EFFECTS: [&str; 2] = ["gain", "lowpass"];

pub(crate) fn key(name: &str, fallback: &str, taken: impl Fn(&str) -> bool) -> String {
    playlist::slug_id(name, fallback, taken)
}

/// Lower one editor action into score paths while the original time units,
/// routing order and stable IDs are still available.
pub struct ArrangementEdit {
    pub edits: Vec<Value>,
    pub playable: bool,
    /// The ID of what the action made: a track, bus, clip, its notes or an
    /// effect or an automation curve.
    pub id: Option<String>,
}

fn custom_voice(score: &Value) -> bool {
    score["instruments"]
        .as_object()
        .is_some_and(|voices| voices.values().any(|v| v["op"] == "processor"))
}

fn opt<T: serde::de::DeserializeOwned>(cmd: &Value, key: &str) -> Result<Option<T>> {
    cmd.get(key)
        .filter(|v| !v.is_null())
        .map(|v| serde_json::from_value(v.clone()).with_context(|| format!("Invalid {key}")))
        .transpose()
}

fn opt_nullable<T: serde::de::DeserializeOwned>(
    cmd: &Value,
    key: &str,
) -> Result<Option<Option<T>>> {
    let Some(v) = cmd.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(Some(None));
    }
    Ok(Some(Some(
        serde_json::from_value(v.clone()).with_context(|| format!("Invalid {key}"))?,
    )))
}

fn wav_peak(path: &Path) -> Result<f64> {
    let mut wave = philoop_engine::Wave::open(path)?;
    let mut peak = 0.0f64;
    for i in (0..wave.frames).step_by(65536) {
        for &s in &wave.read(i, (i + 65536).min(wave.frames))? {
            let a = f64::from(s).abs();
            if a > peak {
                peak = a;
            }
        }
    }
    Ok(if peak > 1e-6 {
        (1.0 / peak).min(1000.0)
    } else {
        1.0
    })
}

fn sampler_peak(root: &Path, score: &Value, sampler: &Sampler) -> Result<f64> {
    let Some(take) = &sampler.take else {
        return Ok(1.);
    };
    let rel = score["takes"][take].as_str().context("Missing sample")?;
    let path = root.join(rel).canonicalize()?;
    ensure!(path.starts_with(root), "Sample escapes workspace");
    wav_peak(&path)
}

fn link_automation(
    score: &Value,
    list: &Playlist,
    cmd: &Value,
    files: Option<(&Path, &Value)>,
) -> Result<ArrangementEdit> {
    let track = playlist::master_key(track_arg(cmd, "track")?);
    let parameter = field(cmd, "parameter")?;
    let control = if opt::<bool>(cmd, "remove")?.unwrap_or(false) {
        None
    } else if let Some(control) = music::parameter::resolve(score, track, parameter)? {
        Some(control)
    } else {
        let (kind, id, key) = music::automation::device_target(track, parameter)
            .context("Choose a plug-in parameter")?;
        let spec = &score[kind][id];
        let (root, view) = files.context("Select a PACT parameter")?;
        let manifest = pact::pinned_manifest(root, view, spec)?;
        Some(music::parameter::pact::resolve(&manifest, spec, key)?.bind(parameter.into()))
    };
    let edits =
        list.link_curve_edits(score, field(cmd, "id")?, track, parameter, control.as_ref())?;
    Ok(ArrangementEdit::edit(edits, false))
}

pub(crate) fn track_arg<'a>(cmd: &'a Value, key: &str) -> Result<&'a str> {
    match cmd.get(key) {
        None | Some(Value::Null) => bail!("Missing {key}"),
        Some(v) => v
            .as_str()
            .filter(|s| !s.is_empty())
            .with_context(|| format!("Name the {key} by its track ID, like \"kick\"")),
    }
}

pub(crate) fn instrument_arg(cmd: &Value) -> Result<Option<&str>> {
    cmd.get("instrument")
        .map(|_| track_arg(cmd, "instrument"))
        .transpose()
}

/// A lane copied from an older song may say bypass:false. Nothing can turn one off.
fn automation_lane(value: &Value) -> Result<Lane> {
    ensure!(
        value.get("bypass").is_none_or(|v| v == false),
        "Automation is always on. Mute its clips instead of using bypass"
    );
    Ok(serde_json::from_value(value.clone())?)
}

/// Master's automation is saved under its score ID.
fn automation_row(row: &str) -> String {
    match row.strip_prefix("master/") {
        Some(parameter) => format!("backing/{parameter}"),
        None => row.to_owned(),
    }
}

/// A picker card by its ID in `song.pages.picker`.
fn card_arg(cmd: &Value, key: &str) -> Result<Option<String>> {
    let card = opt::<String>(cmd, key)?;
    Ok(card.map(|card| match card.strip_prefix("automation:") {
        Some(row) => format!("automation:{}", automation_row(row)),
        None => card,
    }))
}

/// A fixed FX slot, 1 to 25 in a request and 0-based in the score.
fn slot(cmd: &Value, key: &str) -> Result<usize> {
    cmd[key]
        .as_u64()
        .filter(|&n| (1..=SLOTS as u64).contains(&n))
        .map(|n| n as usize - 1)
        .with_context(|| format!("Choose a slot from 1 to {SLOTS}"))
}

fn chain(score: &Value, track: &str) -> Result<Vec<String>> {
    Ok(score["tracks"][playlist::master_key(track)]
        .get("effects")
        .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
        .transpose()?
        .unwrap_or_default())
}

pub(crate) fn effect(kind: &str, stereo: bool) -> Result<Value> {
    let sides: &[(&str, u64)] = if stereo {
        &[("left", 0), ("right", 1)]
    } else {
        &[("left", 0)]
    };
    let mut nodes = json!({});
    let mut outputs = vec![];
    let control = match kind {
        "gain" => ("Gain", 1.0),
        "lowpass" => ("Brightness", 3600.0),
        _ => bail!("Choose an effect: {}", EFFECTS.join(" or ")),
    };
    nodes[control.0] = json!({"op":"control","value":control.1});
    for (side, channel) in sides {
        let out = format!("{kind}_{side}");
        nodes[*side] = json!({"op":"input","channel":channel});
        nodes[&out] = match kind {
            "gain" => json!({"op":"mul","a":side,"b":control.0}),
            _ => json!({"op":"lowpass","input":side,"hz":control.0}),
        };
        outputs.push(out);
    }
    Ok(json!({"op":"patch","graph":{"nodes":nodes,"outputs":outputs}}))
}

fn sampler_edit(
    score: &Value,
    list: &Playlist,
    cmd: &Value,
    root: Option<&Path>,
) -> Result<ArrangementEdit> {
    let track = track_arg(cmd, "track")?;
    let old = list.samplers.get(track).context("Choose a Sampler track")?;
    let mut next = old.clone();
    if let Some(start) = opt::<u64>(cmd, "start")? {
        next.start = start;
    }
    if let Some(length) = opt_nullable::<u64>(cmd, "length")? {
        next.length = length;
    }
    if let Some(cents) = opt::<i32>(cmd, "pitch_cents")? {
        ensure!(
            (-4800..=4800).contains(&cents),
            "Pitch offset must be between -4800 and 4800 cents"
        );
        next.pitch_cents = cents;
    }
    if let Some(range) = opt::<u8>(cmd, "pitch_range")? {
        ensure!(
            (1..=48).contains(&range),
            "Pitch range must be between 1 and 48 semitones"
        );
        next.pitch_range = range;
    }
    if let Some(reverse) = opt::<bool>(cmd, "reverse")? {
        next.reverse = reverse;
    }
    if let Some(swap) = opt::<bool>(cmd, "swap_stereo")? {
        next.swap_stereo = swap;
    }
    if let Some(inv) = opt::<bool>(cmd, "invert_phase")? {
        next.invert_phase = inv;
    }
    if let Some(norm) = opt::<bool>(cmd, "normalize")? {
        next.normalize = norm;
        if norm {
            next.normalize_gain = sampler_peak(
                root.context("Normalization needs the sample file")?,
                score,
                &next,
            )?;
        }
    }
    Ok(ArrangementEdit::edit(
        list.sampler_edits(track, &next)?,
        false,
    ))
}

fn stereo_at(score: &Value, list: &Playlist, track: &str, slot: Option<usize>) -> bool {
    if !score["tracks"][track].is_object() {
        return true;
    }
    let slots = playlist::resolve_slots(score, &list.bypassed, &list.fx, track);
    let target = slot.unwrap_or_else(|| {
        slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(playlist::FX_SLOTS)
    });
    let fx_width = |n: &Value| match n["op"].as_str() {
        Some("patch") => n["graph"]["outputs"].as_array().map_or(0, Vec::len),
        Some("native") => n["capabilities"]["channels"].as_u64().unwrap_or(0) as usize,
        Some("pact") => 2,
        _ => 0,
    };
    if let Some(prev) = slots[..target.min(playlist::FX_SLOTS)]
        .iter()
        .flatten()
        .filter(|(_, enabled, _)| *enabled)
        .map(|(id, _, _)| &score["effects"][id])
        .rfind(|fx| fx["op"] != "mix")
    {
        return fx_width(prev) != 1;
    }

    true
}

fn effect_target<'a>(score: &Value, cmd: &'a Value) -> Result<(&'a str, Option<usize>)> {
    let track = playlist::master_key(track_arg(cmd, "track")?);
    ensure!(
        track == "backing" || playlist::track_row(score, track).is_ok(),
        "Unknown track {track}"
    );
    let position = if cmd["op"] == "replace_effect" {
        Some(slot(cmd, "slot")?)
    } else {
        opt::<usize>(cmd, "slot")?
            .map(|s| {
                ensure!((1..=SLOTS).contains(&s), "Choose a slot from 1 to {SLOTS}");
                Ok(s - 1)
            })
            .transpose()?
    };
    Ok((track, position))
}

fn plan_effect(
    score: &Value,
    list: &Playlist,
    cmd: &Value,
    target: (&str, Option<usize>),
    kind: &str,
    spec: Value,
) -> Result<ArrangementEdit> {
    let (track, slot) = target;
    let id = key(kind, "effect", |k| {
        score["effects"].get(k).is_some() || list.fx.contains_key(k)
    });
    let edits = if cmd["op"] == "replace_effect" {
        list.replace_effect_edits(score, track, slot.context("Missing slot")?, &id, spec)?
    } else {
        list.place_effect_edits(score, track, &id, spec, slot)?.1
    };
    Ok(ArrangementEdit::made((id, edits), custom_voice(score)))
}

fn plan_track(
    score: &Value,
    list: &Playlist,
    cmd: &Value,
    default: &str,
    track: NewTrack,
) -> Result<(String, Vec<Value>)> {
    list.add_track_edits(
        score,
        opt::<String>(cmd, "id")?.as_deref(),
        opt::<String>(cmd, "name")?.as_deref().unwrap_or(default),
        track,
        opt(cmd, "at")?,
        opt::<String>(cmd, "output")?.as_deref(),
    )
}

impl ArrangementEdit {
    /// Some operations can also import files. Only their score-only variants
    /// are available before a save has finished.
    pub fn can_preview(command: &Value) -> bool {
        match command["op"].as_str() {
            Some("add_track") => match command["kind"].as_str() {
                Some("bus" | "audio") => {
                    INSTRUMENT_FIELDS.iter().all(|k| command.get(*k).is_none())
                }
                Some("instrument") => {
                    command["file"].is_null()
                        && command["pact_file"].is_null()
                        && command.get("pact_presets").is_none()
                }
                _ => false,
            },
            Some("sampler") => command["normalize"] != true,
            Some("add_effect" | "replace_effect") => {
                command["pact_file"].is_null()
                    && command.get("pact_presets").is_none()
                    && command["kind"]
                        .as_str()
                        .is_some_and(|k| EFFECTS.contains(&k))
            }
            Some("link_automation") => command["parameter"].as_str().is_some_and(|key| {
                key != "sampler/normalize"
                    && music::automation::device_target(
                        command["track"].as_str().unwrap_or_default(),
                        key,
                    )
                    .is_none()
            }),
            Some(op) => PLANNED.contains(&op),
            None => false,
        }
    }

    /// Check that a derived operation (such as copying the notes of a clip)
    /// still describes the result the editor intended. Notes and raw edits
    /// carry complete old values, so only their individual changes apply. A
    /// moved card keeps the place it was given among any newer ones.
    pub(super) fn check_rebased(current: &Value, command: &Value, merged: &[Value]) -> Result<()> {
        let op = field(command, "op")?;
        if !Self::can_preview(command)
            || matches!(op, "notes" | "arrange" | "move_card")
            || (op == "automation" && command["parameter"] == "sampler/normalize")
        {
            return Ok(());
        }
        let score = &current["score"];
        let rate = current["rate"].as_u64().context("Missing sample rate")?;
        let clock = music::Clock::new(rate.try_into()?, u64::MAX, score)?;
        let checked = Self::plan(score, &clock, command)
            .with_context(|| format!("Edit conflict. Review the source of {op}."))?;
        ensure!(
            music::project_edits(score, &checked.edits)? == music::project_edits(score, merged)?,
            "Edit conflict. The inputs to {op} changed. Review the current song before trying again."
        );
        Ok(())
    }

    fn edit(edits: Vec<Value>, playable: bool) -> Self {
        Self {
            edits,
            playable,
            id: None,
        }
    }

    fn made((id, edits): (String, Vec<Value>), playable: bool) -> Self {
        Self {
            edits,
            playable,
            id: Some(id),
        }
    }

    pub fn plan(score: &Value, clock: &music::Clock, cmd: &Value) -> Result<Self> {
        Self::plan_with_playlist(score, clock, cmd, None)
    }

    /// An open editor already has the parsed Playlist for this score.
    pub fn plan_with_playlist(
        score: &Value,
        clock: &music::Clock,
        cmd: &Value,
        playlist: Option<&Playlist>,
    ) -> Result<Self> {
        let parsed;
        let playlist = if playlist.is_none()
            && (matches!(
                cmd["op"].as_str(),
                Some("track" | "move_clip" | "notes" | "lane" | "move_card")
            ) || cmd["op"] == "solo" && cmd.get("rows").is_some())
        {
            parsed = Playlist::read(score)?;
            Some(&parsed)
        } else {
            playlist
        };
        Self::plan_verified(score, clock, cmd, playlist)
    }

    /// The desktop journal already admitted this revision. Local changes can
    /// read just the fields they need without decoding unrelated patterns.
    pub(super) fn plan_verified(
        score: &Value,
        clock: &music::Clock,
        cmd: &Value,
        playlist: Option<&Playlist>,
    ) -> Result<Self> {
        use std::borrow::Cow;
        let list = || match playlist {
            Some(list) => Ok(Cow::Borrowed(list)),
            None => Playlist::read(score).map(Cow::Owned),
        };
        let headers = |fields: &[&str]| match playlist {
            Some(list) => Ok(Cow::Borrowed(list)),
            None => Playlist::read_fields(score, fields).map(Cow::Owned),
        };
        let bar = || -> Result<u64> { Ok(music::Meter::read(score)?.bar()) };
        let id = opt::<String>(cmd, "id")?;
        let id = id.as_deref();
        let name = opt::<String>(cmd, "name")?;
        let name = name.as_deref();
        let sound = custom_voice(score);
        match field(cmd, "op")? {
            "edit_patch" => {
                let id = field(cmd, "id")?;
                ensure!(
                    score["effects"][id]["op"] == "patch",
                    "Select a patch effect first"
                );
                Ok(Self::edit(
                    vec![json!({"path":["effects",id,"graph"],"value":cmd["graph"]})],
                    true,
                ))
            }
            "route_effect" => {
                let list = list()?;
                let track = playlist::master_key(track_arg(cmd, "track")?);
                ensure!(
                    track == "backing" || playlist::track_row(score, track).is_ok(),
                    "Unknown track {track}"
                );
                if cmd.get("slot").is_some() {
                    let edits = list.toggle_effect_slot_edits(
                        score,
                        track,
                        slot(cmd, "slot")?,
                        opt::<bool>(cmd, "connected")?,
                    )?;
                    return Ok(Self::edit(edits, true));
                }
                let effect = field(cmd, "effect")?;
                ensure!(
                    score["effects"].get(effect).is_some(),
                    "Unknown effect {effect}"
                );
                let connected = cmd["connected"].as_bool().context("Specify connected")?;
                let mut edits = vec![];
                if track == "backing" && connected && !score["tracks"]["backing"].is_object() {
                    edits.push(json!({"path":["tracks","backing"],"value":{}}));
                }
                edits.extend(list.route_effect(track, &chain(score, track)?, effect, connected)?);
                if connected
                    && !list
                        .bypassed
                        .get(effect)
                        .is_some_and(|(owner, _)| owner == track)
                {
                    let slots = playlist::resolve_slots(score, &list.bypassed, &list.fx, track);
                    let free = slots
                        .iter()
                        .position(Option::is_none)
                        .context("All FX slots on this track are full")?;
                    let mix = list.fx.get(effect).map_or(1.0, |m| m.mix);
                    let mut fx = list.fx.clone();
                    fx.insert(
                        effect.to_owned(),
                        playlist::FxMeta {
                            slot: free as u8,
                            mix,
                        },
                    );
                    if fx != list.fx {
                        edits.push(json!({"path":["playlist","fx"],"value":fx}));
                    }
                }
                Ok(Self::edit(edits, true))
            }
            "arrange" => {
                let mut changes = cmd["edits"]
                    .as_array()
                    .context("Expected score edits")?
                    .clone();
                ensure!(!changes.is_empty(), "Nothing to change");
                for edit in &mut changes {
                    if let Some(frames) = edit.get("frames") {
                        let p = &edit["path"];
                        ensure!(
                            edit.as_object().is_some_and(|o| o.len() == 2)
                                && p.as_array().is_some_and(|p| p.len() == 3)
                                && p[0] == "clips"
                                && p[2] == "span",
                            "Use frames only for an existing clip span, without value"
                        );
                        let id = p[1].as_str().context("Missing clip ID")?;
                        let clip = score["clips"].get(id).context("Unknown clip")?;
                        let span = clock.retime(
                            score,
                            &clip["span"],
                            serde_json::from_value(frames.clone())?,
                        )?;
                        *edit = json!({"path":p,"value":span});
                    }
                }
                let mixer = changes.iter().all(|e| {
                    e["path"][0] == "tracks"
                        && matches!(
                            e["path"][2].as_str(),
                            Some("gain" | "pan" | "mute" | "solo")
                        )
                        && e["path"].as_array().is_some_and(|p| p.len() == 3)
                });
                let meter = changes.iter().all(|e| e["path"] == json!(["meter"]));
                Ok(Self::edit(changes, !mixer && !meter && sound))
            }
            "tempo" => {
                let mut map = score.get("tempo").cloned().unwrap_or(json!([[0, 120]]));
                *map.get_mut(0)
                    .and_then(|point| point.get_mut(1))
                    .context("Invalid tempo map")? = tempo(&cmd["bpm"])?;
                let next = json!({"tempo":music::automated_tempo(score)?.as_ref().unwrap_or(&map)});
                let after = music::Clock::new(clock.rate(), u64::MAX, &next)?;
                let mut edits = vec![json!({"path":["tempo"],"value":map})];
                for (id, clip) in score["clips"].as_object().into_iter().flatten() {
                    let span = &clip["span"];
                    if span.is_string() {
                        continue;
                    }
                    let [a, b] = clock.span(score, span)?;
                    let start = if span[0].is_u64() {
                        clock.follow(a, &after)?
                    } else {
                        after.position(&span[0])?
                    };
                    let moved = after.retime(&next, span, [start, start + (b - a)])?;
                    if moved != *span {
                        edits.push(json!({"path":["clips",id,"span"],"value":moved}));
                    }
                }
                Ok(Self::edit(edits, sound))
            }
            "add_track" => {
                let kind = field(cmd, "kind")?;
                if kind != "instrument" {
                    ensure!(
                        INSTRUMENT_FIELDS.iter().all(|k| cmd.get(*k).is_none()),
                        "Instruments go on instrument tracks. Import a recording onto an audio track."
                    );
                }
                let (default, track) = match kind {
                    "instrument" => {
                        ensure!(
                            cmd["file"].is_null() && cmd["pact_file"].is_null(),
                            "Import the instrument file first"
                        );
                        ensure!(
                            cmd.get("pact_presets").is_none(),
                            "pact_presets requires a PACT instrument"
                        );
                        (
                            "Sampler".to_owned(),
                            NewTrack::Instrument(Instrument::empty_sampler()),
                        )
                    }
                    "bus" => ("Insert".to_owned(), NewTrack::Bus),
                    "audio" => (playlist::numbered_name(score, "Audio"), NewTrack::Audio),
                    _ => bail!("Choose an instrument, audio or bus track"),
                };
                Ok(Self::made(
                    plan_track(score, list()?.as_ref(), cmd, &default, track)?,
                    false,
                ))
            }
            "sampler" => sampler_edit(score, list()?.as_ref(), cmd, None),
            "link_automation" => link_automation(score, list()?.as_ref(), cmd, None),
            "add_effect" | "replace_effect" => {
                let list = list()?;
                let target = effect_target(score, cmd)?;
                ensure!(cmd["pact_file"].is_null(), "Import the PACT effect first");
                ensure!(
                    cmd.get("pact_presets").is_none(),
                    "pact_presets requires a PACT effect"
                );
                let kind = field(cmd, "kind")?;
                let spec = effect(kind, stereo_at(score, &list, target.0, target.1))?;
                plan_effect(score, &list, cmd, target, kind, spec)
            }
            "connect" => {
                let change = playlist::ConnectionChange {
                    to: opt(cmd, "to")?,
                    new_insert: opt(cmd, "new_insert")?,
                    from: opt(cmd, "from")?,
                    gain: opt(cmd, "gain")?,
                    pre: opt(cmd, "pre")?,
                    remove: opt(cmd, "remove")?.unwrap_or_default(),
                };
                Ok(Self::made(
                    playlist::connect_edits(score, track_arg(cmd, "track")?, &change)?,
                    sound,
                ))
            }
            "graph_position" => {
                let position = match (cmd.get("x"), cmd.get("y")) {
                    (None, None) => None,
                    (Some(x), Some(y)) => Some(
                        serde_json::from_value(json!([x, y]))
                            .context("Graph coordinates must be numbers")?,
                    ),
                    _ => bail!("Supply both x and y or omit both for automatic positioning"),
                };
                Ok(Self::edit(
                    list()?.graph_position_edits(score, track_arg(cmd, "track")?, position)?,
                    false,
                ))
            }
            "track" => {
                let track = track_arg(cmd, "track")?;
                if opt::<bool>(cmd, "reset")? == Some(true) {
                    ensure!(
                        cmd.as_object().is_some_and(|m| m.keys().all(|k| matches!(
                            k.as_str(),
                            "op" | "token" | "direct" | "track" | "reset"
                        ))),
                        "Reset a strip on its own, without other fields"
                    );
                    let edits = list()?.track_reset_edits(score, track)?;
                    let effects = edits.iter().any(|e| e["path"][0] == "effects");
                    return Ok(Self::edit(edits, effects));
                }
                let change = TrackChange {
                    name: opt(cmd, "name")?,
                    color: opt_nullable(cmd, "color")?,
                    gain: opt(cmd, "gain")?,
                    pan: opt(cmd, "pan")?,
                    mute: opt(cmd, "mute")?,
                    solo: opt(cmd, "solo")?,
                    output: opt(cmd, "output")?,
                    stereo_sep: opt(cmd, "stereo_sep")?,
                    swap_stereo: opt(cmd, "swap_stereo")?,
                    invert_phase: opt(cmd, "invert_phase")?,
                    delay_samples: opt(cmd, "delay_samples")?,
                    fx_enabled: opt(cmd, "fx_enabled")?,
                    separator: opt(cmd, "separator")?,
                    folded: opt(cmd, "folded")?,
                    cut_self: opt_nullable(cmd, "cut_self")?,
                    cut_by: opt_nullable(cmd, "cut_by")?,
                    swing_mix: opt(cmd, "swing_mix")?,
                };
                ensure!(
                    change != TrackChange::default(),
                    "Supply at least one track field to change"
                );
                let routed = change.output.is_some();
                Ok(Self::edit(
                    Playlist::plan_track_edits(score, track, &change, playlist)?,
                    routed && sound,
                ))
            }
            "lane" => {
                let row = opt(cmd, "row")?.context("Choose a lane with row, 1 to 500")?;
                let change = RowChange {
                    name: opt_nullable(cmd, "name")?.map(Option::unwrap_or_default),
                    color: opt_nullable(cmd, "color")?,
                    mute: opt(cmd, "mute")?,
                    solo: opt(cmd, "solo")?,
                };
                ensure!(
                    change != RowChange::default(),
                    "Supply a name, color, mute or solo for the lane"
                );
                let switched = change.mute.is_some() || change.solo.is_some();
                Ok(Self::edit(
                    headers(&["rows"])?.row_edits(row, &change)?,
                    switched && sound,
                ))
            }
            "solo" => match (opt(cmd, "tracks")?, opt(cmd, "rows")?) {
                (Some(tracks), None) => {
                    Ok(Self::edit(playlist::solo_edits(score, &tracks)?, false))
                }
                (None, Some(rows)) => Ok(Self::edit(
                    headers(&["rows"])?.solo_row_edits(&rows)?,
                    sound,
                )),
                _ => bail!(
                    "Supply either tracks or rows, the whole soloed set ([] clears every solo)"
                ),
            },
            "delete_track" => Ok(Self::edit(
                list()?.delete_track_edits(score, track_arg(cmd, "track")?)?,
                sound,
            )),
            "clone_track" => Ok(Self::made(
                list()?.clone_track_edits(score, track_arg(cmd, "track")?, id, name)?,
                sound,
            )),
            op @ ("move_track" | "move_playlist_track") => {
                let to = cmd["to"]
                    .as_u64()
                    .context("Choose the 0-based row to move it to")?;
                let to = usize::try_from(to).unwrap_or(usize::MAX);
                let track = track_arg(cmd, "track")?;
                if op == "move_playlist_track" {
                    let edits = list()?.move_playlist_track_edits(score, track, to)?;
                    Ok(Self::edit(edits, false))
                } else {
                    Ok(Self::edit(
                        playlist::move_track_edits(score, track, to)?,
                        sound,
                    ))
                }
            }
            "move_card" => {
                let card = card_arg(cmd, "card")?.context("Choose a card in song.pages.picker")?;
                let below = card_arg(cmd, "below")?;
                let edits = headers(&["picker", "order", "automation", "curves", "audio_sources"])?
                    .move_card_edits(score, clock, &card, below.as_deref())?;
                Ok(Self::edit(edits, false))
            }
            "group_tracks" => {
                let tracks: Vec<String> =
                    opt(cmd, "tracks")?.context("Select the tracks to group")?;
                Ok(Self::made(
                    list()?.group_tracks_edits(score, &tracks, id, name)?,
                    sound,
                ))
            }
            "add_automation" => {
                let list = list()?;
                let id = id
                    .map(str::to_owned)
                    .unwrap_or_else(|| list.next_curve_id());
                let edits = list.add_curve_edits(score, &id)?;
                Ok(Self::made((id, edits), false))
            }
            "automation_clip" => {
                let list = list()?;
                let row = automation_row(track_arg(cmd, "track")?);
                let (owner, key) = row
                    .split_once('/')
                    .context("Choose an automation row such as /1 or master/gain")?;
                let lane = if owner.is_empty() {
                    list.curves.get(key).map(|curve| &curve.lane)
                } else {
                    list.automation.get(owner).and_then(|lanes| lanes.get(key))
                }
                .with_context(|| format!("Unknown automation row {row}"))?;
                let mut edit: ClipEdit =
                    opt(cmd, "edit")?.context("Supply an automation clip edit")?;
                if owner.is_empty() {
                    if let ClipEdit::Duplicate { linked, .. } = &mut edit {
                        *linked = true;
                    }
                }
                let made = match &edit {
                    ClipEdit::Add { id, .. } => Some(id.clone()),
                    ClipEdit::Duplicate { new_id, .. } | ClipEdit::Slice { new_id, .. } => {
                        Some(new_id.clone())
                    }
                    _ => None,
                };
                let edits = if owner.is_empty()
                    && matches!(edit, ClipEdit::Add { .. })
                    && cmd["edit"].get("source").is_none()
                {
                    list.place_curve_edits(key, bar()?, edit)?
                } else {
                    let next = lane.edit_clip(bar()?, edit)?;
                    if owner.is_empty() {
                        list.curve_edits(score, key, Some(&next))?
                    } else {
                        list.automation_edits(score, owner, key, Some(&next))?
                    }
                };
                Ok(Self {
                    edits,
                    playable: false,
                    id: made,
                })
            }
            op @ ("automation" | "automation_curve") => {
                let remove = opt::<bool>(cmd, "remove")?.unwrap_or(false);
                if let Some(source) = cmd.get("source") {
                    ensure!(
                        op == "automation_curve" && !remove && cmd.get("lane").is_none(),
                        "Supply only the local curve source"
                    );
                    let lane = automation_lane(source).context("Invalid automation source")?;
                    return Ok(Self::edit(
                        list()?.curve_source_edits(field(cmd, "id")?, bar()?, lane)?,
                        false,
                    ));
                }
                ensure!(
                    remove != cmd.get("lane").is_some(),
                    "Supply a complete automation lane or remove:true"
                );
                let lane = if remove {
                    None
                } else {
                    Some(automation_lane(&cmd["lane"]).context("Invalid lane")?)
                };
                let list = list()?;
                let edits = if op == "automation_curve" {
                    list.curve_edits(score, field(cmd, "id")?, lane.as_ref())?
                } else {
                    list.automation_edits(
                        score,
                        track_arg(cmd, "track")?,
                        field(cmd, "parameter")?,
                        lane.as_ref(),
                    )?
                };
                Ok(Self::edit(edits, false))
            }
            "track_eq" => {
                let change = EqChange {
                    band: opt(cmd, "band")?,
                    db: opt(cmd, "db")?,
                    hz: opt(cmd, "hz")?,
                    width: opt(cmd, "width")?,
                    eq: opt(cmd, "eq")?,
                    reset: opt::<bool>(cmd, "reset")?.unwrap_or(false),
                };
                Ok(Self::edit(
                    playlist::track_eq_edits(score, track_arg(cmd, "track")?, &change)?,
                    false,
                ))
            }
            "audio_source" => {
                let track = track_arg(cmd, "track")?;
                let list = list()?;
                let mut source = list
                    .audio_sources
                    .get(track)
                    .context("Load audio first")?
                    .clone();
                ensure!(
                    ["gain", "pan", "speed", "reverse"]
                        .iter()
                        .any(|k| cmd.get(*k).is_some()),
                    "Supply gain, pan, speed or reverse"
                );
                source.gain = opt(cmd, "gain")?.unwrap_or(source.gain);
                source.pan = opt(cmd, "pan")?.unwrap_or(source.pan);
                source.speed = opt(cmd, "speed")?.unwrap_or(source.speed);
                source.reverse = opt(cmd, "reverse")?.unwrap_or(source.reverse);
                Ok(Self::edit(
                    list.audio_source_edits(score, clock, track, &source)?,
                    sound,
                ))
            }
            "place_audio" => Ok(Self::made(
                list()?.place_audio_edits(
                    score,
                    clock.rate(),
                    track_arg(cmd, "track")?,
                    id,
                    cmd["start"].as_u64().context("Expected a start frame")?,
                    playlist::clip_row(cmd)?,
                )?,
                sound,
            )),
            "add_pattern" => Ok(Self::made(list()?.add_pattern_edits(id, name)?, false)),
            "place_pattern" => Ok(Self::made(
                list()?.place_pattern_edits(
                    field(cmd, "pattern")?,
                    id,
                    cmd["tick"].as_u64().context("Expected a tick")?,
                    playlist::clip_row(cmd)?,
                )?,
                sound,
            )),
            "delete_pattern" => Ok(Self::edit(
                list()?.delete_pattern_edits(field(cmd, "pattern")?)?,
                false,
            )),
            "add_clip" => {
                let tick = cmd["tick"].as_u64().context("Expected a tick")?;
                let length = opt(cmd, "length")?;
                let list = list()?;
                let clip = if cmd.get("track").is_some() {
                    let track = track_arg(cmd, "track")?;
                    list.add_clip_edits(score, id, track, tick, length, name)?
                } else {
                    list.add_empty_clip_edits(id, tick, length, name)?
                };
                Ok(Self::made(clip, false))
            }
            "notes" => {
                let set: BTreeMap<String, Note> = opt(cmd, "set")?.unwrap_or_default();
                let remove: Vec<String> = opt(cmd, "remove")?.unwrap_or_default();
                ensure!(
                    !set.is_empty() || !remove.is_empty(),
                    "Supply notes to set or remove"
                );
                let clip = field(cmd, "clip")?;
                let instrument = instrument_arg(cmd)?;
                let edits = match playlist {
                    Some(list) => list.part_note_edits(score, clip, instrument, &set, &remove)?,
                    None => Playlist::verified_note_edits(score, clip, instrument, &set, &remove)?,
                };
                Ok(Self::edit(edits, sound))
            }
            "clip" => {
                let color = opt_nullable::<String>(cmd, "color")?;
                ensure!(
                    name.is_some() || color.is_some(),
                    "Supply the clip's name or color"
                );
                Ok(Self::edit(
                    list()?.clip_edits(
                        field(cmd, "clip")?,
                        name,
                        color.as_ref().map(Option::as_deref),
                    )?,
                    false,
                ))
            }
            "duplicate_clip" => {
                let track = opt::<String>(cmd, "track")?;
                Ok(Self::made(
                    list()?.duplicate_clip_edits(
                        score,
                        field(cmd, "clip")?,
                        id,
                        opt(cmd, "tick")?,
                        track.as_deref(),
                        opt::<bool>(cmd, "linked")?.unwrap_or(false),
                        bar()?,
                    )?,
                    sound,
                ))
            }
            "unlink_clip" => Ok(Self::made(
                list()?.unlink_clip_edits(field(cmd, "clip")?, id)?,
                false,
            )),
            "move_clip" => {
                let tick = opt::<u64>(cmd, "tick")?;
                let track = opt::<String>(cmd, "track")?;
                ensure!(
                    tick.is_some() || track.is_some(),
                    "Supply a tick, a track or both"
                );
                let clip = field(cmd, "clip")?;
                if let (None, Some(tick), None) = (playlist, tick, &track) {
                    let row = score["playlist"]["placements"]
                        .get(clip)
                        .context("Unknown clip")?;
                    let place: playlist::Placement = serde_json::from_value(row.clone())?;
                    return Ok(Self::edit(place.move_to_tick(clip, tick), sound));
                }
                Ok(Self::edit(
                    list()?.move_clip_edits(score, clip, tick, track.as_deref())?,
                    sound,
                ))
            }
            "delete_clip" => Ok(Self::edit(
                list()?.delete_clip_edits(field(cmd, "clip")?)?,
                sound,
            )),
            "trim_clip" => {
                let list = list()?;
                let clip = field(cmd, "clip")?;
                let old = list.placements.get(clip).context("Unknown clip")?;
                let tick = opt::<u64>(cmd, "tick")?.unwrap_or(old.tick);
                let offset = opt::<u64>(cmd, "offset")?.unwrap_or(old.offset);
                let length = match opt_nullable::<u64>(cmd, "length")? {
                    Some(v) => v,
                    None => old.length,
                };
                Ok(Self::edit(
                    list.trim_clip_edits(clip, tick, offset, length)?,
                    sound,
                ))
            }
            "slice_clip" => {
                let tick = cmd["tick"].as_u64().context("Expected a tick")?;
                Ok(Self::made(
                    list()?.slice_clip_edits(field(cmd, "clip")?, bar()?, tick, id)?,
                    sound,
                ))
            }
            "mute_clip" => {
                let mute = cmd["mute"].as_bool().context("Specify mute")?;
                Ok(Self::edit(
                    list()?.mute_clip_edits(field(cmd, "clip")?, mute)?,
                    sound,
                ))
            }
            "slip_clip" => {
                let delta = cmd["delta"].as_i64().context("Expected delta ticks")?;
                Ok(Self::edit(
                    list()?.slip_clip_edits(field(cmd, "clip")?, bar()?, delta)?,
                    sound,
                ))
            }
            "group_clips" => {
                let clips = opt::<Vec<String>>(cmd, "clips")?.unwrap_or_default();
                let audio = opt::<Vec<String>>(cmd, "audio")?.unwrap_or_default();
                let group = opt_nullable::<String>(cmd, "group")?.flatten();
                Ok(Self::edit(
                    list()?.group_clips_edits(score, &clips, &audio, group.as_deref())?,
                    false,
                ))
            }
            "merge_clips" => {
                let clips: Vec<String> = opt(cmd, "clips")?.context("Expected clips")?;
                Ok(Self::made(
                    list()?.merge_clips_edits(&clips, bar()?, id)?,
                    sound,
                ))
            }
            "move_effect" => Ok(Self::edit(
                list()?.move_effect_slot_edits(
                    score,
                    track_arg(cmd, "track")?,
                    slot(cmd, "from")?,
                    slot(cmd, "to")?,
                )?,
                true,
            )),
            "effect_mix" => {
                let mix = cmd["mix"]
                    .as_f64()
                    .context("Choose an FX mix from 0 to 1")?;
                Ok(Self::edit(
                    list()?.effect_mix_edits(score, field(cmd, "effect")?, mix)?,
                    false,
                ))
            }
            "swing" => {
                let list = list()?;
                let swing = cmd["swing"]
                    .as_f64()
                    .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
                    .context("Choose swing from 0 to 1")?;
                let edits = if list.swing == swing {
                    vec![]
                } else {
                    let mut e = json!({"path":["playlist","swing"]});
                    if swing != 0.0 {
                        e["value"] = json!(swing);
                    }
                    vec![e]
                };
                Ok(Self::edit(edits, false))
            }
            "pan_law" => {
                let list = list()?;
                let law: playlist::PanLaw = serde_json::from_value(cmd["pan_law"].clone())
                    .context("Choose pan_law circular or triangular")?;
                let edits = if list.pan_law == law {
                    vec![]
                } else {
                    let mut e = json!({"path":["playlist","pan_law"]});
                    if law != playlist::PanLaw::Circular {
                        e["value"] = json!(law);
                    }
                    vec![e]
                };
                Ok(Self::edit(edits, false))
            }
            "remove_effect" => Ok(Self::edit(
                list()?.remove_effect_slot_edits(
                    score,
                    track_arg(cmd, "track")?,
                    slot(cmd, "slot")?,
                )?,
                true,
            )),
            _ => bail!("Expected a Playlist edit"),
        }
    }
}

/// The operations planned from the score alone. The desktop shows each one
/// before its save is confirmed.
pub const PLANNED: &[&str] = &[
    "edit_patch",
    "route_effect",
    "arrange",
    "tempo",
    "track",
    "connect",
    "graph_position",
    "lane",
    "solo",
    "delete_track",
    "clone_track",
    "move_track",
    "move_playlist_track",
    "move_card",
    "group_tracks",
    "automation",
    "add_automation",
    "automation_curve",
    "automation_clip",
    "track_eq",
    "audio_source",
    "place_audio",
    "add_pattern",
    "place_pattern",
    "delete_pattern",
    "add_clip",
    "notes",
    "clip",
    "duplicate_clip",
    "unlink_clip",
    "move_clip",
    "delete_clip",
    "trim_clip",
    "slice_clip",
    "mute_clip",
    "slip_clip",
    "group_clips",
    "merge_clips",
    "move_effect",
    "effect_mix",
    "remove_effect",
    "swing",
    "pan_law",
];

/// The Playlist operations that bring in a file or read the song's files,
/// reversal and the plugin edits, which read a PACT bundle. Together with
/// `PLANNED` they are every Playlist edit. A new track is among them, since
/// its sample or PACT bundle comes into the song's folder.
pub const FILED: &[&str] = &[
    "link_automation",
    "add_track",
    "instrument",
    "load_sample",
    "sampler",
    "add_effect",
    "replace_effect",
    "reverse_edit",
    "plugin_set",
    "plugin_tool",
    "plugin_view",
    "load_preset",
];

pub(crate) fn fields(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "add_track" => &[
            "kind",
            "file",
            "pact_file",
            "pact_presets",
            "params",
            "state",
            "name",
            "id",
            "at",
            "output",
        ],
        "track" => &[
            "track",
            "name",
            "color",
            "gain",
            "pan",
            "mute",
            "solo",
            "output",
            "stereo_sep",
            "swap_stereo",
            "invert_phase",
            "delay_samples",
            "fx_enabled",
            "separator",
            "folded",
            "cut_self",
            "cut_by",
            "swing_mix",
            "reset",
        ],
        "connect" => &["track", "to", "new_insert", "from", "gain", "pre", "remove"],
        "graph_position" => &["track", "x", "y"],
        "lane" => &["row", "name", "color", "mute", "solo"],
        "solo" => &["tracks", "rows"],
        "delete_track" => &["track"],
        "clone_track" => &["track", "id", "name"],
        "move_track" | "move_playlist_track" => &["track", "to"],
        "move_card" => &["card", "below"],
        "group_tracks" => &["tracks", "name", "id"],
        "automation" => &["track", "parameter", "lane", "remove"],
        "add_automation" => &["id"],
        "automation_curve" => &["id", "lane", "source", "remove"],
        "automation_clip" => &["track", "edit"],
        "link_automation" => &["id", "track", "parameter", "remove"],
        "track_eq" => &["track", "band", "db", "hz", "width", "eq", "reset"],
        "instrument" => &[
            "track",
            "file",
            "pact_file",
            "pact_presets",
            "params",
            "state",
        ],
        "load_sample" => &["track", "file"],
        "sampler" => &[
            "track",
            "start",
            "length",
            "pitch_cents",
            "pitch_range",
            "reverse",
            "normalize",
            "swap_stereo",
            "invert_phase",
        ],
        "audio_source" => &["track", "gain", "pan", "speed", "reverse"],
        "place_audio" => &["track", "start", "row", "id"],
        "add_pattern" => &["name", "id"],
        "place_pattern" => &["pattern", "tick", "row", "id"],
        "delete_pattern" => &["pattern"],
        "add_clip" => &["track", "tick", "length", "name", "id"],
        "notes" => &["clip", "instrument", "set", "remove"],
        "clip" => &["clip", "name", "color"],
        "duplicate_clip" => &["clip", "tick", "track", "linked", "id"],
        "unlink_clip" => &["clip", "id"],
        "move_clip" => &["clip", "tick", "track"],
        "delete_clip" => &["clip"],
        "trim_clip" => &["clip", "tick", "offset", "length"],
        "slice_clip" => &["clip", "tick", "id"],
        "mute_clip" => &["clip", "mute"],
        "slip_clip" => &["clip", "delta"],
        "group_clips" => &["clips", "audio", "group"],
        "merge_clips" => &["clips", "id"],
        "add_effect" => &[
            "track",
            "kind",
            "pact_file",
            "pact_presets",
            "params",
            "state",
            "slot",
        ],
        "replace_effect" => &[
            "track",
            "slot",
            "kind",
            "pact_file",
            "pact_presets",
            "params",
            "state",
        ],
        "plugin_set" => &["track", "effect", "params", "state"],
        "plugin_tool" => &["track", "effect", "tool", "arguments"],
        "plugin_view" => &["track", "effect", "view", "clear"],
        "load_preset" => &["track", "effect", "id", "path", "library_dir"],
        "preview_preset" => &[
            "track",
            "effect",
            "id",
            "path",
            "library_dir",
            "start",
            "stop",
            "targets",
            "region",
        ],
        "list_presets" => &["track", "effect", "pact_file", "query", "library_dir"],
        "save_preset" => &[
            "track",
            "effect",
            "name",
            "bank",
            "author",
            "description",
            "tags",
            "library_dir",
            "path",
            "overwrite",
        ],
        "move_effect" => &["track", "from", "to"],
        "effect_mix" => &["effect", "mix"],
        "remove_effect" => &["track", "slot"],
        "route_effect" => &["track", "slot", "effect", "connected"],
        "swing" => &["swing"],
        "pan_law" => &["pan_law"],
        _ => return None,
    })
}

pub(crate) struct Import {
    pub(crate) file: Option<tempfile::NamedTempFile>,
    pub(crate) name: String,
    pub(crate) pin: String,
    pub(crate) frames: u64,
    pub(crate) rate: u32,
}

impl Import {
    pub(crate) fn copy(root: &Path, src: &Path, rate: u64, any_rate: bool) -> Result<Self> {
        let mut file = song_file(root)?;
        let before = hash(src)?;
        std::io::copy(&mut fs::File::open(src)?, &mut file)?;
        file.as_file().sync_all()?;
        ensure!(
            before == hash(file.path())? && before == hash(src)?,
            "Audio file changed during import"
        );
        if any_rate && is_aiff_header(file.path())? {
            let (wav, frames, src_rate) = decode_aiff_to_wav(root, file.path())?;
            drop(file);
            let pin = hash(wav.path())?;
            return Ok(Self {
                name: String::new(),
                frames,
                rate: src_rate,
                file: Some(wav),
                pin,
            });
        }
        Self::check(file, before, rate, any_rate)
    }

    pub(crate) fn named(mut self, files: &Value, folders: &[&Path], title: &str) -> Self {
        let pins = files.as_object();
        let held = pins.into_iter().flatten().find(|(name, pin)| {
            pin.as_str() == Some(self.pin.as_str())
                && folders
                    .first()
                    .is_some_and(|song| song.join(name.as_str()).is_file())
        });
        if let Some((name, _)) = held {
            self.name = name.clone();
            self.file = None;
            return self;
        }
        // EXTERNAL: Windows and macOS don't tell Kick.wav from kick.wav.
        let taken = |name: &str| {
            pins.into_iter()
                .flatten()
                .any(|(pinned, _)| pinned.eq_ignore_ascii_case(name))
                || folders
                    .iter()
                    .any(|folder| folder.join(name).symlink_metadata().is_ok())
        };
        self.name = (1..)
            .map(|n| match n {
                1 => format!("Samples/{title}.wav"),
                n => format!("Samples/{title}_{n}.wav"),
            })
            .find(|name| !taken(name))
            .unwrap();
        self
    }
    fn check(
        file: tempfile::NamedTempFile,
        pin: String,
        rate: u64,
        any_rate: bool,
    ) -> Result<Self> {
        let mut wave = philoop_engine::Wave::open(file.path())?;
        ensure!(
            (1..=2).contains(&wave.channels)
                && wave.frames > 0
                && (1..=384_000).contains(&wave.rate),
            "Choose a mono or stereo WAV"
        );
        if wave.rate as u64 != rate {
            ensure!(any_rate, "Choose a mono or stereo WAV at {rate} Hz");
        }
        for i in (0..wave.frames).step_by(65536) {
            ensure!(
                wave.read(i, (i + 65536).min(wave.frames))?
                    .iter()
                    .all(|s| s.is_finite()),
                "Non-finite sample"
            );
        }
        Ok(Self {
            name: String::new(),
            frames: wave.frames as u64,
            rate: wave.rate as u32,
            file: Some(file),
            pin,
        })
    }
}

fn is_aiff_header(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path)?;
    let mut h = [0u8; 12];
    if f.read_exact(&mut h).is_err() {
        return Ok(false);
    }
    Ok(&h[..4] == b"FORM" && (&h[8..12] == b"AIFF" || &h[8..12] == b"AIFC"))
}

/// Decode an IEEE 754 80-bit extended-precision float (big-endian, as used in
/// AIFF `COMM` chunks) into a positive sample rate in Hz.
fn decode_ieee80_rate(b: &[u8]) -> Result<u32> {
    ensure!(
        b.len() >= 10 && (b[0] & 0x80) == 0,
        "Invalid AIFF sample rate"
    );
    let exp = u16::from_be_bytes([b[0] & 0x7f, b[1]]) as i32;
    let mantissa = u64::from_be_bytes(b[2..10].try_into()?);
    ensure!(
        exp != 0 && exp != 0x7fff && mantissa != 0,
        "Invalid AIFF sample rate"
    );
    let rate = (mantissa as f64) * 2.0_f64.powi(exp - 16383 - 63);
    ensure!(
        rate.is_finite() && (1.0..=384_000.0).contains(&rate),
        "Unsupported AIFF sample rate"
    );
    Ok(rate.round() as u32)
}

fn decode_aiff_to_wav(root: &Path, path: &Path) -> Result<(tempfile::NamedTempFile, u64, u32)> {
    use std::io::{BufReader, BufWriter, Seek, SeekFrom};
    let mut f = BufReader::new(fs::File::open(path)?);
    let file_len = f.get_ref().metadata()?.len();
    let mut h = [0u8; 12];
    f.read_exact(&mut h)?;
    let aifc = &h[8..12] == b"AIFC";
    ensure!(
        &h[..4] == b"FORM" && (&h[8..12] == b"AIFF" || aifc),
        "Expected AIFF"
    );
    let end = 8 + u32::from_be_bytes(h[4..8].try_into()?) as u64;
    ensure!(end <= file_len, "Truncated AIFF");

    let mut pos = 12u64;
    let mut comm: Option<(usize, usize, usize, u32, [u8; 4])> = None;
    let mut ssnd: Option<(u64, u64)> = None;
    while pos + 8 <= end {
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut h[..8])?;
        let cid: [u8; 4] = h[..4].try_into()?;
        let size = u32::from_be_bytes(h[4..8].try_into()?) as u64;
        pos += 8;
        ensure!(pos + size <= end, "Truncated AIFF chunk");
        match &cid {
            b"COMM" => {
                ensure!(size >= 18, "Incomplete AIFF COMM chunk");
                let mut buf = vec![0u8; size.min(22) as usize];
                f.read_exact(&mut buf)?;
                let channels = u16::from_be_bytes([buf[0], buf[1]]) as usize;
                let frames = u32::from_be_bytes(buf[2..6].try_into()?) as usize;
                let bits = u16::from_be_bytes([buf[6], buf[7]]) as usize;
                let rate = decode_ieee80_rate(&buf[8..18])?;
                let comp = if aifc && buf.len() >= 22 {
                    buf[18..22].try_into()?
                } else {
                    *b"NONE"
                };
                comm = Some((channels, frames, bits, rate, comp));
            }
            b"SSND" => {
                ensure!(size >= 8, "Incomplete AIFF SSND chunk");
                let mut hdr = [0u8; 8];
                f.read_exact(&mut hdr)?;
                let offset = u32::from_be_bytes(hdr[0..4].try_into()?) as u64;
                ensure!(8 + offset <= size, "Invalid AIFF SSND offset");
                ssnd = Some((pos + 8 + offset, size - 8 - offset));
            }
            _ => {}
        }
        if comm.is_some() && ssnd.is_some() {
            break;
        }
        pos += size + (size % 2);
    }
    let (channels, frames, bits, rate, comp) = comm.context("Missing AIFF COMM chunk")?;
    let (data_offset, data_bytes) = ssnd.context("Missing AIFF SSND chunk")?;
    ensure!(
        (1..=2).contains(&channels) && frames > 0 && (1..=384_000).contains(&rate),
        "Choose a mono or stereo WAV or AIFF"
    );
    #[derive(Clone, Copy)]
    enum Enc {
        BeInt(usize),
        LeInt(usize),
        BeF32,
        BeF64,
    }
    let enc = match (&comp, bits) {
        (b"NONE" | b"twos", 8 | 16 | 24 | 32) => Enc::BeInt(bits / 8),
        (b"sowt", 8 | 16 | 24 | 32) => Enc::LeInt(bits / 8),
        (b"fl32" | b"FL32", 32) => Enc::BeF32,
        (b"fl64" | b"FL64", 64) => Enc::BeF64,
        _ => bail!("Unsupported AIFF encoding"),
    };
    let bps = match enc {
        Enc::BeInt(n) | Enc::LeInt(n) => n,
        Enc::BeF32 => 4,
        Enc::BeF64 => 8,
    };
    let needed = (frames as u64)
        .checked_mul(channels as u64)
        .and_then(|n| n.checked_mul(bps as u64))
        .context("AIFF sample data too large")?;
    ensure!(needed <= data_bytes, "Truncated AIFF sample data");

    let (wav_bits, wav_fmt) = match enc {
        Enc::BeInt(1 | 2) | Enc::LeInt(1 | 2) => (16, hound::SampleFormat::Int),
        Enc::BeInt(3) | Enc::LeInt(3) => (24, hound::SampleFormat::Int),
        Enc::BeInt(4) | Enc::LeInt(4) => (32, hound::SampleFormat::Int),
        Enc::BeF32 | Enc::BeF64 => (32, hound::SampleFormat::Float),
        _ => unreachable!(),
    };
    let out_bytes = (frames as u128) * (channels as u128) * (wav_bits as u128 / 8);
    ensure!(
        out_bytes <= (u32::MAX as u128) - 1024,
        "AIFF exceeds the 4 GiB RIFF WAV limit"
    );

    let mut out = song_file(root)?;
    let spec = hound::WavSpec {
        channels: channels as u16,
        sample_rate: rate,
        bits_per_sample: wav_bits,
        sample_format: wav_fmt,
    };
    f.seek(SeekFrom::Start(data_offset))?;
    let total_samples = frames * channels;
    let chunk_samples = 32_768usize;
    let mut buf = vec![0u8; chunk_samples * bps];
    {
        let mut writer = hound::WavWriter::new(BufWriter::new(out.as_file_mut()), spec)?;
        let mut remaining = total_samples;
        while remaining > 0 {
            let take = remaining.min(chunk_samples);
            let slice = &mut buf[..take * bps];
            f.read_exact(slice)?;
            match enc {
                Enc::BeInt(1) | Enc::LeInt(1) => {
                    for &b in slice.iter() {
                        writer.write_sample((b as i8 as i16) << 8)?;
                    }
                }
                Enc::BeInt(2) => {
                    for &c in slice.as_chunks::<2>().0 {
                        writer.write_sample(i16::from_be_bytes(c))?;
                    }
                }
                Enc::LeInt(2) => {
                    for &c in slice.as_chunks::<2>().0 {
                        writer.write_sample(i16::from_le_bytes(c))?;
                    }
                }
                Enc::BeInt(3) => {
                    for &c in slice.as_chunks::<3>().0 {
                        writer.write_sample(i32::from_be_bytes([c[0], c[1], c[2], 0]) >> 8)?;
                    }
                }
                Enc::LeInt(3) => {
                    for &c in slice.as_chunks::<3>().0 {
                        writer.write_sample(i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8)?;
                    }
                }
                Enc::BeInt(4) => {
                    for &c in slice.as_chunks::<4>().0 {
                        writer.write_sample(i32::from_be_bytes(c))?;
                    }
                }
                Enc::LeInt(4) => {
                    for &c in slice.as_chunks::<4>().0 {
                        writer.write_sample(i32::from_le_bytes(c))?;
                    }
                }
                Enc::BeF32 => {
                    for &c in slice.as_chunks::<4>().0 {
                        let v = f32::from_be_bytes(c);
                        ensure!(v.is_finite(), "Non-finite sample");
                        writer.write_sample(v)?;
                    }
                }
                Enc::BeF64 => {
                    for &c in slice.as_chunks::<8>().0 {
                        let v = f64::from_be_bytes(c) as f32;
                        ensure!(v.is_finite(), "Non-finite sample");
                        writer.write_sample(v)?;
                    }
                }
                _ => unreachable!(),
            }
            remaining -= take;
        }
        writer.finalize()?;
    }
    out.as_file().sync_all()?;
    Ok((out, frames as u64, rate))
}

fn take_name(score: &Value, title: &str) -> String {
    (1..)
        .map(|n| match n {
            1 => title.to_owned(),
            _ => format!("{title} {n}"),
        })
        .find(|name| score["takes"].get(name).is_none())
        .unwrap()
}

const INSTRUMENT_FIELDS: [&str; 5] = ["file", "pact_file", "pact_presets", "params", "state"];

struct Sound {
    instrument: Instrument,
    name: String,
    take: Option<Value>,
    file: Option<(Option<tempfile::NamedTempFile>, String, String)>,
    manifest: Option<Value>,
}

impl Sound {
    fn commit(
        self,
        path: &Path,
        edits: Result<Vec<Value>>,
        run: impl Fn(Value) -> Result<Value>,
        render: bool,
    ) -> Result<Value> {
        let all: Vec<Value> = self.take.into_iter().chain(edits?).collect();
        let playable = self.manifest.is_some() && render;
        let mut result = match self.file {
            Some((copy, name, pin)) => finish_import(path, &name, &pin, copy, || {
                run(json!({"op":"edit","edits":all,"files":{name.clone():pin},"playable":playable}))
            })?,
            None => run(json!({"op":"edit","edits":all}))?,
        };
        if let Some(manifest) = self.manifest {
            result["manifest"] = manifest;
        }
        Ok(result)
    }
}

fn staged_commit(
    path: &Path,
    staged: crate::pact::StagedBundle,
    edits: Vec<Value>,
    run: impl Fn(Value) -> Result<Value>,
    id: &str,
    render: bool,
) -> Result<Value> {
    let manifest = serde_json::to_value(&staged.bundle.manifest)?;
    let (rel, pin) = (staged.rel_path, staged.pin);
    let mut result = finish_import(path, &rel, &pin, staged.copy, || {
        run(json!({"op":"edit","edits":edits,"files":{rel.clone():pin},"playable":render}))
    })?;
    result["id"] = json!(id);
    result["manifest"] = manifest;
    Ok(result)
}

impl Desk {
    fn sound(&self, view: &Value, cmd: &Value, root: &Path, rate: u64) -> Result<Sound> {
        let score = &view["score"];
        let file = opt::<PathBuf>(cmd, "file")?;
        if let Some(pact_file) = opt::<PathBuf>(cmd, "pact_file")? {
            ensure!(file.is_none(), "Provide either file (Sampler) or pact_file");
            let staged = crate::pact::stage_bundle(
                root,
                &view["files"],
                &self.folders(root),
                &pact_file,
                cmd.get("pact_presets"),
            )?;
            crate::pact::ensure_instrument(&staged.bundle)?;
            let spec = crate::pact::node_spec(
                &staged.rel_path,
                &staged.bundle,
                cmd.get("params"),
                cmd.get("state"),
            )?;
            return Ok(Sound {
                instrument: Instrument::Declaration(spec),
                name: staged.bundle.manifest.name.clone(),
                take: None,
                manifest: Some(serde_json::to_value(&staged.bundle.manifest)?),
                file: Some((staged.copy, staged.rel_path, staged.pin)),
            });
        }
        ensure!(
            cmd.get("pact_presets").is_none(),
            "pact_presets requires a PACT instrument"
        );
        if let Some(src) = file {
            let title = src
                .file_stem()
                .context("Missing filename")?
                .to_string_lossy()
                .into_owned();
            let import = Import::copy(root, &src, rate, true)?.named(
                &view["files"],
                &self.folders(root),
                &title,
            );
            let take = take_name(score, &title);
            let instrument = Instrument::Sampler {
                take: Some(take.clone()),
                frames: import.frames,
                rate: (import.rate as u64 != rate).then_some(import.rate),
            };
            return Ok(Sound {
                instrument,
                name: title,
                take: Some(json!({"path":["takes",take],"value":import.name})),
                manifest: None,
                file: Some((import.file, import.name, import.pin)),
            });
        }
        Ok(Sound {
            instrument: Instrument::empty_sampler(),
            name: "Sampler".into(),
            take: None,
            manifest: None,
            file: None,
        })
    }

    fn pact_effect(
        &self,
        view: &Value,
        cmd: &Value,
        root: &Path,
    ) -> Result<(crate::pact::StagedBundle, Value)> {
        let file = opt::<PathBuf>(cmd, "pact_file")?.context("Missing PACT effect")?;
        let staged = crate::pact::stage_bundle(
            root,
            &view["files"],
            &self.folders(root),
            &file,
            cmd.get("pact_presets"),
        )?;
        crate::pact::ensure_effect(&staged.bundle)?;
        let spec = crate::pact::node_spec(
            &staged.rel_path,
            &staged.bundle,
            cmd.get("params"),
            cmd.get("state"),
        )?;
        Ok((staged, spec))
    }

    pub(super) fn arrangement(&self, submission: &Submission<'_>) -> Result<Value> {
        let path = submission.path;
        let view = submission.base;
        let cmd = submission.command;
        let score = &view["score"];
        let op = field(cmd, "op")?;
        let run = |mut request: Value| {
            if request["op"] == "edit" {
                request["prepare"] = json!(true);
            }
            submission.run(request)
        };
        let unchanged = || submission.unchanged();
        let rate = view["rate"].as_u64().context("rate")?;
        ensure!(score.get("playlist").is_some(), "Expected a Playlist");
        let list = || Playlist::read(score);
        let root = path.parent().context("Missing song folder")?;
        if ArrangementEdit::can_preview(cmd)
            || matches!(op, "link_automation" | "sampler")
            || (op == "add_track" && cmd["kind"] != "instrument")
            || (matches!(op, "add_effect" | "replace_effect") && cmd["pact_file"].is_null())
        {
            let mut plan = if op == "link_automation" {
                link_automation(score, &list()?, cmd, Some((root, view)))?
            } else if op == "sampler" {
                sampler_edit(score, &list()?, cmd, Some(root))?
            } else {
                let clock = music::Clock::new(rate.try_into()?, u64::MAX, score)?;
                ArrangementEdit::plan(score, &clock, cmd)?
            };
            if plan.edits.is_empty() {
                let mut result = unchanged()?;
                if let Some(id) = plan.id {
                    result["id"] = json!(id);
                }
                return Ok(result);
            }
            if matches!(op, "automation" | "link_automation")
                && cmd["parameter"] == "sampler/normalize"
                && cmd["remove"] != true
            {
                let track = track_arg(cmd, "track")?;
                let list = list()?;
                if !list
                    .automation
                    .get(track)
                    .is_some_and(|lanes| lanes.contains_key("sampler/normalize"))
                {
                    let s = list.samplers.get(track).context("Choose a Sampler track")?;
                    let gain = sampler_peak(root, score, s)?;
                    if gain != s.normalize_gain {
                        plan.edits.push(json!({"path":["playlist","samplers",track,"normalize_gain"],"value":gain}));
                    }
                }
            }
            let mut result = run(json!({"op":"edit","edits":plan.edits,"playable":plan.playable}))?;
            if let Some(id) = plan.id {
                result["id"] = json!(id);
            }
            return Ok(result);
        }
        match op {
            "reverse_edit" => {
                let target = field(cmd, "target")?;
                let proposal = run(json!({"op":"preview_revert","target":target}))?;
                run(json!({"op":"revert","target":target,"checked":proposal["digest"]}))
            }
            "add_track" => {
                ensure!(
                    field(cmd, "kind")? == "instrument",
                    "Choose an instrument, audio or bus track"
                );
                let list = list()?;
                let sound = self.sound(view, cmd, root, rate)?;
                let added = plan_track(
                    score,
                    &list,
                    cmd,
                    &sound.name,
                    NewTrack::Instrument(sound.instrument.clone()),
                );
                let id = added.as_ref().ok().map(|(id, _)| id.clone());
                let mut result =
                    sound.commit(path, added.map(|(_, e)| e), run, custom_voice(score))?;
                result["id"] = json!(id);
                Ok(result)
            }
            "instrument" => {
                let list = list()?;
                let track = track_arg(cmd, "track")?;
                let sound = self.sound(view, cmd, root, rate)?;
                let edits = list.instrument_edits(score, track, sound.instrument.clone());
                if edits.as_ref().is_ok_and(Vec::is_empty) {
                    return unchanged();
                }
                sound.commit(path, edits, run, custom_voice(score))
            }
            "load_sample" => {
                let list = list()?;
                let track = track_arg(cmd, "track")?;
                ensure!(list.samplers.contains_key(track), "Choose a Sampler track");
                let src = PathBuf::from(field(cmd, "file")?);
                let title = src
                    .file_stem()
                    .context("Missing filename")?
                    .to_string_lossy()
                    .into_owned();
                let import = Import::copy(root, &src, rate, true)?.named(
                    &view["files"],
                    &self.folders(root),
                    &title,
                );
                let take = take_name(score, &title);
                let mut edits = vec![json!({"path":["takes",take],"value":import.name})];
                let sample_rate = (import.rate as u64 != rate).then_some(import.rate);
                edits.extend(list.sample_edits(track, &take, import.frames, sample_rate)?);
                if list.samplers[track].normalize
                    || list.linked_curve(track, "sampler/normalize").is_some()
                    || list
                        .automation
                        .get(track)
                        .is_some_and(|lanes| lanes.contains_key("sampler/normalize"))
                {
                    let wav_path = import
                        .file
                        .as_ref()
                        .map(|f| f.path().to_path_buf())
                        .unwrap_or_else(|| root.join(&import.name));
                    let gain = wav_peak(&wav_path)?;
                    edits.retain(|e| {
                        e["path"] != json!(["playlist", "samplers", track, "normalize_gain"])
                    });
                    if list.samplers[track].normalize_gain != gain {
                        let mut e = json!({"path":["playlist","samplers",track,"normalize_gain"]});
                        if gain != 1.0 {
                            e["value"] = json!(gain);
                        }
                        edits.push(e);
                    }
                }
                let (file, pin) = (import.name.clone(), import.pin.clone());
                finish_import(path, &file, &pin, import.file, || {
                    run(json!({"op":"edit","edits":edits,"files":{file.clone():pin}}))
                })
            }
            "add_effect" | "replace_effect" => {
                let list = list()?;
                let target = effect_target(score, cmd)?;
                let (staged, spec) = self.pact_effect(view, cmd, root)?;
                let plan = plan_effect(
                    score,
                    &list,
                    cmd,
                    target,
                    &staged.bundle.manifest.name,
                    spec,
                )?;
                staged_commit(
                    path,
                    staged,
                    plan.edits,
                    run,
                    plan.id.as_deref().unwrap(),
                    plan.playable,
                )
            }
            "plugin_set" | "load_preset" => {
                let edits = if op == "load_preset" {
                    crate::pact::load_preset_edits(root, view, cmd)?
                } else {
                    crate::pact::set_edits(root, view, cmd)?
                };
                if edits.is_empty() {
                    return unchanged();
                }
                run(json!({"op":"edit","edits":edits,"playable":custom_voice(score)}))
            }
            "plugin_tool" => {
                let (reply, next_state, edits) = crate::pact::tool_edits(root, view, cmd)?;
                let mut result = if edits.is_empty() {
                    unchanged()?
                } else {
                    run(json!({"op":"edit","edits":edits,"playable":custom_voice(score)}))?
                };
                result["reply"] = reply;
                result["state"] = next_state;
                Ok(result)
            }
            "plugin_view" => {
                let edits = crate::pact::view_edits(root, view, cmd)?;
                if edits.is_empty() {
                    return unchanged();
                }
                run(json!({"op":"edit","edits":edits,"playable":false}))
            }
            _ => bail!("Unknown arrangement operation"),
        }
    }
}

pub(crate) fn audio_clip(
    score: &Value,
    track: Option<&str>,
    title: &str,
    file: &Import,
    song_rate: u32,
    span: Option<[u64; 2]>,
) -> Result<(String, String, Vec<Value>)> {
    let list = Playlist::read(score)?;
    let take = take_name(score, title);
    let (track, added) = match track {
        Some(track) => (track.to_owned(), vec![]),
        None => list.add_track_edits(score, None, title, NewTrack::Audio, None, None)?,
    };
    let next = music::project_edits(score, &added)?;
    let mut edits = vec![json!({"path":["takes",take],"value":file.name})];
    edits.extend(added);
    if span.is_none()
        || (!list.audio_sources.contains_key(&track)
            && !score["clips"]
                .as_object()
                .into_iter()
                .flatten()
                .any(|(_, c)| c["track"] == track))
    {
        let mut source = playlist::AudioSource::new(take.clone(), file.frames, file.rate);
        if let Some(old) = list.audio_sources.get(&track) {
            source.gain = old.gain;
            source.pan = old.pan;
            source.speed = old.speed;
            source.reverse = old.reverse;
        }
        let clock = music::Clock::new(song_rate, u64::MAX, &next)?;
        edits.extend(list.audio_source_edits(&next, &clock, &track, &source)?);
    }
    let Some(span) = span else {
        return Ok((track.clone(), track, edits));
    };
    let id = key(title, "clip", |k| score["clips"].get(k).is_some());
    edits.extend(list.audio_clip_edits(&next, &id, &track, &take, json!(span))?);
    Ok((id, track, edits))
}

#[test]
fn admitted_lane_and_picker_plans_match_the_desktop_and_public_editor() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "backing":{},
            "tape":{"kind":"audio","name":"Tape","position":0},
            "other":{"kind":"audio","name":"Other","position":1}
        },
        "playlist":{
            "rows":{"2":{"name":"Keys","mute":true,"solo":true}},
            "order":["other","tape"],
            "picker":{"audio:tape":4},
            "patterns":{"p":{"name":"P","events":{"hit":{"tick":0,"duration":240,"pitch":60,"velocity":90}}}},
            "automation":{"backing":{"gain":{"points":[[0,0.8]]}}},
            "curves":{"1":{"lane":{"points":[]}}}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let list = Playlist::read(&score)?;
    for cmd in [
        json!({"op":"lane","row":3,"color":"#51c090"}),
        json!({"op":"lane","row":2,"name":null,"mute":false}),
        json!({"op":"solo","rows":[1]}),
        json!({"op":"move_card","card":"audio:other"}),
        json!({"op":"move_card","card":"automation:/1"}),
        json!({"op":"move_card","card":"audio:tape","below":"audio:other"}),
    ] {
        assert!(ArrangementEdit::can_preview(&cmd));
        let full = ArrangementEdit::plan(&score, &clock, &cmd)?;
        assert!(!full.edits.is_empty(), "{cmd}");
        for plan in [
            ArrangementEdit::plan_verified(&score, &clock, &cmd, None)?,
            ArrangementEdit::plan_with_playlist(&score, &clock, &cmd, Some(&list))?,
        ] {
            assert_eq!(plan.edits, full.edits, "{cmd}");
            assert_eq!(plan.playable, full.playable, "{cmd}");
        }
    }
    for cmd in [
        json!({"op":"move_card","card":"midi:p"}),
        json!({"op":"move_card","card":"audio:tape","below":"automation:/1"}),
        json!({"op":"solo","rows":[0]}),
    ] {
        assert!(ArrangementEdit::plan(&score, &clock, &cmd).is_err());
        assert!(ArrangementEdit::plan_verified(&score, &clock, &cmd, None).is_err());
    }
    Ok(())
}

#[test]
fn admitted_strip_and_placement_plans_match_full_playlist_planning() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "backing":{},
            "keys":{"kind":"instrument","name":"Keys","position":0},
            "bus":{"kind":"bus","name":"Bus","position":1}
        },
        "playlist":{
            "samplers":{"keys":{}},
            "patterns":{"riff":{"name":"Riff","events":{"hit":{"tick":0,"duration":48,"pitch":60,"velocity":90}}}},
            "placements":{"verse":{"pattern":"riff","tick":960,"track":"keys","row":3}}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    for cmd in [
        json!({"op":"track","track":"backing","gain":0.35}),
        json!({"op":"track","track":"keys","pan":0.5,"mute":true}),
        json!({"op":"track","track":"keys","output":"bus"}),
        json!({"op":"move_clip","clip":"verse","tick":1920}),
        json!({"op":"move_clip","clip":"verse","tick":960}),
        json!({"op":"notes","clip":"verse","set":{"hit":{"tick":0,"duration":48,"pitch":61,"velocity":90}}}),
        json!({"op":"notes","clip":"verse","instrument":"keys","set":{"hit":{"tick":0,"duration":48,"pitch":60,"velocity":90}}}),
        json!({"op":"notes","clip":"verse","remove":["hit"],"set":{"new":{"tick":1,"duration":48,"pitch":60,"velocity":90}}}),
    ] {
        let full = ArrangementEdit::plan(&score, &clock, &cmd)?;
        let admitted = ArrangementEdit::plan_verified(&score, &clock, &cmd, None)?;
        assert_eq!(admitted.edits, full.edits);
        assert_eq!(admitted.playable, full.playable);
    }
    for cmd in [
        json!({"op":"notes","clip":"verse","remove":["unknown"]}),
        json!({"op":"notes","clip":"verse","instrument":"bus","remove":["hit"]}),
        json!({"op":"notes","clip":"midi/riff","remove":["hit"]}),
    ] {
        assert!(ArrangementEdit::plan(&score, &clock, &cmd).is_err());
        assert!(ArrangementEdit::plan_verified(&score, &clock, &cmd, None).is_err());
    }
    Ok(())
}

#[test]
fn a_rebased_clone_must_include_its_sources_current_notes() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{"piano":{"kind":"instrument","name":"Piano","position":0}},
        "playlist":{
            "samplers":{"piano":{}},
            "patterns":{"keys":{"name":"Keys","events":{
                "first":{"tick":0,"duration":240,"velocity":75,"pitch":60}
            }}},
            "placements":{"verse":{"pattern":"keys","tick":0,"track":"piano"}}
        }
    });
    let command = json!({"op":"clone_track","track":"piano","id":"another"});
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let plan = ArrangementEdit::plan(&score, &clock, &command)?;
    let mut current = json!({"rate":48000,"score":score});
    current["score"]["playlist"]["markers"] = json!({"Intro":0});
    ArrangementEdit::check_rebased(&current, &command, &plan.edits)?;
    current["score"]["playlist"]["patterns"]["keys"]["events"]["first"]["pitch"] = json!(64);
    assert!(ArrangementEdit::check_rebased(&current, &command, &plan.edits).is_err());
    Ok(())
}

#[test]
fn imported_audio_appends_to_the_arrangement_or_reuses_an_existing_row() -> Result<()> {
    let score = json!({
        "tracks":{
            "lead":{"kind":"instrument","name":"Lead","position":0},
            "vox":{"kind":"audio","name":"Vox","position":1}
        },
        "takes":{},
        "clips":{},
        "playlist":{"samplers":{"lead":{}},"order":["vox","lead"]}
    });
    let wav = |name: &str| Import {
        file: None,
        name: name.into(),
        pin: String::new(),
        frames: 200,
        rate: 48000,
    };
    let (_, id, edits) = audio_clip(
        &score,
        None,
        "Intro",
        &wav("Intro.wav"),
        48000,
        Some([0, 200]),
    )?;
    let added = music::project_edits(&score, &edits)?;
    assert_eq!(added["playlist"]["order"], json!(["vox", "lead", id]));
    let (_, _, edits) = audio_clip(
        &added,
        Some("vox"),
        "Outro",
        &wav("Outro.wav"),
        48000,
        Some([200, 400]),
    )?;
    let reused = music::project_edits(&added, &edits)?;
    assert_eq!(reused["playlist"]["order"], added["playlist"]["order"]);
    Ok(())
}

#[test]
fn new_ids_come_from_names_and_skip_taken_ones() {
    assert_eq!(key("Kick Drum", "track", |_| false), "kick-drum");
    assert_eq!(key("Pocket #2", "clip", |_| false), "pocket-2");
    assert_eq!(key("Pocket #2", "clip", |k| k == "pocket-2"), "pocket-2-2");
    assert_eq!(key("  ", "clip", |_| false), "clip");
    assert_eq!(key("gain", "effect", |k| k == "gain"), "gain-2");
}

#[test]
fn built_in_effects_fit_the_strip() -> Result<()> {
    for (kind, control) in [("gain", "Gain"), ("lowpass", "Brightness")] {
        let stereo = effect(kind, true)?;
        assert_eq!(stereo["graph"]["outputs"].as_array().unwrap().len(), 2);
        assert!(stereo["graph"]["nodes"][control]["op"] == "control");
        let mono = effect(kind, false)?;
        assert_eq!(mono["graph"]["outputs"], json!([format!("{kind}_left")]));
    }
    assert!(effect("reverb", true).is_err());
    Ok(())
}

#[test]
fn file_capable_commands_preview_their_score_only_variants() -> Result<()> {
    let mut score = json!({"tracks":{},"playlist":{"samplers":{}},"effects":{}});
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    for cmd in [
        json!({"op":"add_track","kind":"bus","id":"room"}),
        json!({"op":"add_track","kind":"audio","id":"tape"}),
        json!({"op":"add_track","kind":"instrument","id":"keys"}),
        json!({"op":"sampler","track":"keys","pitch_cents":25}),
        json!({"op":"add_effect","track":"keys","slot":1,"kind":"gain"}),
        json!({"op":"replace_effect","track":"keys","slot":1,"kind":"lowpass"}),
    ] {
        assert!(ArrangementEdit::can_preview(&cmd));
        let list = Playlist::read(&score)?;
        let preview = ArrangementEdit::plan_with_playlist(&score, &clock, &cmd, Some(&list))?;
        let planned = ArrangementEdit::plan(&score, &clock, &cmd)?;
        assert_eq!(preview.id, planned.id);
        assert_eq!(preview.edits, planned.edits);
        score = music::project_edits(&score, &preview.edits)?;
    }
    assert_eq!(score["playlist"]["samplers"]["keys"]["pitch_cents"], 25);
    assert_eq!(score["tracks"]["keys"]["effects"], json!(["lowpass"]));
    for cmd in [
        json!({"op":"add_track","kind":"instrument","file":"kick.wav"}),
        json!({"op":"sampler","track":"keys","normalize":true}),
        json!({"op":"add_effect","track":"keys","pact_file":"patch.pact"}),
        json!({"op":"link_automation","track":"keys","parameter":"sampler/normalize"}),
        json!({"op":"link_automation","track":"keys","parameter":"instrument/1"}),
    ] {
        assert!(!ArrangementEdit::can_preview(&cmd));
    }
    Ok(())
}

#[test]
fn every_playlist_operation_is_planned_or_filed_once_with_its_fields() {
    for op in PLANNED.iter().chain(FILED) {
        let twice = PLANNED.contains(op) && FILED.contains(op);
        assert!(!twice, "{op}");
    }
    for op in PLANNED.iter().chain(FILED) {
        let free = matches!(*op, "edit_patch" | "arrange" | "tempo" | "reverse_edit");
        assert_eq!(fields(op).is_some(), !free, "{op}");
    }
    for k in INSTRUMENT_FIELDS {
        assert!(fields("add_track").unwrap().contains(&k), "{k}");
        assert!(fields("instrument").unwrap().contains(&k), "{k}");
    }
}
