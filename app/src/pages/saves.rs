use super::*;
use anyhow::Result;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Saves {
    pub(super) commands: VecDeque<PendingEdit>,
    pub(super) lineage: VecDeque<String>,
    started: Option<Instant>,
    riding: bool,
    draft: Option<String>,
    pub(crate) started_play: bool,
    preview_from: Option<usize>,
    verifying: bool,
    original: Option<Value>,
    preview_origin: Option<String>,
    wheel: Option<tempo::Wheel>,
    rewind_wheel: Option<Vec<Value>>,
}

impl Saves {
    fn waiting_for_receipt(&self, token: &str) -> bool {
        let Some((song, observed)) = token.rsplit_once('.') else {
            return false;
        };
        let Some((expected, final_sequence)) = self.lineage.back().and_then(|s| s.rsplit_once('.'))
        else {
            return false;
        };
        song == expected
            && matches!((observed.parse::<u64>(), final_sequence.parse::<u64>()),
            (Ok(observed), Ok(final_sequence)) if observed < final_sequence)
    }

    pub(crate) fn mixer_only(&self) -> bool {
        self.riding
            && self
                .commands
                .iter()
                .all(|edit| edit.kind == EditKind::Control)
    }
    pub fn active(&self) -> bool {
        !self.lineage.is_empty()
    }

    pub(crate) fn audible(&self) -> Option<&str> {
        self.draft
            .as_deref()
            .filter(|id| self.commands.back().is_none_or(|edit| edit.id == *id))
    }

    pub(crate) fn live(&self) -> bool {
        self.audible().is_some() || self.mixer_only()
    }

    /// Once a file or other non-previewable operation is queued, every
    /// later entry must also wait for confirmation. Checking the final
    /// entry preserves this ordering without scanning a burst on release.
    fn accepts(&self, edit: &PendingEdit) -> bool {
        !edit.previewable() || self.commands.back().is_none_or(PendingEdit::previewable)
    }

    pub fn slow(&self) -> bool {
        self.started
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(750))
    }

    pub(crate) fn progress(&self) -> Option<&'static str> {
        self.slow().then_some("Still saving edits…")
    }

    /// A receipt can include another editor's changes that were never in our
    /// optimistic preview. Check the next command against what we actually saw.
    fn check_next(
        &mut self,
        last: &PendingEdit,
        receipt: &Value,
        song: &Song,
        displayed: &Song,
    ) -> Result<()> {
        let data = song
            .pages
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Missing Playlist"))?;
        let before = self.original.take();
        let sequence = |v: &Value| v.as_str()?.rsplit_once('.')?.1.parse::<u64>().ok();
        let crossed = receipt["token"] != song.token
            || receipt["token"] != receipt["base"]
                && (receipt["reversible"] != true
                    || sequence(&receipt["base"]).and_then(|i| i.checked_add(1))
                        != sequence(&receipt["token"]));
        if crossed && self.preview_origin.is_none() {
            self.preview_origin = Some(
                receipt["base"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("Missing preview revision"))?
                    .to_owned(),
            );
        }
        if self.preview_origin.is_none() {
            return Ok(());
        }
        let before = if let Some(before) = before {
            before
        } else {
            let mut score = displayed.pages.as_ref().unwrap().score.clone();
            for edit in self.commands.iter().rev().chain(std::iter::once(last)) {
                if let Some(inverse) = &edit.before {
                    score = philoop_music::project_edits(&score, inverse)?;
                }
            }
            score
        };
        let next = self.commands.front_mut().unwrap();
        anyhow::ensure!(
            last.previewable() && next.previewable(),
            "Review the updated song before continuing this edit."
        );
        let plan = |score: &Value, command: &Value| {
            let clock = philoop_music::Clock::new(data.clock.rate(), u64::MAX, score)?;
            philoop::ArrangementEdit::plan(score, &clock, command)
        };
        let seen = philoop_music::project_edits(&before, &plan(&before, &last.command)?.edits)?;
        let expected = plan(&seen, &next.command)?;
        let edits =
            philoop_music::rebase_score(&seen, &data.score, &expected.edits, &next.command)?;
        let merged = philoop_music::project_edits(&data.score, &edits)?;
        let current = plan(&data.score, &next.command)?;
        if philoop_music::project_edits(&data.score, &current.edits)? != merged {
            anyhow::ensure!(
                matches!(
                    next.command["op"].as_str(),
                    Some("notes" | "arrange" | "move_card")
                ) && !edits.is_empty(),
                "Review the changed selection before continuing this edit."
            );
            next.delivery = Some(json!({"op":"arrange","edits":edits}));
        }
        self.original = Some(seen);
        Ok(())
    }
}

