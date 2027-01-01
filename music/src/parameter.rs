//! Parameter metadata shared by editing, discovery and automation.
//! Bind the same declaration to a track before using its stable Playlist key.
pub mod native;
pub mod pact;
pub mod patch;
pub mod sampler;
pub use native::{EqField, Mixer, Performance, Scale, Slot, Strip, Unit};

use crate::automation::{device_target, Lane, Mode};
use anyhow::{ensure, Context, Result};
use philoop_engine::pact::spec::{Manifest, ParamCurve, ParamKind, ParamSpec};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Display {
    Gain,
    Pan,
    Percent,
    Standard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub spec: ParamSpec,
    pub name: String,
    pub source: Option<String>,
    pub base: f64,
    pub display: Display,
}

/// A playback control in its native units. Both the editor and validation
/// resolve this from the owning device, including controls created by users.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub name: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: bool,
    pub unit: String,
}

impl Target {
    fn continuous(name: &str, value: f64, min: f64, max: f64, unit: &str) -> Self {
        Self {
            name: name.into(),
            value,
            min,
            max,
            step: false,
            unit: unit.into(),
        }
    }

    fn switch(name: &str, enabled: bool) -> Self {
        Self {
            step: true,
            ..Self::continuous(name, f64::from(enabled), 0., 1., "")
        }
    }
}

impl Parameter {
    /// A free automation curve is edited as a percentage of each linked control's range.
    pub fn automation_curve() -> Self {
        Self::scaled(
            "curve",
            None,
            "Automation",
            Scale::new(0., 1., 0.5, Unit::Percent),
            0.5,
        )
    }

    pub fn plugin(p: &ParamSpec, value: f64, device: &str) -> Self {
        let name = if p.group.is_empty() || p.group == p.name {
            p.name.clone()
        } else {
            format!("{} · {}", p.group, p.name)
        };
        Self {
            spec: p.clone(),
            name,
            source: Some(device.into()),
            base: value,
            display: Display::Standard,
        }
    }

    pub fn bind(mut self, key: String) -> Self {
        self.spec.key = key;
        self
    }

    pub fn mode(&self) -> Mode {
        if self.spec.kind == ParamKind::Float {
            Mode::Linear
        } else {
            Mode::Step
        }
    }

    /// Preview and commit use the same lane type and manual value before the first point.
    pub fn record(&self, saved: Option<&Lane>, points: &[(u64, f64)]) -> Lane {
        let mut lane = saved.cloned().unwrap_or_else(|| Lane {
            mode: self.mode(),
            ..Lane::default()
        });
        lane.record(self.base.clamp(self.spec.min, self.spec.max), points);
        lane
    }

    pub fn validate_value(&self, value: f64) -> bool {
        value.is_finite()
            && (self.spec.min..=self.spec.max).contains(&value)
            && (self.mode() == Mode::Linear || value.fract() == 0.)
    }

    pub fn compatible(&self, other: &Self) -> bool {
        let (a, b) = (&self.spec, &other.spec);
        self.display == other.display
            && a.kind == b.kind
            && a.min == b.min
            && a.max == b.max
            && a.unit == b.unit
            && a.labels == b.labels
            && (self.display == Display::Gain
                || a.key == b.key
                || (a.id == b.id && a.name == b.name && a.group == b.group))
    }

    fn native(key: &str, source: Option<&str>, target: Target, labels: Option<[&str; 2]>) -> Self {
        let Target {
            name,
            value,
            min,
            max,
            step,
            unit,
        } = target;
        let labels =
            labels.or_else(|| (step && min == 0. && max == 1.).then_some(["Disabled", "Enabled"]));
        let kind = if labels.is_some() {
            ParamKind::Enum
        } else if step {
            ParamKind::Int
        } else {
            ParamKind::Float
        };
        let curve = if unit.eq_ignore_ascii_case("Hz") && min > 0. {
            ParamCurve::Log
        } else {
            ParamCurve::Linear
        };
        let display = if unit == "%" && max == 1. {
            Display::Percent
        } else {
            Display::Standard
        };
        let spec = ParamSpec {
            id: 0,
            key: key.into(),
            name: name.clone(),
            group: String::new(),
            unit,
            kind,
            min,
            max,
            default: value,
            curve,
            skew: None,
            labels: labels.into_iter().flatten().map(str::to_owned).collect(),
            automatable: true,
            modulatable: false,
            readonly: false,
        };
        Self {
            name,
            source: source.map(str::to_owned),
            spec,
            base: value,
            display,
        }
    }

