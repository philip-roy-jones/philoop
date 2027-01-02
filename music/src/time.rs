use anyhow::{ensure, Context, Result};
use num_bigint::BigInt;
use num_rational::BigRational as Q;
use num_traits::{One, ToPrimitive, Zero};
use serde_json::{json, Value};

fn rational(v: &Value) -> Result<Q> {
    let q = if let Some(s) = v.as_str() {
        let (a, b) = s.split_once('/').context("expected a/b")?;
        ensure!(
            [a, b].iter().all(|n| n.bytes().all(|c| c.is_ascii_digit())),
            "invalid fraction"
        );
        let b: BigInt = b.parse()?;
        ensure!(!b.is_zero(), "zero denominator");
        Q::new(a.parse()?, b)
    } else {
        ensure!(v.is_number(), "expected a beat number");
        let s = v.to_string();
        let (n, e) = if let Some((n, e)) = s.split_once(['e', 'E']) {
            (n, e.parse::<i32>()?)
        } else {
            (s.as_str(), 0)
        };
        ensure!((-400..=400).contains(&e), "beat exponent out of range");
        let places = n.split_once('.').map_or(0, |(_, f)| f.len() as i32);
        Q::from_integer(n.replace('.', "").parse()?) * Q::from_integer(10.into()).pow(e - places)
    };
    ensure!(q >= Q::zero(), "negative beat");
    Ok(q)
}

/// The v1 graph digest already binds integer frames, fraction strings and
/// the shortest binary64 spelling of every decimal. Bind any additional
/// precision used by the clock at its exact score location. No extension
/// is needed for scores that can be represented without loss in v1.
pub(crate) fn timing_extension(score: &Value) -> Value {
    fn extra(v: &Value) -> Option<String> {
        let Value::Number(n) = v else { return None };
        if !n.as_str().contains(['.', 'E', 'e']) {
            return None;
        }
        let short = json!(n.as_f64()?);
        if v == &short {
            return None;
        }
        let exact = rational(v).ok()?;
        (exact != rational(&short).ok()?).then(|| exact.to_string())
    }
    let mut out = Value::Null;
    if let Some(points) = score["tempo"].as_array() {
        for (index, pair) in points.iter().enumerate() {
            for i in 0..2 {
                if let Some(value) = extra(&pair[i]) {
                    out["tempo"][index.to_string()][i.to_string()] = Value::String(value);
                }
            }
        }
    }
    for kind in ["regions", "notes", "clips"] {
        if let Some(rows) = score[kind].as_object() {
            for (id, row) in rows {
                let span = if kind == "regions" { row } else { &row["span"] };
                for i in 0..2 {
                    if let Some(value) = extra(&span[i]["beat"]) {
                        out[kind][id][i.to_string()] = Value::String(value);
                    }
                }
            }
        }
    }
    out
}

#[derive(Clone, PartialEq)]
struct Segment {
    beat: Q,
    frame: Q,
    step: Q,
}

/// Express a tempo segment on the integer tick grid with one common
/// denominator. The first tick can fall *after* the tempo change. Carry
/// that fraction of a tick, and the fractional start frame, through to
/// the final rounding just as frame_at does.
#[derive(Clone)]
struct TickSegment {
    first: u64,
    origin: u128,
    step: u128,
    divisor: u128,
}

impl TickSegment {
    fn new(segment: &Segment) -> Option<Self> {
        let ppq = u128::from(crate::playlist::PPQ);
        let ticks = segment.beat.numer().to_u128()?.checked_mul(ppq)?;
        let beat_den = segment.beat.denom().to_u128()?;
        let first = ticks.div_ceil(beat_den);
        let offset = first.checked_mul(beat_den)? - ticks;

        let frame_den = segment.frame.denom().to_u128()?;
        let rate_num = segment.step.numer().to_u128()?.checked_mul(frame_den)?;
        let rate_den = segment
            .step
            .denom()
            .to_u128()?
            .checked_mul(ppq)?
            .checked_mul(beat_den)?;
        let divisor = rate_den.checked_mul(frame_den)?;
        let origin = segment
            .frame
            .numer()
            .to_u128()?
            .checked_mul(rate_den)?
            .checked_add(offset.checked_mul(rate_num)?)?
            .checked_add(divisor / 2)?;
        Some(Self {
            first: first.try_into().ok()?,
            origin,
            step: rate_num.checked_mul(beat_den)?,
            divisor,
        })
    }

