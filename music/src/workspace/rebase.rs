use super::{admission, difference, read_state, requested, store, string, Access};
use crate::score::same;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

#[cfg(test)]
mod tests;

pub(super) fn sequence(token: &str, identity: &str, last: u64) -> Result<u64> {
    let (id, number) = token.rsplit_once('.').context("Invalid edit revision")?;
    ensure!(id == identity, "This edit belongs to a different song");
    let seq: u64 = number.parse().context("Invalid edit revision")?;
    ensure!(
        number == seq.to_string() && seq <= last,
        "Unknown edit revision"
    );
    Ok(seq)
}

/// Plan a command against the exact version the editor saw. Historical views
/// intentionally omit today's undo and redo targets.
pub fn edit_base(path: &Path, expected: &str, actor: &str) -> Result<Value> {
    let path = path.canonicalize()?;
    let state = store::retry_journal(|| {
        read_state(&path, 0, Some(actor), None, Access::Read, Some(expected))
    })?;
    Ok(state.view)
}

#[derive(Default)]
struct Intervening {
    removed: BTreeSet<Vec<String>>,
    agents: BTreeSet<Vec<String>>,
    others: BTreeSet<Vec<String>>,
}

/// A deleted ID might have been reused by a different object even if its
/// content looks identical. Look for removals since the original operation.
fn intervening(path: &Path, base: &Value, current: &Value, musician: bool) -> Result<Intervening> {
    let mut db = admission::open(path, Access::Read)?;
    let tx = db.transaction()?;
    let (id, last) = store::head(&tx)?;
    let end = sequence(string(current, "token")?, &id, last)?;
    let mut seq = sequence(string(base, "token")?, &id, end)?;
    let mut later = Intervening::default();
    let mut q =
        tx.prepare("SELECT sequence,edits,actor FROM changes WHERE sequence > ? AND sequence <= ? ORDER BY sequence")?;
    let mut rows = q.query([seq, end])?;
    while let Some(row) = rows.next()? {
        seq += 1;
        ensure!(row.get::<_, u64>(0)? == seq, "Gap in edit history");
        let edits: Vec<Value> = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        let actor = row.get_ref(2)?.as_str()?;
        for edit in edits {
            let p = &edit["path"];
            if edit.get("value").is_none()
                || (matches!(p[0].as_str(), Some("instruments" | "effects")) && p[2].is_null())
            {
                later.removed.insert(serde_json::from_value(p.clone())?);
            }
            if musician {
                let path = serde_json::from_value(p.clone())?;
                if actor == "agent" || actor.starts_with("agent/") {
                    later.agents.insert(path);
                } else {
                    later.others.insert(path);
                }
            }
        }
    }
    ensure!(end == seq, "Missing edits");
    Ok(later)
}

/// Reconcile a plan made on a verified original view with the latest song.
/// Submit the returned changes with the *current* token. If a writer wins
/// that race, retry from the original plan, never from a partial merge.
pub fn rebase_edits(
    path: &Path,
    base: &Value,
    current: &Value,
    edits: &[Value],
    command: &Value,
    musician: bool,
) -> Result<Vec<Value>> {
    let path = path.canonicalize()?;
    let later = store::retry_journal(|| intervening(&path, base, current, musician))?;
    Rebase {
        base: &base["score"],
        current: &current["score"],
        later,
    }
    .rebase(edits, command)
}

/// Reconcile a local preview with the editor's confirmed state. Publication
/// additionally checks the identity and history of the stored song.
pub fn rebase_score(
    base: &Value,
    current: &Value,
    edits: &[Value],
    command: &Value,
) -> Result<Vec<Value>> {
    Rebase {
        base,
        current,
        later: Intervening::default(),
    }
    .rebase(edits, command)
}

struct Rebase<'a> {
    base: &'a Value,
    current: &'a Value,
    later: Intervening,
}

fn at<'a>(score: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(score, |v, key| v.get(*key))
}

fn conflict(path: &[&str]) -> anyhow::Error {
    let field: String = path.join(" / ").chars().take(180).collect();
    anyhow::anyhow!(
        "Edit conflict. {field} changed. Review the current value before applying this edit."
    )
}

