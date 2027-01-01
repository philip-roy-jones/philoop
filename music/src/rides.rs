use super::*;
use crate::parameter::{EqField, Slot, Strip};
use std::collections::BTreeMap;

type Control = (String, String, String);
#[derive(Default, Clone)]
pub(crate) struct Rides {
    released: BTreeMap<Control, f64>,
    held: BTreeMap<Control, f64>,
}

impl Rides {
    pub fn overrides<'a>(
        &'a self,
        kind: &'a str,
        id: &'a str,
    ) -> impl Iterator<Item = (&'a str, f64)> + 'a {
        self.held
            .iter()
            .chain(
                self.released
                    .iter()
                    .filter(|(k, _)| !self.held.contains_key(*k)),
            )
            .filter(move |((k, node, _), _)| k == kind && node == id)
            .map(|((_, _, field), value)| (field.as_str(), *value))
    }

    pub fn level(&self, kind: &str, id: &str, field: &str, original: f64) -> f64 {
        self.override_value(kind, id, field).unwrap_or(original)
    }
    pub fn override_value(&self, kind: &str, id: &str, field: &str) -> Option<f64> {
        if self.held.is_empty() && self.released.is_empty() {
            return None;
        }
        let key = (kind.to_owned(), id.to_owned(), field.to_owned());
        self.held
            .get(&key)
            .or_else(|| self.released.get(&key))
            .copied()
    }
    fn keys(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.held
            .keys()
            .chain(self.released.keys())
            .map(|(kind, id, field)| {
                if kind == "tracks" && field == Strip::Separation.key() {
                    ("dsp".to_owned(), id.clone())
                } else {
                    (kind.clone(), id.clone())
                }
            })
    }
}

fn valid_track_target(score: &Value, id: &str) -> bool {
    score["tracks"].get(id).is_some() || id == "backing"
}

fn control(score: &Value, edit: &Value) -> Result<(Control, f64)> {
    let p = edit["path"].as_array().context("Expected a mixer path")?;
    let value = edit["value"]
        .as_f64()
        .filter(|v| v.is_finite())
        .context("Fader value")?;
    let text = |i: usize| {
        p.get(i)
            .and_then(Value::as_str)
            .context("Expected a mixer path")
    };
    if p.len() == 3 && p[0] == "tracks" {
        let id = text(1)?;
        ensure!(valid_track_target(score, id), "Missing track");
        let field = text(2)?;
        let valid = match Strip::parse(field) {
            Some(Strip::Gain) => (0.0..=f32::MAX as f64).contains(&value),
            Some(control) if control.scale().continuous() => control.scale().contains(value),
            _ => false,
        };
        ensure!(valid, "Invalid fader");
        return Ok((("tracks".into(), id.into(), field.into()), value));
    }
    if p.len() == 4 && p[0] == "tracks" && (p[2] == "outputs" || p[2] == "sends") {
        let id = text(1)?;
        let dst = text(3)?;
        ensure!(
            valid_track_target(score, id) && valid_track_target(score, dst),
            "Missing track"
        );
        ensure!(
            (0.0..=f32::MAX as f64).contains(&value),
            "Invalid connection gain"
        );
        return Ok((("sends".into(), id.into(), dst.into()), value));
    }
    if p.len() == 5 && p[0] == "tracks" && p[2] == "eq" {
        let id = text(1)?;
        ensure!(valid_track_target(score, id), "Missing track");
        let band = text(3)?;
        ensure!(matches!(band, "0" | "1" | "2"), "Invalid EQ band");
        let field = text(4)?;
        ensure!(
            EqField::parse(field).is_some_and(|f| f.scale().contains(value)),
            "Invalid EQ value"
        );
        return Ok((("dsp".into(), id.into(), format!("{band}.{field}")), value));
    }
    if p.len() == 4 && p[0] == "playlist" && p[1] == "samplers" {
        let id = text(2)?;
        let key = format!("sampler/{}", text(3)?);
        let target =
            crate::parameter::resolve(score, id, &key)?.context("Expected a Sampler knob")?;
        ensure!(
            target.mode() == crate::automation::Mode::Linear && target.validate_value(value),
            "Invalid Sampler knob"
        );
        return Ok((("sampler_knobs".into(), id.into(), key), value));
    }
    if p.len() == 4 && p[0] == "playlist" && p[1] == "fx" && p[3] == Slot::Mix.key() {
        let id = text(2)?;
        ensure!(score["effects"].get(id).is_some(), "Missing effect");
        ensure!(Slot::Mix.scale().contains(value), "Invalid FX mix");
        return Ok((("fx_mix".into(), id.into(), Slot::Mix.key().into()), value));
    }
    if p.len() == 4 && matches!(text(0)?, "instruments" | "effects") && p[2] == "params" {
        let (kind, id, key) = (text(0)?, text(1)?, text(3)?);
        ensure!(
            score[kind][id]["op"] == "pact" && !key.is_empty(),
            "Expected a PACT control"
        );
        return Ok(((kind.into(), id.into(), key.into()), value));
    }
    if p.len() == 6
        && matches!(text(0)?, "instruments" | "effects")
        && p[2] == "graph"
        && p[3] == "nodes"
        && p[5] == "value"
    {
        let (kind, id, key) = (text(0)?, text(1)?, text(4)?);
        let target = crate::parameter::patch::target(&score[kind][id], key)
            .context("Expected a patch control")?;
        ensure!(
            (target.min..=target.max).contains(&value) && (!target.step || value.fract() == 0.),
            "Invalid patch control value"
        );
        return Ok(((kind.into(), id.into(), key.into()), value));
    }
    anyhow::bail!("Expected a mixer, PACT or patch path")
}

