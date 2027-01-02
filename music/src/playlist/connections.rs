//! A cable is identified by its two endpoints. No destination is special.
use super::*;

#[derive(Default, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectionChange {
    /// An existing bus ID or Master.
    pub to: Option<String>,
    /// Create a fresh bus with this name and connect to it in the same edit.
    pub new_insert: Option<String>,
    /// Move this cable instead of creating a second path.
    pub from: Option<String>,
    pub gain: Option<f64>,
    pub pre: Option<bool>,
    pub remove: bool,
}

pub(super) fn destination(parameter: &str) -> Option<&str> {
    parameter
        .strip_prefix("output:")
        .or_else(|| parameter.strip_prefix("send:"))
}

pub(super) fn validate(
    score: &Value,
    tracks: &BTreeMap<String, Track>,
    id: &str,
    track: &Track,
) -> Result<()> {
    let Some(outputs) = &track.outputs else {
        ensure!(
            track.pre_outputs.is_empty() && track.group.is_none(),
            "Track {id} needs an outputs map"
        );
        return Ok(());
    };
    let raw = &score["tracks"][id];
    ensure!(
        ["output", "sends", "pre_sends"]
            .iter()
            .all(|k| raw.get(*k).is_none()),
        "Track {id} mixes legacy and explicit connections"
    );
    let bus = |dst: &str| tracks.get(dst).is_some_and(|t| t.kind == Kind::Bus);
    check_cables(id, outputs, &track.pre_outputs, tracks)?;
    if let Some(parent) = &track.group {
        ensure!(bus(parent), "Unknown display group {parent}");
        let mut seen = BTreeSet::from([id]);
        let mut next = Some(parent.as_str());
        while let Some(at) = next {
            ensure!(seen.insert(at), "Circular display group at {id}");
            next = tracks.get(at).and_then(Track::parent);
        }
    }
    Ok(())
}

pub(super) fn validate_pattern(
    id: &str,
    p: &Pattern,
    tracks: &BTreeMap<String, Track>,
) -> Result<()> {
    if let Some(pos) = p.graph_position {
        positions::check_position(pos)?;
    }
    if let Some(outputs) = &p.outputs {
        check_cables(&format!("midi/{id}"), outputs, &p.pre_outputs, tracks)?;
    } else {
        ensure!(
            p.pre_outputs.is_empty(),
            "MIDI clip {id} needs an outputs map"
        );
    }
    Ok(())
}

fn check_cables(
    id: &str,
    outputs: &BTreeMap<String, f64>,
    taps: &[String],
    tracks: &BTreeMap<String, Track>,
) -> Result<()> {
    let bus = |dst: &str| tracks.get(dst).is_some_and(|t| t.kind == Kind::Bus);
    for (to, gain) in outputs {
        ensure!(
            to != id && (to == "backing" || bus(to)),
            "Invalid connection from {id} to {to}"
        );
        ensure!(
            (0.0..=MAX_VOLUME).contains(gain),
            "Invalid connection level from {id} to {to}"
        );
    }
    let mut pre = BTreeSet::new();
    for to in taps {
        ensure!(
            outputs.contains_key(to) && pre.insert(to),
            "Invalid pre-fader connection from {id} to {to}"
        );
    }
    Ok(())
}

/// Add, retarget, adjust or disconnect a cable. A new insert and its first
/// incoming cable share one transaction, including all linked automation.
pub fn connect_edits(
    score: &Value,
    track: &str,
    change: &ConnectionChange,
) -> Result<(String, Vec<Value>)> {
    let key = master_key(track);
    ensure!(key != "backing", "Master has no outgoing connections");
    ensure!(
        !change.remove || (change.from.is_none() && change.gain.is_none() && change.pre.is_none()),
        "Disconnect with just a destination"
    );
    match (change.to.as_deref(), change.new_insert.as_deref()) {
        (Some(dst), None) => {
            let dst = master_key(dst);
            ensure!(dst != key, "A track can't connect to itself");
            output_key(score, dst)?;
            Ok((dst.to_owned(), cable(score, key, dst, change)?))
        }
        (None, Some(name)) => {
            ensure!(
                !change.remove,
                "Choose an existing destination to disconnect"
            );
            let list = Playlist::read(score)?;
            let (dst, mut edits) =
                list.add_track_edits(score, None, name, NewTrack::Bus, None, None)?;
            let next = crate::project_edits(score, &edits)?;
            edits.extend(cable(&next, key, &dst, change)?);
            Ok((dst, edits))
        }
        _ => bail!("Choose a destination with either to or new_insert"),
    }
}

