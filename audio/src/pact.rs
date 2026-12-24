//! Shared PACT Cranelift JIT runtime, `.pact` bundle loader, and real-time
//! `session::Effect` bridges for both PACT instruments and stereo effects.
//!
//! Live `Session` playback and offline `Batch` rendering share the same
//! processing path and sample-accurate event timing.
use crate::session::{Controls, Effect, Fault, Playhead, MIX_FRAMES};
use anyhow::{ensure, Context, Result};
use pact_host::{HostConfig, PactEngine, PactInstance};
use pact_spec::{
    abi::{MAX_EVENTS_PER_BLOCK, RENDER_OFFLINE, RENDER_REALTIME},
    transport_flags, Event, Manifest, PluginBundle, PluginCategory, TrackInfo, Transport,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::Path, sync::OnceLock};

pub use pact_spec as spec;
mod feedback;
pub use feedback::EditorFeedback;

/// Maximum serialized size also used for desktop library discovery.
pub const MAX_BUNDLE_BYTES: usize = 32 * 1024 * 1024;

static ENGINE: OnceLock<Result<PactEngine, String>> = OnceLock::new();

/// Process-wide reusable Cranelift JIT engine + SHA-256 compiled-module cache.
pub fn shared_engine() -> Result<&'static PactEngine> {
    ENGINE
        .get_or_init(|| PactEngine::new(HostConfig::default()).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|msg| anyhow::anyhow!("{msg}"))
}

/// Read, deserialize, and SHA-256 verify a `.pact` [`PluginBundle`] from disk.
pub fn load_bundle(path: &Path) -> Result<PluginBundle> {
    let bundle = read_bundle(path, None)?;
    shared_engine()?.compile_bundle(&bundle)?;
    Ok(bundle)
}

/// The UI reads only metadata from bytes already admitted on the worker.
pub fn pinned_metadata(path: &Path, pin: &str) -> Result<PluginBundle> {
    read_bundle(path, Some(pin))
}

/// Check the pin against the same bytes used for sandbox admission.
pub fn load_pinned(path: &Path, pin: &str) -> Result<PluginBundle> {
    let bundle = pinned_metadata(path, pin)?;
    shared_engine()?.compile_bundle(&bundle)?;
    Ok(bundle)
}

fn read_bundle(path: &Path, pin: Option<&str>) -> Result<PluginBundle> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .with_context(|| format!("missing PACT bundle {}", path.display()))?
        .take(MAX_BUNDLE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_BUNDLE_BYTES,
        "PACT bundle {} exceeds {MAX_BUNDLE_BYTES} byte limit",
        path.display()
    );
    if let Some(pin) = pin {
        ensure!(
            spec::bundle::sha256_hex(&bytes) == pin,
            "workspace PACT bundle changed: {}",
            path.display()
        );
    }
    let bundle: PluginBundle = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid PACT bundle JSON in {}", path.display()))?;
    bundle
        .decode_wasm()
        .map_err(|e| anyhow::anyhow!("corrupt PACT bundle {}: {e}", path.display()))?;
    Ok(bundle)
}

/// Stable keys take precedence over numeric aliases, even for read-only
/// controls whose key happens to be another control's decimal ID.
pub fn parameter<'a>(manifest: &'a Manifest, key: &str) -> Option<&'a spec::ParamSpec> {
    manifest
        .param_by_key(key)
        .or_else(|| manifest.param_by_id(key.parse().ok()?))
}

/// Apply explicit parameter edits. A read-only key or ID is a write error.
pub fn apply_spec_state(
    inst: &mut PactInstance,
    state: Option<&Value>,
    params: Option<&Value>,
) -> Result<()> {
    if let Some(s) = state.filter(|v| !v.is_null()) {
        inst.set_state(s)?;
    }
    apply_params(inst, params, false)
}

fn apply_params(inst: &mut PactInstance, params: Option<&Value>, restoring: bool) -> Result<()> {
    if let Some(map) = params.and_then(Value::as_object) {
        for (k, v) in map {
            let num = if let Some(f) = v.as_f64() {
                f
            } else if let Some(b) = v.as_bool() {
                if b {
                    1.0
                } else {
                    0.0
                }
            } else {
                continue;
            };
            let manifest = inst.manifest();
            if let Some(p) = parameter(manifest, k) {
                if restoring && p.readonly {
                    continue;
                }
                inst.set_param(p.id, num)?;
            }
        }
    }
    Ok(())
}

/// Apply a bundle's baked `default_state` (if present) before applying optional
/// song-level `state` and `params` overrides onto a live [`PactInstance`].
pub fn apply_bundle_and_spec_state(
    inst: &mut PactInstance,
    bundle: &PluginBundle,
    state: Option<&Value>,
    params: Option<&Value>,
) -> Result<()> {
    for saved in [bundle.default_state.as_ref(), state]
        .into_iter()
        .flatten()
        .filter(|v| !v.is_null())
    {
        inst.restore_state(saved)?;
    }
    apply_params(inst, params, true)
}

/// Inspect a `.pact` bundle's manifest, current params, and structured JSON state.
pub fn inspect_bundle(
    bundle: &PluginBundle,
    state: Option<&Value>,
    params: Option<&Value>,
) -> Result<Value> {
    let compiled = shared_engine()?.compile_bundle(bundle)?;
    let mut inst = compiled.instantiate(48_000.0, 128, None, None)?;
    apply_bundle_and_spec_state(&mut inst, bundle, state, params)?;
    let current_state = inst.get_state()?;
    let mut param_values = serde_json::Map::new();
    let specs = bundle.manifest.params.clone();
    for p in &specs {
        let val = inst.get_param(p.id)?;
        let display = inst.format_param(p.id, val)?;
        param_values.insert(
            p.key.clone(),
            json!({
                "id": p.id,
                "name": p.name,
                "group": p.group,
                "unit": p.unit,
                "kind": p.kind,
                "min": p.min,
                "max": p.max,
                "default": p.default,
                "value": val,
                "display": display,
            }),
        );
    }
    Ok(json!({
        "format": "pact",
        "redistributable": bundle.redistributable,
        "wasm_sha256": bundle.wasm_sha256,
        "manifest": &bundle.manifest,
        "has_editor": bundle.editor.is_some(),
        "params": Value::Object(param_values),
        "state": current_state,
        "has_source": bundle.source.is_some(),
    }))
}

