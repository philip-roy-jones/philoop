use crate::parameter::{EqField, Mixer, Slot, Strip};
use crate::playlist::FX_SLOTS;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// FL Studio's mixer fader top position in the `0..=1.25` volume scale (+5.6 dB).
pub const MAX_VOLUME_NORM: f64 = 1.25;
/// Exact linear gain at `MAX_VOLUME_NORM` (`(11^1.25 - 1) / 10 ≈ 1.90328`).
pub const MAX_VOLUME: f64 = 1.903_281_656_839_282;
/// Where 0 dB sits on a mixer fader as a share of its `0..=1` travel (`1.0 / 1.25`).
pub const FADER_UNITY: f64 = 0.8;
/// FL Studio 2026 default 3-band mixer EQ center frequencies (Hz).
pub const DEFAULT_EQ_HZ: [f64; 3] = [90.0, 1500.0, 8000.0];
/// FL Studio 2026 default 3-band mixer EQ width (`17500 / 65536 ≈ 0.27`).
pub const DEFAULT_EQ_WIDTH: f64 = 17500.0 / 65536.0;
/// Maximum manual per-track delay compensation in samples (2 s at 48 kHz).
pub const MAX_DELAY_SAMPLES: u32 = 96_000;
/// Minimum and maximum mixer EQ frequencies in Hz.
pub const EQ_MIN_HZ: f64 = 10.0;
pub const EQ_MAX_HZ: f64 = 20_000.0;
/// Minimum and maximum mixer EQ gain in dB (`TFXFORM`: -1800..+1800 centi-dB).
pub const EQ_MAX_DB: f64 = 18.0;

/// FL Studio's volume taper: maps `norm` (`0.0` silence, `0.78125` = -5.2 dB,
/// `1.0` = 0.0 dB, `1.25` = +5.6 dB) to a linear amplitude multiplier.
pub fn fl_volume_gain(norm: f64) -> f64 {
    if !norm.is_finite() || norm <= 0.0 {
        0.0
    } else if norm == 1.0 {
        1.0
    } else if norm >= MAX_VOLUME_NORM {
        MAX_VOLUME
    } else {
        (11.0_f64.powf(norm) - 1.0) / 10.0
    }
}

/// Inverse of [`fl_volume_gain`]: maps linear amplitude to FL's `0.0..=1.25` scale.
pub fn fl_volume_norm(gain: f64) -> f64 {
    if !gain.is_finite() || gain <= 0.0 {
        0.0
    } else if gain == 1.0 {
        1.0
    } else {
        ((gain * 10.0 + 1.0).ln() / 11.0_f64.ln()).clamp(0.0, MAX_VOLUME_NORM)
    }
}

pub use philoop_engine::automation::PanLaw;

fn default_eq_width() -> f64 {
    DEFAULT_EQ_WIDTH
}

/// One band of FL Studio's built-in 3-band mixer track EQ.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EqBand {
    #[serde(default)]
    pub db: f64,
    pub hz: f64,
    #[serde(default = "default_eq_width")]
    pub width: f64,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            db: 0.0,
            hz: DEFAULT_EQ_HZ[1],
            width: DEFAULT_EQ_WIDTH,
        }
    }
}

impl EqBand {
    pub fn defaults() -> [Self; 3] {
        DEFAULT_EQ_HZ.map(|hz| Self {
            db: 0.0,
            hz,
            width: DEFAULT_EQ_WIDTH,
        })
    }

    pub fn is_flat(&self) -> bool {
        self.db == 0.0
    }

    /// Whether every parameter is in range.
    pub fn valid(&self) -> bool {
        EqField::Db.scale().contains(self.db)
            && EqField::Hz.scale().contains(self.hz)
            && EqField::Width.scale().contains(self.width)
    }

    /// Maps FL's normalized `0.0..=1.0` width knob to biquad Q (peaking) or
    /// shelf slope S (low/high shelf).
    pub fn q_or_slope(width: f64, shelf: bool) -> f64 {
        philoop_engine::automation::eq_q_or_slope(width, shelf)
    }

    /// Maps a normalized knob position `0.0..=1.0` logarithmically to Hz.
    pub fn hz_from_norm(t: f64) -> f64 {
        EQ_MIN_HZ * (EQ_MAX_HZ / EQ_MIN_HZ).powf(t.clamp(0.0, 1.0))
    }

    /// Inverse of [`Self::hz_from_norm`].
    pub fn norm_from_hz(hz: f64) -> f64 {
        (hz.clamp(EQ_MIN_HZ, EQ_MAX_HZ) / EQ_MIN_HZ).ln() / (EQ_MAX_HZ / EQ_MIN_HZ).ln()
    }
}

