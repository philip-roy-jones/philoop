use super::*;

#[cfg(test)]
mod tests;

struct Edit {
    operation: String,
    edits: Vec<Value>,
    inverse: Vec<Value>,
}

#[derive(Default)]
pub(super) struct Drafts {
    committed: Option<Box<Score>>,
    queue: VecDeque<Edit>,
    latest: String,
    skipped: String,
}

impl Drafts {
    pub(super) fn active(&self) -> bool {
        !self.queue.is_empty()
    }

    fn inline(&self) -> bool {
        self.active() && self.committed.is_none()
    }

    fn inverse(&self) -> Vec<Value> {
        self.queue
            .iter()
            .rev()
            .flat_map(|d| &d.inverse)
            .cloned()
            .collect()
    }

    pub(super) fn clear(&mut self) -> Option<Box<Score>> {
        self.queue.clear();
        self.skipped.clear();
        self.committed.take()
    }

    pub(super) fn observe(&mut self, operations: &[String]) {
        if operations.is_empty() {
            self.queue.clear();
            self.latest.clear();
        }
        for id in operations {
            if self
                .queue
                .pop_front()
                .is_none_or(|edit| edit.operation != *id)
            {
                self.queue.clear();
            }
            self.latest.clone_from(id);
        }
        self.skipped.clear();
    }

    fn project(&self, base: &Score) -> Option<Score> {
        let edits = self.queue.front()?;
        if self.queue.len() == 1 {
            return base.preview_edits(&edits.edits).ok();
        }
        let ordered: Vec<_> = self.queue.iter().flat_map(|d| &d.edits).cloned().collect();
        base.preview_edits(&ordered).ok()
    }

    fn matches(&self, score: &Score, operation: &str, edits: &[Value]) -> bool {
        let Some(edit) = self.queue.front() else {
            return false;
        };
        if self.queue.len() != 1 || edit.operation != operation {
            return false;
        }
        if edit.edits == edits {
            return true;
        }
        let Some(base) = self.committed.as_deref() else {
            return false;
        };
        let rows = |s: &Score| crate::workspace::admission::note_rows(&s.raw, &edit.edits);
        rows(base)
            .zip(rows(score))
            .is_some_and(|(before, after)| crate::difference(&before, &after) == edits)
    }
}

fn apply_rows(
    score: &mut Score,
    plan: &[Value],
    audio: Option<&Audio>,
) -> Result<Option<playlist::preview::Change>> {
    if !crate::workspace::reversal::local_controls(&score.raw, plan) {
        if crate::playlist::timing::moves(&score.raw, plan) {
            return playlist::timing::apply(score, plan, audio);
        }
        return playlist::preview::apply(score, plan);
    }
    let before = crate::workspace::admission::touched(&score.raw, plan)?;
    let after = crate::project_edits(&before, plan)?;
    let mut keys = Keys::new();
    for (id, track) in crate::arrange::rows(&after, "tracks")? {
        crate::score::validate_track(&score.raw, id, track)?;
        keys.insert(("tracks".to_owned(), id.clone()));
    }
    let edits = crate::difference(&before, &after);
    let inverse = crate::difference(&after, &before);
    for edit in &edits {
        let path = &edit["path"];
        if path[0] == "playlist" {
            let id = path[2].as_str().context("Expected marker")?;
            ensure!(!id.trim().is_empty(), "Invalid marker");
            for tick in [&before, &after]
                .into_iter()
                .filter_map(|s| s["playlist"]["markers"].get(id))
            {
                let at = score
                    .clock
                    .tick_frame(tick.as_u64().context("marker tick")?)?;
                if at > score.frames
                    || score.clock.bar_line(at, Meter::read(&score.raw)?.bar())? >= score.frames
                {
                    return Ok(None);
                }
            }
        }
    }
    crate::workspace::apply(&mut score.raw, &edits)?;
    if edits.iter().any(|e| e["path"][2] == "solo") {
        score.silenced = crate::mixer::silenced(&score.raw);
    }
    Ok(Some(playlist::preview::Change {
        edits,
        inverse,
        keys,
        spans: Vec::new(),
    }))
}

