use super::*;
use music::playlist::{EqBand, Kind, Note, PanLaw, Pattern, Picker, Playlist};
use philoop_engine::Wave;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

struct Peaks {
    rate: usize,
    len: usize,
    bins: Vec<f32>,
}
impl Peaks {
    /// The workspace verifies the file pins before projection. Keep at most
    /// 128 thumbnails on the authoring thread, with 4096 bins each.
    fn pinned(root: &Path, name: &str, files: &Value) -> Option<Arc<Self>> {
        use std::{cell::RefCell, collections::VecDeque};
        thread_local! {
            static WAVES: RefCell<VecDeque<(String, Arc<Peaks>)>> = const { RefCell::new(VecDeque::new()) };
        }
        let Some(pin) = files[name].as_str() else {
            return Self::read(root, name).ok().map(Arc::new);
        };
        WAVES.with_borrow_mut(|waves| {
            let entry = if let Some(at) = waves.iter().position(|(key, _)| key == pin) {
                waves.remove(at)?
            } else {
                (pin.to_owned(), Arc::new(Self::read(root, name).ok()?))
            };
            let peaks = entry.1.clone();
            waves.push_front(entry);
            waves.truncate(128);
            Some(peaks)
        })
    }

    fn read(root: &Path, name: &str) -> Result<Self> {
        let p = root.join(name).canonicalize()?;
        ensure!(p.starts_with(root), "Outside song");
        let mut w = Wave::open(&p)?;
        ensure!(w.channels <= 2 && w.frames > 0, "No thumbnail");
        if w.frames > w.rate.saturating_mul(600) {
            return Ok(Self {
                rate: w.rate,
                len: w.frames,
                bins: vec![],
            });
        }
        let step = w.frames.div_ceil(4096);
        let mut bins = vec![];
        for i in (0..w.frames).step_by(64 * step) {
            for chunk in w
                .read(i, (i + 64 * step).min(w.frames))?
                .chunks(w.channels * step)
            {
                bins.push(chunk.iter().map(|x| x.abs()).fold(0., f32::max))
            }
        }
        let peak = bins.iter().copied().fold(0.001, f32::max);
        for b in &mut bins {
            *b /= peak
        }
        Ok(Self {
            rate: w.rate,
            len: w.frames,
            bins,
        })
    }
    fn cut(&self, clip: &Value, length: u64, rate: u32) -> Vec<f32> {
        if self.bins.is_empty() {
            return vec![];
        }
        let speed = clip["speed"].as_f64().unwrap_or(1.);
        let offset = clip["offset"].as_f64().unwrap_or_default();
        let at = |f: u64| offset + f as f64 * self.rate as f64 * speed / rate as f64;
        let scale = offset.max(self.len as f64);
        let epsilon = 4. * (scale.next_up() - scale);
        let bin = |x: f64| (x as usize).min(self.len - 1) / self.len.div_ceil(4096);
        (0..640)
            .map(|i| {
                let first = i * length / 640;
                let last = ((i + 1) * length / 640).saturating_sub(1).max(first);
                let (a, b) = (at(first), at(last));
                let (lo, hi) = (a.min(b), a.max(b));
                if hi < -epsilon || lo > (self.len - 1) as f64 + epsilon {
                    return 0.;
                }
                self.bins[bin(lo)..=bin(hi)]
                    .iter()
                    .copied()
                    .fold(0., f32::max)
            })
            .collect()
    }
}

pub fn display_bpm(score: &Value) -> String {
    score["tempo"][0][1]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if score["tempo"].is_null() {
                "120".into()
            } else {
                score["tempo"][0][1].to_string()
            }
        })
}

pub fn song(path: &Path, view: &Value) -> Result<Value> {
    project_song(path, view, None)
}

pub struct Drawing {
    pub playlist: Playlist,
    pub view: PlaylistView,
}