fn one_f64() -> f64 {
    1.0
}
fn is_one_f64(v: &f64) -> bool {
    *v == 1.0
}

/// Fixed slot placement (`0..FX_SLOTS`) and wet/dry mix (`0.0..=1.0`) for an effect.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FxMeta {
    pub slot: u8,
    #[serde(default = "one_f64", skip_serializing_if = "is_one_f64")]
    pub mix: f64,
}

impl FxMeta {
    pub fn at(slot: usize) -> Self {
        Self {
            slot: slot as u8,
            mix: 1.0,
        }
    }
}

/// Validate a hex color like `#RRGGBB`.
pub fn valid_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses a track's 3-band EQ, returning defaults when absent.
pub fn track_eq(track: &Value) -> Result<[EqBand; 3]> {
    match track.get("eq") {
        None | Some(Value::Null) => Ok(EqBand::defaults()),
        Some(v) => {
            let bands: [EqBand; 3] =
                serde_json::from_value(v.clone()).context("invalid track eq")?;
            ensure!(
                bands.iter().all(EqBand::valid),
                "track EQ parameter out of range"
            );
            Ok(bands)
        }
    }
}

/// Converts FL Studio's stereo separation (`-1.0` = 100% separated, `0.0` =
/// original, `+1.0` = 100% merged/mono) into `(mid_gain, side_gain)`.
pub fn stereo_sep_gains(sep: f64) -> (f64, f64) {
    let s = Strip::Separation.scale().clamp(sep);
    if s >= 0.0 {
        (1.0, 1.0 - s)
    } else {
        (1.0 + s, 1.0)
    }
}

/// Validates a track's strip fields beyond `gain`/`pan`/`mute`/`solo`/`name`:
/// its separator and DSP toggles, color, stereo separation, delay and EQ.
pub fn validate_track_dsp(_score: &Value, id: &str, track: &Value) -> Result<()> {
    for flag in [
        "separator",
        Strip::Effects.key(),
        Strip::Swap.key(),
        Strip::Invert.key(),
    ] {
        if let Some(v) = track.get(flag) {
            ensure!(v.is_boolean(), "track {id}: {flag} must be boolean");
        }
    }
    if let Some(v) = track.get("color") {
        ensure!(
            v.as_str().is_some_and(valid_color),
            "track {id}: color must be #RRGGBB"
        );
    }
    if let Some(v) = track.get(Strip::Separation.key()) {
        ensure!(
            v.as_f64()
                .is_some_and(|x| Strip::Separation.scale().contains(x)),
            "track {id}: stereo_sep must be in -1..=1"
        );
    }
    if let Some(v) = track.get("delay_samples") {
        ensure!(
            v.as_u64()
                .is_some_and(|n| n <= u64::from(MAX_DELAY_SAMPLES)),
            "track {id}: delay_samples exceeds {MAX_DELAY_SAMPLES}"
        );
    }
    track_eq(track)?;
    Ok(())
}

/// Whether `track` has any non-default strip DSP (EQ, stereo separation, swap,
/// polarity inversion, or manual delay).
pub fn has_strip_dsp(track: &Value) -> bool {
    let eq = track_eq(track).is_ok_and(|b| b.iter().any(|x| !x.is_flat()));
    let sep = track[Strip::Separation.key()].as_f64().unwrap_or(0.0) != 0.0;
    let swap = track[Strip::Swap.key()] == true;
    let invert = track[Strip::Invert.key()] == true;
    let delay = track["delay_samples"].as_u64().unwrap_or(0) > 0;
    eq || sep || swap || invert || delay
}

/// Whether `track` has its EQ active (or live EQ control nodes).
pub fn has_track_eq(track: &Value) -> bool {
    track_eq(track).is_ok_and(|b| b.iter().any(|x| !x.is_flat()))
}

/// Builds the single stereo `patch` graph for a track's post-FX, pre-fader DSP
/// (3-band EQ -> stereo separation -> swap stereo -> reverse polarity -> delay).
/// Returns `None` when every control is at its default, emitting zero overhead.
pub fn strip_dsp_patch(track: &Value) -> Option<Value> {
    strip_patch(track, false, |_| None)
}

impl crate::score::Score {
    pub(crate) fn strip_patch(&self, id: &str) -> Option<Value> {
        let track = self.effective_track_dsp(id);
        let Some(lanes) = self.automation.get(id) else {
            return strip_dsp_patch(&track);
        };
        let has_eq = lanes
            .keys()
            .any(|name| matches!(Mixer::parse(name), Some(Mixer::Eq(..))));
        strip_patch(&track, has_eq, |name| {
            let lane = lanes.get(name)?;
            let held = if let Some(Mixer::Eq(i, field)) = Mixer::parse(name) {
                self.rides
                    .override_value("dsp", id, &format!("{i}.{}", field.key()))
            } else {
                self.rides.override_value("tracks", id, name)
            };
            held.is_none().then_some(lane.as_ref())
        })
    }

