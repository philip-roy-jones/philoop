use super::*;
use philoop_music::playlist::lane_name;

fn summary(command: &Value, song: Option<&Song>) -> String {
    let op = command["op"].as_str().unwrap_or("edit");
    let name = |key: &str| command[key].as_str().unwrap_or_default();
    let subject = ["clip", "track", "pattern", "effect", "id"]
        .into_iter()
        .map(name)
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let list = song
        .and_then(|s| s.pages.as_ref())
        .map(|pages| &pages.playlist);
    let lane = |n: &Value| {
        let n = n.as_u64().and_then(|n| n.try_into().ok()).unwrap_or(1);
        list.map_or_else(|| lane_name(n), |list| list.lane_label(n))
    };
    match op {
        "notes" => format!("Edit notes in {subject}"),
        "lane" => {
            let fields: Vec<_> = ["name", "color", "mute", "solo"]
                .into_iter()
                .filter(|field| command.get(field).is_some())
                .collect();
            format!("Edit {} of {}", fields.join(" and "), lane(&command["row"]))
        }
        "solo" if command["rows"].is_array() => {
            let lanes: Vec<_> = command["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(lane)
                .collect();
            if lanes.is_empty() {
                "End the lane solo".into()
            } else {
                format!("Solo {}", lanes.join(" and "))
            }
        }
        "tempo" => format!("Set the tempo to {} BPM", command["bpm"]),
        "move_card" => "Reorder the picker".into(),
        "arrange" => {
            let first = &command["edits"][0];
            let path = &first["path"];
            let value = &first["value"];
            let mut text = if path[0] == "playlist" && path[1] == "placements" {
                let clip = value["pattern"]
                    .as_str()
                    .or_else(|| path[2].as_str())
                    .unwrap_or("clip");
                let clip = list
                    .and_then(|list| list.patterns.get(clip))
                    .map_or(clip, |p| p.name.as_str());
                match value["tick"].as_u64() {
                    Some(tick) if value["row"].is_u64() => {
                        let meter = song.map(|s| s.meter).unwrap_or_default();
                        let bar = tick / meter.bar() + 1;
                        let beat = tick % meter.bar() / meter.pulse() + 1;
                        let lane = lane(&value["row"]);
                        format!("Place {clip} on {lane}, bar {bar}, beat {beat}")
                    }
                    _ => format!("Edit placement of {clip}"),
                }
            } else {
                let subject = path
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|s| *s != "playlist")
                    .collect::<Vec<_>>()
                    .join(" › ");
                format!("Edit {subject}")
            };
            let count = command["edits"].as_array().map_or(0, Vec::len);
            if count > 1 {
                text.push_str(&format!(" and {} more changes", count - 1));
            }
            text
        }
        _ => format!("{} {subject}", op.replace('_', " "))
            .trim()
            .to_owned(),
    }
}

impl Studio {
    pub(super) fn keep_recovery(&mut self) {
        let (Some(work), Some(song)) = (&self.working, &self.song) else {
            return;
        };
        let saves = &self.pages.saves;
        let workspace = json!(song.workspace);
        let entry = |edit: &PendingEdit| {
            json!({
                "operation_id":edit.id, "workspace":workspace,
                "base":saves.lineage.back(), "edit":edit.command
            })
        };
        let mut tail = saves.commands.iter().rev();
        if let (Some(next), Some(previous)) = (tail.next(), tail.next()) {
            if self.bridge.extend_backup(work, &previous.id, entry(next)) {
                return;
            }
        }
        let mut drafts: Vec<_> = self
            .unconfirmed
            .iter()
            .filter(|entry| entry["workspace"] == workspace)
            .cloned()
            .collect();
        drafts.extend(saves.commands.iter().map(entry));
        if let Err(e) = self.bridge.remember(work.pending_backup(drafts)) {
            self.pages.failed = format!("Could not keep pending edits for recovery. {e}");
        }
    }

    /// Never trust dispatch flags or file commands supplied by a backup.
    pub(crate) fn restore_edits(&mut self, drafts: Vec<Value>) {
        let Some(song) = &self.song else {
            return;
        };
        if drafts.is_empty() {
            return;
        }
        for draft in drafts {
            self.unconfirmed.push(json!({"workspace":song.workspace,"edit":draft["edit"], "base":draft["base"],
                "reason":"Interrupted before this change could be confirmed. Check the restored song."}));
        }
        self.pages.failed = "Check edits in FILE › Review unconfirmed edits.".into();
        self.keep_recovery();
    }

    pub(crate) fn review_edits(&mut self, ui: &mut Ui) -> bool {
        ui.label("These edits could not be confirmed. Check the song before trying again.");
        let mut retry = None;
        let ready = !self.pending() && !self.opening();
        let can_retry = ready
            && !self.reloading
            && !self.pages.needs_refresh
            && self.gesture.is_none()
            && self.control.as_ref().is_some_and(|c| !c.blocked && c.ready);
        ScrollArea::vertical().max_height(230.).show(ui, |ui| {
            for (index, entry) in self.unconfirmed.iter().enumerate() {
                ui.separator();
                let current = self
                    .song
                    .as_deref()
                    .filter(|song| entry["workspace"] == json!(song.workspace));
                ui.strong(summary(&entry["edit"], current));
                if current.is_none() {
                    ui.label("This edit belongs to a different song.");
                }
                if let Some(reason) = entry["reason"].as_str() {
                    ui.label(reason);
                }
                if entry["retry"] == true
                    && current.is_some()
                    && ui
                        .add_enabled(can_retry, Button::new("Retry this edit"))
                        .clicked()
                {
                    retry = Some(index);
                }
            }
        });
        if let Some(index) = retry {
            self.retry_edit(index);
            return false;
        }
        ui.separator();
        if ui.button("Copy edit details").clicked() {
            ui.ctx()
                .copy_text(serde_json::to_string_pretty(&self.unconfirmed).unwrap());
        }
        let keep = ui
            .add_enabled(ready, Button::new("Keep current song and clear list"))
            .clicked();
        let exit = ui
            .add_enabled(ready, Button::new("Discard this list and exit"))
            .on_disabled_hover_text("Finish pending edits first.")
            .clicked();
        if keep || exit {
            self.unconfirmed.clear();
            if !self.pages.needs_refresh {
                self.pages.failed.clear();
            }
            self.keep_recovery();
            if exit {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_recovery_names_the_lane_and_what_changes() {
        for (edit, text) in [
            (
                json!({"op":"lane","row":3,"name":"Drums","color":null}),
                "Edit name and color of Lane 3",
            ),
            (
                json!({"op":"lane","row":12,"mute":true}),
                "Edit mute of Lane 12",
            ),
            (json!({"op":"solo","rows":[2,5]}), "Solo Lane 2 and Lane 5"),
            (json!({"op":"solo","rows":[]}), "End the lane solo"),
        ] {
            assert_eq!(summary(&edit, None), text);
        }
    }

    #[test]
    fn placement_recovery_is_readable_without_edit_json() {
        let edit = json!({"op":"arrange","edits":[{
            "path":["playlist","placements","intro"],
            "value":{"pattern":"keys.intro_b","track":"luma","row":1,"tick":15360}
        }]});
        assert_eq!(
            summary(&edit, None),
            "Place keys.intro_b on Lane 1, bar 5, beat 1"
        );
    }
}
