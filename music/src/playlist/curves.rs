//! A free curve stores normalized points once. Only its links reach the mixer.
use super::*;
use crate::{
    automation::{AutomationClip, ClipEdit, ClipSource, Mode},
    parameter::{self, Parameter},
};
use philoop_engine::pact::spec::{ParamKind, ParamSpec};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub lane: Lane,
    /// Local points survive removing the last placement. They never play on their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced: Option<ClipSource>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, CurveLink>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveLink {
    /// PACT ranges come from the pinned bundle. Native ranges are in the score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pact: Option<ParamSpec>,
}

fn valid_curve_id(id: &str) -> Result<()> {
    ensure!(
        id.parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == id),
        "Use a positive integer string as an automation curve ID"
    );
    Ok(())
}

fn validate_lane(lane: &Lane) -> Result<()> {
    lane.validate_shape()?;
    ensure!(
        lane.all_points().all(|p| (0.0..=1.0).contains(&p.1)),
        "Automation curve values must be between 0 and 1"
    );
    Ok(())
}

impl Curve {
    pub fn source_lane(&self, bar: u64) -> Lane {
        let clips = self.lane.clips(bar);
        let source = self
            .unplaced
            .as_ref()
            .or_else(|| clips.first().map(|c| &c.source));
        Lane {
            mode: self.lane.mode,
            points: source.map(|s| s.points.clone()).unwrap_or_default(),
            bends: source.map(|s| s.bends.clone()).unwrap_or_default(),
            ..Lane::default()
        }
    }

    pub fn source_length(&self, bar: u64) -> u64 {
        let bar = bar.max(1);
        let clips = self.lane.clips(bar);
        let source = self
            .unplaced
            .as_ref()
            .or_else(|| clips.first().map(|c| &c.source));
        let end = source.and_then(|s| s.points.last()).map_or(0, |p| p.0);
        end.div_ceil(bar).max(1).saturating_mul(bar)
    }

    fn save(&self, id: &str, lane: &Lane, unplaced: Option<&ClipSource>) -> Vec<Value> {
        let mut edits = vec![];
        if &self.lane != lane {
            edits.push(json!({"path":["playlist","curves",id,"lane"],"value":lane}));
        }
        if self.unplaced.as_ref() != unplaced {
            let mut edit = json!({"path":["playlist","curves",id,"unplaced"]});
            if let Some(source) = unplaced {
                edit["value"] = json!(source);
            }
            edits.push(edit);
        }
        edits
    }

    pub(super) fn timeline_edits(
        &self,
        id: &str,
        lane: &Lane,
        previous: &[AutomationClip],
    ) -> Vec<Value> {
        let unplaced = if lane.clips.is_empty() && lane.points.is_empty() {
            self.unplaced
                .as_ref()
                .or_else(|| previous.first().map(|c| &c.source))
        } else {
            None
        };
        self.save(id, lane, unplaced.filter(|s| !s.points.is_empty()))
    }

    pub fn record(&self, control: &Parameter, points: &[(u64, f64)]) -> Lane {
        let mut lane = self.lane.clone();
        let normalized: Vec<_> = points
            .iter()
            .map(|&(tick, value)| (tick, control.spec.normalize(value)))
            .collect();
        lane.record(control.spec.normalize(control.base), &normalized);
        lane
    }

    fn mapped(&self, spec: &ParamSpec) -> Lane {
        let mut lane = self.lane.clone();
        if spec.kind != ParamKind::Float {
            lane.set_mode(Mode::Step);
        }
        lane.map_values(|value| spec.denormalize(value));
        lane
    }
}