    fn frame(&self, tick: u64) -> Option<u64> {
        let delta = u128::from(tick - self.first).checked_mul(self.step)?;
        (self.origin.checked_add(delta)? / self.divisor)
            .try_into()
            .ok()
    }
}

pub(crate) fn initial_bpm(score: &Value) -> Result<f64> {
    if let Some(map) = score.get("tempo") {
        return rational(&map[0][1])?
            .to_f64()
            .context("Invalid starting tempo");
    }
    Ok(120.)
}

/// Lower a beat-domain tempo envelope to the same map used for grid drawing,
/// MIDI, rendering and plugin transport. The authored map applies when no clip plays.
pub fn automated_tempo(score: &Value) -> Result<Option<Value>> {
    use crate::automation::{Lane, Mode};
    use crate::playlist::{lanes_switched, Playlist, PPQ};
    let key = crate::parameter::Performance::Tempo.key();
    let direct = score["playlist"]["automation"]["backing"].get(key);
    let linked = || {
        score["playlist"]["curves"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(_, curve)| curve["targets"].get("backing/tempo").is_some())
    };
    let lane: Lane = if let Some(raw) = direct.filter(|_| !lanes_switched(score)) {
        serde_json::from_value(raw.clone())?
    } else if direct.is_some() || linked() {
        let list = Playlist::read_fields(score, &["order", "rows", "automation", "curves"])?;
        let lanes = list.lanes(score)?;
        let mut list = list.heard(&lanes);
        list.resolve_curves(score)?;
        let Some(lane) = list
            .automation
            .get_mut("backing")
            .and_then(|m| m.remove(key))
        else {
            return Ok(None);
        };
        lane
    } else {
        return Ok(None);
    };
    lane.validate(score, "backing", "tempo")?;
    if !lane.active() {
        return Ok(None);
    }
    let mut points = std::collections::BTreeMap::from([(0, json!(lane.points[0].1))]);
    let max_steps = 1 + 8192 / (lane.points.len() as u64).saturating_sub(1).max(1);
    for &[(from, a), (to, b)] in lane.points.array_windows::<2>() {
        if a == b {
            continue;
        }
        if lane.mode == Mode::Linear {
            let subdivisions = (to - from).div_ceil(PPQ / 24).min(max_steps);
            let bend = lane.bends.get(&from).copied().unwrap_or_default();
            let offset = |i: u64| {
                ((u128::from(to - from) * u128::from(i)) / u128::from(subdivisions)) as u64
            };
            for i in 0..subdivisions {
                let start = offset(i);
                let mid = (start as f64 + offset(i + 1) as f64) / (2. * (to - from) as f64);
                let bpm = a + (b - a) * philoop_engine::automation::bend_fraction(mid, bend);
                let nanos = (60_000_000_000. / bpm).round() as u64;
                points.insert(from + start, json!(format!("60000000000/{nanos}")));
            }
        }
        points.insert(to, json!(b));
    }
    Ok(Some(Value::Array(
        points
            .into_iter()
            .map(|(tick, tempo)| json!([format!("{tick}/{PPQ}"), tempo]))
            .collect(),
    )))
}

#[test]
fn section_edges_follow_exact_meter_and_tempo_boundaries_without_rounding_into_bars() -> Result<()>
{
    let mut score = json!({"tempo":[[0,98.125],[6,143]],"meter":[7,8],"playlist":{}});
    let clock = Clock::new(48000, u64::MAX, &score)?;
    let start = clock.tick_frame(3360)?;
    let end = clock.tick_frame(10080)?;
    let frames = json!([start, end]);
    let section = clock.section_span(&score, &frames, false)?;
    assert_eq!(clock.span(&score, &section)?, [start, end]);
    assert_eq!(clock.section_span(&score, &frames, true)?, frames);
    for offset in [json!([start + 1, end]), json!([start, end - 1])] {
        assert_eq!(clock.section_span(&score, &offset, false)?, offset);
    }
    score["regions"] = json!({"Legacy":frames,"Verse":section});
    assert_eq!(clock.section_span(&score, &json!("Legacy"), false)?, frames);
    assert_eq!(clock.section_span(&score, &json!("Verse"), false)?, section);
    score["tempo"] = json!([[0, 164]]);
    let changed = Clock::new(48000, u64::MAX, &score)?;
    assert_eq!(changed.span(&score, &json!("Legacy"))?, [start, end]);
    assert_eq!(
        changed.span(&score, &json!("Verse"))?,
        [changed.tick_frame(3360)?, changed.tick_frame(10080)?]
    );
    Ok(())
}

