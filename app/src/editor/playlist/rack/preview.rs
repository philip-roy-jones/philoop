use super::super::*;
use philoop_music::{
    automation::{Lane, Mode},
    parameter::Parameter as ControlTarget,
};

use eframe::egui::epaint::Mesh;
use philoop_music::playlist::Note;

fn note_mesh<'a, I: Iterator<Item = &'a Note>>(
    r: Rect,
    color: Color32,
    offset: u64,
    length: u64,
    notes: impl Fn() -> I,
) -> Option<Mesh> {
    if length == 0 || !r.is_positive() {
        return None;
    }
    let end = offset.saturating_add(length);
    let visible = || notes().filter(|n| (offset..end).contains(&n.tick));
    let (low, high) = visible().fold((127, 0), |(lo, hi), note| {
        (lo.min(note.pitch), hi.max(note.pitch))
    });
    if low > high {
        return None;
    }
    let step = (r.height() / (f32::from(high - low) + 1.)).min(5.);
    let middle = (f32::from(high) + f32::from(low)) * 0.5;
    let thickness = (step * 0.8).max(1.5).min(r.height());
    let scale = r.width() / length as f32;
    let mut mesh = Mesh::default();
    for note in visible() {
        let x = (r.left() + (note.tick - offset) as f32 * scale).min(r.right() - 1.5);
        let y = r.center().y + (middle - f32::from(note.pitch)) * step;
        let width = (note.duration.min(end - note.tick) as f32 * scale - 1.).max(1.5);
        mesh.add_colored_rect(
            rect(x, y - thickness * 0.5, width, thickness).intersect(r),
            if note.mute {
                color.gamma_multiply(0.35)
            } else {
                color
            },
        );
    }
    Some(mesh)
}

pub(super) fn midi(p: &Painter, r: Rect, color: Color32, pattern: &Pattern, bar: u64) -> bool {
    let Some(mesh) = note_mesh(r, color, 0, pattern.length(bar), || pattern.all_notes()) else {
        return false;
    };
    p.with_clip_rect(r).add(mesh);
    true
}

pub(super) struct Timeline<'a> {
    pub clip: &'a philoop::MidiClip,
    pub pattern: &'a Pattern,
    pub meter: philoop_music::Meter,
    pub position: Option<u64>,
}

impl Timeline<'_> {
    pub fn part(&self, r: Rect, id: &str, color: Color32) -> Option<Mesh> {
        let notes = self.pattern.part(&self.clip.track, id)?;
        note_mesh(r, color, self.clip.offset, self.clip.length, || {
            notes.values()
        })
    }

    pub fn paint(&self, p: &Painter, r: Rect, mesh: Mesh) {
        p.block(r.expand2(vec2(4., 3.)), 2, BG);
        let scale = r.width() / self.clip.length as f32;
        let beat = self.meter.pulse() as f32 * scale;
        let bar = self.meter.bar() as f32 * scale;
        let mut spacing = if beat >= 10. { beat } else { bar };
        while spacing < 10. {
            spacing *= 2.;
        }
        let mut x = r.left() + spacing;
        while x < r.right() - 0.5 {
            p.rule(pos2(x, r.top()), pos2(x, r.bottom()), HEADER);
            x += spacing;
        }
        p.add(mesh);
        if let Some(tick) = self
            .position
            .and_then(|tick| tick.checked_sub(self.clip.tick))
            .filter(|tick| *tick < self.clip.length)
        {
            let x = r.left() + tick as f32 * scale;
            p.rule(pos2(x, r.top() - 1.), pos2(x, r.bottom() + 1.), WHITE);
        }
    }
}

pub(super) fn audio(
    p: &Painter,
    r: Rect,
    color: Color32,
    song: &Song,
    clip: &philoop::AudioClip,
) -> bool {
    let Some(source) = song
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .find(|c| c.id == clip.id)
    else {
        return false;
    };
    wave(&p.with_clip_rect(r), r, &source.wave, color);
    !source.wave.is_empty() && r.is_positive()
}

