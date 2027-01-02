use crate::{
    arrange::rows,
    playlist::{generated, Playlist},
    time::Clock,
    Meter,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;

/// The longest song, in seconds.
pub const MAX_SECONDS: u64 = 24 * 3600;
/// Like "Leave remainder" in FL Studio and "Include Audio Tail" in Logic,
/// Export keeps rendering after the end until the sound stays below this
/// level, -90 dBFS, for `QUIET_SECONDS`. Two seconds covers the gaps
/// between echoes of a slow delay.
pub const SILENCE: f32 = 3.162_277_7e-5;
pub const QUIET_SECONDS: u64 = 2;
/// A tail that never fades, such as a drone or a noisy effect, stops after
/// this many seconds.
pub const MAX_TAIL_SECONDS: u64 = 30;

/// What a whole-song export does with the sound after the end, like the
/// remainder choice in FL Studio's export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tail {
    /// Keep rendering until the sound fades out ("Leave remainder").
    #[default]
    Keep,
    /// Stop exactly at the end ("Cut remainder").
    Cut,
    /// Add the sound after the end onto the start, so the file loops
    /// seamlessly ("Wrap remainder").
    Wrap,
}
impl Tail {
    pub const ALL: [Self; 3] = [Self::Keep, Self::Cut, Self::Wrap];
    pub fn name(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Cut => "cut",
            Self::Wrap => "wrap",
        }
    }
    /// Keep when the request doesn't choose.
    pub fn parse(v: Option<&Value>) -> Result<Self> {
        let Some(v) = v else {
            return Ok(Self::Keep);
        };
        Self::ALL
            .into_iter()
            .find(|t| v.as_str() == Some(t.name()))
            .context("Choose tail keep, cut or wrap")
    }
}

/// The last frame playback and rendering can reach: the longest song and
/// its longest tail.
pub fn horizon(rate: u32) -> u64 {
    (MAX_SECONDS + MAX_TAIL_SECONDS) * u64::from(rate)
}

/// The frame where the song ends. `floor` keeps an audible original
/// project whole.
pub fn end(score: &Value, rate: u32, floor: u64) -> Result<u64> {
    measure(score, rate, floor, None, None)
}

/// Generated hits are bounded by their placement. Index the authored
/// intervals separately so measuring a move never walks the expanded song.
#[derive(Default)]
pub(crate) struct Authored {
    pub notes: std::collections::BTreeSet<String>,
    pub clips: std::collections::BTreeSet<String>,
}

impl Authored {
    pub fn read(raw: &Value) -> Result<Self> {
        let ids = |kind| -> Result<_> {
            Ok(rows(raw, kind)?
                .filter(|(id, _)| !generated(id))
                .map(|(id, _)| id.clone())
                .collect())
        };
        Ok(Self {
            notes: ids("notes")?,
            clips: ids("clips")?,
        })
    }

    pub fn change(&mut self, kind: &str, id: &str, present: bool) {
        let set = match kind {
            "notes" => &mut self.notes,
            "clips" => &mut self.clips,
            _ => return,
        };
        if generated(id) {
            return;
        }
        if present {
            set.insert(id.to_owned());
        } else {
            set.remove(id);
        }
    }
}

/// Moving clips and changing tempo leave every MIDI clip's span in ticks
/// intact. Reuse the spans from expansion of the validated score while
/// resolving the new positions and all authored audio under the new clock.
pub(crate) fn retimed_end(
    score: &Value,
    rate: u32,
    floor: u64,
    spans: &BTreeMap<String, u64>,
    authored: &Authored,
) -> Result<u64> {
    measure(score, rate, floor, Some(spans), Some(authored))
}

fn measure(
    score: &Value,
    rate: u32,
    floor: u64,
    spans: Option<&BTreeMap<String, u64>>,
    authored: Option<&Authored>,
) -> Result<u64> {
    let clock = Clock::new(rate, u64::MAX, score)?;
    let mut last = floor.max(1);
    let mut reach = |end: u64| last = last.max(end);
    if let Some(events) = authored {
        for (kind, ids) in [("notes", &events.notes), ("clips", &events.clips)] {
            for id in ids {
                reach(clock.span(score, &score[kind][id]["span"])?[1]);
            }
        }
    } else {
        for kind in ["notes", "clips"] {
            for (key, row) in rows(score, kind)? {
                if !generated(key) {
                    reach(clock.span(score, &row["span"])?[1]);
                }
            }
        }
    }
    for (_, region) in rows(score, "regions")? {
        reach(clock.span(score, region)?[1]);
    }
    for kind in ["instruments", "effects"] {
        for (_, node) in rows(score, kind)? {
            for (_, control) in node["graph"]["nodes"].as_object().into_iter().flatten() {
                for event in control["events"].as_array().into_iter().flatten() {
                    if let Some(at) = event["frame"].as_u64() {
                        let ramp = event["ramp"].as_u64().unwrap_or(0).max(1);
                        reach(at.saturating_add(ramp));
                    }
                }
            }
        }
    }
    let bar = Meter::read(score)?.bar();
    if let Some(playlist) = score.get("playlist") {
        let stop = |tick: u64, span| {
            clock.tick_frame(tick.checked_add(span).context("Clip position overflow")?)
        };
        if let Some(spans) = spans {
            let mut count = 0;
            for (key, place) in rows(playlist, "placements")? {
                let tick = place["tick"].as_u64().context("Invalid clip tick")?;
                let span = spans.get(key).context("Missing clip span")?;
                let end = stop(tick, *span)?;
                ensure!(clock.tick_frame(tick)? < end, "Clip {key} outside the song");
                reach(end);
                count += 1;
            }
            ensure!(count == spans.len(), "Unexpected clip span");
            for (_, marker) in rows(playlist, "markers")? {
                reach(clock.tick_frame(marker.as_u64().context("Invalid marker")?)?);
            }
        } else {
            let list = Playlist::read(score)?;
            for (key, place) in &list.placements {
                let p = list
                    .patterns
                    .get(&place.pattern)
                    .with_context(|| format!("Clip {key} plays unknown notes {}", place.pattern))?;
                reach(stop(place.tick, place.span_ticks(p, bar))?);
            }
            for &marker in list.markers.values() {
                reach(clock.tick_frame(marker)?);
            }
        }
    }
    let end = clock.bar_line(last, bar)?;
    ensure!(
        end <= MAX_SECONDS * u64::from(rate),
        "The song would be longer than {} hours",
        MAX_SECONDS / 3600
    );
    Ok(end)
}