impl Rebase<'_> {
    fn present(&self, path: &[&str]) -> Result<()> {
        if !self.later.removed.is_empty() {
            let key = path.iter().map(|k| k.to_string()).collect::<Vec<_>>();
            for n in 1..=key.len() {
                if self.later.removed.contains(&key[..n]) {
                    return Err(conflict(&path[..n]));
                }
            }
        }
        if at(self.base, path).is_some() && at(self.current, path).is_none() {
            return Err(conflict(path));
        }
        Ok(())
    }

    fn unchanged(&self, path: &[&str]) -> Result<()> {
        self.present(path)?;
        ensure!(
            same(at(self.base, path), at(self.current, path)),
            conflict(path)
        );
        Ok(())
    }

    fn check_descendants(&self, path: &[&str]) -> Result<()> {
        if !at(self.current, path).is_some_and(Value::is_object) {
            return Ok(());
        }
        let key = path.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if self
            .later
            .removed
            .range(key.clone()..)
            .next()
            .is_some_and(|p| p.starts_with(&key))
        {
            return Err(conflict(path));
        }
        Ok(())
    }

    fn clip(&self, clip: &str, op: &str) -> Result<()> {
        let p = &self.base["playlist"]["placements"][clip];
        let Some(pattern) = p["pattern"].as_str() else {
            if let Some(id) = clip.strip_prefix("midi/") {
                self.unchanged(&["playlist", "patterns", id, "track"])?;
            }
            return Ok(());
        };
        self.unchanged(&["playlist", "placements", clip, "pattern"])?;
        self.unchanged(&["playlist", "placements", clip, "track"])?;
        if let Some(id) = p["track"].as_str() {
            self.present(&["tracks", id])?;
        }
        if matches!(
            op,
            "unlink_clip" | "duplicate_clip" | "merge_clips" | "slice_clip" | "slip_clip"
        ) {
            self.unchanged(&["playlist", "patterns", pattern])?;
            self.unchanged(&["playlist", "placements", clip])?;
            self.unchanged(&["meter"])?;
        }
        Ok(())
    }

    fn reads(&self, command: &Value) -> Result<()> {
        let op = string(command, "op")?;
        if let Some(watch) = command.get("watch") {
            for path in watch.as_array().context("Expected score paths")? {
                let keys = path
                    .as_array()
                    .context("Expected a score path")?
                    .iter()
                    .map(|key| key.as_str().context("Expected a score path key"))
                    .collect::<Result<Vec<_>>>()?;
                self.unchanged(&keys)?;
                self.check_descendants(&keys)?;
            }
        }
        for clip in command["clip"].as_str().into_iter().chain(
            command["clips"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        ) {
            self.clip(clip, op)?;
        }
        for key in ["track", "instrument", "output"] {
            if let Some(id) = command[key].as_str() {
                self.present(&["tracks", id])?;
            }
        }
        if let Some(id) = command["pattern"].as_str() {
            self.present(&["playlist", "patterns", id])?;
        }
        if op == "section" {
            if command["replace"] == true || command["remove"] == true {
                self.unchanged(&["regions", string(command, "name")?])?;
            }
            if let Some(source) = command["span"].as_str() {
                self.unchanged(&["regions", source])?;
            }
        }
        if let Some(track) = command["track"].as_str() {
            match op {
                "clone_track" | "delete_track" => {
                    self.unchanged(&["tracks", track])?;
                    self.unchanged(&["instruments", track])?;
                    for map in ["samplers", "audio_sources", "automation"] {
                        self.unchanged(&["playlist", map, track])?;
                    }
                }
                "instrument" => {
                    self.unchanged(&["instruments", track])?;
                    self.unchanged(&["playlist", "samplers", track])?;
                }
                "sampler" | "load_sample" => {
                    self.unchanged(&["playlist", "samplers", track, "take"])?;
                }
                "place_audio" | "import" => {
                    self.unchanged(&["playlist", "audio_sources", track])?;
                }
                "audio_source" => self.unchanged(&["playlist", "audio_sources", track, "take"])?,
                "add_effect" | "replace_effect" => {
                    let track = crate::playlist::master_key(track);
                    let slots = |score: &Value| -> Result<_> {
                        let p = crate::playlist::Playlist::read(score)?;
                        Ok(crate::playlist::resolve_slots(
                            score,
                            &p.bypassed,
                            &p.fx,
                            track,
                        ))
                    };
                    let old = slots(self.base)?;
                    let slot = match command["slot"].as_u64() {
                        Some(n) => n.saturating_sub(1) as usize,
                        None => old
                            .iter()
                            .position(Option::is_none)
                            .context("No free slot")?,
                    };
                    ensure!(
                        old.get(slot) == slots(self.current)?.get(slot),
                        "Edit conflict. FX slot {} on {track} changed.",
                        slot + 1
                    );
                }
                _ => {}
            }
        }
        if command["edits"]
            .as_array()
            .is_some_and(|a| a.iter().any(|e| e.get("frames").is_some()))
        {
            self.unchanged(&["tempo"])?;
        }
        Ok(())
    }

    fn rebase(&self, edits: &[Value], command: &Value) -> Result<Vec<Value>> {
        ensure!(
            self.base.is_object() && self.current.is_object(),
            "Missing score"
        );
        self.reads(command)?;
        let proposed = requested(self.base, edits)?;
        let changes = difference(self.base, &proposed);
        for edit in &changes {
            let path = edit["path"].as_array().context("Missing edit path")?;
            let keys = path.iter().map(|k| k.as_str().unwrap()).collect::<Vec<_>>();
            if !crate::playlist::is_card(path) {
                self.present(&keys[..keys.len() - 1])?;
            }
            if edit.get("value").is_none() {
                self.check_descendants(&keys)?;
            }
            match keys.as_slice() {
                ["instruments" | "effects", ..] => self.processor(&keys, command)?,
                ["tracks", id, _, ..] => self.unchanged(&["tracks", id, "kind"])?,
                ["clips", id, _, ..] => {
                    self.unchanged(&["clips", id, "take"])?;
                    self.unchanged(&["clips", id, "track"])?;
                }
                ["playlist", "patterns", id, "events", ..] => {
                    self.unchanged(&["playlist", "patterns", id, "track"])?;
                }
                ["playlist", "patterns", _, "parts", track, ..] => {
                    self.present(&["tracks", track])?;
                }
                ["playlist", "placements", id, ..] => {
                    self.clip(id, "arrange")?;
                    let place = &proposed["playlist"]["placements"][id];
                    if let Some(pattern) = place["pattern"].as_str() {
                        self.present(&["playlist", "patterns", pattern])?;
                    }
                    if let Some(track) = place["track"].as_str() {
                        self.present(&["tracks", track])?;
                    }
                }
                _ => {}
            }
        }
        let merged = merge(
            Some(self.base),
            Some(&proposed),
            Some(self.current),
            &mut vec![],
            &self.later,
        )?
        .context("Missing score")?;
        Ok(difference(self.current, &merged))
    }

    fn processor(&self, keys: &[&str], command: &Value) -> Result<()> {
        let [kind, id, ..] = keys else {
            return Ok(());
        };
        let path = &[*kind, *id];
        if keys.len() == 2 || matches!(command["op"].as_str(), Some("plugin_tool" | "load_preset"))
        {
            return self.unchanged(path);
        }
        for key in ["op", "files", "source"] {
            self.unchanged(&[kind, id, key])?;
        }
        if command["op"] == "plugin_set" && command["state"].is_object() {
            return self.unchanged(path);
        }
        Ok(())
    }
}

