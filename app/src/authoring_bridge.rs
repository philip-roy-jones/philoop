use crate::windows::Win;
use eframe::egui::Context;
pub use philoop::harness::{effort_label, valid_model_id};
use philoop_music::{
    automation::Lane,
    playlist::{Lanes, Playlist},
};
use serde::Deserialize;
use serde_json::Value;

use std::collections::BTreeMap;
use std::path::PathBuf;
#[cfg(test)]
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, Weak};

pub(crate) mod notes;

#[derive(Deserialize)]
pub struct Song {
    #[serde(default)]
    pub checkpoint: Option<[u8; 32]>,
    pub title: String,
    pub workspace: PathBuf,
    pub token: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub saved_path: Option<PathBuf>,
    pub rate: u64,
    pub frames: u64,
    #[allow(dead_code)]
    pub room: u64,
    pub horizon: u64,
    pub bpm: String,
    #[serde(default)]
    pub meter: philoop_music::Meter,
    pub history: Option<[Vec<String>; 2]>,
    #[serde(default)]
    pub inverses: BTreeMap<String, Vec<Value>>,
    pub undo: bool,
    pub redo: bool,
    pub regions: Vec<Region>,
    pub tracks: Vec<Track>,
    #[serde(deserialize_with = "grid")]
    pub grid: Grid,
    #[serde(skip)]
    pub pages: Option<Pages>,
}

pub struct Grid(philoop_music::Clock, Value);
impl Song {
    pub(crate) fn project_timing(&mut self) -> anyhow::Result<Grid> {
        let pages = self.pages.as_ref().unwrap();
        let score = &pages.score;
        let tempo =
            philoop_music::automated_tempo(score)?.unwrap_or_else(|| score["tempo"].clone());
        let clock = philoop_music::Clock::new(self.rate.try_into()?, self.horizon, score)?;
        let mut regions = Vec::new();
        for (name, span) in score["regions"].as_object().into_iter().flatten() {
            let [start, end] = clock.span(score, span)?;
            regions.push(Region {
                name: name.clone(),
                start,
                end,
            });
        }
        regions.sort_by_key(|r| r.start);
        self.regions = regions;
        self.bpm = philoop::display_bpm(score);
        Ok(std::mem::replace(&mut self.grid, Grid(clock, tempo)))
    }
}
#[allow(dead_code)]
impl Grid {
    #[cfg(test)]
    pub fn new(rate: u32, tempo: &Value) -> anyhow::Result<Self> {
        let timing = serde_json::json!({"tempo":tempo});
        Ok(Self(
            philoop_music::Clock::new(rate, u64::MAX, &timing)?,
            tempo.clone(),
        ))
    }
    pub fn tempo(&self) -> &Value {
        &self.1
    }
    pub fn follow(&self, frame: u64, next: &Grid) -> u64 {
        self.0.follow(frame, &next.0).unwrap_or(frame)
    }
    pub fn frame(&self, i: u64) -> u64 {
        self.0
            .position(&serde_json::json!({"beat":format!("{i}/4")}))
            .unwrap_or(u64::MAX)
    }
    pub fn index(&self, frame: u64) -> u64 {
        let guess = self.0.display_beat(frame).unwrap_or_default() * 4.;
        let mut i = guess.max(0.) as u64;
        while i > 0 && self.frame(i) > frame {
            i -= 1;
        }
        while self.frame(i + 1) <= frame {
            i += 1;
        }
        i
    }
    pub fn snap(&self, frame: u64, step: usize) -> u64 {
        if step == 0 {
            return frame;
        }
        let step = step as u64;
        let left = self.index(frame) / step * step;
        let [a, b] = [self.frame(left), self.frame(left + step)];
        if b.abs_diff(frame) < a.abs_diff(frame) {
            b
        } else {
            a
        }
    }
}

fn grid<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Grid, D::Error> {
    let (rate, frames, tempo): (u32, u64, Value) = Deserialize::deserialize(input)?;
    let mut timing = serde_json::json!({});
    if !tempo.is_null() {
        timing["tempo"] = tempo.clone();
    }
    philoop_music::Clock::new(rate, frames, &timing)
        .map(|clock| Grid(clock, tempo))
        .map_err(serde::de::Error::custom)
}

type Automation = BTreeMap<String, BTreeMap<String, Lane>>;

pub struct Pages {
    pub(crate) revision: u64,
    pub(crate) picker_revision: u64,
    note_indexes: notes::Indexes,
    pub playlist: Playlist,
    routed_patterns: bool,
    pub lanes: Lanes,
    linked_lanes: Automation,
    /// The automation left to play while a Playlist lane is silent.
    heard: Option<Automation>,
    pub clock: philoop_music::Clock,
    pub score: Value,
    pub view: philoop::PlaylistView,
}