impl Session {
    /// Hold a group of simultaneous faders and knobs, release it for
    /// persistence, cancel only the current drag, settle confirmed
    /// releases, or reject the whole local chain after a conflict. Faders
    /// take `["tracks", id, "gain" | "pan" | "stereo_sep"]`, send levels
    /// `["tracks", id, "outputs", bus]`, PACT controls
    /// `["instruments" | "effects", id, "params", key]`, patch controls
    /// `["instruments" | "effects", id, "graph", "nodes", key, "value"]`.
    /// Always serialize with poll.
    pub fn ride(&mut self, phase: &str, edits: &[Value]) -> Result<()> {
        let mut next = self.score.rides.clone();
        match phase {
            "hold" | "release" => {
                ensure!(!self.blocked && !edits.is_empty(), "No playable gesture");
                next.held.clear();
                for edit in edits {
                    let (key, value) = control(&self.score.raw, edit)?;
                    next.held.insert(key, value);
                }
                if phase == "release" {
                    next.released.append(&mut next.held);
                }
            }
            "cancel" => next.held.clear(),
            "settle" => next.released.clear(),
            "reject" => next = Rides::default(),
            _ => anyhow::bail!("Unknown gesture phase"),
        }
        let keys: Keys = self.score.rides.keys().chain(next.keys()).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.score.rides, next);
        if let Some(audio) = &mut self.audio {
            if let Err(e) = audio.update(&self.score, &keys, false, self.version + 1, None) {
                if matches!(phase, "hold" | "release") {
                    self.score.rides = old;
                } else {
                    self.stop.stop();
                    self.release();
                }
                return Err(e);
            }
        }
        self.version += 1;
        Ok(())
    }
}

#[test]
fn ride_limits_follow_declared_parameters_and_preserve_manual_gain() {
    let score = json!({
        "tracks":{"keys":{}},
        "playlist":{"samplers":{"keys":crate::playlist::Sampler::default()}}
    });
    let accepts =
        |path: Value, value: f64| control(&score, &json!({"path":path,"value":value})).is_ok();
    for field in crate::parameter::sampler::Field::ALL {
        let path = json!(["playlist", "samplers", "keys", field.field()]);
        assert_eq!(accepts(path, 0.), field.preview());
    }
    for &field in EqField::ALL {
        let path = crate::parameter::Mixer::Eq(1, field).path("keys");
        let scale = field.scale();
        assert!(accepts(path.clone(), scale.min));
        assert!(accepts(path.clone(), scale.max));
        assert!(!accepts(path.clone(), scale.min - 1.));
        assert!(!accepts(path, scale.max + 1.));
    }
    assert!(accepts(json!(["tracks", "keys", "gain"]), 4.));
    assert!(accepts(json!(["tracks", "keys", "sends", "backing"]), 4.));
}

#[test]
fn pact_controls_preview_only_the_target_and_release_to_the_previous_value() -> Result<()> {
    let score = json!({"instruments":{"tone":{"op":"pact"}}});
    let edit = json!({"path":["instruments","tone","params","filter/cutoff"],"value":440.});
    let (key, value) = control(&score, &edit)?;
    let mut rides = Rides::default();
    rides.released.insert(key.clone(), 220.);
    rides.held.insert(key, value);
    let values = |r: &Rides| {
        r.overrides("instruments", "tone")
            .map(|(key, v)| (key.to_owned(), v))
            .collect::<Vec<_>>()
    };
    assert_eq!(values(&rides), [("filter/cutoff".into(), 440.)]);
    assert_eq!(rides.overrides("effects", "tone").count(), 0);
    rides.held.clear();
    assert_eq!(values(&rides), [("filter/cutoff".into(), 220.)]);
    assert!(control(&json!({}), &edit).is_err());
    Ok(())
}