impl Session {
    fn materialize_base(&mut self) -> Result<()> {
        if self.drafts.inline() {
            let inverse = self.drafts.inverse();
            let base = self.score.preview_edits(&inverse)?;
            self.drafts.committed = Some(Box::new(base));
        }
        Ok(())
    }

    fn edit_rows(&mut self, edits: &[Value]) -> Result<Option<playlist::preview::Change>> {
        let frames = self.score.frames;
        let solo = edits
            .iter()
            .any(|e| e["path"][0] == "tracks" && e["path"][2] == "solo");
        let version = self.version + 1;
        let change = if playlist::preview::lane_edits(edits) || playlist::picker_edits(edits) {
            playlist::preview::switch(
                &mut self.score,
                edits,
                self.audio.as_mut().filter(|a| a.prepared()),
                version,
            )?
        } else {
            apply_rows(
                &mut self.score,
                edits,
                self.audio.as_ref().filter(|a| a.prepared()),
            )?
        };
        let Some(mut change) = change else {
            return Ok(None);
        };
        if change.edits.is_empty() {
            return Ok(None);
        }
        let result = if !change.keys.is_empty() {
            self.follow(&change.keys, solo, version)
        } else if let Some(audio) = self.audio.as_mut().filter(|a| {
            a.prepared()
                && (!change.spans.is_empty()
                    || change.edits.iter().any(|e| e["path"][0] == "tempo"))
        }) {
            audio
                .retime(&self.score, version, std::mem::take(&mut change.spans))
                .or_else(|_| audio.rebuild(&self.score, version))
        } else {
            Ok(())
        };
        if let Err(error) = result {
            apply_rows(&mut self.score, &change.inverse, None)?;
            return Err(error);
        }
        self.version = version;
        self.follow_end(frames);
        Ok(Some(change))
    }

    /// A Play request can arrive after the commit has overtaken its preview.
    pub fn has_preview(&self, operation: &str) -> bool {
        !self.blocked
            && !operation.is_empty()
            && (operation == self.drafts.latest
                || operation == self.drafts.skipped
                || self.drafts.queue.iter().any(|d| d.operation == operation))
    }

    /// A single inline retime or lane switch used the same committed sources
    /// and routing. Stacked drafts, unprepared sessions and full rebuilds use
    /// ordinary journal validation instead.
    fn remember_timing(&self) {
        if self.drafts.queue.len() != 1
            || !self.drafts.inline()
            || !self.audio.as_ref().is_some_and(|a| a.prepared())
        {
            return;
        }
        let edit = &self.drafts.queue[0];
        if playlist::preview::lane_edits(&edit.edits)
            || playlist::timing_edits(&self.score.raw, &edit.edits)
                && edit.edits.iter().any(|e| {
                    e["path"][0] == "tempo" || e["path"][2] == "span" || e["path"][3] == "tick"
                })
        {
            self.store
                .accept_timing(&edit.operation, &edit.edits, self.score.frames);
        }
    }

    /// Wheel steps replace the unsaved tail. Each proposal refers to the
    /// start of the gesture, so off-grid audio never accumulates rounding.
    /// Send a single schedule change from the audible tempo to the next.
    pub fn replace_preview(
        &mut self,
        base: &str,
        operation: &str,
        previous: &str,
        edits: &[Value],
    ) -> Result<()> {
        let Some(tail) = self.drafts.queue.back().filter(|e| e.operation == previous) else {
            let after = (self.drafts.skipped == previous).then_some(previous);
            return self.preview_edit(base, operation, after, edits);
        };
        if self.drafts.inline()
            && !self.blocked
            && self.pending.is_empty()
            && self.preview.is_none()
            && !operation.is_empty()
            && !self.has_preview(operation)
            && (playlist::timing_edits(&self.score.raw, edits)
                || playlist::preview::lane_edits(edits))
            && (playlist::timing_edits(&self.score.raw, &tail.inverse)
                || playlist::preview::lane_edits(&tail.inverse))
        {
            let _timing = if self.drafts.queue.len() == 1 && self.prepared() {
                self.store.begin_timing(operation, edits)
            } else {
                None
            };
            let mut plan = tail.inverse.clone();
            plan.extend_from_slice(edits);
            let audible = crate::workspace::admission::touched(&self.score.raw, &plan)?;
            let start = crate::project_edits(&audible, &tail.inverse)?;
            let next = crate::project_edits(&start, edits)?;
            if audible == next
                || crate::project_edits(&audible, &plan)? == next
                    && self.edit_rows(&plan)?.is_some()
            {
                self.drafts.queue.pop_back();
                let edits = crate::difference(&start, &next);
                if edits.is_empty() {
                    self.drafts.skipped = operation.to_owned();
                    if !self.drafts.active() {
                        self.saved = self.version;
                    }
                } else {
                    self.drafts.queue.push_back(Edit {
                        operation: operation.to_owned(),
                        edits,
                        inverse: crate::difference(&next, &start),
                    });
                    self.remember_timing();
                }
                return Ok(());
            }
        }
        self.skip_edit(previous);
        self.preview_edit(base, operation, Some(previous), edits)
    }