fn change_summary(song: &Song, edits: &[Value]) -> String {
    let pages = song.pages.as_ref().unwrap();
    let mut changes = Vec::new();
    for edit in edits.iter().take(5) {
        let path = &edit["path"];
        let action = if edit.get("value").is_some() {
            "Changed"
        } else {
            "Removed"
        };
        let line = if path[0] == "playlist" && path[1] == "curves" && path[2].is_string() {
            let id = path[2].as_str().unwrap();
            match pages.playlist.curves.get(id) {
                Some(curve) => crate::assistant::curve_summary(id, curve, song.meter.bar(), false),
                None => format!("Removed Automation {id}"),
            }
        } else if path[0] == "playlist" && path[1] == "automation" && path[3].is_string() {
            format!(
                "{}   {action} {} automation",
                editor::track_name(pages, path[2].as_str().unwrap_or_default()),
                path[3].as_str().unwrap()
            )
        } else if path[0] == "playlist"
            && path[1] == "patterns"
            && philoop_music::is_note_edit(edit)
        {
            format!("{}   Edited notes", path[2].as_str().unwrap_or_default())
        } else if path[0] == "tracks" {
            format!(
                "{}   {action} {}",
                editor::track_name(pages, path[1].as_str().unwrap_or_default()),
                path[2].as_str().unwrap_or("track")
            )
        } else {
            let name = path
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" / ");
            format!("{action} {name}")
        };
        if !changes.contains(&line) {
            changes.push(line);
        }
    }
    changes.join("\n")
}

fn check_midi_routes(pages: &authoring_bridge::Pages, edit: &PendingEdit) -> Result<()> {
    if edit.kind != EditKind::Planned {
        return Ok(());
    }
    let cmd = &edit.command;
    if matches!(cmd["op"].as_str(), Some("lane" | "solo" | "move_card")) {
        return Ok(());
    }
    let changes_cables = match cmd["op"].as_str() {
        Some("connect") => cmd["track"]
            .as_str()
            .is_some_and(|id| id.starts_with("midi/")),
        Some("arrange") => cmd["edits"].as_array().is_some_and(|edits| {
            edits.iter().any(|e| {
                let path = &e["path"];
                path[0] == "playlist"
                    && path[1] == "patterns"
                    && (path[3] == "outputs"
                        || path[3] == "pre_outputs"
                        || e["value"].get("outputs").is_some())
            })
        }),
        _ => false,
    };
    if !changes_cables
        && !pages
            .playlist
            .patterns
            .values()
            .any(|p| p.outputs.is_some())
    {
        return Ok(());
    }
    let plan = philoop::ArrangementEdit::plan_with_playlist(
        &pages.score,
        &pages.clock,
        cmd,
        Some(&pages.playlist),
    )?;
    if !plan.edits.iter().any(|e| {
        let path = &e["path"];
        path[0] == "playlist" && (path[1] == "patterns" || path[1] == "placements")
    }) {
        return Ok(());
    }
    let score = philoop_music::project_edits(&pages.score, &plan.edits)?;
    philoop_music::playlist::Playlist::read(&score)?.check_midi_routes(&score)
}

impl Editor {
    /// Replay pending stack operations before choosing the next preview.
    /// The durable stacks only advance on an actual receipt.
    fn reverse_preview(&self, undo: bool) -> Option<Value> {
        let mut undoing = self
            .undo
            .iter()
            .rev()
            .take(self.saves.commands.len() + 1)
            .map(|t| self.inverses.get(t))
            .collect::<Vec<_>>();
        let mut redoing = self
            .redo
            .iter()
            .rev()
            .take(self.saves.commands.len() + 1)
            .map(|t| self.inverses.get(t))
            .collect::<Vec<_>>();
        undoing.reverse();
        redoing.reverse();
        for cmd in &self.saves.commands {
            let inverse = cmd.before.as_ref();
            match cmd.command["op"].as_str() {
                Some("undo") => {
                    undoing.pop()?;
                    redoing.push(inverse);
                }
                Some("redo") => {
                    redoing.pop()?;
                    undoing.push(inverse);
                }
                _ => {
                    if inverse.is_some_and(Vec::is_empty) {
                        continue;
                    }
                    undoing.push(inverse);
                    redoing.clear();
                }
            }
        }
        let edits = if undo { undoing.pop() } else { redoing.pop() }??;
        if edits.iter().any(|e| {
            let path = &e["path"];
            path[0] == "takes"
                || matches!(path[0].as_str(), Some("instruments" | "effects"))
                    && (path[2] == "view" || e["value"]["op"] == "pact")
        }) {
            return None;
        }
        (!edits.is_empty()).then(|| json!({"op":"arrange","edits":edits}))
    }

