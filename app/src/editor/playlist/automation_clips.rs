use super::*;
use philoop_music::automation::{AutomationClip, ClipEdit, Lane};
use std::borrow::Cow;

pub(super) fn row_lane<'a>(d: &'a Pages, row: &str) -> Option<&'a Lane> {
    let (track, key) = row.split_once('/')?;
    if track.is_empty() {
        Some(&d.playlist.curves.get(key)?.lane)
    } else {
        d.playlist.automation.get(track)?.get(key)
    }
}

pub(super) fn clip<'a>(d: &'a Pages, row: &str, id: &str) -> Option<Cow<'a, AutomationClip>> {
    match row_lane(d, row)?.clips(Meter::read(&d.score).ok()?.bar()) {
        Cow::Borrowed(clips) => clips.iter().find(|c| c.id == id).map(Cow::Borrowed),
        Cow::Owned(clips) => clips.into_iter().find(|c| c.id == id).map(Cow::Owned),
    }
}

pub(super) fn op(row: &str, edit: ClipEdit) -> Value {
    json!({"op":"automation_clip","track":row,"edit":edit})
}

pub(super) fn curve_length(d: &Pages, row: &str, bar: u64) -> u64 {
    row.strip_prefix('/')
        .and_then(|id| d.playlist.curves.get(id))
        .map_or(bar, |c| c.source_length(bar))
}

pub(super) fn place_curve(d: &Pages, row: &str, id: String, tick: u64) -> Value {
    let length = curve_length(d, row, Meter::read(&d.score).unwrap().bar());
    placement(row, id, tick, length)
}

fn placement(row: &str, id: String, tick: u64, length: u64) -> Value {
    json!({"op":"automation_clip","track":row,"edit":{"action":"add","id":id,"tick":tick,"length":length}})
}

pub(super) fn fresh_id(d: &Pages, row: &str, taken: &mut BTreeSet<String>) -> String {
    let lane = row_lane(d, row).expect("saved automation row");
    let clips = lane.clips(Meter::read(&d.score).unwrap().bar());
    (1u64..)
        .map(|n| n.to_string())
        .find(|id| !clips.iter().any(|c| c.id == *id) && taken.insert(format!("{row}/{id}")))
        .unwrap()
}

pub(super) fn owner_name<'a>(d: &'a Pages, track: &str) -> &'a str {
    d.view
        .tracks
        .iter()
        .find(|t| t.id == track)
        .map_or("Master", |t| &t.name)
}

pub(super) fn label(d: &Pages, row: &str) -> String {
    let (track, key) = row.split_once('/').unwrap();
    if track.is_empty() {
        format!("Automation {key}")
    } else {
        let owner = owner_name(d, track);
        let parameter = philoop_music::parameter::resolve(&d.score, track, key)
            .ok()
            .flatten()
            .map_or_else(
                || key.rsplit('/').next().unwrap_or(key).to_owned(),
                |p| p.name,
            );
        format!("{owner} · {parameter}")
    }
}

pub(super) fn color(d: &Pages, row: &str) -> Color32 {
    let (track, _) = row.split_once('/').unwrap();
    if track.is_empty() {
        return COLORS[4];
    }
    d.view.tracks.iter().find(|t| t.id == track).map_or_else(
        || {
            d.score["tracks"]["backing"]["color"]
                .as_str()
                .and_then(parse_hex_color)
                .unwrap_or(COLORS[2])
        },
        track_color,
    )
}

pub(super) fn items<'a>(d: &'a Pages, rows: &'a Rows) -> impl Iterator<Item = Item> + 'a {
    let bar = Meter::read(&d.score).unwrap().bar();
    rows.number
        .keys()
        .filter_map(move |row| {
            let lane = row_lane(d, row)?;
            Some(
                lane.clips(bar)
                    .iter()
                    .enumerate()
                    .map(|(index, clip)| Item {
                        index,
                        pick: Pick::Automation(row.clone(), clip.id.clone()),
                        track: rows.position(row, clip.row).unwrap_or(1),
                        span: [clip.tick as f64, (clip.tick + clip.length) as f64],
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
}

pub(super) fn slice(
    d: &Pages,
    row: &str,
    id: &str,
    at: u64,
    delete_shorter: bool,
    taken: &mut BTreeSet<String>,
) -> Option<Vec<Value>> {
    let c = clip(d, row, id)?;
    let end = c.tick + c.length;
    if at <= c.tick || at >= end {
        return None;
    }
    let id = id.to_owned();
    let edit = if delete_shorter {
        let (tick, length) = if at - c.tick < end - at {
            (at, end - at)
        } else {
            (c.tick, at - c.tick)
        };
        ClipEdit::Trim { id, tick, length }
    } else {
        ClipEdit::Slice {
            id,
            at,
            new_id: fresh_id(d, row, taken),
        }
    };
    Some(vec![op(row, edit)])
}

pub(super) fn duplicate(
    d: &Pages,
    row: &str,
    id: &str,
    tick: u64,
    linked: bool,
    taken: &mut BTreeSet<String>,
    created: &mut BTreeSet<Pick>,
) -> Value {
    let new_id = fresh_id(d, row, taken);
    created.insert(Pick::Automation(row.to_owned(), new_id.clone()));
    op(
        row,
        ClipEdit::Duplicate {
            id: id.to_owned(),
            tick,
            new_id,
            linked,
        },
    )
}

pub(super) struct Copied {
    pub row: String,
    pub clip: AutomationClip,
    pub relative: u64,
}

impl Copied {
    pub fn paste(
        &self,
        d: &Pages,
        base: u64,
        taken: &mut BTreeSet<String>,
        created: &mut BTreeSet<Pick>,
        ops: &mut Vec<Value>,
    ) {
        let row = &self.row;
        let Some(lane) = row_lane(d, row) else { return };
        let id = fresh_id(d, row, taken);
        let clip = &self.clip;
        let tick = base.saturating_add(self.relative);
        ops.push(if row.starts_with('/') {
            placement(row, id.clone(), tick, clip.length)
        } else {
            op(
                row,
                ClipEdit::Add {
                    id: id.clone(),
                    tick,
                    length: clip.length,
                    source: clip.lane(lane.mode),
                },
            )
        });
        let pick = Pick::Automation(row.clone(), id.clone());
        if let Some(n) = clip.row {
            ops.push(lanes::position(&pick, n));
        }
        let mut offset = clip.offset;
        while offset > 0 {
            let delta = offset.min(i64::MAX as u64);
            offset -= delta;
            ops.push(op(
                row,
                ClipEdit::Slip {
                    id: id.clone(),
                    delta: delta as i64,
                },
            ));
        }
        if clip.mute {
            ops.push(op(
                row,
                ClipEdit::Mute {
                    id: id.clone(),
                    mute: true,
                },
            ));
        }
        created.insert(pick);
    }
}
