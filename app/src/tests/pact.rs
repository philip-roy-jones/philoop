use super::pages::{at, click, menu, settle, token};
use super::*;
use crate::windows::Win;

const SYNTH_SRC: &str = r#"
plugin "Acid Sub" {
    id: "org.pact.rehearsal.acid-sub",
    kind: instrument,
    voices: 4,
    tail: 2400,
}

param cutoff: hz = 500.0 (40.0..18000.0, log, group: "Filter")
param drive:  db = 2.0   (0.0..24.0, group: "Tone")

telemetry peak: meter[2] ("Peak")

voice {
    let phase: f32 = 0.0;
    let env: Adsr;
    let filt: Svf;

    fn render(note: Note) -> (f32, f32) {
        let dt = note.hz * inv_sample_rate;
        phase = wrap(phase + dt);
        let osc = saw_blep(phase, dt);
        let g = env.tick(note.gate, 2.0, 20.0, 0.85, 50.0);
        let y = filt.lowpass(tanh(osc * db_to_lin(drive)), cutoff, 0.25) * g * note.velocity * 0.4;
        (y, y)
    }
}

fn process(l: f32, r: f32) -> (f32, f32) {
    emit(peak, l, r);
    (l, r)
}

tool "brighten" ("Boost cutoff and drive") {
    cutoff = clamp(cutoff * 2.0, 40.0, 18000.0);
    drive = clamp(drive + 6.0, 0.0, 24.0);
}
"#;

const FX_SRC: &str = r#"
plugin "Gain Drive" {
    id: "org.pact.rehearsal.gain-drive",
    kind: effect,
}

param boost: db = 6.0 (-12.0..24.0, group: "Drive")

fn process(l: f32, r: f32) -> (f32, f32) {
    let g = db_to_lin(boost);
    (tanh(l * g), tanh(r * g))
}
"#;

#[path = "../../../tests/fixtures/readonly.rs"]
mod readonly;

#[test]
fn readonly_views_leave_no_unconfirmed_edits() {
    let mut d = super::untitled::launch();
    let bundle = readonly::bundle(SYNTH_SRC, "tone/drive");
    let file = d.dir.path().join("readonly.pact");
    std::fs::write(&file, serde_json::to_vec(&bundle).unwrap()).unwrap();
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}));
    settle(&mut d, &t);
    for kind in ["toggle", "select"] {
        let t = token(&d);
        d.app.edit(json!({"op":"plugin_view","track":"acid","view":{
            "id":kind,"title":"Drive","root":{"node":"control","kind":kind,"param":"tone/drive"}
        }}));
        settle(&mut d, &t);
        for _ in 0..4 {
            d.frame(vec![]);
        }
        let t = token(&d);
        let pos = at(&d, "pact-acid-param-tone/drive");
        d.motion(pos);
        d.button(pos, true);
        d.button(pos, false);
        if kind == "select" {
            let option = pos + vec2(0., 42.);
            d.motion(option);
            d.button(option, true);
            d.button(option, false);
        }
        d.saved();
        assert!(d.app.unconfirmed.is_empty() && d.app.pages.failed.is_empty());
        assert!(d.app.gesture.is_none());
        assert_eq!(token(&d), t);
    }
}

fn write_pact(dir: &std::path::Path, file_name: &str, src: &str, ui: Option<Value>) -> PathBuf {
    let mut compiled = philoop_engine::pact::lang::compile(src).expect("compile PACT fixture");
    if let Some(raw_ui) = ui {
        let fp: philoop_engine::pact::spec::FaceplateSpec =
            serde_json::from_value(raw_ui).expect("parse faceplate fixture");
        fp.validate(&compiled.manifest).expect("validate faceplate");
        fp.merge_control_skins(&mut compiled.bundle.theme);
        compiled.bundle.ui = Some(fp);
    }
    let path = dir.join(file_name);
    std::fs::write(&path, serde_json::to_vec(&compiled.bundle).unwrap()).unwrap();
    path
}

fn score(d: &Desktop) -> &Value {
    &d.app.song.as_ref().unwrap().pages.as_ref().unwrap().score
}

fn drag(d: &mut Desktop, key: &str, by: Vec2) {
    d.frame(vec![]);
    let from = at(d, key);
    d.motion(from);
    d.button(from, true);
    d.motion(from + by);
    d.button(from + by, false);
    d.frame(vec![]);
    d.check();
}

fn rms(frames: &[[f32; 2]]) -> f32 {
    let sum: f64 = frames
        .iter()
        .map(|[l, r]| f64::from(*l) * f64::from(*l) + f64::from(*r) * f64::from(*r))
        .sum();
    (sum / (frames.len().max(1) * 2) as f64).sqrt() as f32
}

fn refresh_probes(d: &mut Desktop) {
    d.app.pages.probes.clear();
    d.frame(vec![]);
    d.check();
}

#[test]
fn preset_panels_leave_the_transport_playlist_and_mixer_interactive() {
    use crate::editor::Pane;
    let mut d = pact_song(SYNTH_SRC, "acid", 32);
    d.app.show_pane(Pane::Mixer);
    let synth = Win::Instrument("acid".into());
    d.app.open_window(synth.clone());
    d.frame(vec![]);
    d.caught_up();
    for open in ["preset-browse-acid", "preset-save-acid"] {
        click(&mut d, open);
        refresh_probes(&mut d);
        assert!(d.app.pages.probes.contains_key("preset-close-acid"));
        d.space();
        d.key(Key::S, Modifiers::COMMAND);
        assert!(!d.app.playing() && !d.app.saving);
        assert!(matches!(d.app.dialog, Dialog::None));
        click(&mut d, "play");
        d.wait(|s| s.playing());
        assert!(rms(&d.pull(9600)) > 0.01);
        click(&mut d, "stop");
        assert!(!d.app.playing());
        click(&mut d, "playlist-header");
        assert_eq!(d.app.active_pane(), Some(Pane::Playlist));
        for mute in [true, false] {
            let t = token(&d);
            click(&mut d, "mixer-mute-acid");
            assert_eq!(d.app.active_pane(), Some(Pane::Mixer));
            settle(&mut d, &t);
            assert_eq!(score(&d)["tracks"]["acid"]["mute"] == true, mute);
        }
        d.caught_up();
        d.space();
        d.wait(|s| s.playing());
        d.space();
        assert!(!d.app.playing());
        refresh_probes(&mut d);
        click(&mut d, "preset-close-acid");
        refresh_probes(&mut d);
        assert!(d.app.editor.windows.is_visible(&synth));
        assert!(d.app.pages.probes.contains_key(open));
    }
}