impl Intervening {
    /// Only explicit edits of scalar controls on surviving objects can
    /// supersede an agent. Another musician's change still needs review.
    fn yields_to_musician(&self, path: &[&str], values: [Option<&Value>; 3]) -> bool {
        if self.agents.is_empty() {
            return false;
        }
        let safe = match path {
            ["tempo"] => values.into_iter().all(|map| {
                map.and_then(Value::as_array).is_some_and(|points| {
                    points.len() == 1 && points[0][0] == 0 && points[0][1].is_number()
                })
            }),
            ["tracks", _, "gain" | "pan" | "mute" | "solo" | "stereo_sep" | "swing_mix" | "invert_phase"
            | "swap_stereo" | "fx_enabled"]
            | ["playlist", "placements", _, "row" | "tick" | "length" | "offset" | "mute"]
            | ["playlist", "rows", _, "mute" | "solo"]
            | ["playlist", "patterns", _, "events", _, _]
            | ["playlist", "patterns", _, "parts", _, _, _] => values
                .into_iter()
                .flatten()
                .all(|v| v.is_boolean() || v.is_number()),
            _ => false,
        };
        if !safe {
            return false;
        }
        let key = path.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        self.agents.contains(&key) && !(1..=key.len()).any(|n| self.others.contains(&key[..n]))
    }
}