impl Pages {
    fn from_projection(mut data: Value, drawing: Option<philoop::Drawing>) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let fields = data.as_object_mut().context("Missing Playlist pages")?;
        let clock = playlist_clock(fields.remove("clock").context("Missing Playlist clock")?)?;
        let score = fields.remove("score").context("Missing Playlist score")?;
        if let Some(drawing) = drawing {
            Self::with_playlist(score, clock, drawing.view, drawing.playlist)
        } else {
            Self::new(score, clock, serde_json::from_value(data)?)
        }
    }

    fn revision() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn new(
        score: Value,
        clock: philoop_music::Clock,
        view: philoop::PlaylistView,
    ) -> anyhow::Result<Self> {
        let playlist = Playlist::read(&score)?;
        Self::with_playlist(score, clock, view, playlist)
    }

    fn heard(
        playlist: &Playlist,
        lanes: &Lanes,
        score: &Value,
    ) -> anyhow::Result<Option<Automation>> {
        if !lanes.any_silent() {
            return Ok(None);
        }
        let mut heard = Playlist::default();
        heard.automation.clone_from(&playlist.automation);
        heard.curves.clone_from(&playlist.curves);
        let mut heard = heard.heard(lanes);
        heard.resolve_curves(score)?;
        Ok(Some(heard.automation))
    }

    fn with_playlist(
        score: Value,
        clock: philoop_music::Clock,
        view: philoop::PlaylistView,
        playlist: Playlist,
    ) -> anyhow::Result<Self> {
        let lanes = playlist.lanes_for_order(&view.playlist_order);
        let heard = Self::heard(&playlist, &lanes, &score)?;
        let revision = Self::revision();
        Ok(Self {
            revision,
            picker_revision: revision,
            note_indexes: notes::Indexes::new(&playlist),
            routed_patterns: playlist.patterns.values().any(|p| p.outputs.is_some()),
            linked_lanes: playlist.linked_lanes(&score)?,
            playlist,
            lanes,
            heard,
            score,
            clock,
            view,
        })
    }

    /// Header edits leave clip geometry and note indexes intact. A change to
    /// which tempo clips or pattern outputs play needs a fresh projection.
    pub(crate) fn preview_rows(&mut self, edits: &[Value]) -> anyhow::Result<Option<Vec<Value>>> {
        if edits.is_empty()
            || edits.iter().any(|edit| {
                let path = &edit["path"];
                path[0] != "playlist" || path[1] != "rows"
            })
        {
            return Ok(None);
        }
        let mut before = serde_json::json!({"playlist":{}});
        if let Some(rows) = self.score["playlist"].get("rows") {
            before["playlist"]["rows"] = rows.clone();
        }
        let mut after = philoop_music::project_edits(&before, edits)?;
        let proposal = Playlist::read_fields(&after, &["rows"])?;
        proposal.validate_lanes(&after)?;
        let lanes = proposal.lanes_for_order(&self.view.playlist_order);
        if self.lanes != lanes {
            if self.lane("backing", "tempo").is_some() || self.routed_patterns {
                return Ok(None);
            }
            self.heard = Self::heard(&self.playlist, &lanes, &self.score)?;
            self.lanes = lanes;
        }
        let inverse = philoop_music::difference(&after, &before);
        self.playlist.rows = proposal.rows;
        if let Some(rows) = after["playlist"].get_mut("rows") {
            self.score["playlist"]["rows"] = rows.take();
        } else {
            self.score["playlist"]
                .as_object_mut()
                .unwrap()
                .remove("rows");
        }
        Ok(Some(inverse))
    }

    /// Reorder audio and automation without revisiting MIDI placements or
    /// invalidating any timing or clip geometry. Ties use the original order.
    pub(crate) fn preview_picker(&mut self, edits: &[Value]) -> anyhow::Result<Option<Vec<Value>>> {
        if edits.is_empty()
            || edits.iter().any(|edit| {
                let path = &edit["path"];
                path[0] != "playlist"
                    || path[1] != "picker"
                    || path.as_array().is_none_or(|p| p.len() != 3)
                    || path[2].as_str().is_none_or(|id| id.starts_with("midi:"))
                    || edit["value"] == 0
            })
        {
            return Ok(None);
        }
        let (raw, inverse) = philoop_music::project_picker(&self.score, edits)?;
        let numbers = if raw.is_null() {
            BTreeMap::new()
        } else {
            BTreeMap::<String, u64>::deserialize(&raw)?
        };
        let mut picker = self.playlist.unnumbered(&self.score, &self.clock)?;
        self.playlist.picker = numbers;
        self.playlist.sort_cards(&mut picker.audio);
        self.playlist.sort_cards(&mut picker.automation);
        self.view.picker.audio = picker.audio;
        self.view.picker.automation = picker.automation;
        if raw.is_null() {
            self.score["playlist"]
                .as_object_mut()
                .unwrap()
                .remove("picker");
        } else {
            self.score["playlist"]["picker"] = raw;
        }
        self.picker_revision = Self::revision();
        Ok(Some(inverse))
    }

    /// Card numbering needs pattern IDs. The routing graph also needs to
    /// know which instruments have parts and which patterns have outputs.
    fn pattern_cards(&self, edits: &[Value]) -> Value {
        let patterns = &self.playlist.patterns;
        let mut cards = serde_json::Map::new();
        if !self.routed_patterns && edits.iter().all(|edit| edit["path"][1] != "picker") {
            for key in self
                .playlist
                .picker
                .keys()
                .filter_map(|id| id.strip_prefix("midi:"))
                .filter(|id| patterns.contains_key(*id))
            {
                cards.insert(key.to_owned(), serde_json::json!({"name":"","events":{}}));
            }
            return Value::Object(cards);
        }
        for (key, pattern) in patterns {
            let mut card = serde_json::json!({"name":"","events":{}});
            if self.routed_patterns {
                if let Some(outputs) = &pattern.outputs {
                    card["outputs"] = serde_json::json!(outputs);
                }
                if let Some((id, note)) = pattern.events.first_key_value() {
                    card["events"][id] = serde_json::json!(note);
                }
                for id in pattern.parts.keys() {
                    card["parts"][id] = serde_json::json!({});
                }
            }
            cards.insert(key.clone(), card);
        }
        Value::Object(cards)
    }

    /// Leave the MIDI data out of the proposal when it is unchanged. Move
    /// it into the new pages only once the whole projection succeeds.
    pub(crate) fn project(
        &mut self,
        edits: &[Value],
    ) -> anyhow::Result<(Self, Option<Vec<Value>>)> {
        let keep = edits.iter().all(|edit| {
            let path = &edit["path"];
            path[0] != "playlist" || (path[1].is_string() && path[1] != "patterns")
        });
        let patterns = if keep && self.score["playlist"].get("patterns").is_some() {
            let cards = self.pattern_cards(edits);
            Some(std::mem::replace(
                &mut self.score["playlist"]["patterns"],
                cards,
            ))
        } else {
            None
        };
        let proposed = philoop_music::project_edits(&self.score, edits);
        let inverse = proposed
            .as_ref()
            .ok()
            .filter(|_| keep)
            .map(|next| philoop_music::difference(next, &self.score));
        if let Some(patterns) = patterns {
            self.score["playlist"]["patterns"] = patterns;
        }
        let mut score = proposed?;
        let clock = philoop_music::Clock::new(self.clock.rate(), u64::MAX, &score)?;
        let mut playlist = Playlist::read(&score)?;
        let linked_lanes = playlist.linked_lanes(&score)?;
        let lanes = playlist.lanes(&score)?;
        let heard = Self::heard(&playlist, &lanes, &score)?;
        let same_time =
            keep && self.clock.same_tempo(&clock) && self.score["meter"] == score["meter"];
        if keep {
            playlist.patterns = std::mem::take(&mut self.playlist.patterns);
        }
        let view = match philoop::PlaylistView::from_playlist(
            &clock,
            &score,
            &playlist,
            same_time.then_some(&mut self.view),
        ) {
            Ok(view) => view,
            Err(error) => {
                if keep {
                    self.playlist.patterns = playlist.patterns;
                }
                return Err(error);
            }
        };
        if keep {
            if let Some(patterns) = self.score["playlist"].get_mut("patterns") {
                score["playlist"]["patterns"] = patterns.take();
            }
        }
        let revision = Self::revision();
        Ok((
            Self {
                revision,
                picker_revision: revision,
                note_indexes: if keep {
                    std::mem::take(&mut self.note_indexes)
                } else {
                    notes::Indexes::new(&playlist)
                },
                routed_patterns: if keep {
                    self.routed_patterns
                } else {
                    playlist.patterns.values().any(|p| p.outputs.is_some())
                },
                playlist,
                lanes,
                heard,
                linked_lanes,
                clock,
                score,
                view,
            },
            inverse,
        ))
    }

    pub(crate) fn has_automation(&self, track: &str) -> bool {
        self.playlist.automation.contains_key(track) || self.linked_lanes.contains_key(track)
    }

    /// A control's saved automation, whether or not any of it plays.
    pub(crate) fn lane(&self, track: &str, key: &str) -> Option<&Lane> {
        let key = self.playlist.stored_parameter(track, key);
        self.playlist
            .automation
            .get(track)
            .and_then(|m| m.get(key))
            .or_else(|| self.linked_lanes.get(track)?.get(key))
    }

    /// The automation that holds a control now. Muted clips and silent
    /// Playlist lanes let go of it.
    pub(crate) fn playing(&self, track: &str, key: &str) -> Option<&Lane> {
        match &self.heard {
            Some(heard) => heard
                .get(track)?
                .get(self.playlist.stored_parameter(track, key)),
            None => self.lane(track, key),
        }
        .filter(|lane| lane.active())
    }
}

