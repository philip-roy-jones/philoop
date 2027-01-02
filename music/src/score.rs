use crate::automation::Lane;
use crate::parameter::Mixer;
use crate::time::Clock;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(crate) type Automation = BTreeMap<String, BTreeMap<String, Arc<Lane>>>;
type NoteKey<'a> = (&'a str, Option<&'a str>, &'a str);
pub(crate) type EditedNotes<'a> = BTreeSet<NoteKey<'a>>;

/// An edit of one Playlist note or one of its fields, including a note
/// in an additional instrument part. Routing and part creation are separate.
pub fn is_note_edit(edit: &Value) -> bool {
    note_key(edit).is_some()
}

pub(crate) fn note_key(edit: &Value) -> Option<NoteKey<'_>> {
    let path = edit["path"].as_array()?;
    if path.len() < 5
        || path[0] != "playlist"
        || path[1] != "patterns"
        || !path[2..]
            .iter()
            .all(|p| p.as_str().is_some_and(crate::playlist::valid_id))
        || crate::playlist::generated(path[2].as_str()?)
    {
        return None;
    }
    let (part, event) = match path[3].as_str()? {
        "events" => (None, 4),
        "parts" if crate::playlist::valid_track_id(path[4].as_str()?) => {
            (Some(path[4].as_str()?), 5)
        }
        _ => return None,
    };
    let valid = path.len() == event + 1
        || (path.len() == event + 2
            && matches!(
                path[event + 1].as_str(),
                Some(
                    "tick"
                        | "duration"
                        | "pitch"
                        | "velocity"
                        | "pan"
                        | "mute"
                        | "fine_pitch"
                        | "release"
                        | "color"
                )
            ));
    valid.then_some((path[2].as_str()?, part, path.get(event)?.as_str()?))
}

/// Retain the other generated hits only when every edited note keeps
/// its timing and audibility. Cuts can change another instrument's tail.
pub(crate) fn unchanged_timing<'a>(
    before: &Value,
    after: &Value,
    edits: &'a [Value],
) -> Option<EditedNotes<'a>> {
    if before["tracks"]
        .as_object()?
        .values()
        .any(|t| t.get("cut_self").is_some() || t.get("cut_by").is_some())
    {
        return None;
    }
    edits
        .iter()
        .map(|edit| {
            let key @ (pattern, part, event) = note_key(edit)?;
            let note = |raw: &Value| {
                let p = &raw["playlist"]["patterns"][pattern];
                let row = match part {
                    Some(instrument) => &p["parts"][instrument][event],
                    None => &p["events"][event],
                };
                Some((
                    row["tick"].as_u64()?,
                    row["duration"].as_u64()?,
                    row["mute"] == true,
                ))
            };
            (note(before)? == note(after)?).then_some(key)
        })
        .collect()
}

pub(crate) fn automation_frames(
    lanes: BTreeMap<String, BTreeMap<String, Lane>>,
    clock: &Clock,
) -> Result<Automation> {
    let mut result = Automation::new();
    if lanes.is_empty() {
        return Ok(result);
    }
    let tempos = clock.tempo_changes();
    for (track, params) in lanes {
        for (param, mut lane) in params {
            if !lane.active() {
                continue;
            }
            lane.clips.clear();
            let mut points = Vec::with_capacity(lane.points.len());
            let mut changes = tempos.iter().skip(1).peekable();
            let mut bends = BTreeMap::new();
            let mut push = |frame, value, amount| {
                if let Some((start, last)) = points.last_mut() {
                    if *start == frame {
                        *last = value;
                        return;
                    }
                    if amount != 0. {
                        bends.insert(*start, amount);
                    }
                }
                points.push((frame, value));
            };
            if let Some(&(tick, value)) = lane.points.first() {
                push(clock.tick_frame(tick)?, value, 0.);
            }
            for pair in lane.points.windows(2) {
                let (start, from) = pair[0];
                let (tick, value) = pair[1];
                let bend = lane.bends.get(&start).copied().unwrap_or_default();
                let mut previous = 0.;
                if lane.mode == crate::automation::Mode::Linear {
                    while let Some(&&(frame, _, beat)) = changes.peek() {
                        let at = beat * crate::playlist::PPQ as f64;
                        if at >= tick as f64 {
                            break;
                        }
                        if at > start as f64 {
                            let fraction = (at - start as f64) / (tick - start) as f64;
                            let progress =
                                philoop_engine::automation::bend_fraction(fraction, bend);
                            push(
                                frame,
                                from + (value - from) * progress,
                                (fraction - previous) * bend,
                            );
                            previous = fraction;
                        }
                        changes.next();
                    }
                }
                push(clock.tick_frame(tick)?, value, (1. - previous) * bend);
            }
            lane.points = points;
            lane.bends = bends;
            let param = match param.strip_prefix("send:") {
                Some(dst) => Mixer::Output(dst).key(),
                None => param,
            };
            result
                .entry(track.clone())
                .or_default()
                .insert(param, Arc::new(lane));
        }
    }
    Ok(result)
}

#[test]
fn automation_preserves_beat_slopes_through_tempo_changes() -> Result<()> {
    let clock = Clock::new(48000, 96000, &json!({"tempo":[[0,120],[1,60]]}))?;
    let params = serde_json::from_value(json!({"backing":{
        "gain":{"points":[[0,0.0],[1920,1.0]]},
        "send:bus":{"points":[[0,0.0],[1920,1.0]],"bends":{"0":0.75}},
        "pan":{"mode":"step","points":[[0,0.0],[1920,1.0]]}
    }}))?;
    let lanes = automation_frames(params, &clock)?;
    assert_eq!(
        lanes["backing"]["gain"].points,
        [(0, 0.), (24000, 0.5), (72000, 1.)]
    );
    assert_eq!(lanes["backing"]["gain"].value(48000), Some(0.75));
    let curved = &lanes["backing"]["output:bus"];
    assert_eq!(curved.bends, BTreeMap::from([(0, 0.375), (24000, 0.375)]));
    for (frame, fraction) in [(12000, 0.25), (24000, 0.5), (48000, 0.75)] {
        let expected = philoop_engine::automation::bend_fraction(fraction, 0.75);
        assert!((curved.value(frame).unwrap() - expected).abs() < 1e-12);
    }
    assert_eq!(lanes["backing"]["pan"].points, [(0, 0.), (72000, 1.)]);
    Ok(())
}

pub type Keys = BTreeSet<(String, String)>;

fn mix_field(key: &str) -> bool {
    matches!(
        key,
        "gain" | "pan" | "mute" | "solo" | "name" | "color" | "separator" | "stereo_sep"
    )
}
pub(crate) fn track_field(key: &str, playlist: bool) -> bool {
    mix_field(key)
        || matches!(
            key,
            "effects" | "fx_enabled" | "swap_stereo" | "invert_phase" | "delay_samples" | "eq"
        )
        || if playlist {
            matches!(
                key,
                "kind"
                    | "position"
                    | "insert"
                    | "folded"
                    | "output"
                    | "sends"
                    | "pre_sends"
                    | "outputs"
                    | "pre_outputs"
                    | "group"
                    | "cut_self"
                    | "cut_by"
                    | "swing_mix"
            )
        } else {
            key == "instruments"
        }
}
#[derive(Debug)]
pub(crate) struct LayoutConflict(String);
impl std::fmt::Display for LayoutConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "channel layout conflict: {}", self.0)
    }
}
impl std::error::Error for LayoutConflict {}

struct Layout {
    rules: Value,
    counts: BTreeMap<String, BTreeMap<u64, usize>>,
    dirty: BTreeSet<String>,
    invalid: BTreeMap<String, String>,
}

impl Layout {
    fn new(rules: Value, raw: &Value) -> Result<Self> {
        let mut counts = BTreeMap::new();
        for (key, track) in rules["tracks"].as_object().context("missing layout")? {
            let mut widths = BTreeMap::new();
            for w in track["fixed"].as_array().context("source channels")? {
                *widths
                    .entry(w.as_u64().context("source width")?)
                    .or_default() += 1;
            }
            counts.insert(key.clone(), widths);
        }
        let mut layout = Self {
            rules,
            dirty: counts.keys().cloned().collect(),
            counts,
            invalid: BTreeMap::new(),
        };
        for clip in raw["clips"]
            .as_object()
            .into_iter()
            .flat_map(|clips| clips.values())
        {
            if let Some((key, width)) = layout.route(clip) {
                *layout
                    .counts
                    .get_mut(&key)
                    .unwrap()
                    .entry(width)
                    .or_default() += 1;
            }
        }
        layout.refresh();
        Ok(layout)
    }
    fn route(&self, clip: &Value) -> Option<(String, u64)> {
        if clip["sampler"] == true {
            return None;
        }
        let key = clip["track"].as_str().unwrap_or("backing");
        let width = self.rules["takes"][clip["take"].as_str()?].as_u64()?;
        self.counts
            .contains_key(key)
            .then(|| (key.to_owned(), width))
    }
    fn change(&mut self, old: Option<(String, u64)>, clip: &Value) {
        let new = self.route(clip);
        if old == new {
            return;
        }
        if let Some((key, width)) = old {
            let counts = self.counts.get_mut(&key).unwrap();
            let n = counts.get_mut(&width).unwrap();
            *n -= 1;
            if *n == 0 {
                counts.remove(&width);
            }
            self.dirty.insert(key);
        }
        if let Some((key, width)) = new {
            *self.counts.get_mut(&key).unwrap().entry(width).or_default() += 1;
            self.dirty.insert(key);
        }
    }
    fn refresh(&mut self) {
        for key in std::mem::take(&mut self.dirty) {
            if let Some(error) = self.error(&key) {
                self.invalid.insert(key, error);
            } else {
                self.invalid.remove(&key);
            }
        }
    }
    fn error(&self, key: &str) -> Option<String> {
        let counts = &self.counts[key];
        let mut wide = counts.range(2..);
        let width = wide
            .next()
            .or_else(|| counts.first_key_value())
            .map_or(2, |(w, _)| *w);
        if wide.next().is_some() {
            return Some(format!(
                "score/source/{key}: mix expects matched channels or mono"
            ));
        }
        self.rules["tracks"][key]["errors"][width.to_string()]
            .as_str()
            .map(str::to_owned)
    }
}