pub(super) fn project_song(
    path: &Path,
    view: &Value,
    drawing: Option<&mut Option<Drawing>>,
) -> Result<Value> {
    let score = &view["score"];
    let frames = view["frames"].as_u64().context("Missing frames")?;
    let rate = view["rate"].as_u64().context("Missing rate")? as u32;
    let clock = music::Clock::new(rate, frames, score)?;
    let meter = music::Meter::read(score)?;
    let playlist = score.get("playlist").is_some();
    let room = room(&clock, frames, meter)?;
    let horizon = music::length::horizon(rate);
    let mut regions = vec![];
    for (name, interval) in score["regions"].as_object().into_iter().flatten() {
        let [start, end] = clock.span(score, interval)?;
        regions.push(json!({"name":name,"start":start,"end":end}));
    }
    regions.sort_by_key(|r| r["start"].as_u64());
    let mut tracks = vec![];
    let mut voices = HashMap::new();
    let mut ids = HashMap::new();
    let mut names: Vec<&str> = score["tracks"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .map(String::as_str)
        .filter(|k| *k != "backing")
        .collect();
    if playlist {
        let order: HashMap<String, usize> = music::playlist::track_order(score)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i))
            .collect();
        names.sort_by_key(|id| {
            (
                order.get(*id).copied().unwrap_or(usize::MAX),
                id.to_string(),
            )
        });
    } else {
        names.sort_by_key(|id| {
            score["tracks"][*id]["instruments"]
                .as_array()
                .is_none_or(|ids| ids.is_empty())
        });
    }
    for id in std::iter::once("backing").chain(names) {
        let row = &score["tracks"][id];
        let name = track_name(score, id, playlist);
        let instruments = if playlist {
            match score["instruments"].get(id) {
                Some(_) => json!([id]),
                None => json!([]),
            }
        } else {
            row.get("instruments").cloned().unwrap_or(json!([]))
        };
        for key in instruments.as_array().into_iter().flatten() {
            voices.insert(field_str(key)?, tracks.len());
        }
        let instrument = instruments.as_array().into_iter().flatten().find(|key| {
            music::playlist::plays_notes(&score["instruments"][key.as_str().unwrap_or_default()])
        });
        ids.insert(id, tracks.len());
        let mut processors = vec![];
        for (kind, keys) in [("instruments", &instruments), ("effects", &row["effects"])] {
            for key in keys.as_array().into_iter().flatten() {
                let name = field_str(key)?;
                let n = &score[kind][&name];
                if let Some(hash) = n["identity"].as_str() {
                    processors.push(format!(
                        "{kind}/{name} {}  {} voices, {} release  {}",
                        hash.get(..12).unwrap_or(hash),
                        n["voices"],
                        n["release"],
                        n["params"]
                    ));
                }
            }
        }
        tracks.push(
            json!({"name":name,"id":id,"instrument":instrument,"instruments":instruments,"processors":processors,
            "gain":row["gain"].as_f64().unwrap_or(1.),"pan":row["pan"].as_f64().unwrap_or_default(),
            "mute":row["mute"]==true,"solo":row["solo"]==true,"notes":[],"clips":[]}),
        );
    }
    for (id, v) in score["notes"].as_object().into_iter().flatten() {
        let [start, end] = clock.span(score, &v["span"])?;
        if let Some(&i) = voices.get(field(v, "instrument")?) {
            tracks[i]["notes"].as_array_mut().unwrap().push(json!({"id":id,"start":start,"end":end,"pitch":v["pitch"],"velocity":v["velocity"]}));
        }
    }
    let mut waves = HashMap::new();
    for (id, v) in score["clips"].as_object().into_iter().flatten() {
        let [start, end] = clock.span(score, &v["span"])?;
        let name = field(v, "take")?;
        let file = field(&score["takes"], name)?;
        let peaks = waves
            .entry(file)
            .or_insert_with(|| Peaks::pinned(path.parent().unwrap(), file, &view["files"]))
            .as_ref();
        let source_rate = peaks.map_or(0, |p| p.rate);
        let wave = peaks
            .map(|p| p.cut(v, end - start, rate))
            .unwrap_or_default();
        let &i = ids
            .get(v["track"].as_str().unwrap_or("backing"))
            .context("Missing clip track")?;
        tracks[i]["clips"].as_array_mut().unwrap().push(json!({"id":id,"name":name,"start":start,"end":end,
            "source_rate":source_rate,"wave":wave,"offset":v["offset"].as_u64().unwrap_or(0),"speed":v["speed"].as_f64().unwrap_or(1.)}));
    }
    let automated = philoop_music::automated_tempo(score)?;
    let grid_tempo = automated.as_ref().unwrap_or(&score["tempo"]);
    let bpm = display_bpm(score);
    let pages = if playlist {
        let mut data = json!({"score":{}, "clock":[rate, u64::MAX, grid_tempo]});
        for key in ["playlist", "tracks", "regions", "clips"] {
            data["score"][key] = score[key].clone();
        }
        for key in ["meter", "tempo", "takes"] {
            if let Some(v) = score.get(key) {
                data["score"][key] = v.clone();
            }
        }
        for kind in ["instruments", "effects"] {
            data["score"][kind] = json!({});
            for (id, node) in score[kind].as_object().into_iter().flatten() {
                data["score"][kind][id] =
                    json!({"op":node["op"],"params":node["params"],"graph":node["graph"]});
                if node["op"] == "native" {
                    if let Some(s) = node.get("source") {
                        data["score"][kind][id]["source"] = s.clone();
                    }
                }
                if kind == "effects" {
                    for k in ["gain", "cutoff_hz"] {
                        if let Some(v) = node.get(k) {
                            data["score"][kind][id][k] = v.clone();
                        }
                    }
                }
                if node["op"] == "pact" {
                    for key in ["automation", "state", "view", "preset"] {
                        if let Some(value) = node.get(key) {
                            data["score"][kind][id][key] = value.clone();
                        }
                    }
                    if let Some(curves) = node["automation"].as_object() {
                        data["score"][kind][id]["automated_params"] =
                            json!(curves.keys().collect::<Vec<_>>());
                    }
                    if let Some(f) = node.get("files") {
                        data["score"][kind][id]["files"] = f.clone();
                        if let Some(file) = f["bundle"].as_str() {
                            data["score"][kind][id]["bundle_pin"] = view["files"][file].clone();
                        }
                    }
                }
                if kind == "instruments" && node["op"] == "processor" {
                    let controls = node["spec"]["controls"].as_array().into_iter().flatten()
                        .filter(|c| !matches!(c["name"].as_str(), Some("freq"|"gate")))
                        .map(|c|json!({"name":c["name"],"default":c["default"],"min":c["min"],"max":c["max"]}))
                        .collect::<Vec<_>>();
                    data["score"][kind][id]["spec"] = json!({"controls":controls});
                }
            }
        }
        let list = Playlist::read(&data["score"])?;
        let mut projection = PlaylistView::from_playlist(&clock, &data["score"], &list, None)?;
        let root = path.parent().unwrap();
        {
            for (id, source) in &list.audio_sources {
                let Some(file) = score["takes"][&source.take].as_str() else {
                    continue;
                };
                if let Some(peaks) = waves
                    .entry(file)
                    .or_insert_with(|| Peaks::pinned(root, file, &view["files"]))
                    .as_ref()
                {
                    projection.audio_waves.insert(
                        id.clone(),
                        peaks.cut(&json!({}), source.frames, source.rate),
                    );
                }
            }
            for track in &mut projection.tracks {
                let Some(instrument) = track.instrument.as_mut() else {
                    continue;
                };
                if let Some(s) = list.samplers.get(&track.id) {
                    if let Some(take) = &s.take {
                        let file = score["takes"][take].as_str().unwrap_or_default();
                        let peaks = waves
                            .entry(file)
                            .or_insert_with(|| Peaks::pinned(root, file, &view["files"]))
                            .as_ref();
                        if let Some(p) = peaks {
                            projection.sampler_waves.insert(
                                track.id.clone(),
                                p.cut(&json!({}), s.frames.max(1), p.rate as u32),
                            );
                        } else {
                            instrument.missing = true;
                        }
                    }
                } else if let Some(spec) = score["instruments"].get(&track.id) {
                    if spec["op"] == "native" {
                        instrument.missing = spec["source"]
                            .as_str()
                            .is_none_or(|src| !root.join(src).is_file());
                    } else if spec["op"] == "pact" {
                        let bundle = spec["files"]["bundle"].as_str().map(|b| root.join(b));
                        instrument.missing = bundle.as_ref().is_none_or(|b| !b.is_file());
                        let named = bundle
                            .and_then(|b| b.canonicalize().ok())
                            .filter(|b| b.starts_with(root))
                            .and_then(|b| fs::read(b).ok())
                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                            .and_then(|b| b["manifest"]["name"].as_str().map(str::to_owned));
                        if let Some(name) = named.filter(|_| instrument.label == PACT) {
                            instrument.label = name;
                        }
                    }
                }
            }
        }
        for ac in &mut projection.audio {
            if let Some(file) = score["takes"][&ac.take].as_str() {
                let peaks = waves
                    .entry(file)
                    .or_insert_with(|| Peaks::pinned(root, file, &view["files"]))
                    .as_ref();
                ac.source_frames = peaks.map_or(0, |p| p.len as u64);
                ac.source_rate = peaks.map_or(0, |p| p.rate as u32);
            }
        }
        if let Some(output) = drawing {
            *output = Some(Drawing {
                playlist: list,
                view: projection,
            });
        } else {
            let Value::Object(fields) = serde_json::to_value(projection)? else {
                bail!("Expected Playlist projection");
            };
            data.as_object_mut().unwrap().extend(fields);
        }
        data
    } else {
        Value::Null
    };
    let mut song = json!({"token":view["token"],"digest":view["digest"],"workspace":path,"title":path.file_stem().unwrap().to_string_lossy(),
        "undo":false,"redo":false,"frames":frames,"room":room,"horizon":horizon,"rate":rate,"bpm":bpm,"meter":meter,"grid":[rate, horizon, grid_tempo]});
    song["pages"] = pages;
    song["tracks"] = Value::Array(tracks);
    song["regions"] = Value::Array(regions);
    Ok(song)
}

fn track_name(score: &Value, id: &str, playlist: bool) -> String {
    let named = score["tracks"][id]["name"].as_str();
    match (id, playlist) {
        ("backing", true) => "Master".into(),
        ("backing", false) => named.unwrap_or("Backing").into(),
        _ => named.unwrap_or(id).into(),
    }
}

pub fn room(clock: &music::Clock, frames: u64, meter: music::Meter) -> Result<u64> {
    let bar =
        |n: u64| clock.tick_frame(n.checked_mul(meter.bar()).context("Timeline is too long")?);
    let before_end = |n| bar(n).is_ok_and(|at| at < frames);
    let mut low = 8;
    let mut high = 8;
    while before_end(high) {
        low = high + 1;
        high *= 2;
    }
    while low < high {
        let middle = low + (high - low) / 2;
        if before_end(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    bar(low + 8)
}

#[test]
fn room_keeps_eight_spare_bars_across_rounded_tempo_boundaries() -> Result<()> {
    let clock = music::Clock::new(
        44100,
        u64::MAX,
        &json!({"tempo":[[0,137.25],["49/3",99.5]]}),
    )?;
    for meter in [music::Meter::default(), music::Meter::try_from([7, 8])?] {
        let bar = |n: u64| {
            clock
                .position(&json!({"beat": format!("{}/{}", n * meter.bar(), music::playlist::PPQ)}))
        };
        assert_eq!(room(&clock, 0, meter)?, bar(16)?);
        for n in [7, 8, 9, 16, 17, 1024, 250_001] {
            let end = bar(n)?;
            for frames in [end - 1, end, end + 1] {
                let count = n + u64::from(frames > end);
                assert_eq!(room(&clock, frames, meter)?, bar(count.max(8) + 8)?);
            }
        }
    }
    assert!(room(&clock, u64::MAX, music::Meter::default()).is_err());
    Ok(())
}

/// One fixed FX slot (`0..25`) on a mixer strip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FxSlotView {
    pub id: String,
    pub op: String,
    pub enabled: bool,
    pub mix: f64,
}

/// A mixer strip: a track's or Master's fader, pan, mute, strip DSP and
/// effects, and what plays into it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Strip {
    /// Linear fader gain from 0 to `MAX_VOLUME`, 1 for 0 dB.
    pub gain: f64,
    /// From -1, hard left, to 1, hard right, with the project pan law.
    pub pan: f64,
    /// Silences the strip, including its pre-fader outputs.
    pub mute: bool,
    pub color: Option<String>,
    pub fx_enabled: bool,
    pub stereo_sep: f64,
    pub swap_stereo: bool,
    pub invert_phase: bool,
    pub delay_samples: u32,
    pub eq: [EqBand; 3],
    /// The 25 fixed FX slots in order, `None` when empty.
    pub slots: Vec<Option<FxSlotView>>,
    /// The playing effects in chain order, each with its kind.
    pub effects: Vec<(String, String)>,
    /// Source track IDs connected directly to this strip, in track order.
    pub inputs: Vec<String>,
}

