//! Automation uses the same absolute song ticks as Playlist markers.

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod clips;
pub use clips::{AutomationClip, ClipEdit, ClipSource};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Linear,
    Step,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lane {
    /// Playback in song ticks. Derived from clips when placements exist.
    pub points: Vec<(u64, f64)>,
    /// Optional exponential bend by starting tick. Zero is a straight segment.
    pub bends: BTreeMap<u64, f64>,
    pub mode: Mode,
    pub bypass: bool,
    pub clips: Vec<AutomationClip>,
}

fn passes(points: &[(u64, f64)]) -> impl Iterator<Item = &[(u64, f64)]> {
    points.chunk_by(|a, b| a.0 <= b.0)
}

impl Lane {
    /// Insert a point or replace the value at the same tick.
    pub fn set(&mut self, tick: u64, value: f64) {
        match self.points.binary_search_by_key(&tick, |p| p.0) {
            Ok(index) => self.points[index].1 = value,
            Err(index) => {
                if index > 0 && index < self.points.len() {
                    let start = self.points[index - 1].0;
                    if let Some(&bend) = self.bends.get(&start) {
                        let end = self.points[index].0;
                        let fraction = (tick - start) as f64 / (end - start) as f64;
                        self.bends.insert(start, bend * fraction);
                        self.bends.insert(tick, bend * (1. - fraction));
                    }
                }
                self.points.insert(index, (tick, value));
            }
        }
    }

    /// Set the shape of the segment starting at this point. Zero restores
    /// straight interpolation.
    pub fn bend(&mut self, start: u64, amount: f64) {
        if self.mode == Mode::Linear
            && amount.is_finite()
            && amount != 0.
            && self
                .points
                .binary_search_by_key(&start, |p| p.0)
                .is_ok_and(|i| i + 1 < self.points.len())
        {
            self.bends.insert(start, amount.clamp(-1., 1.));
        } else {
            self.bends.remove(&start);
        }
    }

    /// Delete a point and any bends that no longer have a segment.
    pub fn remove(&mut self, tick: u64) {
        if let Ok(i) = self.points.binary_search_by_key(&tick, |p| p.0) {
            self.points.remove(i);
            self.bends.remove(&tick);
            if i > 0 && i == self.points.len() {
                self.bends.remove(&self.points[i - 1].0);
            }
        }
    }

    /// Move a point with its outgoing bend. The incoming segment keeps
    /// its shape as it stretches or shrinks.
    pub fn relocate(&mut self, from: u64, to: u64) {
        if from == to {
            return;
        }
        let Ok(i) = self.points.binary_search_by_key(&from, |p| p.0) else {
            return;
        };
        let (_, value) = self.points.remove(i);
        match self.points.binary_search_by_key(&to, |p| p.0) {
            Ok(i) => self.points[i].1 = value,
            Err(i) => self.points.insert(i, (to, value)),
        }
        if let Some(bend) = self.bends.remove(&from) {
            self.bends.insert(to, bend);
        } else {
            self.bends.remove(&to);
        }
        if let Some((tick, _)) = self.points.last() {
            self.bends.remove(tick);
        }
    }

    /// Paint a freehand segment or fill the snapped cells it crosses.
    /// For extreme zoom levels, distribute at most 8192 cells over the stroke.
    pub fn paint(&mut self, from: (u64, f64), to: (u64, f64), unit: Option<u64>) {
        let (left, right) = if from.0 <= to.0 {
            (from, to)
        } else {
            (to, from)
        };
        let mut stroke = Vec::new();
        if let Some(unit) = unit.filter(|&u| u > 0) {
            let span = right.0 - left.0;
            let intervals = span.div_ceil(unit);
            let steps = intervals.min(8191);
            let tick = |i: u64| {
                if i == steps {
                    return right.0;
                }
                let cell = (u128::from(i) * u128::from(intervals) / u128::from(steps)) as u64;
                left.0 + cell * unit
            };
            for i in 0..steps {
                let start = tick(i);
                let ratio = (start - left.0) as f64 / span as f64;
                let value = left.1 + ratio * (right.1 - left.1);
                stroke.push((start, value));
                let end = tick(i + 1) - 1;
                if self.mode == Mode::Linear && end > start {
                    stroke.push((end, value));
                }
            }
            stroke.push(right);
            let end = right.0.saturating_add(unit - 1);
            if end > right.0 {
                stroke.push((end, right.1));
            }
        } else {
            stroke.extend([left, right]);
        }
        let bypass = self.bypass;
        if self.points.is_empty() {
            self.write(&stroke);
        } else {
            self.record(left.1, &stroke);
        }
        self.bypass = bypass;
    }