/// Execute a semantic PACT tool against a bundle's current state and return
/// `(tool_reply, updated_state, updated_params_map)`.
pub fn invoke_bundle_tool(
    bundle: &PluginBundle,
    state: Option<&Value>,
    params: Option<&Value>,
    tool_name: &str,
    args: &Value,
) -> Result<(Value, Value, serde_json::Map<String, Value>)> {
    let compiled = shared_engine()?.compile_bundle(bundle)?;
    let mut inst = compiled.instantiate(48_000.0, 128, None, None)?;
    apply_bundle_and_spec_state(&mut inst, bundle, state, params)?;
    let reply = inst.invoke_tool(tool_name, args)?;
    let next_state = inst.get_state()?;
    let next_params = inst.writable_params()?;
    Ok((reply, next_state, next_params))
}

/// The song's time as a PACT plugin hears it: each tempo's first frame, its
/// BPM and the quarter note it starts on, in frame order from frame 0, and
/// the meter. A plugin reads the transport at the start of each block it
/// processes, and a block ends where the tempo changes, so every frame
/// hears the tempo in effect there, live and offline alike.
#[derive(Debug, Clone, PartialEq)]
pub struct Tempo {
    changes: Vec<(u64, f64, f64)>,
    /// Beats per bar and the note value of a beat.
    meter: (u32, u32),
}

impl Default for Tempo {
    fn default() -> Self {
        Self::constant(120.0)
    }
}