#[test]
fn tempo_projection_follows_default_lanes_without_loading_midi_events() -> Result<()> {
    let mut score = json!({
        "tempo":[[0,120]],
        "tracks":{"backing":{},"keys":{"kind":"instrument","name":"Keys","position":0}},
        "playlist":{
            "samplers":{"keys":{}},
            "patterns":{"p":{"name":"P","events":{"note":{"tick":0,"duration":240,"pitch":60,"velocity":90}}}},
            "placements":{"one":{"pattern":"p","track":"keys","tick":0}},
            "automation":{"backing":{"tempo":{"mode":"step","clips":[
                {"id":"1","tick":0,"length":960,"source":{"points":[[0,200]]}}
            ]}}},
            "rows":{"1":{"mute":true}}
        }
    });
    let frame = |score: &Value| Clock::new(48000, u64::MAX, score)?.tick_frame(960);
    assert_eq!(frame(&score)?, 14400);
    score["playlist"]["order"] = json!(["backing/tempo", "keys"]);
    assert_eq!(frame(&score)?, 24000);
    score["playlist"]["rows"]["1"]["solo"] = json!(true);
    assert_eq!(frame(&score)?, 14400);
    Ok(())
}

#[test]
fn tempo_curve_uses_the_same_clock_for_drawing_and_playback() -> Result<()> {
    let mut score = json!({"tempo":[[0,120]],"playlist":{"automation":{"backing":{"tempo":{
        "points":[[960,120],[1920,60],[2880,120]]
    }}}}});
    let clock = Clock::new(48000, u64::MAX, &score)?;
    let frame = clock.tick_frame(1920)?;
    assert_eq!(clock.tick_frame(960)?, 24000);
    assert!(frame.abs_diff(24000 + (48000. * std::f64::consts::LN_2).round() as u64) < 5);
    let drawn = Clock::new(48000, u64::MAX, &json!({"tempo":automated_tempo(&score)?}))?;
    assert_eq!(drawn.tick_frame(2880)?, clock.tick_frame(2880)?);
    score["playlist"]["automation"]["backing"]["tempo"]["bends"] = json!({"960":1});
    assert!(Clock::new(48000, u64::MAX, &score)?.tick_frame(1920)? > frame);
    Ok(())
}

#[test]
fn tick_positions_match_exact_beats_across_fractional_tempo_changes() -> Result<()> {
    for tempo in [
        json!([[0, 120]]),
        json!([[0, 98.125], ["1/7", 123.45], ["4/5", 90], [2, 137.25]]),
        json!([
            [0, 120],
            ["1/1920", 80],
            ["1/1200", 76],
            ["1/960", 200],
            [0.75, 115]
        ]),
    ] {
        let clock = Clock::new(44100, u64::MAX, &json!({"tempo":tempo}))?;
        assert!(clock.ticks.is_some());
        for tick in [
            0, 1, 2, 16, 137, 138, 719, 720, 721, 767, 768, 769, 1919, 1920, 1921, 90000001,
        ] {
            let exact = clock.position(&json!({"beat":crate::playlist::beat(tick)}))?;
            assert_eq!(clock.tick_frame(tick)?, exact, "{tempo} at tick {tick}");
        }
    }
    let clock = Clock::new(44100, u64::MAX, &json!({}))?;
    assert_eq!(clock.tick_frame(16)?, 368);
    assert!(clock.tick_frame(u64::MAX).is_err());
    Ok(())
}