#[test]
fn lane_previews_keep_geometry_and_refresh_which_controls_play() -> anyhow::Result<()> {
    use serde_json::json;
    let score = json!({
        "tracks":{"loop":{"kind":"audio","name":"Loop","position":0}},
        "playlist":{
            "automation":{"loop":{"gain":{"clips":[
                {"id":"1","tick":0,"length":960,"row":8,"source":{"points":[[0,0.5]]}}
            ]}}},
            "curves":{"1":{"lane":{"clips":[
                {"id":"1","tick":0,"length":960,"row":8,"source":{"points":[[0,0.5]]}}
            ]},"targets":{"loop/pan":{}}}}
        }
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut pages = Pages::new(score, clock, view)?;
    let revision = pages.revision;
    let mut history = vec![];
    for (edit, plays) in [
        (
            json!({"path":["playlist","rows","8"],"value":{"name":"Bus","color":"#cc1122"}}),
            true,
        ),
        (
            json!({"path":["playlist","rows","8","mute"],"value":true}),
            false,
        ),
        (
            json!({"path":["playlist","rows","8","solo"],"value":true}),
            true,
        ),
        (json!({"path":["playlist","rows","8","solo"]}), false),
    ] {
        let before = pages.score.clone();
        let edits = [edit];
        let expected = philoop_music::project_edits(&before, &edits)?;
        let inverse = pages.preview_rows(&edits)?.unwrap();
        history.push((before, inverse));
        assert_eq!(pages.score, expected);
        assert_eq!(pages.playlist, Playlist::read(&expected)?);
        assert_eq!(pages.lanes, pages.playlist.lanes(&expected)?);
        assert_eq!(
            pages.view,
            philoop::PlaylistView::new(&pages.clock, &expected)?
        );
        assert_eq!(pages.revision, revision);
        for key in ["gain", "pan"] {
            assert!(pages.lane("loop", key).is_some());
            assert_eq!(pages.playing("loop", key).is_some(), plays);
        }
    }
    for (before, inverse) in history.into_iter().rev() {
        pages.preview_rows(&inverse)?.unwrap();
        assert_eq!(pages.score, before);
        assert_eq!(pages.lanes, pages.playlist.lanes(&before)?);
    }
    let before = pages.score.clone();
    for bad in [
        json!({"path":["playlist","rows","8"],"value":{"mute":1}}),
        json!({"path":["playlist","rows","0"],"value":{"solo":true}}),
        json!({"path":["playlist","rows","8"],"value":{"color":"blue"}}),
    ] {
        assert!(pages.preview_rows(&[bad]).is_err());
    }
    assert_eq!(pages.score, before);
    assert_eq!(pages.playlist, Playlist::read(&before)?);
    Ok(())
}

#[test]
fn muting_a_tempo_lane_or_routed_pattern_reprojects_its_dependencies() -> anyhow::Result<()> {
    use serde_json::json;
    for tempo in [false, true] {
        let mut score = json!({
            "tempo":[[0,100]],
            "tracks":{"keys":{"kind":"instrument","name":"Keys","position":0}},
            "playlist":{
                "samplers":{"keys":{}},
                "patterns":{"riff":{"name":"Riff","events":{
                    "a":{"tick":0,"duration":960,"pitch":61,"velocity":96}
                }}},
                "placements":{"one":{"pattern":"riff","tick":0,"track":"keys","row":8}}
            }
        });
        if tempo {
            score["playlist"]["automation"]["backing"]["tempo"] = json!({
                "mode":"step","clips":[
                    {"id":"1","tick":0,"length":960,"row":8,"source":{"points":[[0,200]]}}
                ]
            });
        } else {
            score["playlist"]["patterns"]["riff"]["outputs"] = json!({});
        }
        let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
        let view = philoop::PlaylistView::new(&clock, &score)?;
        let mut pages = Pages::new(score.clone(), clock, view)?;
        let edits = [json!({"path":["playlist","rows","8"],"value":{"mute":true}})];
        assert!(pages.preview_rows(&edits)?.is_none());
        assert_eq!(pages.score, score);
        let (mut muted, inverse) = pages.project(&edits)?;
        let clock = philoop_music::Clock::new(48000, u64::MAX, &muted.score)?;
        assert_eq!(
            muted.view,
            philoop::PlaylistView::new(&clock, &muted.score)?
        );
        let (restored, _) = muted.project(&inverse.unwrap())?;
        assert_eq!(restored.score, score);
        let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
        assert_eq!(restored.view, philoop::PlaylistView::new(&clock, &score)?);
        assert_eq!(muted.clock.same_tempo(&restored.clock), !tempo);
    }
    Ok(())
}

#[test]
fn preview_keeps_unaffected_drawings_and_recovers_after_invalid_edits() -> anyhow::Result<()> {
    use serde_json::json;
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{"keys":{"kind":"instrument","name":"Keys","position":0}},
        "playlist":{
            "samplers":{"keys":{}},
            "picker":{"midi:riff":7},
            "patterns":{"riff":{"name":"Riff","events":{
                "a":{"tick":0,"duration":960,"pitch":61,"velocity":96}
            }}},
            "placements":{
                "one":{"pattern":"riff","tick":0,"track":"keys"},
                "two":{"pattern":"riff","tick":960,"track":"keys"}
            }
        }
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut pages = Pages::new(score, clock, view)?;
    let drawing = pages.view.miniatures["one"].as_ptr();
    for command in [
        json!({"op":"track","track":"keys","gain":0.5,"pan":0.2}),
        json!({"op":"track","track":"master","mute":true}),
        json!({"op":"arrange","edits":[{"path":["playlist","markers","Verse"],"value":960}]}),
        json!({"op":"move_clip","clip":"two","tick":1920}),
        json!({"op":"tempo","bpm":98}),
        json!({"op":"arrange","edits":[{"path":["meter"],"value":[3,4]}]}),
    ] {
        let plan = philoop::ArrangementEdit::plan_with_playlist(
            &pages.score,
            &pages.clock,
            &command,
            Some(&pages.playlist),
        )?;
        assert_eq!(
            plan.edits,
            philoop::ArrangementEdit::plan(&pages.score, &pages.clock, &command)?.edits
        );
        let before = pages.score.clone();
        let expected = philoop_music::project_edits(&before, &plan.edits)?;
        let (next, inverse) = pages.project(&plan.edits)?;
        assert_eq!(next.score, expected);
        assert_eq!(
            philoop_music::project_edits(&next.score, &inverse.unwrap())?,
            before
        );
        assert_eq!(next.playlist, Playlist::read(&expected)?);
        let clock = philoop_music::Clock::new(48000, u64::MAX, &expected)?;
        assert_eq!(next.view, philoop::PlaylistView::new(&clock, &expected)?);
        if expected["tempo"][0][1] == 120 {
            assert_eq!(next.view.miniatures["one"].as_ptr(), drawing);
        }
        pages = next;
    }
    for edit in [
        json!({"path":["playlist","markers","missing"]}),
        json!({"path":["playlist","placements","one","pattern"],"value":"missing"}),
        json!({"path":["tempo"],"value":[]}),
    ] {
        let before = pages.score.clone();
        assert!(pages.project(&[edit]).is_err());
        assert_eq!(pages.score, before);
        assert_eq!(pages.playlist, Playlist::read(&before)?);
        assert_eq!(
            pages.view,
            philoop::PlaylistView::new(&pages.clock, &before)?
        );
    }
    Ok(())
}

fn playlist_clock<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<philoop_music::Clock, D::Error> {
    let (rate, frames, tempo): (u32, u64, Value) = Deserialize::deserialize(input)?;
    let mut timing = serde_json::json!({});
    if !tempo.is_null() {
        timing["tempo"] = tempo;
    }
    philoop_music::Clock::new(rate, frames, &timing).map_err(serde::de::Error::custom)
}

#[derive(Deserialize, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub start: u64,
    pub end: u64,
}

#[derive(Default, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    #[allow(dead_code)]
    pub instrument: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub instruments: Vec<String>,
    #[serde(default)]
    pub processors: Vec<String>,
    pub gain: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub notes: Vec<Note>,
    pub clips: Vec<Clip>,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct Note {
    pub id: String,
    pub start: u64,
    pub end: u64,
    pub pitch: i32,
    pub velocity: i32,
}

#[derive(Deserialize)]
#[allow(dead_code)]
pub struct Clip {
    pub id: String,
    pub name: String,
    pub start: u64,
    pub end: u64,
    pub wave: Vec<f32>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "unit_speed")]
    pub speed: f64,
}