impl Tempo {
    /// One tempo for the whole song, in 4/4.
    pub fn constant(bpm: f64) -> Self {
        Self {
            changes: vec![(0, bpm, 0.0)],
            meter: (4, 4),
        }
    }
    /// The tempo from each frame on, with the quarter note it starts on, in
    /// 4/4. The first starts at frame 0, frames rise, and of two tempos on
    /// one frame the later one holds.
    pub fn new(changes: impl IntoIterator<Item = (u64, f64, f64)>) -> Result<Self> {
        let mut map: Vec<(u64, f64, f64)> = Vec::new();
        for (frame, bpm, ppq) in changes {
            ensure!(
                bpm.is_finite() && bpm > 0.0,
                "a tempo must be a positive number of beats per minute"
            );
            ensure!(ppq.is_finite(), "a tempo starts on a finite beat");
            match map.last_mut() {
                Some(last) if last.0 == frame => *last = (frame, bpm, ppq),
                Some(last) => {
                    ensure!(last.0 < frame, "tempo changes must be in frame order");
                    map.push((frame, bpm, ppq));
                }
                None => {
                    ensure!(frame == 0, "a tempo map starts at frame 0");
                    map.push((frame, bpm, ppq));
                }
            }
        }
        ensure!(!map.is_empty(), "a tempo map needs a tempo");
        Ok(Self {
            changes: map,
            meter: (4, 4),
        })
    }
    /// The same tempo map in this meter: `beats` per bar of `unit` notes.
    pub fn with_meter(self, beats: u32, unit: u32) -> Result<Self> {
        ensure!(
            beats >= 1 && matches!(unit, 1 | 2 | 4 | 8 | 16 | 32),
            "invalid meter {beats}/{unit}"
        );
        Ok(Self {
            meter: (beats, unit),
            ..self
        })
    }
    /// A graph node's `tempo`, `[[frame, bpm, ppq], ...]`, and `meter`,
    /// `[beats, unit]`: 120 BPM and 4/4 without them.
    pub fn read(tempo: Option<&Value>, meter: Option<&Value>) -> Result<Self> {
        let time = match tempo {
            None => Self::constant(120.0),
            Some(value) => Self::new(
                value
                    .as_array()
                    .context("tempo must be a list of [frame, bpm, ppq] triples")?
                    .iter()
                    .map(|t| {
                        Ok((
                            t[0].as_u64().context("tempo frame")?,
                            t[1].as_f64().context("tempo BPM")?,
                            t[2].as_f64().context("tempo beat")?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?,
            )?,
        };
        match meter {
            None => Ok(time),
            Some(m) => {
                let part = |i: usize| {
                    m[i].as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .context("meter must be [beats, unit]")
                };
                time.with_meter(part(0)?, part(1)?)
            }
        }
    }
    /// The tempo at `frame`, and the next frame where it changes.
    pub fn at(&self, frame: u64) -> (f64, Option<u64>) {
        let next = self.changes.partition_point(|&(from, ..)| from <= frame);
        (
            self.changes[next - 1].1,
            self.changes.get(next).map(|&(from, ..)| from),
        )
    }
    pub(crate) fn run(&self, frame: u64, frames: usize) -> (f64, usize) {
        let (bpm, next) = self.at(frame);
        let until = next.map_or(frames, |next| {
            usize::try_from(next - frame).map_or(frames, |n| n.min(frames))
        });
        (bpm, until)
    }
    /// The tempo segment holding `frame`: where it starts, its BPM and beat.
    fn segment(&self, frame: u64) -> (u64, f64, f64) {
        self.changes[self.changes.partition_point(|&(from, ..)| from <= frame) - 1]
    }
    /// The song position of `frame` in quarter notes, by the spec's formula.
    pub fn ppq(&self, frame: u64, rate: f64) -> f64 {
        let (start, bpm, ppq) = self.segment(frame);
        Transport {
            sample_pos: frame as i64,
            tempo: bpm,
            tempo_start_sample: start as i64,
            tempo_start_ppq: ppq,
            ..Transport::default()
        }
        .ppq_at(0, rate)
    }
    pub(crate) fn transport_for(
        &self,
        inst: &PactInstance,
        position: u64,
        rate: f64,
        playing: bool,
        looping: Option<[u64; 2]>,
    ) -> Transport {
        if inst.receives_transport() {
            self.transport(position, rate, playing, looping)
        } else {
            Transport::default()
        }
    }

    /// The transport at the first frame of a block starting at `frame`:
    /// the tempo and its anchor, the position in samples, quarter notes and
    /// seconds, the bar and the meter, and the loop if Repeat plays one.
    pub fn transport(
        &self,
        frame: u64,
        rate: f64,
        playing: bool,
        looping: Option<[u64; 2]>,
    ) -> Transport {
        use transport_flags as f;
        let (start, bpm, ppq) = self.segment(frame);
        let (beats, unit) = self.meter;
        let mut t = Transport {
            flags: f::HAS_TEMPO
                | f::HAS_BEATS_TIMELINE
                | f::HAS_SECONDS_TIMELINE
                | f::HAS_TIME_SIGNATURE
                | f::HAS_BAR_POSITION,
            time_sig_num: beats,
            time_sig_den: unit,
            sample_pos: frame as i64,
            tempo: bpm,
            seconds: frame as f64 / rate,
            tempo_start_sample: start as i64,
            tempo_start_ppq: ppq,
            ..Transport::default()
        };
        t.ppq_pos = t.ppq_at(0, rate);
        let bar_len = f64::from(beats) * 4.0 / f64::from(unit);
        let bar = (t.ppq_pos / bar_len).floor();
        t.bar_number = bar as i32;
        t.bar_start_ppq = bar * bar_len;
        if playing {
            t.flags |= f::IS_PLAYING;
        }
        if let Some([a, b]) = looping {
            t.flags |= f::IS_LOOP_ACTIVE;
            t.loop_start_sample = a as i64;
            t.loop_end_sample = b as i64;
            t.loop_start_ppq = self.ppq(a, rate);
            t.loop_end_ppq = self.ppq(b, rate);
            t.loop_start_seconds = a as f64 / rate;
            t.loop_end_seconds = b as f64 / rate;
        }
        t
    }
}

/// What a host tells a PACT plugin about where it plays.
#[derive(Debug, Clone, PartialEq)]
pub struct HostInfo {
    /// The song's tempo map and meter.
    pub time: Tempo,
    /// Rendering offline, for a file, rather than playing live.
    pub offline: bool,
    /// The transport plays while the plugin processes, as in playback and
    /// renders. A note sounded while the song is stopped plays without it.
    pub playing: bool,
    /// The track the plugin is on.
    pub track: Option<TrackInfo>,
}

impl Default for HostInfo {
    fn default() -> Self {
        Self {
            time: Tempo::default(),
            offline: false,
            playing: true,
            track: None,
        }
    }
}

impl HostInfo {
    fn open(&self, inst: &mut PactInstance) -> Result<()> {
        inst.set_render_mode(if self.offline {
            RENDER_OFFLINE
        } else {
            RENDER_REALTIME
        })?;
        if let Some(track) = &self.track {
            inst.set_track_info(track)?;
        }
        Ok(())
    }
}

/// Scheduled sample-accurate PACT timeline event (absolute song frame).
#[derive(Debug, Clone, Copy)]
pub struct TimelineEvent {
    pub frame: u64,
    pub event: Event,
}

/// Convert a score/graph `events` JSON array (`{"frame": u64, "midi": [status, d1, d2], "note_id": ...}`)
/// into sorted [`TimelineEvent`]s, ordering `NoteOff` before `NoteOn` on identical frames.
pub fn parse_midi_events(raw_events: &Value) -> Result<Vec<TimelineEvent>> {
    let Some(items) = raw_events.as_array() else {
        return Ok(Vec::new());
    };
    let mut note_ids: BTreeMap<String, i32> = BTreeMap::new();
    let mut next_nid = 1i32;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let frame = item["frame"].as_u64().context("PACT event missing frame")?;
        let Some(midi) = item.get("midi").and_then(Value::as_array) else {
            continue;
        };
        if midi.len() < 3 {
            continue;
        }
        let status = midi[0].as_u64().context("invalid midi status")? as u8;
        let d1 = (midi[1].as_u64().context("invalid midi data1")? as u8) & 0x7F;
        let d2 = (midi[2].as_u64().context("invalid midi data2")? as u8) & 0x7F;
        let kind = status & 0xF0;
        let ch = status & 0x0F;
        let note_id = match item.get("note_id") {
            Some(Value::Number(n)) => n.as_i64().unwrap_or(-1) as i32,
            Some(Value::String(s)) => *note_ids.entry(s.clone()).or_insert_with(|| {
                let id = next_nid;
                next_nid = next_nid.saturating_add(1);
                id
            }),
            _ => -1,
        };
        match kind {
            0x90 if d2 > 0 => out.push(TimelineEvent {
                frame,
                event: Event::NoteOn {
                    frame: 0,
                    channel: ch,
                    key: d1,
                    note_id,
                    velocity: f64::from(d2) / 127.0,
                },
            }),
            0x80 | 0x90 => out.push(TimelineEvent {
                frame,
                event: Event::NoteOff {
                    frame: 0,
                    channel: ch,
                    key: d1,
                    note_id,
                    velocity: f64::from(d2) / 127.0,
                },
            }),
            0xB0 => out.push(TimelineEvent {
                frame,
                event: Event::MidiCc {
                    frame: 0,
                    channel: ch,
                    cc: d1,
                    value: f64::from(d2) / 127.0,
                },
            }),
            0xE0 => {
                let raw14 = (i32::from(d2) << 7) | i32::from(d1);
                out.push(TimelineEvent {
                    frame,
                    event: Event::PitchBend {
                        frame: 0,
                        channel: ch,
                        value: f64::from(raw14 - 8192) / 8192.0,
                    },
                });
            }
            _ => {}
        }
    }
    sort_timeline_events(&mut out);
    Ok(out)
}

/// Expand the saved step curves once, off the render thread. As in a batch
/// render, the first point also applies before the curve begins.
pub fn step_events(manifest: &Manifest, automation: &Value) -> Result<Vec<TimelineEvent>> {
    let mut events = Vec::new();
    for (key, curve) in automation.as_object().into_iter().flatten() {
        let Some(param) = parameter(manifest, key).filter(|p| !p.readonly) else {
            continue;
        };
        let id = param.id;
        for (index, point) in curve["points"]
            .as_array()
            .context("missing PACT steps")?
            .iter()
            .enumerate()
        {
            let frame = point[0].as_u64().context("invalid PACT step frame")?;
            let value = point[1].as_f64().context("invalid PACT automation value")?;
            let event = Event::ParamChange {
                frame: 0,
                id,
                value,
            };
            if index == 0 && frame > 0 {
                events.push(TimelineEvent { frame: 0, event });
            }
            events.push(TimelineEvent { frame, event });
        }
    }
    sort_timeline_events(&mut events);
    Ok(events)
}

pub fn sort_timeline_events(events: &mut [TimelineEvent]) {
    events.sort_by_key(|te| {
        let priority = match te.event {
            Event::NoteOff { .. } | Event::NoteChoke { .. } => 0u8,
            Event::ParamChange { .. } | Event::PitchBend { .. } | Event::MidiCc { .. } => 1u8,
            Event::NoteOn { .. } => 2u8,
            Event::NoteExpression { .. } => 3u8,
        };
        (te.frame, priority)
    });
}

/// End before the first frame that would overflow the guest event buffer.
/// Seeking can already have queued events at the start of a live block.
pub(crate) fn event_span(
    events: &[TimelineEvent],
    queued: usize,
    position: u64,
    frames: usize,
) -> usize {
    let Some(excess) = events.get(MAX_EVENTS_PER_BLOCK - queued) else {
        return frames;
    };
    let until = excess.frame.saturating_sub(position).max(1);
    until.min(frames as u64) as usize
}

fn param_table(manifest: &Manifest) -> (BTreeMap<String, usize>, Vec<u32>) {
    let mut names = BTreeMap::new();
    let mut ids = Vec::new();
    for p in &manifest.params {
        if !p.readonly {
            let idx = ids.len();
            ids.push(p.id);
            names.insert(p.key.clone(), idx);
        }
    }
    (names, ids)
}

const INSTRUMENT_LOOKAHEAD: usize = 64;
const HELD: usize = 64;

/// Whether a note-off or choke for `channel` and `key` ends `note`, by its
/// ID if it has one.
fn ends(note: (u8, u8, i32), channel: u8, key: u8, note_id: i32) -> bool {
    if note_id >= 0 {
        note.2 == note_id
    } else {
        note.0 == channel && note.1 == key
    }
}

pub(crate) fn with_event_frame(ev: Event, frame: u32) -> Event {
    match ev {
        Event::NoteOn {
            channel,
            key,
            note_id,
            velocity,
            ..
        } => Event::NoteOn {
            frame,
            channel,
            key,
            note_id,
            velocity,
        },
        Event::NoteOff {
            channel,
            key,
            note_id,
            velocity,
            ..
        } => Event::NoteOff {
            frame,
            channel,
            key,
            note_id,
            velocity,
        },
        Event::NoteChoke {
            channel,
            key,
            note_id,
            ..
        } => Event::NoteChoke {
            frame,
            channel,
            key,
            note_id,
        },
        Event::ParamChange { id, value, .. } => Event::ParamChange { frame, id, value },
        Event::MidiCc {
            channel, cc, value, ..
        } => Event::MidiCc {
            frame,
            channel,
            cc,
            value,
        },
        Event::PitchBend { channel, value, .. } => Event::PitchBend {
            frame,
            channel,
            value,
        },
        Event::NoteExpression {
            channel,
            expression,
            note_id,
            value,
            ..
        } => Event::NoteExpression {
            frame,
            channel,
            expression,
            note_id,
            value,
        },
    }
}

/// Real-time safe stereo PACT effect plugged directly into `session::Session`.
pub struct PactEffect {
    inst: PactInstance,
    feedback: Option<feedback::Publisher>,
    #[cfg(test)]
    process_calls: usize,
    steps: Vec<TimelineEvent>,
    next_step: usize,
    pending: Vec<Event>,
    bypassed: bool,
    control_names: BTreeMap<String, usize>,
    control_ids: Vec<u32>,
    host: HostInfo,
    rate: f64,
    looping: Option<[u64; 2]>,
}

impl PactEffect {
    pub fn connect_editor(&mut self) -> EditorFeedback {
        feedback::connect(self.inst.manifest(), &mut self.feedback)
    }

    pub fn with_automation(mut self, automation: &Value) -> Result<Self> {
        self.steps = step_events(self.inst.manifest(), automation)?;
        ensure!(
            self.steps
                .windows(MAX_EVENTS_PER_BLOCK + 1)
                .all(|w| w[0].frame != w[MAX_EVENTS_PER_BLOCK].frame),
            "more than {MAX_EVENTS_PER_BLOCK} PACT parameter steps at one frame"
        );
        self.pending = Vec::with_capacity(self.steps.len().min(MAX_EVENTS_PER_BLOCK));
        self.next_step = 0;
        Ok(self)
    }

    pub fn open(
        bundle: &PluginBundle,
        sample_rate: u32,
        state: Option<&Value>,
        params: Option<&Value>,
        host: HostInfo,
        bypassed: bool,
    ) -> Result<Self> {
        ensure!(
            bundle.manifest.category != PluginCategory::Instrument,
            "PACT bundle {:?} is an instrument, not a mixer effect",
            bundle.manifest.name
        );
        let compiled = shared_engine()?.compile_bundle(bundle)?;
        let mut inst =
            compiled.instantiate(f64::from(sample_rate), MIX_FRAMES as u32, Some(2), Some(2))?;
        apply_bundle_and_spec_state(&mut inst, bundle, state, params)?;
        host.open(&mut inst)?;
        let (control_names, control_ids) = param_table(inst.manifest());
        Ok(Self {
            inst,
            feedback: None,
            #[cfg(test)]
            process_calls: 0,
            bypassed,
            steps: Vec::new(),
            next_step: 0,
            pending: Vec::new(),
            control_names,
            control_ids,
            host,
            rate: f64::from(sample_rate),
            looping: None,
        })
    }

    /// End before the first frame whose steps would overflow the event buffer.
    /// A relocation may already have queued the current parameter values.
    fn queue_steps(&mut self, position: u64, frames: usize) -> usize {
        let available = self.pending.capacity() - self.pending.len();
        let mut len = frames as u64;
        if let Some(excess) = self.steps.get(self.next_step + available) {
            if excess.frame <= position {
                self.relocate(position);
                return 1;
            }
            len = len.min(excess.frame - position);
        }
        while let Some(step) = self.steps.get(self.next_step) {
            let offset = step.frame.saturating_sub(position);
            if offset >= len {
                break;
            }
            self.pending
                .push(with_event_frame(step.event, offset as u32));
            self.next_step += 1;
        }
        len as usize
    }

    fn render(
        &mut self,
        mut position: u64,
        mut frames: &mut [[f32; 2]],
        tail: bool,
    ) -> Result<(), (usize, Fault)> {
        if self.bypassed {
            return Ok(());
        }
        if self.inst.fault().is_some() {
            return Err((0, Fault::Plugin));
        }
        if let Some(port) = &mut self.feedback {
            port.apply(&mut self.inst);
        }
        let mut valid = 0;
        while !frames.is_empty() {
            let limit = frames.len().min(MIX_FRAMES);
            let len = if tail {
                self.queue_steps(position, 1);
                // EXTERNAL: PACT transport advances one sample per frame in a
                //   block. A frozen playhead needs a new record every sample.
                if self.inst.receives_transport() {
                    1
                } else {
                    limit
                }
            } else {
                let (_, len) = self.host.time.run(position, limit);
                self.queue_steps(position, len)
            };
            let (chunk, rest) = frames.split_at_mut(len);
            let transport = self.host.time.transport_for(
                &self.inst,
                position,
                self.rate,
                self.host.playing,
                self.looping,
            );
            #[cfg(test)]
            {
                self.process_calls += 1;
            }
            let result = self.inst.process_stereo(chunk, &self.pending, &transport);
            if let (Ok(()), Some(port)) = (&result, &mut self.feedback) {
                port.publish(&mut self.inst, &self.pending);
            }
            self.pending.clear();
            if result.is_err() {
                return Err((valid, Fault::Plugin));
            }
            valid += len;
            if !tail {
                position = position.saturating_add(len as u64);
            }
            frames = rest;
        }
        Ok(())
    }
}

impl Controls for PactEffect {
    fn names(&self) -> BTreeMap<String, usize> {
        self.control_names.clone()
    }

    fn set(&mut self, index: usize, value: f64, _ramp: u32) {
        if let Some(&id) = self.control_ids.get(index) {
            if let (Ok(()), Some(port)) = (self.inst.set_param(id, value), &mut self.feedback) {
                port.set(id, value);
            }
        }
    }
}

impl Effect for PactEffect {
    fn latency_samples(&self) -> u32 {
        if self.bypassed {
            0
        } else {
            self.inst.manifest().latency_samples
        }
    }

    fn tick(&mut self, position: u64, mut input: [f32; 2]) -> [f32; 2] {
        if self
            .process_block(position, std::slice::from_mut(&mut input))
            .is_err()
        {
            return [0.; 2];
        }
        input
    }

    fn process_block(
        &mut self,
        position: u64,
        frames: &mut [[f32; 2]],
    ) -> Result<(), (usize, Fault)> {
        self.render(position, frames, false)
    }

    fn process_tail(
        &mut self,
        position: u64,
        frames: &mut [[f32; 2]],
    ) -> Result<(), (usize, Fault)> {
        self.render(position, frames, true)
    }

    fn relocate(&mut self, position: u64) {
        self.pending.clear();
        self.next_step = self.steps.partition_point(|s| s.frame <= position);
        for step in self.steps[..self.next_step].iter().rev() {
            let Event::ParamChange { id, .. } = step.event else {
                continue;
            };
            if self.pending.len() < self.pending.capacity()
                && !self
                    .pending
                    .iter()
                    .any(|e| matches!(e,Event::ParamChange{id:k,..} if *k==id))
            {
                self.pending.push(step.event);
            }
        }
        self.pending.reverse();
    }

    fn reset(&mut self) {
        self.next_step = 0;
        self.pending.clear();
        if let Some(port) = &mut self.feedback {
            port.reset(&mut self.inst);
        }
        let _ = self.inst.reset();
    }

    fn transport(&mut self, playhead: &Playhead) {
        self.looping = playhead.looping;
    }

    fn track(&mut self, info: &TrackInfo) {
        let _ = self.inst.set_track_info(info);
    }

    fn controls(&mut self) -> Option<&mut dyn Controls> {
        Some(self)
    }
}

/// Real-time safe polyphonic PACT instrument plugged directly onto a channel bus
/// in `session::Session`, rendering up to one mixer block per Wasm call.
pub struct PactInstrument {
    inst: PactInstance,
    feedback: Option<feedback::Publisher>,
    events: Vec<TimelineEvent>,
    cursor: usize,
    superseded: Vec<usize>,
    ringing: bool,
    held: Vec<(u8, u8, i32)>,
    sounding: Vec<usize>,
    frame_events: Vec<Event>,
    buf_l: [f32; MIX_FRAMES],
    buf_r: [f32; MIX_FRAMES],
    buf_start: u64,
    buf_len: usize,
    buf_pos: usize,
    control_names: BTreeMap<String, usize>,
    control_ids: Vec<u32>,
    host: HostInfo,
    rate: f64,
    looping: Option<[u64; 2]>,
}

impl PactInstrument {
    pub fn connect_editor(&mut self) -> EditorFeedback {
        feedback::connect(self.inst.manifest(), &mut self.feedback)
    }

    pub fn open(
        bundle: &PluginBundle,
        sample_rate: u32,
        mut events: Vec<TimelineEvent>,
        state: Option<&Value>,
        params: Option<&Value>,
        host: HostInfo,
    ) -> Result<Self> {
        ensure!(
            bundle.manifest.category == PluginCategory::Instrument,
            "PACT bundle {:?} is not an instrument",
            bundle.manifest.name
        );
        sort_timeline_events(&mut events);
        ensure!(
            events
                .windows(MAX_EVENTS_PER_BLOCK + 1)
                .all(|w| w[0].frame != w[MAX_EVENTS_PER_BLOCK].frame),
            "more than {MAX_EVENTS_PER_BLOCK} PACT events at one frame"
        );
        let mut last = BTreeMap::new();
        let mut superseded = vec![events.len(); events.len()];
        for (i, te) in events.iter().enumerate() {
            let key = match te.event {
                Event::ParamChange { id, .. } => (0, 0, id),
                Event::PitchBend { channel, .. } => (1, channel, 0),
                Event::MidiCc { channel, cc, .. } => (2, channel, u32::from(cc)),
                _ => continue,
            };
            if let Some(prev) = last.insert(key, i) {
                superseded[prev] = i;
            }
        }
        let compiled = shared_engine()?.compile_bundle(bundle)?;
        let mut inst =
            compiled.instantiate(f64::from(sample_rate), MIX_FRAMES as u32, Some(0), Some(2))?;
        apply_bundle_and_spec_state(&mut inst, bundle, state, params)?;
        host.open(&mut inst)?;
        let (control_names, control_ids) = param_table(inst.manifest());
        Ok(Self {
            inst,
            feedback: None,
            events,
            cursor: 0,
            superseded,
            ringing: false,
            held: Vec::with_capacity(HELD),
            sounding: Vec::with_capacity(HELD),
            frame_events: Vec::with_capacity(MAX_EVENTS_PER_BLOCK),
            buf_l: [0.0; MIX_FRAMES],
            buf_r: [0.0; MIX_FRAMES],
            buf_start: 0,
            buf_len: 0,
            buf_pos: 0,
            control_names,
            control_ids,
            rate: f64::from(sample_rate),
            host,
            looping: None,
        })
    }

    fn ensure_chunk(&mut self, position: u64, remaining: usize) -> bool {
        if self.inst.fault().is_some() {
            return false;
        }
        if self.buf_pos < self.buf_len
            && (self.ringing || self.buf_start + self.buf_pos as u64 == position)
        {
            return true;
        }
        self.render_chunk(position, remaining)
    }

    fn render_chunk(&mut self, position: u64, remaining: usize) -> bool {
        if let Some(port) = &mut self.feedback {
            port.apply(&mut self.inst);
        }
        let (_, mut len) = self.host.time.run(position, remaining.min(MIX_FRAMES));
        if !self.ringing {
            len = event_span(
                &self.events[self.cursor..],
                self.frame_events.len(),
                position,
                len,
            );
            let chunk_end = position.saturating_add(len as u64);
            while let Some(te) = self.events.get(self.cursor) {
                if te.frame >= chunk_end {
                    break;
                }
                if te.frame >= position {
                    match te.event {
                        Event::NoteOn {
                            channel,
                            key,
                            note_id,
                            ..
                        } => {
                            if self.held.len() < self.held.capacity() {
                                self.held.push((channel, key, note_id));
                            }
                        }
                        Event::NoteOff {
                            channel,
                            key,
                            note_id,
                            ..
                        }
                        | Event::NoteChoke {
                            channel,
                            key,
                            note_id,
                            ..
                        } => {
                            self.held.retain(|&note| !ends(note, channel, key, note_id));
                        }
                        _ => {}
                    }
                    let offset = (te.frame - position) as u32;
                    if self.frame_events.len() < self.frame_events.capacity() {
                        self.frame_events.push(with_event_frame(te.event, offset));
                    }
                }
                self.cursor += 1;
            }
        }

        let transport = self.host.time.transport_for(
            &self.inst,
            position,
            self.rate,
            self.host.playing,
            self.looping,
        );
        let ok = self
            .inst
            .process(
                &[],
                &mut [&mut self.buf_l[..len], &mut self.buf_r[..len]],
                len,
                &self.frame_events,
                &transport,
            )
            .is_ok();
        if let (true, Some(port)) = (ok, &mut self.feedback) {
            port.publish(&mut self.inst, &self.frame_events);
        }
        self.frame_events.clear();
        if ok {
            self.buf_start = position;
            self.buf_len = len;
            self.buf_pos = 0;
        } else {
            self.buf_len = 0;
            self.buf_pos = 0;
        }
        ok
    }
}

impl Controls for PactInstrument {
    fn names(&self) -> BTreeMap<String, usize> {
        self.control_names.clone()
    }

    fn set(&mut self, index: usize, value: f64, _ramp: u32) {
        if let Some(&id) = self.control_ids.get(index) {
            if let (Ok(()), Some(port)) = (self.inst.set_param(id, value), &mut self.feedback) {
                port.set(id, value);
            }
        }
    }
}

impl Effect for PactInstrument {
    fn latency_samples(&self) -> u32 {
        self.inst.manifest().latency_samples
    }

    fn tick(&mut self, position: u64, input: [f32; 2]) -> [f32; 2] {
        self.tick_span(position, input, 1)
    }

    fn tick_span(&mut self, position: u64, input: [f32; 2], remaining: usize) -> [f32; 2] {
        if !self.ensure_chunk(position, remaining.min(INSTRUMENT_LOOKAHEAD)) {
            return input;
        }
        let out = [self.buf_l[self.buf_pos], self.buf_r[self.buf_pos]];
        self.buf_pos += 1;
        [input[0] + out[0], input[1] + out[1]]
    }

    fn process_block(
        &mut self,
        mut position: u64,
        mut frames: &mut [[f32; 2]],
    ) -> Result<(), (usize, Fault)> {
        let total = frames.len();
        while !frames.is_empty() {
            let remaining = if self.ringing {
                frames.len().min(INSTRUMENT_LOOKAHEAD)
            } else {
                frames.len()
            };
            if !self.ensure_chunk(position, remaining) {
                return Err((total - frames.len(), Fault::Plugin));
            }
            let len = frames.len().min(self.buf_len - self.buf_pos);
            let (chunk, rest) = frames.split_at_mut(len);
            let range = self.buf_pos..self.buf_pos + len;
            let left = &self.buf_l[range.clone()];
            let right = &self.buf_r[range];
            for (i, frame) in chunk.iter_mut().enumerate() {
                frame[0] += left[i];
                frame[1] += right[i];
            }
            self.buf_pos += len;
            if !self.ringing {
                position = position.saturating_add(len as u64);
            }
            frames = rest;
        }
        Ok(())
    }

    fn process_tail(
        &mut self,
        position: u64,
        frames: &mut [[f32; 2]],
    ) -> Result<(), (usize, Fault)> {
        self.process_block(position, frames)
    }

    fn reset(&mut self) {
        if let Some(port) = &mut self.feedback {
            port.reset(&mut self.inst);
        }
        let _ = self.inst.reset();
        self.cursor = 0;
        self.ringing = false;
        self.held.clear();
        self.frame_events.clear();
        self.buf_len = 0;
        self.buf_pos = 0;
    }

    fn relocate(&mut self, position: u64) {
        self.ringing = false;
        self.frame_events.clear();
        self.buf_len = 0;
        self.buf_pos = 0;
        for (channel, key, note_id) in self.held.drain(..) {
            if self.frame_events.len() < self.frame_events.capacity() {
                self.frame_events.push(Event::NoteOff {
                    frame: 0,
                    channel,
                    key,
                    note_id,
                    velocity: 0.0,
                });
            }
        }
        let boundary = self.events.partition_point(|te| te.frame < position);
        self.cursor = self.events.partition_point(|te| {
            te.frame < position
                || (te.frame == position
                    && !matches!(
                        te.event,
                        Event::NoteOn { .. } | Event::NoteExpression { .. }
                    ))
        });
        for te in &self.events[boundary..self.cursor] {
            if matches!(te.event, Event::NoteOff { .. } | Event::NoteChoke { .. })
                && self.frame_events.len() < self.frame_events.capacity() - 2 * HELD
            {
                self.frame_events.push(with_event_frame(te.event, 0));
            }
        }
        let earlier = &self.events[..self.cursor];
        for (i, te) in earlier.iter().enumerate() {
            match te.event {
                Event::NoteOn { .. } => {
                    if self.sounding.len() < self.sounding.capacity() {
                        self.sounding.push(i);
                    }
                }
                Event::NoteOff {
                    channel,
                    key,
                    note_id,
                    ..
                }
                | Event::NoteChoke {
                    channel,
                    key,
                    note_id,
                    ..
                } => self.sounding.retain(|&j| match earlier[j].event {
                    Event::NoteOn {
                        channel: c,
                        key: k,
                        note_id: n,
                        ..
                    } => !ends((c, k, n), channel, key, note_id),
                    _ => true,
                }),
                Event::ParamChange { .. } | Event::PitchBend { .. } | Event::MidiCc { .. }
                    if self.superseded[i] >= self.cursor
                        && self.frame_events.len() < self.frame_events.capacity() - 2 * HELD =>
                {
                    self.frame_events.push(with_event_frame(te.event, 0));
                }
                _ => {}
            }
        }
        for j in self.sounding.drain(..) {
            if let Event::NoteOn {
                channel,
                key,
                note_id,
                ..
            } = earlier[j].event
            {
                if self.held.len() < self.held.capacity() {
                    self.held.push((channel, key, note_id));
                }
                if self.frame_events.len() < self.frame_events.capacity() {
                    self.frame_events
                        .push(with_event_frame(earlier[j].event, 0));
                }
            }
        }
    }

    fn ring_out(&mut self) {
        self.ringing = true;
        self.buf_len = 0;
        self.buf_pos = 0;
        self.frame_events.clear();
        for (channel, key, note_id) in self.held.drain(..) {
            if self.frame_events.len() < self.frame_events.capacity() {
                self.frame_events.push(Event::NoteOff {
                    frame: 0,
                    channel,
                    key,
                    note_id,
                    velocity: 0.0,
                });
            }
        }
    }

    fn transport(&mut self, playhead: &Playhead) {
        self.looping = playhead.looping;
    }

    fn track(&mut self, info: &TrackInfo) {
        let _ = self.inst.set_track_info(info);
    }

    fn controls(&mut self) -> Option<&mut dyn Controls> {
        Some(self)
    }
}

#[test]
fn instrument_blocks_match_spans_across_buffered_audio_and_tempo_changes() -> Result<()> {
    let bundle = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/pact/parity-synth.pact"
    ))?;
    let events = parse_midi_events(&json!([
        {"frame":3,"midi":[144,48,110]},
        {"frame":70,"midi":[144,55,95]},
        {"frame":98,"midi":[128,48,0]},
        {"frame":163,"midi":[128,55,0]}
    ]))?;
    let host = HostInfo {
        time: Tempo::new([(0, 120., 0.), (70, 60., 70. / 24000.)])?,
        ..HostInfo::default()
    };
    let open = || PactInstrument::open(&bundle, 48000, events.clone(), None, None, host.clone());
    let mut synth = open()?;
    let mut reference = open()?;
    let input: [_; 163] = std::array::from_fn(|i| [i as f32 / 512., -(i as f32) / 256.]);
    let mut actual = input;
    let mut expected = input;
    for (i, frame) in expected.iter_mut().enumerate() {
        let end = if i < 17 { 17 } else { input.len() };
        *frame = reference.tick_span(i as u64, *frame, end - i);
    }
    crate::callback_tests::assert_no_alloc(|| {
        actual[0] = synth.tick_span(0, actual[0], 17);
        synth.process_block(1, &mut actual[1..4]).unwrap();
        synth.process_block(4, &mut actual[4..]).unwrap();
    });
    assert_ne!(actual, input);
    assert_eq!(
        actual.map(|f| f.map(f32::to_bits)),
        expected.map(|f| f.map(f32::to_bits))
    );
    assert_eq!(synth.cursor, 3);
    assert_eq!((synth.buf_start, synth.buf_len), (70, 93));
    assert_eq!(synth.buf_pos, synth.buf_len);
    Ok(())
}

#[test]
fn one_instrument_call_spans_the_mixer_block_without_shifting_notes() -> Result<()> {
    let bundle = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/pact/parity-synth.pact"
    ))?;
    let events = parse_midi_events(&json!([
        {"frame":0,"midi":[144,48,110]},
        {"frame":63,"midi":[144,55,95]},
        {"frame":64,"midi":[128,48,0]},
        {"frame":127,"midi":[128,55,0]}
    ]))?;
    let open = || {
        PactInstrument::open(
            &bundle,
            48000,
            events.clone(),
            None,
            None,
            HostInfo::default(),
        )
    };
    let mut synth = open()?;
    let mut reference = open()?;
    let mut output = [[0.; 2]; MIX_FRAMES];
    let mut split = output;
    reference.process_block(0, &mut split[..64]).unwrap();
    reference.process_block(64, &mut split[64..]).unwrap();
    crate::callback_tests::assert_no_alloc(|| synth.process_block(0, &mut output).unwrap());
    assert_eq!((synth.buf_start, synth.buf_len), (0, MIX_FRAMES));
    assert_eq!(synth.cursor, events.len());
    assert!(synth.held.is_empty());
    assert!(output.iter().flatten().any(|&s| s != 0.));
    assert_eq!(output, split);
    Ok(())
}