    /// Replace just the intervals covered by this gesture. A loop wrap starts
    /// another interval, and the last visit to any tick wins.
    pub fn write(&mut self, points: &[(u64, f64)]) {
        for pass in passes(points) {
            let start = self.points.partition_point(|p| p.0 < pass[0].0);
            let end = self
                .points
                .partition_point(|p| p.0 <= pass[pass.len() - 1].0);
            let latest = pass
                .chunk_by(|a, b| a.0 == b.0)
                .map(|same| same[same.len() - 1]);
            if !self.bends.is_empty() {
                for (tick, _) in &self.points[start.saturating_sub(1)..end] {
                    self.bends.remove(tick);
                }
            }
            self.points.splice(start..end, latest);
            self.bypass = false;
        }
    }

    /// Guard the ticks on either side of each punch, so a partial loop pass
    /// keeps the preceding pass outside its range. A first recording keeps
    /// the manual value before the punch and in gaps, then holds its last point.
    pub fn record(&mut self, initial: f64, points: &[(u64, f64)]) {
        if !self.clips.is_empty() {
            self.record_clips(initial, points);
            return;
        }
        let Some(last) = points.iter().map(|p| p.0).max() else {
            return;
        };
        let first_recording = self.points.is_empty();
        for pass in passes(points) {
            if let Some(tick) = pass[0].0.checked_sub(1) {
                self.set(tick, self.value(tick).unwrap_or(initial));
            }
            let end = pass[pass.len() - 1].0;
            if let Some(tick) = end.checked_add(1) {
                if end < last || !first_recording {
                    self.set(tick, self.value(tick).unwrap_or(initial));
                }
            }
            self.write(pass);
        }
    }

    /// The curve itself, even when bypassed. Hold both endpoints.
    pub fn value(&self, tick: u64) -> Option<f64> {
        (!self.points.is_empty()).then(|| {
            philoop_engine::automation::curved_value(
                &self.points,
                self.mode == Mode::Linear,
                &self.bends,
                tick,
            )
        })
    }

    pub(crate) fn edit_time(&self, start: u64, stop: u64, insert: bool) -> Result<Option<Self>> {
        let span = stop
            .checked_sub(start)
            .context("Reversed automation range")?;
        if !self.clips.is_empty() && span > 0 {
            return self.edit_clip_time(start, stop, insert);
        }
        let at = self.points.partition_point(|p| p.0 < start);
        if span == 0 || at == self.points.len() {
            return Ok(None);
        }
        let mut next = self.clone();
        if insert {
            let hold =
                self.mode == Mode::Linear && at > 0 && self.points[at - 1].1 != self.points[at].1;
            if hold {
                next.set(start, self.value(start).unwrap());
            }
            for (tick, _) in &mut next.points[at..] {
                *tick = tick.checked_add(span).context("Automation tick overflow")?;
            }
            for (tick, bend) in next.bends.split_off(&start) {
                next.bends.insert(tick + span, bend);
            }
            if hold {
                next.points.insert(at, (start, next.points[at].1));
            }
        } else {
            let left = start.checked_sub(1);
            let right = self.value(stop).unwrap();
            if !self.bends.is_empty() && self.points[0].0 < stop {
                if let Some(tick) = left {
                    next.set(tick, self.value(tick).unwrap());
                }
                next.set(stop, right);
                if let Some(tick) = left {
                    next.bends.remove(&tick);
                }
            }
            let at = next.points.partition_point(|p| p.0 < start);
            let end = next.points.partition_point(|p| p.0 < stop);
            next.points.drain(at..end);
            for (tick, _) in &mut next.points[at..] {
                *tick -= span;
            }
            for (tick, bend) in next.bends.split_off(&start) {
                if tick >= stop {
                    next.bends.insert(tick - span, bend);
                }
            }
            if next.value(start) != Some(right)
                || left.is_some_and(|t| next.value(t) != self.value(t))
            {
                next.set(start, right);
                if let Some(tick) = left.filter(|&t| next.value(t) != self.value(t)) {
                    next.set(tick, self.value(tick).unwrap());
                }
            }
        }
        Ok((next != *self).then_some(next))
    }

    pub(crate) fn validate_shape(&self) -> Result<()> {
        self.validate_clips()?;
        ensure!(
            self.points.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "Automation ticks must be strictly increasing"
        );
        philoop_engine::automation::validate_bends(
            &self.points,
            self.mode == Mode::Linear,
            &self.bends,
        )
    }

    pub(crate) fn validate(&self, score: &Value, track: &str, parameter: &str) -> Result<()> {
        let target = crate::parameter::resolve(score, track, parameter)?;
        self.validate_shape()?;
        if let Some(control) = target {
            let (min, max) = (control.spec.min, control.spec.max);
            ensure!(
                control.mode() != Mode::Step || self.mode == Mode::Step,
                "{parameter} requires step automation"
            );
            ensure!(
                self.all_points().all(|p| control.validate_value(p.1)),
                "Automation for {track} {parameter} needs values from {min} to {max}"
            );
        }
        Ok(())
    }
}