fn unit_speed() -> f64 {
    1.
}

#[test]
fn omitted_clip_speed_is_distinct_from_a_hold() {
    let mut row = serde_json::json!({"id":"clip","name":"take","start":0,"end":8,"wave":[]});
    assert_eq!(
        serde_json::from_value::<Clip>(row.clone()).unwrap().speed,
        1.
    );
    row["speed"] = 0.into();
    assert_eq!(serde_json::from_value::<Clip>(row).unwrap().speed, 0.);
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: String,
}

#[derive(Clone, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub model: String,
    pub model_name: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub custom_model: bool,
    #[serde(default)]
    pub models: Vec<ModelOption>,
    #[serde(default)]
    pub custom_efforts: Vec<String>,
    #[serde(default)]
    pub install_url: Option<String>,
    #[serde(default)]
    pub install_command: Option<String>,
    #[serde(default)]
    pub login_command: Option<String>,
    pub package: String,
    pub entry: Option<String>,
    pub managed: bool,
    pub occupied: bool,
}

impl Provider {
    pub fn supports(&self, model: &str) -> Option<ModelOption> {
        if self.models.is_empty() {
            (self.model == model).then(|| ModelOption {
                id: self.model.clone(),
                name: self.model_name.clone(),
                efforts: vec![],
                default_effort: String::new(),
            })
        } else {
            self.models.iter().find(|m| m.id == model).cloned()
        }
    }