#[test]
fn instrument_splits_before_events_would_overflow_after_a_seek() -> Result<()> {
    let bundle = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/pact/parity-synth.pact"
    ))?;
    let mut events = parse_midi_events(&json!([
        {"frame":0,"midi":[176,1,30]},
        {"frame":65,"midi":[144,55,95]}
    ]))?;
    events.extend(std::iter::repeat_n(
        TimelineEvent {
            frame: 64,
            event: Event::MidiCc {
                frame: 0,
                channel: 0,
                cc: 1,
                value: 0.5,
            },
        },
        MAX_EVENTS_PER_BLOCK - 1,
    ));
    let mut synth = PactInstrument::open(&bundle, 48000, events, None, None, HostInfo::default())?;
    let mut output = [[0.; 2]; MIX_FRAMES];
    synth.relocate(1);
    assert_eq!(synth.frame_events.len(), 1);
    crate::callback_tests::assert_no_alloc(|| synth.process_block(1, &mut output).unwrap());
    assert_eq!((synth.buf_start, synth.buf_len), (65, MIX_FRAMES - 64));
    assert_eq!(synth.cursor, MAX_EVENTS_PER_BLOCK + 1);
    assert!(output[..64].iter().flatten().all(|&s| s == 0.));
    assert!(output[64..].iter().flatten().any(|&s| s != 0.));
    let excessive = vec![synth.events[1]; MAX_EVENTS_PER_BLOCK + 1];
    assert!(
        PactInstrument::open(&bundle, 48000, excessive, None, None, HostInfo::default()).is_err()
    );
    Ok(())
}

