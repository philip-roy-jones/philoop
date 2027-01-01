use super::*;
use crate::controls::{Knob, Number};
use philoop_music::playlist::AudioSource;
use std::path::Path;

/// The picker and the editor show the complete sound, independent of trims on a placement.
pub(super) fn source_wave(p: &Painter, r: Rect, color: Color32, d: &Pages, id: &str) -> bool {
    let Some(source) = d.playlist.audio_sources.get(id) else {
        return false;
    };
    let Some(peaks) = d.view.audio_waves.get(id).filter(|peaks| !peaks.is_empty()) else {
        return false;
    };
    let p = p.with_clip_rect(r);
    if source.reverse || source.gain != 1. {
        let mut processed: Vec<_> = peaks
            .iter()
            .map(|v| (v * source.gain as f32).min(1.))
            .collect();
        if source.reverse {
            processed.reverse();
        }
        wave(&p, r, &processed, color);
    } else {
        wave(&p, r, peaks, color);
    }
    true
}

impl Studio {
    pub(in crate::editor) fn load_audio_source(&mut self, id: &str, path: &Path) {
        self.edit(json!({"op":"import","source":true,"track":id,"path":path}));
    }

    fn choose_audio_source(&mut self, id: &str) {
        #[cfg(not(test))]
        let picked = rfd::FileDialog::new()
            .set_title("Load audio clip")
            .add_filter("Audio files", &["wav", "wave", "aif", "aiff", "aifc"])
            .pick_file();
        #[cfg(test)]
        let picked = self.probes.wav_path.take();
        if let Some(path) = picked {
            self.load_audio_source(id, &path);
        }
    }

    pub(in crate::editor) fn audio_clip_editor(
        &mut self,
        ui: &mut Ui,
        bar: &mut TitleBar,
        s: &Song,
        d: &Pages,
        id: &str,
    ) {
        let Some(track) = d
            .view
            .tracks
            .iter()
            .find(|t| t.id == id && t.kind == Kind::Audio)
        else {
            return;
        };
        let source = d.playlist.audio_sources.get(id);
        let placements = d
            .view
            .audio
            .iter()
            .filter(|a| a.track == id && source.is_some_and(|src| src.take == a.take))
            .count();
        let status = match placements {
            0 => " (unplaced)".into(),
            1 => String::new(),
            n => format!(" ({n} placements)"),
        };
        bar.title(format!("Audio clip - {}{status}", track.name));
        if bar.minimized() {
            return;
        }
        let area = ui.max_rect().shrink(12.);
        let p = ui.painter().clone();
        self.pages
            .probe(&format!("audio-editor-{id}"), area.center());
        let Some(source) = source else {
            let center = area.center();
            p.block(area, 4, BG);
            p.outline(area, 4, LINE);
            p.label(
                center - vec2(0., 46.),
                Align2::CENTER_CENTER,
                ph::WAVEFORM,
                36.,
                QUIET,
            );
            let load = Rect::from_center_size(center, vec2(156., 34.));
            self.pages.probe(&format!("audio-load-{id}"), load.center());
            if button(ui, load, ph::FOLDER_OPEN, "Load audio…", true) {
                self.choose_audio_source(id);
            }
            p.label(
                center + vec2(0., 37.),
                Align2::CENTER_CENTER,
                "Or drop a WAV or AIFF file here",
                13.,
                QUIET,
            );
            return;
        };
        let ink = track_color(track);
        let replace = rect(area.right() - 124., area.top(), 124., 30.);
        self.pages
            .probe(&format!("audio-load-{id}"), replace.center());
        if button(ui, replace, ph::FOLDER_OPEN, "Replace…", false) {
            self.choose_audio_source(id);
        }
        let header = area.left_top() + vec2(12., 15.);
        p.label(header, Align2::CENTER_CENTER, ph::FILE_AUDIO, 22., ink);
        let name = header + vec2(21., -8.);
        elide(
            &p,
            name,
            &source.take,
            14.,
            replace.left() - name.x - 8.,
            WHITE,
        );
        let seconds = source.length(s.rate as u32) as f64 / s.rate as f64;
        p.label(
            name + vec2(0., 17.),
            Align2::LEFT_CENTER,
            &format!(
                "{seconds:.3} s   ·   {:.1} kHz   ·   {:.3}×",
                source.rate as f64 / 1000.,
                source.speed
            ),
            12.,
            QUIET,
        );
        let strip = rect(area.left(), area.bottom() - 90., area.width(), 90.);
        let view = Rect::from_min_max(
            area.left_top() + vec2(0., 44.),
            strip.right_top() - vec2(0., 10.),
        );
        self.pages.probe(&format!("audio-wave-{id}"), view.center());
        p.block(view, 3, BG);
        let plot = view.shrink2(vec2(7., 5.));
        for i in 1..8 {
            let x = plot.left() + plot.width() * i as f32 / 8.;
            p.rule(pos2(x, plot.top()), pos2(x, plot.bottom()), HEADER);
        }
        p.rule(plot.left_center(), plot.right_center(), LINE);
        if !source_wave(&p, plot, ink, d, id) {
            p.label(
                plot.center(),
                Align2::CENTER_CENTER,
                "Waveform unavailable",
                13.,
                QUIET,
            );
        }
        p.outline(view, 3, LINE);
        self.audio_source_controls(ui, d, id, source, strip);
    }