    pub fn can_reverse(&self, undo: bool) -> bool {
        let (mut u, mut r) = (self.undo.len(), self.redo.len());
        for cmd in &self.saves.commands {
            match cmd.command["op"].as_str() {
                Some("undo") => {
                    u = u.saturating_sub(1);
                    r += 1;
                }
                Some("redo") => {
                    r = r.saturating_sub(1);
                    u += 1;
                }
                _ => {
                    u += 1;
                    r = 0;
                }
            }
        }
        if undo {
            u > 0
        } else {
            r > 0
        }
    }
}

impl Studio {
    pub(super) fn retry_edit(&mut self, index: usize) {
        let entry = &self.unconfirmed[index];
        let (Some(song), Some(base), Some(id), Ok(mut edit)) = (
            self.song.as_ref(),
            entry["base"].as_str(),
            entry["operation_id"].as_str(),
            PendingEdit::new(entry["edit"].clone()),
        ) else {
            return;
        };
        if self.pending()
            || self.pages.needs_refresh
            || self.reloading
            || self.opening()
            || self.gesture.is_some()
            || entry["retry"] != true
            || entry["workspace"] != json!(song.workspace)
            || self.control.as_ref().is_none_or(|c| c.blocked || !c.ready)
        {
            return;
        }
        let saves = &mut self.pages.saves;
        saves.lineage.push_back(base.to_owned());
        saves.verifying = true;
        id.clone_into(&mut edit.id);
        saves.commands.push_back(edit);
        self.unconfirmed.remove(index);
        self.pages.failed.clear();
        self.keep_recovery();
        self.dispatch_page();
    }

