use crate::{
    parameter::{Mixer, Slot, Strip},
    playlist::{Note, Playlist},
    score::{Keys, OutputTap, Score, TapKind},
    Effect, Output, Stop, Voice,
};
use anyhow::{bail, ensure, Context, Result};
use philoop_engine::pact::{
    self,
    spec::{PluginBundle, TrackInfo, TrackKind, TrackLocation},
    EditorFeedback, HostInfo, PactEffect, PactInstrument,
};
use philoop_engine::session::{Edit, Fault, Hit, Patch, Session as Engine, Source, Status};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) fn playback_error(status: &Status) -> String {
    let at = status.fault_at;
    match status.fault {
        Some(Fault::Plugin) => format!("A plugin failed to process audio at frame {at}"),
        Some(fault) => format!("Audio processing failed at frame {at} ({fault:?})"),
        None => format!("Audio processing failed at frame {at}"),
    }
}

/// Trusted native implementation of a specific authoring source. Validate
/// the complete declaration for each role, even for an empty instrument.
pub trait Processor: Send + Sync {
    /// Explicitly opt into extra dependencies or automation and check their
    /// verified identities here. Source matching alone does not cover them.
    fn admit(&self, spec: &Value, _pins: &Value) -> Result<()> {
        ensure!(
            spec.get("function").is_none_or(|name| name == "process"),
            "custom entry point requires explicit admission"
        );
        for key in ["files", "automation"] {
            ensure!(
                spec.get(key)
                    .is_none_or(|v| v.as_object().is_some_and(|m| m.is_empty())),
                "processor requires explicit admission of {key}"
            );
        }
        Ok(())
    }
    fn voice(
        &self,
        _spec: &Value,
        _id: &str,
        _note: &Value,
        _span: [u64; 2],
        _rate: u32,
        _frames: u64,
    ) -> Result<(Arc<dyn Voice>, u64)> {
        bail!("no event kernel registered")
    }
    /// Optional processing on the instrument's own voice sum.
    fn effect(&self, _spec: &Value, _rate: u32, _frames: u64) -> Result<Option<Box<dyn Effect>>> {
        bail!("processor declaration unsupported")
    }
    /// Track inputs and an instrument's own sum are distinct roles.
    fn insert(&self, _spec: &Value, _rate: u32, _frames: u64) -> Result<Option<Box<dyn Effect>>> {
        bail!("no track insert registered")
    }
}

/// The loudest sample on each side since the last reading, as linear gain:
/// what the track headers and Mixer strips meter.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Levels {
    /// Master, `backing`, and each track by its ID, after its fader.
    pub tracks: BTreeMap<String, [f32; 2]>,
}

type Editors = BTreeMap<String, (String, Arc<EditorFeedback>)>;

#[derive(Clone, Default)]
struct PluginPorts {
    instruments: Editors,
    effects: Editors,
}

#[derive(Clone)]
struct PactSlot {
    bus: u64,
    location: TrackLocation,
    key: String,
}

impl PactSlot {
    fn kind(&self) -> &'static str {
        if self.location == TrackLocation::Instrument {
            "instruments"
        } else {
            "effects"
        }
    }
    fn connect(&self, ports: &mut Arc<PluginPorts>, pin: &str, port: EditorFeedback) {
        let ports = Arc::make_mut(ports);
        let map = if self.location == TrackLocation::Instrument {
            &mut ports.instruments
        } else {
            &mut ports.effects
        };
        map.insert(self.key.clone(), (pin.into(), Arc::new(port)));
    }

    /// Preserve the playing processor for ordinary knob edits. Resolve both
    /// snapshots on the writer so undo can restore implicit and baked defaults
    /// without reading from a playing instance or committing a drag preview.
    fn controls(
        &self,
        bundle: &PluginBundle,
        rate: u32,
        before: &Value,
        after: &Value,
        automation: &Value,
    ) -> Result<Option<Vec<Edit>>> {
        let core = pact::shared_engine()?.compile_bundle(bundle)?;
        if core.has_state_setter() && before["state"] != after["state"] {
            return Ok(None);
        }
        let values = |spec: &Value| {
            let mut inst = core.instantiate(f64::from(rate), 128, None, None)?;
            pact::apply_bundle_and_spec_state(
                &mut inst,
                bundle,
                spec.get("state"),
                spec.get("params"),
            )?;
            inst.writable_params()
        };
        let was = values(before)?;
        let mut controls = vec![];
        for (name, v) in values(after)? {
            if was.get(&name) == Some(&v) {
                continue;
            }
            if automation.as_object().is_some_and(|curves| {
                curves.keys().any(|key| {
                    pact::parameter(&bundle.manifest, key).is_some_and(|p| p.key == name)
                })
            }) {
                return Ok(None);
            }
            let value = v.as_f64().context("expected numeric PACT parameter")?;
            controls.push(Edit::Control {
                id: self.bus,
                name,
                value,
                ramp: 0,
            });
        }
        Ok(Some(controls))
    }
}

/// Connection to instances in one playback graph. A replaced bundle or
/// another plugin with the same ID must never receive an editor gesture.
#[derive(Clone, Default)]
pub struct PluginFeedback(Option<Arc<PluginPorts>>);

impl PluginFeedback {
    fn editor(&self, effect: bool, id: &str, pin: &str) -> Option<&EditorFeedback> {
        let ports = self.0.as_ref()?;
        let editors = if effect {
            &ports.effects
        } else {
            &ports.instruments
        };
        let (digest, port) = editors.get(id)?;
        (digest == pin).then_some(port)
    }

    pub fn poll(&self, effect: bool, id: &str, pin: &str, key: &str) -> Option<Vec<f32>> {
        self.editor(effect, id, pin)?.poll(key)
    }

    pub fn parameter(&self, effect: bool, id: &str, pin: &str, key: &str) -> Option<f64> {
        self.editor(effect, id, pin)?.parameter(key)
    }

    /// Audition the drag on the running DSP. Changes to the project still
    /// go through the shared editor when the gesture ends.
    pub fn preview(&self, effect: bool, id: &str, pin: &str, key: &str, value: f64) -> bool {
        self.editor(effect, id, pin)
            .is_some_and(|port| port.preview(key, value))
    }

    /// Restore the live value before the gesture unless a newer automation
    /// event or another control change has already replaced it.
    pub fn cancel_preview(&self, effect: bool, id: &str, pin: &str, key: &str) {
        if let Some(port) = self.editor(effect, id, pin) {
            port.cancel_preview(key);
        }
    }
}

#[derive(Default, Clone)]
pub struct Registry(BTreeMap<String, Arc<dyn Processor>>);
impl Registry {
    pub fn register(&mut self, sha256: &str, processor: Arc<dyn Processor>) {
        self.0.insert(sha256.into(), processor);
    }
    fn find(&self, score: &Score, spec: &Value) -> Result<Arc<dyn Processor>> {
        let name = spec["source"]
            .as_str()
            .context("expected declared source")?;
        let digest = score.files[name].as_str().context("unverified source")?;
        let processor = self
            .0
            .get(digest)
            .cloned()
            .with_context(|| format!("no native processor registered for {name} ({digest})"))?;
        processor.admit(spec, &score.files)?;
        Ok(processor)
    }
}

type Sends = Vec<(u64, f32)>;

struct Fader {
    gain: Option<Arc<crate::automation::Lane>>,
    pan: Option<Arc<crate::automation::Lane>>,
    gate: Option<Arc<crate::automation::Lane>>,
    base: [f64; 2],
    law: crate::mixer::PanLaw,
}

impl Fader {
    fn track(score: &Score, id: &str) -> Option<Self> {
        let lanes = score.automation.get(id)?;
        if !lanes.contains_key(Strip::Gain.key()) && !lanes.contains_key(Strip::Pan.key()) {
            return None;
        }
        let row = &score.raw["tracks"][id];
        let control = |parameter: Strip| {
            let field = parameter.key();
            let base = row[field].as_f64().unwrap_or(parameter.scale().default);
            match score.rides.override_value("tracks", id, field) {
                Some(value) => (None, value),
                None => (lanes.get(field).cloned(), base),
            }
        };
        let (gain, g) = control(Strip::Gain);
        let (pan, p) = control(Strip::Pan);
        Some(Self {
            gain,
            pan,
            gate: None,
            base: [g, p],
            law: score.pan_law,
        })
    }

    fn send(score: &Score, id: &str, tap: &OutputTap) -> Option<Self> {
        let lane = if tap.kind == TapKind::Track {
            score
                .automation
                .get(id)
                .and_then(|lanes| lanes.get(&Mixer::Output(&tap.dst).key()))
        } else {
            None
        };
        if lane.is_none() && tap.gate.is_none() {
            return None;
        }
        let held = if tap.kind == TapKind::Track {
            score.rides.override_value("sends", id, &tap.dst)
        } else {
            None
        };
        Some(Self {
            gain: lane.filter(|_| held.is_none()).cloned(),
            pan: None,
            gate: tap.gate.clone(),
            base: [held.unwrap_or(tap.gain), 0.],
            law: score.pan_law,
        })
    }

    fn install(fader: Option<Self>, id: u64, remove: bool, edits: &mut Vec<Edit>) {
        if let Some(fader) = fader {
            edits.push(Edit::Insert {
                id,
                effect: Box::new(fader),
            });
        } else if remove {
            edits.push(Edit::Bypass { id });
        }
    }
}

impl Effect for Fader {
    fn tick(&mut self, position: u64, input: [f32; 2]) -> [f32; 2] {
        let mut gain = self
            .gain
            .as_ref()
            .and_then(|lane| lane.value(position))
            .unwrap_or(self.base[0]);
        if let Some(gate) = &self.gate {
            gain *= gate.value(position).unwrap_or(0.);
        }
        let pan = self
            .pan
            .as_ref()
            .and_then(|lane| lane.value(position))
            .unwrap_or(self.base[1]);
        let [l, r] = self.law.balance(pan);
        [input[0] * (gain * l) as f32, input[1] * (gain * r) as f32]
    }
    fn reset(&mut self) {}
}