#[test]
fn preset_panels_stay_in_their_own_editor_and_escape_closes_only_the_focused_panel() {
    let mut d = pact_song(SYNTH_SRC, "acid", 32);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_effect","track":"acid","slot":1,"pact_source":FX_SRC,
        "pact_presets":[{"id":"soft","name":"Soft","params":{"drive/boost":-12.}}]
    })));
    settle(&mut d, &t);
    let synth = Win::Instrument("acid".into());
    let effect = Win::Effect("gain-drive".into());
    d.app.open_window(synth.clone());
    d.frame(vec![]);
    let synth_bounds = d.app.editor.windows.rect(&synth).unwrap();
    click(&mut d, "preset-browse-acid");
    d.frame(vec![]);
    d.frame(vec![Input::Text("No matches".into())]);
    d.app.open_window(effect.clone());
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "preset-next-gain-drive");
    settle(&mut d, &t);
    assert_eq!(
        score(&d)["effects"]["gain-drive"]["preset"]["id"],
        "factory:soft"
    );
    let t = token(&d);
    let effect_bounds = d.app.editor.windows.rect(&effect).unwrap();
    click(&mut d, "preset-save-gain-drive");
    d.frame(vec![]);
    d.frame(vec![Input::Text("Draft".into())]);
    refresh_probes(&mut d);
    for key in ["preset-close-acid", "preset-search", "preset-open-file"] {
        assert!(
            synth_bounds.contains(at(&d, key)),
            "{key} outside {synth_bounds:?}"
        );
    }
    for key in [
        "preset-close-gain-drive",
        "preset-save-name",
        "preset-save-confirm",
        "preset-save-export",
    ] {
        assert!(
            effect_bounds.contains(at(&d, key)),
            "{key} outside {effect_bounds:?}"
        );
    }
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("pact-acid-param-filter/cutoff"));
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("pact-gain-drive-param-drive/boost"));
    d.key(Key::Escape, Modifiers::NONE);
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-close-acid"));
    assert!(!d.app.pages.probes.contains_key("preset-close-gain-drive"));
    assert!(d.app.pages.probes.contains_key("preset-save-gain-drive"));
    d.app.open_window(synth.clone());
    assert!(texts(&mut d).iter().any(|s| s == "No matches"));
    click(&mut d, "preset-search");
    d.key(Key::Escape, Modifiers::NONE);
    refresh_probes(&mut d);
    assert!(!d.app.pages.probes.contains_key("preset-close-acid"));
    assert!(d.app.pages.probes.contains_key("preset-browse-acid"));
    assert!(d.app.editor.windows.is_visible(&effect));
    assert!(d.app.editor.windows.is_visible(&synth));
    assert_eq!(token(&d), t);
}

#[test]
fn preset_header_leaves_a_dense_two_row_faceplate_accessible() {
    let mut d = super::untitled::launch();
    let source = r#"
        plugin "Ember" { id: "org.pact.test.ember", kind: instrument, voices: 8 }
        param shape: pct = 0.5 (0.0..1.0)
        param chime: pct = 0.5 (0.0..1.0)
        param cutoff: pct = 0.5 (0.0..1.0)
        param resonance: pct = 0.5 (0.0..1.0)
        param attack: pct = 0.5 (0.0..1.0)
        param decay: pct = 0.5 (0.0..1.0)
        param sustain: pct = 0.5 (0.0..1.0)
        param release: pct = 0.5 (0.0..1.0)
        voice { fn render(note: Note) -> (f32, f32) { (0.0, 0.0) } }
    "#;
    let group = |title: &str, controls: [&str; 4]| {
        json!({
            "type":"section","title":title,"children":[{"type":"row","gap":20,
            "children":controls.map(|key| json!({"type":"knob","param":key,"radius":24,"ticks":true,"style":"hardware"}))}]
        })
    };
    let t = token(&d);
    d.app.edit(json!({"op":"add_track","kind":"instrument","id":"ember","pact_source":source,
        "pact_ui":{"width":502,"header":{"title":"EMBER","badge":"8 VOICES","subtitle":"STEREO POLYSYNTH"},
        "body":{"type":"column","gap":8,"children":[
            {"type":"row","gap":8,"children":[
                {"type":"display","title":"FILTER","kind":"filter","height":74,"params":["cutoff","resonance"]},
                {"type":"display","title":"AMPLITUDE","kind":"envelope","height":74,"params":["attack","decay","sustain","release"]}]},
            group("OSCILLATORS  /  FILTER",["shape","chime","cutoff","resonance"]),
            group("ENVELOPE",["attack","decay","sustain","release"])]}},
        "pact_presets":[{"id":"warm","name":"Warm","params":{"cutoff":0.3}}]}));
    settle(&mut d, &t);
    let window = Win::Instrument("ember".into());
    d.app.open_window(window.clone());
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let t = token(&d);
    click(&mut d, "preset-next-ember");
    settle(&mut d, &t);
    super::pages::motion::Film("preset-dense", 0).snap(&mut d, "");
    let r = d.app.editor.windows.rect(&window).unwrap();
    let last = at(&d, "pact-ember-param-release");
    assert!(
        r.contains(last + vec2(24., 48.)),
        "last dial at {last:?} in {r:?}"
    );
}

#[test]
fn preset_browser_filters_factory_sounds_and_recalls_a_user_variation() {
    let mut d = super::untitled::launch();
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_track","kind":"instrument","id":"acid","pact_source":SYNTH_SRC,
        "pact_ui":{"width":340,"body":{"type":"knob","param":"tone/drive","radius":24}},
        "pact_presets":[
            {"id":"hush","name":"Hush","bank":"Bass","tags":["Muted"],"params":{"filter/cutoff":180.}},
            {"id":"bite","name":"Bite","bank":"Bass","tags":["Bright"],"params":{"filter/cutoff":5800.}}
        ]
    })));
    settle(&mut d, &t);
    d.app.open_window(Win::Instrument("acid".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let before = score(&d)["instruments"]["acid"].clone();
    let t = token(&d);
    click(&mut d, "preset-browse-acid");
    d.frame(vec![]);
    super::pages::motion::Film("preset-browser", 0).snap(&mut d, "");
    d.frame(vec![Input::Text("Muted".into())]);
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-item-factory:hush"));
    assert!(!d.app.pages.probes.contains_key("preset-item-factory:bite"));
    click(&mut d, "preset-item-factory:hush");
    settle(&mut d, &t);
    let instrument = |d: &Desktop| score(d)["instruments"]["acid"].clone();
    assert_eq!(instrument(&d)["params"]["filter/cutoff"], 180.);
    let t = token(&d);
    drag(&mut d, "pact-acid-param-tone/drive", vec2(0., -24.));
    settle(&mut d, &t);
    let tweaked = instrument(&d);
    assert_eq!(tweaked["preset"]["modified"], true);
    assert!(texts(&mut d).iter().any(|s| s.contains("Hush *")));
    let t = token(&d);
    click(&mut d, "preset-save-acid");
    d.frame(vec![]);
    d.frame(vec![Input::Text("Velvet".into())]);
    click(&mut d, "preset-save-bank");
    d.frame(vec![Input::Text("Sketches".into())]);
    click(&mut d, "preset-save-tags");
    d.frame(vec![Input::Text("Warm, Slow".into())]);
    super::pages::motion::Film("preset-save", 0).snap(&mut d, "");
    click(&mut d, "preset-save-confirm");
    d.saved();
    assert_eq!(token(&d), t);
    click(&mut d, "preset-reset-acid");
    settle(&mut d, &t);
    assert_eq!(instrument(&d)["params"], before["params"]);
    let t = token(&d);
    click(&mut d, "preset-prev-acid");
    settle(&mut d, &t);
    let saved = instrument(&d);
    assert_eq!(saved["params"], tweaked["params"]);
    assert_eq!(saved["preset"]["name"], "Velvet");
    assert_eq!(saved["preset"]["source"], "user");
    assert_eq!(saved["preset"]["modified"], false);
    assert_eq!(saved["bundle_pin"], before["bundle_pin"]);
    click(&mut d, "preset-browse-acid");
    d.frame(vec![]);
    click(&mut d, "preset-source-user");
    d.app.pages.probes.clear();
    let shown = texts(&mut d);
    assert!(shown
        .iter()
        .any(|s| s.contains("Sketches") && s.contains("Warm, Slow")));
    assert!(!d.app.pages.probes.contains_key("preset-item-factory:hush"));
    d.key(Key::Escape, Modifiers::NONE);
    refresh_probes(&mut d);
    assert!(!d.app.pages.probes.contains_key("preset-close-acid"));
    assert!(d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("acid".into())));
}