#[test]
fn oversized_tick_products_and_tempo_ratios_keep_the_exact_clock() -> Result<()> {
    for (ratio, compiled) in [
        ("1000000000000000000001/1000000000000000000000", true),
        (
            "10000000000000000000000000000000000000001/10000000000000000000000000000000000000000",
            false,
        ),
    ] {
        let clock = Clock::new(1, u64::MAX, &json!({"tempo":[[0,ratio]]}))?;
        assert_eq!(clock.ticks.is_some(), compiled);
        if let Some(segments) = &clock.ticks {
            assert!(segments[0].frame(u64::MAX).is_none());
        }
        let exact = clock.position(&json!({"beat":crate::playlist::beat(u64::MAX)}))?;
        assert_eq!(clock.tick_frame(u64::MAX)?, exact);
    }
    Ok(())
}

#[derive(Clone)]
pub struct Clock {
    segments: Vec<Segment>,
    ticks: Option<Vec<TickSegment>>,
    frames: u64,
    rate: u32,
}
impl Clock {
    /// When every tick spans at least one frame, rounding an onset before
    /// a placement's end can never put it on that end frame.
    pub(crate) fn separates_ticks(&self) -> bool {
        let ppq = Q::from_integer(crate::playlist::PPQ.into());
        self.segments.iter().all(|s| s.step >= ppq)
    }