impl Placement {
    /// Inherit the first instrument with notes for the graph and first cable
    /// edit. An empty clip falls back to its original primary, or Master.
    pub fn routing_instrument<'a>(&'a self, pattern: &'a Pattern) -> &'a str {
        pattern.routing_instrument(&self.track)
    }
}

impl Pattern {
    /// Select the same default route for an unplaced source and its clips.
    pub fn routing_instrument<'a>(&'a self, primary: &'a str) -> &'a str {
        self.instruments(primary)
            .next()
            .map_or(primary, |(id, _)| id)
    }
}

fn cable(score: &Value, key: &str, to: &str, change: &ConnectionChange) -> Result<Vec<Value>> {
    let list = Playlist::read(score)?;
    let pattern = key.strip_prefix("midi/");
    let (mut outputs, mut taps) = if let Some(id) = pattern {
        let p = list.pattern(id)?;
        let primary = list.pattern_track(id).context("Unknown MIDI pattern")?;
        p.routing(score, p.routing_instrument(primary))
    } else {
        (track_outputs(score, key), pre_outputs(score, key))
    };
    let row = pattern
        .is_none()
        .then(|| track_row(score, key))
        .transpose()?;
    let from = change.from.as_deref().map(master_key);
    let old = from.unwrap_or(to);
    if from.is_some() {
        ensure!(
            outputs.contains_key(old),
            "No connection from {key} to {old}"
        );
        ensure!(
            old == to || !outputs.contains_key(to),
            "{key} is already connected to {to}"
        );
    }
    if change.remove && !outputs.contains_key(to) {
        return Ok(vec![]);
    }
    if !change.remove && pattern.is_none() {
        ensure!(
            !Routes::read(score).would_loop(key, to),
            "Connecting {key} to {to} would make a feedback loop"
        );
    }
    if let Some(dst) = row
        .as_ref()
        .and_then(|t| t.output.as_ref().filter(|id| t.sends.contains_key(*id)))
    {
        let automated = ["send:", "output:"].iter().any(|prefix| {
            let parameter = format!("{prefix}{dst}");
            list.automation
                .get(key)
                .is_some_and(|lanes| lanes.contains_key(&parameter))
                || list.linked_curve(key, &parameter).is_some()
        });
        ensure!((old == dst && change.remove) || (!automated && !taps.contains(dst) && outputs[dst] <= MAX_VOLUME),
            "This older track has two paths to {dst}. Disconnect that pair before changing its other connections.");
    }
    let previous = outputs.remove(old);
    let was_pre = taps.remove(old);
    if !change.remove {
        let gain = change.gain.or(previous).unwrap_or(1.);
        let pre = change.pre.unwrap_or(was_pre);
        ensure!(
            (0.0..=MAX_VOLUME).contains(&gain),
            "Choose a connection level from 0 to {MAX_VOLUME}"
        );
        if old == to && previous == Some(gain) && pre == was_pre {
            return Ok(vec![]);
        }
        outputs.insert(to.into(), gain);
        if pre {
            taps.insert(to.to_owned());
        }
    }
    let mut edits = vec![];
    if let Some(id) = pattern {
        let p = &list.patterns[id];
        if p.outputs.as_ref() != Some(&outputs) {
            edits.push(json!({"path":["playlist","patterns",id,"outputs"],"value":outputs}));
        }
        if taps.iter().ne(p.pre_outputs.iter()) {
            edits.push(put_map(
                json!(["playlist", "patterns", id, "pre_outputs"]),
                json!(taps),
            ));
        }
        return Ok(edits);
    }
    let row = row.context("Missing cable source")?;
    if row.outputs.is_none() {
        for field in ["output", "sends", "pre_sends"] {
            if score["tracks"][key].get(field).is_some() {
                edits.push(json!({"path":["tracks",key,field]}));
            }
        }
        if let Some(parent) = &row.output {
            edits.push(json!({"path":["tracks",key,"group"],"value":parent}));
        }
    }
    if row.outputs.as_ref() != Some(&outputs) {
        edits.push(json!({"path":["tracks",key,"outputs"],"value":outputs}));
    }
    if taps.iter().ne(row.pre_outputs.iter()) {
        edits.push(put_map(json!(["tracks", key, "pre_outputs"]), json!(taps)));
    }
    if change.remove {
        edits.extend(list.remove_rows(score, None, |owner, parameter| {
            owner == key && destination(parameter) == Some(to)
        })?);
    } else if old != to {
        edits.extend(list.move_cable_automation(score, key, old, to)?);
    }
    Ok(edits)
}