#[test]
fn preset_file_picker_handles_cancellation_and_rejects_incompatible_sounds_before_editing() {
    let mut d = super::untitled::launch();
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_source":SYNTH_SRC}));
    settle(&mut d, &t);
    d.app.open_window(Win::Instrument("acid".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let t = token(&d);
    let path = d.dir.path().join("Haze.pactpreset");
    click(&mut d, "preset-save-acid");
    d.frame(vec![]);
    d.frame(vec![Input::Text("Haze".into())]);
    click(&mut d, "preset-save-export");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-close-acid"));
    d.app.probes.save_path = Some(path.clone());
    click(&mut d, "preset-save-export");
    d.saved();
    assert!(path.is_file());
    assert_eq!(token(&d), t);
    click(&mut d, "preset-browse-acid");
    d.frame(vec![]);
    click(&mut d, "preset-open-file");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-close-acid"));
    d.app.probes.open_path = Some(path.clone());
    click(&mut d, "preset-open-file");
    settle(&mut d, &t);
    assert_eq!(score(&d)["instruments"]["acid"]["preset"]["name"], "Haze");
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_effect","track":"acid","slot":1,"pact_source":FX_SRC}));
    settle(&mut d, &t);
    d.app.open_window(Win::Effect("gain-drive".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let t = token(&d);
    click(&mut d, "preset-browse-gain-drive");
    d.frame(vec![]);
    d.app.probes.open_path = Some(path);
    click(&mut d, "preset-open-file");
    let labels = texts(&mut d);
    assert!(
        labels.iter().any(|s| s.contains("different plugin")),
        "{labels:?}"
    );
    assert!(matches!(d.app.dialog, Dialog::None));
    click(&mut d, "preset-close-gain-drive");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-browse-gain-drive"));
    assert_eq!(token(&d), t);
    assert!(d.app.unconfirmed.is_empty() && !d.app.pending());
}

#[test]
fn rejected_preset_exports_are_reported_only_in_the_requesting_editor() {
    let mut d = pact_song(SYNTH_SRC, "acid", 32);
    d.app.open_window(Win::Instrument("acid".into()));
    d.frame(vec![]);
    let before = token(&d);
    let file = d.dir.path().join("occupied");
    std::fs::write(&file, b"keep").unwrap();
    d.app.probes.save_path = Some(file.join("Draft.pactpreset"));
    click(&mut d, "preset-save-acid");
    d.frame(vec![Input::Text("Draft".into())]);
    click(&mut d, "preset-save-export");
    d.saved();
    assert!(texts(&mut d).iter().any(|s| s == "Preset unavailable"));
    assert!(matches!(d.app.dialog, Dialog::None));
    assert_eq!(std::fs::read(file).unwrap(), b"keep");
    assert_eq!(token(&d), before);
    click(&mut d, "preset-close-acid");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-save-acid"));
}

#[test]
fn preset_steps_change_an_effect_during_playback_and_undo_restores_it() {
    let mut d = pact_song(SYNTH_SRC, "acid", 32);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_effect","track":"acid","slot":1,"pact_source":FX_SRC,
        "pact_presets":[{"id":"soft","name":"Soft","params":{"drive/boost":-12.}}]
    })));
    settle(&mut d, &t);
    let effect = "gain-drive";
    let before = score(&d)["effects"][effect].clone();
    d.app.open_window(Win::Effect(effect.into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    d.caught_up();
    d.space();
    d.wait(|s| s.playing());
    let loud = rms(&d.pull(9600));
    let t = token(&d);
    click(&mut d, "preset-next-gain-drive");
    settle(&mut d, &t);
    d.caught_up();
    assert!(d.app.playing());
    assert_eq!(score(&d)["effects"][effect]["preset"]["id"], "factory:soft");
    d.pull(4800);
    assert!(rms(&d.pull(9600)) < loud * 0.5);
    d.space();
    super::mixer::undo(&mut d);
    assert_eq!(score(&d)["effects"][effect], before);
}

#[test]
fn automation_uses_the_pact_parameter_curve_and_allows_float_ramps() {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), "acid.pact", SYNTH_SRC, None);
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}));
    settle(&mut d, &t);
    d.app
        .open_automation("acid".into(), "instrument/filter/cutoff".into());
    d.frame(vec![]);
    let t = token(&d);
    click(&mut d, "automation-grid-acid-instrument/filter/cutoff");
    settle(&mut d, &t);
    let lane = &score(&d)["playlist"]["automation"]["acid"]["instrument/filter/cutoff"];
    assert_eq!(lane["mode"], "linear");
    let value = lane["points"][0][1].as_f64().unwrap();
    assert!((value - (40_f64 * 18000.).sqrt()).abs() < 0.01);
    let t = token(&d);
    click(&mut d, "automation-more-acid-instrument/filter/cutoff");
    click(&mut d, "automation-mode-acid-instrument/filter/cutoff");
    settle(&mut d, &t);
    assert_eq!(
        score(&d)["playlist"]["automation"]["acid"]["instrument/filter/cutoff"]["mode"],
        "step"
    );
}

