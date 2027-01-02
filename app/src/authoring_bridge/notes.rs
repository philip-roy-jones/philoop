use super::{Pages, Playlist, Value};
use philoop_music::playlist::{Note, Pattern};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub tick: u64,
    pub duration: u64,
    pub pitch: u8,
    pub velocity: u8,
    pub pan: i8,
    pub mute: bool,
    pub fine_pitch: i16,
    pub release: u8,
    pub color: u8,
}

type Events = BTreeMap<String, Note>;
type Hits = BTreeMap<String, Hit>;

struct Roll {
    offset: u64,
    hits: Arc<Hits>,
}

/// Group by duration magnitude so a single sustained note never forces a
/// scan of every shorter note between its start and the viewport.
#[derive(Default)]
pub(crate) struct Part {
    lengths: BTreeMap<u32, BTreeMap<(u64, String), u64>>,
    roll: Mutex<Option<Roll>>,
}

impl Part {
    fn change(&mut self, key: &str, old: Option<&Note>, next: Option<&Note>) {
        if let Some(n) = old {
            let class = n.duration.max(1).leading_zeros();
            if let Some(times) = self.lengths.get_mut(&class) {
                times.remove(&(n.tick, key.to_owned()));
            }
        }
        if let Some(n) = next {
            self.lengths
                .entry(n.duration.max(1).leading_zeros())
                .or_default()
                .insert((n.tick, key.to_owned()), n.tick.saturating_add(n.duration));
        }
        if let Some(roll) = self.roll.get_mut().unwrap() {
            let hits = Arc::make_mut(&mut roll.hits);
            if let Some(hit) = next.and_then(|n| Self::hit(n, roll.offset)) {
                hits.insert(key.to_owned(), hit);
            } else {
                hits.remove(key);
            }
        }
    }

    fn hit(n: &Note, offset: u64) -> Option<Hit> {
        Some(Hit {
            tick: n.tick.checked_sub(offset)?,
            ..Hit::of(n)
        })
    }

    pub(crate) fn roll(&self, events: &Events, offset: u64) -> Arc<Hits> {
        let mut cache = self.roll.lock().unwrap();
        if let Some(roll) = cache.as_ref().filter(|roll| roll.offset == offset) {
            return roll.hits.clone();
        }
        let hits = Arc::new(
            events
                .iter()
                .filter_map(|(key, n)| Some((key.clone(), Self::hit(n, offset)?)))
                .collect::<Hits>(),
        );
        *cache = Some(Roll {
            offset,
            hits: hits.clone(),
        });
        hits
    }

    /// Return overlapping event IDs in the original stacking and hit-test order.
    pub(crate) fn visible(&self, start: u64, end: u64) -> Vec<&String> {
        let mut keys = Vec::new();
        if start < end {
            for (&class, times) in &self.lengths {
                let low = start.saturating_sub(u64::MAX >> class);
                for ((_, id), &stop) in times.range((low, String::new())..(end, String::new())) {
                    if stop > start {
                        keys.push(id);
                    }
                }
            }
            keys.sort_unstable();
        }
        keys
    }
}

pub(crate) struct Drawing {
    main: Part,
    parts: BTreeMap<String, Part>,
    pitches: [usize; 128],
}

impl Drawing {
    fn new(pattern: &Pattern) -> Self {
        let mut pitches = [0; 128];
        let mut index = |events: &Events| {
            let mut part = Part::default();
            for (key, n) in events {
                pitches[usize::from(n.pitch.min(127))] += 1;
                part.change(key, None, Some(n));
            }
            part
        };
        Self {
            main: index(&pattern.events),
            parts: pattern
                .parts
                .iter()
                .map(|(id, notes)| (id.clone(), index(notes)))
                .collect(),
            pitches,
        }
    }

    pub(crate) fn part(&self, primary: &str, track: &str) -> Option<&Part> {
        if primary == track {
            Some(&self.main)
        } else {
            self.parts.get(track)
        }
    }

    pub(crate) fn pitch_rows(&self) -> ([usize; 128], usize) {
        let mut rows = [0; 128];
        let mut count = 0;
        for (pitch, &n) in self.pitches.iter().enumerate().rev() {
            if n > 0 {
                rows[pitch] = count;
                count += 1;
            }
        }
        (rows, count)
    }
}

#[derive(Default)]
pub(super) struct Indexes(BTreeMap<String, OnceLock<Drawing>>);

impl Indexes {
    pub(super) fn new(playlist: &Playlist) -> Self {
        Self(
            playlist
                .patterns
                .keys()
                .map(|id| (id.clone(), OnceLock::new()))
                .collect(),
        )
    }
}

impl Pages {
    pub(crate) fn drawing(&self, id: &str) -> &Drawing {
        self.note_indexes.0[id].get_or_init(|| Drawing::new(&self.playlist.patterns[id]))
    }