    pub fn available_efforts(&self) -> &[String] {
        if self.custom_model {
            &self.custom_efforts
        } else if let Some(opt) = self.models.iter().find(|m| m.id == self.model) {
            &opt.efforts
        } else {
            &[]
        }
    }

    pub fn display_model(&self) -> String {
        if self.effort.is_empty() {
            self.model_name.clone()
        } else {
            format!("{} ({})", self.model_name, effort_label(&self.effort))
        }
    }

    pub fn select_model(&mut self, model: &str) -> bool {
        let Some(opt) = self.supports(model) else {
            return false;
        };
        let keep = opt.efforts.iter().any(|e| e == &self.effort);
        self.model = opt.id;
        self.model_name = opt.name;
        self.custom_model = false;
        if !keep {
            self.effort = opt.default_effort;
        }
        true
    }

    pub fn select_custom_model(&mut self, model: &str) -> bool {
        let id = model.trim();
        if !valid_model_id(id) {
            return false;
        }
        if self.select_model(id) {
            return true;
        }
        let keep = self.custom_efforts.iter().any(|e| e == &self.effort);
        self.model = id.to_owned();
        self.model_name = id.to_owned();
        self.custom_model = true;
        if !keep {
            self.effort.clear();
        }
        true
    }

    pub fn select_effort(&mut self, effort: &str) -> bool {
        let allowed = self.available_efforts();
        if allowed.is_empty() {
            if effort.is_empty() {
                self.effort.clear();
                return true;
            }
            return false;
        }
        if allowed.iter().any(|e| e == effort) {
            self.effort = effort.to_owned();
            return true;
        }
        false
    }
}

#[derive(Deserialize, Default)]
pub struct Catalog {
    pub items: Vec<Provider>,
    pub root: PathBuf,
    pub node: Option<String>,
    pub npm: Option<String>,
    pub ticket: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Event {
    #[serde(skip)]
    pub opening: Option<Opening>,
    #[serde(skip)]
    pub local_change: Option<String>,
    #[serde(skip)]
    completed: bool,
    pub load_id: Option<u64>,
    closed: bool,
    pub song: Option<Song>,
    pub status: Option<String>,
    pub error: Option<String>,
    #[serde(skip)]
    pub rejected_preset: Option<Win>,
    pub exported: bool,
    pub opened: bool,
    pub reverted: bool,
    pub untitled_backup: Option<PathBuf>,
    #[serde(skip)]
    pub interrupted: Vec<Value>,
    #[serde(skip)]
    pub recovery_error: Option<String>,
    pub created: Vec<String>,
    pub receipt: Option<Value>,
    #[serde(skip)]
    pub direct: bool,
    #[serde(skip)]
    pub refresh: bool,
    #[serde(skip)]
    pub save_finished: bool,
    pub session: Option<u64>,
    pub activity_next: Option<String>,
    #[serde(skip)]
    pub reviewed: bool,
    pub review: Option<Value>,
    pub reply: Option<String>,
    pub log: Option<String>,
    pub step: Option<String>,
    pub approval: Option<philoop::harness::Approval>,
    pub listening: Option<String>,
    pub started: bool,
    pub finished: bool,
    pub success: Option<bool>,
    pub catalog: Option<Catalog>,
    pub setup_message: Option<String>,
    pub setup_failed: bool,
    pub setup_finished: bool,
    pub saved_song: Option<PathBuf>,
    pub saved_plugin: Option<PathBuf>,
    pub saved_preset: Option<PathBuf>,
    pub saved_digest: Option<String>,
    pub saved_token: Option<String>,
    pub checkpoint: Option<[u8; 32]>,
    pub digest: Option<String>,
    pub title: Option<String>,
    #[serde(skip)]
    pub working: Option<philoop::untitled::Working>,
}

impl Event {
    /// Keep the existing score object and decode the drawing directly.
    /// Deserializing through a flattened struct copies every MIDI event
    /// and buffers the entire set of clip miniatures a second time.
    fn from_response(mut data: Value, drawing: Option<philoop::Drawing>) -> anyhow::Result<Self> {
        let projection = data
            .get_mut("song")
            .and_then(|song| song.get_mut("pages"))
            .map(Value::take)
            .filter(|pages| !pages.is_null());
        let mut event: Self = serde_json::from_value(data)?;
        if let (Some(song), Some(pages)) = (&mut event.song, projection) {
            song.pages = Some(Pages::from_projection(pages, drawing)?);
        }
        Ok(event)
    }
}

#[test]
fn a_song_reply_transfers_the_score_and_keeps_the_projected_drawings() -> anyhow::Result<()> {
    use serde_json::json;
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{"keys":{"kind":"instrument","name":"Keys","position":0}},
        "playlist":{
            "samplers":{"keys":{}},
            "patterns":{"p":{"name":"Riff","events":{
                "hit":{"tick":120,"duration":480,"pitch":60,"velocity":90}
            }}},
            "placements":{"clip":{"pattern":"p","tick":0,"track":"keys"}}
        }
    });
    let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
    let view = philoop::PlaylistView::new(&clock, &score)?;
    let mut data = json!({"song":{
        "workspace":"song.phlp","title":"Title","token":"song.1",
        "frames":96000,"rate":48000,"room":96000,"horizon":96000,"bpm":"120",
        "grid":[48000,96000,[[0,120]]],"tracks":[],"regions":[],"undo":false,"redo":false,
        "pages":view
    }});
    let ptr = score["playlist"]["patterns"]["p"]["name"]
        .as_str()
        .unwrap()
        .as_ptr();
    data["song"]["pages"]["clock"] = json!([48000, u64::MAX, [[0, 120]]]);
    data["song"]["pages"]["score"] = score;
    let mut broken = data.clone();
    broken["song"]["pages"]["score"] = Value::Null;
    assert!(Event::from_response(broken, None).is_err());
    let pages = Event::from_response(data, None)?
        .song
        .unwrap()
        .pages
        .unwrap();
    assert_eq!(pages.view, view);
    assert_eq!(pages.playlist.patterns["p"].events["hit"].pitch, 60);
    assert_eq!(
        pages.score["playlist"]["patterns"]["p"]["name"]
            .as_str()
            .unwrap()
            .as_ptr(),
        ptr
    );
    Ok(())
}