    fn scaled(key: &str, source: Option<&str>, name: &str, scale: Scale, value: f64) -> Self {
        let (unit, display, labels) = match scale.unit {
            Unit::Pan => ("", Display::Pan, None),
            Unit::Gain => ("", Display::Gain, None),
            Unit::Switch(labels) => ("", Display::Standard, Some(labels)),
            Unit::Percent => ("%", Display::Percent, None),
            Unit::Db => ("dB", Display::Standard, None),
            Unit::Hz => ("Hz", Display::Standard, None),
            Unit::Bpm => ("BPM", Display::Standard, None),
        };
        let target = Target {
            name: name.into(),
            value,
            min: scale.min,
            max: scale.max,
            step: labels.is_some(),
            unit: unit.into(),
        };
        let mut p = Self::native(key, source, target, labels);
        p.spec.default = scale.default;
        p.display = display;
        p
    }
}

fn owns_effect(score: &Value, track: &str, id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && score["effects"][id].is_object()
            && (score["tracks"][track]["effects"]
                .as_array()
                .is_some_and(|fx| fx.iter().any(|e| e == id))
                || score["playlist"]["bypassed"][id][0] == track),
        "Effect {id} is not on track {track}"
    );
    Ok(())
}

impl Mixer<'_> {
    fn resolve(self, score: &Value, track: &str) -> Result<Parameter> {
        let row = &score["tracks"][track];
        let scale = self.scale();
        let (source, name, value) = match self {
            Self::Track(field) => {
                let raw = &row[field.key()];
                (
                    None,
                    field.name(),
                    raw.as_f64()
                        .or_else(|| raw.as_bool().map(f64::from))
                        .unwrap_or(scale.default),
                )
            }
            Self::Eq(i, field) => {
                let band = crate::mixer::track_eq(row)?[i];
                let value = match field {
                    EqField::Db => band.db,
                    EqField::Hz => band.hz,
                    EqField::Width => band.width,
                };
                (
                    Some(["EQ · Low", "EQ · Mid", "EQ · High"][i]),
                    field.name(),
                    value,
                )
            }
            Self::Output(to) => {
                let value = crate::mixer::track_outputs(score, track)
                    .remove(to)
                    .with_context(|| format!("Track {track} has no connection to {to}"))?;
                (
                    Some("Output to"),
                    if to == "backing" {
                        "Master"
                    } else {
                        score["tracks"][to]["name"].as_str().unwrap_or(to)
                    },
                    value,
                )
            }
            Self::Slot(id, field) => {
                owns_effect(score, track, id)?;
                let value = match field {
                    Slot::Mix => score["playlist"]["fx"][id][field.key()]
                        .as_f64()
                        .unwrap_or(scale.default),
                    Slot::Bypass => f64::from(score["playlist"]["bypassed"][id][0] == track),
                };
                (Some(id), field.name(), value)
            }
        };
        Ok(Parameter::scaled(&self.key(), source, name, scale, value))
    }
}

impl Performance {
    fn resolve(self, score: &Value, track: &str) -> Result<Option<Parameter>> {
        let row = &score["tracks"][track];
        let scale = self.scale();
        let (source, base) = match self {
            Self::Swing if row["kind"] == "instrument" => {
                (None, row[self.key()].as_f64().unwrap_or(scale.default))
            }
            Self::Tempo if track == "backing" => {
                (Some("Transport"), crate::time::initial_bpm(score)?)
            }
            _ => return Ok(None),
        };
        Ok(Some(Parameter::scaled(
            self.key(),
            source,
            self.name(),
            scale,
            base,
        )))
    }
}

