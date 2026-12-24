use super::{Event, Manifest, PactInstance};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
};

/// Only the editor touches this end of the queues. A stream has one
/// reusable buffer, allocated on the first request, and at most one
/// outstanding read, regardless of how often the editor polls.
pub struct EditorFeedback {
    parameters: BTreeMap<String, Arc<Parameter>>,
    streams: BTreeMap<String, usize>,
    inbox: Mutex<Inbox>,
}

struct Inbox {
    slots: Vec<Option<Reading>>,
    requests: Producer<Reading>,
    replies: Consumer<Reading>,
    previews: Producer<u32>,
}

struct Parameter {
    id: u32,
    min: f64,
    max: f64,
    applied: AtomicU64,
    pending: AtomicU64,
}

const EMPTY: u64 = f64::NAN.to_bits();
const CANCEL: u64 = f64::INFINITY.to_bits();

struct Reading {
    index: usize,
    samples: Vec<f32>,
    len: Option<usize>,
}

pub(super) struct Publisher {
    parameters: BTreeMap<u32, (Arc<Parameter>, Option<f64>)>,
    previews: Consumer<u32>,
    requests: Consumer<Reading>,
    replies: Producer<Reading>,
}

pub(super) fn connect(manifest: &Manifest, writer: &mut Option<Publisher>) -> EditorFeedback {
    let mut parameters = BTreeMap::new();
    let mut ids = BTreeMap::new();
    for parameter in manifest.params.iter().filter(|p| !p.readonly) {
        let value = Arc::new(Parameter {
            id: parameter.id,
            min: parameter.min,
            max: parameter.max,
            applied: AtomicU64::new(EMPTY),
            pending: AtomicU64::new(EMPTY),
        });
        parameters.insert(parameter.key.clone(), value.clone());
        ids.insert(parameter.id, (value, None));
    }
    let (previews, changes) = RingBuffer::new(parameters.len().max(1));
    let mut streams = BTreeMap::new();
    let mut slots = Vec::new();
    for (index, stream) in manifest.telemetry.iter().enumerate() {
        streams.insert(stream.key.clone(), index);
        slots.push(Some(Reading {
            index,
            samples: Vec::new(),
            len: Some(stream.len as usize),
        }));
    }
    let capacity = slots.len().max(1);
    let (requests, receive) = RingBuffer::new(capacity);
    let (send, replies) = RingBuffer::new(capacity);
    *writer = Some(Publisher {
        parameters: ids,
        previews: changes,
        requests: receive,
        replies: send,
    });
    EditorFeedback {
        parameters,
        streams,
        inbox: Mutex::new(Inbox {
            slots,
            requests,
            replies,
            previews,
        }),
    }
}

impl EditorFeedback {
    /// Return the most recent completed read and request another one.
    pub fn poll(&self, key: &str) -> Option<Vec<f32>> {
        let index = *self.streams.get(key)?;
        let mut inbox = self.inbox.lock().ok()?;
        while let Ok(reply) = inbox.replies.pop() {
            let i = reply.index;
            inbox.slots[i] = Some(reply);
        }
        let mut reading = inbox.slots[index].take()?;
        let len = reading.len?;
        let result = if reading.samples.is_empty() {
            reading.samples.resize(len, 0.);
            None
        } else {
            (len > 0).then(|| reading.samples[..len].to_vec())
        };
        inbox
            .requests
            .push(reading)
            .unwrap_or_else(|_| unreachable!());
        result
    }

    /// Most recent control or automation value applied during playback.
    pub fn parameter(&self, key: &str) -> Option<f64> {
        let value = f64::from_bits(self.parameters.get(key)?.applied.load(Relaxed));
        value.is_finite().then_some(value)
    }

    /// Only the newest value of each parameter crosses into the next block.
    pub fn preview(&self, key: &str, value: f64) -> bool {
        let Some(param) = self.parameters.get(key) else {
            return false;
        };
        if !value.is_finite() || !(param.min..=param.max).contains(&value) {
            return false;
        }
        self.send(param, value.to_bits())
    }

    pub fn cancel_preview(&self, key: &str) {
        if let Some(param) = self.parameters.get(key) {
            self.send(param, CANCEL);
        }
    }

    fn send(&self, param: &Parameter, message: u64) -> bool {
        let Ok(mut inbox) = self.inbox.lock() else {
            return false;
        };
        if param.pending.swap(message, Relaxed) == EMPTY {
            // SAFETY: One queue slot per writable parameter. Only the
            //   renderer clears a value, after removing its ID.
            inbox
                .previews
                .push(param.id)
                .unwrap_or_else(|_| unreachable!());
        }
        true
    }
}

impl Publisher {
    pub fn set(&mut self, id: u32, value: f64) {
        if let Some((param, original)) = self.parameters.get_mut(&id) {
            param.applied.store(value.to_bits(), Relaxed);
            *original = None;
        }
    }