#[test]
fn plugin_faults_report_the_first_failed_chunk_and_latch_until_reset() -> Result<()> {
    let fx = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/pact/error-effect.pact"
    ))?;
    let synth = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/pact/error-instrument.pact"
    ))?;
    let host = HostInfo {
        time: Tempo::new([(0, 120., 0.), (37, 60., 37. / 24000.)])?,
        ..HostInfo::default()
    };
    let mut fx = PactEffect::open(&fx, 48000, None, None, host.clone(), false)?;
    let mut synth = PactInstrument::open(&synth, 48000, vec![], None, None, host)?;
    for processor in [&mut fx as &mut dyn Effect, &mut synth] {
        let mut audio = [[0.25; 2]; MIX_FRAMES];
        assert_eq!(
            processor.process_block(0, &mut audio),
            Err((37, Fault::Plugin))
        );
        crate::callback_tests::assert_no_alloc(|| {
            assert_eq!(
                processor.process_block(128, &mut audio),
                Err((0, Fault::Plugin))
            );
        });
        processor.reset();
        processor.process_block(0, &mut audio[..12]).unwrap();
        processor.ring_out();
        assert_eq!(
            processor.process_tail(11, &mut audio),
            Err((0, Fault::Plugin))
        );
    }
    Ok(())
}