impl Strip {
    pub fn update_levels(&mut self, row: &Value) {
        self.gain = row["gain"].as_f64().unwrap_or(1.);
        self.pan = row["pan"].as_f64().unwrap_or(0.);
        self.mute = row["mute"] == true;
    }
}

/// The instrument of an instrument track.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstrumentView {
    /// What the track header and Instrument window call it: its pinned
    /// panel's name, "Sampler", a PACT plugin's own name (the song's
    /// projection reads it from the bundle; a draft says "PACT instrument"),
    /// a native instrument's source file name, or its kind.
    pub label: String,
    /// A Sampler, which plays a sample for each note.
    pub sampler: bool,
    /// A Sampler's sample, the take it plays. An empty Sampler has none
    /// and is silent.
    pub sample: Option<String>,
    /// `sampler`, or the declaration's op: `pact`, `native`, `patch` or
    /// `sample`.
    pub op: String,
    /// It plays notes. A `patch` or `sample` instrument simply plays.
    pub notes: bool,
    /// The Sampler's WAV, the PACT bundle or the native source file is
    /// missing on disk.
    /// Only the song's projection checks, so a draft reads false.
    pub missing: bool,
}

/// One cable from a track to a Mixer insert or Master.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectionView {
    /// The destination track ID, or `backing` for Master.
    pub bus: String,
    /// The destination's display name.
    pub name: String,
    /// Linear level from 0 to `MAX_VOLUME`, 1 for 0 dB.
    pub gain: f64,
    /// Taps before the fader instead of after it.
    pub pre: bool,
}

/// A source or a bus, including its mix settings and output cables.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackView {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    /// Its 0-based place in the expanded track tree.
    pub index: usize,
    /// 0 on the top level, one more inside each bus.
    pub depth: usize,
    /// Its parent in track order, `None` on the top level.
    pub parent: Option<String>,
    /// Whether this bus is folded in the track tree.
    pub folded: bool,
    /// Number of immediate children in track order.
    pub members: usize,
    /// An instrument track's instrument. Audio and bus tracks have none.
    pub instrument: Option<InstrumentView>,
    pub solo: bool,
    /// A solo elsewhere leaves it audible. Mute is separate.
    pub heard: bool,
    /// All outbound cables in track order, starting with Master if connected.
    pub outputs: Vec<ConnectionView>,
    pub separator: bool,
    pub cut_self: Option<u8>,
    pub cut_by: Option<u8>,
    pub swing_mix: f64,
    pub strip: Strip,
}

impl TrackView {
    fn empty_midi_source() -> Self {
        Self {
            id: String::new(),
            kind: Kind::Instrument,
            name: String::new(),
            index: 0,
            depth: 0,
            parent: None,
            folded: false,
            members: 0,
            instrument: None,
            solo: false,
            heard: true,
            outputs: vec![],
            separator: false,
            cut_self: None,
            cut_by: None,
            swing_mix: 1.,
            strip: Strip::default(),
        }
    }
}

/// A MIDI placement or an unplaced pattern in the picker.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MidiClip {
    pub id: String,
    /// Primary instrument, or empty until the first note assigns one.
    pub track: String,
    /// Instruments with notes, primary first when it has notes.
    #[serde(default)]
    pub instruments: Vec<String>,
    /// Additional instruments with stored note maps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// The notes it plays, shared with any linked copy.
    pub pattern: String,
    pub tick: u64,
    /// Visible and audible length in ticks.
    pub length: u64,
    pub offset: u64,
    /// Its explicit length, or `None` when it follows its notes.
    pub length_override: Option<u64>,
    pub mute: bool,
    pub group: Option<String>,
    /// The name and color its notes show on the clip.
    pub name: String,
    pub color: Option<String>,
    /// Another clip shares its notes.
    pub linked: bool,
    /// Note count across all instruments.
    pub notes: usize,
}

impl MidiClip {
    fn from_pattern(id: &str, pattern_id: &str, pattern: &Pattern, track: &str) -> Self {
        let mut clip = Self {
            id: id.into(),
            track: track.into(),
            parts: pattern.parts.keys().cloned().collect(),
            pattern: pattern_id.into(),
            name: pattern.name.clone(),
            color: pattern.color.clone(),
            ..Default::default()
        };
        clip.count_notes(pattern);
        clip
    }

    fn count_notes(&mut self, pattern: &Pattern) {
        self.instruments.clear();
        self.notes = 0;
        for (instrument, part) in pattern.instruments(&self.track) {
            self.instruments.push(instrument.to_owned());
            self.notes += part.len();
        }
    }
}

/// A Playlist marker, which counts ticks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub tick: u64,
    pub frame: u64,
}

/// An audio clip on its audio track. Its waveform is with its track's row
/// in the song's timeline tracks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub id: String,
    pub take: String,
    pub track: String,
    pub start: u64,
    pub end: u64,
    /// The clip's own mute. A muted track is a mixer mute.
    pub mute: bool,
    pub group: Option<String>,
    pub color: Option<String>,
    pub reverse: bool,
    pub speed: f64,
    pub gain: f64,
    pub pan: f64,
    pub offset: u64,
    pub source_frames: u64,
    pub source_rate: u32,
}

/// What the Playlist, the Mixer, the Piano roll and the Instrument windows
/// show of a song, from its score alone, so an unsaved edit can be shown
/// the same way.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaylistView {
    /// Source IDs, direct owner/parameter lanes and /id curves in Playlist order.
    pub playlist_order: Vec<String>,
    /// Each picker tab's cards from top to bottom.
    #[serde(default)]
    pub picker: Picker,
    /// Project tracks in tree order. The Mixer displays buses in this order after Master.
    pub tracks: Vec<TrackView>,
    /// Master's strip, always there.
    pub master: Strip,
    /// MIDI clips by track and tick.
    pub clips: Vec<MidiClip>,
    /// Patterns without a placement use midi/<pattern> as their editor ID.
    #[serde(default)]
    pub unplaced: Vec<MidiClip>,
    /// One routing node per MIDI pattern, shared by every linked placement.
    #[serde(default)]
    pub midi_sources: Vec<TrackView>,
    /// Markers in order.
    pub markers: Vec<Marker>,
    /// Audio clips by track and start.
    pub audio: Vec<AudioClip>,
    /// Each MIDI clip's frames.
    pub bounds: HashMap<String, [u64; 2]>,
    /// Each MIDI clip's notes as start and end frames and pitch.
    pub miniatures: HashMap<String, Vec<(u64, u64, u8)>>,
    /// Project panning law.
    pub pan_law: PanLaw,
    /// Main swing (`0.0..=1.0`).
    pub swing: f64,
    /// Downsampled waveform bins of each Sampler's sample (display only).
    pub sampler_waves: HashMap<String, Vec<f32>>,
    /// Native waveform of the shared sound, even with no placements.
    #[serde(default)]
    pub audio_waves: HashMap<String, Vec<f32>>,
}

const PACT: &str = "PACT instrument";

fn instrument(score: &Value, list: &Playlist, id: &str) -> InstrumentView {
    let panel = list.panels.get(id).map(|p| p.name.clone());
    if let Some(s) = list.samplers.get(id) {
        return InstrumentView {
            label: panel.unwrap_or_else(|| "Sampler".into()),
            sampler: true,
            sample: s.take.clone(),
            op: "sampler".into(),
            notes: true,
            missing: false,
        };
    }
    let spec = &score["instruments"][id];
    let op = spec["op"].as_str().unwrap_or_default();
    let source = (op == "native")
        .then(|| spec["source"].as_str())
        .flatten()
        .and_then(|src| Path::new(src).file_stem())
        .map(|stem| stem.to_string_lossy().into_owned());
    let kind = match op {
        "pact" => PACT,
        "patch" => "Patch",
        "sample" => "Sample",
        _ => "Instrument",
    };
    InstrumentView {
        label: panel.or(source).unwrap_or_else(|| kind.into()),
        sampler: false,
        sample: None,
        op: op.into(),
        notes: music::playlist::plays_notes(spec),
        missing: false,
    }
}