pub struct Audio {
    pub engine: Engine,
    pub visits: Vec<[u64; 2]>,
    pub(super) play_clock: Option<crate::Clock>,
    pub repeat: bool,
    /// Playing the whole song and the silence after it.
    pub song: bool,
    revision: u64,
    next: u64,
    rate: u32,
    block: usize,
    pub(super) output: Output,
    graph: bool,
    registry: Registry,
    tracks: BTreeMap<String, (u64, u64)>,
    levels: BTreeMap<String, [f32; 2]>,
    dsp: BTreeMap<String, (u64, Option<Value>)>,
    fx_buses: BTreeMap<String, (u64, f32)>,
    routed: bool,
    taps: BTreeMap<(String, String, TapKind), (u64, [f32; 2])>,
    feeds: BTreeMap<String, (Sends, Sends)>,
    samplers: BTreeMap<String, (u64, [f32; 2])>,
    instruments: BTreeMap<String, (u64, Arc<dyn Processor>)>,
    instrument_buses: BTreeMap<String, u64>,
    device_overrides: BTreeMap<(u64, String), f64>,
    pact_notes: BTreeSet<String>,
    pact_buses: BTreeMap<String, Vec<PactSlot>>,
    plugin_ports: Arc<PluginPorts>,
    told: BTreeMap<String, TrackInfo>,
    offline: bool,
    racks: BTreeMap<String, Rack>,
    hits: BTreeMap<String, BTreeMap<String, u64>>,
    active: BTreeSet<u64>,
    /// The current engine graph retains disabled Playlist hits. A full
    /// install omits them, even if their preview rows remain cached.
    gated: bool,
    media: BTreeMap<String, u64>,
    swapped_media: BTreeMap<String, u64>,
    root: PathBuf,
    leases: tempfile::TempDir,
}

struct Rack {
    slots: Vec<u64>,
    patches: Vec<String>,
}

/// Generated clip IDs arrive in ordered runs, one per sampler. Seek on
/// the first hit of each run and walk the index until a gap or reorder.
fn clip_ids(clips: &BTreeMap<String, u64>) -> impl FnMut(&str) -> Option<u64> + '_ {
    use std::ops::Bound::{Included, Unbounded};
    let mut run = clips.range::<String, _>(..).peekable();
    move |key| {
        if run.peek().is_none_or(|(name, _)| name.as_str() != key) {
            run = clips.range::<str, _>((Included(key), Unbounded)).peekable();
        }
        run.next()
            .filter(|(name, _)| name.as_str() == key)
            .map(|(_, id)| *id)
    }
}

#[test]
fn clip_lookup_handles_ordered_runs_with_gaps_and_missing_hits() {
    let clips = BTreeMap::from([
        ("audio".to_owned(), 1),
        ("key.1".to_owned(), 2),
        ("key.2".to_owned(), 3),
        ("key.4".to_owned(), 4),
    ]);
    let mut find = clip_ids(&clips);
    for key in [
        "key.1", "key.2", "key.3", "key.4", "audio", "key.2", "key.2", "z",
    ] {
        assert_eq!(find(key), clips.get(key).copied());
    }
}