    pub(crate) fn edit<'a>(&mut self, edit: impl Into<Edit<'a>>) -> bool {
        let edit = edit.into();
        let Edit::Control(control) = edit else {
            return self.enqueue(edit, None);
        };
        if !self.enqueue(edit, None) {
            self.cancel_preview();
            return false;
        }
        self.send_ride(control.release());
        self.gesture = None;
        true
    }

    pub(crate) fn edit_tempo(&mut self, value: u64, wheel: Option<tempo::Wheel>) -> bool {
        self.settle_wheel();
        self.enqueue(Edit::Tempo(value), wheel)
    }

    /// A wheel burst occupies the last queue slot so Play, Undo and Save
    /// see it immediately. Only the final setting goes to the writer.
    fn finish_wheel(&mut self) {
        if self.pages.saves.wheel.take().is_some() {
            self.keep_recovery();
            if self.pages.saves.commands.len() == 1 {
                self.dispatch_page();
            }
        }
    }

    fn settle_wheel(&mut self) {
        if let Some(wheel) = &self.pages.saves.wheel {
            if wheel.finished(&self.ctx)
                || self.editing_paused()
                || self.save_request.is_some()
                || self.pages.saves.preview_origin.is_some()
            {
                self.finish_wheel();
            }
        }
    }

    fn enqueue(&mut self, edit: Edit<'_>, wheel: Option<tempo::Wheel>) -> bool {
        if wheel.is_none() {
            self.finish_wheel();
        }
        let Some(song) = &self.song else {
            return false;
        };
        let Some(pages) = &song.pages else {
            return false;
        };
        let mut edit = match edit.prepare(pages) {
            Ok(edit) => edit,
            Err(error) => {
                self.status = error.to_string();
                return false;
            }
        };
        if let Err(error) = check_midi_routes(pages, &edit) {
            let message = error.to_string();
            self.routing_warning(&message);
            self.status = message;
            return false;
        }
        if edit.kind == EditKind::History {
            if self.gesture.is_some() {
                self.abort();
                return false;
            }
            let undo = edit.command["op"] == "undo";
            if !self.pages.can_reverse(undo) {
                return false;
            }
            edit.reverse = self.pages.reverse_preview(undo);
        }
        let stale = self
            .pages
            .pressed
            .is_some_and(|e| e != self.pages.gesture_epoch);
        if stale
            && edit.kind != EditKind::File
            && edit.previewable()
            && edit.command["op"] != "tempo"
        {
            self.status = "Edit cancelled. Try again on the current version.".into();
            return false;
        }
        let unavailable = edit.kind == EditKind::File && (stale || self.opening());
        let saves = &mut self.pages.saves;
        if unavailable
            || self.reloading
            || self.pages.needs_refresh
            || self.control.as_ref().is_none_or(|c| c.blocked || !c.ready)
            || (!saves.active() && self.control.as_ref().is_some_and(session::Control::busy))
            || !saves.accepts(&edit)
        {
            if edit.kind == EditKind::File {
                self.unconfirmed.push(
                    json!({"workspace":song.workspace,"base":song.token,"edit":edit.command,"operation_id":edit.id,"retry":true,
                           "reason":"The editor was still catching up when the file was selected."}),
                );
                self.pages.failed = "Edit not applied. See FILE › Review unconfirmed edits.".into();
                self.keep_recovery();
            }
            self.status =
                "Waiting for the current revision. Try this edit again when it finishes.".into();
            return false;
        }
        if !saves.active() {
            saves.lineage.push_back(song.token.clone());
        }
        let first = saves.commands.is_empty();
        if first {
            saves.original = None;
            saves.preview_origin = None;
        }
        if saves.wheel.is_some() {
            saves.rewind_wheel = saves.commands.pop_back().unwrap().before;
        }
        saves.wheel = wheel;
        self.pages.failed.clear();
        if edit.previewable() {
            saves.preview_from.get_or_insert(saves.commands.len());
        }
        saves.riding |= edit.kind == EditKind::Control;
        saves.commands.push_back(edit);
        if saves.wheel.is_none() {
            self.keep_recovery();
            if first {
                self.dispatch_page();
            }
        }
        !self.pages.saves.commands.is_empty()
    }

    fn dispatch_page(&mut self) {
        let saves = &mut self.pages.saves;
        if saves.wheel.is_some() && saves.commands.len() == 1 {
            return;
        }
        let edit = saves.commands.front().unwrap();
        let token = saves.lineage.back().unwrap();
        saves.started.get_or_insert_with(Instant::now);
        if let Err(e) = self.bridge.send_edit(
            edit,
            token,
            saves.verifying,
            saves.preview_origin.as_deref(),
        ) {
            self.reject_pages(e.to_string());
        }
    }

    pub(crate) fn show_release(&mut self) {
        self.settle_wheel();
        let Some(start) = self.pages.saves.preview_from.take() else {
            return;
        };
        self.ctx.request_repaint();
        let song = Arc::get_mut(self.song.as_mut().unwrap()).unwrap();
        let mut retime = false;
        let saves = &mut self.pages.saves;
        let mut replacing = saves.rewind_wheel.is_some();
        let mut connected = saves.preview_origin.is_none()
            && (start == 0
                || replacing
                || saves.draft.as_deref() == saves.commands.get(start - 1).map(|c| c.id.as_str()));
        if let Some(inverse) = saves.rewind_wheel.take() {
            if !inverse.is_empty() {
                let undo = json!({"op":"arrange","edits":inverse});
                if let Err(error) = preview(song, &undo) {
                    self.reject_pages(format!("Could not restore the tempo. {error:#}"));
                    return;
                }
                retime = true;
            }
        }
        for edit in saves
            .commands
            .iter_mut()
            .skip(start)
            .take_while(|c| c.previewable())
        {
            let replace = std::mem::take(&mut replacing);
            let (edits, before, grid_changed) =
                match preview(song, edit.reverse.as_ref().unwrap_or(&edit.command)) {
                    Err(error) => {
                        if replace {
                            if let Some(control) = self.control.as_mut() {
                                let _ =
                                    control.send(json!({"op":"skip_edit","operation":saves.draft}));
                            }
                        }
                        self.status = format!("Checking edit. {error:#}");
                        connected = false;
                        continue;
                    }
                    Ok(preview) => preview,
                };
            edit.before = Some(before);
            retime |= grid_changed;
            if connected && (replace || !edits.is_empty()) {
                connected = self.control.as_mut().is_some_and(|control| {
                    control
                        .send(json!({"op":"preview_edit","base":saves.lineage.back(),
                        "operation":edit.id,"after":saves.draft,"edits":edits,"replace":replace}))
                        .is_ok()
                });
                if connected {
                    saves.draft = Some(edit.id.clone());
                }
            }
            edit.projection = Some(edits);
        }
        if retime {
            self.follow_preview_tempo();
        }
        if self.pages.saves.audible().is_some() {
            self.resume_pending_play();
        }
    }

    fn reject_pages(&mut self, error: String) {
        self.save_request = None;
        self.gesture = None;
        self.send_ride(editor::Ride::reject());
        let saves = std::mem::take(&mut self.pages.saves);
        if saves.draft.is_some() {
            if let Some(control) = self.control.as_mut() {
                let _ = control.send(json!({"op":"discard_edits"}));
            }
        }
        self.pages.cancel_drag();
        self.pages.needs_refresh = true;
        if self.play_pending() || saves.started_play && self.playing_song() {
            self.stop();
        }
        let song = self.song.as_ref().unwrap();
        for (i, edit) in saves.commands.into_iter().enumerate() {
            self.unconfirmed.push(
                json!({"workspace":song.workspace,"base":saves.lineage.back(),"edit":edit.command,
                       "operation_id":edit.id,
                       "retry":i == 0 && saves.preview_origin.is_none() && edit.delivery.is_none(),
                       "reason":if i == 0 { &error } else { "Waiting for the preceding edit." }}),
            );
        }
        self.pages.failed = format!("Check edits in FILE › Review unconfirmed edits. {error}");
        self.keep_recovery();
        self.refresh_projection();
    }

    pub(crate) fn page_reply(&mut self, ev: &mut Event) -> bool {
        if self.pages.saves.preview_from.is_some() {
            self.show_release();
        }
        let song = self.song.as_ref().unwrap();
        let displayed = song.token.clone();
        let Some(receipt) = ev.receipt.take().filter(|r| {
            r["base"] == json!(self.pages.saves.lineage.back())
                && r["path"] == json!(song.workspace)
                && r["token"].is_string()
                && self
                    .pages
                    .saves
                    .commands
                    .front()
                    .is_some_and(|c| r["operation_id"] == c.id)
        }) else {
            if ev.error.is_none()
                && !self.pages.saves.verifying
                && !self.pages.saves.commands.is_empty()
            {
                self.pages.saves.verifying = true;
                self.dispatch_page();
                return false;
            }
            self.reject_pages(
                ev.error
                    .take()
                    .unwrap_or_else(|| "Could not verify the saved edit.".into()),
            );
            return false;
        };
        let saves = &mut self.pages.saves;
        let last = saves.commands.pop_front().unwrap();
        saves.verifying = false;
        self.pages.record(&receipt);
        if !last.previewable() {
            self.pages.cancel_drag();
        }
        let saves = &mut self.pages.saves;
        if receipt["token"] != receipt["base"] {
            saves
                .lineage
                .push_back(receipt["token"].as_str().unwrap().into());
        } else if saves.draft.is_some() {
            if let Some(control) = self.control.as_mut() {
                let _ = control.send(json!({"op":"skip_edit","operation":last.id}));
            }
        }
        if let Some(error) = ev.error.take() {
            self.reject_pages(error);
            return false;
        }
        if let Some(proposal) = receipt["proposal"].as_array() {
            let details = change_summary(song, proposal);
            self.agent.change(format!("Local edit\n{details}"));
            if last.kind == EditKind::History && last.projection.is_none() {
                let command = json!({"op":"arrange","edits":proposal});
                match preview(Arc::get_mut(self.song.as_mut().unwrap()).unwrap(), &command) {
                    Ok((_, _, true)) => self.follow_preview_tempo(),
                    Ok(_) => {}
                    Err(error) => {
                        self.reject_pages(format!(
                            "Saved, but the new view needs to reload. {error:#}"
                        ));
                        return false;
                    }
                }
            } else if last.projection.as_ref() != Some(proposal) || saves.preview_origin.is_some() {
                self.reject_pages("Saved. Refreshing the changed arrangement.".into());
                return false;
            }
            let saves = &mut self.pages.saves;
            if !saves.commands.is_empty() {
                self.dispatch_page();
                return false;
            }
            saves.original = None;
            let song = Arc::get_mut(self.song.as_mut().unwrap()).unwrap();
            song.checkpoint = ev.checkpoint.take();
            if let Some(frames) = receipt["frames"].as_u64() {
                if song.frames != frames {
                    let clock = &song.pages.as_ref().unwrap().clock;
                    song.room = philoop::room(clock, frames, song.meter).unwrap_or(song.room);
                }
                song.frames = frames;
            }
            self.keep_recovery();
            return true;
        }
        if let Some(edits) = last.projection.as_ref().filter(|edits| !edits.is_empty()) {
            if receipt["token"] != receipt["base"] {
                let details = change_summary(ev.song.as_ref().unwrap_or(song), edits);
                if saves.commands.is_empty() {
                    ev.local_change = Some(details);
                } else {
                    self.agent.change(format!("Local edit\n{details}"));
                }
            }
        }
        if !saves.commands.is_empty() {
            if self.control.as_ref().is_none_or(|c| c.blocked) {
                self.reject_pages("Session unavailable. Reopen the song before editing.".into());
                return false;
            }
            let prepared = ev
                .song
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Missing updated Playlist"))
                .and_then(|song| {
                    saves.check_next(&last, &receipt, song, self.song.as_ref().unwrap())
                });
            if let Err(e) = prepared {
                self.reject_pages(format!("{e:#}"));
                return false;
            }
            self.dispatch_page();
            return false;
        }
        saves.original = None;
        self.keep_recovery();
        let Some(next) = &mut ev.song else {
            self.reject_pages("Saved, but the score was missing from the reply.".into());
            return false;
        };
        next.token = displayed;
        true
    }

    pub(crate) fn settle_pages(&mut self) {
        let saves = &mut self.pages.saves;
        if !saves.active() {
            return;
        }
        if self.control.as_ref().is_none_or(|c| c.blocked) {
            if saves.commands.is_empty() {
                *saves = Saves::default();
                self.stop();
            }
            return;
        }
        let token = &self.song.as_ref().unwrap().token;
        if let Some(index) = saves.lineage.iter().position(|v| v == token) {
            saves.lineage.drain(..index);
            if saves.commands.is_empty() && saves.lineage.len() == 1 {
                let riding = saves.riding;
                *saves = Saves::default();
                if riding {
                    self.send_ride(editor::Ride::settle());
                }
                self.resume_pending_play();
            }
        } else if saves.commands.is_empty() && !saves.waiting_for_receipt(token) {
            *saves = Saves::default();
            self.send_ride(editor::Ride::reject());
            self.stop();
            self.abort();
            self.refresh_projection();
        }
    }
}