    pub(crate) fn rack_enabled(&self, id: &str) -> bool {
        self.raw["tracks"][id][Strip::Effects.key()] != false
            || self
                .automation
                .get(id)
                .is_some_and(|lanes| lanes.contains_key(Strip::Effects.key()))
    }

    /// Wet fraction for an insert, shared by the live bus and Batch's blend
    /// patch. The live bus feeds its manual mix ramp through input zero.
    pub(crate) fn wet_controls(&self, id: &str, fx: &str, base: Option<f32>) -> Option<Value> {
        let lanes = self.automation.get(id)?;
        let mix = lanes.get(&Mixer::Slot(fx, Slot::Mix).key()).filter(|_| {
            self.rides
                .override_value("fx_mix", fx, Slot::Mix.key())
                .is_none()
        });
        let bypass = lanes.get(&Mixer::Slot(fx, Slot::Bypass).key());
        let enabled = lanes.get(Strip::Effects.key());
        if mix.is_none() && bypass.is_none() && enabled.is_none() {
            return None;
        }
        let mut nodes = json!({"one":{"op":"control","value":1}});
        let control = |lane: &crate::automation::Lane| json!({"op":"control","value":0,"curve":crate::arrange::curve(lane)});
        nodes["mix"] = match (mix, base) {
            (Some(lane), _) => control(lane),
            (None, Some(value)) => json!({"op":"control","value":value}),
            (None, None) => json!({"op":"input","channel":0}),
        };
        nodes["bypass"] = bypass.map_or_else(|| json!({"op":"control","value":0}), |v| control(v));
        nodes["enabled"] =
            enabled.map_or_else(|| json!({"op":"control","value":1}), |v| control(v));
        nodes["active"] = json!({"op":"sub","a":"one","b":"bypass"});
        nodes["through"] = json!({"op":"mul","a":"active","b":"enabled"});
        nodes["kw"] = json!({"op":"mul","a":"through","b":"mix"});
        Some(nodes)
    }
}