    pub fn same_tempo(&self, other: &Self) -> bool {
        self.segments == other.segments
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }
    pub fn new(rate: u32, frames: u64, score: &Value) -> Result<Self> {
        ensure!(rate > 0, "invalid rate");
        let mut segments: Vec<Segment> = Vec::new();
        let default = json!([[0, 120]]);
        let automated = automated_tempo(score)?;
        for point in automated
            .as_ref()
            .or_else(|| score.get("tempo"))
            .unwrap_or(&default)
            .as_array()
            .context("tempo")?
        {
            ensure!(
                point.as_array().is_some_and(|p| p.len() == 2),
                "invalid tempo point"
            );
            let beat = rational(&point[0])?;
            ensure!(
                segments
                    .last()
                    .map_or_else(|| beat.is_zero(), |p| beat > p.beat),
                "expected increasing beats starting at zero"
            );
            let bpm = rational(&point[1])?;
            ensure!(bpm > Q::zero(), "nonpositive tempo");
            let step = Q::from_integer(BigInt::from(rate) * 60) / bpm;
            let frame = if let Some(last) = segments.last() {
                &last.frame + (&beat - &last.beat) * &last.step
            } else {
                Q::zero()
            };
            segments.push(Segment { beat, frame, step });
        }
        ensure!(!segments.is_empty(), "empty tempo");
        Ok(Self {
            ticks: segments.iter().map(TickSegment::new).collect(),
            segments,
            frames,
            rate,
        })
    }
    /// The frame at the same beat under `next`, another tempo map, so a
    /// marker or an audio clip stays on its bar when the tempo changes. A
    /// frame on a tick of this map lands on that tick exactly, so a
    /// position on the grid keeps it through any number of changes.
    pub fn follow(&self, frame: u64, next: &Clock) -> Result<u64> {
        let beat = self.beat_at(frame);
        let tick = self.on_grid(frame, &beat, 1)?;
        next.frame_at(tick.as_ref().unwrap_or(&beat))
    }
    fn on_grid(&self, frame: u64, beat: &Q, ticks: u64) -> Result<Option<Q>> {
        let unit = Q::new(ticks.into(), crate::playlist::PPQ.into());
        let nearest = (beat / &unit).round() * &unit;
        Ok((self.frame_at(&nearest)? == frame).then_some(nearest))
    }
    /// Keep explicit beat positions and the units of any copied section.
    /// A new Playlist range drawn exactly between two bar lines follows
    /// those beats through tempo changes. Never snap an off-grid endpoint.
    pub fn section_span(&self, score: &Value, value: &Value, fixed: bool) -> Result<Value> {
        let frames = self.span(score, value)?;
        if fixed {
            return Ok(json!(frames));
        }
        if let Some(name) = value.as_str() {
            return Ok(score["regions"][name].clone());
        }
        if score["playlist"].is_object() && value[0].is_u64() && value[1].is_u64() {
            let bar = crate::Meter::read(score)?.bar();
            let mut bounds = vec![];
            for frame in frames {
                let Some(beat) = self.on_grid(frame, &self.beat_at(frame), bar)? else {
                    return Ok(value.clone());
                };
                bounds.push(json!({"beat":format!("{}/{}",beat.numer(),beat.denom())}));
            }
            return Ok(Value::Array(bounds));
        }
        Ok(value.clone())
    }
    /// Resolve a frame or beat position without rebuilding the tempo map.
    pub fn position(&self, value: &Value) -> Result<u64> {
        if let Some(f) = value.as_u64() {
            return Ok(f);
        }
        ensure!(
            value.as_object().is_some_and(|o| o.len() == 1),
            "expected frame or beat"
        );
        self.frame_at(&rational(&value["beat"])?)
    }
    /// Resolve a Playlist tick at the same exact boundary as a beat position.
    pub fn tick_frame(&self, tick: u64) -> Result<u64> {
        if let Some(segments) = &self.ticks {
            let i = segments.partition_point(|s| s.first <= tick);
            if let Some(frame) = segments[i - 1].frame(tick) {
                return Ok(frame);
            }
        }
        self.frame_at(&Q::new(tick.into(), crate::playlist::PPQ.into()))
    }
    fn frame_at(&self, beat: &Q) -> Result<u64> {
        let i = self.segments.partition_point(|s| &s.beat <= beat);
        let s = &self.segments[i - 1];
        (&s.frame + (beat - &s.beat) * &s.step + Q::new(One::one(), 2.into()))
            .to_integer()
            .to_u64()
            .context("beat outside project")
    }
    pub(crate) fn bar_line(&self, frame: u64, ticks: u64) -> Result<u64> {
        let length = Q::new(ticks.into(), crate::playlist::PPQ.into());
        let mut bar = (self.beat_at(frame) / &length).floor();
        loop {
            let at = self.frame_at(&(&bar * &length))?;
            if at >= frame {
                return Ok(at);
            }
            bar += Q::one();
        }
    }
    fn pair<'a>(&self, score: &'a Value, value: &'a Value) -> Result<&'a Vec<Value>> {
        let v = if let Some(k) = value.as_str() {
            &score["regions"][k]
        } else {
            value
        };
        v.as_array()
            .filter(|p| p.len() == 2)
            .context("expected known region or [start,stop]")
    }
    pub fn span(&self, score: &Value, value: &Value) -> Result<[u64; 2]> {
        let pair = self.pair(score, value)?;
        let a = self.position(&pair[0])?;
        let b = self.position(&pair[1])?;
        ensure!(a < b && b <= self.frames, "span outside project or empty");
        Ok([a, b])
    }
    fn beat_at(&self, frame: u64) -> Q {
        let frame = Q::from_integer(frame.into());
        let s = &self.segments[self.segments.partition_point(|p| p.frame <= frame) - 1];
        &s.beat + (frame - &s.frame) / &s.step
    }
    /// Each tempo of the map from the frame where it starts, in BPM, with
    /// the quarter note it starts on, for a plugin that follows the song's
    /// tempo.
    pub fn tempo_changes(&self) -> Vec<(u64, f64, f64)> {
        let minute = Q::from_integer(BigInt::from(self.rate) * 60);
        self.segments
            .iter()
            .filter_map(|s| {
                let frame = (&s.frame + Q::new(One::one(), 2.into()))
                    .to_integer()
                    .to_u64()?;
                Some((frame, (&minute / &s.step).to_f64()?, s.beat.to_f64()?))
            })
            .collect()
    }
    /// Use the exact inverse tempo map, rounding only for drawing the playhead.
    pub fn display_beat(&self, frame: u64) -> Option<f64> {
        self.beat_at(frame).to_f64().filter(|v| v.is_finite())
    }
    pub fn retime(&self, score: &Value, old: &Value, frames: [u64; 2]) -> Result<Value> {
        let original = self.span(score, old)?;
        if original == frames {
            return Ok(old.clone());
        }
        let mut pair = self.pair(score, old)?.clone();
        for (i, f) in frames.into_iter().enumerate() {
            if f == original[i] {
                continue;
            }
            pair[i] = if pair[i].get("beat").is_some() {
                let beat = self.beat_at(f);
                json!({"beat":format!("{}/{}",beat.numer(),beat.denom())})
            } else {
                json!(f)
            };
        }
        let value = Value::Array(pair);
        self.span(score, &value)?;
        Ok(value)
    }
}