    /// Play a proposal from the shared editor. Keep only the durable base
    /// and the audible score, even for a long chain of unconfirmed gestures.
    /// Unsupported media and unavailable processors wait for ordinary import.
    pub fn preview_edit(
        &mut self,
        base: &str,
        operation: &str,
        after: Option<&str>,
        edits: &[Value],
    ) -> Result<()> {
        let linked = match (self.drafts.queue.back(), after) {
            (_, Some(id)) if !id.is_empty() && id == self.drafts.skipped => true,
            (Some(tail), Some(id)) => tail.operation == id,
            (None, Some(id)) => !id.is_empty() && self.drafts.latest == id,
            (None, None) => self.store.token() == base,
            _ => false,
        };
        if !linked
            || operation.is_empty()
            || self.has_preview(operation)
            || edits.is_empty()
            || self.blocked
            || !self.pending.is_empty()
            || self.preview.is_some()
        {
            return Ok(());
        }
        let timing = if !self.drafts.active()
            && self.prepared()
            && (playlist::timing_edits(&self.score.raw, edits)
                || playlist::preview::lane_edits(edits))
        {
            self.store.begin_timing(operation, edits)
        } else {
            None
        };
        match self.edit_rows(edits) {
            Ok(Some(change)) => {
                self.drafts.skipped.clear();
                self.drafts.queue.push_back(Edit {
                    operation: operation.to_owned(),
                    edits: change.edits,
                    inverse: change.inverse,
                });
                self.remember_timing();
                return Ok(());
            }
            Err(_) => return Ok(()),
            _ => {}
        }
        drop(timing);
        self.materialize_base()?;
        let Ok(mut next) = self.score.preview_edits(edits) else {
            return Ok(());
        };
        if self.replace_audio(&mut next, true).is_err() {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.score, next);
        let frames = old.frames;
        if !self.drafts.active() {
            self.drafts.committed = Some(Box::new(old));
        }
        self.drafts.skipped.clear();
        self.drafts.queue.push_back(Edit {
            operation: operation.to_owned(),
            edits: edits.to_vec(),
            inverse: Vec::new(),
        });
        self.version += 1;
        self.follow_end(frames);
        Ok(())
    }

    /// Swap straight from the audible revision to the new one. A confirming
    /// edit must never briefly undo a later drag on the way through.
    pub(super) fn install_confirmed(
        &mut self,
        mut base: Box<Score>,
        incremental: bool,
    ) -> Result<()> {
        let frames = self.score.frames;
        self.drafts.committed = None;
        if let Some(mut draft) = self.drafts.project(&base) {
            if self.replace_audio(&mut draft, incremental).is_ok() {
                self.drafts.committed = Some(base);
                self.score = draft;
                self.version += 1;
                self.follow_end(frames);
                return Ok(());
            }
        }
        self.drafts.queue.clear();
        let applied = self.replace_audio(&mut base, incremental);
        self.score = *base;
        self.version += 1;
        self.saved = self.version;
        self.follow_end(frames);
        if applied.is_err() {
            self.stop.stop();
            self.rest();
        }
        applied
    }