impl Playlist {
    /// Edit one local source, keeping placement positions, trims and mutes intact.
    pub fn curve_source_edits(&self, id: &str, bar: u64, source: Lane) -> Result<Vec<Value>> {
        let curve = self.curves.get(id).context("Unknown automation curve")?;
        ensure!(
            source.clips.is_empty(),
            "A curve source cannot contain placements"
        );
        validate_lane(&source)?;
        let shape = ClipSource {
            points: source.points,
            bends: source.bends,
        };
        let lane = Lane {
            mode: source.mode,
            ..Lane::default()
        };
        let mut clips = curve.lane.clips(bar).into_owned();
        if clips.is_empty() {
            return Ok(curve.save(id, &lane, (!shape.points.is_empty()).then_some(&shape)));
        }
        for clip in &mut clips {
            clip.source.clone_from(&shape);
            clip.link = Some("1".into());
        }
        Ok(curve.save(id, &lane.commit_clips(clips)?, None))
    }

    /// Place a fresh instance from the picker, never a trimmed or muted copy.
    pub fn place_curve_edits(&self, id: &str, bar: u64, mut edit: ClipEdit) -> Result<Vec<Value>> {
        let curve = self.curves.get(id).context("Unknown automation curve")?;
        let ClipEdit::Add { source, .. } = &mut edit else {
            bail!("Expected an automation placement");
        };
        *source = curve.source_lane(bar);
        let mut lane = curve.lane.edit_clip(bar, edit)?;
        if lane.clips.len() > 1 {
            let shape = curve.source_lane(bar);
            for clip in &mut lane.clips {
                if clip.source.points == shape.points && clip.source.bends == shape.bends {
                    clip.link = Some("1".into());
                }
            }
            lane.validate_shape()?;
        }
        Ok(curve.save(id, &lane, None))
    }

    pub fn next_curve_id(&self) -> String {
        (1..)
            .map(|i: u64| i.to_string())
            .find(|id| !self.curves.contains_key(id))
            .unwrap()
    }

    /// A leading slash distinguishes a free curve from an owner/parameter row.
    pub fn add_curve_edits(&self, score: &Value, id: &str) -> Result<Vec<Value>> {
        valid_curve_id(id)?;
        ensure!(
            !self.curves.contains_key(id),
            "Automation {id} already exists"
        );
        let mut order = self.playlist_order(&track_tree(score)?);
        order.push(format!("/{id}"));
        let mut edits = vec![if self.curves.is_empty() {
            json!({"path":["playlist","curves"],"value":{id:Curve::default()}})
        } else {
            json!({"path":["playlist","curves",id],"value":Curve::default()})
        }];
        edits.extend(self.order_edit(order, None));
        Ok(edits)
    }

    /// An empty lane keeps the row and its links. None removes the entire row.
    pub fn curve_edits(&self, score: &Value, id: &str, lane: Option<&Lane>) -> Result<Vec<Value>> {
        let curve = self.curves.get(id).context("Unknown automation curve")?;
        if let Some(lane) = lane {
            validate_lane(lane)?;
            let previous = curve.lane.clips(Meter::read(score)?.bar());
            return Ok(curve.timeline_edits(id, lane, &previous));
        }
        let mut edits = vec![if self.curves.len() == 1 {
            json!({"path":["playlist","curves"]})
        } else {
            json!({"path":["playlist","curves",id]})
        }];
        let row = format!("/{id}");
        let tree = track_tree(score)?;
        let order = self.playlist_order(&tree);
        edits.extend(self.pin_clip_rows(score, &order, order.iter().filter(|r| *r != &row))?);
        let fallback = self
            .default_order(&tree)
            .into_iter()
            .filter(|r| r != &row)
            .collect();
        edits.extend(self.remap_rows(Some(fallback), |r| (r != row).then(|| r.to_owned())));
        Ok(edits)
    }

    pub fn linked_curve(&self, track: &str, parameter: &str) -> Option<&str> {
        if self.curves.is_empty() {
            return None;
        }
        let parameter = self.stored_parameter(track, parameter);
        let key = format!("{}/{parameter}", master_key(track));
        self.curves
            .iter()
            .find_map(|(id, c)| c.targets.contains_key(&key).then_some(id.as_str()))
    }