#[test]
fn automation_distinguishes_two_instances_of_the_same_effect_by_slot() {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);
    for slot in [2, 5] {
        let old = token(&d);
        assert!(d.app.edit(json!({
            "op":"add_effect","track":"master","slot":slot,"pact_file":file
        })));
        settle(&mut d, &old);
    }
    let before = token(&d);
    for id in ["gain-drive", "gain-drive-2"] {
        let window = Win::Effect(id.into());
        d.app.open_window(window.clone());
        for _ in 0..5 {
            d.frame(vec![]);
        }
        super::mixer::right_click(&mut d, &format!("pact-{id}-param-drive/boost"));
        click(&mut d, "automate");
        d.app.close_window(window);
        d.frame(vec![]);
    }
    super::mixer::envelopes(
        &mut d,
        &[
            "backing-effect/gain-drive/drive/boost",
            "backing-effect/gain-drive-2/drive/boost",
        ],
    );
    let labels = texts(&mut d);
    for device in ["FX 2 · Gain Drive", "FX 5 · Gain Drive"] {
        assert!(labels.iter().any(|name| name == device), "{device}");
    }
    assert_eq!(token(&d), before);
}

#[test]
fn automation_search_in_a_plugin_finds_controls_missing_from_its_faceplate() {
    let mut d = super::untitled::launch();
    let view = json!({"width":340,"body":{"type":"knob","param":"tone/drive","radius":24}});
    let file = write_pact(d.dir.path(), "acid.pact", SYNTH_SRC, Some(view));
    let old = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file})));
    settle(&mut d, &old);
    click(&mut d, "automation");
    let window = Win::Instrument("acid".into());
    d.app.open_window(window.clone());
    for _ in 0..5 {
        d.frame(vec![]);
    }
    drag(&mut d, "pact-acid-param-tone/drive", vec2(0., -32.));
    super::pages::saved(&mut d);
    super::mixer::envelopes(&mut d, &[]);
    assert!(!d
        .app
        .pages
        .probes
        .contains_key("pact-acid-param-filter/cutoff"));
    let before = token(&d);
    click(&mut d, "preset-browse-acid");
    let menu = d.app.editor.windows.rect(&window).unwrap().left_top() + vec2(17., 12.);
    d.motion(menu);
    d.button(menu, true);
    d.button(menu, false);
    click(&mut d, "instrument-menu-automate-acid");
    d.frame(vec![Input::PointerGone]);
    super::pages::motion::Film("plugin-automation-search", 0).snap(&mut d, "");
    d.frame(vec![Input::Text("filter cut".into())]);
    let items = texts(&mut d);
    assert!(items.iter().any(|s| s == "Filter · Cutoff"), "{items:?}");
    assert!(!items.iter().any(|s| s == "Tone · Drive"));
    d.key(Key::Enter, Modifiers::NONE);
    super::mixer::only_envelope(&mut d, "acid-instrument/filter/cutoff");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-close-acid"));
    assert_eq!(token(&d), before);
}

#[test]
fn automation_records_a_plugin_drag_as_one_undoable_edit_and_escape_cancels() {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), "acid.pact", SYNTH_SRC, None);
    for command in [
        json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}),
        json!({"op":"add_clip","track":"acid","tick":0}),
        json!({"op":"notes","clip":"acid.1","set":{"one":{"tick":0,"duration":1920,"pitch":45,"velocity":114}}}),
    ] {
        let t = token(&d);
        assert!(d.app.edit(command));
        settle(&mut d, &t);
    }
    let original = score(&d)["instruments"]["acid"]["params"].clone();
    let before = token(&d);
    click(&mut d, "automation");
    click(&mut d, "automation-write");
    assert!(d.app.automation_armed());
    click(&mut d, "track-instrument-acid");
    for _ in 0..5 {
        d.frame(vec![]);
    }
    let control = "pact-acid-param-tone/drive";
    click(&mut d, control);
    super::mixer::envelopes(&mut d, &[]);
    super::mixer::right_click(&mut d, "pact-acid-param-filter/cutoff");
    click(&mut d, "automate");
    super::mixer::only_envelope(&mut d, "acid-instrument/filter/cutoff");
    super::mixer::right_click(&mut d, control);
    click(&mut d, "automate");
    super::mixer::envelopes(
        &mut d,
        &[
            "acid-instrument/filter/cutoff",
            "acid-instrument/tone/drive",
        ],
    );
    assert!(d.app.automation_armed());
    assert_eq!(token(&d), before);
    d.space();
    d.wait(|app| app.playing());
    for cancel in [true, false] {
        let start = at(&d, control);
        d.motion(start);
        d.button(start, true);
        d.motion(start - vec2(0., 12.));
        assert!(d.app.gesture.is_some());
        d.pull(1200);
        d.wait(|s| s.position >= if cancel { 1200 } else { 2400 });
        d.motion(start - vec2(0., 42.));
        if cancel {
            d.key(Key::Escape, Modifiers::NONE);
        }
        d.button(start - vec2(0., 42.), false);
        if cancel {
            super::pages::saved(&mut d);
            assert_eq!(token(&d), before);
        }
    }
    settle(&mut d, &before);
    assert_eq!(score(&d)["instruments"]["acid"]["params"], original);
    let lane = &score(&d)["playlist"]["automation"]["acid"]["instrument/tone/drive"];
    assert_eq!(lane["mode"], "linear");
    let points = lane["points"].as_array().unwrap();
    assert!(points.len() >= 2);
    assert!(points.last().unwrap()[1].as_f64().unwrap() > 3.);
    let t = token(&d);
    super::mixer::right_click(&mut d, control);
    click(&mut d, "edit-automation");
    assert_eq!(token(&d), t);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(score(&d)["playlist"]["automation"]["acid"].is_null());
}

#[test]
fn automation_records_both_axes_of_a_pad_as_one_edit() {
    let mut d = super::pages::open();
    let ui = json!({"width":340,"body":{"type":"xy_pad","x_param":"filter/cutoff","y_param":"tone/drive","size":144.0}});
    let file = write_pact(d.dir.path(), "pad.pact", SYNTH_SRC, Some(ui));
    let old = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file})));
    settle(&mut d, &old);
    let original = score(&d)["instruments"]["acid"]["params"].clone();
    let before = token(&d);
    click(&mut d, "automation");
    click(&mut d, "automation-write");
    d.app.open_window(Win::Instrument("acid".into()));
    for _ in 0..5 {
        d.frame(vec![]);
    }
    let control = "pact-acid-xy-filter/cutoff-tone/drive";
    super::mixer::right_click(&mut d, control);
    click(&mut d, "automate-acid-instrument/filter/cutoff");
    super::mixer::right_click(&mut d, control);
    click(&mut d, "automate-acid-instrument/tone/drive");
    super::mixer::envelopes(
        &mut d,
        &[
            "acid-instrument/filter/cutoff",
            "acid-instrument/tone/drive",
        ],
    );
    assert_eq!(token(&d), before);
    d.space();
    d.wait(|s| s.playing());
    let pad = at(&d, control);
    d.motion(pad);
    d.button(pad, true);
    d.motion(pad + vec2(12., 10.));
    assert!(d.app.gesture.is_some());
    d.pull(1200);
    d.wait(|s| s.position >= 1200);
    let end = pad + vec2(36., -36.);
    d.motion(end);
    d.button(end, false);
    settle(&mut d, &before);
    let lanes = &score(&d)["playlist"]["automation"]["acid"];
    for parameter in ["instrument/filter/cutoff", "instrument/tone/drive"] {
        let points = lanes[parameter]["points"].as_array().unwrap();
        assert!(points.len() >= 2);
        assert!(points.last().unwrap()[1].as_f64().unwrap() > points[0][1].as_f64().unwrap());
    }
    assert_eq!(score(&d)["instruments"]["acid"]["params"], original);
    let t = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(score(&d)["playlist"]["automation"]["acid"].is_null());
}