fn strip_patch<'a>(
    track: &Value,
    has_eq: bool,
    lane: impl Fn(&str) -> Option<&'a crate::automation::Lane>,
) -> Option<Value> {
    let sep_lane = lane(Strip::Separation.key());
    let swap_lane = lane(Strip::Swap.key());
    let invert_lane = lane(Strip::Invert.key());
    let mute_lane = lane(Strip::Mute.key());
    if !has_eq
        && [sep_lane, swap_lane, invert_lane, mute_lane]
            .iter()
            .all(Option::is_none)
        && !has_strip_dsp(track)
    {
        return None;
    }
    let eq = track_eq(track).ok()?;
    let sep = track[Strip::Separation.key()].as_f64().unwrap_or(0.0);
    let swap = track[Strip::Swap.key()] == true;
    let invert = track[Strip::Invert.key()] == true;
    let delay = track["delay_samples"].as_u64().unwrap_or(0) as usize;
    let mut nodes = json!({
        "in_l": {"op": "input", "channel": 0},
        "in_r": {"op": "input", "channel": 1}
    });
    let mut l = "in_l".to_owned();
    let mut r = "in_r".to_owned();
    let kinds = ["low_shelf", "peak", "high_shelf"];
    if has_eq || eq.iter().any(|b| !b.is_flat()) {
        for i in 0..3 {
            let b = eq[i];
            let shelf = i != 1;
            let [db, hz, width] = [EqField::Db, EqField::Hz, EqField::Width]
                .map(|field| lane(&Mixer::Eq(i, field).key()));
            nodes[format!("eq{i}_hz")] = json!({"op": "control", "value": b.hz});
            nodes[format!("eq{i}_db")] = json!({"op": "control", "value": b.db});
            if let Some(lane) = hz {
                nodes[format!("eq{i}_hz")]["curve"] = crate::arrange::curve(lane);
            }
            if let Some(lane) = db {
                nodes[format!("eq{i}_db")]["curve"] = crate::arrange::curve(lane);
            }
            nodes[format!("eq{i}_q")] = if let Some(lane) = width {
                let key = format!("eq{i}_width");
                nodes[&key] =
                    json!({"op":"control","value":b.width,"curve":crate::arrange::curve(lane)});
                json!({"op":"eq_width","input":key,"shelf":shelf})
            } else {
                json!({"op": "control", "value": EqBand::q_or_slope(b.width, shelf)})
            };
            let nl = format!("eq{i}_l");
            let nr = format!("eq{i}_r");
            nodes[&nl] = json!({
                "op": "biquad", "input": l, "kind": kinds[i],
                "hz": format!("eq{i}_hz"), "db": format!("eq{i}_db"), "q": format!("eq{i}_q")
            });
            nodes[&nr] = json!({
                "op": "biquad", "input": r, "kind": kinds[i],
                "hz": format!("eq{i}_hz"), "db": format!("eq{i}_db"), "q": format!("eq{i}_q")
            });
            l = nl;
            r = nr;
        }
    }
    if sep != 0.0 || sep_lane.is_some() {
        nodes["half"] = json!({"op": "control", "value": 0.5});
        if let Some(lane) = sep_lane {
            nodes["one"] = json!({"op":"control","value":1});
            nodes["sep"] = json!({"op":"control","value":sep,"curve":crate::arrange::curve(lane)});
            nodes["sep_abs"] = json!({"op":"abs","input":"sep"});
            nodes["sep_neg"] = json!({"op":"sub","a":"sep_abs","b":"sep"});
            nodes["sep_pos"] = json!({"op":"add","a":"sep_abs","b":"sep"});
            nodes["sep_mid"] = json!({"op":"mul","a":"sep_neg","b":"half"});
            nodes["sep_side"] = json!({"op":"mul","a":"sep_pos","b":"half"});
            nodes["sep_m"] = json!({"op":"sub","a":"one","b":"sep_mid"});
            nodes["sep_s"] = json!({"op":"sub","a":"one","b":"sep_side"});
        } else {
            let (mg, sg) = stereo_sep_gains(sep);
            nodes["sep_m"] = json!({"op": "control", "value": mg});
            nodes["sep_s"] = json!({"op": "control", "value": sg});
        }
        nodes["sum"] = json!({"op": "add", "a": l, "b": r});
        nodes["diff"] = json!({"op": "sub", "a": l, "b": r});
        nodes["mid"] = json!({"op": "mul", "a": "sum", "b": "half"});
        nodes["side"] = json!({"op": "mul", "a": "diff", "b": "half"});
        nodes["ms_m"] = json!({"op": "mul", "a": "mid", "b": "sep_m"});
        nodes["ms_s"] = json!({"op": "mul", "a": "side", "b": "sep_s"});
        nodes["sep_l"] = json!({"op": "add", "a": "ms_m", "b": "ms_s"});
        nodes["sep_r"] = json!({"op": "sub", "a": "ms_m", "b": "ms_s"});
        l = "sep_l".into();
        r = "sep_r".into();
    }
    if let Some(lane) = swap_lane {
        nodes["one"] = json!({"op":"control","value":1});
        nodes["swap"] = json!({"op":"control","value":0,"curve":crate::arrange::curve(lane)});
        nodes["keep"] = json!({"op":"sub","a":"one","b":"swap"});
        for (side, input, other) in [("l", &l, &r), ("r", &r, &l)] {
            nodes[format!("keep_{side}")] = json!({"op":"mul","a":input,"b":"keep"});
            nodes[format!("other_{side}")] = json!({"op":"mul","a":other,"b":"swap"});
            nodes[format!("swap_{side}")] =
                json!({"op":"add","a":format!("keep_{side}"),"b":format!("other_{side}")});
        }
        l = "swap_l".into();
        r = "swap_r".into();
    } else if swap {
        std::mem::swap(&mut l, &mut r);
    }
    if invert || invert_lane.is_some() {
        if let Some(lane) = invert_lane {
            nodes["one"] = json!({"op":"control","value":1});
            nodes["invert"] = json!({"op":"control","value":0,"curve":crate::arrange::curve(lane)});
            nodes["twice"] = json!({"op":"add","a":"invert","b":"invert"});
            nodes["neg"] = json!({"op":"sub","a":"one","b":"twice"});
        } else {
            nodes["neg"] = json!({"op": "control", "value": -1.0});
        }
        nodes["inv_l"] = json!({"op": "mul", "a": l, "b": "neg"});
        nodes["inv_r"] = json!({"op": "mul", "a": r, "b": "neg"});
        l = "inv_l".into();
        r = "inv_r".into();
    }
    if delay > 0 {
        nodes["dly_l"] = json!({"op": "delay", "input": l, "frames": delay, "feedback": 0.0});
        nodes["dly_r"] = json!({"op": "delay", "input": r, "frames": delay, "feedback": 0.0});
        l = "dly_l".into();
        r = "dly_r".into();
    }
    if let Some(lane) = mute_lane {
        nodes["one"] = json!({"op":"control","value":1});
        nodes["mute"] = json!({"op":"control","value":0,"curve":crate::arrange::curve(lane)});
        nodes["pass"] = json!({"op":"sub","a":"one","b":"mute"});
        nodes["pass_l"] = json!({"op":"mul","a":l,"b":"pass"});
        nodes["pass_r"] = json!({"op":"mul","a":r,"b":"pass"});
        l = "pass_l".into();
        r = "pass_r".into();
    }
    Some(json!({"op": "patch", "graph": {"nodes": nodes, "outputs": [l, r]}}))
}