#[test]
fn effect_batches_stereo_and_steps_until_tempo_and_block_boundaries() -> Result<()> {
    let bundle = serde_json::from_slice(include_bytes!("../../tests/fixtures/pact/gain.pact"))?;
    let host = HostInfo {
        time: Tempo::new([(0, 120., 0.), (35, 60., 35. / 24000.)])?,
        ..HostInfo::default()
    };
    let mut fx = PactEffect::open(&bundle, 48000, None, None, host, false)?.with_automation(
        &json!({"gain":{"points":[
            [2,0.25], [14,0.5], [35,0.125], [162,0.75], [163,1.0], [170,0.5]
        ]}}),
    )?;
    let input: [_; 159] = std::array::from_fn(|i| [(i + 1) as f32 / 256., -(i as f32) / 512.]);
    let mut frames = input;
    crate::callback_tests::assert_no_alloc(|| {
        fx.relocate(11);
        fx.process_block(11, &mut frames).unwrap();
    });
    assert_eq!(fx.process_calls, 3, "24, 128, then 7 frames");
    for (i, frame) in frames.iter().enumerate() {
        let gain = match i + 11 {
            ..14 => 0.25,
            14..35 => 0.5,
            35..162 => 0.125,
            162 => 0.75,
            _ => 1.,
        };
        assert_eq!(*frame, input[i].map(|v| v * gain), "frame {}", i + 11);
    }
    fx.ring_out();
    let mut tail = [[0.5, -0.25]; 3];
    fx.process_tail(169, &mut tail).unwrap();
    assert_eq!(tail, [[0.5, -0.25]; 3]);
    assert_eq!(fx.process_calls, 6, "the transport holds at frame 169");
    assert_eq!(fx.tick(170, [1.; 2]), [0.5; 2]);
    Ok(())
}