impl Playlist {
    /// One shared instrument has a single audio stream. Validate the whole
    /// gesture so a sweep can change matching routes together in one edit.
    pub fn check_midi_routes(&self, score: &Value) -> Result<()> {
        if !self.patterns.values().any(|p| p.outputs.is_some()) {
            return Ok(());
        }
        let bar = Meter::read(score)?.bar();
        let mut voices = BTreeMap::<&str, Vec<_>>::new();
        for (id, place) in &self.placements {
            if place.mute {
                continue;
            }
            let p = self.pattern(&place.pattern)?;
            let end = place.tick.saturating_add(place.span_ticks(p, bar));
            for (instrument, _) in place.instruments(p) {
                voices
                    .entry(instrument)
                    .or_default()
                    .push((place.tick, end, id, p));
            }
        }
        for (instrument, mut clips) in voices {
            clips.sort_unstable_by_key(|&(start, _, id, _)| (start, id));
            let (_, mut until, mut last, mut previous) = clips[0];
            for &(start, end, id, pattern) in &clips[1..] {
                if start < until
                    && (pattern.outputs != previous.outputs
                        || pattern.pre_outputs != previous.pre_outputs)
                {
                    ensure!(pattern.routing(score, instrument) == previous.routing(score, instrument),
                        "{last} and {id} overlap on {instrument}. Match their outputs or use another instrument.");
                }
                if end > until {
                    (until, last, previous) = (end, id, pattern);
                }
            }
        }
        Ok(())
    }

    /// A saved lane or link can still have its original parameter name.
    /// Read, record and unlink the same control until its cable is moved.
    pub fn stored_parameter<'a>(&'a self, track: &str, parameter: &'a str) -> &'a str {
        let Some(dst) = destination(parameter) else {
            return parameter;
        };
        let owner = master_key(track);
        let alternate = if parameter.starts_with("output:") {
            format!("send:{dst}")
        } else {
            format!("output:{dst}")
        };
        if let Some((key, _)) = self
            .automation
            .get(owner)
            .and_then(|lanes| lanes.get_key_value(&alternate))
        {
            return key;
        }
        if !self.curves.is_empty() {
            let target = format!("{owner}/{alternate}");
            if let Some((key, _)) = self
                .curves
                .values()
                .find_map(|curve| curve.targets.get_key_value(&target))
            {
                return &key[owner.len() + 1..];
            }
        }
        parameter
    }

    fn move_cable_automation(
        &self,
        score: &Value,
        key: &str,
        old: &str,
        to: &str,
    ) -> Result<Vec<Value>> {
        let matches = |t: &str, p: &str| t == key && destination(p) == Some(old);
        let rename = |t: &str, p: &str| {
            if matches(t, p) {
                format!("{key}/output:{to}")
            } else {
                format!("{t}/{p}")
            }
        };
        let mut edits = self.remap_links(|t, p| Some(rename(t, p)));
        for (parameter, lane) in score["playlist"]["automation"][key]
            .as_object()
            .into_iter()
            .flatten()
        {
            if matches(key, parameter) {
                edits.push(json!({"path":["playlist","automation",key,parameter]}));
                edits.push(json!({"path":["playlist","automation",key,format!("output:{to}")],"value":lane}));
                let mut order = self.playlist_order(&track_tree(score)?);
                for id in &mut order {
                    if id.split_once('/').is_some_and(|(t, p)| matches(t, p)) {
                        *id = rename(key, parameter);
                    }
                }
                edits.extend(self.order_edit(order, None));
                edits
                    .push(self.rename_card(&format!("{key}/{parameter}"), &rename(key, parameter)));
            }
        }
        Ok(edits)
    }
}