/// Time-varying routing is applied after the shared instrument processor.
/// A destination can take pre-fader audio in one clip and post-fader in another.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum TapKind {
    Track,
    LegacyDry,
    Pattern(bool),
}

pub(crate) struct OutputTap {
    pub dst: String,
    pub pre: bool,
    pub gain: f64,
    pub kind: TapKind,
    pub gate: Option<Arc<Lane>>,
}

#[derive(PartialEq)]
struct PatternOutputs {
    inherit: Arc<Lane>,
    levels: BTreeMap<(String, bool), Arc<Lane>>,
}

impl PatternOutputs {
    fn compile(raw: &Value, clock: &Clock) -> Result<BTreeMap<String, Self>> {
        use crate::automation::Mode;
        use crate::mixer::{has_pattern_outputs, pattern_timeline};
        let mut result = BTreeMap::new();
        if !has_pattern_outputs(raw) {
            return Ok(result);
        }
        let list = crate::playlist::Playlist::playing(raw)?;
        let step = |initial| Lane {
            mode: Mode::Step,
            points: vec![(0, initial)],
            ..Default::default()
        };
        for (id, changes) in pattern_timeline(&list) {
            let mut inherit = step(1.);
            let mut levels = BTreeMap::<(&str, bool), Lane>::new();
            let mut previous = BTreeMap::new();
            for (tick, pattern) in changes {
                let at = clock.tick_frame(tick)?;
                let inherited = if pattern.outputs.is_none() { 1. } else { 0. };
                if inherit.points.last().unwrap().1 != inherited {
                    inherit.set(at, inherited);
                }
                let active: BTreeMap<_, _> = pattern
                    .outputs
                    .iter()
                    .flatten()
                    .map(|(dst, gain)| ((dst.as_str(), pattern.pre_outputs.contains(dst)), *gain))
                    .collect();
                for key in previous.keys().filter(|k| !active.contains_key(*k)) {
                    levels.get_mut(key).unwrap().set(at, 0.);
                }
                for (&key, &gain) in &active {
                    if previous.get(&key) != Some(&gain) {
                        levels.entry(key).or_insert_with(|| step(0.)).set(at, gain);
                    }
                }
                previous = active;
            }
            let levels = levels
                .into_iter()
                .map(|((dst, pre), lane)| ((dst.to_owned(), pre), Arc::new(lane)))
                .collect();
            result.insert(
                id.to_owned(),
                Self {
                    inherit: Arc::new(inherit),
                    levels,
                },
            );
        }
        Ok(result)
    }

    fn inherited(&self) -> bool {
        self.inherit.points.len() > 1 || self.inherit.points[0].1 != 0.
    }
}

pub struct Score {
    pub(crate) rides: crate::rides::Rides,
    pub(crate) automation: Automation,
    pattern_outputs: BTreeMap<String, PatternOutputs>,
    pub(crate) sampler_notes: crate::playlist::SamplerNotes,
    pub(crate) placement_spans: BTreeMap<String, u64>,
    pub(crate) authored_events: crate::length::Authored,
    pub(crate) pending_spans: bool,
    pub raw: Value,
    pub(crate) omitted_maps: [bool; 2],
    pub rate: u32,
    /// The end of the song: the first bar line after its content.
    pub frames: u64,
    pub(crate) floor: u64,
    pub clock: Clock,
    pub files: Value,
    pub backing: Value,
    pub output: String,
    clip_inputs: Value,
    /// The tracks a solo elsewhere silences, with their pre-fader sends.
    pub silenced: BTreeSet<String>,
    /// Project panning law (Circular default for Playlist songs, Triangular for plain scores).
    pub pan_law: crate::mixer::PanLaw,
    pub(crate) lanes: crate::playlist::Lanes,
    /// Muted placements whose sampler rows are still in the prepared schedule.
    pub(crate) gated: BTreeSet<String>,
    pub(crate) muted_clips: BTreeSet<String>,
    layout: Layout,
}

/// Match the v1 seal. Decimal and exponent tokens are binary64, integers
/// retain their exact spelling. A float and an integer are distinct.
pub(crate) fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Number(x)), Some(Value::Number(y))) if x != y => {
            let float = |n: &serde_json::Number| n.as_str().contains(['.', 'e', 'E']);
            float(x)
                && float(y)
                && x.as_f64()
                    .zip(y.as_f64())
                    .is_some_and(|(x, y)| x.to_bits() == y.to_bits())
        }
        (Some(Value::Array(x)), Some(Value::Array(y))) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(Some(a), Some(b)))
        }
        (Some(Value::Object(x)), Some(Value::Object(y))) => {
            x.len() == y.len() && x.iter().all(|(k, a)| same(Some(a), y.get(k)))
        }
        _ => a == b,
    }
}

fn hears_meter(raw: &Value) -> bool {
    ["instruments", "effects"].iter().any(|kind| {
        raw[kind]
            .as_object()
            .is_some_and(|rows| rows.values().any(|row| row["op"] == "pact"))
    })
}

pub(crate) fn visual(e: &Value) -> bool {
    let Some(p) = e["path"].as_array() else {
        return false;
    };
    if !p.iter().all(Value::is_string) {
        return false;
    }
    let seg = |i: usize| p.get(i).and_then(Value::as_str);
    match (seg(0), seg(1), p.len()) {
        (Some("playlist"), Some("order"), 2) | (Some("playlist"), Some("picker"), 3) => true,
        (Some("playlist"), Some("markers" | "graph_positions"), 2..=3) => true,
        (Some("playlist"), Some("patterns" | "rows"), 4) => {
            matches!(seg(3), Some("name" | "color"))
        }
        (Some("playlist"), Some("placements"), 4) => seg(3) == Some("row"),
        (Some("clips"), Some(_), 3) => seg(2) == Some("row"),
        (Some("tracks"), Some(id), 3) => {
            id != "backing" && matches!(seg(2), Some("position" | "folded"))
        }
        (Some("instruments" | "effects"), Some(_), 3) => seg(2) == Some("view"),
        _ => false,
    }
}

/// Display-only edits that can silence a clip, or let it play, while any lane
/// is silent. Audio clips that change lanes update in place instead.
pub(crate) fn changes_lane(e: &Value) -> bool {
    let p = &e["path"];
    p[0] == "playlist" && (p[1] == "order" || (p[1] == "placements" && p[3] == "row"))
        || p[0] == "tracks" && p[2] == "position"
}

pub(crate) fn routing(e: &Value) -> bool {
    let p = &e["path"];
    (p[0] == "tracks"
        && p[2] == "effects"
        && p[1].is_string()
        && p.as_array().is_some_and(|a| a.len() == 3))
        || (p[0] == "playlist"
            && p[1] == "bypassed"
            && p.as_array()
                .is_some_and(|a| a.len() == 2 || (a.len() == 3 && a[2].is_string())))
}

pub fn supported(e: &Value) -> bool {
    let Some(p) = e["path"].as_array() else {
        return false;
    };
    if !(2..=3).contains(&p.len()) || !p.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
        return false;
    }
    match p[0].as_str().unwrap() {
        "tracks" if p.len() == 2 => {
            p[1] == "backing"
                && e.get("value").is_none_or(|v| {
                    v.as_object()
                        .is_some_and(|row| row.keys().all(|k| mix_field(k)))
                })
        }
        "tracks" => mix_field(p[2].as_str().unwrap()),
        "clips" | "notes" => true,
        _ => false,
    }
}

fn number(v: Option<&Value>, default: f64) -> Result<f64> {
    v.map_or(Ok(default), |x| {
        x.as_f64()
            .filter(|n| n.is_finite())
            .context("expected finite number")
    })
}
fn integer(v: Option<&Value>, default: u64) -> Result<u64> {
    v.map_or(Ok(default), |x| {
        x.as_u64().context("expected nonnegative integer")
    })
}