/// Stereo L/R swap patch for a Sampler.
pub fn swap_stereo_patch() -> Value {
    json!({
        "op": "patch",
        "graph": {
            "nodes": {
                "l": {"op": "input", "channel": 0},
                "r": {"op": "input", "channel": 1}
            },
            "outputs": ["r", "l"]
        }
    })
}

/// The single dry path in a legacy song. Use [`track_outputs`] for routing.
pub fn track_output(score: &Value, id: &str) -> String {
    score["tracks"][id]["output"]
        .as_str()
        .unwrap_or("backing")
        .to_owned()
}

/// Additional paths in a legacy song.
pub fn track_sends(score: &Value, id: &str) -> BTreeMap<String, f64> {
    gains(score, id, "sends")
}

fn gains(score: &Value, id: &str, field: &str) -> BTreeMap<String, f64> {
    if id == "backing" {
        return BTreeMap::new();
    }
    score["tracks"][id][field]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_f64()?)))
        .collect()
}

/// Legacy sends taken before the fader.
pub fn pre_sends(score: &Value, id: &str) -> BTreeSet<String> {
    pre(score, id, "pre_sends")
}

fn pre(score: &Value, id: &str, field: &str) -> BTreeSet<String> {
    score["tracks"][id][field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// All destinations with their linear gains, including Master as `backing`.
/// A missing legacy output means Master. An explicit empty map means silence.
/// A legacy dry path and send to the same destination add at unity fader gain.
pub fn track_outputs(score: &Value, id: &str) -> BTreeMap<String, f64> {
    let mut outputs = controlled_outputs(score, id);
    if let Some(dst) = parallel_dry(score, id) {
        *outputs.entry(dst.to_owned()).or_default() += 1.;
    }
    outputs
}

/// Destinations fed before this track's fader.
pub fn pre_outputs(score: &Value, id: &str) -> BTreeSet<String> {
    if id == "backing" {
        BTreeSet::new()
    } else if score["tracks"][id].get("outputs").is_some() {
        pre(score, id, "pre_outputs")
    } else {
        pre_sends(score, id)
    }
}

/// Keep a legacy parallel dry path separate so automation and pre-fader
/// switches continue to affect only the adjustable signal.
pub(crate) fn parallel_dry<'a>(score: &'a Value, id: &str) -> Option<&'a str> {
    let track = &score["tracks"][id];
    let dst = track["output"].as_str().unwrap_or("backing");
    (id != "backing" && track.get("outputs").is_none() && track["sends"].get(dst).is_some())
        .then_some(dst)
}

pub(crate) fn controlled_outputs(score: &Value, id: &str) -> BTreeMap<String, f64> {
    if score["tracks"][id].get("outputs").is_some() {
        return gains(score, id, "outputs");
    }
    let mut outputs = track_sends(score, id);
    if id != "backing" {
        outputs.entry(track_output(score, id)).or_insert(1.);
    }
    outputs
}

pub(crate) fn has_pattern_outputs(score: &Value) -> bool {
    let list = &score["playlist"];
    list["placements"].as_object().is_some_and(|placements| {
        placements.values().any(|place| {
            place["pattern"]
                .as_str()
                .is_some_and(|id| list["patterns"][id].get("outputs").is_some())
        })
    })
}

/// A shared instrument follows its last unmuted placement, including in gaps
/// and release tails. Overlapping placements are validated to agree.
pub(crate) fn pattern_timeline(
    list: &crate::playlist::Playlist,
) -> BTreeMap<&str, BTreeMap<u64, &crate::playlist::Pattern>> {
    let mut timeline = BTreeMap::<_, BTreeMap<_, _>>::new();
    for place in list.placements.values().filter(|p| !p.mute) {
        let Some(pattern) = list.patterns.get(&place.pattern) else {
            continue;
        };
        for (id, _) in place.instruments(pattern) {
            timeline.entry(id).or_default().insert(place.tick, pattern);
        }
    }
    timeline.retain(|_, changes| changes.values().any(|p| p.outputs.is_some()));
    timeline
}