/// A strip gesture leaves clips, routing, automation and waveforms untouched.
/// Project just the affected track through the shared editor and keep its
/// exact inverse for an immediate Undo.
fn preview_levels(
    data: &mut authoring_bridge::Pages,
    tracks: &mut [authoring_bridge::Track],
    edits: &[Value],
) -> Result<Option<Vec<Value>>> {
    let Some(id) = edits.first().and_then(|e| e["path"][1].as_str()) else {
        return Ok(None);
    };
    let row = &data.score["tracks"][id];
    if !row.is_object()
        || !edits.iter().all(|e| {
            matches!(e["path"].as_array().map(Vec::as_slice),
                Some([scope, key, field]) if scope == "tracks" && key == id
                    && matches!(field.as_str(), Some("gain" | "pan" | "mute")))
        })
    {
        return Ok(None);
    }
    let Some(track) = tracks.iter_mut().find(|t| t.id == id) else {
        return Ok(None);
    };
    let strip = if id == "backing" {
        &mut data.view.master
    } else if let Some(row) = data.view.tracks.iter_mut().find(|t| t.id == id) {
        &mut row.strip
    } else {
        return Ok(None);
    };
    let before = json!({"tracks":{(id):row}});
    let mut after = philoop_music::project_edits(&before, edits)?;
    let inverse = philoop_music::difference(&after, &before);
    let next = after["tracks"][id].take();
    strip.update_levels(&next);
    track.gain = strip.gain as f32;
    track.pan = strip.pan as f32;
    track.mute = strip.mute;
    data.score["tracks"][id] = next;
    Ok(Some(inverse))
}