pub(crate) fn preset_window(cmd: &Value) -> Option<Win> {
    if !matches!(cmd["op"].as_str(), Some("save_preset" | "load_preset")) {
        return None;
    }
    match (cmd["track"].as_str(), cmd["effect"].as_str()) {
        (Some(track), None) => Some(Win::Instrument(track.into())),
        (None, Some(effect)) => Some(Win::Effect(effect.into())),
        _ => None,
    }
}

#[cfg(test)]
pub fn background_command(path: PathBuf) -> Command {
    philoop_engine::helper(path)
}

type QueuedBackup = Mutex<Option<philoop::untitled::PendingBackup>>;

/// Open the reader while the authoring thread builds the display. A
/// superseded Open must stop and join it before releasing the private copy.
pub struct Opening {
    path: PathBuf,
    token: String,
    journal: crate::session::Journal,
    reader: Option<crate::session::Control>,
}

impl Opening {
    pub fn accept(
        mut self,
        song: &Song,
        journals: &mut std::collections::HashMap<PathBuf, crate::session::Journal>,
    ) -> Option<crate::session::Control> {
        if self.path != song.workspace
            || self.token != song.token
            || journals.contains_key(&self.path)
        {
            return None;
        }
        journals.insert(self.path.clone(), self.journal.clone());
        self.reader.take().map(crate::session::Control::activate)
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.close();
        }
    }
}

enum Work {
    Request(Value),
    Backup(Arc<QueuedBackup>),
}

pub struct Bridge {
    writer: Option<std::thread::JoinHandle<()>>,
    pending: usize,
    fence: philoop::harness::Fence,
    commands: Option<std::sync::mpsc::Sender<Work>>,
    backup: Weak<QueuedBackup>,
    pub events: Receiver<Event>,
    requested: u64,
    received: u64,
    candidate: Option<Event>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close();
    }
}

impl Bridge {
    pub fn begin_close(&mut self) {
        if self.commands.is_some() {
            self.fence.revoke();
            self.commands.take();
        }
    }
    pub fn close(&mut self) {
        self.begin_close();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
    pub fn unsettled(&self) -> bool {
        self.pending > 0
    }
    pub fn blocks_switch(&self) -> bool {
        self.pending > 0
    }
    pub fn revoke(&self) {
        self.fence.revoke()
    }

    pub fn revoke_session(&self, session: u64) {
        self.fence.revoke_session(session);
    }

    #[cfg(test)]
    pub fn start(ctx: Context) -> std::io::Result<Self> {
        Self::launch(ctx, None)
    }

    pub fn launch(
        ctx: Context,
        playback: Option<(String, philoop_music::Output)>,
    ) -> std::io::Result<Self> {
        let (commands, writer) = channel();
        let (tx, events) = channel();
        let desk = philoop::Desk::default();
        let harness = philoop::harness::Harness::default();
        let fence = harness.fence();
        let owner = std::thread::Builder::new()
            .name("Philoop authoring".into())
            .spawn(move || author(desk, harness, writer, tx, ctx, playback))?;
        Ok(Self {
            writer: Some(owner),
            pending: 0,
            fence,
            commands: Some(commands),
            backup: Weak::new(),
            events,
            requested: 0,
            received: 0,
            candidate: None,
        })
    }

    pub fn opening(&self) -> bool {
        self.requested != self.received
    }

    pub fn settle(&mut self, mut event: Event) -> Option<Event> {
        if event.completed {
            self.pending -= 1;
        }
        if event.closed {
            self.received = self.requested;
            self.candidate = None;
            return Some(event);
        }
        let Some(id) = event.load_id else {
            return (!event.opened).then_some(event);
        };
        if id <= self.received || id > self.requested {
            return None;
        }
        self.received = id;
        if self.opening() {
            if event.opened {
                self.candidate = Some(event);
            }
            return None;
        }
        if let Some(mut previous) = self.candidate.take() {
            if !event.opened {
                previous.error = event.error.take();
                return Some(previous);
            }
        }
        Some(event)
    }

    pub fn send(&mut self, message: Value) -> std::io::Result<()> {
        let op = message["op"].as_str().unwrap_or_default();
        let allowed = matches!(
            op,
            "new"
                | "open"
                | "refresh"
                | "save_plugin"
                | "save_preset"
                | "export"
                | "review"
                | "run_harness"
                | "answer_harness"
                | "cancel_harness"
                | "discover_harnesses"
                | "install_harness"
        ) || (cfg!(test) && op == "section");
        if !allowed || message.get("direct").is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Cannot send {op} directly. Use the corresponding Studio operation."),
            ));
        }
        self.submit(message)
    }

    pub fn save(&mut self, save: crate::unsaved::SongSave) -> std::io::Result<()> {
        self.submit(save.into_value())
    }

    pub fn send_edit(
        &mut self,
        edit: &crate::pages::PendingEdit,
        token: &str,
        retry: bool,
        origin: Option<&str>,
    ) -> std::io::Result<()> {
        let mut request = edit.request(token);
        if let Some(origin) = origin {
            request["preview_origin"] = Value::from(origin);
        }
        if retry {
            request["verify_delivery"] = Value::Bool(true);
        }
        self.submit(request)
    }

    pub fn remember(&mut self, backup: philoop::untitled::PendingBackup) -> std::io::Result<()> {
        let slot = Arc::new(Mutex::new(Some(backup)));
        self.backup = Arc::downgrade(&slot);
        self.enqueue(Work::Backup(slot))
    }

    /// The worker takes the snapshot before doing any I/O. Consecutive
    /// releases can extend it only until then, and never across a request.
    pub fn extend_backup(
        &self,
        work: &philoop::untitled::Working,
        previous: &str,
        edit: Value,
    ) -> bool {
        self.backup.upgrade().is_some_and(|slot| {
            slot.lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
                .is_some_and(|backup| backup.append(work, previous, edit))
        })
    }

    fn enqueue(&self, work: Work) -> std::io::Result<()> {
        self.commands.as_ref().unwrap().send(work).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Authoring bridge closed")
        })
    }

    fn submit(&mut self, mut message: Value) -> std::io::Result<()> {
        let load = matches!(message["op"].as_str(), Some("new" | "open"));
        if load {
            message["load_id"] = Value::from(self.requested + 1);
        }
        if message["op"] == "cancel_harness" {
            self.revoke_session(message["session"].as_u64().unwrap_or_default());
        }
        self.backup = Weak::new();
        self.enqueue(Work::Request(message))?;
        self.pending += 1;
        if load {
            self.requested += 1;
        }
        Ok(())
    }
}