/// Explicit routing, including a disconnected track, requires a routing graph.
/// Legacy songs with only default paths use the original pairwise sum tree.
pub fn routed(score: &Value) -> bool {
    has_pattern_outputs(score)
        || score["tracks"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(id, row)| {
                id != "backing"
                    && (row.get("outputs").is_some()
                        || row.get("output").is_some()
                        || row["sends"].as_object().is_some_and(|m| !m.is_empty()))
            })
}

/// All direct destinations, even at zero gain. Master reaches none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Routes {
    targets: BTreeMap<String, BTreeSet<String>>,
}

impl Routes {
    /// The union of all destinations an instrument can feed over the song,
    /// used for graph ordering, stems and solo.
    pub fn read(score: &Value) -> Self {
        let mut targets = BTreeMap::from([("backing".to_owned(), BTreeSet::new())]);
        for (id, _) in score["tracks"].as_object().into_iter().flatten() {
            if id == "backing" {
                continue;
            }
            let outputs = controlled_outputs(score, id);
            targets.insert(id.clone(), outputs.into_keys().collect());
        }
        if has_pattern_outputs(score) {
            if let Ok(list) = crate::playlist::Playlist::playing(score) {
                for (id, changes) in pattern_timeline(&list) {
                    let Some(to) = targets.get_mut(id) else {
                        continue;
                    };
                    if changes.contains_key(&0) && changes.values().all(|p| p.outputs.is_some()) {
                        to.clear();
                    }
                    for pattern in changes.values() {
                        if let Some(outputs) = &pattern.outputs {
                            to.extend(outputs.keys().cloned());
                        }
                    }
                }
            }
        }
        Self { targets }
    }

    /// Every track, Master included.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.targets.keys().map(String::as_str)
    }

    /// Direct destinations of `id`.
    pub fn targets(&self, id: &str) -> impl Iterator<Item = &str> {
        self.targets
            .get(id)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }

    /// The tracks feeding `id` directly.
    pub fn sources<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.targets
            .iter()
            .filter(move |(_, to)| to.contains(id))
            .map(|(from, _)| from.as_str())
    }

    /// `starts` and every track their sound reaches: their output chains and
    /// send targets, transitively.
    pub fn downstream<'a>(&self, starts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<String> = starts.into_iter().map(str::to_owned).collect();
        while let Some(id) = queue.pop_front() {
            if seen.insert(id.clone()) {
                queue.extend(self.targets(&id).map(str::to_owned));
            }
        }
        seen
    }

    /// `starts` and every track whose sound reaches them through outputs or
    /// sends, transitively.
    pub fn upstream<'a>(&self, starts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<String> = starts.into_iter().map(str::to_owned).collect();
        while let Some(id) = queue.pop_front() {
            if seen.insert(id.clone()) {
                queue.extend(self.sources(&id).map(str::to_owned));
            }
        }
        seen
    }

    /// Whether `from`'s sound reaches `to`.
    pub fn reaches(&self, from: &str, to: &str) -> bool {
        self.downstream([from]).contains(to)
    }

    /// Whether routing `src` into `dst` would make a feedback loop.
    pub fn would_loop(&self, src: &str, dst: &str) -> bool {
        src == dst || src == "backing" || self.reaches(dst, src)
    }

    /// Every track with the tracks it plays into before it: Master first,
    /// then each target before its sources, ties by ID. Refuses a feedback
    /// loop or a route into a missing track.
    pub fn order(&self) -> Result<Vec<String>> {
        let mut waiting: BTreeMap<&str, usize> = BTreeMap::new();
        let mut feeders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (src, to) in &self.targets {
            for dst in to {
                ensure!(
                    self.targets.contains_key(dst),
                    "Track {src} plays into a missing track {dst}"
                );
                feeders.entry(dst).or_default().push(src);
            }
            waiting.insert(src, to.len());
        }
        let mut ready: BTreeSet<(bool, &str)> = waiting
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(id, _)| (*id != "backing", *id))
            .collect();
        let mut order = Vec::with_capacity(self.targets.len());
        while let Some((_, dst)) = ready.pop_first() {
            order.push(dst.to_owned());
            for src in feeders.get(dst).into_iter().flatten() {
                let n = waiting.get_mut(src).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.insert((*src != "backing", src));
                }
            }
        }
        ensure!(
            order.len() == self.targets.len(),
            "These connections make a feedback loop"
        );
        Ok(order)
    }
}