/// None denotes a PACT control, resolved against the pinned manifest where
/// the plugin files are available.
pub fn resolve(score: &Value, track: &str, key: &str) -> Result<Option<Parameter>> {
    let row = &score["tracks"][track];
    ensure!(
        track == "backing" || row.is_object(),
        "Unknown track {track}"
    );
    if let Some((kind, id, local)) = device_target(track, key) {
        let spec = &score[kind][id];
        if kind == "effects" {
            owns_effect(score, track, id)?;
        }
        if spec["op"] == "patch" {
            let target = patch::target(spec, local)
                .with_context(|| format!("Unknown or already automated patch control {key}"))?;
            let source = if kind == "effects" { id } else { "Instrument" };
            return Ok(Some(patch::bind(
                spec,
                &score["playlist"]["automation"][track],
                source,
                key,
                target,
            )));
        }
        ensure!(
            spec["op"] == "pact",
            "Expected a PACT plugin at {kind}/{id}"
        );
        ensure!(
            spec["automation"].get(local).is_none(),
            "{kind}/{id} already has automation for {local}"
        );
        return Ok(None);
    }
    if let Some(field) = sampler::Field::parse(key) {
        let sampler = serde_json::from_value(score["playlist"]["samplers"][track].clone())
            .context("Choose a Sampler track")?;
        return Ok(Some(field.parameter(&sampler)));
    }
    if let Some(mixer) = Mixer::parse(key) {
        return mixer.resolve(score, track).map(Some);
    }
    if let Some(field) = Performance::parse(key) {
        if let Some(control) = field.resolve(score, track)? {
            return Ok(Some(control));
        }
    }
    anyhow::bail!("Unknown automation control {key} on {track}")
}

/// Enumerate instance keys from the same declarations used to resolve saved lanes.
/// Load each device manifest once, independent of its editor implementation.
pub fn parameters(
    score: &Value,
    track: &str,
    mut load: impl FnMut(&Value) -> Result<Manifest>,
) -> Result<Vec<Parameter>> {
    let row = &score["tracks"][track];
    ensure!(
        track == "backing" || row.is_object(),
        "Unknown track {track}"
    );
    let mut result = Vec::new();
    let mut add = |key: &str| -> Result<()> {
        result.push(resolve(score, track, key)?.context("Expected native parameter")?);
        Ok(())
    };
    for field in Strip::ALL {
        add(field.key())?;
    }
    for i in 0..crate::mixer::DEFAULT_EQ_HZ.len() {
        for &field in EqField::ALL {
            add(&Mixer::Eq(i, field).key())?;
        }
    }
    for id in crate::mixer::track_outputs(score, track).keys() {
        add(&Mixer::Output(id).key())?;
    }
    if score["playlist"]["samplers"].get(track).is_some() {
        for field in sampler::Field::ALL {
            add(field.key())?;
        }
    }
    let effects = row["effects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            score["playlist"]["bypassed"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, slot)| slot[0] == track)
                .map(|(id, _)| id.as_str()),
        )
        .collect::<BTreeSet<_>>();
    for &id in &effects {
        for &field in Slot::ALL {
            add(&Mixer::Slot(id, field).key())?;
        }
    }
    for field in Performance::ALL {
        if let Some(control) = field.resolve(score, track)? {
            result.push(control);
        }
    }
    for (spec, prefix, source) in std::iter::once((
        &score["instruments"][track],
        "instrument/".to_string(),
        "Instrument",
    ))
    .chain(
        effects
            .into_iter()
            .map(|id| (&score["effects"][id], format!("effect/{id}/"), id)),
    ) {
        if spec["op"] == "patch" {
            result.extend(patch::parameters(
                spec,
                &score["playlist"]["automation"][track],
                &prefix,
                source,
            ));
        } else if spec["op"] == "pact" {
            let manifest = load(spec)?;
            let values = pact::current_params(&manifest, spec);
            for p in &manifest.params {
                if pact::can_automate(&manifest, spec, p) {
                    result.push(
                        Parameter::plugin(p, values[&p.key], &manifest.name)
                            .bind(format!("{prefix}{}", p.key)),
                    );
                }
            }
        }
    }
    Ok(result)
}

/// Only controls with a live processor override get a temporary ride during recording.
pub fn preview_path(score: &Value, track: &str, parameter: &str) -> Option<Value> {
    if let Some((kind, id, key)) = device_target(track, parameter) {
        return Some(if score[kind][id]["op"] == "patch" {
            json!([kind, id, "graph", "nodes", key, "value"])
        } else {
            json!([kind, id, "params", key])
        });
    }
    if let Some(field) = sampler::Field::parse(parameter).filter(|f| f.preview()) {
        return Some(json!(["playlist", "samplers", track, field.field()]));
    }
    Mixer::parse(parameter)
        .filter(|m| m.scale().continuous())
        .map(|m| m.path(track))
}

#[cfg(test)]
mod tests;
