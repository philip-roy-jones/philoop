//! A row owns the target links and a list of independent clip placements.
//! Only the source curves are persisted. The song-tick lane is rebuilt on load.
use super::*;
use serde::{de, ser::SerializeStruct, Deserializer, Serializer};
use std::{borrow::Cow, collections::BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipSource {
    pub points: Vec<(u64, f64)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bends: BTreeMap<u64, f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationClip {
    pub id: String,
    pub tick: u64,
    pub length: u64,
    /// One-based Playlist row. When omitted, the clip follows its automation source.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::playlist::deserialize_some"
    )]
    pub row: Option<u16>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub source: ClipSource,
}

/// A source is always a flat lane. The outer lane supplies interpolation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClipEdit {
    Add {
        id: String,
        tick: u64,
        length: u64,
        #[serde(default, deserialize_with = "read_source")]
        source: Lane,
    },
    Move {
        id: String,
        tick: u64,
    },
    Row {
        id: String,
        row: Option<u16>,
    },
    Trim {
        id: String,
        tick: u64,
        length: u64,
    },
    Slip {
        id: String,
        delta: i64,
    },
    Slice {
        id: String,
        at: u64,
        new_id: String,
    },
    Duplicate {
        id: String,
        tick: u64,
        new_id: String,
        #[serde(default)]
        linked: bool,
    },
    Mute {
        id: String,
        mute: bool,
    },
    Delete {
        id: String,
    },
    Source {
        id: String,
        #[serde(deserialize_with = "read_source")]
        source: Lane,
    },
    Visible {
        id: String,
        #[serde(deserialize_with = "read_source")]
        source: Lane,
    },
    Unlink {
        id: String,
    },
}

/// Internally tagged commands buffer map keys as strings. Decode with the
/// JSON map-key reader so ticks in a source's bend map stay numeric.
fn read_source<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Lane, D::Error> {
    serde_json::from_value(Value::deserialize(deserializer)?).map_err(de::Error::custom)
}

impl Serialize for Lane {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let legacy = self.clips.is_empty();
        let bends = legacy && !self.bends.is_empty();
        let mut state = serializer.serialize_struct("Lane", 2 + usize::from(bends))?;
        if legacy {
            state.serialize_field("points", &self.points)?;
            if bends {
                state.serialize_field("bends", &self.bends)?;
            }
        } else {
            state.serialize_field("clips", &self.clips)?;
        }
        state.serialize_field("mode", &self.mode)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Lane {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Saved {
            points: Option<Vec<(u64, f64)>>,
            bends: Option<BTreeMap<u64, f64>>,
            clips: Option<Vec<AutomationClip>>,
            #[serde(default)]
            mode: Mode,
            #[serde(default, rename = "bypass")]
            _legacy_bypass: de::IgnoredAny,
        }
        let saved = Saved::deserialize(deserializer)?;
        let mut lane = Self {
            mode: saved.mode,
            ..Self::default()
        };
        match (saved.points, saved.clips) {
            (Some(points), None) => {
                lane.points = points;
                lane.bends = saved.bends.unwrap_or_default();
            }
            (None, Some(clips)) if saved.bends.is_none() => {
                lane.clips = clips;
                lane.validate_clips().map_err(de::Error::custom)?;
                lane.resolve_clips();
            }
            _ => {
                return Err(de::Error::custom(
                    "Supply automation points or clips, never both",
                ))
            }
        }
        Ok(lane)
    }
}

impl ClipSource {
    fn from_lane(lane: Lane) -> Result<Self> {
        ensure!(lane.clips.is_empty(), "A clip cannot contain other clips");
        Ok(Self {
            points: lane.points,
            bends: lane.bends,
        })
    }
}

impl AutomationClip {
    fn new(id: String, tick: u64, length: u64, source: ClipSource) -> Self {
        Self {
            id,
            tick,
            length,
            row: None,
            offset: 0,
            mute: false,
            link: None,
            source,
        }
    }

    pub fn lane(&self, mode: Mode) -> Lane {
        Lane {
            points: self.source.points.clone(),
            bends: self.source.bends.clone(),
            mode,
            ..Lane::default()
        }
    }

    /// The editable portion, in absolute song ticks. Include the end point.
    pub fn visible_lane(&self, mode: Mode) -> Lane {
        self.lane(mode).crop(
            self.offset,
            self.offset.saturating_add(self.length),
            self.tick,
        )
    }

    fn replace_visible(&self, source: Lane, mode: Mode) -> Result<ClipSource> {
        ensure!(source.clips.is_empty(), "A clip cannot contain other clips");
        let stop = self.tick + self.length;
        ensure!(
            source
                .points
                .iter()
                .all(|&(t, _)| (self.tick..=stop).contains(&t)),
            "Automation points must stay inside the clip"
        );
        source.validate_shape()?;
        Ok(self.replace_range(source, mode, self.tick, stop))
    }