pub(crate) fn validate_track(raw: &Value, id: &str, v: &Value) -> Result<()> {
    v.as_object().context("expected object")?;
    ensure!(
        v.get("name").is_none_or(Value::is_string)
            && ["mute", "solo"]
                .iter()
                .all(|k| v.get(k).is_none_or(Value::is_boolean)),
        "invalid track fields"
    );
    let top = if raw["playlist"].is_object() {
        crate::mixer::MAX_VOLUME
    } else {
        f32::MAX as f64
    };
    ensure!(
        (0.0..=top).contains(&number(v.get("gain"), 1.)?) && number(v.get("pan"), 0.)?.abs() <= 1.,
        "invalid gain or pan"
    );
    crate::mixer::validate_track_dsp(raw, id, v)
}

impl Score {
    /// Continuous lanes retain future points because they determine the
    /// current slope. Only steps can stop at the render boundary.
    pub(crate) fn device_automation(&self, kind: &str, id: &str, end: u64) -> Value {
        let spec = &self.raw[kind][id];
        let mut out = if spec["op"] == "pact" {
            spec["automation"].clone()
        } else {
            Value::Null
        };
        if !out.is_null() && !out.is_object() {
            return out;
        }
        for (track, lanes) in &self.automation {
            for (name, lane) in lanes {
                let Some((group, node, key)) = crate::automation::device_target(track, name) else {
                    continue;
                };
                if group == kind && node == id {
                    if lane.mode == crate::automation::Mode::Linear {
                        out[key] = crate::arrange::curve(lane);
                        continue;
                    }
                    let count = lane.points.partition_point(|p| p.0 < end);
                    out[key] = if count == 0 {
                        json!({"mode":"step", "points":[[0,lane.points[0].1]]})
                    } else {
                        json!({"mode":"step", "points":&lane.points[..count]})
                    };
                }
            }
        }
        out
    }

    fn strip_generated(&self, score: &mut Value) {
        if score.get("playlist").is_some() {
            for (kind, absent) in ["notes", "clips"].into_iter().zip(self.omitted_maps) {
                if let Some(rows) = score.get_mut(kind).and_then(Value::as_object_mut) {
                    rows.retain(|key, _| !crate::playlist::generated(key));
                    if absent && rows.is_empty() {
                        score.as_object_mut().unwrap().remove(kind);
                    }
                }
            }
        }
    }

    pub fn authored(&self) -> Value {
        if self.raw.get("playlist").is_none() {
            return self.raw.clone();
        }
        let mut authored = json!({});
        for (kind, value) in self.raw.as_object().unwrap() {
            let absent = match kind.as_str() {
                "notes" => self.omitted_maps[0],
                "clips" => self.omitted_maps[1],
                _ => {
                    authored[kind] = value.clone();
                    continue;
                }
            };
            if let Some(rows) = value.as_object() {
                let rows: serde_json::Map<_, _> = rows
                    .iter()
                    .filter(|(id, _)| !crate::playlist::generated(id))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !absent || !rows.is_empty() {
                    authored[kind] = Value::Object(rows);
                }
            } else {
                authored[kind] = value.clone();
            }
        }
        authored
    }

    pub(crate) fn preview_edits(&self, edits: &[Value]) -> Result<Self> {
        if edits.iter().all(is_note_edit) {
            return self.preview_notes(edits);
        }
        ensure!(self.raw["playlist"].is_object(), "Expected a Playlist");
        let raw = crate::workspace::apply_to_copy(&self.raw, self.authored(), edits)?;
        ensure!(raw["playlist"].is_object(), "Expected a Playlist");
        for kind in ["instruments", "effects"] {
            for (_, spec) in crate::arrange::rows(&raw, kind)? {
                for (_, name) in crate::arrange::rows(spec, "files")? {
                    let name = name.as_str().context("file name")?;
                    ensure!(self.files.get(name).is_some(), "Waiting for verified media");
                }
            }
        }
        let frames = crate::length::end(&raw, self.rate, self.floor)?;
        let layout = crate::workspace::layout::draft_layout(
            &raw,
            &self.backing,
            &self.raw,
            &self.layout.rules,
        )?;
        let mut data = self.metadata(frames);
        data["layout"] = layout;
        data["score"] = raw;
        let next = Self::load(data)?;
        next.validate_layout()?;
        for kind in ["instruments", "effects"] {
            for (id, spec) in crate::arrange::rows(&next.raw, kind)? {
                if spec["op"] == "patch" && *spec != self.raw[kind][id] {
                    crate::audio::patch(spec, &next)?;
                }
            }
        }
        for (id, _) in self.clip_inputs.as_object().into_iter().flatten() {
            ensure!(
                next.raw["clips"].get(id).is_some(),
                "clip {id} is routed directly by the project"
            );
        }
        for kind in ["notes", "clips"] {
            for (id, _) in crate::arrange::rows(&next.raw, kind)? {
                if !crate::playlist::generated(id) {
                    next.validate(kind, id)?;
                }
            }
        }
        Ok(next)
    }

    pub(crate) fn preview_notes(&self, edits: &[Value]) -> Result<Self> {
        ensure!(
            self.raw.get("playlist").is_some()
                && !edits.is_empty()
                && edits.iter().all(is_note_edit),
            "Expected Playlist note edits"
        );
        let mut raw = crate::project_edits(&self.raw, edits)?;
        let next = if let Some(only) = unchanged_timing(&self.raw, &raw, edits)
            .filter(|_| !self.pending_spans && self.gated.is_empty())
        {
            self.with_score(raw, self.frames, Some(&only))?
        } else {
            self.strip_generated(&mut raw);
            let frames = crate::length::end(&raw, self.rate, self.floor)?;
            self.with_score(raw, frames, None)?
        };
        next.validate_layout()?;
        Ok(next)
    }

    fn metadata(&self, frames: u64) -> Value {
        json!({
            "rate":self.rate,"frames":frames,"floor":self.floor,
            "output":self.output,"files":self.files,"backing":self.backing,
            "clip_inputs":self.clip_inputs
        })
    }

    fn with_score(&self, raw: Value, frames: u64, only: Option<&EditedNotes<'_>>) -> Result<Self> {
        let mut data = self.metadata(frames);
        data["layout"] = self.layout.rules.clone();
        data["score"] = raw;
        Self::load_with_notes(data, only.map(|ids| (self, ids)), BTreeSet::new())
    }

    pub fn load(data: Value) -> Result<Self> {
        Self::load_with_notes(data, None, BTreeSet::new())
    }

    /// Prepare muted sampler placements on open when they can be safely
    /// switched. A bad dormant trigger must never prevent a song opening.
    pub(crate) fn load_for_playback(data: Value) -> Result<Self> {
        let gated = crate::playlist::preview::initial_gates(&data["score"])?;
        if gated.is_empty() {
            return Self::load(data);
        }
        Self::load_with_notes(data.clone(), None, gated).or_else(|_| Self::load(data))
    }