#[test]
fn superseded_open_releases_its_reader_and_the_latest_keeps_its_drawing() -> anyhow::Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    philoop_music::project(
        &path,
        json!({"op":"create","score":{
            "tracks":{"backing":{}}, "tempo":[[0,120]], "playlist":{"markers":{"Start":480}}
        }}),
    )?;
    let mut bridge = Bridge::launch(
        Context::default(),
        Some(("listener".into(), philoop_music::Output::Manual)),
    )?;
    let open = json!({"op":"open","path":path,"work_root":dir.path().join("Working")});
    bridge.send(open.clone())?;
    bridge.send(open)?;
    let wait = std::time::Duration::from_secs(30);
    let first = bridge.events.recv_timeout(wait)?;
    assert!(first.opening.is_some(), "{:?}", first.error);
    let old = first.song.as_ref().unwrap().workspace.clone();
    assert!(bridge.settle(first).is_none());
    let second = bridge.events.recv_timeout(wait)?;
    let mut event = bridge.settle(second).unwrap();
    assert!(!old.exists());
    let song = event.song.as_ref().unwrap();
    let pages = song.pages.as_ref().unwrap();
    assert_eq!(pages.playlist, Playlist::read(&pages.score)?);
    assert_eq!(
        pages.view,
        philoop::PlaylistView::new(&pages.clock, &pages.score)?
    );
    let mut journals = Default::default();
    let reader = event
        .opening
        .take()
        .unwrap()
        .accept(song, &mut journals)
        .unwrap();
    let update = reader.events.recv_timeout(wait)?;
    assert_eq!(update.status["token"], song.token);
    assert!(reader.inspect(|session| session.prepared()));
    reader.close();
    Ok(())
}

#[test]
fn recovery_snapshots_stop_growing_at_the_next_request_or_worker_pickup() -> anyhow::Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let work = philoop::untitled::Working::create(dir.path())?;
    let mut bridge = Bridge::start(Context::default())?;
    let (tx, rx) = channel();
    bridge.commands = Some(tx);
    let entry = |id: &str| json!({"operation_id":id,"base":"song.0","workspace":"song"});
    bridge.remember(work.pending_backup(vec![entry("one")]))?;
    assert!(bridge.extend_backup(&work, "one", entry("two")));
    bridge.submit(json!({"op":"refresh"}))?;
    assert!(!bridge.extend_backup(&work, "two", entry("three")));
    assert!(matches!(rx.try_recv()?, Work::Backup(_)));
    assert!(matches!(rx.try_recv()?, Work::Request(_)));
    bridge.remember(work.pending_backup(vec![entry("three")]))?;
    let Work::Backup(slot) = rx.try_recv()? else {
        panic!("Expected a fresh snapshot");
    };
    let snapshot = slot.lock().unwrap().take().unwrap();
    assert!(!bridge.extend_backup(&work, "three", entry("four")));
    snapshot.write()?;
    Ok(())
}

fn received(desk: &mut philoop::Desk, command: &Value) -> anyhow::Result<Option<Value>> {
    let Some(id) = command["operation_id"].as_str() else {
        return Ok(None);
    };
    let Some(prior) = philoop_music::operation_receipt(desk.path()?, id)? else {
        return Ok(None);
    };
    anyhow::ensure!(
        prior["actor"] == "musician",
        "Another editor owns this edit"
    );
    let mut view = desk.request(&serde_json::json!({"op":"refresh"}), true)?;
    view["receipt"] = serde_json::json!({
        "op":command["op"], "operation_id":prior["operation"],
        "base":command["token"], "token":prior["token"],
        "target":if prior["action"] == "revert" { &prior["target"] } else { &Value::Null },
        "reversible":true, "path":desk.path()?
    });
    view["status"] = Value::from("Recovered saved edit");
    Ok(Some(view))
}

/// At most one recovery snapshot is in flight. The writer may validate
/// the matching command concurrently, but joins here before changing the DB,
/// retiring the working directory or servicing the next snapshot.
struct RecoveryWriter {
    send: std::sync::mpsc::Sender<philoop::untitled::PendingBackup>,
    done: Receiver<std::io::Result<()>>,
    pending: bool,
}