    /// Snapshot the queue length so further edits wait for the next block.
    pub fn apply(&mut self, inst: &mut PactInstance) {
        for _ in 0..self.previews.slots().min(32) {
            let Ok(id) = self.previews.pop() else { break };
            let (param, original) = self.parameters.get_mut(&id).unwrap();
            let value = match param.pending.swap(EMPTY, Relaxed) {
                CANCEL => match original.take() {
                    Some(before) => before,
                    None => continue,
                },
                bits => {
                    if original.is_none() {
                        let Ok(before) = inst.get_param(id) else {
                            continue;
                        };
                        *original = Some(before);
                    }
                    f64::from_bits(bits)
                }
            };
            if inst.set_param(id, value).is_ok() {
                param.applied.store(value.to_bits(), Relaxed);
            }
        }
    }

    /// Stop can interrupt a drag before the editor has cancelled it.
    pub fn reset(&mut self, inst: &mut PactInstance) {
        for _ in 0..self.previews.slots() {
            let Ok(id) = self.previews.pop() else { break };
            self.parameters[&id].0.pending.store(EMPTY, Relaxed);
        }
        for (param, original) in self.parameters.values_mut() {
            if let Some(before) = original.take() {
                let _ = inst.set_param(param.id, before);
            }
            param.applied.store(EMPTY, Relaxed);
        }
    }

    /// One optional guest call at most, between blocks on the rendering
    /// thread. The editor has no access to the running Wasm instance.
    pub fn publish(&mut self, inst: &mut PactInstance, events: &[Event]) {
        for event in events {
            if let Event::ParamChange { id, value, .. } = *event {
                self.set(id, value);
            }
        }
        if let Ok(mut reading) = self.requests.pop() {
            reading.len = inst.read_telemetry_into(reading.index, &mut reading.samples);
            // SAFETY: A buffer occupies exactly one slot in the editor or
            //   either queue. Each queue can hold every buffer.
            self.replies
                .push(reading)
                .unwrap_or_else(|_| unreachable!());
        }
    }
}

#[test]
fn subscribed_streams_use_the_playing_instance_without_audio_heap_calls() -> anyhow::Result<()> {
    use super::{parse_midi_events, Effect, HostInfo, PactInstrument};
    let bundle =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/acid-sub.pact"))?;
    let events = parse_midi_events(&serde_json::json!([{"frame":0,"midi":[144,60,100]}]))?;
    let mut instrument =
        PactInstrument::open(&bundle, 48000, events, None, None, HostInfo::default())?;
    let reader = instrument.connect_editor();
    let mut samples = [[0.; 2]; 64];
    assert!(reader.poll("unknown").is_none());
    assert!(reader.poll("peak").is_none());
    assert!(reader.poll("peak").is_none());
    assert!(reader.preview("filter/cutoff", 1100.));
    crate::callback_tests::assert_no_alloc(|| instrument.process_block(0, &mut samples).unwrap());
    let levels = reader.poll("peak").expect("plugin telemetry");
    assert_eq!(levels.len(), 2);
    assert!(levels.iter().all(|sample| sample.is_finite()));
    assert_eq!(reader.parameter("filter/cutoff"), Some(1100.));
    assert!(reader.poll("peak").is_none());
    Ok(())
}

#[test]
fn drag_previews_coalesce_and_are_discarded_on_restart() -> anyhow::Result<()> {
    use super::{Effect, HostInfo, PactEffect};
    let bundle = serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/gain.pact"))?;
    let mut effect = PactEffect::open(&bundle, 48000, None, None, HostInfo::default(), false)?;
    let editor = effect.connect_editor();
    assert!(!editor.preview("bad", 0.5));
    assert!(!editor.preview("gain", f64::INFINITY));
    assert!(!editor.preview("gain", 2.));
    let original = effect.tick(0, [1.; 2]);
    for i in 0..=750 {
        assert!(editor.preview("gain", i as f64 / 1000.));
    }
    let mut block = [[1.; 2]; 128];
    crate::callback_tests::assert_no_alloc(|| effect.process_block(1, &mut block).unwrap());
    assert_eq!(block, [[0.75; 2]; 128]);
    assert_eq!(editor.parameter("gain"), Some(0.75));
    editor.cancel_preview("gain");
    assert_eq!(effect.tick(129, [1.; 2]), original);
    assert!(editor.preview("gain", 0.625));
    assert_eq!(effect.tick(130, [1.; 2]), [0.625; 2]);
    assert!(editor.preview("gain", 0.25));
    crate::callback_tests::assert_no_alloc(|| effect.reset());
    assert_eq!(effect.tick(0, [1.; 2]), original);
    assert_eq!(editor.parameter("gain"), None);
    Ok(())
}