pub(crate) fn backing(project: &Value) -> Result<(&str, u64)> {
    let arrangement = &project["metadata"]["arrangement"];
    let (id, frames) = if arrangement.is_null() {
        (&project["output"], &project["frames"])
    } else {
        ensure!(
            arrangement.get("backing_frames").is_some(),
            "This song comes from an earlier build. Now a song keeps the length of the \
             project it was built on. Open the song in an earlier build or start a new one."
        );
        (&arrangement["backing"], &arrangement["backing_frames"])
    };
    Ok((
        id.as_str().context("backing")?,
        frames
            .as_u64()
            .filter(|&frames| frames > 0)
            .context("backing frames")?,
    ))
}

pub(crate) fn floor(project: &Value) -> Result<u64> {
    let (id, frames) = backing(project)?;
    let node = &project["nodes"][id];
    let silent = node["op"] == "patch"
        && node["graph"]["nodes"].as_object().is_some_and(|nodes| {
            nodes.values().all(|n| {
                n["op"] == "control"
                    && n["value"].as_f64() == Some(0.)
                    && n.get("events").is_none()
                    && n.get("curve").is_none()
            })
        });
    Ok(if silent { 1 } else { frames })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn retiming_matches_a_fresh_measurement_across_metered_clip_boundaries() -> Result<()> {
        let mut score = json!({
            "meter":[7,8], "tempo":[[0,98.125],["7/2",143]],
            "playlist":{
                "patterns":{"riff":{"name":"Riff","events":{},"parts":{"bass":{
                    "n":{"tick":3360,"duration":240,"pitch":48,"velocity":90}
                }}}},
                "placements":{
                    "a":{"pattern":"riff","track":"keys","tick":960,"offset":960},
                    "b":{"pattern":"riff","track":"keys","tick":0,"length":480,"mute":true}
                },
                "markers":{"Bridge":6721}
            },
            "clips":{"audio":{"span":[0,100]},"@pattern/a/n":{"span":[0,99999999]}}
        });
        let rate = 44100;
        let spans = BTreeMap::from([("a".into(), 5760), ("b".into(), 480)]);
        let check = |score: &Value, bars: u64| -> Result<()> {
            let expected = Clock::new(rate, u64::MAX, score)?.tick_frame(3360 * bars)?;
            assert_eq!(end(score, rate, 1)?, expected);
            assert_eq!(
                retimed_end(score, rate, 1, &spans, &Authored::read(score)?)?,
                expected
            );
            Ok(())
        };
        check(&score, 3)?;
        score["playlist"]["placements"]["a"]["tick"] = json!(4321);
        check(&score, 4)?;
        score["tempo"] = json!([[0, 123.45]]);
        score["playlist"]["placements"]["b"]["tick"] = json!(13000);
        check(&score, 5)?;
        score["clips"]["audio"]["span"] = json!([0,{"beat":21}]);
        check(&score, 6)
    }

    #[test]
    fn retiming_checks_clip_overflow_empty_spans_and_the_song_limit() -> Result<()> {
        let mut score = json!({"playlist":{
            "patterns":{"p":{"name":"Empty","events":{}}},
            "placements":{"c":{"pattern":"p","row":1,"tick":0,"length":1}}
        }});
        let spans = BTreeMap::from([("c".into(), 1)]);
        let measure = |score: &Value| retimed_end(score, 48000, 1, &spans, &Authored::read(score)?);
        let limit = MAX_SECONDS * 2 * crate::playlist::PPQ;
        score["playlist"]["placements"]["c"]["tick"] = json!(limit - 1);
        assert_eq!(measure(&score)?, MAX_SECONDS * 48000);
        for tick in [limit, u64::MAX] {
            score["playlist"]["placements"]["c"]["tick"] = json!(tick);
            assert!(measure(&score).is_err());
        }
        score["playlist"]["placements"]["c"]["tick"] = json!(0);
        score["tempo"] = json!([[0, 10000]]);
        assert!(measure(&score).is_err());
        Ok(())
    }
}
