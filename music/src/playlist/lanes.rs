//! A Playlist lane's name, color and light. A silent lane plays none of its
//! clips and leaves their own mutes alone.
use super::*;

/// What one lane shows and whether it plays. Lanes without an entry show
/// their number and play.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Row {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mute: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub solo: bool,
}

/// Lane fields to change. Absent fields stay as they are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowChange {
    /// An empty name shows the lane's number again.
    pub name: Option<String>,
    pub color: Option<Option<String>>,
    pub mute: Option<bool>,
    pub solo: Option<bool>,
}

/// Which lanes play, and where clips without a lane of their own sit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lanes {
    /// The soloed lanes during a solo, otherwise the muted ones.
    picked: BTreeSet<u16>,
    solo: bool,
    defaults: BTreeMap<String, u16>,
}

impl Lanes {
    fn with_order(mut self, order: impl Iterator<Item = String>) -> Self {
        if self.any_silent() {
            self.defaults = order
                .enumerate()
                .map(|(i, id)| (id, Playlist::default_clip_row(i)))
                .collect();
        }
        self
    }

    /// Soloed lanes play alone, even muted ones. Mutes count again after the solo.
    pub fn heard(&self, lane: u16) -> bool {
        self.picked.contains(&lane) == self.solo
    }

    pub fn any_silent(&self) -> bool {
        !self.picked.is_empty()
    }

    fn silences(&self, source: &str, row: Option<u16>) -> bool {
        self.any_silent()
            && !self.heard(
                row.or_else(|| self.defaults.get(source).copied())
                    .unwrap_or(1),
            )
    }

    pub(crate) fn silences_audio(&self, clip: &Value) -> bool {
        let source = clip["track"].as_str().unwrap_or_default();
        self.silences(source, clip_row(clip).ok().flatten())
    }
}

/// Whether a mute or solo keeps any lane silent, read from the score alone.
pub(crate) fn lanes_switched(score: &Value) -> bool {
    score["playlist"]["rows"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, row)| row["mute"] == true || row["solo"] == true)
}

/// The name of a lane without one of its own.
pub fn lane_name(lane: u16) -> String {
    format!("Lane {lane}")
}

impl Playlist {
    /// A lane's own name beside its number, or the number alone.
    pub fn lane_label(&self, lane: u16) -> String {
        let number = lane_name(lane);
        match self.rows.get(&lane).and_then(|row| row.name.as_ref()) {
            Some(name) => format!("{name} ({number})"),
            None => number,
        }
    }

    pub fn lanes(&self, score: &Value) -> Result<Lanes> {
        let lanes = self.lane_lights();
        if lanes.any_silent() {
            return Ok(lanes.with_order(self.playlist_order(&track_tree(score)?).into_iter()));
        }
        Ok(lanes)
    }

    /// Resolve lane lights against the current source and automation order.
    pub fn lanes_for_order(&self, order: &[String]) -> Lanes {
        self.lane_lights().with_order(order.iter().cloned())
    }

    fn lane_lights(&self) -> Lanes {
        let solo = self.rows.values().any(|row| row.solo);
        let picked: BTreeSet<_> = self
            .rows
            .iter()
            .filter(|(_, row)| if solo { row.solo } else { row.mute })
            .map(|(lane, _)| *lane)
            .collect();
        Lanes {
            picked,
            solo,
            defaults: BTreeMap::new(),
        }
    }

    /// Mute every clip on a silent lane. Only play the result, since saving it
    /// would turn the lane's light into mutes on its clips.
    pub fn heard(mut self, lanes: &Lanes) -> Self {
        if !lanes.any_silent() {
            return self;
        }
        for place in self.placements.values_mut() {
            place.mute |= lanes.silences(&place.track, place.row);
        }
        for (owner, curves) in &mut self.automation {
            for (parameter, lane) in curves {
                let source = format!("{owner}/{parameter}");
                lane.silence(|row| lanes.silences(&source, row));
            }
        }
        for (id, curve) in &mut self.curves {
            let source = format!("/{id}");
            curve.lane.silence(|row| lanes.silences(&source, row));
        }
        self
    }

    /// The Playlist as it plays, without the clips on silent lanes.
    pub fn playing(score: &Value) -> Result<Self> {
        let list = Self::read(score)?;
        let lanes = list.lanes(score)?;
        Ok(list.heard(&lanes))
    }

    /// Name, color, mute or solo one lane.
    pub fn row_edits(&self, lane: u16, change: &RowChange) -> Result<Vec<Value>> {
        validate_clip_row(Some(lane))?;
        let mut row = self.rows.get(&lane).cloned().unwrap_or_default();
        if let Some(name) = &change.name {
            let name = name.trim();
            row.name = (!name.is_empty() && name != lane_name(lane)).then(|| name.to_owned());
        }
        if let Some(color) = &change.color {
            ensure!(
                color.as_deref().is_none_or(valid_color),
                "Color must be #RRGGBB"
            );
            row.color.clone_from(color);
        }
        row.mute = change.mute.unwrap_or(row.mute);
        row.solo = change.solo.unwrap_or(row.solo);
        Ok(self.save_row(lane, &row))
    }

    /// Solo exactly `lanes`, clearing every other solo. An empty set ends the solo.
    pub fn solo_row_edits(&self, lanes: &BTreeSet<u16>) -> Result<Vec<Value>> {
        for lane in lanes {
            validate_clip_row(Some(*lane))?;
        }
        let touched: BTreeSet<_> = lanes.iter().chain(self.rows.keys()).copied().collect();
        Ok(touched
            .into_iter()
            .flat_map(|lane| {
                let mut row = self.rows.get(&lane).cloned().unwrap_or_default();
                row.solo = lanes.contains(&lane);
                self.save_row(lane, &row)
            })
            .collect())
    }

    /// Keep an entry once it exists. Edits to one field then merge and undo
    /// without touching the others.
    fn save_row(&self, lane: u16, row: &Row) -> Vec<Value> {
        let key = lane.to_string();
        let Some(old) = self.rows.get(&lane) else {
            return if *row == Row::default() {
                vec![]
            } else {
                vec![json!({"path":["playlist","rows",key],"value":row})]
            };
        };
        let (old, new) = (json!(old), json!(row));
        ["name", "color", "mute", "solo"]
            .into_iter()
            .filter(|field| old.get(field) != new.get(field))
            .map(|field| {
                put(
                    json!(["playlist", "rows", key, field]),
                    new.get(field).cloned(),
                )
            })
            .collect()
    }

    pub fn validate_lanes(&self, score: &Value) -> Result<()> {
        for key in score["playlist"]["rows"]
            .as_object()
            .into_iter()
            .flat_map(|rows| rows.keys())
        {
            ensure!(
                key.parse::<u16>().is_ok_and(|lane| {
                    (1..=TRACKS).contains(&usize::from(lane)) && lane.to_string() == *key
                }),
                "Playlist lanes are numbered 1 to {TRACKS}, not {key}"
            );
        }
        for (lane, row) in &self.rows {
            ensure!(
                row.name.as_ref().is_none_or(|name| !name.trim().is_empty()),
                "Lane {lane} needs a name or none at all"
            );
            ensure!(
                row.color.as_deref().is_none_or(valid_color),
                "Lane {lane} color must be #RRGGBB"
            );
        }
        Ok(())
    }
}