    fn replace_range(&self, source: Lane, mode: Mode, from: u64, to: u64) -> ClipSource {
        let mut original = self.lane(mode);
        let local = |t: u64| self.offset + (t - self.tick);
        let (start, end) = (local(from), local(to));
        original.split_at(start);
        original.split_at(end);
        let start_at = original.points.partition_point(|p| p.0 < start);
        let end_at = original.points.partition_point(|p| p.0 <= end);
        original.points.splice(
            start_at..end_at,
            source.points.into_iter().map(|(t, v)| (local(t), v)),
        );
        original.bends.retain(|&t, _| {
            t < start
                || t > end
                || (t == end && original.points.binary_search_by_key(&end, |p| p.0).is_ok())
        });
        original
            .bends
            .extend(source.bends.into_iter().map(|(t, b)| (local(t), b)));
        if let Some((t, _)) = original.points.last() {
            original.bends.remove(t);
        }
        ClipSource {
            points: original.points,
            bends: original.bends,
        }
    }

    fn split(&mut self, at: u64, new_id: String) -> Result<Self> {
        ensure!(
            at > self.tick && at < self.tick + self.length,
            "Slice inside the automation clip"
        );
        let mut right = self.clone();
        self.length = at - self.tick;
        right.id = new_id;
        right.link = None;
        right.tick = at;
        right.length -= self.length;
        right.offset += self.length;
        Ok(right)
    }
}

fn free_id<'a>(ids: impl Iterator<Item = &'a str>) -> String {
    let taken: BTreeSet<_> = ids.collect();
    (1u64..)
        .map(|i| i.to_string())
        .find(|id| !taken.contains(id.as_str()))
        .unwrap()
}

fn index(clips: &[AutomationClip], id: &str) -> Result<usize> {
    clips
        .iter()
        .position(|clip| clip.id == id)
        .context("Unknown automation clip")
}

fn replace_source(clips: &mut [AutomationClip], i: usize, source: ClipSource) {
    if let Some(link) = clips[i].link.clone() {
        for clip in clips
            .iter_mut()
            .filter(|clip| clip.link.as_ref() == Some(&link))
        {
            clip.source.clone_from(&source);
        }
    } else {
        clips[i].source = source;
    }
}

