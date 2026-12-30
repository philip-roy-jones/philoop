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

pub(super) fn fresh_id(d: &Pages, row: &str, taken: &mut BTreeSet<String>) -> String {
    let lane = row_lane(d, row).expect("saved automation row");
    let clips = lane.clips(Meter::read(&d.score).unwrap().bar());
    (1u64..)
        .map(|n| n.to_string())
        .find(|id| !clips.iter().any(|c| c.id == *id) && taken.insert(format!("{row}/{id}")))
        .unwrap()
}

pub(super) fn label(d: &Pages, row: &str) -> String {
    let (track, key) = row.split_once('/').unwrap();
    if track.is_empty() {
        format!("Automation {key}")
    } else {
        let owner = d
            .view
            .tracks
            .iter()
            .find(|t| t.id == track)
            .map_or("Master", |t| &t.name);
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
        .iter()
        .filter_map(move |(row, &track)| {
            let lane = row_lane(d, row)?;
            Some(
                lane.clips(bar)
                    .iter()
                    .map(|clip| Item {
                        pick: Pick::Automation(row.clone(), clip.id.clone()),
                        track,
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

pub(super) fn compatible(d: &Pages, from: &str, to: &str) -> bool {
    let (Some(a), Some(b)) = (row_lane(d, from), row_lane(d, to)) else {
        return false;
    };
    if a.mode != b.mode {
        return false;
    }
    if from.starts_with('/') || to.starts_with('/') {
        return from.starts_with('/') && to.starts_with('/');
    }
    let resolve = |row: &str| {
        let (track, param) = row.split_once('/')?;
        philoop_music::parameter::resolve(&d.score, track, param)
            .ok()
            .flatten()
    };
    resolve(from)
        .zip(resolve(to))
        .is_some_and(|(a, b)| a.compatible(&b))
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
        ops.push(op(
            row,
            ClipEdit::Add {
                id: id.clone(),
                tick,
                length: clip.length,
                source: clip.lane(lane.mode),
            },
        ));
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
        created.insert(Pick::Automation(row.clone(), id));
    }
}