#[test]
fn effect_keeps_a_full_frame_of_steps_together_after_relocation() -> Result<()> {
    let bundle = serde_json::from_slice(include_bytes!("../../tests/fixtures/pact/gain.pact"))?;
    let mut points = vec![(0, 0.5)];
    points.extend(std::iter::repeat_n((4, 0.25), MAX_EVENTS_PER_BLOCK));
    let mut fx = PactEffect::open(&bundle, 48000, None, None, HostInfo::default(), false)?
        .with_automation(&json!({"gain":{"points":points}}))?;
    fx.relocate(0);
    let mut frames = [[1.; 2]; 8];
    fx.process_block(0, &mut frames).unwrap();
    assert_eq!(fx.process_calls, 2);
    assert_eq!(frames[..4], [[0.5; 2]; 4]);
    assert_eq!(frames[4..], [[0.25; 2]; 4]);
    points.push((4, 0.25));
    assert!(fx
        .with_automation(&json!({"gain":{"points":points}}))
        .is_err());
    Ok(())
}

#[test]
fn relocation_restores_prior_controls_before_held_notes() -> Result<()> {
    let bundle: PluginBundle =
        serde_json::from_slice(include_bytes!("../../tests/fixtures/pact/seek.pact"))?;
    let mut events = parse_midi_events(&json!([
      {"frame":1,"midi":[144,60,80]},
      {"frame":2,"midi":[176,1,1]},
      {"frame":3,"midi":[224,0,96]},
      {"frame":4,"midi":[176,1,127]},
      {"frame":10,"midi":[176,1,0]}
    ]))?;
    events.push(TimelineEvent {
        frame: 5,
        event: Event::ParamChange {
            frame: 0,
            id: bundle.manifest.params[0].id,
            value: 0.75,
        },
    });
    let mut timeline = events.clone();
    let id = bundle.manifest.params[0].id;
    timeline.push(TimelineEvent {
        frame: 11,
        event: Event::ParamChange {
            frame: 0,
            id,
            value: 0.25,
        },
    });
    let open = || {
        PactInstrument::open(
            &bundle,
            48000,
            timeline.clone(),
            None,
            None,
            HostInfo::default(),
        )
    };
    let mut continuous = open()?;
    for frame in 0..=9 {
        continuous.tick(frame, [0.; 2]);
    }
    let expected = continuous.inst.get_param(id)?;
    assert_eq!(expected, 0.75);
    let mut seek = open()?;
    seek.relocate(9);
    seek.tick(9, [0.; 2]);
    assert_eq!(seek.inst.get_param(id)?, expected);
    for _ in 0..3 {
        seek.tick(10, [0.; 2]);
        seek.tick(11, [0.; 2]);
        assert_eq!(seek.inst.get_param(id)?, 0.25);
        seek.relocate(9);
        seek.tick(9, [0.; 2]);
        assert_eq!(seek.inst.get_param(id)?, expected);
    }
    let mut inst = PactInstrument::open(&bundle, 48000, events, None, None, HostInfo::default())?;
    inst.relocate(9);
    assert!(matches!(
        inst.frame_events.as_slice(),
        [
            Event::PitchBend { .. },
            Event::MidiCc { value: 1., .. },
            Event::ParamChange { value: 0.75, .. },
            Event::NoteOn { .. }
        ]
    ));
    assert_eq!(inst.events[inst.cursor].frame, 10);
    inst.relocate(10);
    assert!(matches!(
        inst.frame_events.as_slice(),
        [
            Event::NoteOff { .. },
            Event::PitchBend { .. },
            Event::ParamChange { .. },
            Event::MidiCc { value: 0., .. },
            Event::NoteOn { .. }
        ]
    ));
    assert_eq!(inst.cursor, inst.events.len());
    Ok(())
}