fn names(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

pub(crate) fn pact_time(score: &Score) -> Result<philoop_engine::pact::Tempo> {
    let [beats, unit] = song_meter(&score.raw);
    philoop_engine::pact::Tempo::new(score.clock.tempo_changes())?.with_meter(beats, unit)
}

pub(crate) fn song_meter(raw: &Value) -> [u32; 2] {
    let part = |i: usize, default: u32| {
        raw["meter"][i]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(default)
    };
    [part(0, 4), part(1, 4)]
}

/// The track a plugin on `id` is on, as PACT tells it: its kind, name,
/// colour and channels. A bus fed only by legacy sends is a return, and Master
/// is always there. The caller says where on the track the plugin sits.
pub(crate) fn track_info(score: &Score, id: &str) -> TrackInfo {
    let raw = &score.raw;
    let row = &raw["tracks"][id];
    let kind = if id == "backing" {
        TrackKind::Master
    } else if !raw["playlist"].is_object() {
        TrackKind::Unknown
    } else {
        match row["kind"].as_str() {
            Some("instrument") => TrackKind::Instrument,
            Some("audio") => TrackKind::Audio,
            Some("bus") => {
                let ids = score.track_ids();
                let fed = ids.iter().any(|t| {
                    let row = &raw["tracks"][*t];
                    row["output"] == id || row["outputs"].get(id).is_some()
                });
                let sent = ids
                    .iter()
                    .any(|t| crate::mixer::track_sends(raw, t).contains_key(id));
                if sent && !fed {
                    TrackKind::Return
                } else {
                    TrackKind::Bus
                }
            }
            _ => TrackKind::Unknown,
        }
    };
    let name = if id == "backing" {
        Some("Master".to_owned())
    } else {
        row["name"].as_str().map(str::to_owned)
    };
    let color = row["color"].as_str().and_then(|c| {
        let hex = c.strip_prefix('#').filter(|h| h.len() == 6)?;
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some([byte(0)?, byte(2)?, byte(4)?, 255])
    });
    TrackInfo {
        kind,
        location: TrackLocation::Unknown,
        name,
        color,
        channels: Some(2),
    }
}

fn instruments_of<'a>(raw: &'a Value, id: &'a str) -> Vec<&'a str> {
    let mut list: Vec<&str> = names(&raw["tracks"][id]["instruments"]).collect();
    if raw["playlist"].is_object() && id != "backing" && raw["instruments"].get(id).is_some() {
        list.push(id);
    }
    list
}

fn same_patch_topology(old: &Value, new: &Value) -> bool {
    if old["graph"]["outputs"] != new["graph"]["outputs"] {
        return false;
    }
    let (Some(a), Some(b)) = (
        old["graph"]["nodes"].as_object(),
        new["graph"]["nodes"].as_object(),
    ) else {
        return false;
    };
    a.len() == b.len()
        && a.iter().all(|(k, ov)| {
            b.get(k).is_some_and(|nv| {
                ov == nv
                    || (ov["op"] == "control"
                        && nv["op"] == "control"
                        && ov.get("curve").is_none()
                        && nv.get("curve").is_none())
            })
        })
}

fn mix_automation(score: &Score, id: &str, fx: &str) -> Result<Option<Box<Patch>>> {
    score
        .wet_controls(id, fx, None)
        .map(|nodes| {
            let graph = serde_json::json!({"nodes":nodes,"outputs":["kw"]});
            Patch::new(graph, score.rate, score.horizon()).map(Box::new)
        })
        .transpose()
}

pub(crate) fn patch(spec: &Value, score: &Score) -> Result<Box<Patch>> {
    prepare_patch(spec, score, None)
}

fn prepare_patch(spec: &Value, score: &Score, device: Option<(&str, &str)>) -> Result<Box<Patch>> {
    ensure!(
        spec.get("inputs")
            .is_none_or(|p| p.as_object().is_some_and(|m| m.is_empty()))
            && spec.get("edits").is_none()
            && spec.get("input_gaps").is_none(),
        "unsupported patch routing, edits or input gaps"
    );
    let mut graph = spec["graph"].clone();
    if let Some((kind, id)) = device {
        score.automate_patch(&mut graph, kind, id);
    }
    Ok(Box::new(Patch::new(graph, score.rate, score.horizon())?))
}

impl Audio {
    fn insert_pact(
        &mut self,
        score: &Score,
        track: &str,
        key: &str,
        bus: u64,
        location: TrackLocation,
    ) -> Result<Box<dyn Effect>> {
        let slot = PactSlot {
            key: key.into(),
            bus,
            location,
        };
        let (bundle, pin) = self.load_pact_bundle(score, &score.raw[slot.kind()][key])?;
        let info = track_info(score, track);
        let (effect, port) = self.open_pact(score, &slot, &bundle, info.clone())?;
        if let Some(port) = port {
            slot.connect(&mut self.plugin_ports, pin, port);
        }
        self.told.insert(track.into(), info);
        self.pact_buses.entry(track.into()).or_default().push(slot);
        Ok(effect)
    }

    fn open_pact(
        &mut self,
        score: &Score,
        slot: &PactSlot,
        bundle: &PluginBundle,
        track: TrackInfo,
    ) -> Result<(Box<dyn Effect>, Option<EditorFeedback>)> {
        let host = HostInfo {
            time: pact_time(score)?,
            offline: self.offline,
            playing: true,
            track: Some(TrackInfo {
                location: slot.location,
                ..track
            }),
        };
        let editor = !self.offline && bundle.editor.is_some();
        let spec = &score.raw[slot.kind()][&slot.key];
        let (state, params) = (spec.get("state"), spec.get("params"));
        let automation = score.device_automation(slot.kind(), &slot.key, score.horizon());
        if slot.location == TrackLocation::Instrument {
            let events = self.pact_timeline_events(score, &slot.key, spec)?;
            let mut inst = PactInstrument::open_automated(
                bundle,
                score.rate,
                events,
                state,
                params,
                host,
                &automation,
            )?;
            let port = editor.then(|| inst.connect_editor());
            Ok((Box::new(inst), port))
        } else {
            let mut fx = PactEffect::open(bundle, score.rate, state, params, host, false)?
                .with_automation(&automation)?;
            let port = editor.then(|| fx.connect_editor());
            Ok((Box::new(fx), port))
        }
    }

    fn load_pact_bundle<'a>(
        &self,
        score: &'a Score,
        spec: &Value,
    ) -> Result<(PluginBundle, &'a str)> {
        let name = spec["files"]["bundle"]
            .as_str()
            .context("expected PACT bundle path")?;
        let expected = score.files[name]
            .as_str()
            .with_context(|| format!("unverified PACT bundle pin for {name}"))?;
        let source = self.root.join(name).canonicalize()?;
        ensure!(
            source.starts_with(&self.root),
            "PACT bundle escapes workspace"
        );
        Ok((
            philoop_engine::pact::load_pinned(&source, expected)?,
            expected,
        ))
    }

    fn pact_timeline_events(
        &mut self,
        score: &Score,
        instrument_key: &str,
        spec: &Value,
    ) -> Result<Vec<philoop_engine::pact::TimelineEvent>> {
        use philoop_engine::pact::{spec::Event, TimelineEvent};
        let mut events = if let Some(raw) = spec.get("events") {
            philoop_engine::pact::parse_midi_events(raw)?
        } else {
            Vec::new()
        };
        let mut next_nid = 1i32;
        if let Some(notes) = score.raw["notes"].as_object() {
            for (key, v) in notes {
                if v["instrument"].as_str() != Some(instrument_key) {
                    continue;
                }
                self.pact_notes.insert(key.clone());
                let [start, stop] = score.span(&v["span"])?;
                let pitch = v["pitch"].as_u64().context("note pitch")? as u8;
                let velocity = v["velocity"].as_u64().context("note velocity")? as u8;
                let release = v["release"].as_u64().unwrap_or(0) as u8;
                let channel = v["channel"].as_u64().unwrap_or(0) as u8;
                let note_id = next_nid;
                next_nid = next_nid.saturating_add(1);
                events.push(TimelineEvent {
                    frame: start,
                    event: Event::NoteOn {
                        frame: 0,
                        channel,
                        key: pitch,
                        note_id,
                        velocity: f64::from(velocity) / 127.0,
                    },
                });
                if stop < score.horizon() {
                    events.push(TimelineEvent {
                        frame: stop,
                        event: Event::NoteOff {
                            frame: 0,
                            channel,
                            key: pitch,
                            note_id,
                            velocity: f64::from(release) / 127.0,
                        },
                    });
                }
            }
        }
        philoop_engine::pact::sort_timeline_events(&mut events);
        Ok(events)
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    fn bus(&mut self, parent: Option<u64>, level: [f32; 2], edits: &mut Vec<Edit>) -> u64 {
        let id = self.id();
        edits.push(Edit::Bus { id, parent, level });
        id
    }
    fn media(&mut self, score: &Score, name: &str) -> Result<u64> {
        if let Some(id) = self.media.get(name) {
            return Ok(*id);
        }
        let id = self.id();
        // SAFETY: Stage and hash the same bytes. A replacement of the source path
        //   after import cannot change the engine's read-only copy.
        let source = self.root.join(name).canonicalize()?;
        ensure!(source.starts_with(&self.root), "input escapes workspace");
        let path = self.leases.path().join(format!("{id}.wav"));
        let mut file = File::open(source)?;
        let mut out = File::create(&path)?;
        let mut digest = Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        drop(out);
        ensure!(
            score.files[name] == format!("{:x}", digest.finalize()),
            "workspace input changed: {name}"
        );
        self.engine
            .wav(id, &path)
            .with_context(|| format!("take {name}"))?;
        self.media.insert(name.into(), id);
        Ok(id)
    }
    fn media_swapped(&mut self, score: &Score, name: &str) -> Result<u64> {
        if let Some(&id) = self.swapped_media.get(name) {
            return Ok(id);
        }
        let orig = self.media(score, name)?;
        let staged = self.leases.path().join(format!("{orig}.wav"));
        let mut wave = philoop_engine::Wave::open(&staged)?;
        if wave.channels == 1 {
            self.swapped_media.insert(name.into(), orig);
            return Ok(orig);
        }
        let id = self.id();
        let path = self.leases.path().join(format!("{id}.wav"));
        let mut wav = crate::workspace::Wav::new(
            std::io::BufWriter::new(File::create(&path)?),
            wave.rate.try_into().context("sample rate")?,
        )?;
        let mut block = Vec::new();
        for start in (0..wave.frames).step_by(65536) {
            let samples = wave.read(start, (start + 65536).min(wave.frames))?;
            block.clear();
            block.extend(samples.as_chunks::<2>().0.iter().map(|&[l, r]| [r, l]));
            wav.write(&block)?;
        }
        wav.finish()?;
        self.engine
            .wav(id, &path)
            .with_context(|| format!("take {name}"))?;
        self.swapped_media.insert(name.into(), id);
        Ok(id)
    }
    fn sample_source(&mut self, score: &Score, name: &str, params: &Value) -> Result<Source> {
        let speed = match params.get("speed") {
            Some(value) => value.as_f64().context("invalid sample speed")?,
            None => 1.,
        };
        let media = if params["sampler_swap"] == true {
            self.media_swapped(score, name)?
        } else {
            self.media(score, name)?
        };
        Ok(if speed == 1. {
            Source::Media(media)
        } else {
            Source::Varispeed { media, speed }
        })
    }
    fn sample(
        &mut self,
        score: &Score,
        spec: &Value,
        bus: u64,
        level: f64,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let p = &spec["params"];
        ensure!(p.get("slices").is_none(), "unsupported sample slices");
        ensure!(
            spec.get("automation").is_none(),
            "unsupported sample automation"
        );
        let source = self.sample_source(
            score,
            spec["files"]["audio"].as_str().context("sample file")?,
            p,
        )?;
        let start = p["start"].as_u64().unwrap_or(0);
        if start < score.horizon() {
            edits.push(Edit::Put(Hit {
                id: self.id(),
                bus,
                start,
                stop: score.horizon(),
                offset: p["offset"].as_u64().unwrap_or(0),
                fade_in: 0,
                fade_out: 0,
                release: 0,
                level: [(level * p["gain"].as_f64().unwrap_or(1.)) as f32; 2],
                source,
            }));
        }
        Ok(())
    }
    pub fn reference(
        rate: u32,
        root: &Path,
        block: usize,
        output: Output,
        stop: Stop,
    ) -> Result<Self> {
        Ok(Self {
            engine: Engine::with_stop(rate, block, output, stop)?,
            visits: vec![],
            play_clock: None,
            repeat: false,
            song: false,
            revision: 0,
            next: 0,
            rate,
            block,
            output,
            graph: false,
            registry: Registry::default(),
            tracks: BTreeMap::new(),
            levels: BTreeMap::new(),
            dsp: BTreeMap::new(),
            fx_buses: BTreeMap::new(),
            routed: false,
            taps: BTreeMap::new(),
            feeds: BTreeMap::new(),
            samplers: BTreeMap::new(),
            instruments: BTreeMap::new(),
            instrument_buses: BTreeMap::new(),
            device_overrides: BTreeMap::new(),
            pact_notes: BTreeSet::new(),
            pact_buses: BTreeMap::new(),
            plugin_ports: Arc::default(),
            told: BTreeMap::new(),
            offline: false,
            racks: BTreeMap::new(),
            hits: BTreeMap::new(),
            active: BTreeSet::new(),
            gated: false,
            media: BTreeMap::new(),
            swapped_media: BTreeMap::new(),
            root: root.to_owned(),
            leases: tempfile::tempdir()?,
        })
    }
    pub fn prepared(&self) -> bool {
        self.graph
    }
    /// Whether a graph at this block size on this output can play here.
    pub fn plays(&self, block: usize, output: Output) -> bool {
        (self.block, self.output) == (block, output)
    }
    pub fn rate(&self) -> u32 {
        self.rate
    }
    pub fn plugin_feedback(&self) -> PluginFeedback {
        PluginFeedback(Some(self.plugin_ports.clone()))
    }
    /// What each track played after its fader since the last call.
    pub fn levels(&mut self) -> Levels {
        let peaks = self.engine.peaks();
        let read = |bus: &u64| peaks.get(bus).copied().unwrap_or_default();
        Levels {
            tracks: self
                .tracks
                .iter()
                .map(|(id, (fader, _))| (id.clone(), read(fader)))
                .collect(),
        }
    }
    pub fn prepare(
        score: &Score,
        root: &Path,
        block: usize,
        output: Output,
        registry: Registry,
        stop: Stop,
        version: u64,
    ) -> Result<Self> {
        Self::prepare_route(
            score,
            root,
            (block, output),
            registry,
            stop,
            version,
            None,
            false,
        )
    }
    /// A requested stem has one destination bus: a track and everything
    /// that feeds it, or Master's own sources. Allocate no unrelated
    /// processors or sum tree, and preserve the score's original solo state.
    /// `offline` renders for a file, an export or a stem, and PACT plugins
    /// hear it. Playback and the renders that check it play in real time.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_route(
        score: &Score,
        root: &Path,
        (block, output): (usize, Output),
        registry: Registry,
        stop: Stop,
        version: u64,
        stem: Option<(&str, bool)>,
        offline: bool,
    ) -> Result<Self> {
        let mut a = Self::reference(score.rate, root, block, output, stop)?;
        a.registry = registry;
        a.offline = offline;
        let cache = !offline
            && stem.is_none()
            && (!score.gated.is_empty()
                || score
                    .muted_clips
                    .iter()
                    .any(|id| score.raw["clips"][id]["mute"] != true)
                    && crate::playlist::preview::can_fast_lane(&score.raw));
        if cache {
            let mut disabled = Vec::new();
            let admission = a
                .build(score, stem, Some(&mut disabled))
                .and_then(|edits| a.engine.submit_gated(0, version, edits, disabled));
            if admission.is_ok() {
                a.gated = true;
            } else {
                a.install(score, a.registry.clone(), version)?;
            }
        } else {
            let edits = a.build(score, stem, None)?;
            a.engine.submit(0, version, edits)?;
        }
        a.revision = version;
        a.graph = true;
        Ok(a)
    }
    /// Build the song's graph again on the running output and swap it in at
    /// the next block, for a change the running graph cannot take, such as
    /// new routing, processors or media. Like FL Studio, the song plays on
    /// from where it is. Its instruments strike the notes sounding there and
    /// its effects start fresh. Media already loaded stays loaded.
    pub fn rebuild(&mut self, score: &Score, version: u64) -> Result<()> {
        ensure!(self.prepared(), "prepare playback first");
        let registry = self.registry.clone();
        self.install(score, registry, version)
    }
    /// Build the song's graph on this output, which stays open, in place of
    /// whatever it holds: a dry reference or the song as it was. Like a DAW,
    /// Play then starts without opening the output.
    pub fn install(&mut self, score: &Score, registry: Registry, version: u64) -> Result<()> {
        ensure!(
            score.rate == self.rate,
            "The sample rate changed. Press Space to hear the song again."
        );
        let kept = std::mem::replace(&mut self.registry, registry);
        let installed = self.swap(|a| a.build(score, None, None), version, Some(score));
        match installed {
            Ok(()) => self.graph = true,
            Err(_) => self.registry = kept,
        }
        installed
    }
    /// Let go of the graph and keep the output open and silent.
    pub fn clear(&mut self, version: u64) -> Result<()> {
        self.swap(|_| Ok(vec![]), version, None)?;
        self.play_clock = None;
        self.graph = false;
        Ok(())
    }
    /// Swap in the graph `build` makes, with its maps. Atomic: on an error
    /// the running graph and its maps stay.
    fn swap(
        &mut self,
        build: impl FnOnce(&mut Self) -> Result<Vec<Edit>>,
        version: u64,
        score: Option<&Score>,
    ) -> Result<()> {
        let running = (
            std::mem::take(&mut self.tracks),
            std::mem::take(&mut self.levels),
            std::mem::take(&mut self.dsp),
            std::mem::take(&mut self.fx_buses),
            std::mem::take(&mut self.taps),
            std::mem::take(&mut self.feeds),
            std::mem::take(&mut self.samplers),
            std::mem::take(&mut self.instruments),
            std::mem::take(&mut self.instrument_buses),
            std::mem::take(&mut self.device_overrides),
            std::mem::take(&mut self.pact_notes),
            std::mem::take(&mut self.racks),
            std::mem::take(&mut self.active),
            self.routed,
            std::mem::take(&mut self.pact_buses),
            std::mem::take(&mut self.plugin_ports),
            std::mem::take(&mut self.told),
        );
        self.routed = false;
        let built = build(self).and_then(|edits| self.publish(score, version, edits, true));
        if let Err(error) = built {
            (
                self.tracks,
                self.levels,
                self.dsp,
                self.fx_buses,
                self.taps,
                self.feeds,
                self.samplers,
                self.instruments,
                self.instrument_buses,
                self.device_overrides,
                self.pact_notes,
                self.racks,
                self.active,
                self.routed,
                self.pact_buses,
                self.plugin_ports,
                self.told,
            ) = running;
            return Err(error);
        }
        self.gated = false;
        self.revision = version;
        Ok(())
    }
    /// A tempo revision changes the source schedule, route and playhead at
    /// the same output boundary. The writer converts exact beats at the
    /// render head, including any blocks already queued for the device.
    fn publish(
        &mut self,
        score: Option<&Score>,
        version: u64,
        edits: Vec<Edit>,
        replace: bool,
    ) -> Result<()> {
        let base = self.revision;
        self.schedule(score, |engine, tempo| {
            engine.revise(base, version, edits, replace, tempo)
        })
    }

    fn schedule(
        &mut self,
        score: Option<&Score>,
        send: impl FnOnce(&mut Engine, Option<philoop_engine::session::Tempo<'_>>) -> Result<()>,
    ) -> Result<()> {
        let Some((clock, score)) = self
            .play_clock
            .as_ref()
            .zip(score)
            .filter(|(clock, score)| !clock.same_tempo(&score.clock))
        else {
            return send(&mut self.engine, None);
        };
        let horizon = score.horizon();
        let at = |frame| Ok(clock.follow(frame, &score.clock)?.min(horizon - 1));
        let visits = if self.song {
            vec![[0, horizon]]
        } else {
            self.visits
                .iter()
                .map(|&[a, b]| {
                    let a = at(a)?;
                    Ok([a, at(b)?.max(a + 1)])
                })
                .collect::<Result<Vec<_>>>()?
        };
        let tempo = philoop_engine::session::Tempo {
            visits: visits.clone().into(),
            wrap: self.song.then_some(score.frames),
            frame: &at,
        };
        send(&mut self.engine, Some(tempo))?;
        self.play_clock = Some(score.clock.clone());
        self.visits = visits;
        Ok(())
    }
    fn build(
        &mut self,
        score: &Score,
        stem: Option<(&str, bool)>,
        mut disabled: Option<&mut Vec<u64>>,
    ) -> Result<Vec<Edit>> {
        let raw = &score.raw;
        ensure!(
            score.output == "score/mix",
            "downstream output {} has no native routing",
            score.output
        );
        score.validate_layout()?;
        let playlist = raw["playlist"].is_object();
        let routed = score.routed();
        let routes = crate::mixer::Routes::read(raw);
        let stem = stem.filter(|&(id, pre)| !(id == "backing" && !pre));
        let registry = self.registry.clone();
        let a = self;
        let mut edits = vec![];
        let mut tracks = score.track_ids();
        if let Some((id, _)) = stem {
            ensure!(tracks.contains(id), "unknown track {id}");
            let feeding = if id == "backing" {
                BTreeSet::from(["backing".to_owned()])
            } else {
                routes.upstream([id])
            };
            tracks.retain(|t| feeding.contains(*t));
        }
        a.routed = stem.is_none() && routed;
        let dsp_buses = if playlist {
            tracks.len()
        } else {
            tracks
                .iter()
                .filter(|id| crate::mixer::has_strip_dsp(&raw["tracks"][**id]))
                .count()
        };
        let used = tracks.len() * 2
            + dsp_buses
            + tracks
                .iter()
                .map(|id| {
                    score.active_effects(id).len()
                        + instruments_of(raw, id).len()
                        + usize::from(raw["playlist"]["samplers"].get(*id).is_some())
                        + if routed {
                            score.output_taps(id).len()
                        } else {
                            0
                        }
                })
                .sum::<usize>();
        let reserve = if stem.is_none() && playlist && tracks.len() <= 200 {
            (philoop_engine::session::MAX_BUSES.saturating_sub(used) / tracks.len()).min(3)
        } else {
            0
        };
        if let Some((id, pre)) = stem.filter(|_| !routed || tracks.len() == 1) {
            let bus = a.chain(score, &registry, id, None, pre, reserve, &mut edits)?;
            a.sources(score, &registry, id, bus, &mut edits)?;
        } else if let Some((id, pre)) = stem {
            for track in routes
                .order()?
                .iter()
                .filter(|t| tracks.contains(t.as_str()))
            {
                if track != id {
                    a.taps(score, track, &mut edits);
                }
                let bus = a.chain(
                    score,
                    &registry,
                    track,
                    None,
                    track == id && pre,
                    reserve,
                    &mut edits,
                )?;
                if track != id {
                    a.route(score, track, &mut edits);
                }
                a.sources(score, &registry, track, bus, &mut edits)?;
            }
        } else if routed {
            for id in &routes.order()? {
                if id != "backing" {
                    a.taps(score, id, &mut edits);
                }
                let bus = a.chain(score, &registry, id, None, false, reserve, &mut edits)?;
                if id != "backing" {
                    a.route(score, id, &mut edits);
                }
                a.sources(score, &registry, id, bus, &mut edits)?;
            }
        } else {
            let master = a.chain(
                score, &registry, "backing", None, false, reserve, &mut edits,
            )?;
            let ids: Vec<_> = tracks.into_iter().filter(|id| *id != "backing").collect();
            let mut tree = vec![(0, ids.len(), master)];
            while let Some((start, len, parent)) = tree.pop() {
                if len == 0 {
                    continue;
                }
                if len > 1 {
                    let split = len.next_power_of_two() / 2;
                    let root = a.bus(Some(parent), [1.; 2], &mut edits);
                    tree.push((start + split, len - split, root));
                    tree.push((start, split, root));
                    continue;
                }
                let id = ids[start];
                let bus = a.chain(
                    score,
                    &registry,
                    id,
                    Some(parent),
                    false,
                    reserve,
                    &mut edits,
                )?;
                a.sources(score, &registry, id, bus, &mut edits)?;
            }
            a.sources(score, &registry, "backing", master, &mut edits)?;
        }
        if stem.is_none() {
            let faders = a.tracks.values().map(|(fader, _)| *fader);
            edits.extend(faders.map(|id| Edit::Meter { id }));
        }
        for kind in ["clips", "notes"] {
            for id in raw[kind].as_object().into_iter().flat_map(|m| m.keys()) {
                let muted =
                    kind == "clips" && (score.muted_clips.contains(id) || score.gated_clip(id));
                if kind == "clips"
                    && (muted && (disabled.is_none() || raw[kind][id]["mute"] == true)
                        || !a
                            .tracks
                            .contains_key(raw[kind][id]["track"].as_str().unwrap_or("backing")))
                {
                    continue;
                }
                if kind == "notes" && !a.direct_voice(score, id)? {
                    continue;
                }
                let hit = a.hit(score, kind, id)?;
                if let Some(ids) = disabled.as_mut().filter(|_| muted) {
                    ids.push(hit.id);
                }
                a.active.insert(hit.id);
                edits.push(Edit::Put(hit));
            }
        }
        a.device_overrides = a.device_gestures(score, &mut edits);
        Ok(edits)
    }
    fn device_gestures(
        &self,
        score: &Score,
        edits: &mut Vec<Edit>,
    ) -> BTreeMap<(u64, String), f64> {
        let mut next = BTreeMap::new();
        let prior = edits.len();
        let mut gather = |kind: &str, id: &str, bus| {
            for (key, value) in score.rides.overrides(kind, id) {
                let control = (bus, key.to_owned());
                if self.device_overrides.get(&control) != Some(&value)
                    || edits[..prior]
                        .iter()
                        .any(|edit| matches!(edit, Edit::Insert { id, .. } if *id == bus))
                {
                    edits.push(Edit::ControlOverride {
                        id: bus,
                        name: key.to_owned(),
                        value: Some(value),
                    });
                }
                next.insert(control, value);
            }
        };
        for (id, &bus) in &self.instrument_buses {
            gather("instruments", id, bus);
        }
        for (id, &(bus, _)) in &self.fx_buses {
            gather("effects", id, bus);
        }
        for key in self
            .device_overrides
            .keys()
            .filter(|key| !next.contains_key(*key))
        {
            edits.push(Edit::ControlOverride {
                id: key.0,
                name: key.1.clone(),
                value: None,
            });
        }
        next
    }
    fn tap_level(
        score: &Score,
        id: &str,
        dst: &str,
        base: f64,
        pre: bool,
        automated: bool,
    ) -> [f32; 2] {
        if automated {
            return if pre && score.silent(id) {
                [0.; 2]
            } else {
                [1.; 2]
            };
        }
        let gain = if pre {
            score.pre_send_gain(id, dst, base)
        } else {
            score.effective_send_gain(id, dst, base)
        };
        [gain; 2]
    }
    fn taps(&mut self, score: &Score, id: &str, edits: &mut Vec<Edit>) {
        for output in score.output_taps(id) {
            let Some(&(_, top)) = self.tracks.get(&output.dst) else {
                continue;
            };
            let automation = Fader::send(score, id, &output);
            let level = Self::tap_level(
                score,
                id,
                &output.dst,
                output.gain,
                output.pre,
                automation.is_some(),
            );
            let tap = self.bus(Some(top), level, edits);
            Fader::install(automation, tap, false, edits);
            self.taps
                .insert((id.to_owned(), output.dst, output.kind), (tap, level));
        }
    }
    fn feeds(&self, score: &Score, id: &str) -> (Sends, Sends) {
        let mut post = vec![];
        if let Some(&(_, top)) = score.parallel_dry(id).and_then(|dst| self.tracks.get(dst)) {
            post.push((top, 1.0));
        }
        let mut pre = vec![];
        for output in score.output_taps(id) {
            if let Some(&(tap, _)) = self.taps.get(&(id.to_owned(), output.dst, output.kind)) {
                if output.pre {
                    pre.push((tap, 1.0));
                } else {
                    post.push((tap, 1.0));
                }
            }
        }
        (post, pre)
    }
    fn stem_sends(fader: u64, pre: &Sends) -> Option<Sends> {
        (!pre.is_empty()).then(|| [(fader, 1.0)].into_iter().chain(pre.clone()).collect())
    }
    fn route(&mut self, score: &Score, id: &str, edits: &mut Vec<Edit>) {
        let (post, pre) = self.feeds(score, id);
        let (fader, _) = self.tracks[id];
        edits.push(Edit::Sends {
            id: fader,
            sends: Some(post.clone()),
        });
        if !pre.is_empty() {
            edits.push(Edit::Sends {
                id: self.dsp[id].0,
                sends: Self::stem_sends(fader, &pre),
            });
        }
        self.feeds.insert(id.into(), (post, pre));
    }
    #[allow(clippy::too_many_arguments)]
    fn chain(
        &mut self,
        score: &Score,
        registry: &Registry,
        id: &str,
        parent: Option<u64>,
        pre: bool,
        reserve: usize,
        edits: &mut Vec<Edit>,
    ) -> Result<u64> {
        let raw = &score.raw;
        let automation = if pre { None } else { Fader::track(score, id) };
        let levels = if pre {
            [1.; 2]
        } else {
            self.trim(score, id, automation.is_some())
        };
        self.levels.insert(id.to_string(), levels);
        let fader = self.bus(parent, levels, edits);
        Fader::install(automation, fader, false, edits);
        let mut bus = fader;
        let dsp_spec = score.strip_patch(id);
        let has_dsp_bus = raw["playlist"].is_object() || dsp_spec.is_some();
        if has_dsp_bus {
            bus = self.bus(Some(bus), [1.; 2], edits);
            if let Some(spec) = &dsp_spec {
                edits.push(Edit::Insert {
                    id: bus,
                    effect: patch(spec, score).with_context(|| format!("track {id} dsp"))?,
                });
            }
            self.dsp.insert(id.to_owned(), (bus, dsp_spec));
        }
        let fx_on = score.rack_enabled(id);
        let patches = score
            .active_effects(id)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let movable = raw["playlist"].is_object()
            && patches.iter().all(|id| raw["effects"][id]["op"] == "patch");
        let mut slots = if has_dsp_bus { vec![] } else { vec![fader] };
        if movable {
            for _ in 0..reserve {
                bus = self.bus(Some(bus), [1.; 2], edits);
                slots.push(bus);
            }
        }
        for key in patches.iter().rev().map(String::as_str) {
            if !fx_on && !movable {
                continue;
            }
            let spec = &raw["effects"][key];
            bus = self.bus(Some(bus), [1.; 2], edits);
            slots.push(bus);
            let mix = if fx_on { score.fx_mix(key) } else { 1.0 };
            if let Some(patch) = mix_automation(score, id, key)? {
                edits.push(Edit::MixAutomation {
                    id: bus,
                    patch: Some(patch),
                });
            }
            self.fx_buses.insert(key.to_owned(), (bus, mix));
            if mix != 1.0 {
                edits.push(Edit::Mix {
                    id: bus,
                    mix,
                    ramp: 0,
                });
            }
            let effect: Box<dyn Effect> = match spec["op"].as_str() {
                Some("mix") => {
                    ensure!(
                        spec.get("automation").is_none(),
                        "effect {key}: automated mix"
                    );
                    let gain = spec["params"]["audio"].as_f64().unwrap_or(1.);
                    let graph = crate::arrange::gain_graph([gain.into(), gain.into()]);
                    Box::new(Patch::new(graph, score.rate, score.horizon())?)
                }
                Some("native") => registry
                    .find(score, spec)
                    .and_then(|p| p.insert(spec, score.rate, score.horizon()))
                    .with_context(|| format!("effect {key}"))?
                    .context("missing insert")?,
                Some("patch") => {
                    let mut p = prepare_patch(spec, score, Some(("effects", key)))
                        .with_context(|| format!("effect {key}"))?;
                    if !fx_on {
                        p.bypass();
                    }
                    p
                }
                Some("pact") => self
                    .insert_pact(score, id, key, bus, TrackLocation::PreFader)
                    .with_context(|| format!("effect {key}"))?,
                _ => bail!("effect {key}: unsupported {}", spec["op"]),
            };
            edits.push(Edit::Insert { id: bus, effect });
        }
        if movable {
            slots.reverse();
            self.racks.insert(id.into(), Rack { slots, patches });
        }
        self.tracks.insert(id.into(), (fader, bus));
        Ok(bus)
    }
    fn sources(
        &mut self,
        score: &Score,
        registry: &Registry,
        id: &str,
        bus: u64,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let raw = &score.raw;
        for key in instruments_of(raw, id) {
            self.instrument(score, registry, id, key, bus, edits)?;
        }
        if raw["playlist"]["samplers"].get(id).is_some() {
            let level = score.sampler_level(id);
            let sampler = self.bus(Some(bus), level, edits);
            if raw["playlist"]["samplers"][id]["swap_stereo"] == true {
                edits.push(Edit::Insert {
                    id: sampler,
                    effect: patch(&crate::mixer::swap_stereo_patch(), score)
                        .with_context(|| format!("sampler {id} swap"))?,
                });
            }
            self.samplers.insert(id.into(), (sampler, level));
        }
        if id != "backing" {
            return Ok(());
        }
        let backing = &score.backing;
        match backing["op"].as_str() {
            Some("patch") => {
                let level = raw["backing_gain"].as_f64().unwrap_or(1.) as f32;
                let id = self.bus(Some(bus), [level; 2], edits);
                edits.push(Edit::Insert {
                    id,
                    effect: patch(backing, score).context("backing patch")?,
                });
            }
            Some("sample") => self
                .sample(
                    score,
                    backing,
                    bus,
                    raw["backing_gain"].as_f64().unwrap_or(1.),
                    edits,
                )
                .context("backing sample")?,
            _ => bail!("unsupported backing {}", backing["op"]),
        }
        Ok(())
    }
    fn instrument(
        &mut self,
        score: &Score,
        registry: &Registry,
        track: &str,
        key: &str,
        bus: u64,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let spec = &score.raw["instruments"][key];
        let dest = self.bus(Some(bus), [1.; 2], edits);
        match spec["op"].as_str() {
            Some("patch") => {
                edits.push(Edit::Insert {
                    id: dest,
                    effect: prepare_patch(spec, score, Some(("instruments", key)))
                        .with_context(|| format!("instrument {key}"))?,
                });
                self.instrument_buses.insert(key.into(), dest);
            }
            Some("native") => {
                ensure!(
                    spec.get("events")
                        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
                    "instrument {key}: explicit events need an event-stream processor"
                );
                let p = registry
                    .find(score, spec)
                    .with_context(|| format!("instrument {key}"))?;
                if let Some(effect) = p
                    .effect(spec, score.rate, score.horizon())
                    .with_context(|| format!("instrument {key}"))?
                {
                    edits.push(Edit::Insert { id: dest, effect })
                }
                self.instruments.insert(key.into(), (dest, p));
            }
            Some("sample") => self
                .sample(score, spec, dest, 1., edits)
                .with_context(|| format!("instrument {key}"))?,
            Some("pact") => {
                let effect = self
                    .insert_pact(score, track, key, dest, TrackLocation::Instrument)
                    .with_context(|| format!("instrument {key}"))?;
                edits.push(Edit::Insert { id: dest, effect });
                self.instrument_buses.insert(key.into(), dest);
            }
            _ => bail!("instrument {key}: unsupported {}", spec["op"]),
        }
        Ok(())
    }
    fn direct_voice(&self, score: &Score, key: &str) -> Result<bool> {
        let inst = score.raw["notes"][key]["instrument"]
            .as_str()
            .context("note instrument")?;
        Ok(self.instruments.contains_key(inst))
    }
    fn hit(&mut self, score: &Score, kind: &str, key: &str) -> Result<Hit> {
        self.build_hit(score, kind, key)
            .with_context(|| format!("{kind} {key}"))
    }
    pub(super) fn clip_stop(frames: u64, horizon: u64, end: u64, sampler_stop: u64) -> u64 {
        if end >= frames {
            sampler_stop.min(horizon).max(end)
        } else {
            end
        }
    }

    pub(super) fn clip_lookup(&self) -> impl FnMut(&str) -> Option<u64> + '_ {
        let mut lookup = self.hits.get("clips").map(clip_ids);
        move |key| lookup.as_mut().and_then(|find| find(key))
    }

    pub(super) fn active_clip(&self, key: &str) -> bool {
        self.hits
            .get("clips")
            .and_then(|ids| ids.get(key))
            .is_some_and(|id| self.active.contains(id))
    }

    pub(super) fn retains_gates(&self) -> bool {
        self.gated
    }

    /// Change Playlist audibility without rebuilding or copying any media.
    /// A false result requests ordinary expansion for a previously omitted hit.
    pub(super) fn gates(
        &mut self,
        score: &Score,
        version: u64,
        gated: &BTreeSet<String>,
        muted: &BTreeSet<String>,
    ) -> Result<bool> {
        if !score.gated.is_empty() && !self.gated
            || score
                .muted_clips
                .difference(muted)
                .any(|id| !self.active_clip(id))
        {
            return Ok(false);
        }
        let mut disabled = Vec::new();
        {
            let mut lookup = self.clip_lookup();
            for placement in gated {
                let prefix = crate::playlist::occurrence_id(placement, "");
                for notes in score.sampler_notes.values() {
                    for (id, _) in notes
                        .range(prefix.clone()..)
                        .take_while(|(id, _)| id.starts_with(&prefix))
                    {
                        let Some(hit) = lookup(id) else {
                            return Ok(false);
                        };
                        disabled.push(hit);
                    }
                }
            }
            for id in muted {
                if let Some(hit) = lookup(id).filter(|hit| self.active.contains(hit)) {
                    disabled.push(hit);
                }
            }
        }
        let retained = !disabled.is_empty() || !gated.is_empty();
        self.engine.gates(self.revision, version, disabled)?;
        self.gated = retained;
        self.revision = version;
        Ok(true)
    }

    /// Move scheduled hits without cloning their media or rebuilding routing.
    pub(super) fn retime(
        &mut self,
        score: &Score,
        version: u64,
        edits: Vec<crate::playlist::timing::Span>,
    ) -> Result<()> {
        let base = self.revision;
        self.schedule(Some(score), |engine, tempo| {
            engine.retime(base, version, edits, tempo)
        })?;
        self.revision = version;
        Ok(())
    }

    fn build_hit(&mut self, score: &Score, kind: &str, key: &str) -> Result<Hit> {
        let v = &score.raw[kind][key];
        let id = *self
            .hits
            .entry(kind.into())
            .or_default()
            .entry(key.into())
            .or_insert_with(|| {
                self.next += 1;
                self.next
            });
        if kind == "clips" {
            let live = score.live_clip(key, v);
            let v = live.as_ref();
            let clip = score.clip(v)?;
            let (bus, stop) = if v["sampler"] == true {
                let bus = self.samplers.get(clip.track).context("unknown Sampler")?.0;
                let stop = Self::clip_stop(
                    score.frames,
                    score.horizon(),
                    clip.span[1],
                    v["sampler_stop"].as_u64().unwrap_or(clip.span[1]),
                );
                (bus, stop)
            } else {
                (
                    self.tracks.get(clip.track).context("unknown track")?.1,
                    clip.span[1],
                )
            };
            Ok(Hit {
                id,
                bus,
                start: clip.span[0],
                stop,
                offset: clip.offset,
                fade_in: clip.fades[0],
                fade_out: clip.fades[1],
                release: stop - clip.span[1],
                level: clip
                    .balance
                    .map(|level| level * clip.gain.as_f64().unwrap_or(1.) as f32),
                source: self.sample_source(score, clip.file, v)?,
            })
        } else {
            let [start, stop] = score.span(&v["span"])?;
            let name = v["instrument"].as_str().context("instrument")?;
            let (bus, p) = self
                .instruments
                .get(name)
                .with_context(|| format!("unassigned instrument {name}"))?;
            let (voice, release) = p.voice(
                &score.raw["instruments"][name],
                key,
                v,
                [start, stop],
                score.rate,
                score.horizon(),
            )?;
            let end = stop.saturating_add(release).min(score.horizon());
            Ok(Hit {
                id,
                bus: *bus,
                start,
                stop: end,
                offset: 0,
                fade_in: 0,
                fade_out: 0,
                release: end - stop.min(end),
                level: score.pan_balance(v),
                source: Source::Voice(voice),
            })
        }
    }
    fn trim(&self, score: &Score, id: &str, automated: bool) -> [f32; 2] {
        let level = if automated {
            if score.silent(id) {
                [0.; 2]
            } else {
                [1.; 2]
            }
        } else {
            score.levels(id)
        };
        if !self.routed && id != "backing" && score.raw["playlist"].is_object() {
            let gain = score.effective_send_gain(id, "backing", 1.);
            return level.map(|n| n * gain);
        }
        level
    }
    pub fn fits(&self, score: &Score, keys: &Keys) -> bool {
        keys.iter().all(|(kind, id)| match kind.as_str() {
            "rack" => self.racks.get(id).is_some_and(|rack| {
                let effects = score.active_effects(id);
                effects.len() <= rack.slots.len()
                    && effects
                        .into_iter()
                        .all(|key| score.raw["effects"][key]["op"] == "patch")
            }),
            "dsp" => self.dsp.contains_key(id) || !self.tracks.contains_key(id),
            "sends" => {
                self.routed || score.raw["playlist"].is_object() || !self.tracks.contains_key(id)
            }
            "samplers" => self.samplers.contains_key(id) || !self.tracks.contains_key(id),
            "notes" => {
                !self.pact_notes.contains(id)
                    && score.raw["notes"][id]["instrument"]
                        .as_str()
                        .is_none_or(|inst| !self.instrument_buses.contains_key(inst))
            }
            _ => true,
        })
    }

    /// Prepare all changes on the writer. Publish replacement editor ports
    /// only if the corresponding revision makes it into the engine queue.
    fn update_pact(
        &mut self,
        old: &Score,
        score: &Score,
        keys: &Keys,
        edits: &mut Vec<Edit>,
    ) -> Result<Arc<PluginPorts>> {
        let mut ports = self.plugin_ports.clone();
        for (kind, id) in keys
            .iter()
            .filter(|(kind, _)| matches!(kind.as_str(), "instruments" | "effects"))
        {
            let before = &old.raw[kind][id];
            let after = &score.raw[kind][id];
            if before["params"] == after["params"] && before["state"] == after["state"] {
                continue;
            }
            let slots = self
                .pact_buses
                .iter()
                .flat_map(|(track, slots)| {
                    slots
                        .iter()
                        .filter(|s| s.kind() == kind && s.key == *id)
                        .map(|slot| (track.clone(), slot.clone()))
                })
                .collect::<Vec<_>>();
            if slots.is_empty() {
                continue;
            }
            let (bundle, pin) = self.load_pact_bundle(score, after)?;
            let automation = score.device_automation(kind, id, score.horizon());
            for (track, slot) in slots {
                if let Some(changes) =
                    slot.controls(&bundle, score.rate, before, after, &automation)?
                {
                    edits.extend(changes);
                } else {
                    let (effect, port) =
                        self.open_pact(score, &slot, &bundle, track_info(score, &track))?;
                    if let Some(port) = port {
                        slot.connect(&mut ports, pin, port);
                    }
                    edits.push(Edit::Insert {
                        id: slot.bus,
                        effect,
                    });
                }
            }
        }
        Ok(ports)
    }

    /// Replace only this sampler's scheduled hits on the writer. The mixer,
    /// effects and running voices keep their DSP state during a knob gesture.
    fn preview_sampler(&mut self, score: &Score, id: &str, edits: &mut Vec<Edit>) -> Result<()> {
        let Some(notes) = score.sampler_notes.get(id) else {
            return Ok(());
        };
        let controls: BTreeMap<_, _> = score.rides.overrides("sampler_knobs", id).collect();
        let mut sampler: crate::playlist::Sampler =
            serde_json::from_value(score.raw["playlist"]["samplers"][id].clone())?;
        let lanes = score.automation.get(id);
        let status = self.engine.status();
        for (key, note) in notes {
            if !self.gated && score.gated_clip(key) {
                continue;
            }
            let past = !controls.is_empty() && status.playing && note.frame < status.position;
            if past && !status.repeat {
                continue;
            }
            let mut hit = self.hit(score, "clips", key)?;
            if !controls.is_empty() {
                crate::parameter::sampler::apply(&mut sampler, |key| {
                    controls
                        .get(key)
                        .copied()
                        .or_else(|| lanes?.get(key)?.value(note.frame))
                });
                let (speed, offset, stop) = sampler.trigger(note, score.rate);
                if past && status.position < stop.max(hit.stop) {
                    continue;
                }
                let media = match hit.source {
                    Source::Media(media) | Source::Varispeed { media, .. } => media,
                    Source::Voice(_) => anyhow::bail!("Expected a sampler hit"),
                };
                hit.source = Source::Varispeed { media, speed };
                hit.offset = offset;
                hit.stop = stop.min(score.horizon());
                hit.release = hit.stop.saturating_sub(score.frames);
            }
            edits.push(Edit::Put(hit));
        }
        Ok(())
    }

    pub fn update(
        &mut self,
        score: &Score,
        keys: &Keys,
        solo_changed: bool,
        version: u64,
        previous: Option<&Score>,
    ) -> Result<()> {
        if !self.prepared() {
            return Ok(());
        }
        ensure!(
            !self.gated
                || (previous.is_none()
                    && !keys.iter().any(|(kind, key)| {
                        kind == "clips" && !crate::playlist::generated(key)
                    })),
            "Reconcile Playlist gates with the new graph"
        );
        score.validate_layout()?;
        ensure!(
            self.fits(score, keys),
            "This routing requires a new playback graph"
        );
        let mut edits = vec![];
        let ports = previous
            .map(|old| self.update_pact(old, score, keys, &mut edits))
            .transpose()?;
        let mut active = vec![];
        let overrides = keys
            .iter()
            .any(|(kind, _)| matches!(kind.as_str(), "instruments" | "effects"))
            .then(|| self.device_gestures(score, &mut edits));
        let faders: BTreeSet<String> = if solo_changed {
            self.tracks.keys().cloned().collect()
        } else {
            keys.iter()
                .filter(|(kind, _)| {
                    kind == "tracks" || kind == "automation" || (!self.routed && kind == "sends")
                })
                .map(|(_, id)| id.clone())
                .collect()
        };
        let mut changed = vec![];
        for key in &faders {
            let Some(&(fader, _)) = self.tracks.get(key) else {
                continue;
            };
            let moved = keys.contains(&("automation".into(), key.clone()));
            let automation = Fader::track(score, key);
            let value = self.trim(score, key, automation.is_some());
            Fader::install(automation, fader, moved, &mut edits);
            if self.levels[key] != value {
                changed.push((key.clone(), value));
                edits.push(Edit::Level {
                    id: fader,
                    level: value,
                    ramp: if moved { 0 } else { 64 },
                });
            }
        }
        let mut retold = vec![];
        for (kind, id) in keys {
            let (Some(buses), Some(was)) = (self.pact_buses.get(id), self.told.get(id)) else {
                continue;
            };
            let now = track_info(score, id);
            if kind != "tracks" || now == *was {
                continue;
            }
            for slot in buses {
                edits.push(Edit::Track {
                    id: slot.bus,
                    info: Box::new(TrackInfo {
                        location: slot.location,
                        ..now.clone()
                    }),
                });
            }
            retold.push((id.clone(), now));
        }
        let mut leveled = vec![];
        let mut refed = vec![];
        if self.routed {
            let touched: BTreeSet<&String> = faders
                .iter()
                .chain(
                    keys.iter()
                        .filter(|(kind, _)| kind == "sends")
                        .map(|(_, id)| id),
                )
                .collect();
            for id in touched {
                if id == "backing" || !self.tracks.contains_key(id) {
                    continue;
                }
                for output in score.output_taps(id) {
                    let key = (id.clone(), output.dst.clone(), output.kind);
                    if let Some(&(tap, old)) = self.taps.get(&key) {
                        let moved = keys.contains(&("automation".into(), id.clone()));
                        let automation = Fader::send(score, id, &output);
                        let level = Self::tap_level(
                            score,
                            id,
                            &key.1,
                            output.gain,
                            output.pre,
                            automation.is_some(),
                        );
                        Fader::install(automation, tap, moved, &mut edits);
                        if level != old {
                            edits.push(Edit::Level {
                                id: tap,
                                level,
                                ramp: if moved { 0 } else { 64 },
                            });
                            leveled.push((key, level));
                        }
                    }
                }
                let (post, pre) = self.feeds(score, id);
                let (fader, _) = self.tracks[id];
                let (old_post, old_pre) = self.feeds.get(id).cloned().unwrap_or_default();
                if old_post != post {
                    edits.push(Edit::Sends {
                        id: fader,
                        sends: Some(post.clone()),
                    });
                }
                if old_pre != pre {
                    edits.push(Edit::Sends {
                        id: self.dsp[id].0,
                        sends: Self::stem_sends(fader, &pre),
                    });
                }
                refed.push((id.clone(), (post, pre)));
            }
        }
        for (_, id) in keys.iter().filter(|(kind, _)| kind == "sampler_knobs") {
            self.preview_sampler(score, id, &mut edits)?;
        }
        let mut flipped = vec![];
        for (_, id) in keys.iter().filter(|(kind, _)| kind == "samplers") {
            if let Some(&(bus, old)) = self.samplers.get(id) {
                let level = score.sampler_level(id);
                if level != old {
                    edits.push(Edit::Level {
                        id: bus,
                        level,
                        ramp: 64,
                    });
                    flipped.push((id.clone(), level));
                }
            }
        }
        let mut routed = vec![];
        let mut fx_updates: Vec<(String, u64, f32)> = vec![];
        for (_, id) in keys.iter().filter(|(kind, _)| kind == "rack") {
            let rack = &self.racks[id];
            let fx_on = score.rack_enabled(id);
            let mut order = score
                .active_effects(id)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let active = if fx_on { order.len() } else { 0 };
            for key in &rack.patches {
                if order.len() < rack.slots.len()
                    && !order.contains(key)
                    && score.raw["playlist"]["bypassed"][key][0] == *id
                    && score.raw["effects"][key]["op"] == "patch"
                    && !score.raw["tracks"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .any(|(_, t)| names(&t["effects"]).any(|name| name == key))
                {
                    order.push(key.clone());
                }
            }
            for (index, &bus) in rack.slots.iter().enumerate() {
                if let Some(key) = order.get(index) {
                    let previous = self
                        .racks
                        .values()
                        .find_map(|r| r.patches.iter().position(|k| k == key).map(|i| r.slots[i]));
                    let spec = &score.raw["effects"][key];
                    let mut patch = prepare_patch(spec, score, Some(("effects", key)))?;
                    let bypassed = index >= active;
                    if bypassed {
                        patch.bypass();
                    }
                    edits.push(Edit::Patch {
                        id: bus,
                        previous,
                        patch,
                    });
                    let mix = if bypassed { 1.0 } else { score.fx_mix(key) };
                    edits.push(Edit::MixAutomation {
                        id: bus,
                        patch: mix_automation(score, id, key)?,
                    });
                    edits.push(Edit::Mix {
                        id: bus,
                        mix,
                        ramp: 0,
                    });
                    fx_updates.push((key.clone(), bus, mix));
                } else if index < rack.patches.len() {
                    edits.push(Edit::Bypass { id: bus });
                    edits.push(Edit::MixAutomation {
                        id: bus,
                        patch: None,
                    });
                    edits.push(Edit::Mix {
                        id: bus,
                        mix: 1.0,
                        ramp: 0,
                    });
                }
            }
            routed.push((id, order));
        }
        for (_, fx_id) in keys.iter().filter(|(kind, _)| kind == "fx_mix") {
            if fx_updates.iter().any(|(k, _, _)| k == fx_id) {
                continue;
            }
            if let Some(&(bus, old_mix)) = self.fx_buses.get(fx_id) {
                let owner = score.track_ids().into_iter().find(|id| {
                    score.rack_enabled(id) && score.active_effects(id).contains(&fx_id.as_str())
                });
                let mix = if let Some(id) = owner {
                    if score.automation.get(id).is_some_and(|lanes| {
                        lanes.contains_key(&Mixer::Slot(fx_id, Slot::Mix).key())
                    }) {
                        edits.push(Edit::MixAutomation {
                            id: bus,
                            patch: mix_automation(score, id, fx_id)?,
                        });
                    }
                    score.fx_mix(fx_id)
                } else {
                    1.0
                };
                if mix != old_mix {
                    edits.push(Edit::Mix {
                        id: bus,
                        mix,
                        ramp: 64,
                    });
                    fx_updates.push((fx_id.clone(), bus, mix));
                }
            }
        }
        let mut dsp_updates: Vec<(String, Option<Value>)> = vec![];
        for (_, id) in keys.iter().filter(|(kind, _)| kind == "dsp") {
            let Some((dsp_bus, old_spec)) = self.dsp.get(id) else {
                continue;
            };
            let new_spec = score.strip_patch(id);
            if new_spec == *old_spec {
                continue;
            }
            match (old_spec, &new_spec) {
                (_, None) => edits.push(Edit::Bypass { id: *dsp_bus }),
                (Some(old), Some(new)) if same_patch_topology(old, new) => {
                    let old_nodes = old["graph"]["nodes"].as_object().unwrap();
                    let new_nodes = new["graph"]["nodes"].as_object().unwrap();
                    for (name, nv) in new_nodes {
                        if nv["op"] == "control" && old_nodes.get(name) != Some(nv) {
                            if let Some(val) = nv["value"].as_f64() {
                                edits.push(Edit::Control {
                                    id: *dsp_bus,
                                    name: name.clone(),
                                    value: val,
                                    ramp: 64,
                                });
                            }
                        }
                    }
                }
                (_, Some(new)) => {
                    edits.push(Edit::Patch {
                        id: *dsp_bus,
                        previous: Some(*dsp_bus),
                        patch: patch(new, score).with_context(|| format!("track {id} dsp"))?,
                    });
                }
            }
            dsp_updates.push((id.clone(), new_spec));
        }
        for (kind, key) in keys {
            if matches!(
                kind.as_str(),
                "tracks"
                    | "automation"
                    | "instruments"
                    | "effects"
                    | "rack"
                    | "samplers"
                    | "sampler_knobs"
                    | "dsp"
                    | "sends"
                    | "fx_mix"
            ) {
                continue;
            } else if score.raw[kind].get(key).is_some()
                && (kind != "notes" || self.direct_voice(score, key)?)
                && (kind != "clips"
                    || !score.muted_clips.contains(key) && (self.gated || !score.gated_clip(key)))
            {
                let hit = self.hit(score, kind, key)?;
                active.push((hit.id, true));
                edits.push(Edit::Put(hit));
            } else if let Some(id) = self
                .hits
                .get(kind)
                .and_then(|ids| ids.get(key))
                .filter(|id| self.active.contains(id))
            {
                edits.push(Edit::Remove(*id));
                active.push((*id, false));
            }
        }
        self.publish(Some(score), version, edits, false)?;
        if let Some(ports) = ports {
            self.plugin_ports = ports;
        }
        if let Some(overrides) = overrides {
            self.device_overrides = overrides;
        }
        self.levels.extend(changed);
        self.told.extend(retold);
        for (key, level) in leveled {
            if let Some(tap) = self.taps.get_mut(&key) {
                tap.1 = level;
            }
        }
        self.feeds.extend(refed);
        for (id, level) in flipped {
            if let Some(sampler) = self.samplers.get_mut(&id) {
                sampler.1 = level;
            }
        }
        for (id, order) in routed {
            self.racks.get_mut(id).unwrap().patches = order;
        }
        for (key, bus, mix) in fx_updates {
            self.fx_buses.insert(key, (bus, mix));
        }
        for (id, spec) in dsp_updates {
            if let Some(slot) = self.dsp.get_mut(&id) {
                slot.1 = spec;
            }
        }
        for (id, present) in active {
            if present {
                self.active.insert(id);
            } else {
                self.active.remove(&id);
            }
        }
        self.revision = version;
        Ok(())
    }
    pub fn audition(&mut self, epoch: u64, source: Source, duration: u64) -> Result<()> {
        self.solo(epoch, source, duration, [1.; 2])
    }
    fn solo(&mut self, epoch: u64, source: Source, duration: u64, level: [f32; 2]) -> Result<()> {
        self.solo_at(epoch, source, 0, duration, level)
    }
    fn solo_at(
        &mut self,
        epoch: u64,
        source: Source,
        offset: u64,
        duration: u64,
        level: [f32; 2],
    ) -> Result<()> {
        self.engine.audition(
            epoch,
            Hit {
                id: 0,
                bus: 0,
                start: 0,
                stop: duration,
                offset,
                fade_in: 0,
                fade_out: 0,
                release: 0,
                level,
                source,
            },
        )?;
        self.play_clock = None;
        Ok(())
    }
    /// Sum every path to Master once, including converging branches. The
    /// lightweight note preview samples mixer automation at the note start.
    fn audition_levels(score: &Score, track: &str, frame: u64) -> Result<[f32; 2]> {
        let routes = crate::mixer::Routes::read(&score.raw);
        let mut inputs = BTreeMap::from([(track.to_owned(), [1f64; 2])]);
        for id in routes.order()?.iter().rev() {
            let Some(input) = inputs.remove(id) else {
                continue;
            };
            if score.silent(id) {
                continue;
            }
            let mute = score
                .automation
                .get(id)
                .and_then(|lanes| lanes.get(Strip::Mute.key()))
                .and_then(|lane| lane.value(frame))
                .unwrap_or(0.);
            let stem = input.map(|sample| sample as f32 * (1. - mute) as f32);
            let post = if let Some(mut fader) = Fader::track(score, id) {
                fader.tick(frame, stem)
            } else {
                let level = score.levels(id);
                [stem[0] * level[0], stem[1] * level[1]]
            };
            if id == "backing" {
                return Ok(post);
            }
            let mut feed = |dst: String, signal: [f32; 2]| {
                let sum = inputs.entry(dst).or_default();
                sum[0] += f64::from(signal[0]);
                sum[1] += f64::from(signal[1]);
            };
            if let Some(dst) = score.parallel_dry(id) {
                feed(dst.to_owned(), post);
            }
            for output in score.output_taps(id) {
                let signal = if output.pre { stem } else { post };
                let sent = if let Some(mut fader) = Fader::send(score, id, &output) {
                    fader.tick(frame, signal)
                } else {
                    let gain = score.effective_send_gain(id, &output.dst, output.gain);
                    signal.map(|v| v * gain)
                };
                feed(output.dst, sent);
            }
        }
        Ok([0.; 2])
    }

    /// One note through the track's connections, without effects. A Sampler plays
    /// its sample repitched from C5 to its end, with its stereo swap and
    /// polarity. An instrument's note lasts as long as its place in the song
    /// and adds its release. Only that instrument or sample loads, never the
    /// whole song. False means an empty Sampler or an instrument that plays
    /// no notes.
    pub fn note(
        &mut self,
        epoch: u64,
        score: &Score,
        registry: &Registry,
        track: &str,
        n: &Note,
    ) -> Result<bool> {
        let list = Playlist::read(&score.raw)?;
        let row = crate::playlist::track_row(&score.raw, track)?;
        ensure!(
            row.kind == crate::playlist::Kind::Instrument,
            "Notes play on instrument tracks"
        );
        let start = score.clock.tick_frame(n.tick)?;
        let chain = Self::audition_levels(score, track, start)?;
        let pan = score.pan_balance(&serde_json::json!({"pan": f64::from(n.pan) / 100.}));
        if let Some(sampler) = list.samplers.get(track) {
            let Some(take) = &sampler.take else {
                return Ok(false);
            };
            let (region_start, region_len) = sampler.region();
            if region_len == 0 {
                return Ok(false);
            }
            let file = score.raw["takes"][take].as_str().context("Sampler take")?;
            let media = if sampler.swap_stereo {
                self.media_swapped(score, file)?
            } else {
                self.media(score, file)?
            };
            let spd = crate::playlist::speed_cents(
                n.pitch,
                sampler.pitch_cents + i32::from(n.fine_pitch),
            );
            let signed = if sampler.reverse { -spd } else { spd };
            let offset = if sampler.reverse {
                region_start + region_len - 1
            } else {
                region_start
            };
            let source = if signed == 1. {
                Source::Media(media)
            } else {
                Source::Varispeed {
                    media,
                    speed: signed,
                }
            };
            let norm = if sampler.normalize {
                sampler.normalize_gain
            } else {
                1.0
            };
            let gain = ((f64::from(n.velocity) / 127.) * norm) as f32;
            let sign = score.sampler_level(track);
            let pan = if sampler.swap_stereo {
                [pan[1], pan[0]]
            } else {
                pan
            };
            let level = [0, 1].map(|i| pan[i] * gain * sign[i] * chain[i]);
            let length = crate::playlist::sampler_frames_at(
                region_len,
                spd,
                sampler.sample_rate(score.rate),
                score.rate,
            );
            self.solo_at(epoch, source, offset, length, level)?;
            return Ok(true);
        }
        let spec = &score.raw["instruments"][track];
        if !crate::playlist::plays_notes(spec) {
            return Ok(false);
        }
        let end = n
            .tick
            .checked_add(n.duration)
            .context("Note past the song")?;
        let stop = crate::playlist::frame(&score.raw, score.rate, end)?;
        ensure!(start < stop, "That note is shorter than a frame");
        if spec["op"] == "pact" {
            let (bundle, _) = self
                .load_pact_bundle(score, spec)
                .with_context(|| format!("instrument {track}"))?;
            let dur = stop - start;
            let tail = u64::from(bundle.manifest.tail_samples)
                .min(u64::from(score.rate) * 2)
                .max(u64::from(score.rate) / 10);
            let total = dur.saturating_add(tail).min(u64::from(score.rate) * 8) as usize;
            let events = vec![
                philoop_engine::pact::TimelineEvent {
                    frame: start,
                    event: philoop_engine::pact::spec::Event::NoteOn {
                        frame: 0,
                        channel: n.color,
                        key: n.pitch,
                        note_id: 1,
                        velocity: f64::from(n.velocity) / 127.0,
                    },
                },
                philoop_engine::pact::TimelineEvent {
                    frame: stop,
                    event: philoop_engine::pact::spec::Event::NoteOff {
                        frame: 0,
                        channel: n.color,
                        key: n.pitch,
                        note_id: 1,
                        velocity: f64::from(n.release) / 127.0,
                    },
                },
            ];
            let mut inst = philoop_engine::pact::PactInstrument::open_automated(
                &bundle,
                score.rate,
                events,
                spec.get("state"),
                spec.get("params"),
                HostInfo {
                    time: pact_time(score)?,
                    offline: false,
                    playing: false,
                    track: Some(TrackInfo {
                        location: TrackLocation::Instrument,
                        ..track_info(score, track)
                    }),
                },
                &score.device_automation("instruments", track, score.horizon()),
            )?;
            inst.relocate(start);
            let latency = inst.latency_samples() as usize;
            ensure!(
                latency <= philoop_engine::session::MAX_PLUGIN_LATENCY,
                "PACT latency exceeds the mixer limit"
            );
            let mut samples = vec![[0.; 2]; total + latency];
            inst.process_block(start, &mut samples)
                .map_err(|(offset, _)| {
                    anyhow::anyhow!(
                        "instrument {track} failed at frame {}",
                        start + offset as u64
                    )
                })?;
            samples.drain(..latency);
            struct RenderedVoice(Vec<[f32; 2]>);
            impl Voice for RenderedVoice {
                fn sample(&self, age: u64) -> [f32; 2] {
                    self.0.get(age as usize).copied().unwrap_or([0.0, 0.0])
                }
            }
            let level = [0, 1].map(|i| pan[i] * chain[i]);
            self.solo(
                epoch,
                Source::Voice(Arc::new(RenderedVoice(samples))),
                total as u64,
                level,
            )?;
            return Ok(true);
        }
        let p: Arc<dyn Processor> = match spec["op"].as_str() {
            Some("native") => registry
                .find(score, spec)
                .with_context(|| format!("instrument {track}"))?,
            _ => bail!("instrument {track} cannot audition a single note"),
        };
        let row = serde_json::json!({
            "instrument": track,
            "pitch": n.pitch,
            "fine_pitch": n.fine_pitch,
            "velocity": n.velocity,
            "release": n.release,
            "channel": n.color,
            "span": [start, stop]
        });
        let (sound, release) = p.voice(
            spec,
            "audition",
            &row,
            [start, stop],
            score.rate,
            score.frames,
        )?;
        let length = (stop - start).saturating_add(release);
        let level = [0, 1].map(|i| pan[i] * chain[i]);
        self.solo(epoch, Source::Voice(sound), length, level)?;
        Ok(true)
    }
    pub fn wav(&mut self, epoch: u64, path: &Path) -> Result<()> {
        let id = self.id();
        self.engine.wav(id, path)?;
        let result = self
            .engine
            .media_duration(id)
            .and_then(|frames| self.audition(epoch, Source::Media(id), frames));
        self.engine.forget_media(id);
        result
    }
}

#[test]
fn wav_previews_outlive_the_stream_pool_without_losing_song_samples() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("preview.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    for _ in 0..262145 {
        wav.write_sample(0.25f32)?;
    }
    wav.finalize()?;
    let stop = Stop::default();
    let epoch = stop.epoch();
    let mut audio = Audio::reference(48000, dir.path(), 128, Output::Manual, stop)?;
    audio.engine.pcm(999, vec![[0.5; 2]; 64])?;
    for _ in 0..130 {
        audio.wav(epoch, &path)?;
        assert_eq!(audio.engine.pull(32)?[31], [0.25; 2]);
    }
    audio.audition(epoch, Source::Media(999), 64)?;
    assert_eq!(audio.engine.pull(32)?[31], [0.5; 2]);
    Ok(())
}