fn curve_line(r: Rect, lane: &Lane, control: &ControlTarget) -> Vec<Pos2> {
    let Some(&(first, start)) = lane.points.first() else {
        return vec![];
    };
    let y = |value| r.bottom() - r.height() * control.spec.normalize(value) as f32;
    let mut line = vec![pos2(r.left(), y(start))];
    let span = lane.points.last().unwrap().0 - first;
    if span == 0 {
        line.push(pos2(r.right(), y(start)));
        return line;
    }
    let columns = (r.width().ceil() as u64).clamp(1, 4096).min(span);
    for i in 1..=columns {
        let tick = first + (u128::from(span) * u128::from(i) / u128::from(columns)) as u64;
        let x = r.left() + r.width() * ((tick - first) as f32 / span as f32);
        let next = y(lane.value(tick).unwrap());
        let prev = line.last().unwrap().y;
        if lane.mode == Mode::Step && next != prev {
            line.push(pos2(x, prev));
        }
        line.push(pos2(x, next));
    }
    line
}

pub(super) fn automation(
    p: &Painter,
    r: Rect,
    color: Color32,
    d: &Pages,
    row: &str,
    control: &ControlTarget,
) -> bool {
    let Some(stored) = ac::row_lane(d, row) else {
        return false;
    };
    if !r.is_positive() {
        return false;
    }
    let muted;
    let lane = if let Some(curve) = row
        .strip_prefix('/')
        .and_then(|id| d.playlist.curves.get(id))
    {
        muted = curve.source_lane(Meter::read(&d.score).unwrap().bar());
        if muted.points.is_empty() {
            return false;
        }
        &muted
    } else if stored.points.is_empty() {
        let Some(clip) = stored.clips.iter().find(|c| !c.source.points.is_empty()) else {
            return false;
        };
        muted = clip.visible_lane(stored.mode);
        &muted
    } else {
        stored
    };
    let ink = if !stored.bypass && (stored.active() || row.starts_with('/')) {
        color
    } else {
        color.gamma_multiply(0.5)
    };
    let line = curve_line(r, lane, control);
    p.with_clip_rect(r.expand(1.))
        .add(Shape::line(line, Stroke::new(1.6_f32, ink)));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_preview_shows_only_visible_onsets_and_clips_the_last_note() {
        let r = rect(10., 10., 100., 20.);
        let note = |tick, pitch| Note {
            tick,
            pitch,
            duration: 240,
            ..Default::default()
        };
        let notes = [
            note(100, 42),
            note(240, 60),
            Note {
                mute: true,
                ..note(600, 72)
            },
            note(720, 95),
        ];
        let mesh = note_mesh(r, WHITE, 240, 480, || notes.iter()).unwrap();
        assert_eq!(mesh.vertices.len(), 8);
        let (low, high) = mesh.vertices.split_at(4);
        assert_eq!(low[0].pos.x, r.left());
        assert_eq!(high[0].pos.x, 85.);
        assert!(high[0].pos.y < low[0].pos.y);
        assert!(high[0].color.a() < low[0].color.a());
        assert!(mesh.vertices.iter().all(|v| r.contains(v.pos)));
        assert!(note_mesh(r, WHITE, 721, 480, || notes.iter()).is_none());
    }

    #[test]
    fn curve_fits_its_own_ticks_and_uses_the_editor_interpolation() {
        let r = rect(10., 10., 20., 10.);
        let control = ControlTarget::automation_curve();
        let mut lane = Lane::default();
        assert!(curve_line(r, &lane, &control).is_empty());
        lane.set(3840, 0.25);
        assert_eq!(
            curve_line(r, &lane, &control),
            [pos2(10., 17.5), pos2(30., 17.5)]
        );
        lane.set(4800, 1.);
        lane.bend(3840, 1.);
        let line = curve_line(r, &lane, &control);
        assert_eq!(line[10].x, 20.);
        assert!(line[10].y < 11.);
        lane.set_mode(Mode::Step);
        let line = curve_line(r, &lane, &control);
        assert!(line.ends_with(&[pos2(30., 17.5), pos2(30., 10.)]));
    }
}