    /// Bind a control without rewriting the curve or the control's manual value.
    pub fn link_curve_edits(
        &self,
        score: &Value,
        id: &str,
        track: &str,
        parameter: &str,
        control: Option<&Parameter>,
    ) -> Result<Vec<Value>> {
        let curve = self.curves.get(id).context("Unknown automation curve")?;
        let track = master_key(track);
        let parameter = self.stored_parameter(track, parameter);
        let key = format!("{track}/{parameter}");
        let mut targets = curve.targets.clone();
        if let Some(control) = control {
            if targets.contains_key(&key) {
                return Ok(vec![]);
            }
            ensure!(
                self.linked_curve(track, parameter).is_none()
                    && !self
                        .automation
                        .get(track)
                        .is_some_and(|m| m.contains_key(parameter)),
                "{key} already has automation"
            );
            ensure!(
                control.spec.key == parameter || connections::destination(parameter).is_some_and(|dst| connections::destination(&control.spec.key)==Some(dst)),
                "Expected control {parameter}"
            );
            let pact = parameter::resolve(score, track, parameter)?
                .is_none()
                .then(|| control.spec.clone());
            targets.insert(key, CurveLink { pact });
        } else if targets.remove(&key).is_none() {
            return Ok(vec![]);
        }
        Ok(vec![put_map(
            json!(["playlist", "curves", id, "targets"]),
            json!(targets),
        )])
    }

    pub(super) fn remap_links(&self, map: impl Fn(&str, &str) -> Option<String>) -> Vec<Value> {
        self.curves
            .iter()
            .filter_map(|(id, curve)| {
                let targets: BTreeMap<_, _> = curve
                    .targets
                    .iter()
                    .filter_map(|(key, link)| {
                        let (owner, parameter) = key.split_once('/')?;
                        Some((map(owner, parameter)?, link.clone()))
                    })
                    .collect();
                (targets != curve.targets)
                    .then(|| put_map(json!(["playlist", "curves", id, "targets"]), json!(targets)))
            })
            .collect()
    }

    /// The native-unit lanes for linked controls, without changing the saved Playlist.
    pub fn linked_lanes(&self, score: &Value) -> Result<BTreeMap<String, BTreeMap<String, Lane>>> {
        let mut links = BTreeSet::new();
        let mut lanes: BTreeMap<String, BTreeMap<String, Lane>> = BTreeMap::new();
        for (id, curve) in &self.curves {
            valid_curve_id(id)?;
            validate_lane(&curve.lane)?;
            if curve.unplaced.is_some() {
                ensure!(
                    curve.lane.points.is_empty() && curve.lane.clips.is_empty(),
                    "An unplaced automation curve cannot have placements"
                );
                validate_lane(&curve.source_lane(1))?;
            }
            for (key, link) in &curve.targets {
                let (track, parameter) = key
                    .split_once('/')
                    .context("Expected an automation target owner/parameter")?;
                ensure!(
                    self.stored_parameter(track, parameter) == parameter
                        && links.insert(key)
                        && !self
                            .automation
                            .get(track)
                            .is_some_and(|m| m.contains_key(parameter)),
                    "{key} already has automation"
                );
                let native = parameter::resolve(score, track, parameter)?;
                let spec = match (native.as_ref(), link.pact.as_ref()) {
                    (Some(control), None) => &control.spec,
                    (None, Some(spec))
                        if spec.key == parameter
                            && spec.automatable
                            && !spec.readonly
                            && spec.min < spec.max =>
                    {
                        spec
                    }
                    _ => bail!("Invalid automation target {key}"),
                };
                if !curve.lane.points.is_empty() || !curve.lane.clips.is_empty() {
                    let lane = curve.mapped(spec);
                    ensure!(
                        lane.all_points()
                            .all(|p| p.1.is_finite() && (spec.min..=spec.max).contains(&p.1)),
                        "Invalid automation range for {key}"
                    );
                    lanes
                        .entry(track.into())
                        .or_default()
                        .insert(parameter.into(), lane);
                }
            }
        }
        Ok(lanes)
    }

    /// Add the linked lanes to `automation`, for playing and reading controls.
    pub fn resolve_curves(&mut self, score: &Value) -> Result<()> {
        for (owner, lanes) in self.linked_lanes(score)? {
            self.automation.entry(owner).or_default().extend(lanes);
        }
        Ok(())
    }
}
