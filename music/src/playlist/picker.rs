//! The order of the cards in the picker's tabs, apart from the Instrument rack
//! and the Playlist's lanes. A card is `midi:<pattern>`, `audio:<track>`,
//! `clip:<audio clip>` for a recording its track's card doesn't hold, or
//! `automation:<row>`.
use super::*;
use std::cmp::Reverse;

/// The cards of each tab from top to bottom.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picker {
    pub midi: Vec<String>,
    pub audio: Vec<String>,
    pub automation: Vec<String>,
}

impl Picker {
    pub fn cards(&self) -> impl Iterator<Item = &String> {
        self.midi.iter().chain(&self.audio).chain(&self.automation)
    }
}

fn entries(map: &Value) -> impl Iterator<Item = (&String, &Value)> {
    map.as_object().into_iter().flatten()
}

fn has_own_card(score: &Value, clip: &Value) -> bool {
    let track = clip["track"].as_str().unwrap_or_default();
    score["tracks"][track]["kind"] == "audio"
        && score["playlist"]["audio_sources"][track]["take"] != clip["take"]
}

fn cards(score: &Value) -> BTreeSet<String> {
    let list = &score["playlist"];
    let midi = entries(&list["patterns"]).map(|(id, _)| format!("midi:{id}"));
    let audio = entries(&score["tracks"])
        .filter(|(_, track)| track["kind"] == "audio")
        .map(|(id, _)| format!("audio:{id}"));
    let clips = entries(&score["clips"])
        .filter(|(_, clip)| has_own_card(score, clip))
        .map(|(id, _)| format!("clip:{id}"));
    let curves = entries(&list["curves"]).map(|(id, _)| format!("automation:/{id}"));
    let direct = entries(&list["automation"]).flat_map(|(owner, lanes)| {
        entries(lanes).map(move |(parameter, _)| format!("automation:{owner}/{parameter}"))
    });
    midi.chain(audio)
        .chain(clips)
        .chain(curves)
        .chain(direct)
        .collect()
}

/// Pads numbers, so that `midi.9` sorts before `midi.10`.
fn natural(id: &str) -> String {
    let mut key = String::new();
    for part in id.split_inclusive(|c: char| !c.is_ascii_digit()) {
        let digits = part.trim_end_matches(|c: char| !c.is_ascii_digit());
        if !digits.is_empty() {
            key.push_str(&format!("{digits:0>20}"));
        }
        key.push_str(&part[digits.len()..]);
    }
    key
}

/// Whether an edit's path names a card's number. A song holds the map only
/// while it has one, so numbering the first card stays as independent of other
/// edits as numbering any later card.
pub(crate) fn is_card(path: &[Value]) -> bool {
    path.len() == 3 && path[0] == "playlist" && path[1] == "picker"
}

pub(crate) fn picker_edits(edits: &[Value]) -> bool {
    !edits.is_empty()
        && edits.iter().all(|e| {
            e["path"]
                .as_array()
                .is_some_and(|p| is_card(p) && p[2].is_string())
        })
}

pub(crate) fn check_picker(score: &Value, after: &Value) -> Result<()> {
    if let Some(map) = after["playlist"].get("picker") {
        let list = &score["playlist"];
        let allowed = |card: &str| match card.split_once(':') {
            Some(("midi", id)) => list["patterns"].get(id).is_some(),
            Some(("audio", id)) => score["tracks"][id]["kind"] == "audio",
            Some(("clip", id)) => score["clips"]
                .get(id)
                .is_some_and(|c| has_own_card(score, c)),
            Some(("automation", id)) => match id.split_once('/') {
                Some(("", id)) => list["curves"].get(id).is_some(),
                Some((owner, key)) => list["automation"][owner].get(key).is_some(),
                _ => false,
            },
            _ => false,
        };
        let numbers = map.as_object().context("Expected picker numbers")?;
        ensure!(!numbers.is_empty(), "Empty picker map");
        for (card, number) in numbers {
            ensure!(
                allowed(card) && number.as_u64().is_some_and(|n| n > 0),
                "Invalid picker number for {card}"
            );
        }
    }
    Ok(())
}

/// Put the cards an edit adds above all the others, and forget the ones it
/// removes. Undo and redo bring back the numbers they recorded instead.
pub(crate) fn number_cards(before: &Value, after: &mut Value) {
    let saved = &after["playlist"]["picker"];
    if !(before["playlist"].is_object() && after["playlist"].is_object())
        || !(saved.is_object() || saved.is_null())
    {
        return;
    }
    let (old, new) = (cards(before), cards(after));
    let mut picker = saved.as_object().cloned().unwrap_or_default();
    picker.retain(|card, _| new.contains(card));
    let mut added: Vec<_> = new
        .difference(&old)
        .filter(|card| !picker.contains_key(*card))
        .collect();
    added.sort_by_cached_key(|card| Reverse(natural(card)));
    let mut top = picker.values().filter_map(Value::as_u64).max().unwrap_or(0);
    for card in added {
        top = top.saturating_add(1);
        picker.insert(card.clone(), json!(top));
    }
    picker.retain(|_, number| *number != 0);
    let list = after["playlist"].as_object_mut().unwrap();
    if picker.is_empty() {
        list.remove("picker");
    } else {
        list.insert("picker".into(), picker.into());
    }
}