/// The tracks a solo silences. With any track soloed, a track is heard only
/// if it is soloed, downstream of a soloed track (its output chain and send
/// targets) or upstream of one (the tracks feeding it). Master is always
/// heard. Mute is separate.
pub fn silenced(score: &Value) -> BTreeSet<String> {
    let tracks = score["tracks"].as_object();
    let soloed: Vec<&str> = tracks
        .into_iter()
        .flatten()
        .filter(|(id, row)| *id != "backing" && row["solo"] == true)
        .map(|(id, _)| id.as_str())
        .collect();
    if soloed.is_empty() {
        return BTreeSet::new();
    }
    let routes = Routes::read(score);
    let mut heard = routes.downstream(soloed.iter().copied());
    heard.extend(routes.upstream(soloed.iter().copied()));
    tracks
        .into_iter()
        .flatten()
        .map(|(id, _)| id)
        .filter(|id| *id != "backing" && !heard.contains(*id))
        .cloned()
        .collect()
}

/// Resolves a track's fixed `0..FX_SLOTS` effect slots from its active
/// `tracks[track].effects`, `bypassed`, and `fx` metadata. Effects without
/// `FxMeta` are placed in the next free slot.
pub fn resolve_slots(
    score: &Value,
    bypassed: &BTreeMap<String, (String, usize)>,
    fx: &BTreeMap<String, FxMeta>,
    track: &str,
) -> [Option<(String, bool, f64)>; FX_SLOTS] {
    let mut out: [Option<(String, bool, f64)>; FX_SLOTS] = std::array::from_fn(|_| None);
    let active: Vec<String> = score["tracks"][track]["effects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut parked: Vec<(usize, String)> = bypassed
        .iter()
        .filter(|(_, (t, _))| t == track)
        .map(|(id, (_, at))| (*at, id.clone()))
        .collect();
    parked.sort();
    let mut unplaced = vec![];
    for id in &active {
        if let Some(meta) = fx.get(id) {
            let s = usize::from(meta.slot);
            if s < FX_SLOTS && out[s].is_none() {
                out[s] = Some((id.clone(), true, meta.mix));
                continue;
            }
        }
        unplaced.push((id.clone(), true, fx.get(id).map_or(1.0, |m| m.mix)));
    }
    for (at, id) in parked {
        if let Some(meta) = fx.get(&id) {
            let s = usize::from(meta.slot);
            if s < FX_SLOTS && out[s].is_none() {
                out[s] = Some((id, false, meta.mix));
                continue;
            }
        }
        if at < FX_SLOTS && out[at].is_none() {
            out[at] = Some((id.clone(), false, fx.get(&id).map_or(1.0, |m| m.mix)));
        } else {
            unplaced.push((id, false, 1.0));
        }
    }
    for entry in unplaced {
        if let Some(slot) = out.iter_mut().find(|s| s.is_none()) {
            *slot = Some(entry);
        }
    }
    out
}

/// Converts a fixed `0..FX_SLOTS` layout back into `tracks[track].effects`,
/// updated `bypassed`, and updated `fx` metadata edits.
pub fn commit_slots_edits(
    track: &str,
    slots: &[Option<(String, bool, f64)>; FX_SLOTS],
    old_bypassed: &BTreeMap<String, (String, usize)>,
    old_fx: &BTreeMap<String, FxMeta>,
) -> Vec<Value> {
    let mut effects = vec![];
    let mut bypassed: BTreeMap<String, (String, usize)> = old_bypassed
        .iter()
        .filter(|(_, (t, _))| t != track)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut fx = old_fx.clone();
    let kept: BTreeSet<&str> = slots
        .iter()
        .flatten()
        .map(|(id, _, _)| id.as_str())
        .collect();
    for (id, (t, _)) in old_bypassed {
        if t == track && !kept.contains(id.as_str()) {
            fx.remove(id);
        }
    }
    let mut playing = 0usize;
    for (idx, entry) in slots.iter().enumerate() {
        let Some((id, on, mix)) = entry else {
            continue;
        };
        if *on {
            effects.push(id.clone());
            playing += 1;
        } else {
            bypassed.insert(id.clone(), (track.to_owned(), playing));
        }
        fx.insert(
            id.clone(),
            FxMeta {
                slot: idx as u8,
                mix: Slot::Mix.scale().clamp(*mix),
            },
        );
    }
    let mut edits = vec![json!({"path": ["tracks", track, "effects"], "value": effects})];
    if bypassed != *old_bypassed {
        let mut e = json!({"path": ["playlist", "bypassed"]});
        if !bypassed.is_empty() {
            e["value"] = json!(bypassed);
        }
        edits.push(e);
    }
    if fx != *old_fx {
        let mut e = json!({"path": ["playlist", "fx"]});
        if !fx.is_empty() {
            e["value"] = json!(fx);
        }
        edits.push(e);
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_curve_matches_fl_studio_landmarks() {
        assert_eq!(fl_volume_gain(0.0), 0.0);
        assert_eq!(fl_volume_gain(1.0), 1.0);
        let top_db = 20.0 * fl_volume_gain(1.25).log10();
        assert!((top_db - 5.59).abs() < 0.02, "{top_db}");
        let knob = fl_volume_gain(100.0 / 128.0);
        assert!((knob - 0.551).abs() < 0.002, "{knob}");
        for v in [0.0, 0.25, 0.5, 100.0 / 128.0, 1.0, 1.25] {
            let round = fl_volume_norm(fl_volume_gain(v));
            assert!((round - v).abs() < 1e-12, "{v} -> {round}");
        }
    }

    #[test]
    fn a_fader_pan_is_unity_at_center_under_either_law() {
        for law in [PanLaw::Circular, PanLaw::Triangular] {
            assert_eq!(law.balance(0.0), [1.0, 1.0]);
            assert_eq!(law.balance(-1.0), [1.0, 0.0]);
            assert_eq!(law.balance(1.0), [0.0, 1.0]);
        }
        let [l, r] = PanLaw::Circular.balance(0.5);
        assert!((l - 0.5f64.sqrt()).abs() < 1e-15 && r == 1.0);
        assert_eq!(PanLaw::Triangular.balance(0.5), [0.5, 1.0]);
    }

    #[test]
    fn stereo_separation_matches_fl_direction() {
        assert_eq!(stereo_sep_gains(0.0), (1.0, 1.0));
        assert_eq!(stereo_sep_gains(1.0), (1.0, 0.0));
        assert_eq!(stereo_sep_gains(-1.0), (0.0, 1.0));
    }

    fn routed_song() -> Value {
        json!({"tracks":{
            "drums":{"kind":"instrument","name":"Drums","position":0,"output":"group"},
            "keys":{"kind":"instrument","name":"Keys","position":1,"output":"group",
                "sends":{"verb":0.5},"pre_sends":["verb"]},
            "bass":{"kind":"instrument","name":"Bass","position":2},
            "group":{"kind":"bus","name":"Group","position":3},
            "verb":{"kind":"bus","name":"Verb","position":4,"output":"group"},
            "backing":{}
        }})
    }

    #[test]
    fn outputs_and_sends_order_targets_first_and_refuse_loops() -> Result<()> {
        let song = routed_song();
        assert!(routed(&song));
        assert_eq!(track_output(&song, "keys"), "group");
        assert_eq!(track_output(&song, "bass"), "backing");
        assert_eq!(
            track_sends(&song, "keys"),
            BTreeMap::from([("verb".into(), 0.5)])
        );
        assert_eq!(pre_sends(&song, "keys"), BTreeSet::from(["verb".into()]));
        let routes = Routes::read(&song);
        let order = routes.order()?;
        let at = |id: &str| order.iter().position(|x| x == id).unwrap();
        assert_eq!(order[0], "backing");
        assert!(at("group") < at("verb") && at("verb") < at("keys"));
        assert!(at("group") < at("drums"));
        assert!(routes.would_loop("group", "verb"));
        assert!(routes.would_loop("verb", "verb"));
        assert!(!routes.would_loop("bass", "verb"));
        let mut looped = song.clone();
        looped["tracks"]["group"]["sends"] = json!({"verb":0.0});
        assert!(Routes::read(&looped).order().is_err());
        let plain = json!({"tracks":{"a":{"kind":"audio","name":"A","position":0}}});
        assert!(!routed(&plain));
        Ok(())
    }

    #[test]
    fn solo_keeps_a_tracks_path_and_what_feeds_it() {
        let silenced_with = |song: &Value, solo: &[&str]| {
            let mut s = song.clone();
            for id in solo {
                s["tracks"][*id]["solo"] = json!(true);
            }
            silenced(&s)
        };
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let mut song = routed_song();
        assert!(silenced(&song).is_empty());
        assert_eq!(silenced_with(&song, &["keys"]), ids(&["bass", "drums"]));
        assert_eq!(silenced_with(&song, &["verb"]), ids(&["bass", "drums"]));
        assert_eq!(silenced_with(&song, &["group"]), ids(&["bass"]));
        assert_eq!(
            silenced_with(&song, &["bass"]),
            ids(&["drums", "group", "keys", "verb"])
        );
        assert_eq!(
            silenced_with(&song, &["bass", "drums"]),
            ids(&["keys", "verb"])
        );
        song["tracks"]["group"]["mute"] = json!(true);
        assert_eq!(silenced_with(&song, &["keys"]), ids(&["bass", "drums"]));
    }
}
