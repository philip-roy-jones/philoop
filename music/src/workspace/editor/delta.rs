use super::*;

struct Delta {
    edits: Vec<Value>,
    inverse: Vec<Value>,
    check_timeline: bool,
}

/// Isolate changes that keep the same inputs, instruments and mixer routing.
/// Changing any note span or placement requires validating the expanded timeline.
fn local_rows(score: &Value, plan: &[Value], rate: u32, frames: u64) -> Result<Option<Delta>> {
    use crate::playlist::Note;
    if plan.is_empty() || !score["playlist"].is_object() {
        return Ok(None);
    }
    let notes = admission::note_rows(score, plan);
    let placements = score["playlist"]["placements"].is_object()
        && plan.iter().all(|e| {
            let path = &e["path"];
            path[0] == "playlist" && path[1] == "placements" && path[2].is_string()
        });
    let controls = reversal::local_controls(score, plan);
    let timing = crate::playlist::timing::moves(score, plan);
    let lanes = crate::playlist::preview::lane_edits(plan);
    let picker = crate::playlist::picker_edits(plan);
    if notes.is_none() && !controls && !placements && !timing && !lanes && !picker {
        return Ok(None);
    }
    let note_edit = notes.is_some();
    let before = match notes {
        Some(rows) => rows,
        None => admission::touched(score, plan)?,
    };
    let mut next = before.clone();
    apply(&mut next, plan)?;
    preserve_numbers(&before, &mut next);
    let stable_notes = note_edit && crate::score::unchanged_timing(score, &next, plan).is_some();
    if stable_notes {
        for edit in plan {
            let path = edit["path"].as_array().unwrap();
            let mut row = &next;
            for part in &path[..if path[3] == "parts" { 6 } else { 5 }] {
                row = &row[part.as_str().unwrap()];
            }
            let note: Note = serde_json::from_value(row.clone())?;
            ensure!(note.valid(), "Invalid note");
        }
    } else if controls {
        for (id, track) in rows(&next, "tracks")? {
            crate::score::validate_track(score, id, track)?;
        }
        for (id, tick) in rows(&next["playlist"], "markers")? {
            ensure!(
                !id.trim().is_empty() && tick.is_u64(),
                "Invalid marker {id}"
            );
        }
    }
    let edits = difference(&before, &next);
    let inverse = difference(&next, &before);
    let check_timeline = if lanes {
        use crate::playlist::preview::lane_state;
        let changed = lane_state(score, score)? != lane_state(score, &next)?;
        if changed && crate::mixer::has_pattern_outputs(score) {
            return Ok(None);
        }
        changed
    } else if picker {
        if crate::playlist::check_picker(score, &next).is_err() {
            return Ok(None);
        }
        false
    } else {
        !stable_notes
            && !controls
            && !(note_edit
                && crate::playlist::preview::same_window(score, &next, plan, rate, frames))
    };
    Ok(Some(Delta {
        edits,
        inverse,
        check_timeline,
    }))
}

#[test]
fn lane_and_card_deltas_keep_the_full_edit_and_undo_contract() -> Result<()> {
    let score = json!({
        "playlist":{"patterns":{"p":{"events":{}}}},
        "tracks":{"backing":{}, "t":{"kind":"audio","position":0,"name":"Tape"}}
    });
    let check = |plan: Value| local_rows(&score, &[plan], 48000, 96000);
    for (plan, timeline) in [
        (
            json!({"path":["playlist","picker","audio:t"],"value":2}),
            false,
        ),
        (
            json!({"path":["playlist","rows","1"],"value":{"name":"Verse"}}),
            false,
        ),
        (
            json!({"path":["playlist","rows"],"value":{"1":{"mute":true}}}),
            true,
        ),
    ] {
        let expected = project_edits(&score, std::slice::from_ref(&plan))?;
        let change = check(plan)?.unwrap();
        assert_eq!(change.check_timeline, timeline);
        assert_eq!(change.edits, difference(&score, &expected));
        assert_eq!(change.inverse, difference(&expected, &score));
        let undo = local_rows(&expected, &change.inverse, 48000, 96000)?.unwrap();
        assert_eq!(undo.check_timeline, timeline);
        assert_eq!(undo.inverse, change.edits);
        assert_eq!(project_edits(&expected, &undo.edits)?, score);
    }
    for card in [
        "audio:missing",
        "clip:missing",
        "midi:missing",
        "automation:/absent",
    ] {
        let bad = json!({"path":["playlist","picker",card],"value":7});
        assert!(project_picker(&score, std::slice::from_ref(&bad)).is_err());
        assert!(check(bad)?.is_none());
    }
    assert!(check(json!({"path":["playlist","rows","01"],"value":{"solo":true}})).is_err());
    assert!(check(json!({"path":["playlist","rows","4"],"value":{"color":"blue"}})).is_err());
    Ok(())
}

