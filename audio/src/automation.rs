//! Mixer math shared by the editor, the playback session and Batch.

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Optional editing limits on a custom graph control. The signal graph
/// ultimately uses float32, so the limits must remain distinct at that precision.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRange {
    pub min: f64,
    pub max: f64,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub step: bool,
}

impl ControlRange {
    pub fn valid(&self) -> bool {
        let (min, max) = (self.min as f32, self.max as f32);
        min.is_finite()
            && max.is_finite()
            && min < max
            && (!self.step || (self.min.fract() == 0. && self.max.fract() == 0.))
            && self.unit.chars().count() <= 32
            && !self.unit.chars().any(char::is_control)
    }

    pub fn contains(&self, value: f32) -> bool {
        (self.min as f32..=self.max as f32).contains(&value) && (!self.step || value.fract() == 0.)
    }
}

/// Map the normalized mixer EQ width to a peak's Q or a shelf's slope.
/// Do this after interpolation so an automated sweep matches the knob.
pub fn eq_q_or_slope(width: f64, shelf: bool) -> f64 {
    let w = width.clamp(0.0, 1.0);
    if shelf {
        (1.2 - 0.9 * w).clamp(0.25, 1.2)
    } else {
        2.0_f64.powf(2.0 - 4.0 * w)
    }
}

/// Bend a segment's progress from zero to one. A positive amount reaches
/// the destination earlier. Splitting the exponential into subsegments
/// scales its bend by each subsegment's share of the original duration.
pub fn bend_fraction(fraction: f64, amount: f64) -> f64 {
    if amount.abs() < 1e-12 {
        return fraction;
    }
    let exponent = -6. * amount;
    (fraction * exponent).exp_m1() / exponent.exp_m1()
}

/// Validate against ordered points in either ticks or frames.
pub fn validate_bends(
    points: &[(u64, f64)],
    linear: bool,
    bends: &BTreeMap<u64, f64>,
) -> Result<()> {
    ensure!(
        linear || bends.is_empty(),
        "Step automation cannot have bends"
    );
    for (&start, amount) in bends {
        ensure!((-1.0..=1.0).contains(amount), "Bends range from -1 to 1");
        ensure!(
            points
                .binary_search_by_key(&start, |p| p.0)
                .is_ok_and(|i| i + 1 < points.len()),
            "Bend at {start} must start a segment"
        );
    }
    Ok(())
}

/// Interpolate a strictly ordered lane in its own time units. Hold both
/// endpoints and apply a step on the exact frame or tick of its point.
pub fn value(points: &[(u64, f64)], linear: bool, at: u64) -> f64 {
    curved_value(points, linear, &BTreeMap::new(), at)
}

/// Evaluate a lane with optional per-segment bends at the given time.
pub fn curved_value(
    points: &[(u64, f64)],
    linear: bool,
    bends: &BTreeMap<u64, f64>,
    at: u64,
) -> f64 {
    let i = points.partition_point(|&(time, _)| time <= at);
    if i == 0 {
        return points.first().map_or(0.0, |p| p.1);
    }
    let (start, from) = points[i - 1];
    if !linear || i == points.len() || at == start {
        return from;
    }
    let (end, to) = points[i];
    let fraction = (at - start) as f64 / (end - start) as f64;
    let progress = bends
        .get(&start)
        .map_or(fraction, |&bend| bend_fraction(fraction, bend));
    from + (to - from) * progress
}

/// FL Studio's project panning law (Project general settings).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PanLaw {
    /// Constant-power balance: 0 dB at center, the far side falls off.
    #[default]
    Circular,
    /// Linear balance (0 dB at center and hard pan).
    Triangular,
}

impl PanLaw {
    /// Left/right linear gains for a stereo balance control (track faders
    /// and individual notes): strictly `[1.0, 1.0]` at center so chained
    /// tracks stay unity.
    pub fn balance(self, pan: f64) -> [f64; 2] {
        let p = pan.clamp(-1.0, 1.0);
        if p == 0.0 {
            return [1.0, 1.0];
        }
        match self {
            Self::Circular => {
                if p > 0.0 {
                    [(1.0 - p).sqrt(), 1.0]
                } else {
                    [1.0, (1.0 + p).sqrt()]
                }
            }
            Self::Triangular => [1.0 - p.max(0.0), 1.0 + p.min(0.0)],
        }
    }
}
