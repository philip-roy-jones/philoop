//! The header of each Playlist lane, with its name, color and light.
use super::*;
use crate::controls::Light;
use crate::style::ink;
use philoop_music::playlist::{lane_name, Row};

/// What a plain click on a lane's light changes. It always flips the light:
/// during a solo it adds the lane or takes it out, and turning off the only
/// soloed lane ends the solo.
fn switched(n: u16, row: &Row, soloed: usize) -> Value {
    match (row.solo, soloed) {
        (_, 0) => json!({"op":"lane","row":n,"mute":!row.mute}),
        (false, _) => json!({"op":"lane","row":n,"solo":true}),
        (true, 1) => json!({"op":"lane","row":n,"solo":false,"mute":true}),
        (true, _) => json!({"op":"lane","row":n,"solo":false}),
    }
}

impl Studio {
    pub(super) fn playlist_heads(&mut self, ui: &mut Ui, d: &Pages, v: &View) {
        let corner = Rect::from_min_max(v.body.min, v.heads.right_top());
        ui.painter().block(corner, 0, HEADER);
        ui.painter().label(
            corner.left_center() + vec2(12., 0.),
            Align2::LEFT_CENTER,
            "Lanes",
            12.,
            QUIET,
        );
        let mut heads = ui.new_child(UiBuilder::new().id_salt("playlist-heads").max_rect(v.heads));
        heads.set_clip_rect(ui.clip_rect().intersect(v.heads));
        let p = heads.painter();
        p.block(v.heads, 0, PANEL);
        p.rule(v.heads.right_top(), v.heads.right_bottom(), LINE);
        for n in v.tracks() {
            self.lane_head(&mut heads, d, n, v.header(n));
        }
    }

    fn lane_head(&mut self, ui: &mut Ui, d: &Pages, n: u16, r: Rect) {
        let row = d.playlist.rows.get(&n).cloned().unwrap_or_default();
        let back = ui.interact(r, ui.id().with(n), Sense::click());
        self.pages.probe(&format!("playlist-lane-{n}"), r.center());
        let fill = row.color.as_deref().and_then(parse_hex_color);
        let text = match fill {
            Some(fill) => ink(fill),
            None if row.name.is_some() => WHITE,
            None => QUIET,
        };
        ui.painter().block(r, 2, fill.unwrap_or(HEADER));
        let light = Rect::from_center_size(r.right_bottom() - vec2(13., 13.), Vec2::splat(20.));
        let name = r.left_top() + vec2(8., 12.);
        let end = if light.top() < name.y + 8. {
            light.left()
        } else {
            r.right() - 4.
        };
        elide(
            ui.painter(),
            name,
            row.name.as_deref().unwrap_or(&lane_name(n)),
            12.,
            end - name.x,
            text,
        );
        if back.hovered() {
            self.hint("Right-click to rename or color this lane");
        }
        back.on_hover_text(d.playlist.lane_label(n))
            .context_menu(|ui| self.lane_menu(ui, n, &row));
        self.lane_light(ui, d, n, &row, light);
    }

    fn lane_menu(&mut self, ui: &mut Ui, n: u16, row: &Row) {
        let rename = ui.button("Rename & color…");
        self.pages.probe("lane-menu-rename", rename.rect.center());
        if rename.clicked() {
            self.open_rename_color(
                RenameTarget::Lane(n),
                row.name.clone().unwrap_or_default(),
                row.color.clone(),
            );
            ui.close_menu();
        }
        let reset = ui.add_enabled(
            row.name.is_some() || row.color.is_some(),
            Button::new("Reset name & color"),
        );
        self.pages.probe("lane-menu-reset", reset.rect.center());
        if reset.clicked() {
            self.edit(json!({"op":"lane","row":n,"name":null,"color":null}));
            ui.close_menu();
        }
    }

    /// Like FL Studio's track light, a click mutes the lane and a right-click
    /// or Ctrl+click solos it.
    fn lane_light(&mut self, ui: &mut Ui, d: &Pages, n: u16, row: &Row, r: Rect) {
        let heard = d.lanes.heard(n);
        let probe = format!("lane-light-{n}");
        let lit = Light::new(heard)
            .soloed(row.solo)
            .probe(&probe)
            .show_padded(ui, ui.id().with(("light", n)), r, 2.5);
        if lit.response.hovered() {
            self.solo_hint(if heard { "Mute" } else { "Unmute" });
            let state = match (row.solo, row.mute, heard) {
                (true, ..) => "Soloed",
                (_, true, _) => "Muted",
                (_, _, false) => "Silenced by a solo",
                _ => "On",
            };
            lit.response
                .on_hover_text(format!("{} · {state}", d.playlist.lane_label(n)));
        }
        if !lit.toggle && !lit.solo {
            return;
        }
        let soloed = d.playlist.rows.values().filter(|row| row.solo).count();
        let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        self.edit(match (lit.solo, ctrl) {
            (false, false) => switched(n, row, soloed),
            (true, true) => json!({"op":"lane","row":n,"solo":!row.solo}),
            _ if row.solo && soloed == 1 => json!({"op":"solo","rows":[]}),
            _ => json!({"op":"solo","rows":[n]}),
        });
    }
}