impl RecoveryWriter {
    fn start() -> Option<Self> {
        let (send, queue) = channel::<philoop::untitled::PendingBackup>();
        let (completed, done) = channel();
        std::thread::Builder::new()
            .name("Philoop recovery".into())
            .spawn(move || {
                for backup in queue {
                    if completed.send(backup.write()).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            send,
            done,
            pending: false,
        })
    }

    fn finish(&mut self) -> std::io::Result<()> {
        if std::mem::take(&mut self.pending) {
            self.done
                .recv()
                .map_err(|_| std::io::Error::other("Recovery writer stopped"))??;
        }
        Ok(())
    }
}

impl Drop for RecoveryWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn author(
    mut desk: philoop::Desk,
    mut harness: philoop::harness::Harness,
    rx: Receiver<Work>,
    tx: std::sync::mpsc::Sender<Event>,
    ctx: Context,
    playback: Option<(String, philoop_music::Output)>,
) {
    let opening = Arc::new(Mutex::new(None));
    if let Some((actor, output)) = playback {
        let pending = opening.clone();
        let context = ctx.clone();
        desk.native_open(move |workspace| {
            let candidate = workspace.map(|(path, token)| {
                let journal = crate::session::Journal::default();
                let reader = crate::session::Control::open(
                    context.clone(),
                    path,
                    token.to_owned(),
                    actor.clone(),
                    journal.clone(),
                    output,
                );
                Opening {
                    path: path.to_owned(),
                    token: token.to_owned(),
                    journal,
                    reader: Some(reader),
                }
            });
            *pending.lock().unwrap() = candidate;
        });
    }
    let emit = |data: Value,
                command: Option<&Value>,
                working: Option<philoop::untitled::Working>,
                drawing: Option<philoop::Drawing>| {
        let mut event = match Event::from_response(data, drawing) {
            Ok(mut event) => {
                if event.error.is_some() && event.receipt.is_none() {
                    event.rejected_preset = command.and_then(preset_window);
                }
                event
            }
            Err(e) => Event {
                error: Some(format!("Invalid authoring response. {e}")),
                ..Default::default()
            },
        };
        event.opening = opening.lock().unwrap().take().filter(|_| event.opened);
        event.completed = command.is_some();
        event.direct = command.is_some_and(|cmd| cmd["direct"] == true);
        if let Some(path) = command
            .filter(|_| event.opened && event.reverted)
            .and_then(|cmd| cmd["path"].as_str())
        {
            match philoop::untitled::interrupted_edits(std::path::Path::new(path)) {
                Ok(records) => event.interrupted = records,
                Err(e) => event.error = Some(format!("Could not read interrupted edits. {e:#}")),
            }
        }
        event.refresh = command.is_some_and(|cmd| cmd["op"] == "refresh");
        event.save_finished = command.is_some_and(|cmd| cmd["op"] == "save_song");
        event.reviewed = command.is_some_and(|cmd| cmd["op"] == "review");
        if let Some(cmd) = command {
            event.session = cmd["session"].as_u64();
        }
        event.working = working;
        let sent = tx.send(event).is_ok();
        ctx.request_repaint();
        sent
    };
    let mut recovery = RecoveryWriter::start();
    let report = |result: std::io::Result<()>| {
        if let Err(error) = result {
            let _ = tx.send(Event {
                recovery_error: Some(format!(
                    "Could not keep pending edits for recovery. {error}"
                )),
                ..Default::default()
            });
            ctx.request_repaint();
        }
    };
    loop {
        let mut finish = || {
            if let Some(worker) = &mut recovery {
                report(worker.finish());
            }
        };
        let wait = if harness.running() { 50 } else { 160 };
        match rx.recv_timeout(std::time::Duration::from_millis(wait)) {
            Ok(Work::Backup(slot)) => {
                let backup = slot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .unwrap();
                finish();
                if let Some(worker) = &mut recovery {
                    match worker.send.send(backup) {
                        Ok(()) => worker.pending = true,
                        Err(error) => report(error.0.write()),
                    }
                } else {
                    report(backup.write());
                }
                continue;
            }
            Ok(Work::Request(mut cmd)) => {
                let retry = cmd
                    .as_object_mut()
                    .and_then(|m| m.remove("verify_delivery"))
                    == Some(Value::Bool(true));
                let op = cmd["op"].as_str().unwrap_or_default();
                #[cfg(test)]
                let started = std::time::Instant::now();
                let projected = if retry && cmd["direct"] == true {
                    finish();
                    received(&mut desk, &cmd)
                } else {
                    desk.commit_projected(&cmd, &mut finish)
                };
                finish();
                #[cfg(test)]
                let prepared = started.elapsed();
                let response = projected.and_then(|reply| match reply {
                    Some(reply) => Ok(reply),
                    None => harness.handle(&mut desk, &cmd),
                });
                let response = match response {
                    Err(error) if cmd["direct"] == true => {
                        received(&mut desk, &cmd).ok().flatten().ok_or(error)
                    }
                    other => other,
                };
                #[cfg(test)]
                if cmd["direct"] == true && started.elapsed() > std::time::Duration::from_millis(50)
                {
                    eprintln!(
                        "slow desktop edit op={op} projected={prepared:?} total={:?}",
                        started.elapsed()
                    );
                }
                let working = if response.is_ok() {
                    desk.take_working()
                } else {
                    None
                };
                let result = match response {
                    Ok(v) => v,
                    Err(e) if matches!(op, "install_harness" | "discover_harnesses") => {
                        serde_json::json!({
                            "setup_failed":true,"setup_finished":true,"setup_message":format!("{e:#}")
                        })
                    }
                    Err(e) => {
                        let title = match op {
                            "export" => Some("WAV export failed"),
                            "save_song" => Some("Save song failed"),
                            "save_plugin" => Some("Save plugin failed"),
                            "save_preset" => Some("Save preset failed"),
                            _ => None,
                        };
                        let message = match title {
                            Some(title) => format!("{title}. {e:#}"),
                            None => format!("{e:#}"),
                        };
                        let status = title
                            .or_else(|| message.lines().next())
                            .unwrap_or("Request failed");
                        serde_json::json!({
                            "error":message, "status":status, "load_id":cmd["load_id"],
                            "finished":op=="run_harness", "exported":op=="export"
                        })
                    }
                };
                if !emit(result, Some(&cmd), working, desk.take_drawing()) {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => finish(),
        }
        let progress = match harness.poll(&mut desk) {
            Ok(Some(v)) => v,
            Err(e) => serde_json::json!({"error":format!("{e:#}"),"finished":true}),
            Ok(None) => continue,
        };
        if !emit(progress, None, None, None) {
            return;
        }
    }
}