#[test]
fn pact_synth_and_effect_windows_render_oac_views_jit_surfaces_stock_ui_and_audio() {
    let mut d = super::untitled::launch();
    let synth_ui = json!({
        "width": 520,
        "header": {"title": "ACID SUB", "subtitle": "SUB-BASS SYNTH", "badge": "4-VOICE", "meter": "peak"},
        "body": {
            "type": "column",
            "gap": 10,
            "children": [
                {"type": "display", "kind": "waveshaper", "title": "SATURATION", "params": ["tone/drive"], "height": 72},
                {"type": "row", "gap": 12, "children": [
                    {"type": "section", "title": "FILTER", "children": [
                        {"type": "knob", "param": "filter/cutoff", "radius": 24, "style": "hardware", "ticks": true}
                    ]},
                    {"type": "section", "title": "TONE", "children": [
                        {"type": "row", "gap": 10, "children": [
                            {"type": "knob", "param": "tone/drive", "radius": 24, "style": "neon_ring"},
                            {"type": "button", "tool": "brighten", "label": "Brighten"}
                        ]}
                    ]}
                ]}
            ]
        }
    });
    let synth_pact = write_pact(d.dir.path(), "acid-sub.pact", SYNTH_SRC, Some(synth_ui));
    let fx_pact = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);

    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    let mixer_pt = at(&d, "mixer-empty");
    let t = token(&d);
    d.files(Some(mixer_pt), &[synth_pact], true);
    settle(&mut d, &t);
    assert_eq!(score(&d)["instruments"]["acid-sub"]["op"], "pact");
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_clip","track":"acid-sub","tick":0}));
    settle(&mut d, &t);
    let t = token(&d);
    d.app.edit(json!({
        "op": "notes", "clip":"acid-sub.1",
        "set": {
            "n1": {"tick": 0, "duration": 960, "pitch": 45, "velocity": 110}
        }
    }));
    settle(&mut d, &t);

    let before_audio = d.render(16_000);
    assert!(
        rms(&before_audio) > 0.01,
        "expected audible PACT synth output"
    );

    d.app.open_window(Win::Instrument("acid-sub".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let shown = texts(&mut d);
    for expected in [
        "ACID SUB",
        "SUB-BASS SYNTH",
        "SATURATION",
        "FILTER",
        "TONE",
        "Brighten",
    ] {
        assert!(
            shown.iter().any(|s| s == expected),
            "missing {expected:?} in {shown:?}"
        );
    }
    assert!(
        !shown.iter().any(|s| s == "Stock UI"
            || s == "All controls"
            || s == "TRACK"
            || s == "Cut itself"
            || s == "Save to Library…"),
        "flush monolithic faceplate should hide wrapper controls until gear is toggled: {shown:?}"
    );

    click(&mut d, "instrument-gear-acid-sub");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let expanded = texts(&mut d);
    for removed in ["PAN", "VOL", "TRACK"] {
        assert!(
            !expanded.iter().any(|s| s == removed),
            "{removed} in {expanded:?}"
        );
    }
    for expected in ["Cut itself", "Swing", "Save to Library…"] {
        assert!(
            expanded.iter().any(|s| s == expected),
            "gear ON should reveal {expected:?} in {expanded:?}"
        );
    }
    click(&mut d, "instrument-gear-acid-sub");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let collapsed = texts(&mut d);
    assert!(
        !collapsed
            .iter()
            .any(|s| s == "Cut itself" || s == "Save to Library…"),
        "gear OFF should collapse wrapper controls back to flush mode: {collapsed:?}"
    );

    let old_cutoff = score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    drag(&mut d, "pact-acid-sub-param-filter/cutoff", vec2(0., -50.));
    settle(&mut d, &t);
    let new_cutoff = score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    assert!(
        new_cutoff > old_cutoff * 1.3,
        "expected cutoff knob drag to raise frequency: {old_cutoff} -> {new_cutoff}"
    );
    let after_knob_audio = d.render(16_000);
    assert_ne!(before_audio, after_knob_audio);

    let old_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    click(&mut d, "pact-acid-sub-tool-brighten");
    settle(&mut d, &t);
    let new_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    assert!(
        (new_drive - (old_drive + 6.0)).abs() < 1e-3,
        "expected brighten tool to add 6 dB drive: {old_drive} -> {new_drive}"
    );

    d.app.select_track("backing");
    d.app.close_window(Win::Instrument("acid-sub".into()));
    d.frame(vec![]);
    assert!(!d
        .app
        .editor
        .windows
        .is_visible(&Win::Instrument("acid-sub".into())));
    let t = token(&d);
    d.app.edit(json!({
        "op": "plugin_view",
        "track": "acid-sub",
        "view": {
            "id": "agent-punch",
            "title": "Bass Punch",
            "root": {
                "node": "layout",
                "kind": "row",
                "children": [
                    {"node": "control", "kind": "knob", "param": "tone/drive"}
                ]
            }
        }
    }));
    settle(&mut d, &t);
    for _ in 0..4 {
        d.frame(vec![]);
    }
    assert!(
        d.app
            .editor
            .windows
            .is_visible(&Win::Instrument("acid-sub".into())),
        "pushing plugin_view should automatically open the Instrument window"
    );
    assert_eq!(
        d.app.editor.windows.focused(),
        Some(&Win::Instrument("acid-sub".into())),
        "pushing plugin_view should bring the Instrument window to the foreground"
    );
    assert_eq!(d.app.editor.track, "acid-sub");
    d.app.pages.probes.clear();
    let jit_texts = texts(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-browse-acid-sub"));
    assert!(
        jit_texts.iter().any(|s| s == "Bass Punch")
            && jit_texts.iter().any(|s| s == "AGENT VIEW")
            && jit_texts.iter().any(|s| s == "Plugin UI")
            && !jit_texts.iter().any(|s| s == "All controls" || s == "Save to Library…"),
        "expected polished Agent View bar with title, AGENT VIEW badge, and Plugin UI dismiss button in {jit_texts:?}"
    );

    let before_oac_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    drag(&mut d, "pact-acid-sub-param-tone/drive", vec2(0., -40.));
    settle(&mut d, &t);
    let after_oac_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    assert!(
        after_oac_drive > before_oac_drive + 1.0,
        "expected Agent OAC knob drag to raise drive: {before_oac_drive} -> {after_oac_drive}"
    );

    let t = token(&d);
    click(&mut d, "pact-view-acid-sub-back");
    settle(&mut d, &t);
    assert!(score(&d)["instruments"]["acid-sub"].get("view").is_none());

    let before = score(&d).clone();
    let file = d.dir.path().join("Kick.wav");
    fixture::write_sound(&file, "Kick").unwrap();
    let target = d
        .app
        .editor
        .windows
        .rect(&Win::Instrument("acid-sub".into()))
        .unwrap()
        .center();
    let t = token(&d);
    d.files(Some(target), &[file], true);
    settle(&mut d, &t);
    assert!(score(&d)["playlist"]["samplers"]["acid-sub"].is_object());
    assert_eq!(
        score(&d)["playlist"]["placements"],
        before["playlist"]["placements"]
    );
    super::mixer::undo(&mut d);
    assert_eq!(score(&d), &before);

    d.app.close_window(Win::Instrument("acid-sub".into()));
    d.frame(vec![]);

    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "mixer-backing");
    let mixer_pt = at(&d, "mixer-slot-1");
    let t = token(&d);
    d.files(Some(mixer_pt), &[fx_pact], true);
    settle(&mut d, &t);
    assert_eq!(score(&d)["effects"]["gain-drive"]["op"], "pact");

    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "mixer-slot-1");
    for _ in 0..4 {
        d.frame(vec![]);
    }
    assert!(
        d.app
            .editor
            .windows
            .is_visible(&Win::Effect("gain-drive".into())),
        "clicking filled FX slot should open floating Win::Effect window"
    );
    let fx_texts = texts(&mut d);
    assert!(
        fx_texts.iter().any(|s| s == "Drive") && fx_texts.iter().any(|s| s == "Boost"),
        "expected headless Gain Drive Stock UI controls in floating FX window: {fx_texts:?}"
    );
    assert!(
        !fx_texts
            .iter()
            .any(|s| s == "Stock UI" || s == "Save to Library…"),
        "headless flush PACT effect should not display redundant Stock UI or wrapper clutter: {fx_texts:?}"
    );
    click(&mut d, "effect-gear-gain-drive");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let fx_expanded = texts(&mut d);
    for expected in ["ON", "MIX", "SLOT", "Save to Library…"] {
        assert!(
            fx_expanded.iter().any(|s| s == expected),
            "effect gear ON should reveal {expected:?} in {fx_expanded:?}"
        );
    }
    click(&mut d, "effect-gear-gain-drive");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let old_boost = score(&d)["effects"]["gain-drive"]["params"]["drive/boost"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    drag(&mut d, "pact-gain-drive-param-drive/boost", vec2(0., -45.));
    settle(&mut d, &t);
    let new_boost = score(&d)["effects"]["gain-drive"]["params"]["drive/boost"]
        .as_f64()
        .unwrap();
    assert!(
        new_boost > old_boost + 1.0,
        "expected Stock UI boost knob drag in Win::Effect to raise gain: {old_boost} -> {new_boost}"
    );

    d.app.close_window(Win::Effect("gain-drive".into()));
    d.frame(vec![]);
    assert!(!d
        .app
        .editor
        .windows
        .is_visible(&Win::Effect("gain-drive".into())));
    let t = token(&d);
    d.app.edit(json!({
        "op": "plugin_view",
        "effect": "gain-drive",
        "view": {
            "id": "fx-boost",
            "title": "Boost Trim",
            "root": {
                "node": "layout",
                "kind": "row",
                "children": [
                    {"node": "control", "kind": "knob", "param": "drive/boost"}
                ]
            }
        }
    }));
    settle(&mut d, &t);
    for _ in 0..4 {
        d.frame(vec![]);
    }
    assert!(
        d.app
            .editor
            .windows
            .is_visible(&Win::Effect("gain-drive".into())),
        "pushing plugin_view on an effect should automatically open Win::Effect"
    );
    assert_eq!(
        d.app.editor.windows.focused(),
        Some(&Win::Effect("gain-drive".into())),
        "pushing plugin_view on an effect should foreground Win::Effect"
    );
    let view = texts(&mut d);
    for expected in ["Boost Trim", "AGENT VIEW", "Back"] {
        assert!(view.iter().any(|s| s == expected), "{expected} in {view:?}");
    }
    super::mixer::hear(&mut d);
    d.app.close_window(Win::Effect("gain-drive".into()));
    for _ in 0..8 {
        super::mixer::undo(&mut d);
    }
    compare(&d.render(16_000), &before_audio);
    for _ in 0..3 {
        super::mixer::undo(&mut d);
    }
    assert!(score(&d)["tracks"].get("acid-sub").is_none());
}

#[test]
fn mixer_and_effect_mix_cancel_at_unwritten_unity() {
    let mut d = super::pages::open();
    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    d.frame(vec![]);
    let path = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);
    let t = token(&d);
    d.files(Some(at(&d, "mixer-keys")), &[path], true);
    settle(&mut d, &t);
    let t = token(&d);
    fixtures::edit(&d.workspace(), json!([{"path":["playlist","fx"]}])).unwrap();
    settle(&mut d, &t);
    click(&mut d, "mixer-keys");
    let original = token(&d);
    let history = d.app.pages.history(true);
    let audio = d.render(16_000);
    assert!(score(&d)["playlist"]["fx"].get("gain-drive").is_none());
    for probe in ["mixer-slot-mix-2", "effect-mix-gain-drive"] {
        if probe == "effect-mix-gain-drive" {
            click(&mut d, "mixer-slot-2");
            click(&mut d, "effect-gear-gain-drive");
        }
        let a = at(&d, probe);
        d.motion(a);
        d.button(a, true);
        d.motion(a + vec2(0., 40.));
        assert!(d.app.gesture.is_some(), "{probe}");
        d.motion(a);
        d.button(a, false);
        super::pages::saved(&mut d);
        assert!(d.app.gesture.is_none(), "{probe}");
        assert_eq!(token(&d), original, "{probe}");
        assert_eq!(d.app.pages.history(true), history, "{probe}");
        assert!(score(&d)["playlist"]["fx"].get("gain-drive").is_none());
        compare(&d.render(16_000), &audio);
    }
}

