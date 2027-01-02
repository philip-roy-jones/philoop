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
    preview_from: Option<usize>,
    verifying: bool,
    original: Option<Value>,
    preview_origin: Option<String>,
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

    pub fn slow(&self) -> bool {
        self.started
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(750))
    }

    pub(crate) fn progress(&self) -> Option<&'static str> {
        self.slow().then_some("Still saving edits…")
    }

    /// A receipt can include another editor's changes that were never in our
    /// optimistic preview. Check the next command against what we actually saw.
    fn check_next(&mut self, last: &PendingEdit, receipt: &Value, song: &Song) -> Result<()> {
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
            self.original = Some(data.score.clone());
            return Ok(());
        }
        let next = self.commands.front_mut().unwrap();
        anyhow::ensure!(
            last.previewable() && next.previewable(),
            "Review the updated song before continuing this edit."
        );
        let before = before.ok_or_else(|| anyhow::anyhow!("Missing earlier Playlist"))?;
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

fn check_midi_routes(pages: &authoring_bridge::Pages, edit: &PendingEdit) -> Result<()> {
    if edit.kind != EditKind::Planned {
        return Ok(());
    }
    let cmd = &edit.command;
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
    let plan = philoop::ArrangementEdit::plan(&pages.score, &pages.clock, cmd)?;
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
            return self.enqueue(edit);
        };
        if !self.enqueue(edit) {
            self.cancel_preview();
            return false;
        }
        self.send_ride(control.release());
        self.gesture = None;
        true
    }

    fn enqueue(&mut self, edit: Edit<'_>) -> bool {
        let Some(song) = &self.song else {
            return false;
        };
        let Some(pages) = &song.pages else {
            return false;
        };
        let edit = match edit.prepare(pages) {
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
            if !self.pages.can_reverse(edit.command["op"] == "undo") {
                return false;
            }
        }
        let stale = self
            .pages
            .pressed
            .is_some_and(|e| e != self.pages.gesture_epoch);
        if stale && edit.previewable() && edit.command["op"] != "tempo" {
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
            || (edit.previewable() && !saves.commands.iter().all(PendingEdit::previewable))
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
            saves.original = Some(pages.score.clone());
            saves.preview_origin = None;
        }
        self.pages.failed.clear();
        if edit.previewable() {
            saves.preview_from.get_or_insert(saves.commands.len());
        }
        saves.riding |= edit.kind == EditKind::Control;
        saves.commands.push_back(edit);
        self.keep_recovery();
        if first {
            self.dispatch_page();
        }
        !self.pages.saves.commands.is_empty()
    }

    fn dispatch_page(&mut self) {
        let saves = &mut self.pages.saves;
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
        let Some(start) = self.pages.saves.preview_from.take() else {
            return;
        };
        self.ctx.request_repaint();
        let song = Arc::get_mut(self.song.as_mut().unwrap()).unwrap();
        for edit in self
            .pages
            .saves
            .commands
            .iter()
            .skip(start)
            .take_while(|c| c.previewable())
        {
            if let Err(error) = preview(song, &edit.command) {
                self.status = format!("Checking edit. {error:#}");
            }
        }
    }

    fn reject_pages(&mut self, error: String) {
        self.gesture = None;
        self.send_ride(editor::Ride::reject());
        let saves = std::mem::take(&mut self.pages.saves);
        self.pages.cancel_drag();
        self.pages.needs_refresh = true;
        if self.play_pending() {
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
        self.pages.record(&receipt);
        let saves = &mut self.pages.saves;
        let last = saves.commands.pop_front().unwrap();
        saves.verifying = false;
        if !last.previewable() {
            self.pages.cancel_drag();
        }
        let saves = &mut self.pages.saves;
        if receipt["token"] != receipt["base"] {
            saves
                .lineage
                .push_back(receipt["token"].as_str().unwrap().into());
        }
        if let Some(error) = ev.error.take() {
            self.reject_pages(error);
            return false;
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
                .and_then(|song| saves.check_next(&last, &receipt, song));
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

fn preview(song: &mut Song, cmd: &Value) -> Result<()> {
    let data = song.pages.as_mut().unwrap();
    let plan = philoop::ArrangementEdit::plan(&data.score, &data.clock, cmd)?;
    let next = philoop_music::project_edits(&data.score, &plan.edits)?;
    let meter = philoop_music::Meter::read(&next)?;
    let clock = philoop_music::Clock::new(data.clock.rate(), u64::MAX, &next)?;
    let view = philoop::PlaylistView::new(&clock, &next)?;
    let mut pages = authoring_bridge::Pages::new(next, clock, view)?;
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
    *data = pages;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_live_controls_can_play_through_a_pending_save() {
        let mut saves = Saves::default();
        let control = PendingEdit {
            kind: EditKind::Control,
            command: json!({"op":"track","track":"keys","gain":0.8}),
            id: uuid::Uuid::now_v7().to_string(),
            delivery: None,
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