    fn load_with_notes(
        mut data: Value,
        update: Option<(&Self, &EditedNotes<'_>)>,
        gated: BTreeSet<String>,
    ) -> Result<Self> {
        let mut raw = data["score"].take();
        let rate = data["rate"].as_u64().context("rate")?.try_into()?;
        let frames = data["frames"].as_u64().context("frames")?;
        let floor = data["floor"].as_u64().unwrap_or(1);
        let clock = Clock::new(rate, frames, &raw)?;
        let (omitted_maps, mut sampler_notes) = match update {
            Some((old, _)) => (old.omitted_maps, old.sampler_notes.clone()),
            None => (
                ["notes", "clips"].map(|k| raw.get(k).is_none()),
                Default::default(),
            ),
        };
        let authored_events = crate::length::Authored::read(&raw)?;
        let mut placement_spans = BTreeMap::new();
        let (lanes, muted_clips, automation) = crate::playlist::expand(
            &mut raw,
            &clock,
            frames,
            &mut sampler_notes,
            &mut placement_spans,
            update.map(|(_, ids)| ids),
            &gated,
        )?;
        let pattern_outputs = PatternOutputs::compile(&raw, &clock)?;
        let silenced = crate::mixer::silenced(&raw);
        let pan_law = if raw.get("playlist").is_some() {
            raw["playlist"]
                .get("pan_law")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or(crate::mixer::PanLaw::Circular)
        } else {
            crate::mixer::PanLaw::Triangular
        };
        Ok(Self {
            rides: Default::default(),
            automation,
            pattern_outputs,
            sampler_notes,
            placement_spans,
            authored_events,
            pending_spans: false,
            omitted_maps,
            layout: Layout::new(data["layout"].take(), &raw)?,
            raw,
            rate,
            frames,
            floor,
            clock,
            files: data["files"].take(),
            backing: data["backing"].take(),
            clip_inputs: data["clip_inputs"].take(),
            output: data["output"].as_str().context("output")?.into(),
            silenced,
            pan_law,
            lanes,
            gated,
            muted_clips,
        })
    }
    /// The last frame playback and rendering can reach, past any end.
    /// Prepared audio keeps it, so moving the end never rebuilds playback.
    pub fn horizon(&self) -> u64 {
        crate::length::horizon(self.rate)
    }
    fn fit_length(&mut self) -> Result<()> {
        let frames = crate::length::end(&self.raw, self.rate, self.floor)?;
        if frames != self.frames {
            let mut next = self.with_score(self.authored(), frames, None)?;
            next.rides = std::mem::take(&mut self.rides);
            *self = next;
        }
        Ok(())
    }

    pub fn validate_layout(&self) -> Result<()> {
        if let Some((_, msg)) = self.layout.invalid.first_key_value() {
            return Err(LayoutConflict(msg.clone()).into());
        }
        Ok(())
    }

    pub(crate) fn import_layout(&mut self, mut data: Value) -> Result<()> {
        self.layout = Layout::new(data["layout"].take(), &self.raw)?;
        self.files = data["files"].take();
        self.backing = data["backing"].take();
        self.clip_inputs = data["clip_inputs"].take();
        self.output = data["output"].as_str().context("output")?.into();
        Ok(())
    }

    pub(crate) fn clip<'a>(&'a self, v: &'a Value) -> Result<Clip<'a>> {
        self.clip_at(v, self.span(&v["span"])?)
    }

    fn clip_at<'a>(&'a self, v: &'a Value, span: [u64; 2]) -> Result<Clip<'a>> {
        Ok(Clip {
            track: v["track"].as_str().unwrap_or("backing"),
            file: self.raw["takes"][v["take"].as_str().context("take")?]
                .as_str()
                .context("media")?,
            span,
            fades: [
                v["fade_in"].as_u64().unwrap_or(0),
                v["fade_out"].as_u64().unwrap_or(0),
            ],
            offset: v["offset"].as_u64().unwrap_or(0),
            gain: v.get("gain").cloned().unwrap_or(json!(1)),
            balance: self.pan_balance(v),
        })
    }

    pub(crate) fn pan_balance(&self, row: &Value) -> [f32; 2] {
        let p = row["pan"].as_f64().unwrap_or_default();
        self.pan_law.balance(p).map(|v| v as f32)
    }

    pub(crate) fn effective_track_dsp(&self, id: &str) -> Value {
        let mut row = self.raw["tracks"]
            .get(id)
            .cloned()
            .unwrap_or_else(|| json!({}));
        let Some(obj) = row.as_object_mut() else {
            return row;
        };
        let base_sep = obj.get("stereo_sep").and_then(Value::as_f64).unwrap_or(0.0);
        let sep = self.rides.level("tracks", id, "stereo_sep", base_sep);
        if sep != base_sep {
            obj.insert("stereo_sep".into(), json!(sep.clamp(-1.0, 1.0)));
        }
        if let Ok(mut bands) = crate::mixer::track_eq(&Value::Object(obj.clone())) {
            let mut changed = false;
            for (i, b) in bands.iter_mut().enumerate() {
                let db = self
                    .rides
                    .level("dsp", id, &format!("{i}.db"), b.db)
                    .clamp(-crate::mixer::EQ_MAX_DB, crate::mixer::EQ_MAX_DB);
                let hz = self
                    .rides
                    .level("dsp", id, &format!("{i}.hz"), b.hz)
                    .clamp(crate::mixer::EQ_MIN_HZ, crate::mixer::EQ_MAX_HZ);
                let width = self
                    .rides
                    .level("dsp", id, &format!("{i}.width"), b.width)
                    .clamp(0.0, 1.0);
                if db != b.db || hz != b.hz || width != b.width {
                    b.db = db;
                    b.hz = hz;
                    b.width = width;
                    changed = true;
                }
            }
            if changed {
                obj.insert("eq".into(), json!(bands));
            }
        }
        row
    }

    pub(crate) fn fx_mix(&self, fx_id: &str) -> f32 {
        let base = self.raw["playlist"]["fx"][fx_id]["mix"]
            .as_f64()
            .unwrap_or(1.0);
        self.rides
            .level("fx_mix", fx_id, "mix", base)
            .clamp(0.0, 1.0) as f32
    }

    pub(crate) fn effective_send_gain(&self, src: &str, dst: &str, base: f64) -> f32 {
        self.rides.level("sends", src, dst, base).max(0.0) as f32
    }

    /// Keep the original parallel path untouched on tracks without MIDI overrides.
    pub(crate) fn parallel_dry(&self, id: &str) -> Option<&str> {
        if self.pattern_outputs.contains_key(id) {
            None
        } else {
            crate::mixer::parallel_dry(&self.raw, id)
        }
    }

    pub(crate) fn output_taps(&self, id: &str) -> Vec<OutputTap> {
        let schedule = self.pattern_outputs.get(id);
        let mut taps = vec![];
        if schedule.is_none_or(PatternOutputs::inherited) {
            let pre = crate::mixer::pre_outputs(&self.raw, id);
            let gate = schedule.map(|s| s.inherit.clone());
            if let (Some(_), Some(dst)) = (schedule, crate::mixer::parallel_dry(&self.raw, id)) {
                taps.push(OutputTap {
                    dst: dst.into(),
                    pre: false,
                    gain: 1.,
                    kind: TapKind::LegacyDry,
                    gate: gate.clone(),
                });
            }
            for (dst, gain) in crate::mixer::controlled_outputs(&self.raw, id) {
                taps.push(OutputTap {
                    pre: pre.contains(&dst),
                    dst,
                    gain,
                    kind: TapKind::Track,
                    gate: gate.clone(),
                });
            }
        }
        if let Some(schedule) = schedule {
            for ((dst, pre), level) in &schedule.levels {
                taps.push(OutputTap {
                    dst: dst.clone(),
                    pre: *pre,
                    gain: 1.,
                    kind: TapKind::Pattern(*pre),
                    gate: Some(level.clone()),
                });
            }
        }
        taps
    }

    /// An automated implicit Master connection also needs a controlled tap.
    pub(crate) fn routed(&self) -> bool {
        self.raw["playlist"].is_object()
            && (crate::mixer::routed(&self.raw)
                || self.automation.values().any(|lanes| {
                    lanes
                        .keys()
                        .any(|key| matches!(Mixer::parse(key), Some(Mixer::Output(_))))
                }))
    }

    pub(crate) fn pre_send_gain(&self, src: &str, dst: &str, base: f64) -> f32 {
        if self.silent(src) {
            0.0
        } else {
            self.effective_send_gain(src, dst, base)
        }
    }

    pub fn span(&self, v: &Value) -> Result<[u64; 2]> {
        self.clock.span(&self.raw, v)
    }
    /// Whether a track's fader and pre-fader sends are silent: it is muted
    /// or a solo silences it. Master is never silenced by a solo.
    pub fn silent(&self, id: &str) -> bool {
        self.silenced.contains(id)
            || (self.raw["tracks"][id]["mute"] == true
                && !self
                    .automation
                    .get(id)
                    .is_some_and(|lanes| lanes.contains_key("mute")))
    }

    /// A bypass envelope controls the signal, so the device must stay in
    /// its slot even when its manual state is bypassed.
    pub(crate) fn active_effects(&self, id: &str) -> Vec<&str> {
        let mut effects: Vec<_> = self.raw["tracks"][id]["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if let Some(lanes) = self.automation.get(id) {
            let mut restore: Vec<_> = lanes
                .keys()
                .filter_map(|name| {
                    let crate::parameter::Mixer::Slot(key, crate::parameter::Slot::Bypass) =
                        crate::parameter::Mixer::parse(name)?
                    else {
                        return None;
                    };
                    let at = &self.raw["playlist"]["bypassed"][key];
                    let slot = self.raw["playlist"]["fx"][key]["slot"]
                        .as_u64()
                        .unwrap_or_default();
                    (at[0] == id).then_some((at[1].as_u64()? as usize, slot, key))
                })
                .collect();
            restore.sort_unstable();
            for (index, _, key) in restore.into_iter().rev() {
                effects.insert(index.min(effects.len()), key);
            }
        }
        effects
    }
    /// One balance law for both playback and the exported patch. Keep the
    /// number type for the batch graph because it participates in v1 seals.
    pub fn balance(&self, id: &str) -> [(f64, bool); 2] {
        let t = &self.raw["tracks"][id];
        let muted = self.silent(id);
        let gain = if muted {
            0.
        } else {
            self.rides
                .level("tracks", id, "gain", t["gain"].as_f64().unwrap_or(1.))
        };
        let integer = muted || t.get("gain").is_none_or(Value::is_i64);
        let pan = self
            .rides
            .level("tracks", id, "pan", t["pan"].as_f64().unwrap_or(0.));
        let sides = self.pan_law.balance(pan);
        let tri_int = self.pan_law == crate::mixer::PanLaw::Triangular && t["pan"].is_i64();
        sides.map(|side| (gain * side, integer && (side == 1.0 || tri_int)))
    }
    pub fn track_ids(&self) -> BTreeSet<&str> {
        let mut ids = BTreeSet::from(["backing"]);
        if let Some(map) = self.raw["tracks"].as_object() {
            ids.extend(map.keys().map(String::as_str));
        }
        ids
    }
    pub fn levels(&self, id: &str) -> [f32; 2] {
        self.balance(id).map(|(value, _)| value as f32)
    }
    pub(crate) fn sampler_level(&self, id: &str) -> [f32; 2] {
        if self.raw["playlist"]["samplers"][id]["invert_phase"] == true {
            [-1.; 2]
        } else {
            [1.; 2]
        }
    }

    /// Verified snapshots may contain expanded Playlist edits outside
    /// the small leaf-edit vocabulary. Diff only when the complete routing,
    /// clock, processors and media still describe the prepared graph.
    pub(crate) fn event_changes(&self, next: &Self) -> Option<Keys> {
        if !self.gated.is_empty()
            || !next.gated.is_empty()
            || self.rate != next.rate
            || self.pan_law != next.pan_law
            || self.files != next.files
            || self.backing != next.backing
            || self.output != next.output
            || self.clip_inputs != next.clip_inputs
            || self.layout.rules["takes"] != next.layout.rules["takes"]
        {
            return None;
        }
        let playlist = self.raw["playlist"].is_object() && next.raw["playlist"].is_object();
        let mut keys = Keys::new();
        for kind in ["instruments", "effects"] {
            let old = &self.raw[kind];
            let new = &next.raw[kind];
            if old == new {
                continue;
            }
            for id in old
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| k)
                .chain(new.as_object().into_iter().flatten().map(|(k, _)| k))
            {
                let (a, b) = (&old[id], &new[id]);
                if a == b {
                    continue;
                }
                if a["op"] == "pact"
                    && b["op"] == "pact"
                    && a.as_object()?.keys().chain(b.as_object()?.keys()).all(|k| {
                        matches!(k.as_str(), "state" | "params" | "view" | "preset")
                            || a.get(k) == b.get(k)
                    })
                {
                    keys.insert((kind.to_owned(), id.clone()));
                } else if kind == "instruments" || !playlist {
                    return None;
                }
            }
        }
        for key in self
            .raw
            .as_object()?
            .keys()
            .chain(next.raw.as_object()?.keys())
        {
            let shown = match key.as_str() {
                "effects" | "instruments" => true,
                "playlist" | "notes" | "clips" | "tracks" => playlist,
                "meter" => playlist && !hears_meter(&self.raw) && !hears_meter(&next.raw),
                _ => false,
            };
            if !shown && self.raw.get(key) != next.raw.get(key) {
                return None;
            }
        }
        if !playlist {
            return (!keys.is_empty()).then_some(keys);
        }
        if self.track_ids() != next.track_ids() || self.routed() != next.routed() {
            return None;
        }
        if self.pattern_outputs != next.pattern_outputs {
            if !self.pattern_outputs.keys().eq(next.pattern_outputs.keys()) {
                return None;
            }
            for (track, schedule) in &self.pattern_outputs {
                let after = &next.pattern_outputs[track];
                if schedule == after {
                    continue;
                }
                if schedule.inherited() != after.inherited()
                    || !schedule.levels.keys().eq(after.levels.keys())
                {
                    return None;
                }
                keys.insert(("sends".into(), track.clone()));
            }
        }
        for track in self.track_ids() {
            if self.automation.get(track) != next.automation.get(track) {
                let rebuild = |(name, _): &(&String, &Arc<Lane>)| {
                    !matches!(name.as_str(), "gain" | "pan")
                        && !matches!(Mixer::parse(name), Some(Mixer::Output(_)))
                };
                let before = self
                    .automation
                    .get(track)
                    .into_iter()
                    .flatten()
                    .filter(rebuild);
                let after = next
                    .automation
                    .get(track)
                    .into_iter()
                    .flatten()
                    .filter(rebuild);
                if !before.eq(after) {
                    return None;
                }
                keys.insert(("automation".into(), track.into()));
            }
            let old = &self.raw["tracks"][track];
            let new = &next.raw["tracks"][track];
            if old["instruments"] != new["instruments"] || old["kind"] != new["kind"] {
                return None;
            }
            if ["output", "sends", "pre_sends", "outputs", "pre_outputs"]
                .iter()
                .any(|field| old.get(*field) != new.get(*field))
            {
                if old["output"] != new["output"]
                    || !crate::mixer::controlled_outputs(&self.raw, track)
                        .keys()
                        .eq(crate::mixer::controlled_outputs(&next.raw, track).keys())
                    || crate::mixer::parallel_dry(&self.raw, track)
                        != crate::mixer::parallel_dry(&next.raw, track)
                {
                    return None;
                }
                keys.insert(("sends".into(), track.into()));
            }
            if [
                "eq",
                "stereo_sep",
                "swap_stereo",
                "invert_phase",
                "delay_samples",
            ]
            .iter()
            .any(|f| old.get(*f) != new.get(*f))
            {
                keys.insert(("dsp".into(), track.into()));
            }
            if old != new {
                keys.insert(("tracks".into(), track.into()));
            }
            let fx_toggle = old["fx_enabled"] != new["fx_enabled"];
            let active = next.active_effects(track);
            let rack_changed = fx_toggle
                || old["effects"] != new["effects"]
                || self.active_effects(track) != active
                || active.iter().any(|&id| {
                    self.raw["effects"][id] != next.raw["effects"][id]
                        && !keys.contains(&("effects".into(), id.into()))
                });
            if rack_changed {
                if fx_toggle {
                    let all_patch = |score: &Self| {
                        score
                            .active_effects(track)
                            .into_iter()
                            .all(|id| score.raw["effects"][id]["op"] == "patch")
                    };
                    if !all_patch(self) || !all_patch(next) {
                        return None;
                    }
                }
                keys.insert(("rack".into(), track.into()));
            }
        }
        for kind in ["notes", "clips"] {
            let (old, new) = (&self.raw[kind], &next.raw[kind]);
            for (id, row) in old.as_object().into_iter().flatten() {
                if new.get(id) != Some(row) {
                    keys.insert((kind.to_owned(), id.clone()));
                }
            }
            for (id, _) in new.as_object().into_iter().flatten() {
                if old.get(id).is_none() {
                    keys.insert((kind.to_owned(), id.clone()));
                }
            }
        }
        for id in self.muted_clips.symmetric_difference(&next.muted_clips) {
            keys.insert(("clips".into(), id.clone()));
        }
        let (old, new) = (&self.raw["playlist"], &next.raw["playlist"]);
        let ids = |list: &Value, kind: &str| {
            list[kind]
                .as_object()
                .map(|m| m.keys().cloned().collect::<BTreeSet<_>>())
                .unwrap_or_default()
        };
        if ids(old, "samplers") != ids(new, "samplers")
            || ids(old, "samplers")
                .iter()
                .any(|id| old["samplers"][id]["swap_stereo"] != new["samplers"][id]["swap_stereo"])
        {
            return None;
        }
        for id in ids(old, "samplers") {
            let (a, b) = (&old["samplers"][&id], &new["samplers"][&id]);
            if a["invert_phase"] != b["invert_phase"] {
                keys.insert(("samplers".into(), id.clone()));
            }
            if a != b {
                for (clip, row) in next.raw["clips"].as_object().into_iter().flatten() {
                    if row["sampler"] == true && row["track"] == id.as_str() {
                        keys.insert(("clips".into(), clip.clone()));
                    }
                }
            }
        }
        for id in ids(old, "fx").union(&ids(new, "fx")) {
            if old["fx"][id]["mix"] != new["fx"][id]["mix"] {
                keys.insert(("fx_mix".into(), id.clone()));
            }
        }
        Some(keys)
    }
    pub(crate) fn validate(&self, kind: &str, id: &str) -> Result<()> {
        let Some(v) = self.raw[kind].get(id) else {
            ensure!(
                kind != "clips" || self.clip_inputs.get(id).is_none(),
                "clip {id} is routed directly by the project"
            );
            return Ok(());
        };
        if kind == "tracks" {
            return validate_track(&self.raw, id, v);
        }
        if kind == "notes" {
            self.validate_note(v)?;
        } else {
            self.validated_clip(id, v)?;
        }
        Ok(())
    }