fn miniature_ticks<'a>(
    pattern: &'a Pattern,
    clip: &'a MidiClip,
) -> impl Iterator<Item = (u64, u64, u8)> + 'a {
    let end = clip.offset.saturating_add(clip.length);
    pattern
        .all_notes()
        .filter(move |n| !n.mute && n.tick >= clip.offset && n.tick < end)
        .map(move |n| {
            let start = clip.tick + (n.tick - clip.offset);
            let stop = start
                .saturating_add(n.duration)
                .min(clip.tick + clip.length);
            (start, stop, n.pitch)
        })
}

impl PlaylistView {
    fn draw(&mut self, clock: &music::Clock, clip: &MidiClip, pattern: &Pattern) -> Result<()> {
        let end = clip
            .tick
            .checked_add(clip.length)
            .context("Clip position overflow")?;
        self.bounds.insert(
            clip.id.clone(),
            [clock.tick_frame(clip.tick)?, clock.tick_frame(end)?],
        );
        let mut rows = Vec::new();
        for (a, b, pitch) in miniature_ticks(pattern, clip) {
            rows.push((clock.tick_frame(a)?, clock.tick_frame(b)?, pitch));
        }
        self.miniatures.insert(clip.id.clone(), rows);
        Ok(())
    }

    /// Piano-roll edits and their reversals can replace whole notes or
    /// individual fields. Routing and part creation use the full projection.
    pub fn preview_notes(
        &mut self,
        clock: &music::Clock,
        score: &mut Value,
        list: &mut Playlist,
        edits: &[Value],
    ) -> Result<Option<Vec<Value>>> {
        let Some(before) = music::note_rows(score, edits) else {
            return Ok(None);
        };
        let path = edits[0]["path"].as_array().unwrap();
        let event = if path[3] == "parts" { 5 } else { 4 };
        let parent = &path[..event];
        let mut keys = std::collections::BTreeSet::new();
        for edit in edits {
            let path = edit["path"].as_array().unwrap();
            if !path.starts_with(parent) {
                return Ok(None);
            }
            keys.insert(path[event].as_str().unwrap());
        }
        let mut next = music::project_edits(&before, edits)?;
        let inverse = music::difference(&next, &before);
        let mut proposed = &mut next;
        for key in parent {
            proposed = &mut proposed[key.as_str().unwrap()];
        }
        let proposed = proposed.as_object_mut().context("Missing notes")?;
        let id = path[2].as_str().unwrap();
        let Some(pattern) = list.patterns.get(id) else {
            return Ok(None);
        };
        let part = match &parent[3..] {
            [kind] if kind == "events" => None,
            [kind, track] if kind == "parts" => track.as_str(),
            _ => return Ok(None),
        };
        let events = match part {
            Some(track) => pattern.parts.get(track).context("Missing note part")?,
            None => &pattern.events,
        };
        let mut timing = false;
        let mut repitch = false;
        let mut changes = Vec::new();
        for &key in &keys {
            let next = proposed.get(key).map(Note::deserialize).transpose()?;
            match (events.get(key), &next) {
                (Some(old), Some(new)) => {
                    timing |= old.tick != new.tick
                        || old.duration != new.duration
                        || old.mute != new.mute;
                    repitch |= old.pitch != new.pitch;
                }
                (None, None) => continue,
                _ => timing = true,
            }
            changes.push((key, next));
        }
        let bar = music::Meter::read(score)?.bar();
        let Some(raw) = parent
            .iter()
            .try_fold(score, |row, key| row.get_mut(key.as_str()?))
            .and_then(Value::as_object_mut)
        else {
            return Ok(None);
        };
        let empty = pattern.events.is_empty();
        let mut swap = |pattern: &mut Pattern| {
            let rows = match part {
                Some(track) => pattern.parts.get_mut(track).unwrap(),
                None => &mut pattern.events,
            };
            for (key, next) in &mut changes {
                *next = match next.take() {
                    Some(note) => rows.insert((*key).to_owned(), note),
                    None => rows.remove(*key),
                };
            }
        };
        swap(list.patterns.get_mut(id).unwrap());
        if timing {
            let changed = &list.patterns[id];
            if changed.events.is_empty() != empty
                && (!changed.parts.is_empty()
                    || list.patterns.values().any(|p| p.outputs.is_some()))
            {
                swap(list.patterns.get_mut(id).unwrap());
                return Ok(None);
            }
            if let Err(error) = self.redraw_pattern(clock, list, id, bar) {
                swap(list.patterns.get_mut(id).unwrap());
                return Err(error);
            }
        } else if repitch {
            for clip in self.clips.iter().filter(|c| c.pattern == id) {
                let notes = miniature_ticks(&list.patterns[id], clip);
                if let Some(rows) = self.miniatures.get_mut(&clip.id) {
                    for (row, (_, _, pitch)) in rows.iter_mut().zip(notes) {
                        row.2 = pitch;
                    }
                }
            }
        }
        for key in keys {
            if let Some(value) = proposed.remove(key) {
                raw.insert(key.to_owned(), value);
            } else {
                raw.remove(key);
            }
        }
        Ok(Some(inverse))
    }