#[test]
fn dropping_pact_effects_on_a_strip_fills_its_first_free_slot() {
    let mut d = super::pages::open();
    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    d.frame(vec![]);
    let original = score(&d).clone();
    let dry = super::mixer::hear(&mut d);
    let path = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);
    let target = at(&d, "mixer-keys");
    let t = token(&d);
    d.files(Some(target), &[path], true);
    settle(&mut d, &t);
    assert_eq!(
        score(&d)["tracks"]["keys"]["effects"],
        json!(["colour", "gain-drive"])
    );
    let wet = super::mixer::hear(&mut d);
    assert!(wet != dry);
    click(&mut d, "mixer-keys");
    click(&mut d, "mixer-slot-2");
    d.app.select_track("backing");
    d.frame(vec![]);
    assert!(texts(&mut d).iter().any(|s| s == "gain-drive (Keys)"));
    click(&mut d, "effect-gear-gain-drive");
    assert!(texts(&mut d).iter().any(|s| s == "S2"));
    let t = token(&d);
    click(&mut d, "effect-light-gain-drive");
    settle(&mut d, &t);
    assert_eq!(score(&d)["playlist"]["bypassed"]["gain-drive"][0], "keys");
    compare(&super::mixer::hear(&mut d), &dry);
    super::mixer::undo(&mut d);
    let t = token(&d);
    drag(&mut d, "effect-mix-gain-drive", vec2(0., 65.));
    settle(&mut d, &t);
    let mix = score(&d)["playlist"]["fx"]["gain-drive"]["mix"]
        .as_f64()
        .unwrap();
    assert!((0.0..1.).contains(&mix));
    assert_ne!(super::mixer::hear(&mut d), wet);
    super::mixer::undo(&mut d);
    compare(&super::mixer::hear(&mut d), &wet);
    super::mixer::undo(&mut d);
    assert_eq!(score(&d), &original);
    compare(&super::mixer::hear(&mut d), &dry);
}