impl ProjectEditor {
    /// Journal a checked change without constructing an export graph. A full
    /// graph request materializes the revision from the journal. Concurrent
    /// writers go through the normal verified rebase and projection path.
    pub fn commit_delta(
        &self,
        path: &Path,
        command: &Value,
        actor: &str,
        saved: Option<&Value>,
        plan: impl FnOnce(&Value, u32) -> Result<Vec<Value>>,
    ) -> Result<Option<Value>> {
        self.commit_delta_after(path, command, actor, saved, &mut || {}, plan)
    }

    /// Plan and verify while the desktop persists its recovery copy. Arrive
    /// at the barrier before the first write. The caller remains responsible
    /// for finishing recovery on rejected plans and nonlocal edits.
    pub fn commit_delta_after(
        &self,
        path: &Path,
        command: &Value,
        actor: &str,
        saved: Option<&Value>,
        before_write: &mut dyn FnMut(),
        plan: impl FnOnce(&Value, u32) -> Result<Vec<Value>>,
    ) -> Result<Option<Value>> {
        let path = path.canonicalize()?;
        let expected = string(command, "token")?;
        let operation = string(command, "operation_id")?;
        let matches =
            |v: &Revision| v.path == path && v.actor == actor && v.view["token"] == expected;
        if !self.current.borrow().as_ref().is_some_and(matches) {
            drop(self.edit_base(&path, expected, actor)?);
        }
        let mut current = self.current.borrow_mut();
        let Some(revision) = current.as_mut().filter(|v| matches(v)) else {
            return Ok(None);
        };
        let view = &revision.view;
        let score = &view["score"];
        let project = &view["project"];
        if project["output"] != "score/mix"
            || !revision.compact
                && (crate::playlist::check_picker(score, score).is_err()
                    || ["instruments", "effects"].into_iter().any(|kind| {
                        score[kind].as_object().is_some_and(|rows| {
                            rows.values().any(|v| {
                                matches!(v["op"].as_str(), Some("native" | "processor" | "pact"))
                            })
                        })
                    })
                    || rows(project, "nodes")?
                        .filter(|(id, _)| !id.starts_with("score/"))
                        .flat_map(|(_, node)| graph::parents(node))
                        .any(|id| id.starts_with("score/")))
        {
            return Ok(None);
        }
        let mut request =
            json!({"op":"edit","expected":expected,"actor":actor,"operation_id":operation});
        let rate = view["rate"].as_u64().context("Missing rate")?.try_into()?;
        let proposal = if matches!(command["op"].as_str(), Some("undo" | "redo")) {
            request["op"] = json!("revert");
            let redo = command["op"] == "redo";
            if let Some(prior) = revision
                .reversal
                .as_ref()
                .filter(|prior| prior.redo == redo)
            {
                request["target"] = json!(expected);
                prior.edits.clone()
            } else {
                let mut db = admission::open(&path, Access::Read)?;
                let tx = db.transaction()?;
                let (id, last) = store::head(&tx)?;
                if expected != format!("{id}.{last}") || stamp(&tx)? != revision.stamp {
                    return Ok(None);
                }
                let mut history = reversal::stacks(&tx, &id, last, Some(actor))?;
                let Some(target) = history[usize::from(redo)].pop() else {
                    return Ok(None);
                };
                request["target"] = json!(target);
                reversal::resolve(&tx, &id, last, &target, score)?
            }
        } else {
            plan(score, rate)?
        };
        let frames = view["frames"].as_u64().context("Missing frames")?;
        let Some(Delta {
            edits,
            inverse,
            check_timeline,
        }) = local_rows(score, &proposal, rate, frames)?
        else {
            return Ok(None);
        };
        if edits.is_empty() {
            return Ok(None);
        }
        let marker = edits
            .iter()
            .any(|e| e["path"][0] == "playlist" && e["path"][1] == "markers");
        let floor = crate::length::floor(&revision.base["project"])?;
        let previous = revision.stamp;
        if view["files"] != revision.base["files"]
            || revision.base["external_nodes"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            check_files(&revision.base["project"], &root(&path)?, &revision.pins)?;
        }
        let mut v = Arc::unwrap_or_clone(std::mem::take(&mut revision.view));
        let commit = (|| {
            apply(&mut v["score"], &edits)?;
            let timing = check_timeline
                && (crate::playlist::timing_edits(&v["score"], &edits)
                    || crate::playlist::preview::lane_edits(&edits));
            let mut dispatched =
                command["direct"] == true && self.working.borrow().as_ref() == Some(&path);
            let mut admitted = || {
                timing
                    .then(|| {
                        store::preview_timing(
                            &path,
                            previous,
                            operation,
                            &edits,
                            std::mem::take(&mut dispatched),
                        )
                    })
                    .flatten()
            };
            if let Some(frames) = admitted() {
                v["frames"] = json!(frames);
            } else if marker || check_timeline {
                let frames = crate::length::end(&v["score"], rate, floor)?;
                if check_timeline || v["frames"] != frames {
                    v["frames"] = json!(frames);
                    if admitted() != Some(frames) {
                        let dir = root(&path)?;
                        let checked = layout::checked(&v, &dir, None)?;
                        playback::prepare(&checked, &dir, Registry::default())?;
                    }
                }
            }
            let connection = self
                .writer
                .borrow()
                .upgrade()
                .filter(|_| self.working.borrow().as_ref() == Some(&path));
            let mut guard = connection
                .as_ref()
                .map(|lease| lease.lock().unwrap_or_else(|e| e.into_inner()));
            let writer = if let Some(lease) = guard.as_deref_mut() {
                ensure!(!lease.closed, "Working copy closed");
                let slot = &mut lease.live;
                #[cfg(unix)]
                if let Some(db) = slot.as_ref() {
                    if LiveWriter::identity(&path)? != db.identity {
                        slot.take();
                        bail!(ConcurrentEdit::STALE);
                    }
                }
                if slot.is_none() {
                    *slot = Some(LiveWriter::open(&path)?);
                }
                slot.as_mut()
            } else {
                None
            };
            save(
                &path,
                &request,
                v,
                Journal {
                    edits: &edits,
                    new_files: &json!({}),
                    shift: 0,
                    inverse: Some(&inverse),
                    compact: true,
                    separate_cursor: self.working.borrow().as_ref() == Some(&path),
                    before_write: Some(before_write),
                    writer,
                },
                Some(previous),
            )
        })();
        let (mut result, stamp) = match commit {
            Ok((result, Some(stamp))) => (result, stamp),
            error => {
                *current = None;
                return match error {
                    Err(e) if !e.is::<ConcurrentEdit>() => Err(e),
                    _ => Ok(None),
                };
            }
        };
        let token = string(&result, "token")?;
        let restored = saved.is_some_and(|v| {
            v["files"] == result["files"]
                && edits.iter().all(|edit| {
                    let mut old = &v["score"];
                    let mut new = &result["score"];
                    for key in edit["path"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        old = &old[key];
                        new = &new[key];
                    }
                    old == new
                })
                && v["score"] == result["score"]
        });
        let reply = json!({"token":token, "proposal":proposal,"target":request["target"], "inverse":inverse,"frames":result["frames"],
            "checkpoint":stamp, "restored":restored});
        result.as_object_mut().unwrap().remove("digest");
        revision.view = Arc::new(result);
        revision.stamp = stamp;
        revision.compact = true;
        revision.reversal = Some(Reversal {
            redo: command["op"] == "undo",
            edits: inverse,
        });
        Ok(Some(reply))
    }
}