    /// A rejected operation also invalidates all edits planned against it.
    pub fn discard_edits(&mut self) {
        if self.drafts.inline() {
            let inverse = self.drafts.inverse();
            if let Ok(Some(_)) = self.edit_rows(&inverse) {
                self.saved = self.version;
            } else if self.materialize_base().is_err() {
                self.stop.stop();
                self.release();
                self.blocked = true;
                self.store.reload(self.store.seq);
            }
        }
        if let Some(before) = self.drafts.clear() {
            let _ = self.install_confirmed(before, true);
        }
    }

    /// A no-op receipt advances no sequence and produces no store event.
    pub fn skip_edit(&mut self, operation: &str) {
        let Some(index) = self
            .drafts
            .queue
            .iter()
            .position(|d| d.operation == operation)
        else {
            return;
        };
        if self.drafts.queue.len() == 1 {
            self.discard_edits();
            self.drafts.skipped = operation.to_owned();
            return;
        }
        if self.drafts.inline() && index + 1 == self.drafts.queue.len() {
            let inverse = self.drafts.queue[index].inverse.clone();
            if matches!(self.edit_rows(&inverse), Ok(Some(_))) {
                self.drafts.queue.pop_back();
                self.drafts.skipped = operation.to_owned();
                return;
            }
        }
        if self.materialize_base().is_err() {
            self.discard_edits();
            return;
        }
        self.drafts.queue.remove(index);
        if index == self.drafts.queue.len() {
            self.drafts.skipped = operation.to_owned();
        }
        if let Some(before) = self.drafts.committed.take() {
            let _ = self.install_confirmed(before, true);
        }
    }

    pub(super) fn apply_delta(
        &mut self,
        edits: &[Value],
        seq: u64,
        operation: String,
    ) -> Result<Value> {
        ensure!(
            !self.blocked
                && self.pending.is_empty()
                && self.preview.is_none()
                && self.store.seq + 1 == seq,
            "Playback needs a verified refresh"
        );
        if self.drafts.inline()
            && self
                .drafts
                .queue
                .front()
                .is_some_and(|d| d.operation == operation && d.edits == edits)
        {
            self.drafts.queue.pop_front();
            self.drafts.latest = operation;
            if !self.drafts.active() {
                self.saved = self.version;
            }
        } else if self.drafts.matches(&self.score, &operation, edits) {
            self.drafts.clear();
            self.drafts.latest = operation;
            self.saved = self.version;
        } else if !self.drafts.active() && self.edit_rows(edits)?.is_some() {
            self.drafts.observe(&[operation]);
            self.saved = self.version;
        } else {
            self.materialize_base()?;
            let base = self.drafts.committed.as_deref().unwrap_or(&self.score);
            let next = base.preview_edits(edits)?;
            self.drafts.observe(&[operation]);
            self.install_confirmed(Box::new(next), true)?;
        }
        self.store.seq = seq;
        self.history = History::default();
        self.eligible = self.history.availability();
        let mut event = self.reply(&[], None);
        event["kind"] = json!("reset");
        Ok(event)
    }

    pub(super) fn apply_committed_edits(
        &mut self,
        batches: Vec<Vec<Value>>,
        operations: &[String],
        seq: u64,
        history: Option<History>,
        out: &mut Vec<Value>,
    ) -> Result<()> {
        if !self.drafts.active() {
            self.drafts.observe(operations);
            return self.external(batches, seq, history, out);
        }
        let already_heard =
            self.drafts.inline()
                && batches.len() == operations.len()
                && batches.len() <= self.drafts.queue.len()
                && batches.iter().zip(operations).zip(&self.drafts.queue).all(
                    |((edits, id), pending)| pending.operation == *id && pending.edits == *edits,
                );
        if already_heard {
            self.drafts.observe(operations);
            if !self.drafts.active() {
                self.saved = self.version;
            }
        } else {
            self.materialize_base()?;
            self.drafts.observe(operations);
            let mut committed = self
                .drafts
                .committed
                .take()
                .context("Missing committed score")?;
            if let Err(error) = committed.replay(batches.iter().flatten(), &mut Keys::new()) {
                self.drafts.committed = Some(committed);
                return Err(error);
            }
            self.install_confirmed(committed, true)?;
        }
        self.store.seq = seq;
        self.history = history.unwrap_or_default();
        self.eligible = self.history.availability();
        let mut v = self.reply(&[], None);
        v["kind"] = json!("reset");
        out.push(v);
        Ok(())
    }
}