#[test]
fn browser_discovers_and_loads_pact_plugins_from_places_folder() {
    let mut d = super::untitled::launch();
    let library = d.dir.path().join("PactLibrary");
    std::fs::create_dir_all(&library).unwrap();
    let _ = write_pact(&library, "acid-sub.pact", SYNTH_SRC, None);
    let _ = write_pact(&library, "gain-drive.pact", FX_SRC, None);

    d.app.editor.browser.folders.push(library);
    d.app.editor.browser.label = crate::editor::Label::Instruments;
    let start = Instant::now();
    loop {
        d.frame(vec![]);
        if d.app
            .pages
            .probes
            .contains_key("browser-item-acid-sub.pact")
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "expected acid-sub.pact in Browser Instruments category"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let t = token(&d);
    let pos = at(&d, "browser-item-acid-sub.pact");
    d.motion(pos);
    d.button(pos, true);
    d.button(pos, false);
    d.frame(vec![]);
    d.button(pos, true);
    d.button(pos, false);
    settle(&mut d, &t);
    assert_eq!(score(&d)["instruments"]["acid-sub"]["op"], "pact");

    d.app.editor.browser.label = crate::editor::Label::Effects;
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let t = token(&d);
    let pos = at(&d, "browser-item-gain-drive.pact");
    d.motion(pos);
    d.button(pos, true);
    d.button(pos, false);
    d.frame(vec![]);
    d.button(pos, true);
    d.button(pos, false);
    settle(&mut d, &t);
    assert_eq!(score(&d)["effects"]["gain-drive"]["op"], "pact");
    super::mixer::undo(&mut d);
    super::mixer::undo(&mut d);
    assert!(score(&d)["tracks"].get("acid-sub").is_none());
}

#[test]
fn wrong_category_pact_drops_on_mixer_are_refused_without_unconfirmed_edits() {
    let mut d = super::pages::open();
    d.app.editor.browser.collapsed = true;
    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let instrument = write_pact(d.dir.path(), "acid-sub.pact", SYNTH_SRC, None);
    let effect = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);
    let original_score = score(&d).clone();
    let original_token = token(&d);

    let assert_drop_refused = |d: &mut Desktop, plugin: &PathBuf, target: &str| {
        let position = at(d, target);
        d.files(Some(position), std::slice::from_ref(plugin), true);
        super::pages::saved(d);
        assert_eq!(token(d), original_token, "{target}");
        assert_eq!(score(d), &original_score, "{target}");
        assert!(
            d.app.unconfirmed.is_empty(),
            "{target} left unconfirmed edits {:?}",
            d.app.unconfirmed
        );
        assert!(
            d.app.pages.failed.is_empty(),
            "{target} failed with {}",
            d.app.pages.failed
        );
        assert!(matches!(d.app.dialog, Dialog::None), "{target}");
    };

    assert_drop_refused(&mut d, &effect, "mixer-empty");
    assert_drop_refused(&mut d, &instrument, "mixer-keys");
    click(&mut d, "mixer-keys");
    assert_drop_refused(&mut d, &instrument, "mixer-slot-2");
}