    /// Stage all linked placements before replacing the drawings, so failed
    /// clock conversions only need to restore the edited notes.
    fn redraw_pattern(
        &mut self,
        clock: &music::Clock,
        list: &Playlist,
        id: &str,
        bar: u64,
    ) -> Result<()> {
        let changed = &list.patterns[id];
        let mut redraw = Self::default();
        let mut clips = Vec::new();
        for (i, clip) in self
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| c.pattern == id)
        {
            let mut next = clip.clone();
            next.length = list.placements[&clip.id].span_ticks(changed, bar);
            next.count_notes(changed);
            redraw.draw(clock, &next, changed)?;
            clips.push((i, next));
        }
        for (i, next) in clips {
            self.clips[i] = next;
        }
        self.bounds.extend(redraw.bounds);
        self.miniatures.extend(redraw.miniatures);
        for clip in self.unplaced.iter_mut().filter(|c| c.pattern == id) {
            clip.length = changed.length(bar);
            clip.count_notes(changed);
        }
        Ok(())
    }

    /// All MIDI editor targets, including patterns outside the timeline.
    pub fn midi_clips(&self) -> impl Iterator<Item = &MidiClip> {
        self.clips.iter().chain(&self.unplaced)
    }

    pub fn midi_clip(&self, id: &str) -> Option<&MidiClip> {
        self.midi_clips().find(|clip| clip.id == id)
    }

    /// The cables available in the Routing window. Rack entries provide the instruments.
    pub fn routing_tracks(&self) -> impl Iterator<Item = &TrackView> {
        self.midi_sources
            .iter()
            .chain(self.tracks.iter().filter(|t| t.kind != Kind::Instrument))
    }

    /// Use the same exact beat boundaries for drafts and saved projections.
    pub fn new(clock: &music::Clock, score: &Value) -> Result<Self> {
        Self::from_playlist(clock, score, &Playlist::read(score)?, None)
    }

    /// Reuse the layout of unchanged placements when their patterns, meter
    /// and clock are unchanged. Transfer the drawings only after validation.
    pub fn from_playlist(
        clock: &music::Clock,
        score: &Value,
        list: &Playlist,
        previous: Option<&mut Self>,
    ) -> Result<Self> {
        let bar = music::Meter::read(score)?.bar();
        let tree = music::playlist::track_tree(score)?;
        let index: HashMap<&str, usize> = tree
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.as_str(), i))
            .collect();
        let place = |id: &str| index.get(id).copied().unwrap_or(usize::MAX);
        let name = |id: &str| -> String {
            match index.get(id) {
                Some(&i) => tree[i].track.name.clone(),
                None if id == "backing" => "Master".into(),
                None => id.to_owned(),
            }
        };
        let routes = music::playlist::Routes::read(score);
        let silenced = music::playlist::silenced(score);
        let strip = |id: &str| -> Strip {
            let row = &score["tracks"][id];
            let mut inputs: Vec<&str> = routes.sources(id).collect();
            inputs.sort_by_key(|k| (place(k), k.to_string()));
            let effects = row["effects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|fx| {
                    let op = score["effects"][fx]["op"].as_str().unwrap_or_default();
                    (fx.to_owned(), op.to_owned())
                })
                .collect();
            let slots = music::playlist::resolve_slots(score, &list.bypassed, &list.fx, id)
                .into_iter()
                .map(|slot| {
                    slot.map(|(fx, enabled, mix)| FxSlotView {
                        op: score["effects"][&fx]["op"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        id: fx,
                        enabled,
                        mix,
                    })
                })
                .collect();
            let mut strip = Strip {
                color: row["color"].as_str().map(str::to_owned),
                fx_enabled: row["fx_enabled"] != false,
                stereo_sep: row["stereo_sep"].as_f64().unwrap_or(0.),
                swap_stereo: row["swap_stereo"] == true,
                invert_phase: row["invert_phase"] == true,
                delay_samples: row["delay_samples"].as_u64().unwrap_or(0) as u32,
                eq: music::playlist::track_eq(row).unwrap_or_else(|_| EqBand::defaults()),
                slots,
                effects,
                inputs: inputs.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            };
            strip.update_levels(row);
            strip
        };
        let mut view = Self {
            playlist_order: list.playlist_order(&tree),
            picker: list.picker(score, clock)?,
            pan_law: list.pan_law,
            swing: list.swing,
            master: strip("backing"),
            ..Default::default()
        };
        let cables = |outputs: std::collections::BTreeMap<String, f64>,
                      pre: std::collections::BTreeSet<String>| {
            let mut outputs: Vec<_> = outputs
                .into_iter()
                .map(|(bus, gain)| ConnectionView {
                    name: name(&bus),
                    pre: pre.contains(&bus),
                    bus,
                    gain,
                })
                .collect();
            outputs.sort_by_key(|c| index.get(c.bus.as_str()).copied());
            outputs
        };
        for (i, row) in tree.iter().enumerate() {
            let (id, t) = (&row.id, &row.track);
            let outputs = cables(
                music::mixer::track_outputs(score, id),
                music::mixer::pre_outputs(score, id),
            );
            view.tracks.push(TrackView {
                id: id.clone(),
                kind: t.kind,
                name: t.name.clone(),
                index: i,
                depth: row.depth,
                parent: row.parent.clone(),
                folded: t.folded,
                members: row.members,
                instrument: (t.kind == Kind::Instrument).then(|| instrument(score, list, id)),
                solo: t.solo,
                heard: !silenced.contains(id),
                outputs,
                separator: t.separator,
                cut_self: t.cut_self,
                cut_by: t.cut_by,
                swing_mix: t.swing_mix,
                strip: strip(id),
            });
        }
        let prior: HashMap<_, _> = previous
            .iter()
            .flat_map(|old| old.midi_clips())
            .map(|clip| (clip.id.as_str(), clip))
            .collect();
        let mut routing_instruments = HashMap::new();
        let mut placements = HashMap::new();
        for p in list.placements.values() {
            *placements.entry(p.pattern.as_str()).or_insert(0usize) += 1;
        }
        let mut spans = HashMap::new();
        for (id, p) in &list.placements {
            let pattern = list
                .patterns
                .get(&p.pattern)
                .context("Unknown clip notes")?;
            routing_instruments
                .entry(p.pattern.as_str())
                .or_insert_with(|| p.routing_instrument(pattern));
            let same_span = prior.get(id.as_str()).filter(|old| {
                old.pattern == p.pattern
                    && old.offset == p.offset
                    && old.length_override == p.length
            });
            let length = same_span.map_or_else(
                || {
                    *spans
                        .entry((p.pattern.as_str(), p.offset, p.length))
                        .or_insert_with(|| p.span_ticks(pattern, bar))
                },
                |old| old.length,
            );
            let clip = MidiClip {
                tick: p.tick,
                length,
                offset: p.offset,
                length_override: p.length,
                mute: p.mute,
                group: p.group.clone(),
                linked: placements[p.pattern.as_str()] > 1,
                ..MidiClip::from_pattern(id, &p.pattern, pattern, &p.track)
            };
            if same_span.is_none_or(|old| old.tick != p.tick) {
                view.draw(clock, &clip, pattern)?;
            }
            view.clips.push(clip);
        }
        let rows: HashMap<&str, usize> = view
            .playlist_order
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let place = |id: &str| rows.get(id).copied().unwrap_or(usize::MAX);
        view.clips.sort_by(|a, b| {
            (place(&a.track), a.tick, &a.id).cmp(&(place(&b.track), b.tick, &b.id))
        });
        for (id, pattern) in &list.patterns {
            let std::collections::hash_map::Entry::Vacant(entry) =
                routing_instruments.entry(id.as_str())
            else {
                continue;
            };
            entry.insert(pattern.routing_instrument(&pattern.track));
            let key = format!("midi/{id}");
            view.unplaced.push(MidiClip {
                length: prior
                    .get(key.as_str())
                    .map_or_else(|| pattern.length(bar), |old| old.length),
                ..MidiClip::from_pattern(&key, id, pattern, &pattern.track)
            });
        }
        for clip in view.clips.iter().chain(&view.unplaced) {
            let Some(instrument) = routing_instruments.remove(clip.pattern.as_str()) else {
                continue;
            };
            let pattern = &list.patterns[&clip.pattern];
            let source = if instrument.is_empty() {
                TrackView::empty_midi_source()
            } else {
                let i = index.get(instrument).context("Missing MIDI instrument")?;
                view.tracks[*i].clone()
            };
            let (outputs, pre) = pattern.routing(score, instrument);
            view.midi_sources.push(TrackView {
                id: format!("midi/{}", clip.pattern),
                name: clip.name.clone(),
                index: view.midi_sources.len(),
                outputs: cables(outputs, pre),
                strip: Strip {
                    color: clip.color.clone(),
                    ..Default::default()
                },
                ..source
            });
        }
        for (name, &tick) in &list.markers {
            view.markers.push(Marker {
                name: name.clone(),
                tick,
                frame: clock.tick_frame(tick)?,
            });
        }
        view.markers
            .sort_by(|a, b| (a.tick, &a.name).cmp(&(b.tick, &b.name)));
        for (id, clip) in score["clips"].as_object().into_iter().flatten() {
            let [start, end] = clock.span(score, &clip["span"])?;
            view.audio.push(AudioClip {
                id: id.clone(),
                take: clip["take"].as_str().unwrap_or_default().into(),
                track: clip["track"].as_str().unwrap_or_default().into(),
                start,
                end,
                mute: clip["mute"] == true,
                group: clip["group"].as_str().map(str::to_owned),
                color: clip["color"].as_str().map(str::to_owned),
                reverse: clip["reverse"] == true || clip["speed"].as_f64().is_some_and(|s| s < 0.),
                speed: clip["speed"].as_f64().unwrap_or(1.),
                gain: clip["gain"].as_f64().unwrap_or(1.),
                pan: clip["pan"].as_f64().unwrap_or(0.),
                offset: clip["offset"].as_u64().unwrap_or(0),
                source_frames: 0,
                source_rate: 0,
            });
        }
        view.audio.sort_by(|a, b| {
            (place(&a.track), a.start, &a.id).cmp(&(place(&b.track), b.start, &b.id))
        });
        if let Some(old) = previous {
            for clip in &view.clips {
                if !view.bounds.contains_key(&clip.id) {
                    view.bounds.insert(clip.id.clone(), old.bounds[&clip.id]);
                    view.miniatures
                        .insert(clip.id.clone(), old.miniatures.remove(&clip.id).unwrap());
                }
            }
        }
        Ok(view)
    }
}
fn field_str(key: &Value) -> Result<String> {
    Ok(key.as_str().context("Invalid instrument id")?.to_owned())
}

#[test]
fn long_wav_keeps_trim_clock_without_a_thumbnail() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("long.wav");
    let frames = 48000u32 * 600 + 1;
    let size = frames * 4;
    let mut header = listen::wav(48000, &[], true)?;
    assert_eq!(header.len(), 44);
    header[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    header[40..44].copy_from_slice(&size.to_le_bytes());
    fs::write(&path, header)?;
    fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .set_len(u64::from(size) + 44)?;
    let p = Peaks::read(&root, "long.wav")?;
    assert_eq!((p.rate, p.len), (48000, frames as usize));
    assert!(p.cut(&json!({}), 100, 48000).is_empty());
    Ok(())
}