    pub(crate) fn validate_note(&self, v: &Value) -> Result<[u64; 2]> {
        let row = v.as_object().context("expected object")?;
        let span = self.span(&v["span"])?;
        ensure!(
            row.keys().all(|k| matches!(
                k.as_str(),
                "instrument"
                    | "span"
                    | "velocity"
                    | "pan"
                    | "release"
                    | "pitch"
                    | "fine_pitch"
                    | "channel"
                    | "midi_track"
            )),
            "unknown note field"
        );
        let inst = v["instrument"].as_str().context("instrument")?;
        ensure!(
            matches!(
                self.raw["instruments"][inst]["op"].as_str(),
                Some("native" | "pact")
            ),
            "unknown note instrument {inst}"
        );
        ensure!(
            number(v.get("pan"), 0.)?.abs() <= 1.
                && number(v.get("fine_pitch"), 0.)?.abs() <= 1200.
                && integer(v.get("pitch"), 128)? <= 127
                && (1..=127).contains(&integer(v.get("velocity"), 0)?)
                && integer(v.get("release"), 0)? <= 127
                && integer(v.get("channel"), 0)? <= 15
                && integer(v.get("midi_track"), 0)? < 65535,
            "invalid MIDI note"
        );
        Ok(span)
    }

    pub(crate) fn validated_clip<'a>(&'a self, id: &str, v: &'a Value) -> Result<Clip<'a>> {
        self.clip_at_checked(id, v, self.span(&v["span"])?)
    }