/// A device parameter key may include a group name separated by a slash.
/// Return the score collection, node ID and complete parameter key.
pub fn device_target<'a>(
    track: &'a str,
    parameter: &'a str,
) -> Option<(&'static str, &'a str, &'a str)> {
    let (kind, id, key) = if let Some(key) = parameter.strip_prefix("instrument/") {
        ("instruments", track, key)
    } else {
        let (id, key) = parameter.strip_prefix("effect/")?.split_once('/')?;
        ("effects", id, key)
    };
    (!id.is_empty() && !key.is_empty()).then_some((kind, id, key))
}

/// Slot settings live outside the device's own key space. A plugin can
/// expose a parameter called "mix" or "bypass" without colliding with them.
pub fn slot_target(parameter: &str) -> Option<(&str, &str)> {
    parameter.strip_prefix("slot/")?.split_once('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_points_interpolate_and_hold_even_when_bypassed() {
        let mut lane = Lane {
            bypass: true,
            ..Lane::default()
        };
        assert_eq!(lane.value(0), None);
        lane.set(1200, 1.);
        lane.set(240, 0.);
        lane.set(240, -1.);
        assert_eq!(lane.points, [(240, -1.), (1200, 1.)]);
        assert_eq!(lane.value(0), Some(-1.));
        assert_eq!(lane.value(720), Some(0.));
        assert_eq!(lane.value(1500), Some(1.));
        lane.mode = Mode::Step;
        assert_eq!(lane.value(1199), Some(-1.));
        assert_eq!(lane.value(1200), Some(1.));
    }

    #[test]
    fn moving_points_keeps_both_segment_shapes_and_drops_orphans() {
        let mut lane = Lane {
            points: vec![(0, 0.), (20, 1.), (40, 0.)],
            ..Lane::default()
        };
        lane.bend(0, -0.5);
        lane.bend(20, 0.75);
        let midpoints = [lane.value(10), lane.value(30)];
        lane.relocate(20, 30);
        assert_eq!(lane.points, [(0, 0.), (30, 1.), (40, 0.)]);
        assert_eq!(lane.bends, BTreeMap::from([(0, -0.5), (30, 0.75)]));
        assert_eq!([lane.value(15), lane.value(35)], midpoints);
        lane.relocate(30, 40);
        assert_eq!(lane.points, [(0, 0.), (40, 1.)]);
        assert_eq!(lane.bends, BTreeMap::from([(0, -0.5)]));
        lane.relocate(0, 50);
        assert_eq!(lane.points, [(40, 1.), (50, 0.)]);
        assert!(lane.bends.is_empty());
    }

    #[test]
    fn snapped_brush_fills_whole_cells_in_both_directions() {
        for mode in [Mode::Linear, Mode::Step] {
            let mut lane = Lane {
                mode,
                points: vec![(0, 0.5), (14, 1.), (23, 0.), (40, 0.5)],
                bypass: true,
                ..Lane::default()
            };
            lane.bend(0, 0.75);
            lane.bend(23, -0.5);
            let original = lane.clone();
            lane.paint((8, 0.), (20, 0.75), Some(4));
            for tick in 8..24 {
                assert_eq!(lane.value(tick), Some(((tick - 8) / 4) as f64 * 0.25));
            }
            lane.paint((20, 0.75), (12, 0.25), Some(4));
            lane.paint((12, 0.25), (12, 1.), Some(4));
            assert!(lane.bypass);
            for tick in 0..=40 {
                let expected = match tick {
                    8..=11 => 0.,
                    12..=15 => 1.,
                    16..=19 => 0.5,
                    20..=23 => 0.75,
                    _ => original.value(tick).unwrap(),
                };
                assert!(
                    (lane.value(tick).unwrap() - expected).abs() < 1e-12,
                    "{mode:?} {tick}"
                );
            }
        }
    }

    #[test]
    fn freehand_replaces_only_the_interval_between_samples() {
        for mode in [Mode::Linear, Mode::Step] {
            let mut lane = Lane {
                mode,
                ..Lane::default()
            };
            lane.paint((6, 0.75), (6, 1.), None);
            assert_eq!(lane.points, [(6, 1.)]);
            lane.paint((8, 0.5), (4, 0.), None);
            assert_eq!(lane.value(3), Some(1.));
            assert_eq!(lane.value(4), Some(0.));
            assert_eq!(
                lane.value(6),
                Some(if mode == Mode::Step { 0. } else { 0.25 })
            );
            assert_eq!(lane.value(8), Some(0.5));
            assert_eq!(lane.value(9), Some(1.));
        }
    }

    #[test]
    fn painting_across_extreme_spans_keeps_endpoints_and_bounds_point_count() {
        let mut lane = Lane::default();
        lane.paint((0, 1.), (u64::MAX, 0.), Some(3));
        assert!(lane.points.len() <= 16384);
        assert!(lane.points.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(lane.value(0), Some(1.));
        assert_eq!(lane.value(u64::MAX), Some(0.));
    }

    #[test]
    fn writing_across_a_loop_replaces_only_the_intervals_visited() {
        let mut lane = Lane {
            points: (0..=9).map(|i| (i, 0.)).collect(),
            bends: BTreeMap::new(),
            mode: Mode::Step,
            bypass: true,
            ..Lane::default()
        };
        lane.write(&[]);
        assert!(lane.bypass);
        lane.write(&[(6, 1.), (8, 1.), (1, 1.), (1, 0.5), (3, 1.)]);
        assert!(!lane.bypass);
        assert_eq!(lane.mode, Mode::Step);
        assert_eq!(
            lane.points,
            [
                (0, 0.),
                (1, 0.5),
                (3, 1.),
                (4, 0.),
                (5, 0.),
                (6, 1.),
                (8, 1.),
                (9, 0.)
            ]
        );
        lane.write(&[(1, 0.), (9, 0.), (1, 0.5), (3, 1.)]);
        assert_eq!(lane.points, [(0, 0.), (1, 0.5), (3, 1.), (9, 0.)]);
    }

    #[test]
    fn first_ride_keeps_the_manual_setting_until_entry_and_in_loop_gaps() {
        let mut lane = Lane::default();
        lane.record(0.5, &[(8, 0.9), (10, 0.7), (2, 0.1), (4, 0.3)]);
        assert_eq!(lane.value(0), Some(0.5));
        assert_eq!(lane.value(1), Some(0.5));
        assert_eq!(lane.value(2), Some(0.1));
        assert_eq!(lane.value(4), Some(0.3));
        for tick in 5..8 {
            assert_eq!(lane.value(tick), Some(0.5));
        }
        assert_eq!(lane.value(8), Some(0.9));
        assert_eq!(lane.value(100), Some(0.7));
    }

    #[test]
    fn punches_restore_the_original_curve_on_both_sides_of_each_pass() {
        for mode in [Mode::Linear, Mode::Step] {
            let original = Lane {
                points: vec![(0, 0.), (8, 1.), (16, 0.)],
                bends: BTreeMap::new(),
                mode,
                bypass: true,
                ..Lane::default()
            };
            let mut lane = original.clone();
            lane.record(0.5, &[]);
            assert_eq!(lane, original);
            lane.record(0.5, &[(7, 0.), (11, 0.), (1, 1.), (3, 1.)]);
            assert!(!lane.bypass);
            for tick in 0..=16 {
                let expected = match tick {
                    1..=3 => Some(1.),
                    7..=11 => Some(0.),
                    _ => original.value(tick),
                };
                assert_eq!(lane.value(tick), expected, "{mode:?} tick {tick}");
            }
        }
    }

    #[test]
    fn a_partial_loop_pass_picks_up_the_previous_pass_at_the_next_tick() {
        let mut lane = Lane::default();
        lane.set(0, 1.);
        lane.record(1., &[(4, 0.), (8, 0.), (0, 0.5), (6, 0.5)]);
        assert_eq!(lane.points, [(0, 0.5), (6, 0.5), (7, 0.), (8, 0.), (9, 1.)]);
    }

    #[test]
    fn curved_segments_split_at_new_points_and_punch_boundaries() {
        let mut lane = Lane::default();
        lane.set(0, 0.);
        lane.set(100, 1.);
        lane.bend(0, 1.);
        assert!(lane.value(50).unwrap() > 0.95);
        lane.bend(0, -1.);
        assert!(lane.value(50).unwrap() < 0.05);
        let original = lane.clone();
        lane.set(25, lane.value(25).unwrap());
        assert_eq!(lane.bends, BTreeMap::from([(0, -0.25), (25, -0.75)]));
        for tick in 0..=100 {
            assert!((lane.value(tick).unwrap() - original.value(tick).unwrap()).abs() < 1e-12);
        }
        lane.record(0., &[(20, 0.8), (40, 0.8)]);
        for tick in 0..=100 {
            let expected = if (20..=40).contains(&tick) {
                0.8
            } else {
                original.value(tick).unwrap()
            };
            assert!(
                (lane.value(tick).unwrap() - expected).abs() < 1e-12,
                "{tick}"
            );
        }
        assert_eq!(lane.bends.keys().copied().collect::<Vec<_>>(), [0, 41]);
        lane.remove(100);
        assert!(!lane.bends.contains_key(&41));
        lane.remove(0);
        assert!(lane.bends.is_empty());
    }
}