#[test]
fn save_to_library_dialog_auto_populates_browser_preserves_baked_state_and_deletes_cleanly() {
    let mut d = super::untitled::launch();
    let synth_pact = write_pact(d.dir.path(), "acid-sub.pact", SYNTH_SRC, None);
    let fx_pact = write_pact(d.dir.path(), "gain-drive.pact", FX_SRC, None);

    assert!(d.app.editor.browser.folders.is_empty());

    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    let mixer_pt = at(&d, "mixer-empty");
    let t = token(&d);
    d.files(Some(mixer_pt), &[synth_pact], true);
    settle(&mut d, &t);
    d.app.open_window(Win::Instrument("acid-sub".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let orig_cutoff = score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    drag(&mut d, "pact-acid-sub-param-filter/cutoff", vec2(0., -60.));
    settle(&mut d, &t);
    let tweaked_cutoff = score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    assert!(tweaked_cutoff > orig_cutoff * 1.5);

    click(&mut d, "instrument-gear-acid-sub");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "pact-save-acid-sub");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    assert_eq!(
        d.app.editor.save_plugin_prompt.as_ref().unwrap().target,
        crate::editor::SavePluginTarget::Track("acid-sub".into())
    );
    d.app.editor.save_plugin_prompt.as_mut().unwrap().name = "Acid Sub Custom".into();
    d.frame(vec![]);
    click(&mut d, "save-plugin-confirm");
    d.wait(|a| !a.bridge.unsettled());
    for _ in 0..3 {
        d.frame(vec![]);
    }

    let expected_inst = d.dir.path().join("Plugins").join("acid-sub-custom.pact");
    assert!(
        expected_inst.is_file(),
        "expected saved instrument at {}",
        expected_inst.display()
    );
    assert!(
        d.app
            .pages
            .probes
            .contains_key("browser-item-acid-sub-custom.pact"),
        "saved plugin should appear immediately in Browser Instruments without any Places folder"
    );

    d.app.close_window(Win::Instrument("acid-sub".into()));
    d.frame(vec![]);
    let t = token(&d);
    let pos = at(&d, "browser-item-acid-sub-custom.pact");
    d.motion(pos);
    d.button(pos, true);
    d.button(pos, false);
    d.frame(vec![]);
    d.button(pos, true);
    d.button(pos, false);
    settle(&mut d, &t);
    assert_eq!(score(&d)["instruments"]["acid-sub-custom"]["op"], "pact");
    let loaded_cutoff = score(&d)["instruments"]["acid-sub-custom"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    assert!(
        (loaded_cutoff - tweaked_cutoff).abs() < 1e-3,
        "loaded Library instrument should inherit baked cutoff {tweaked_cutoff}, got {loaded_cutoff}"
    );

    d.app.show_pane(crate::editor::Pane::Mixer);
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "mixer-backing");
    let mixer_pt = at(&d, "mixer-slot-1");
    let t = token(&d);
    d.files(Some(mixer_pt), &[fx_pact], true);
    settle(&mut d, &t);
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "mixer-slot-menu-1");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "mixer-item-save-library");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    assert!(d.app.editor.save_plugin_prompt.is_some());
    click(&mut d, "save-plugin-confirm");
    d.wait(|a| !a.bridge.unsettled());
    d.app.browse(crate::editor::Label::Effects);
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let expected_fx = d.dir.path().join("Plugins").join("gain-drive.pact");
    assert!(expected_fx.is_file());
    assert!(
        d.app
            .pages
            .probes
            .contains_key("browser-item-gain-drive.pact"),
        "saved PACT effect should appear immediately in Browser Audio effects"
    );

    let fx_pos = at(&d, "browser-item-gain-drive.pact");
    d.motion(fx_pos);
    d.frame(vec![Input::PointerButton {
        pos: fx_pos,
        button: PointerButton::Secondary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    d.frame(vec![Input::PointerButton {
        pos: fx_pos,
        button: PointerButton::Secondary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "browser-delete-library");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    d.app.pages.probes.clear();
    d.frame(vec![]);
    assert!(
        !expected_fx.exists(),
        "Delete from Library should delete the .pact file from home/Plugins"
    );
    assert!(
        !d.app
            .pages
            .probes
            .contains_key("browser-item-gain-drive.pact"),
        "deleted Library plugin should disappear immediately from Browser"
    );

    d.app.editor.bottom.height = Some(325.);
    for (target, item) in [
        ("mixer-acid-sub", "mixer-track-save-library"),
        ("track-acid-sub", "track-menu-save-library"),
    ] {
        super::mixer::right_click(&mut d, target);
        click(&mut d, item);
        d.frame(vec![]);
        assert_eq!(
            d.app.editor.save_plugin_prompt.as_ref().unwrap().target,
            crate::editor::SavePluginTarget::Track("acid-sub".into())
        );
        if target.starts_with("mixer") {
            d.key(Key::Escape, Modifiers::NONE);
            d.frame(vec![]);
            assert!(d.app.editor.save_plugin_prompt.is_none());
        }
    }
    let exported = d.dir.path().join("Exported").join("shared-acid.pact");
    d.app.probes.save_path = Some(exported.clone());
    click(&mut d, "save-plugin-export");
    d.wait(|a| !a.bridge.unsettled());
    d.frame(vec![]);
    assert!(
        exported.is_file(),
        "Export .pact… should write the standalone bundle to {}",
        exported.display()
    );
}

const DOWNBEAT_SRC: &str = r#"
plugin "Downbeat" { id: "org.pact.rehearsal.downbeat", kind: instrument, voices: 1 }

voice {
    fn render(note: Note) -> (f32, f32) {
        let accent = if beat - bar_start < 0.5 { 0.4 } else { 0.1 };
        let swell = 0.05 * sine(beat_phase(1.0));
        (accent + swell, bar * 0.01 + tempo * 0.0001)
    }
}
"#;

const LANTERN_SRC: &str = r#"
plugin "Lantern" { id: "org.pact.rehearsal.lantern", kind: instrument, voices: 1 }

state {
    let shade: f32 = 0.0;
    let told: f32 = 0.0;
}

fn track_changed() {
    told = told + 1.0;
    shade = has_track_color * (0.1 + track_red * 0.4 + track_green * 0.2 + track_blue * 0.1);
}

voice {
    fn render(note: Note) -> (f32, f32) {
        (0.0, 0.0)
    }
}

fn process(l: f32, r: f32) -> (f32, f32) {
    (l + shade, r + told * 0.01)
}
"#;

fn pact_song(source: &str, id: &str, beats: u64) -> Desktop {
    let mut d = super::untitled::launch();
    for op in [
        json!({"op":"add_track","kind":"instrument","id":id,"pact_source":source}),
        json!({"op":"add_clip","track":id,"tick":0}),
        json!({"op":"notes","clip":format!("{id}.1"),"set":{
            "n1":{"tick":0,"duration":960 * beats,"pitch":60,"velocity":100}
        }}),
    ] {
        let t = token(&d);
        d.app.edit(op);
        settle(&mut d, &t);
    }
    assert_eq!(score(&d)["instruments"][id]["op"], "pact");
    d
}

fn plays_as_rendered(d: &mut Desktop, frames: usize) {
    d.caught_up();
    let reference = d.reference();
    assert!(reference.len() > frames);
    d.space();
    d.wait(|s| s.playing());
    compare(&d.pull(frames), &reference[..frames]);
    d.space();
    assert!(!d.app.playing());
}

#[test]
fn a_pact_instrument_hears_the_meter_project_settings_set() {
    let mut d = pact_song(DOWNBEAT_SRC, "downbeat", 12);
    menu(&mut d, "OPTIONS", "project-settings");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    click(&mut d, "meter-beats");
    let t = token(&d);
    click(&mut d, "meter-beats-3");
    settle(&mut d, &t);
    d.key(Key::Escape, Modifiers::NONE);
    assert_eq!(score(&d)["meter"], json!([3, 4]));
    plays_as_rendered(&mut d, 100_000);
}

#[test]
fn a_pact_instrument_hears_a_tempo_change_as_rendered() {
    let mut d = pact_song(DOWNBEAT_SRC, "downbeat", 12);
    let t = token(&d);
    d.app
        .edit(json!({"op":"arrange","edits":[{"path":["tempo"],"value":[[0, 100], [2, 140]]}]}));
    settle(&mut d, &t);
    plays_as_rendered(&mut d, 100_000);
}

#[test]
fn recolouring_or_renaming_a_playing_track_reaches_its_pact_instrument() {
    let mut d = pact_song(LANTERN_SRC, "lantern", 64);
    d.caught_up();
    d.space();
    d.wait(|s| s.playing());
    let heard = |d: &mut Desktop| *d.pull(4800).last().unwrap();
    let rendered = |d: &Desktop| d.render(4800)[4799];
    let first = heard(&mut d);
    assert!(first[1] > 0.0, "told once when it opened");
    assert_eq!(first[0], rendered(&d)[0]);
    for (step, (name, color)) in [("Lantern", "#b85a5a"), ("Lamp", "#b85a5a")]
        .into_iter()
        .enumerate()
    {
        let t = token(&d);
        d.app
            .edit(json!({"op":"track","track":"lantern","name":name,"color":color}));
        settle(&mut d, &t);
        d.caught_up();
        let now = heard(&mut d);
        assert!(d.app.playing());
        let told = now[1] / first[1];
        assert!(
            (told - (step + 2) as f32).abs() < 1e-3,
            "step {step}: told {told} times"
        );
        assert_eq!(now[0], rendered(&d)[0], "step {step}: the colour");
        assert_ne!(now[0], first[0], "step {step}: the colour");
    }
    d.space();
}