impl Playlist {
    /// Higher is nearer the top. Cards without a number sit underneath.
    pub fn card_number(&self, card: &str) -> u64 {
        self.picker.get(card).copied().unwrap_or(0)
    }

    pub fn sort_cards(&self, cards: &mut [String]) {
        cards.sort_by_key(|card| Reverse(self.card_number(card)));
    }

    /// Audio and automation cards in Playlist order. Moving these cards
    /// leaves the MIDI tab untouched and needs no MIDI placements.
    pub fn unnumbered(&self, score: &Value, clock: &Clock) -> Result<Picker> {
        let order = self.playlist_order(&track_tree(score)?);
        self.movable_cards(score, clock, &order)
    }

    fn movable_cards(&self, score: &Value, clock: &Clock, order: &[String]) -> Result<Picker> {
        let mut picker = Picker::default();
        let mut clips: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (id, clip) in entries(&score["clips"]).filter(|(_, clip)| has_own_card(score, clip)) {
            let track = clip["track"].as_str().unwrap_or_default();
            let start = clock.span(score, &clip["span"])?[0];
            clips.entry(track).or_default().push((start, id));
        }
        for id in order {
            if id.contains('/') {
                picker.automation.push(format!("automation:{id}"));
            } else if score["tracks"][id]["kind"] == "audio" {
                let mut own = clips.remove(id.as_str()).unwrap_or_default();
                own.sort();
                if own.is_empty() || self.audio_sources.contains_key(id) {
                    picker.audio.push(format!("audio:{id}"));
                }
                picker
                    .audio
                    .extend(own.iter().map(|(_, clip)| format!("clip:{clip}")));
            }
        }
        Ok(picker)
    }

    pub fn picker(&self, score: &Value, clock: &Clock) -> Result<Picker> {
        let order = self.playlist_order(&track_tree(score)?);
        let mut picker = self.movable_cards(score, clock, &order)?;
        let place: BTreeMap<_, _> = order.iter().zip(0usize..).collect();
        let mut first: BTreeMap<&str, _> = BTreeMap::new();
        for (id, p) in &self.placements {
            let at = (
                place.get(&p.track).copied().unwrap_or(usize::MAX),
                p.tick,
                id,
            );
            first
                .entry(&p.pattern)
                .and_modify(|first| *first = at.min(*first))
                .or_insert(at);
        }
        let mut patterns: Vec<_> = self.patterns.keys().collect();
        patterns.sort_by_key(|id| {
            let at = first.get(id.as_str());
            (at.is_none(), at)
        });
        picker.midi = patterns.iter().map(|id| format!("midi:{id}")).collect();
        for tab in [&mut picker.midi, &mut picker.audio, &mut picker.automation] {
            self.sort_cards(tab);
        }
        Ok(picker)
    }

    /// Put an audio or automation card right under another one, or on top.
    /// Only cards that would otherwise end up out of order get a new number.
    pub fn move_card_edits(
        &self,
        score: &Value,
        clock: &Clock,
        card: &str,
        below: Option<&str>,
    ) -> Result<Vec<Value>> {
        let Picker {
            audio, automation, ..
        } = self.unnumbered(score, clock)?;
        let cards = [audio, automation]
            .into_iter()
            .find(|tab| tab.iter().any(|id| id == card))
            .with_context(|| format!("Choose an audio or automation card ({card})"))?;
        let number = |i: usize| self.card_number(&cards[i]);
        let mut shown: Vec<_> = (0..cards.len()).collect();
        shown.sort_by_key(|&i| Reverse(number(i)));
        let mut next = shown.clone();
        next.retain(|&i| cards[i] != card);
        let at = match below {
            Some(id) => next
                .iter()
                .position(|&i| cards[i] == id)
                .map(|i| i + 1)
                .with_context(|| format!("Choose another card in the same tab ({id})"))?,
            None => 0,
        };
        let moved = cards.iter().position(|id| id == card).unwrap();
        next.insert(at, moved);
        if next == shown {
            return Ok(vec![]);
        }
        let mut edits = vec![];
        let mut under = None;
        for &i in next.iter().rev() {
            let mut top = (if i == moved { 0 } else { number(i) }, Reverse(i));
            if let Some((number, _)) = under.filter(|under| top < *under) {
                top.0 = number.saturating_add(1);
            }
            if top.0 != number(i) {
                edits.push(put(
                    json!(["playlist", "picker", cards[i]]),
                    (top.0 > 0).then(|| json!(top.0)),
                ));
            }
            under = Some(top);
        }
        Ok(edits)
    }

    /// An automation row that moves to another channel keeps its card's place.
    pub(super) fn rename_card(&self, from: &str, to: &str) -> Value {
        json!({
            "path":["playlist","picker",format!("automation:{to}")],
            "value":self.card_number(&format!("automation:{from}"))
        })
    }
}