    pub(crate) fn clip_at_checked<'a>(
        &'a self,
        id: &str,
        v: &'a Value,
        [a, b]: [u64; 2],
    ) -> Result<Clip<'a>> {
        ensure!(
            v.get("sampler").is_none() || crate::playlist::generated(id),
            "An audio clip plays on its audio track, not a Sampler"
        );
        let raw = &self.raw;
        let row = v.as_object().context("expected clip")?;
        ensure!(
            row.keys().all(|k| matches!(
                k.as_str(),
                "take" | "span" | "pan" | "gain" | "speed" | "offset" | "fade_in" | "fade_out"
            ) || (k == "track" && raw["tracks"].is_object())
                || (v["sampler"] == true && matches!(k.as_str(), "sampler_stop" | "sampler_swap"))
                || (matches!(
                    k.as_str(),
                    "sampler" | "mute" | "group" | "color" | "reverse" | "row"
                ) && raw["playlist"].is_object())),
            "unknown clip field"
        );
        crate::playlist::clip_row(v)?;
        let take = v["take"].as_str().context("take")?;
        ensure!(raw["takes"][take].is_string(), "unknown take {take}");
        if let Some(track) = v.get("track") {
            ensure!(
                track == "backing" || raw["tracks"][track.as_str().context("track")?].is_object(),
                "unknown track"
            );
        }
        if let Some(sampler) = v.get("sampler") {
            let track = v["track"].as_str().unwrap_or("");
            ensure!(
                sampler == true && raw["playlist"]["samplers"][track].is_object(),
                "A Sampler hit plays on its Sampler track"
            );
        }
        if let Some(mute) = v.get("mute") {
            ensure!(mute.is_boolean(), "clip mute must be boolean");
        }
        if let Some(rev) = v.get("reverse") {
            ensure!(rev.is_boolean(), "clip reverse must be boolean");
        }
        if let Some(group) = v.get("group") {
            ensure!(
                group.as_str().is_some_and(|s| !s.trim().is_empty()),
                "clip group must be nonempty"
            );
        }
        if let Some(color) = v.get("color") {
            ensure!(
                color.as_str().is_some_and(crate::mixer::valid_color),
                "clip color must be #RRGGBB"
            );
        }
        ensure!(
            number(v.get("pan"), 0.)?.abs() <= 1.,
            "invalid clip balance"
        );
        let left = integer(v.get("fade_in"), 0)?;
        let right = integer(v.get("fade_out"), 0)?;
        ensure!(
            left != 1 && right != 1 && left.checked_add(right).is_some_and(|n| n <= b - a),
            "invalid clip fades"
        );
        integer(v.get("offset"), 0)?;
        ensure!(
            (number(v.get("gain"), 1.)? as f32).is_finite(),
            "Clip gain exceeds the playback range"
        );
        number(v.get("speed"), 1.)?;
        self.clip_at(v, [a, b])
    }

    fn swap(&mut self, edit: &Value, keys: &mut Keys) -> Result<Value> {
        ensure!(
            (supported(edit) || visual(edit) || routing(edit))
                && !(self.lanes.any_silent() && changes_lane(edit))
                && edit
                    .as_object()
                    .unwrap()
                    .keys()
                    .all(|k| k == "path" || k == "value"),
            "unsupported edit path"
        );
        let p = edit["path"].as_array().unwrap();
        let (kind, id) = (p[0].as_str().unwrap(), p[1].as_str().unwrap());
        if kind == "clips" && visual(edit) {
            ensure!(
                self.raw["playlist"].is_object(),
                "Clip rows require a Playlist"
            );
        }
        if self.raw.get("playlist").is_some() && matches!(kind, "clips" | "notes") {
            ensure!(!crate::playlist::generated(id), "Edit the source clip");
            ensure!(
                !self.omitted_maps[usize::from(kind == "clips")],
                "Create the score map through a workspace edit first"
            );
        }
        if kind == "tracks" && p.len() == 2 {
            ensure!(
                self.raw[kind].get(id).is_none_or(|v| v
                    .as_object()
                    .is_some_and(|row| row.keys().all(|k| mix_field(k)))),
                "structural backing change requires workspace editing"
            );
        }
        let routed = kind == "clips" && (p.len() == 2 || p[2] == "track" || p[2] == "take");
        let previous = if routed {
            self.layout.route(&self.raw[kind][id])
        } else {
            None
        };
        let card = crate::playlist::is_card(p);
        if card && edit.get("value").is_some() && self.raw["playlist"].get("picker").is_none() {
            self.raw["playlist"]["picker"] = json!({});
        }
        let mut parent = &mut self.raw;
        for segment in &p[..p.len() - 1] {
            parent = parent
                .get_mut(segment.as_str().unwrap())
                .context("missing parent")?;
        }
        let parent = parent.as_object_mut().context("expected object")?;
        let key = p.last().unwrap().as_str().unwrap();
        let old = if let Some(v) = edit.get("value") {
            parent.insert(key.into(), v.clone())
        } else {
            Some(parent.remove(key).context("cannot remove missing key")?)
        };
        if card && parent.is_empty() {
            self.raw["playlist"]
                .as_object_mut()
                .unwrap()
                .remove("picker");
        }
        if p.len() == 2 {
            self.authored_events
                .change(kind, id, edit.get("value").is_some());
        }
        if kind == "tracks" && (p.len() == 2 || key == "solo") {
            self.silenced = crate::mixer::silenced(&self.raw);
        }
        if routed {
            self.layout.change(previous, &self.raw[kind][id]);
        }
        if kind == "clips" && self.raw.get("playlist").is_some() {
            let row = &self.raw[kind][id];
            let muted = row.is_object() && (row["mute"] == true || self.lanes.silences_audio(row));
            let changed = if muted {
                self.muted_clips.insert(id.into())
            } else {
                self.muted_clips.remove(id)
            };
            if changed && visual(edit) {
                keys.insert((kind.into(), id.into()));
            }
        }
        let sep_changed = kind == "tracks"
            && (key == "stereo_sep"
                || (p.len() == 2
                    && old
                        .as_ref()
                        .and_then(|v| v["stereo_sep"].as_f64())
                        .unwrap_or(0.0)
                        != edit
                            .get("value")
                            .and_then(|v| v["stereo_sep"].as_f64())
                            .unwrap_or(0.0)));
        if routing(edit) {
            if kind == "tracks" {
                keys.insert(("rack".into(), id.into()));
            }
        } else if sep_changed {
            keys.insert(("tracks".into(), id.into()));
            keys.insert(("dsp".into(), id.into()));
        } else if !visual(edit) {
            keys.insert((kind.into(), id.into()));
        }
        let mut inverse = json!({"path":p});
        if let Some(old) = old {
            inverse["value"] = old
        }
        Ok(inverse)
    }

    pub fn apply(&mut self, edits: &[Value], keys: &mut Keys) -> Result<Vec<Value>> {
        let inverse = self.replay(edits, keys)?;
        if let Err(e) = self.validate_layout() {
            self.restore(&inverse);
            return Err(e);
        }
        Ok(inverse)
    }
    /// A peer's committed score can have the same unplayable layout as a
    /// freshly opened workspace. Keep its indexed channel errors for local
    /// edit and audio admission without discarding the committed changes.
    pub fn replay<'a>(
        &mut self,
        edits: impl IntoIterator<Item = &'a Value>,
        keys: &mut Keys,
    ) -> Result<Vec<Value>> {
        let mut inverse = vec![];
        let result = (|| {
            let mut check_playlist = false;
            let mut timed = false;
            for edit in edits {
                inverse.push(self.swap(edit, keys)?);
                let path = &edit["path"];
                check_playlist |= routing(edit)
                    || visual(edit)
                    || (path[0] == "clips" && (path[2].is_null() || path[2] == "track"))
                    || (path[0] == "tracks"
                        && (path[1] == "backing" || path[2].is_null() || path[2] == "name"));
                timed |= timed_edit(edit);
            }
            if timed {
                self.fit_length()?;
            }
            if check_playlist && self.raw.get("playlist").is_some() {
                let list = crate::playlist::Playlist::read(&self.raw)?;
                list.validate(&self.raw)?;
                list.linked_lanes(&self.raw)?;
            }
            for (kind, id) in keys.iter() {
                if matches!(
                    kind.as_str(),
                    "rack" | "dsp" | "sends" | "fx_mix" | "samplers"
                ) {
                    continue;
                }
                self.validate(kind, id)?;
            }
            self.layout.refresh();
            Ok(())
        })();
        inverse.reverse();
        if let Err(e) = result {
            self.restore(&inverse);
            return Err(e);
        }
        Ok(inverse)
    }
    pub fn restore(&mut self, inverse: &[Value]) {
        self.restore_with_keys(inverse, &mut Keys::new());
    }
    /// An exact inverse can restore an unfinished draft that fails current
    /// admission. Maintain the indexes without treating it as a new edit.
    pub fn restore_with_keys(&mut self, inverse: &[Value], keys: &mut Keys) {
        for edit in inverse {
            self.swap(edit, keys).expect("inverse of accepted edit");
        }
        if inverse.iter().any(timed_edit) {
            let _ = self.fit_length();
        }
        self.layout.refresh();
    }
}

fn timed_edit(e: &Value) -> bool {
    let p = &e["path"];
    matches!(p[0].as_str(), Some("notes" | "regions"))
        || (p[0] == "clips" && p[2] != "row")
        || (p[0] == "playlist" && p[1] == "markers")
}