#[test]
fn display_matches_source_boundaries_and_reverse() {
    let peaks = Peaks {
        rate: 48000,
        len: 3,
        bins: vec![0.25, 0.5, 1.],
    };
    for speed in [1e308, -1e308] {
        let wave = peaks.cut(&json!({"speed":speed,"offset":1}), 640, 48000);
        assert_eq!(wave[0], 0.5);
        assert!(wave[1..].iter().all(|x| *x == 0.));
    }
    assert_eq!(
        peaks.cut(&json!({"speed":0.5,"offset":2}), 640, 48000)[1],
        0.
    );
    assert_eq!(
        &peaks.cut(&json!({"speed":-1,"offset":2}), 640, 48000)[..4],
        &[1., 0.5, 0.25, 0.]
    );
}

#[test]
fn peaks_follow_the_verified_recording_across_repeated_edits_and_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let file = root.join("hit.wav");
    let read = || -> Result<Arc<Peaks>> {
        let pins = json!({"hit.wav":philoop_engine::batch::sha(&file)?});
        Peaks::pinned(&root, "hit.wav", &pins).context("missing peaks")
    };
    fs::write(&file, listen::wav(48000, &[[0.; 2]; 64], false)?)?;
    let first = read()?;
    assert!(Arc::ptr_eq(&first, &read()?));
    fs::write(&file, listen::wav(48000, &[[0.5; 2]; 64], false)?)?;
    assert_ne!(first.bins, read()?.bins);
    Ok(())
}

#[test]
fn waveform_keeps_an_isolated_transient_between_columns() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut samples = vec![[0.; 2]; 48000];
    samples[21644][1] = 0.7;
    fs::write(
        dir.path().join("hit.wav"),
        listen::wav(48000, &samples, false)?,
    )?;
    let cut = Peaks::read(&dir.path().canonicalize()?, "hit.wav")?.cut(&json!({}), 48000, 48000);
    assert_eq!(cut[21644 * 640 / 48000], 1.);
    assert_eq!(cut[0], 0.);
    Ok(())
}

#[test]
fn new_buses_share_the_default_name_but_keep_distinct_ids_and_track_order() -> Result<()> {
    let mut score = json!({"tempo":[[0,120]],"tracks":{},"playlist":Playlist::default()});
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let empty = PlaylistView::new(&clock, &score)?;
    assert!(empty.tracks.is_empty());
    assert!(empty.master.inputs.is_empty());
    let op = json!({"op":"add_track","kind":"bus"});
    let add = ArrangementEdit::plan(&score, &clock, &op)?;
    assert_eq!(add.id.as_deref(), Some("insert"));
    score = music::project_edits(&score, &add.edits)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(view.tracks.len(), 1);
    let bus = &view.tracks[0];
    assert_eq!(bus.kind, Kind::Bus);
    assert_eq!(bus.index, 0);
    assert_eq!(bus.id, "insert");
    assert_eq!(bus.name, "Insert");
    assert_eq!(view.master.inputs, ["insert"]);
    assert_eq!(bus.outputs[0].bus, "backing");
    assert_eq!(bus.strip.gain, 1.);
    assert!(bus.strip.fx_enabled);
    assert_eq!(bus.strip.eq, EqBand::defaults());
    assert_eq!(bus.strip.slots, vec![None; music::playlist::FX_SLOTS]);
    let another = ArrangementEdit::plan(&score, &clock, &op)?;
    assert_eq!(another.id.as_deref(), Some("insert-2"));
    score = music::project_edits(&score, &another.edits)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(view.master.inputs, ["insert", "insert-2"]);
    for bus in &view.tracks {
        assert_eq!(bus.name, "Insert");
        assert!(serde_json::to_value(bus)?.get("insert").is_none());
    }
    Ok(())
}

#[test]
fn routing_projects_every_cable_at_both_ends_and_preserves_disconnected_tracks() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0,
                "outputs":{"room":0.25,"backing":0.75,"delay":0.5},"pre_outputs":["backing"]},
            "loop":{"kind":"audio","name":"Loop","position":1,"outputs":{}},
            "room":{"kind":"bus","name":"Room","position":2},
            "delay":{"kind":"bus","name":"Delay","position":3}
        },
        "playlist":{"samplers":{"keys":{}},"patterns":{},"placements":{},"markers":{}}
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let view = PlaylistView::new(&clock, &score)?;
    let row = |id: &str| view.tracks.iter().find(|t| t.id == id).unwrap();
    let keys = serde_json::to_value(row("keys"))?;
    assert_eq!(
        keys["outputs"],
        json!([
            {"bus":"backing","name":"Master","gain":0.75,"pre":true},
            {"bus":"room","name":"Room","gain":0.25,"pre":false},
            {"bus":"delay","name":"Delay","gain":0.5,"pre":false}
        ])
    );
    for old in ["output", "output_name", "sends"] {
        assert!(keys.get(old).is_none());
    }
    assert_eq!(row("room").strip.inputs, ["keys"]);
    assert_eq!(row("delay").strip.inputs, ["keys"]);
    assert_eq!(view.master.inputs, ["keys", "room", "delay"]);
    assert!(row("loop").outputs.is_empty());
    Ok(())
}

#[test]
fn changing_the_last_note_of_a_routed_pattern_requires_a_fresh_mixer() -> Result<()> {
    let mut score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0},
            "bus":{"kind":"bus","name":"Bus","position":1}
        },
        "playlist":{
            "samplers":{"keys":{}},
            "patterns":{"riff":{"name":"Riff","outputs":{"bus":1.0},
                "events":{"hit":{"tick":0,"duration":240,"pitch":60,"velocity":90}}}},
            "placements":{"one":{"pattern":"riff","tick":0,"track":"keys"}}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let mut view = PlaylistView::new(&clock, &score)?;
    let mut list = Playlist::read(&score)?;
    let remove = json!({"path":["playlist","patterns","riff","events","hit"]});
    let before = score.clone();
    assert!(view
        .preview_notes(&clock, &mut score, &mut list, &[remove])?
        .is_none());
    assert_eq!(score, before);
    assert_eq!(list, Playlist::read(&score)?);
    assert_eq!(view, PlaylistView::new(&clock, &score)?);
    Ok(())
}

#[test]
fn note_previews_match_a_fresh_projection_for_linked_and_trimmed_parts() -> Result<()> {
    let note = |tick, pitch, velocity| json!({"tick":tick,"duration":240,"pitch":pitch,"velocity":velocity});
    let mut score = json!({
        "tempo":[[0,120],[4,240]],
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0},
            "bass":{"kind":"instrument","name":"Bass","position":1}
        },
        "playlist":{
            "samplers":{"keys":{},"bass":{}},
            "patterns":{"riff":{
                "name":"Riff","events":{"hit":note(0,60,90),"end":note(960,61,95)},
                "parts":{"bass":{"hit":note(480,40,80)}}
            }},
            "placements":{
                "one":{"pattern":"riff","tick":0,"track":"keys"},
                "two":{"pattern":"riff","tick":3840,"track":"keys","offset":480,"length":360}
            }
        }
    });
    score["playlist"]["patterns"]["riff"]["events"]["hit"]["pan"] = json!(0);
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let mut view = PlaylistView::new(&clock, &score)?;
    let mut list = Playlist::read(&score)?;
    for cmd in [
        json!({"op":"notes","clip":"one","set":{"hit":note(0,65,90)}}),
        json!({"op":"notes","clip":"two","instrument":"bass","set":{"hit":note(480,42,80)}}),
        json!({"op":"notes","clip":"one","instrument":"bass","set":{"hit":note(480,42,91)}}),
        json!({"op":"notes","clip":"one","set":{"hit":note(600,65,90)}}),
        json!({"op":"notes","clip":"one","set":{"hit":note(600,70,90),"end":note(960,72,95)}}),
        json!({"op":"notes","clip":"one","set":{"more":note(4800,67,80)}}),
        json!({"op":"notes","clip":"one","set":{"end":{"tick":720,"duration":130,"pitch":72,"velocity":95,"mute":true}},"remove":["more"]}),
        json!({"op":"notes","clip":"one","instrument":"bass","set":{"more":note(690,52,101)},"remove":["hit"]}),
    ] {
        let plan = ArrangementEdit::plan_with_playlist(&score, &clock, &cmd, Some(&list))?;
        assert_eq!(
            plan.edits,
            ArrangementEdit::plan(&score, &clock, &cmd)?.edits
        );
        let before = score.clone();
        let expected = music::project_edits(&before, &plan.edits)?;
        let inverse = view
            .preview_notes(&clock, &mut score, &mut list, &plan.edits)?
            .unwrap();
        assert_eq!(score, expected);
        assert_eq!(music::project_edits(&score, &inverse)?, before);
        assert_eq!(list, Playlist::read(&score)?);
        assert_eq!(view, PlaylistView::new(&clock, &score)?);
        let redo = view
            .preview_notes(&clock, &mut score, &mut list, &inverse)?
            .unwrap();
        assert_eq!(score, before);
        assert_eq!(list, Playlist::read(&score)?);
        assert_eq!(view, PlaylistView::new(&clock, &score)?);
        assert!(view
            .preview_notes(&clock, &mut score, &mut list, &redo)?
            .is_some());
        assert_eq!(score, expected);
    }
    let before = score.clone();
    let overflow = json!({
        "path":["playlist","patterns","riff","events","hit","tick"],
        "value":u64::MAX - 240
    });
    assert!(view
        .preview_notes(&clock, &mut score, &mut list, &[overflow])
        .is_err());
    assert_eq!(score, before);
    assert_eq!(list, Playlist::read(&score)?);
    assert_eq!(view, PlaylistView::new(&clock, &score)?);
    for cmd in [
        json!({"op":"notes","clip":"one","remove":["hit","end"]}),
        json!({"op":"notes","clip":"one","instrument":"bass","remove":["more"]}),
    ] {
        let plan = ArrangementEdit::plan_with_playlist(&score, &clock, &cmd, Some(&list))?;
        assert!(view
            .preview_notes(&clock, &mut score, &mut list, &plan.edits)?
            .is_none());
        assert_eq!(score, before);
        assert_eq!(list, Playlist::read(&score)?);
        assert_eq!(view, PlaylistView::new(&clock, &score)?);
    }
    Ok(())
}