    pub(crate) fn preview_notes(&mut self, edits: &[Value]) -> anyhow::Result<Option<Vec<Value>>> {
        let Some(path) = edits.first().map(|e| &e["path"]) else {
            return Ok(None);
        };
        let cached = path[2].as_str().and_then(|id| {
            self.note_indexes.0.get(id)?.get()?;
            let pattern = self.playlist.patterns.get(id)?;
            let (events, index) = if path[3] == "parts" {
                (pattern.parts.get(path[4].as_str()?)?, 5)
            } else {
                (&pattern.events, 4)
            };
            let keys = edits
                .iter()
                .filter_map(|e| e["path"][index].as_str())
                .map(|key| (key, events.get(key).cloned()))
                .collect::<BTreeMap<_, _>>();
            Some((id, keys))
        });
        let Some(inverse) =
            self.view
                .preview_notes(&self.clock, &mut self.score, &mut self.playlist, edits)?
        else {
            return Ok(None);
        };
        if let Some((id, keys)) = cached {
            let drawing = self.note_indexes.0.get_mut(id).unwrap().get_mut().unwrap();
            let pattern = &self.playlist.patterns[id];
            let (events, part) = if path[3] == "parts" {
                let track = path[4].as_str().unwrap();
                (&pattern.parts[track], drawing.parts.get_mut(track).unwrap())
            } else {
                (&pattern.events, &mut drawing.main)
            };
            for (key, old) in keys {
                let next = events.get(key);
                if let Some(n) = &old {
                    drawing.pitches[usize::from(n.pitch.min(127))] -= 1;
                }
                if let Some(n) = next {
                    drawing.pitches[usize::from(n.pitch.min(127))] += 1;
                }
                part.change(key, old.as_ref(), next);
            }
        }
        self.revision = Self::revision();
        Ok(Some(inverse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn overlapping_windows_keep_sustains_and_the_original_paint_order() {
        let mut index = Part::default();
        let mut events = Events::new();
        for i in 0..5000 {
            let key = format!("event-{}", 5000 - i);
            let note = Note {
                tick: i * 240,
                duration: if i == 0 { 1_000_000 } else { 30 << (i % 8) },
                ..Default::default()
            };
            index.change(&key, None, Some(&note));
            events.insert(key, note);
        }
        for (from, to) in [
            (0, 1),
            (500_000, 500_240),
            (1_000_000, 1_010_000),
            (0, 2_000_000),
        ] {
            let expected = events
                .iter()
                .filter(|(_, n)| n.tick < to && n.tick + n.duration > from)
                .map(|(k, _)| k)
                .collect::<Vec<_>>();
            assert_eq!(index.visible(from, to), expected);
        }
        assert!(index.visible(42, 42).is_empty());
    }

    #[test]
    fn preview_and_undo_update_visible_parts_and_trimmed_rolls() -> anyhow::Result<()> {
        let score = json!({
            "tracks":{
                "keys":{"kind":"instrument","name":"Keys","position":0},
                "bass":{"kind":"instrument","name":"Bass","position":1}
            },
            "playlist":{
                "samplers":{"keys":{},"bass":{}},
                "patterns":{"p":{"name":"P",
                    "events":{"a":{"tick":0,"duration":480,"pitch":60,"velocity":100}},
                    "parts":{"bass":{"a":{"tick":960,"duration":480,"pitch":36,"velocity":100}}}
                }},
                "placements":{
                    "one":{"pattern":"p","tick":0,"track":"keys"},
                    "two":{"pattern":"p","tick":3840,"track":"keys","offset":960}
                }
            }
        });
        let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
        let view = philoop::PlaylistView::new(&clock, &score)?;
        let mut pages = Pages::new(score, clock, view)?;
        let roll = |d: &Pages, offset| {
            d.drawing("p").parts["bass"].roll(&d.playlist.patterns["p"].parts["bass"], offset)
        };
        let before = roll(&pages, 960);
        assert_eq!(before["a"].tick, 0);
        assert!(Arc::ptr_eq(&before, &roll(&pages, 960)));
        let inverse = pages
            .preview_notes(&[
                json!({"path":["playlist","patterns","p","parts","bass","a","tick"],"value":1920}),
                json!({"path":["playlist","patterns","p","parts","bass","a","pitch"],"value":60}),
            ])?
            .unwrap();
        assert_eq!(before["a"].pitch, 36);
        assert_eq!(roll(&pages, 960)["a"].tick, 960);
        assert_eq!(pages.drawing("p").pitch_rows().1, 1);
        assert!(pages.drawing("p").parts["bass"]
            .visible(960, 1440)
            .is_empty());
        assert_eq!(pages.drawing("p").main.visible(0, 480).len(), 1);
        pages.preview_notes(&inverse)?.unwrap();
        assert_eq!(pages.drawing("p").pitch_rows().1, 2);
        assert_eq!(roll(&pages, 960), before);
        let (next, _) = pages.project(&[
            json!({"path":["playlist","placements","two","tick"],"value":7200}),
            json!({"path":["playlist","placements","two","offset"],"value":1200}),
            json!({"path":["tempo"],"value":[[0,90]]}),
        ])?;
        assert_ne!(next.revision, pages.revision);
        assert!(roll(&next, 1200).is_empty());
        assert_eq!(roll(&next, 0)["a"].tick, 960);
        assert_eq!(
            next.view,
            philoop::PlaylistView::new(&next.clock, &next.score)?
        );
        Ok(())
    }
}