pub(crate) struct Clip<'a> {
    pub track: &'a str,
    pub file: &'a str,
    pub span: [u64; 2],
    pub fades: [u64; 2],
    pub offset: u64,
    pub gain: Value,
    pub balance: [f32; 2],
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    fn song() -> Result<Score> {
        Score::load(json!({
            "rate":48000,"frames":192000,"floor":1,"output":"score/mix",
            "layout":{"tracks":{"backing":{"fixed":[2]},"keys":{"fixed":[2]},"bass":{"fixed":[2]}}},
            "score":{"tempo":[[0,120]],"tracks":{
                "keys":{"kind":"instrument","name":"Keys","position":0},
                "bass":{"kind":"instrument","name":"Bass","position":1}
            },"takes":{"Glass":"glass.wav"},"playlist":{
                "samplers":{"keys":{"take":"Glass","frames":48000},"bass":{"take":"Glass","frames":48000}},
                "patterns":{"p":{"name":"Keys","events":{
                    "hit":{"tick":0,"duration":240,"pitch":60,"velocity":90},
                    "kept":{"tick":240,"duration":240,"pitch":64,"velocity":80}
                },"parts":{"bass":{"hit":{"tick":480,"duration":240,"pitch":48,"velocity":100}}}}},
                "placements":{"one":{"pattern":"p","tick":0,"track":"keys"},
                              "two":{"pattern":"p","tick":3840,"track":"keys"}}
            }}
        }))
    }

    fn preview(score: &Score, edits: &[Value]) -> Result<Score> {
        let proposed = score.preview_notes(edits)?;
        let authored = crate::project_edits(&score.authored(), edits)?;
        let frames = crate::length::end(&authored, score.rate, score.floor)?;
        assert_eq!(proposed.authored(), authored);
        assert_eq!(proposed.frames, frames);
        assert_eq!(proposed.raw, score.with_score(authored, frames, None)?.raw);
        Ok(proposed)
    }

    #[test]
    fn patch_only_the_affected_hits_and_restore_them_exactly() -> Result<()> {
        let mut live = song()?;
        let original = live.raw.clone();
        let edits = [
            json!({"path":["playlist","patterns","p","events","hit"],
                "value":{"tick":0,"duration":240,"pitch":72,"velocity":103,"pan":12,"fine_pitch":-13}}),
            json!({"path":["playlist","patterns","p","parts","bass","hit","velocity"],"value":50}),
        ];
        let expected = preview(&live, &edits)?;
        let change = crate::playlist::preview::apply(&mut live, &edits)?.unwrap();
        assert_eq!(change.keys.len(), 4);
        assert_eq!(live.raw, expected.raw);
        crate::playlist::preview::apply(&mut live, &change.inverse)?.unwrap();
        assert_eq!(live.raw, original);
        let invalid =
            json!({"path":["playlist","patterns","p","events","hit","pitch"],"value":128});
        assert!(crate::playlist::preview::apply(&mut live, &[invalid]).is_err());
        assert_eq!(live.raw, original);
        Ok(())
    }

    #[test]
    fn linked_notes_follow_the_placement_lane_for_every_rack_part() -> Result<()> {
        use crate::playlist::{preview as rows, timing};
        let source = song()?;
        let mut raw = source.authored();
        raw["playlist"]["rows"] = json!({"1":{"mute":true}});
        raw["playlist"]["placements"]["two"]["row"] = json!(2);
        let mut live = source.with_score(raw, source.frames, None)?;
        for edit in [
            json!({"path":["playlist","patterns","p","events","hit","pitch"],"value":67}),
            json!({"path":["playlist","patterns","p","parts","bass","hit","tick"],"value":900}),
            json!({"path":["playlist","patterns","p","events","late"],
                "value":{"tick":1500,"duration":240,"pitch":62,"velocity":100}}),
        ] {
            let edits = [edit];
            let expected = preview(&live, &edits)?;
            let change = rows::apply(&mut live, &edits)?.unwrap();
            assert_eq!(change.keys.len(), 1);
            assert!(change
                .keys
                .iter()
                .all(|(_, key)| key.starts_with("@pattern/two/")));
            assert_eq!(live.raw, expected.raw);
            assert!(live.muted_clips.is_empty() && expected.muted_clips.is_empty());
        }
        let current = live.raw.clone();
        for (id, row) in [("one", 2), ("two", 1)] {
            let edits = [
                json!({"path":["playlist","placements",id,"tick"],"value":1920}),
                json!({"path":["playlist","placements",id,"row"],"value":row}),
            ];
            assert!(timing::apply(&mut live, &edits, None)?.is_none());
            assert_eq!(live.raw, current);
            let raw = crate::project_edits(&live.authored(), &edits)?;
            let next = live.with_score(raw, live.frames, None)?;
            for suffix in ["hit", "kept", "late", "bass/hit"] {
                let key = format!("@pattern/{id}/{suffix}");
                assert_eq!(next.raw["clips"].get(key).is_some(), row == 2);
            }
        }
        Ok(())
    }

    #[test]
    fn timing_edits_in_the_same_bar_touch_only_the_edited_note() -> Result<()> {
        let mut live = song()?;
        let original = live.raw.clone();
        let event = json!(["playlist", "patterns", "p", "events", "new"]);
        for change in [
            json!({"path":event, "value":{"tick":240,"duration":240,"pitch":66,"velocity":95}}),
            json!({"path":event, "value":{"tick":1200,"duration":480,"pitch":66,"velocity":95}}),
            json!({"path":["playlist","patterns","p","events","new","duration"],"value":180}),
            json!({"path":["playlist","patterns","p","events","new","mute"],"value":true}),
            json!({"path":["playlist","patterns","p","events","new","mute"]}),
            json!({"path":event}),
        ] {
            let edits = [change];
            let expected = preview(&live, &edits)?;
            assert!(crate::playlist::preview::same_window(
                &live.raw,
                &expected.raw,
                &edits,
                live.rate,
                live.frames
            ));
            let affected = live.event_changes(&expected).unwrap();
            let changed = crate::playlist::preview::apply(&mut live, &edits)?.unwrap();
            assert_eq!(changed.keys, affected);
            assert_eq!(live.raw, expected.raw);
            assert_eq!(
                live.sampler_notes["keys"].len(),
                expected.sampler_notes["keys"].len()
            );
        }
        assert_eq!(live.raw, original);
        for edit in [
            json!({"path":event, "value":{"tick":4000,"duration":240,"pitch":66,"velocity":95}}),
            json!({"path":["playlist","patterns","p","parts","bass","hit"]}),
        ] {
            assert!(crate::playlist::preview::apply(&mut live, &[edit])?.is_none());
            assert_eq!(live.raw, original);
        }
        Ok(())
    }

    #[test]
    fn clip_moves_and_tempo_keep_trim_swing_and_tails_through_undo() -> Result<()> {
        use crate::playlist::{preview, timing};
        let song = song()?;
        let mut raw = song.authored();
        raw["playlist"]["swing"] = json!(0.48);
        raw["playlist"]["placements"]["one"]["offset"] = json!(100);
        raw["playlist"]["placements"]["one"]["length"] = json!(790);
        raw["playlist"]["patterns"]["p"]["parts"]["bass"]["hit"]["pitch"] = json!(36);
        let mut live = song.with_score(raw, song.frames, None)?;
        for edit in [
            json!({"path":["playlist","patterns","p","events","kept","tick"],"value":272}),
            json!({"path":["playlist","patterns","p","events","kept","pitch"],"value":72}),
        ] {
            preview::apply(&mut live, &[edit])?.unwrap();
        }
        let original = live.raw.clone();
        let mut inverses = vec![];
        for edits in [
            vec![
                json!({"path":["playlist","placements","one","tick"],"value":119}),
                json!({"path":["playlist","placements","one","row"],"value":4}),
            ],
            vec![json!({"path":["playlist","placements","two","tick"],"value":12345})],
            vec![json!({"path":["tempo"],"value":[[0,"96001/1000"],[3,132]]})],
            vec![json!({"path":["tempo"],"value":[[0,60]]})],
        ] {
            let authored = crate::project_edits(&live.authored(), &edits)?;
            let frames = crate::length::end(&authored, live.rate, live.floor)?;
            let expected = live.with_score(authored, frames, None)?;
            assert!(timing::moves(&live.raw, &edits));
            let change = timing::apply(&mut live, &edits, None)?.unwrap();
            assert!(change.spans.is_empty(), "no engine hits before prepare");
            assert_eq!(live.frames, expected.frames);
            assert_eq!(live.raw, expected.raw);
            assert_eq!(live.sampler_notes, expected.sampler_notes);
            inverses.push(change.inverse);
        }
        for undo in inverses.into_iter().rev() {
            timing::apply(&mut live, &undo, None)?.unwrap();
        }
        assert_eq!(live.raw, original);
        assert_eq!(live.frames, song.frames);
        Ok(())
    }

    #[test]
    fn mixer_curves_and_other_voices_do_not_rebuild_sampler_hits() -> Result<()> {
        use crate::playlist::{preview, timing};
        let base = song()?;
        let mut raw = base.authored();
        raw["tracks"]["lead"] = json!({"kind":"instrument","name":"Lead","position":2});
        raw["instruments"]["lead"] = json!({"op":"native","source":"lead.rs"});
        raw["playlist"]["patterns"]["other"] = json!({"name":"Lead","events":{
            "held":{"tick":0,"duration":960,"pitch":60,"velocity":100}
        }});
        raw["playlist"]["placements"]["other"] = json!({"pattern":"other","tick":0,"track":"lead"});
        raw["playlist"]["automation"]["keys"]["gain"] = json!({"points":[[0,0.25],[960,1]]});
        raw["playlist"]["curves"]["1"] =
            json!({"lane":{"points":[[0,0],[960,1]]},"targets":{"keys/pan":{}}});
        let mut live = base.with_score(raw, base.frames, None)?;
        let original = live.raw.clone();
        let mut inverses = vec![];
        for edit in [
            json!({"path":["playlist","patterns","p","events","kept","tick"],"value":720}),
            json!({"path":["playlist","placements","two","tick"],"value":8100}),
        ] {
            let edits = [edit];
            let authored = crate::project_edits(&live.authored(), &edits)?;
            let frames = crate::length::end(&authored, live.rate, live.floor)?;
            let expected = live.with_score(authored, frames, None)?;
            let change = if timing::moves(&live.raw, &edits) {
                timing::apply(&mut live, &edits, None)?.unwrap()
            } else {
                preview::apply(&mut live, &edits)?.unwrap()
            };
            assert_eq!(live.frames, expected.frames);
            assert_eq!(live.raw, expected.raw);
            assert_eq!(live.sampler_notes, expected.sampler_notes);
            assert_eq!(live.automation, expected.automation);
            inverses.push(change.inverse);
        }
        timing::apply(&mut live, &inverses[1], None)?.unwrap();
        preview::apply(&mut live, &inverses[0])?.unwrap();
        assert_eq!(live.raw, original);
        for edit in [
            json!({"path":["playlist","placements","other","tick"],"value":480}),
            json!({"path":["tempo"],"value":[[0,128]]}),
        ] {
            assert!(timing::apply(&mut live, &[edit], None)?.is_none());
            assert_eq!(live.raw, original);
        }
        Ok(())
    }

    #[test]
    fn rescheduling_falls_back_for_trigger_changes_in_a_secondary_part() -> Result<()> {
        use crate::playlist::{preview, timing};
        let base = song()?;
        for case in ["swing", "sampler", "tempo", "cut", "mixed"] {
            let mut raw = base.authored();
            match case {
                "swing" => {
                    raw["playlist"]["curves"]["1"] =
                        json!({"lane":{"points":[[0,0],[960,1]]},"targets":{"bass/swing_mix":{}}})
                }
                "sampler" => {
                    raw["playlist"]["automation"]["bass"]["sampler/pitch_cents"] =
                        json!({"points":[[0,0],[960,1200]]})
                }
                "tempo" => {
                    raw["playlist"]["automation"]["backing"]["tempo"] = json!({"points":[[0,120]]})
                }
                "cut" => raw["tracks"]["bass"]["cut_self"] = json!(1),
                _ => {}
            }
            let mut live = base.with_score(raw, base.frames, None)?;
            if case == "mixed" {
                live.raw["instruments"]["bass"] = json!({"op":"native","source":"bass.rs"});
            }
            let original = live.raw.clone();
            let change = json!({"path":["playlist","placements","one","tick"],"value":960});
            assert!(
                timing::apply(&mut live, &[change], None)?.is_none(),
                "{case}"
            );
            let edit =
                json!({"path":["playlist","patterns","p","parts","bass","hit","tick"],"value":240});
            assert!(preview::apply(&mut live, &[edit])?.is_none(), "{case}");
            assert_eq!(live.raw, original);
        }
        Ok(())
    }

    #[test]
    fn a_silent_sampler_on_the_last_tick_still_requires_a_valid_onset() -> Result<()> {
        use crate::playlist::timing;
        for (tempo, tick, edit) in [
            (120.0, 0, json!({"path":["tempo"],"value":[[0,507.2]]})),
            (
                507.2,
                1,
                json!({"path":["playlist","placements","one","tick"],"value":0}),
            ),
        ] {
            let raw = json!({"tempo":[[0,tempo]],"tracks":{
                "keys":{"kind":"instrument","name":"Keys","position":0}
            },"playlist":{
                "samplers":{"keys":{}},
                "patterns":{"p":{"name":"Keys","events":{
                    "last":{"tick":3839,"duration":1,"pitch":60,"velocity":90}
                }}},
                "placements":{"one":{"pattern":"p","tick":tick,"track":"keys"}}
            }});
            let frames = crate::length::end(&raw, 8000, 1)?;
            let mut live = Score::load(json!({
                "rate":8000,"frames":frames,"floor":1,"output":"score/mix",
                "layout":{"tracks":{"backing":{"fixed":[2]},"keys":{"fixed":[2]}}},
                "score":raw
            }))?;
            let edits = [edit];
            assert!(live.sampler_notes.is_empty());
            assert!(timing::apply(&mut live, &edits, None)?.is_none());
            assert_eq!(live.authored(), raw);
            let after = crate::project_edits(&raw, &edits)?;
            let end = crate::length::end(&after, 8000, 1)?;
            assert_eq!(Clock::new(8000, end, &after)?.tick_frame(3839)?, end);
            let error = live
                .with_score(after, end, None)
                .err()
                .context("Expected an invalid onset")?;
            assert!(error.to_string().contains("Event outside the song"));
        }
        Ok(())
    }

    #[test]
    fn invalid_timing_never_leaves_a_partial_move() -> Result<()> {
        use crate::playlist::timing;
        let mut live = song()?;
        let original = live.raw.clone();
        let notes = live.sampler_notes.clone();
        for invalid in [
            json!({"path":["playlist","placements","two","tick"],"value":u64::MAX}),
            json!({"path":["playlist","placements","two","row"],"value":0}),
            json!({"path":["tempo"],"value":[[0,0]]}),
        ] {
            let edits = [
                json!({"path":["playlist","placements","one","tick"],"value":1920}),
                invalid,
            ];
            assert!(timing::apply(&mut live, &edits, None).is_err());
            assert_eq!(live.raw, original);
            assert_eq!(live.sampler_notes, notes);
            assert_eq!(live.clock.tick_frame(960)?, 24000);
        }
        assert!(!timing::moves(
            &live.raw,
            &[json!({"path":["clips","@pattern/one/hit","span"],"value":[7,8]})]
        ));
        Ok(())
    }

    #[test]
    fn note_previews_match_fresh_expansion_in_each_part_and_linked_copy() -> Result<()> {
        let before = song()?;
        let pitch = json!({"path":["playlist","patterns","p","events","hit","pitch"],"value":65});
        let velocity =
            json!({"path":["playlist","patterns","p","parts","bass","hit","velocity"],"value":66});
        let edited = preview(&before, &[pitch, velocity])?;
        assert_eq!(before.event_changes(&edited).unwrap().len(), 4);
        let moved = preview(
            &edited,
            &[json!({"path":["playlist","patterns","p","events","hit","tick"],"value":4800})],
        )?;
        assert!(moved.frames > edited.frames);
        let muted = preview(
            &moved,
            &[json!({"path":["playlist","patterns","p","parts","bass","hit","mute"],"value":true})],
        )?;
        assert_eq!(moved.event_changes(&muted).unwrap().len(), 2);
        let shorter = preview(
            &muted,
            &[json!({"path":["playlist","patterns","p","events","hit"]})],
        )?;
        assert_eq!(shorter.frames, before.frames);
        assert_eq!(shorter.sampler_notes["keys"].len(), 2);
        assert!(!shorter.sampler_notes.contains_key("bass"));
        Ok(())
    }

    #[test]
    fn audition_rejects_invalid_notes_and_non_note_edits() -> Result<()> {
        let score = song()?;
        let velocity =
            json!({"path":["playlist","patterns","p","events","hit","velocity"],"value":0});
        assert!(is_note_edit(&velocity));
        assert!(score.preview_notes(&[velocity]).is_err());
        for path in [
            json!(["playlist", "patterns", "p", "parts", "bass"]),
            json!(["playlist", "patterns", "p", "events", "hit/1"]),
            json!(["playlist", "patterns", "p", "events", "hit", "unknown"]),
            json!(["playlist", "placements", "one", "tick"]),
            json!(["tempo"]),
        ] {
            let structural = json!({"path":path});
            assert!(!is_note_edit(&structural));
            assert!(score.preview_notes(&[structural]).is_err());
        }
        Ok(())
    }
}

#[cfg(test)]
mod equality_tests {
    use super::same;
    use serde_json::Value;
    #[test]
    fn canonical_numeric_comparison_matches_v1() {
        for (a, b, equal) in [
            ("0.500", "0.5", true),
            ("1e-06", "0.000001", true),
            ("-0.0", "0.0", false),
            ("1", "1.0", false),
            ("9007199254740992", "9007199254740993", false),
            ("18446744073709551616", "18446744073709551617", false),
            ("[{\"level\":0.500}]", "[{\"level\":0.5}]", true),
        ] {
            let x: Value = serde_json::from_str(a).unwrap();
            let y: Value = serde_json::from_str(b).unwrap();
            assert_eq!(same(Some(&x), Some(&y)), equal);
            assert_eq!(
                crate::arrange::digest(&x).unwrap() == crate::arrange::digest(&y).unwrap(),
                equal
            );
        }
    }
}