impl Lane {
    /// Expose an existing continuous lane as a single clip until the first clip edit.
    pub fn clips(&self, bar: u64) -> Cow<'_, [AutomationClip]> {
        if !self.clips.is_empty() || self.points.is_empty() {
            return Cow::Borrowed(&self.clips);
        }
        let bar = bar.max(1);
        let tick = self.points[0].0 / bar * bar;
        let end = self
            .points
            .last()
            .unwrap()
            .0
            .div_ceil(bar)
            .saturating_mul(bar);
        let length = end.saturating_sub(tick).max(bar).min(u64::MAX - tick);
        let source = ClipSource {
            points: self.points.iter().map(|&(t, v)| (t - tick, v)).collect(),
            bends: self.bends.iter().map(|(&t, &b)| (t - tick, b)).collect(),
        };
        Cow::Owned(vec![AutomationClip::new("1".into(), tick, length, source)])
    }

    pub fn next_clip_id(&self) -> String {
        if self.clips.is_empty() && !self.points.is_empty() {
            return "2".into();
        }
        free_id(self.clips.iter().map(|c| c.id.as_str()))
    }

    /// All stored points, even in muted clips and outside a trim.
    pub fn all_points(&self) -> impl Iterator<Item = &(u64, f64)> {
        self.points
            .iter()
            .filter(|_| self.clips.is_empty())
            .chain(self.clips.iter().flat_map(|c| &c.source.points))
    }

    pub fn flatten(&self) -> Self {
        Self {
            points: self.points.clone(),
            bends: self.bends.clone(),
            mode: self.mode,
            clips: vec![],
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode == Mode::Step {
            self.bends.clear();
            for clip in &mut self.clips {
                clip.source.bends.clear();
            }
        }
        if !self.clips.is_empty() {
            self.resolve_clips();
        }
    }

    pub fn map_values(&mut self, convert: impl Fn(f64) -> f64) {
        if self.clips.is_empty() {
            for (_, v) in &mut self.points {
                *v = convert(*v);
            }
        } else {
            for clip in &mut self.clips {
                for (_, v) in &mut clip.source.points {
                    *v = convert(*v);
                }
            }
            self.resolve_clips();
        }
    }

    pub(super) fn validate_clips(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        let mut links = BTreeMap::new();
        let mut end = 0;
        for clip in &self.clips {
            crate::playlist::validate_clip_row(clip.row)?;
            ensure!(
                clip.id
                    .parse::<u64>()
                    .is_ok_and(|n| n > 0 && n.to_string() == clip.id)
                    && ids.insert(&clip.id),
                "Use distinct positive integer automation clip IDs"
            );
            ensure!(clip.length > 0, "Automation clip length must be positive");
            ensure!(
                clip.tick >= end,
                "Clips for the same automation source cannot overlap"
            );
            end = clip
                .tick
                .checked_add(clip.length)
                .context("Automation clip tick overflow")?;
            clip.offset
                .checked_add(clip.length)
                .context("Automation clip offset overflow")?;
            if let Some(link) = &clip.link {
                ensure!(
                    !link.is_empty()
                        && links
                            .insert(link, &clip.source)
                            .is_none_or(|s| s == &clip.source),
                    "Linked automation clips need identical sources"
                );
            }
            let source = &clip.source;
            ensure!(
                source.points.windows(2).all(|p| p[0].0 < p[1].0)
                    && source.points.iter().all(|p| p.1.is_finite()),
                "Invalid automation source points"
            );
            philoop_engine::automation::validate_bends(
                &source.points,
                self.mode == Mode::Linear,
                &source.bends,
            )?;
        }
        Ok(())
    }

    fn split_at(&mut self, at: u64) {
        if self.points.first().is_some_and(|p| p.0 < at)
            && self.points.last().is_some_and(|p| p.0 > at)
            && self.points.binary_search_by_key(&at, |p| p.0).is_err()
        {
            self.set(at, self.value(at).unwrap());
        }
    }

    /// Only the two surrounding segments are needed to interpolate the cut points.
    fn window(&self, start: u64, end: u64, tick: u64) -> Self {
        let left = self
            .points
            .partition_point(|p| p.0 < start)
            .saturating_sub(1);
        let right = (self.points.partition_point(|p| p.0 <= end) + 1).min(self.points.len());
        let points = &self.points[left..right];
        let Some(&(first, _)) = points.first() else {
            return self.flatten();
        };
        let last = points.last().unwrap().0;
        let part = Self {
            points: points.to_vec(),
            bends: self
                .bends
                .range(first..last)
                .map(|(&t, &b)| (t, b))
                .collect(),
            mode: self.mode,
            ..Self::default()
        };
        part.crop(start, end, tick)
    }

    /// Restrict a flat lane to [start, end], moving the retained data to tick.
    fn crop(mut self, start: u64, end: u64, tick: u64) -> Self {
        if self.points.is_empty() {
            return self;
        }
        self.split_at(start);
        self.split_at(end);
        let left = self.points.partition_point(|p| p.0 < start);
        let right = self.points.partition_point(|p| p.0 <= end);
        if left == right {
            let at = if left == 0 { end } else { start };
            self.set(at, self.value(at).unwrap());
        }
        let shift = |t: u64| tick.saturating_add(t - start);
        self.points.retain(|p| (start..=end).contains(&p.0));
        let last = self.points.last().unwrap().0;
        for p in &mut self.points {
            p.0 = shift(p.0);
        }
        self.bends = self
            .bends
            .range(start..last)
            .map(|(&t, &b)| (shift(t), b))
            .collect();
        self
    }

    /// Each placement owns its start. Hold the preceding value until that tick,
    /// including when two clips meet at different heights.
    fn resolve_clips(&mut self) {
        let mut flat = Self {
            mode: self.mode,
            ..Self::default()
        };
        for clip in &self.clips {
            if clip.mute || clip.source.points.is_empty() {
                continue;
            }
            let part = clip.visible_lane(self.mode);
            let first = part.points[0];
            if let Some(&(end, value)) = flat.points.last() {
                if (self.mode == Mode::Linear || flat.points.len() == 1) && first.1 != value {
                    let before = clip.tick - 1;
                    if end != before {
                        flat.set(before, flat.value(before).unwrap());
                    }
                }
                if end == clip.tick {
                    flat.points.pop();
                    if first.1 != value {
                        flat.bends.remove(&(clip.tick - 1));
                    }
                }
                if first.0 > clip.tick {
                    flat.points.push((clip.tick, first.1));
                }
            }
            flat.points.extend(part.points);
            flat.bends.extend(part.bends);
        }
        self.points = flat.points;
        self.bends = flat.bends;
    }

    pub fn active(&self) -> bool {
        !self.points.is_empty()
    }

    /// Mute the clips `silent` picks by their own Playlist lane. A curve
    /// without clips follows its source and passes `None`.
    pub(crate) fn silence(&mut self, silent: impl Fn(Option<u16>) -> bool) {
        if self.clips.is_empty() {
            if silent(None) {
                self.points.clear();
                self.bends.clear();
            }
            return;
        }
        for clip in &mut self.clips {
            clip.mute |= silent(clip.row);
        }
        self.resolve_clips();
    }

    pub(crate) fn commit_clips(&self, mut clips: Vec<AutomationClip>) -> Result<Self> {
        clips.sort_by_key(|c| c.tick);
        let mut links = BTreeMap::<String, usize>::new();
        for clip in &clips {
            if let Some(link) = &clip.link {
                *links.entry(link.clone()).or_default() += 1;
            }
        }
        for clip in &mut clips {
            if clip.link.as_ref().is_some_and(|key| links[key] == 1) {
                clip.link = None;
            }
        }
        let mut next = Self {
            clips,
            mode: self.mode,
            ..Self::default()
        };
        next.validate_clips()?;
        next.resolve_clips();
        Ok(next)
    }

    /// The editor and the agent use these same edits. New placements are independent
    /// unless the caller requests a linked copy.
    pub fn edit_clip(&self, bar: u64, edit: ClipEdit) -> Result<Self> {
        let mut clips = self.clips(bar).into_owned();
        match edit {
            ClipEdit::Add {
                id,
                tick,
                length,
                source,
            } => {
                clips.push(AutomationClip::new(
                    id,
                    tick,
                    length,
                    ClipSource::from_lane(source)?,
                ));
            }
            ClipEdit::Move { id, tick } => {
                let i = index(&clips, &id)?;
                clips[i].tick = tick;
            }
            ClipEdit::Row { id, row } => {
                let i = index(&clips, &id)?;
                clips[i].row = row;
            }
            ClipEdit::Trim { id, tick, length } => {
                let i = index(&clips, &id)?;
                let old = clips[i].tick;
                if tick >= old {
                    clips[i].offset = clips[i]
                        .offset
                        .checked_add(tick - old)
                        .context("Automation offset overflow")?;
                } else {
                    let delta = old - tick;
                    if let Some(extra) = delta.checked_sub(clips[i].offset).filter(|&t| t > 0) {
                        let link = clips[i].link.clone();
                        for c in &mut clips {
                            if c.id != id && (link.is_none() || c.link != link) {
                                continue;
                            }
                            c.offset = c
                                .offset
                                .checked_add(extra)
                                .context("Automation offset overflow")?;
                            for point in &mut c.source.points {
                                point.0 = point
                                    .0
                                    .checked_add(extra)
                                    .context("Automation source overflow")?;
                            }
                            c.source.bends = c
                                .source
                                .bends
                                .iter()
                                .map(|(&t, &b)| (t + extra, b))
                                .collect();
                        }
                    }
                    clips[i].offset -= delta;
                }
                clips[i].tick = tick;
                clips[i].length = length;
            }
            ClipEdit::Slip { id, delta } => {
                let i = index(&clips, &id)?;
                clips[i].offset = clips[i].offset.saturating_add_signed(delta);
            }
            ClipEdit::Slice { id, at, new_id } => {
                let i = index(&clips, &id)?;
                let right = clips[i].split(at, new_id)?;
                clips.push(right);
            }
            ClipEdit::Duplicate {
                id,
                tick,
                new_id,
                linked,
            } => {
                let i = index(&clips, &id)?;
                if linked && clips[i].link.is_none() {
                    clips[i].link = Some(free_id(clips.iter().filter_map(|c| c.link.as_deref())));
                }
                let mut copy = clips[i].clone();
                copy.tick = tick;
                copy.id = new_id;
                if !linked {
                    copy.link = None;
                }
                clips.push(copy);
            }
            ClipEdit::Mute { id, mute } => {
                let i = index(&clips, &id)?;
                clips[i].mute = mute;
            }
            ClipEdit::Unlink { id } => {
                let i = index(&clips, &id)?;
                clips[i].link = None;
            }
            ClipEdit::Delete { id } => {
                clips.remove(index(&clips, &id)?);
            }
            ClipEdit::Source { id, source } => {
                let i = index(&clips, &id)?;
                replace_source(&mut clips, i, ClipSource::from_lane(source)?);
            }
            ClipEdit::Visible { id, source } => {
                let i = index(&clips, &id)?;
                let replacement = clips[i].replace_visible(source, self.mode)?;
                replace_source(&mut clips, i, replacement);
            }
        }
        self.commit_clips(clips)
    }

    /// Split at the edit boundaries. A step on the cut belongs to the right
    /// fragment, so the gap holds the value heard immediately before the cut.
    pub(super) fn edit_clip_time(
        &self,
        start: u64,
        stop: u64,
        insert: bool,
    ) -> Result<Option<Self>> {
        let span = stop - start;
        let mut clips = self.clips.clone();
        for at in [Some(start), (!insert).then_some(stop)]
            .into_iter()
            .flatten()
        {
            if let Some(i) = clips
                .iter()
                .position(|c| c.tick < at && c.tick + c.length > at)
            {
                let id = free_id(clips.iter().map(|c| c.id.as_str()));
                let right = clips[i].split(at, id)?;
                if insert && self.mode == Mode::Step {
                    let left = &mut clips[i];
                    let boundary = left.offset + left.length;
                    if let Ok(point) = left.source.points.binary_search_by_key(&boundary, |p| p.0) {
                        if point > 0
                            && left.source.points[point - 1].1 != left.source.points[point].1
                        {
                            left.link = None;
                            left.source.points.remove(point);
                        }
                    }
                }
                clips.push(right);
            }
        }
        if !insert {
            clips.retain(|c| c.tick < start || c.tick >= stop);
        }
        for clip in clips.iter_mut().filter(|c| c.tick >= start) {
            if insert {
                clip.tick = clip
                    .tick
                    .checked_add(span)
                    .context("Automation tick overflow")?;
            } else {
                clip.tick -= span;
            }
        }
        let next = self.commit_clips(clips)?;
        Ok((next != *self).then_some(next))
    }

    /// Record into existing clip sources. A punch through a gap creates a new
    /// placement there and leaves all other placements editable.
    pub(super) fn record_clips(&mut self, initial: f64, points: &[(u64, f64)]) {
        if points.is_empty() {
            return;
        }
        let mut flat = self.flatten();
        flat.record(initial, points);
        let mut used = None;
        let mut ids = (1u64..).map(|n| n.to_string());
        for pass in passes(points) {
            let mut at = pass[0].0;
            let last = pass.last().unwrap().0;
            let end = last.saturating_add(1);
            let mut added = Vec::new();
            let mut i = self.clips.partition_point(|c| c.tick + c.length <= at);
            if at == last
                && i > 0
                && self.clips[i - 1].tick + self.clips[i - 1].length == at
                && self.clips.get(i).is_none_or(|c| c.tick > at)
            {
                i -= 1;
            }
            loop {
                let next = self.clips.get(i).map_or(u64::MAX, |c| c.tick);
                if at < next || i == self.clips.len() {
                    let floor = if i == 0 {
                        0
                    } else {
                        self.clips[i - 1].tick + self.clips[i - 1].length
                    };
                    let from = at.saturating_sub(1).max(floor);
                    let to = end.min(next);
                    let part = flat.window(from, to, 0);
                    let source = ClipSource {
                        points: part.points,
                        bends: part.bends,
                    };
                    let used = used.get_or_insert_with(|| {
                        self.clips
                            .iter()
                            .map(|c| c.id.clone())
                            .collect::<BTreeSet<_>>()
                    });
                    let id = ids.find(|id| !used.contains(id)).unwrap();
                    added.push(AutomationClip::new(id, from, to - from, source));
                    if next > last || i == self.clips.len() {
                        break;
                    }
                    at = next;
                }
                let clip = &self.clips[i];
                let from = at.saturating_sub(1).max(clip.tick);
                let stop = clip.tick + clip.length;
                let to = end.min(stop);
                let part = flat.window(from, to, from);
                let replacement = clip.replace_range(part, self.mode, from, to);
                replace_source(&mut self.clips, i, replacement);
                self.clips[i].mute = false;
                i += 1;
                if stop > last || (stop == last && self.clips.get(i).is_none_or(|c| c.tick > stop))
                {
                    break;
                }
                at = stop;
            }
            if !added.is_empty() {
                self.clips.extend(added);
                self.clips.sort_by_key(|c| c.tick);
            }
        }
        self.resolve_clips();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn curve() -> Lane {
        let mut lane = Lane::default();
        lane.set(0, 0.1);
        lane.set(100, 0.9);
        lane.bend(0, -0.75);
        lane
    }

    fn clip() -> Lane {
        Lane::default()
            .edit_clip(
                100,
                ClipEdit::Add {
                    id: "1".into(),
                    tick: 100,
                    length: 100,
                    source: curve(),
                },
            )
            .unwrap()
    }

    fn round_trip(lane: &Lane) {
        lane.validate_shape().unwrap();
        let value = json!(lane);
        assert_eq!(value.get("points").is_some(), lane.clips.is_empty());
        assert_eq!(serde_json::from_value::<Lane>(value).unwrap(), *lane);
    }

    fn close(left: &Lane, a: u64, right: &Lane, b: u64) {
        let x = left.value(a).unwrap();
        let y = right.value(b).unwrap();
        assert!((x - y).abs() < 1e-12, "{a}: {x} != {b}: {y}");
    }

    #[test]
    fn a_curve_bypassed_in_an_older_song_plays_and_is_saved_without_the_switch() {
        for shape in [
            json!({"points":[[0,0.25],[100,1.0]],"bends":{"0":0.5}}),
            json!({"clips":[{"id":"1","tick":0,"length":100,"source":{"points":[[0,0.5]]}}]}),
        ] {
            let current: Lane = serde_json::from_value(shape.clone()).unwrap();
            for bypass in [true, false] {
                let mut old = shape.clone();
                old["bypass"] = json!(bypass);
                let lane: Lane = serde_json::from_value(old).unwrap();
                assert!(lane.active());
                assert_eq!(lane, current);
                assert!(json!(lane).get("bypass").is_none());
            }
        }
    }

    #[test]
    fn legacy_is_one_inferred_placement_until_an_edit() {
        let mut lane = Lane::default();
        assert!(lane.clips(100).is_empty());
        lane.set(200, 0.1);
        let clip = &lane.clips(100)[0];
        assert_eq!((clip.tick, clip.length), (200, 100));
        lane.set(350, 0.9);
        lane.bend(200, -0.6);
        round_trip(&lane);
        let moved = lane
            .edit_clip(
                100,
                ClipEdit::Move {
                    id: "1".into(),
                    tick: 500,
                },
            )
            .unwrap();
        assert_eq!(moved.points, [(500, 0.1), (650, 0.9)]);
        assert_eq!(moved.clips[0].length, 200);
        assert_eq!(moved.bends[&500], -0.6);
        assert_eq!(moved.clips[0].visible_lane(Mode::Linear), moved.flatten());
        assert_eq!(moved.next_clip_id(), "2");
        round_trip(&moved);
    }

    #[test]
    fn clip_rows_keep_automation_links_without_changing_playback() -> Result<()> {
        let one = clip();
        let place = |id: &str, row| ClipEdit::Row { id: id.into(), row };
        for row in [0, 501] {
            assert!(one.edit_clip(100, place("1", Some(row))).is_err());
        }
        let edit = serde_json::from_value(json!({"action":"row","id":"1","row":500}))?;
        let placed = one.edit_clip(100, edit)?;
        assert_eq!(placed.flatten(), one.flatten());
        assert_eq!(placed.edit_clip(100, place("1", None))?, one);
        let both = placed.edit_clip(
            100,
            ClipEdit::Duplicate {
                id: "1".into(),
                tick: 200,
                new_id: "2".into(),
                linked: true,
            },
        )?;
        assert_eq!(both.clips[1].row, Some(500));
        let moved = both.edit_clip(100, place("2", Some(1)))?;
        assert_eq!(moved.clips[0].row, Some(500));
        assert_eq!(moved.clips[1].row, Some(1));
        assert!(moved.clips[0].link.is_some());
        assert_eq!(moved.clips[1].link, moved.clips[0].link);
        assert_eq!(moved.flatten(), both.flatten());
        round_trip(&moved);
        let split = moved.edit_clip(
            100,
            ClipEdit::Slice {
                id: "2".into(),
                at: 220,
                new_id: "3".into(),
            },
        )?;
        assert_eq!(split.clips[2].row, Some(1));
        round_trip(&split);
        Ok(())
    }

    #[test]
    fn persisted_clip_sources_roundtrip_through_json_and_commands() {
        let lane = clip();
        round_trip(&lane);
        let action = json!({"action":"source","id":"1","source":curve()});
        let op: ClipEdit = serde_json::from_value(action.clone()).unwrap();
        assert_eq!(json!(op), action);
        assert_eq!(lane.edit_clip(100, op).unwrap(), lane);
        let op: ClipEdit = serde_json::from_str(&action.to_string()).unwrap();
        assert_eq!(json!(op), action);
        let mut invalid = json!(lane);
        invalid["points"] = json!([[0, 0.42]]);
        assert!(serde_json::from_value::<Lane>(invalid).is_err());
        let mut invalid = json!(lane);
        invalid["clips"][0]["mute"] = json!(true);
        invalid["clips"][0]["source"]["points"] = json!([[0, 0.3], [0, 0.6]]);
        assert!(serde_json::from_value::<Lane>(invalid).is_err());
    }

    #[test]
    fn clip_boundaries_hold_heights_and_do_not_ramp_across_gaps() {
        for mode in [Mode::Linear, Mode::Step] {
            for tick in [200, 201, 280] {
                let mut first = clip();
                first.set_mode(mode);
                let both = first
                    .edit_clip(
                        100,
                        ClipEdit::Duplicate {
                            id: "1".into(),
                            new_id: "2".into(),
                            linked: false,
                            tick,
                        },
                    )
                    .unwrap();
                round_trip(&both);
                for t in 0..tick {
                    close(&both, t, &first, t);
                }
                for t in 0..=100 {
                    close(&both, tick + t, &first, 100 + t);
                }
                let one = both
                    .edit_clip(
                        100,
                        ClipEdit::Mute {
                            id: "2".into(),
                            mute: true,
                        },
                    )
                    .unwrap();
                assert_eq!(one.flatten(), first.flatten());
                let none = one
                    .edit_clip(
                        100,
                        ClipEdit::Mute {
                            id: "1".into(),
                            mute: true,
                        },
                    )
                    .unwrap();
                assert!(!none.active() && none.points.is_empty());
                assert_eq!(none.all_points().count(), 4);
                round_trip(&none);
            }
        }
    }

    #[test]
    fn trimming_and_slipping_a_bend_preserves_hidden_points() {
        let base = clip();
        let trim = base
            .edit_clip(
                100,
                ClipEdit::Trim {
                    id: "1".into(),
                    tick: 120,
                    length: 50,
                },
            )
            .unwrap();
        assert_eq!(trim.clips[0].offset, 20);
        assert_eq!(trim.clips[0].source, base.clips[0].source);
        for t in 120..=170 {
            close(&trim, t, &base, t);
        }
        let slip = trim
            .edit_clip(
                100,
                ClipEdit::Slip {
                    id: "1".into(),
                    delta: 15,
                },
            )
            .unwrap();
        for t in 120..=170 {
            close(&slip, t, &base, t + 15);
        }
        let extended = trim
            .edit_clip(
                100,
                ClipEdit::Trim {
                    id: "1".into(),
                    tick: 80,
                    length: 150,
                },
            )
            .unwrap();
        for t in 0..250 {
            close(&extended, t, &base, t);
        }
        let mut change = trim.clips[0].visible_lane(Mode::Linear);
        change.set(149, 0.77);
        let edited = trim
            .edit_clip(
                100,
                ClipEdit::Visible {
                    id: "1".into(),
                    source: change,
                },
            )
            .unwrap();
        round_trip(&edited);
        let all = edited
            .edit_clip(
                100,
                ClipEdit::Trim {
                    id: "1".into(),
                    tick: 100,
                    length: 100,
                },
            )
            .unwrap();
        for t in (100..=120).chain(170..=200) {
            close(&all, t, &base, t);
        }
        assert_eq!(all.value(149), Some(0.77));
    }

    #[test]
    fn linked_clips_share_edits_until_unlinked() {
        let lane = clip()
            .edit_clip(
                100,
                ClipEdit::Duplicate {
                    id: "1".into(),
                    tick: 300,
                    new_id: "2".into(),
                    linked: true,
                },
            )
            .unwrap();
        let mut points = curve();
        points.set(25, 0.55);
        let edited = lane
            .edit_clip(
                100,
                ClipEdit::Source {
                    id: "2".into(),
                    source: points,
                },
            )
            .unwrap();
        round_trip(&edited);
        for t in [125, 325] {
            assert_eq!(edited.value(t), Some(0.55));
        }
        let unique = edited
            .edit_clip(100, ClipEdit::Unlink { id: "1".into() })
            .unwrap();
        assert!(unique.clips.iter().all(|c| c.link.is_none()));
        let changed = unique
            .edit_clip(
                100,
                ClipEdit::Source {
                    id: "1".into(),
                    source: curve(),
                },
            )
            .unwrap();
        assert_ne!(changed.value(125), changed.value(325));
        let last = changed
            .edit_clip(100, ClipEdit::Delete { id: "1".into() })
            .unwrap();
        assert_eq!(
            last.edit_clip(100, ClipEdit::Delete { id: "2".into() })
                .unwrap(),
            Lane::default()
        );
    }

    #[test]
    fn slice_and_time_edits_keep_bends_and_bounds() {
        let base = clip();
        let split = base
            .edit_clip(
                100,
                ClipEdit::Slice {
                    id: "1".into(),
                    at: 138,
                    new_id: "2".into(),
                },
            )
            .unwrap();
        assert_eq!(split.clips[1].offset, 38);
        round_trip(&split);
        for t in 0..220 {
            close(&split, t, &base, t);
        }
        let insert = base.edit_time(130, 150, true).unwrap().unwrap();
        for t in 0..130 {
            close(&insert, t, &base, t);
        }
        for t in 130..150 {
            close(&insert, t, &base, 130);
        }
        for t in 150..250 {
            close(&insert, t, &base, t - 20);
        }
        let delete = base.edit_time(130, 150, false).unwrap().unwrap();
        for t in 0..130 {
            close(&delete, t, &base, t);
        }
        for t in 130..190 {
            close(&delete, t, &base, t + 20);
        }
        round_trip(&insert);
        round_trip(&delete);
    }

    #[test]
    fn recording_inside_a_clip_preserves_its_other_segments_and_placement() {
        let base = clip();
        let mut lane = base.clone();
        lane.record(0.5, &[(120, 0.33), (159, 0.4)]);
        assert_eq!(lane.clips.len(), 1);
        assert_eq!(lane.value(120), Some(0.33));
        assert_eq!(lane.value(159), Some(0.4));
        for t in (0..120).chain(160..=200) {
            close(&lane, t, &base, t);
        }
        round_trip(&lane);
    }

    #[test]
    fn recording_across_boundaries_or_in_gaps_matches_one_continuous_ride() {
        for mode in [Mode::Linear, Mode::Step] {
            let mut base = clip()
                .edit_clip(
                    100,
                    ClipEdit::Duplicate {
                        id: "1".into(),
                        new_id: "2".into(),
                        linked: false,
                        tick: 300,
                    },
                )
                .unwrap();
            base.set_mode(mode);
            for (from, to) in [
                (0, 20),
                (101, 130),
                (190, 330),
                (250, 280),
                (210, 399),
                (375, 420),
            ] {
                let mut recorded = base.clone();
                let mut flat = base.flatten();
                let punch = [(from, 0.88), (to, 0.44)];
                recorded.record(0.0, &punch);
                flat.record(0.0, &punch);
                round_trip(&recorded);
                for tick in 0..450 {
                    close(&recorded, tick, &flat, tick);
                }
            }
        }
    }

    #[test]
    fn punches_at_a_clip_start_do_not_write_or_unmute_its_predecessor() {
        for (previous, muted) in [(0, false), (0, true), (50, false)] {
            let mut lane = clip()
                .edit_clip(
                    100,
                    ClipEdit::Add {
                        id: "2".into(),
                        tick: 0,
                        length: 100 - previous,
                        source: curve(),
                    },
                )
                .unwrap()
                .edit_clip(
                    100,
                    ClipEdit::Mute {
                        id: "2".into(),
                        mute: muted,
                    },
                )
                .unwrap();
            let left = lane.clips[0].clone();
            lane.record(0., &[(100, 0.77), (105, 0.66)]);
            assert_eq!(lane.clips.len(), 2);
            assert_eq!(lane.clips[0], left);
            assert_eq!(lane.value(100), Some(0.77));
            assert_eq!(lane.value(105), Some(0.66));
            round_trip(&lane);
        }
        let mut lane = clip();
        lane.record(0., &[(100, 0.7)]);
        assert_eq!(lane.clips.len(), 1);
        assert_eq!(lane.clips[0].tick, 100);
        assert_eq!(lane.value(100), Some(0.7));
        lane.record(0., &[(200, 0.3)]);
        assert_eq!(lane.clips.len(), 1);
        assert_eq!(lane.value(200), Some(0.3));
        round_trip(&lane);
    }

    #[test]
    fn inserting_time_at_a_step_moves_the_jump_with_the_right_fragment() {
        let mut source = Lane::default();
        source.set_mode(Mode::Step);
        source.set(0, 0.);
        source.set(50, 1.);
        let mut row = Lane::default();
        row.set_mode(Mode::Step);
        let original = row
            .edit_clip(
                100,
                ClipEdit::Add {
                    id: "1".into(),
                    tick: 0,
                    length: 100,
                    source: source.clone(),
                },
            )
            .unwrap();
        let inserted = original.edit_time(50, 60, true).unwrap().unwrap();
        let flat = source.edit_time(50, 60, true).unwrap().unwrap();
        for t in 0..120 {
            close(&inserted, t, &flat, t);
        }
        assert_eq!(inserted.clips.len(), 2);
        assert_eq!(inserted.clips[1].tick, 60);
        round_trip(&inserted);
    }

    #[test]
    fn a_single_step_at_the_end_of_a_clip_holds_until_the_next_clip() {
        let mut source = Lane::default();
        source.set(100, 0.8);
        let mut row = Lane::default();
        row.set_mode(Mode::Step);
        let first = row
            .edit_clip(
                100,
                ClipEdit::Add {
                    id: "1".into(),
                    tick: 0,
                    length: 100,
                    source,
                },
            )
            .unwrap();
        let mut next = Lane::default();
        next.set(0, 0.2);
        let both = first
            .edit_clip(
                100,
                ClipEdit::Add {
                    id: "2".into(),
                    tick: 100,
                    length: 100,
                    source: next,
                },
            )
            .unwrap();
        assert_eq!(both.value(0), Some(0.8));
        assert_eq!(both.value(99), Some(0.8));
        assert_eq!(both.value(100), Some(0.2));
        round_trip(&both);
    }

    #[test]
    fn invalid_clip_edits_are_atomic() {
        let lane = clip();
        for edit in [
            ClipEdit::Duplicate {
                id: "1".into(),
                new_id: "2".into(),
                tick: 199,
                linked: true,
            },
            ClipEdit::Move {
                id: "1".into(),
                tick: u64::MAX,
            },
            ClipEdit::Trim {
                id: "1".into(),
                tick: 20,
                length: 0,
            },
            ClipEdit::Slice {
                id: "1".into(),
                new_id: "1".into(),
                at: 110,
            },
            ClipEdit::Slice {
                id: "1".into(),
                new_id: "3".into(),
                at: 200,
            },
            ClipEdit::Source {
                id: "1".into(),
                source: lane.clone(),
            },
        ] {
            assert!(lane.edit_clip(100, edit).is_err());
        }
        assert_eq!(lane, clip());
    }
}