/// A missing map is empty when two writers create independent children of
/// the same collection. A missing entity is never an empty instance.
fn collection(path: &[&str]) -> bool {
    matches!(
        path,
        ["tracks" | "instruments" | "effects" | "takes" | "clips" | "notes" | "regions"]
            | ["tracks", "backing"]
            | [
                "playlist",
                "placements"
                    | "patterns"
                    | "rows"
                    | "markers"
                    | "panels"
                    | "picker"
                    | "samplers"
                    | "fx"
                    | "automation"
                    | "audio_sources"
                    | "graph_positions"
            ]
            | ["playlist", "rows", _]
            | ["playlist", "patterns", _, "parts" | "events"]
            | ["playlist", "patterns", _, "parts", _]
            | ["instruments" | "effects", _, "params"]
            | ["instruments" | "effects", _, "state", "params"]
    )
}

fn merge<'a>(
    base: Option<&'a Value>,
    proposed: Option<&'a Value>,
    current: Option<&'a Value>,
    path: &mut Vec<&'a str>,
    later: &Intervening,
) -> Result<Option<Value>> {
    if same(proposed, base) {
        return Ok(current.cloned());
    }
    if same(current, base)
        || matches!(path.as_slice(), ["playlist", "picker", _])
        || later.yields_to_musician(path, [base, proposed, current])
    {
        return Ok(proposed.cloned());
    }
    if base.is_none()
        && matches!(
            path.as_slice(),
            [
                "tracks" | "clips" | "instruments" | "effects" | "takes" | "regions",
                _
            ] | ["playlist", "patterns" | "placements", _]
                | ["playlist", "patterns", _, "events", _]
                | ["playlist", "patterns", _, "parts", _, _]
        )
        && path.as_slice() != ["tracks", "backing"]
    {
        let id = path.last().unwrap().chars().take(96).collect::<String>();
        anyhow::bail!("Edit conflict. {id} already exists. Choose a new ID.");
    }
    if same(proposed, current)
        && (!proposed.is_some_and(Value::is_object)
            || !(collection(path)
                || matches!(
                    path.as_slice(),
                    [] | ["playlist"] | ["playlist", "patterns", _]
                )))
    {
        return Ok(current.cloned());
    }
    if !collection(path) && (base.is_none() || proposed.is_none() || current.is_none()) {
        return Err(conflict(path));
    }
    if let ["instruments" | "effects", _, "state"] = path.as_slice() {
        if ![base, proposed, current].into_iter().flatten().all(|v| {
            v.as_object()
                .is_some_and(|m| m.len() == 1 && v["params"].is_object())
        }) {
            return Err(conflict(path));
        }
    }
    let map = |v: Option<&'a Value>| match v {
        Some(Value::Object(entities)) => Ok(Some(entities)),
        None => Ok(None),
        _ => Err(conflict(path)),
    };
    let before = map(base)?;
    let after = map(proposed)?;
    let mut result = map(current)?.cloned().unwrap_or_default();
    let keys = before
        .into_iter()
        .chain(after)
        .flat_map(|m| m.keys())
        .collect::<BTreeSet<_>>();
    for key in keys {
        let old = before.and_then(|v| v.get(key));
        let wanted = after.and_then(|v| v.get(key));
        if same(old, wanted) {
            continue;
        }
        path.push(key);
        let change = merge(old, wanted, current.and_then(|v| v.get(key)), path, later)?;
        path.pop();
        if let Some(value) = change {
            result.insert(key.clone(), value);
        } else {
            result.remove(key);
        }
    }
    Ok((!result.is_empty() || proposed.is_some()).then_some(Value::Object(result)))
}