#[test]
fn the_playlist_view_shows_tracks_routing_and_clips_on_the_tempo_map() -> Result<()> {
    let note =
        |tick: u64, pitch: u8| json!({"tick":tick,"duration":960,"pitch":pitch,"velocity":90});
    let score = json!({
        "tempo":[[0,120],[4,240]],
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":1,"effects":["warm"],
                "output":"drums","sends":{"verb":0.5},"pre_sends":["verb"]},
            "kick":{"kind":"instrument","name":"Kick","position":0,"output":"drums","solo":true},
            "drums":{"kind":"bus","name":"Drums","position":2,"gain":0.5},
            "verb":{"kind":"bus","name":"Verb","position":3},
            "loops":{"kind":"audio","name":"Loops","position":4,"mute":true},
            "lead":{"kind":"instrument","name":"Lead","position":5,"cut_self":2},
            "backing":{"gain":0.9}
        },
        "effects":{"warm":{"op":"patch","graph":{"nodes":{},"outputs":[]}}},
        "instruments":{
            "keys":{"op":"native","source":"Keys.rs"},
            "lead":{"op":"pact","files":{"bundle":"Plugins/lead.pact"}}
        },
        "takes":{"Kick":"kick.wav"},
        "clips":{"loop":{"take":"Kick","span":[0,24000],"track":"loops"}},
        "playlist":{
            "samplers":{"kick":{"take":"Kick","frames":12000}},
            "patterns":{
                "two":{"name":"Two","events":{"a":note(0, 60),"b":note(0, 64)}},
                "kick.1":{"name":"Kick","events":{}}
            },
            "placements":{
                "two":{"pattern":"two","tick":3840,"track":"keys"},
                "copy":{"pattern":"two","tick":7680,"track":"keys","mute":true},
                "kick.1":{"pattern":"kick.1","tick":0,"track":"kick"}
            },
            "markers":{"Drop":7680}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(
        view.tracks
            .iter()
            .filter(|t| t.kind == Kind::Bus)
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        ["drums", "verb"]
    );
    let rows: Vec<_> = view
        .tracks
        .iter()
        .map(|t| {
            (
                t.id.as_str(),
                t.kind,
                t.index,
                t.outputs[0].bus.as_str(),
                t.outputs[0].name.as_str(),
                t.heard,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("drums", Kind::Bus, 0, "backing", "Master", true),
            ("kick", Kind::Instrument, 1, "drums", "Drums", true),
            ("keys", Kind::Instrument, 2, "drums", "Drums", false),
            ("verb", Kind::Bus, 3, "backing", "Master", false),
            ("loops", Kind::Audio, 4, "backing", "Master", false),
            ("lead", Kind::Instrument, 5, "backing", "Master", false),
        ]
    );
    let labels: Vec<_> = view
        .tracks
        .iter()
        .map(|t| {
            t.instrument
                .as_ref()
                .map(|i| (i.label.as_str(), i.sampler, i.sample.as_deref(), i.notes))
        })
        .collect();
    assert_eq!(
        labels,
        [
            None,
            Some(("Sampler", true, Some("Kick"), true)),
            Some(("Keys", false, None, true)),
            None,
            None,
            Some(("PACT instrument", false, None, true)),
        ]
    );
    let keys = &view.tracks[2];
    assert_eq!(
        keys.outputs,
        [
            ConnectionView {
                bus: "drums".into(),
                name: "Drums".into(),
                gain: 1.,
                pre: false
            },
            ConnectionView {
                bus: "verb".into(),
                name: "Verb".into(),
                gain: 0.5,
                pre: true
            }
        ]
    );
    assert_eq!(keys.strip.effects, [("warm".into(), "patch".into())]);
    assert_eq!(keys.strip.slots.len(), 25);
    assert_eq!(
        keys.strip.slots[0],
        Some(FxSlotView {
            id: "warm".into(),
            op: "patch".into(),
            enabled: true,
            mix: 1.
        })
    );
    assert_eq!(view.tracks[5].cut_self, Some(2));
    assert_eq!(view.tracks[0].strip.gain, 0.5);
    assert_eq!(view.tracks[0].strip.inputs, ["kick", "keys"]);
    assert_eq!(view.tracks[3].strip.inputs, ["keys"]);
    assert!(view.tracks[4].strip.mute);
    assert_eq!(view.master.gain, 0.9);
    assert_eq!(view.master.inputs, ["drums", "verb", "loops", "lead"]);
    let clips: Vec<_> = view
        .clips
        .iter()
        .map(|c| (c.id.as_str(), c.track.as_str(), c.linked, c.notes, c.mute))
        .collect();
    assert_eq!(
        clips,
        [
            ("kick.1", "kick", false, 0, false),
            ("two", "keys", true, 2, false),
            ("copy", "keys", true, 2, true),
        ]
    );
    assert_eq!(view.clips[1].name, "Two");
    assert_eq!(view.clips[1].length, 3840);
    assert_eq!(view.bounds["two"], [96000, 144000]);
    assert_eq!(view.bounds["copy"], [144000, 192000]);
    assert_eq!(
        view.miniatures["two"],
        [(96000, 108000, 60), (96000, 108000, 64)]
    );
    assert_eq!(
        view.markers,
        [Marker {
            name: "Drop".into(),
            tick: 7680,
            frame: 144000
        }]
    );
    assert_eq!(
        view.audio,
        [AudioClip {
            id: "loop".into(),
            take: "Kick".into(),
            track: "loops".into(),
            start: 0,
            end: 24000,
            speed: 1.,
            gain: 1.,
            ..Default::default()
        }]
    );
    let read: PlaylistView = serde_json::from_value(serde_json::to_value(&view)?)?;
    assert_eq!(read, view);
    Ok(())
}

#[test]
fn song_projection_keeps_pact_controls_and_pins_without_executable_content() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plugin = json!({
        "op": "pact", "params": {"gain": 0.5}, "state": {"gain": 0.75},
        "files": {"bundle": "gain.pact"}, "editor": "web-sentinel",
        "view": {"title":"Level","controls":[{"param":"gain"}]},
        "automation": {"gain":{"mode":"step","points":[[0,0.25]]}},
        "preset": {"id":"factory:soft","source":"factory","name":"Soft","modified":false},
        "wasm_b64": "executable-sentinel", "artifact": "compiler-sentinel"
    });
    let view = json!({
        "rate": 48000, "frames": 96000, "files": {"gain.pact": "bundle-pin"},
        "score": {
            "tempo": [[0, 120]],
            "tracks": {"keys": {"kind": "instrument", "name": "Keys", "position": 0, "effects": ["gain"]}},
            "instruments": {"keys": plugin}, "effects": {"gain": plugin},
            "playlist": {"samplers": {}, "patterns": {}, "placements": {}, "markers": {}}
        }
    });
    let projected = song(&dir.path().join("controls.phlp"), &view)?;
    for (kind, id) in [("instruments", "keys"), ("effects", "gain")] {
        let node = &projected["pages"]["score"][kind][id];
        assert_eq!(node["params"], plugin["params"]);
        assert_eq!(node["state"], plugin["state"]);
        assert!(node.get("editor").is_none());
        assert_eq!(node["view"], plugin["view"]);
        assert_eq!(node["automation"], plugin["automation"]);
        assert_eq!(node["automated_params"], json!(["gain"]));
        assert_eq!(node["preset"], plugin["preset"]);
        assert_eq!(node["bundle_pin"], "bundle-pin");
    }
    let serialized = serde_json::to_string(&projected)?;
    assert!(!serialized.contains("executable-sentinel"));
    assert!(!serialized.contains("compiler-sentinel"));
    Ok(())
}

#[test]
fn song_projection_preserves_native_instrument_label() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let src = root.join("Keys.rs");
    fs::write(&src, "caller-supplied test instrument")?;
    let pin = hash(&src)?;
    let path = root.join("native.phlp");
    let view = music::project(
        &path,
        json!({
            "op": "create",
            "rate": 48000,
            "files": {"Keys.rs": pin},
            "score": {
                "tempo": [[0, 120]],
                "tracks": {"keys": {"kind": "instrument", "name": "Keys", "position": 0}},
                "instruments": {"keys": {"op": "native", "source": "Keys.rs"}},
                "playlist": {"samplers": {}, "patterns": {}, "placements": {}, "markers": {}}
            }
        }),
    )?;
    let projected = song(&path, &view)?;
    assert_eq!(
        projected["pages"]["tracks"][0]["instrument"]["label"], "Keys",
        "song projection must preserve native instrument source stem as label"
    );
    assert_eq!(
        projected["pages"]["tracks"][0]["instrument"]["missing"],
        false
    );
    Ok(())
}