    fn audio_source_controls(
        &mut self,
        ui: &mut Ui,
        d: &Pages,
        id: &str,
        src: &AudioSource,
        r: Rect,
    ) {
        let p = ui.painter().clone();
        let width = (r.width() / 4.).min(150.);
        let center = |i: usize| r.center() + vec2((i as f32 - 1.5) * width, 0.);
        let gain = (20. * src.gain.log10()).max(-90.);
        let pitch = src.speed.log2() * 12.;
        let controls = [
            (
                "gain",
                "Gain (dB)",
                1.,
                Knob::level("Gain", gain, -90.0..=36., 0.).format(|v| format!("{v:.1} dB")),
            ),
            ("pan", "Pan (%)", 100., Knob::pan("Pan", src.pan)),
            (
                "speed",
                "Pitch (st)",
                36.,
                Knob::pan("Pitch", pitch / 36.).format(|v| format!("{:+.2} st", v * 36.)),
            ),
        ];
        for (i, (key, label, scale, knob)) in controls.into_iter().enumerate() {
            let pos = center(i);
            p.label(
                pos - vec2(0., 36.),
                Align2::CENTER_CENTER,
                label,
                12.,
                QUIET,
            );
            let gesture = knob.probe(&format!("audio-{key}-{id}")).show(
                ui,
                Id::new(("audio-knob", id, key)),
                Rect::from_center_size(pos - vec2(0., 5.), Vec2::splat(36.)),
            );
            let value = gesture.value * scale;
            let number = match key {
                "gain" => Number::new("Gain", value, -90.0..=36.)
                    .step(0.5)
                    .fine(0.1)
                    .format(|v| format!("{v:.1}")),
                "pan" => Number::new("Pan", value, -100.0..=100.),
                _ => Number::new("Pitch", value, -36.0..=36.)
                    .fine(0.01)
                    .format(|v| format!("{v:.2}")),
            };
            let readout = number.probe(&format!("audio-value-{key}-{id}")).show(
                ui,
                Id::new(("audio-value", id, key)),
                Rect::from_center_size(pos + vec2(0., 31.), vec2(79., 22.)),
            );
            if let Some(hint) = gesture.hint.or(readout.hint) {
                self.hint(hint);
            }
            if !gesture.commit && !readout.commit {
                continue;
            }
            let value = readout.value;
            let setting = match key {
                "gain" if value <= -90. => 0.,
                "gain" => 10_f64.powf(value / 20.),
                "pan" => value / 100.,
                _ => 2_f64.powf(value / 12.),
            };
            self.playlist_send(
                d,
                vec![json!({"op":"audio_source","track":id,(key):setting})],
            );
        }
        let reverse = Rect::from_center_size(center(3) - vec2(0., 15.), vec2(90., 28.));
        self.pages
            .probe(&format!("audio-reverse-{id}"), reverse.center());
        if button(ui, reverse, "", "Reverse", src.reverse) {
            self.playlist_send(
                d,
                vec![json!({"op":"audio_source","track":id,"reverse":!src.reverse})],
            );
        }
        let reset = reverse.translate(vec2(0., 34.));
        self.pages
            .probe(&format!("audio-reset-{id}"), reset.center());
        if button(ui, reset, "", "Reset", false) {
            self.playlist_send(
                d,
                vec![json!({"op":"audio_source","track":id,
                "gain":1.0,"pan":0.0,"speed":1.0,"reverse":false})],
            );
        }
    }
}