/// Return the shared proposal, its inverse, and whether the grid needs
/// updating. Muting or soloing lanes can change which tempo automation plays.
fn preview(song: &mut Song, cmd: &Value) -> Result<(Vec<Value>, Vec<Value>, bool)> {
    let data = song.pages.as_mut().unwrap();
    let plan = philoop::ArrangementEdit::plan_with_playlist(
        &data.score,
        &data.clock,
        cmd,
        Some(&data.playlist),
    )?;
    if plan.edits.is_empty() {
        return Ok((plan.edits, vec![], false));
    }
    if cmd["op"] == "track" {
        if let Some(inverse) = preview_levels(data, &mut song.tracks, &plan.edits)? {
            return Ok((plan.edits, inverse, false));
        }
    }
    if let Some(inverse) = data.preview_rows(&plan.edits)? {
        return Ok((plan.edits, inverse, false));
    }
    if let Some(inverse) = data.preview_picker(&plan.edits)? {
        return Ok((plan.edits, inverse, false));
    }
    if let Some(inverse) = data.preview_notes(&plan.edits)? {
        return Ok((plan.edits, inverse, false));
    }
    let (mut pages, inverse) = data.project(&plan.edits)?;
    let grid_changed = !pages.clock.same_tempo(&data.clock)
        || plan
            .edits
            .iter()
            .any(|e| e["path"][0] == "tempo" || e["path"][0] == "regions");
    let meter = philoop_music::Meter::read(&pages.score)?;
    let view = &mut pages.view;
    for (id, source) in &pages.playlist.audio_sources {
        let from = if cmd["op"] == "clone_track" && plan.id.as_ref() == Some(id) {
            cmd["track"].as_str().unwrap_or(id)
        } else {
            id
        };
        if data
            .playlist
            .audio_sources
            .get(from)
            .is_some_and(|old| old.take == source.take)
        {
            if let Some(wave) = data.view.audio_waves.get(from) {
                view.audio_waves.insert(id.clone(), wave.clone());
            }
        }
    }
    for row in &mut view.tracks {
        let Some(instrument) = &mut row.instrument else {
            continue;
        };
        let source = if cmd["op"] == "clone_track" && plan.id.as_ref() == Some(&row.id) {
            cmd["track"].as_str().unwrap_or(&row.id)
        } else {
            &row.id
        };
        if let Some(prev) = data
            .view
            .tracks
            .iter()
            .find(|t| t.id == source)
            .and_then(|t| t.instrument.as_ref())
            .filter(|old| old.op == instrument.op && old.sample == instrument.sample)
        {
            instrument.missing = prev.missing;
            if instrument.op == "pact" {
                instrument.label.clone_from(&prev.label);
            }
            if let Some(wave) = data.view.sampler_waves.get(source) {
                view.sampler_waves.insert(row.id.clone(), wave.clone());
            }
        }
    }
    let sources: std::collections::HashMap<_, _> = data
        .view
        .audio
        .iter()
        .map(|a| (&a.take, (a.source_frames, a.source_rate)))
        .chain(
            pages
                .playlist
                .audio_sources
                .values()
                .map(|a| (&a.take, (a.frames, a.rate))),
        )
        .collect();
    for clip in &mut view.audio {
        if let Some(&(frames, rate)) = sources.get(&clip.take) {
            clip.source_frames = frames;
            clip.source_rate = rate;
        }
    }
    let mut waves: std::collections::HashMap<_, _> = song
        .tracks
        .iter_mut()
        .flat_map(|t| t.clips.drain(..))
        .map(|c| (c.id.clone(), c.wave))
        .collect();
    let mut rows: std::collections::HashMap<_, _> =
        song.tracks.drain(..).map(|t| (t.id.clone(), t)).collect();
    let master = ("backing", "Master", &view.master, false);
    let tracks = view
        .tracks
        .iter()
        .map(|t| (t.id.as_str(), t.name.as_str(), &t.strip, t.solo));
    let mut clips = std::collections::HashMap::<_, Vec<_>>::new();
    for clip in &view.audio {
        clips.entry(clip.track.as_str()).or_default().push(clip);
    }
    for (id, name, strip, solo) in std::iter::once(master).chain(tracks) {
        let mut track = rows.remove(id).unwrap_or_else(|| {
            let spec = pages.score["instruments"].get(id);
            authoring_bridge::Track {
                id: id.to_owned(),
                name: String::new(),
                instrument: spec
                    .filter(|v| philoop_music::playlist::plays_notes(v))
                    .map(|_| id.to_owned()),
                instruments: spec.map(|_| id.to_owned()).into_iter().collect(),
                ..Default::default()
            }
        });
        name.clone_into(&mut track.name);
        track.gain = strip.gain as f32;
        track.pan = strip.pan as f32;
        track.mute = strip.mute;
        track.solo = solo;
        for c in clips.remove(id).into_iter().flatten() {
            track.clips.push(authoring_bridge::Clip {
                id: c.id.clone(),
                name: c.take.clone(),
                start: c.start,
                end: c.end,
                offset: c.offset,
                speed: c.speed,
                wave: waves.remove(&c.id).unwrap_or_default(),
            });
        }
        song.tracks.push(track);
    }
    song.meter = meter;
    let before = inverse.unwrap_or_else(|| philoop_music::difference(&pages.score, &data.score));
    *data = pages;
    Ok((plan.edits, before, grid_changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview_song(score: Value) -> Result<Song> {
        let mut song: Song = serde_json::from_value(json!({
            "title":"Test", "workspace":"song", "token":"test.0", "rate":48000,
            "frames":96000, "room":96000, "horizon":u64::MAX, "bpm":"120",
            "undo":false, "redo":false, "regions":[], "tracks":[],
            "grid":[48000,u64::MAX,score["tempo"]]
        }))?;
        let clock = philoop_music::Clock::new(48000, u64::MAX, &score)?;
        let view = philoop::PlaylistView::new(&clock, &score)?;
        song.pages = Some(authoring_bridge::Pages::new(score, clock, view)?);
        song.project_timing()?;
        Ok(song)
    }

    #[test]
    fn lane_previews_retime_the_grid_when_the_playing_tempo_changes() -> Result<()> {
        let mut song = preview_song(json!({
            "tempo":[[0,120]], "tracks":{"backing":{}},
            "playlist":{"automation":{"backing":{"tempo":{"mode":"step","clips":[
                {"id":"1","tick":0,"length":960,"row":8,"source":{"points":[[0,200]]}}
            ]}}}}
        }))?;
        let playing = song.grid.frame(4);
        for (cmd, retime) in [
            (json!({"op":"lane","row":8,"name":"Tempo"}), false),
            (json!({"op":"lane","row":7,"mute":true}), false),
            (json!({"op":"lane","row":8,"mute":true}), true),
            (json!({"op":"solo","rows":[8]}), true),
        ] {
            let (_, _, changed) = preview(&mut song, &cmd)?;
            assert_eq!(changed, retime, "{cmd}");
            if changed {
                song.project_timing()?;
            }
            let expected = if cmd["row"] == 8 && cmd["mute"] == true {
                24000
            } else {
                playing
            };
            assert_eq!(song.grid.frame(4), expected, "{cmd}");
        }
        Ok(())
    }

    #[test]
    fn previews_match_shared_proposals_and_undo_the_first_picker_number() -> Result<()> {
        let score = json!({
            "tempo":[[0,120]],
            "tracks":{"backing":{},"vox":{"name":"Vox","kind":"audio","position":0}},
            "playlist":{}
        });
        let mut song = preview_song(score.clone())?;
        let mut history = vec![];
        for cmd in [
            json!({"op":"add_track","kind":"audio","id":"air","name":"Air"}),
            json!({"op":"move_card","card":"audio:vox"}),
        ] {
            let data = song.pages.as_ref().unwrap();
            let plan = philoop::ArrangementEdit::plan(&data.score, &data.clock, &cmd)?;
            let expected = philoop_music::project_edits(&data.score, &plan.edits)?;
            let (proposal, before, changed) = preview(&mut song, &cmd)?;
            assert!(!changed);
            assert_eq!(proposal, plan.edits);
            let data = song.pages.as_ref().unwrap();
            assert_eq!(data.score, expected);
            assert_eq!(
                data.view.picker,
                data.playlist.picker(&expected, &data.clock)?
            );
            assert_eq!(
                data.view.picker.audio[0],
                cmd["card"].as_str().unwrap_or("audio:air")
            );
            history.push(before);
        }
        for edits in history.into_iter().rev() {
            preview(&mut song, &json!({"op":"arrange","edits":edits}))?;
        }
        assert_eq!(song.pages.unwrap().score, score);
        Ok(())
    }

    #[test]
    fn a_burst_cannot_preview_past_any_unconfirmed_file_operation() {
        let mut saves = Saves::default();
        let edit = || PendingEdit::new(json!({"op":"move_clip","clip":"a","tick":960})).unwrap();
        let file = || PendingEdit::new(json!({"op":"import","path":"take.wav"})).unwrap();
        for next in [edit(), edit(), file(), file()] {
            assert!(saves.accepts(&next));
            saves.commands.push_back(next);
        }
        while !saves.commands.is_empty() {
            assert!(
                !saves.accepts(&edit()),
                "a preview must wait for every queued file edit"
            );
            saves.commands.pop_front();
        }
        assert!(saves.accepts(&edit()));
    }

    #[test]
    fn only_live_controls_can_play_through_a_pending_save() {
        let mut saves = Saves::default();
        let control = PendingEdit {
            kind: EditKind::Control,
            command: json!({"op":"track","track":"keys","gain":0.8}),
            id: uuid::Uuid::now_v7().to_string(),
            delivery: None,
            projection: None,
            before: None,
            reverse: None,
        };
        saves.commands.push_back(control);
        assert!(!saves.mixer_only());
        saves.riding = true;
        assert!(saves.mixer_only());
        for cmd in [
            json!({"op":"connect","track":"keys","to":"bus-1"}),
            json!({"op":"connect","track":"keys","to":"bus-1","pre":true}),
            json!({"op":"connect","track":"keys","to":"bus-1","remove":true}),
            json!({"op":"track_eq","track":"keys","band":0,"reset":true}),
            json!({"op":"track","track":"keys","mute":true}),
            json!({"op":"undo"}),
        ] {
            saves.commands.push_back(PendingEdit::new(cmd).unwrap());
            assert!(!saves.mixer_only());
            saves.commands.pop_back();
        }
    }

    #[test]
    fn the_queue_uses_the_shared_operation_lists_and_rejects_non_edits() {
        for op in philoop::PLANNED {
            assert!(PendingEdit::new(json!({"op":op})).unwrap().previewable());
        }
        for op in philoop::FILED.iter().chain(["import"].iter()) {
            assert_eq!(
                PendingEdit::new(json!({"op":op})).unwrap().kind,
                EditKind::File
            );
        }
        for op in ["undo", "redo"] {
            assert_eq!(
                PendingEdit::new(json!({"op":op})).unwrap().kind,
                EditKind::History
            );
        }
        for op in ["save_song", "edit", "sequence", "commit", "ride"] {
            assert!(PendingEdit::new(json!({"op":op})).is_err(), "{op}");
        }
    }

    #[test]
    fn only_the_save_queue_supplies_revision_and_dispatch_fields() {
        let command = json!({"op":"notes","clip":"keys.1","remove":["first"]});
        for field in [
            "token",
            "direct",
            "gesture",
            "preview",
            "operation_id",
            "verify_delivery",
            "preview_origin",
        ] {
            let mut forged = command.clone();
            forged[field] = json!(true);
            assert!(PendingEdit::new(forged).is_err(), "{field}");
        }
        let edit = PendingEdit::new(command.clone()).unwrap();
        let request = edit.request("current");
        assert_eq!(request["token"], "current");
        assert_eq!(request["direct"], true);
        assert_eq!(
            request["operation_id"],
            edit.request("updated")["operation_id"]
        );
        assert_eq!(edit.command, command);
    }
}