#[test]
fn playlist_view_keeps_mixer_nesting_separate_from_playlist_rows() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "keys":{"kind":"instrument","name":"Keys","position":0,"sends":{"verb":0.5}},
            "drums":{"kind":"bus","name":"Drums","position":1,"folded":true},
            "kick":{"kind":"instrument","name":"Kick","position":0,"output":"drums"},
            "snares":{"kind":"bus","name":"Snares","position":1,"output":"drums"},
            "snare":{"kind":"instrument","name":"Snare","position":0,"output":"snares"},
            "verb":{"kind":"bus","name":"Verb","position":2}
        },
        "playlist":{
            "samplers":{"keys":{},"kick":{},"snare":{}},
            "patterns":{},
            "placements":{},
            "markers":{}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(view.playlist_order, ["keys", "kick", "snare"]);
    let json = serde_json::to_value(&view)?;
    let rows: Vec<Value> = json["tracks"]
        .as_array()
        .context("tracks")?
        .iter()
        .map(|t| {
            json!([
                t["id"],
                t["index"],
                t["depth"],
                t["parent"],
                t["folded"],
                t["members"]
            ])
        })
        .collect();
    assert_eq!(
        rows,
        [
            json!(["keys", 0, 0, null, false, 0]),
            json!(["drums", 1, 0, null, true, 2]),
            json!(["kick", 2, 1, "drums", false, 0]),
            json!(["snares", 3, 1, "drums", false, 1]),
            json!(["snare", 4, 2, "snares", false, 0]),
            json!(["verb", 5, 0, null, false, 0]),
        ]
    );
    assert_eq!(
        json["tracks"][1]["strip"]["inputs"],
        json!(["kick", "snares"])
    );
    assert_eq!(json["tracks"][5]["strip"]["inputs"], json!(["keys"]));
    assert_eq!(json["master"]["inputs"], json!(["keys", "drums", "verb"]));
    let read: PlaylistView = serde_json::from_value(json)?;
    assert_eq!(read, view);
    Ok(())
}

#[test]
fn midi_graph_and_first_cable_edit_inherit_the_instrument_with_notes() -> Result<()> {
    let mut score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "kick":{"kind":"instrument","name":"Kick","position":0},
            "snare":{"kind":"instrument","name":"Snare","position":1,
                "outputs":{"room":0.5},"pre_outputs":["room"]},
            "room":{"kind":"bus","name":"Room","position":2}
        },
        "playlist":{
            "samplers":{"kick":{},"snare":{}},
            "patterns":{"kit":{"name":"Kit","events":{},
                "parts":{"snare":{"hit":{"tick":0,"duration":240,"pitch":60,"velocity":100}}}}},
            "placements":{"first":{"pattern":"kit","tick":0,"track":"kick"}},
            "markers":{}
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(view.midi_sources[0].outputs, view.tracks[1].outputs);
    let change = music::playlist::ConnectionChange {
        from: Some("room".into()),
        to: Some("master".into()),
        ..Default::default()
    };
    let (_, edits) = music::playlist::connect_edits(&score, "midi/kit", &change)?;
    let next = music::project_edits(&score, &edits)?;
    let kit = &next["playlist"]["patterns"]["kit"];
    assert_eq!(kit["outputs"], json!({"backing":0.5}));
    assert_eq!(kit["pre_outputs"], json!(["backing"]));
    assert_eq!(next["tracks"], score["tracks"]);

    score["playlist"]["patterns"]["kit"]["parts"] = json!({});
    let silent = PlaylistView::new(&clock, &score)?;
    assert_eq!(silent.midi_sources[0].outputs, silent.tracks[0].outputs);
    Ok(())
}

#[test]
fn playlist_order_sorts_both_clip_kinds_without_moving_mixer_strips() -> Result<()> {
    let score = json!({
        "tempo":[[0,120]],
        "tracks":{
            "a":{"kind":"instrument","name":"A","position":0},
            "b":{"kind":"instrument","name":"B","position":1},
            "c":{"kind":"audio","name":"C","position":2},
            "d":{"kind":"audio","name":"D","position":3}
        },
        "clips":{
            "one":{"take":"Loop","span":[0,12000],"track":"c"},
            "two":{"take":"Loop","span":[12000,24000],"track":"d"}
        },
        "playlist":{
            "order":["d","backing/gain","b","c","a/pan","a"],
            "automation":{
                "a":{"pan":{"points":[[0,0.5]]}},
                "backing":{"gain":{"points":[[0,0.75]]}}
            },
            "samplers":{"a":{},"b":{}},
            "patterns":{"notes":{"name":"Riff","events":{}}},
            "placements":{
                "first":{"pattern":"notes","tick":0,"track":"a"},
                "last":{"pattern":"notes","tick":960,"track":"b"}
            }
        }
    });
    let clock = music::Clock::new(48000, u64::MAX, &score)?;
    let view = PlaylistView::new(&clock, &score)?;
    assert_eq!(
        view.playlist_order,
        ["d", "backing/gain", "b", "c", "a/pan", "a"]
    );
    assert_eq!(view.tracks[0].id, "a");
    assert_eq!(view.tracks[3].id, "d");
    assert_eq!(view.clips[0].track, "b");
    assert_eq!(view.audio[0].track, "d");
    Ok(())
}

#[test]
fn the_song_rows_follow_the_tree_after_master() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("nest.phlp");
    let view = music::project(
        &path,
        json!({
            "op": "create",
            "rate": 48000,
            "files": {},
            "score": {
                "tempo": [[0, 120]],
                "tracks": {
                    "keys": {"kind": "instrument", "name": "Keys", "position": 0},
                    "drums": {"kind": "bus", "name": "Drums", "position": 1},
                    "kick": {"kind": "instrument", "name": "Kick", "position": 0, "output": "drums"},
                    "pad": {"kind": "instrument", "name": "Pad", "position": 2}
                },
                "playlist": {
                    "samplers": {"keys": {}, "kick": {}, "pad": {}},
                    "patterns": {},
                    "placements": {},
                    "markers": {}
                }
            }
        }),
    )?;
    let projected = song(&path, &view)?;
    let rows: Vec<&str> = projected["tracks"]
        .as_array()
        .context("rows")?
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert_eq!(rows, ["backing", "keys", "drums", "kick", "pad"]);
    Ok(())
}
