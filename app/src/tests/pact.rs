use super::pages::{at, click, menu, settle, token};
use super::*;
use crate::windows::Win;

pub(super) const SYNTH: &[u8] = include_bytes!("../../../tests/fixtures/pact/acid-sub.pact");
pub(super) const FX: &[u8] = include_bytes!("../../../tests/fixtures/pact/gain-drive.pact");

fn write_pact(dir: &std::path::Path, file_name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(file_name);
    std::fs::write(&path, bytes).unwrap();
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
    let mut d = pact_song(SYNTH, "acid", 32);
    d.app.inspect_mixer("acid");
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
    let mut d = pact_song(SYNTH, "acid", 32);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_effect","track":"acid","slot":1,"pact_file":write_pact(d.dir.path(), "gain-drive.pact", FX),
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
    assert!(!d.app.pages.probes.contains_key("preset-browse-acid"));
    assert!(!d.app.pages.probes.contains_key("preset-browse-gain-drive"));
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
fn preset_recall_updates_the_open_web_editor_and_preserves_agent_view() {
    let mut d = super::untitled::launch();
    let file = web_synth(&d);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_track","kind":"instrument","id":"acid","pact_file":file,
        "pact_presets":[{"id":"warm","name":"Warm","params":{"filter/cutoff":300.}}]
    })));
    settle(&mut d, &t);
    let (send, receive) = open_synth_editor(&mut d);
    let initial = receive();
    assert_eq!(initial["presentation"], json!({"view":null}));
    let view = json!({"title":"Filter", "controls":[{"param":"filter/cutoff"}]});
    let t = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"plugin_view","track":"acid","view":view})));
    settle(&mut d, &t);
    assert_eq!(receive()["presentation"]["view"], view);
    let t = token(&d);
    click(&mut d, "preset-next-acid");
    settle(&mut d, &t);
    assert_eq!(receive()["params"]["filter/cutoff"], 300.);
    assert_eq!(score(&d)["instruments"]["acid"]["view"], view);
    let window = d
        .app
        .editor
        .windows
        .rect(&Win::Instrument("acid".into()))
        .unwrap();
    assert!(window.contains(at(&d, "pact-view-acid-back")));
    super::mixer::undo(&mut d);
    assert_eq!(receive()["params"]["filter/cutoff"], 500.);
    assert_eq!(score(&d)["instruments"]["acid"]["view"], view);
    drop(send);
}

#[test]
fn a_small_preset_panel_keeps_the_web_editor_accessible() {
    let mut d = super::untitled::launch();
    let file = web_synth(&d);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_track","kind":"instrument","id":"acid","pact_file":file
    })));
    settle(&mut d, &t);
    let win = Win::Instrument("acid".into());
    d.app.open_window(win.clone());
    refresh_probes(&mut d);
    let bounds = d.app.editor.windows.rect(&win).unwrap();
    let corner = bounds.right_bottom() - vec2(3., 3.);
    let end = bounds.left_top() + vec2(236., 116.);
    d.motion(corner);
    d.button(corner, true);
    d.motion(end);
    d.button(end, false);
    refresh_probes(&mut d);
    let small = d.app.editor.windows.rect(&win).unwrap();
    assert!(small.height() < 125., "{small:?}");
    d.motion(small.center_bottom() - vec2(0., 20.));
    d.frame(vec![Input::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., -8.),
        modifiers: Modifiers::NONE,
    }]);
    for _ in 0..10 {
        d.frame(vec![]);
    }
    assert!(small.contains(at(&d, "preset-browse-acid")));
    assert!(small.contains(at(&d, "pact-editor-acid")));
    let pin = score(&d)["instruments"]["acid"]["bundle_pin"]
        .as_str()
        .unwrap()
        .to_owned();
    let (send, receive) = d.app.editor.plugins.test_editor(&pin);
    click(&mut d, "pact-editor-acid");
    send(r#"{"type":"ready"}"#);
    d.frame(vec![]);
    assert_eq!(receive()["presentation"], json!({"view":null}));
}

#[test]
fn preset_browser_filters_factory_sounds_and_recalls_a_user_variation() {
    let mut d = super::untitled::launch();
    let file = web_synth(&d);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_track","kind":"instrument","id":"acid","pact_file":file,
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
    let (send, _receive) = open_synth_editor(&mut d);
    let t = token(&d);
    send(r#"{"type":"begin","key":"tone/drive"}"#);
    send(r#"{"type":"set","key":"tone/drive","value":7.0}"#);
    send(r#"{"type":"end","key":"tone/drive"}"#);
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
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":write_pact(d.dir.path(), "acid.pact", SYNTH)}));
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
        .edit(json!({"op":"add_effect","track":"acid","slot":1,"pact_file":write_pact(d.dir.path(), "gain-drive.pact", FX)}));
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
    let mut d = pact_song(SYNTH, "acid", 32);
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
fn a_rejected_preset_export_is_still_reported_after_the_editor_closes() {
    let mut d = pact_song(SYNTH, "acid", 4);
    let win = Win::Instrument("acid".into());
    d.app.open_window(win.clone());
    d.frame(vec![]);
    let file = d.dir.path().join("occupied");
    std::fs::write(&file, b"keep").unwrap();
    let before = token(&d);
    d.app.send(json!({"op":"save_preset","track":"acid","name":"Draft","path":file.join("Draft.pactpreset")}));
    d.app.close_window(win.clone());
    d.saved();
    assert!(!d.app.editor.windows.is_visible(&win));
    let status = d.app.display_status();
    assert!(status.contains("Save preset failed"), "{status}");
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    assert_eq!(token(&d), before);
}

#[test]
fn preset_steps_change_an_effect_during_playback_and_undo_restores_it() {
    let mut d = pact_song(SYNTH, "acid", 32);
    let t = token(&d);
    assert!(d.app.edit(json!({
        "op":"add_effect","track":"acid","slot":1,"pact_file":write_pact(d.dir.path(), "gain-drive.pact", FX),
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
    let file = write_pact(d.dir.path(), "acid.pact", SYNTH);
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}));
    settle(&mut d, &t);
    d.app
        .open_automation("acid".into(), "instrument/filter/cutoff".into());
    super::mixer::only_envelope(&mut d, "acid/instrument/filter/cutoff");
    let t = token(&d);
    let spot = d.app.playlist_spot(2, 1920.);
    d.motion(spot);
    let center = (at(&d, "automation-plot-top").y + at(&d, "automation-plot-bottom").y) * 0.5;
    d.click(pos2(spot.x, center));
    settle(&mut d, &t);
    let lane = &score(&d)["playlist"]["automation"]["acid"]["instrument/filter/cutoff"];
    assert_eq!(lane["mode"], "linear");
    assert_eq!(lane["clips"][0]["row"], 2);
    let value = lane["clips"][0]["source"]["points"][0][1].as_f64().unwrap();
    assert!((value - (40_f64 * 18000.).sqrt()).abs() < 0.01);
    let t = token(&d);
    super::mixer::right_click(&mut d, "rack-name-acid/instrument/filter/cutoff");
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
    let file = write_pact(d.dir.path(), "gain-drive.pact", FX);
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
        let menu = d.app.editor.windows.rect(&window).unwrap().left_top() + vec2(17., 12.);
        d.motion(menu);
        d.button(menu, true);
        d.button(menu, false);
        click(&mut d, &format!("effect-menu-automate-{id}"));
        d.frame(vec![Input::PointerGone]);
        d.key(Key::Enter, Modifiers::NONE);
        d.app.close_window(window);
        d.frame(vec![]);
    }
    super::mixer::rack_envelopes(
        &mut d,
        &[
            "backing/effect/gain-drive/drive/boost",
            "backing/effect/gain-drive-2/drive/boost",
        ],
    );
    let labels = texts(&mut d);
    for device in ["FX 2 · Gain Drive", "FX 5 · Gain Drive"] {
        assert!(labels.iter().any(|name| name == device), "{device}");
    }
    assert_eq!(token(&d), before);
}

#[test]
fn automation_search_finds_controls_even_without_a_web_editor() {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), "acid.pact", SYNTH);
    let old = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file})));
    settle(&mut d, &old);
    let window = Win::Instrument("acid".into());
    d.app.open_window(window.clone());
    for _ in 0..5 {
        d.frame(vec![]);
    }
    assert!(texts(&mut d)
        .iter()
        .any(|s| s == "This plugin has no editor."));
    super::mixer::rack_envelopes(&mut d, &[]);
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
    super::mixer::only_envelope(&mut d, "acid/instrument/filter/cutoff");
    refresh_probes(&mut d);
    assert!(d.app.pages.probes.contains_key("preset-close-acid"));
    assert_eq!(token(&d), before);
}

fn web_synth(d: &Desktop) -> PathBuf {
    use philoop_engine::pact::spec::{PluginBundle, WebEditor};
    let mut bundle: PluginBundle = serde_json::from_slice(SYNTH).unwrap();
    bundle.editor = Some(
        WebEditor::from_files(
            [
                ("index.html".into(), b"<title>Acid</title>".to_vec()),
                (
                    "agent-view.js".into(),
                    b"window.pact.onAgentView(view => {})".to_vec(),
                ),
            ]
            .into(),
        )
        .unwrap(),
    );
    write_pact(
        d.dir.path(),
        "acid.pact",
        &serde_json::to_vec(&bundle).unwrap(),
    )
}

fn open_synth_editor(d: &mut Desktop) -> (impl Fn(&str), impl Fn() -> Value) {
    d.app.open_window(Win::Instrument("acid".into()));
    for _ in 0..5 {
        d.frame(vec![]);
    }
    let pin = score(d)["instruments"]["acid"]["bundle_pin"]
        .as_str()
        .unwrap()
        .to_owned();
    let (send, receive) = d.app.editor.plugins.test_editor(&pin);
    click(d, "pact-editor-acid");
    send(r#"{"type":"ready"}"#);
    d.frame(vec![]);
    (send, receive)
}

#[test]
fn web_editor_restores_linked_automation_after_a_manual_change() {
    let mut d = super::untitled::launch();
    let file = web_synth(&d);
    for command in [
        json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}),
        json!({"op":"add_automation","id":"1"}),
        json!({"op":"automation_curve","id":"1","lane":{"points":[[0,0.5]]}}),
        json!({"op":"link_automation","id":"1","track":"acid","parameter":"instrument/filter/cutoff"}),
    ] {
        let old = token(&d);
        assert!(d.app.edit(command));
        settle(&mut d, &old);
    }
    let before = token(&d);
    let (send, receive) = open_synth_editor(&mut d);
    let _ = receive();
    send(r#"{"type":"set","key":"filter/cutoff","value":1200.0}"#);
    d.frame(vec![]);
    pages::saved(&mut d);
    assert_eq!(token(&d), before);
    let cutoff = receive()["params"]["filter/cutoff"].as_f64().unwrap();
    assert!((cutoff - (40_f64 * 18000.).sqrt()).abs() < 0.01);
}

#[test]
fn automation_records_a_plugin_drag_as_one_undoable_edit_and_escape_cancels() {
    let mut d = super::untitled::launch();
    let file = web_synth(&d);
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
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(d.app.automation_armed());
    let (send, _receive) = open_synth_editor(&mut d);
    send(r#"{"type":"automate","key":"unknown"}"#);
    super::mixer::rack_envelopes(&mut d, &[]);
    send(r#"{"type":"automate","key":"filter/cutoff"}"#);
    d.frame(vec![]);
    super::mixer::only_envelope(&mut d, "acid/instrument/filter/cutoff");
    send(r#"{"type":"automate","key":"tone/drive"}"#);
    d.frame(vec![]);
    super::mixer::rack_envelopes(
        &mut d,
        &[
            "acid/instrument/filter/cutoff",
            "acid/instrument/tone/drive",
        ],
    );
    assert!(d.app.automation_armed());
    assert_eq!(token(&d), before);
    d.space();
    d.wait(|app| app.playing());
    for cancel in [true, false] {
        send(r#"{"type":"begin","key":"tone/drive"}"#);
        send(r#"{"type":"set","key":"tone/drive","value":3.0}"#);
        d.frame(vec![]);
        assert!(d.app.gesture.is_some());
        d.pull(1200);
        d.wait(|s| s.position >= if cancel { 1200 } else { 2400 });
        send(r#"{"type":"set","key":"tone/drive","value":9.0}"#);
        d.frame(vec![]);
        if cancel {
            d.key(Key::Escape, Modifiers::NONE);
        }
        send(r#"{"type":"end","key":"tone/drive"}"#);
        d.frame(vec![]);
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
    send(r#"{"type":"automate","key":"tone/drive"}"#);
    d.frame(vec![]);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    assert!(!d.app.automation_armed());
    send(r#"{"type":"begin","key":"tone/drive"}"#);
    send(r#"{"type":"set","key":"tone/drive","value":4.0}"#);
    d.frame(vec![]);
    assert!(d.app.gesture.is_some());
    send(r#"{"type":"end","key":"tone/drive"}"#);
    d.frame(vec![]);
    assert!(d.app.gesture.is_none());
    super::pages::saved(&mut d);
    assert_eq!(score(&d)["instruments"]["acid"]["params"], original);
    assert_eq!(token(&d), t);
    d.key(Key::Z, Modifiers::COMMAND);
    settle(&mut d, &t);
    assert!(score(&d)["playlist"]["automation"]["acid"].is_null());
}

#[test]
fn automation_records_both_axes_of_a_pad_as_one_edit() {
    let mut d = super::pages::open();
    let file = web_synth(&d);
    let old = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file})));
    settle(&mut d, &old);
    let original = score(&d)["instruments"]["acid"]["params"].clone();
    let before = token(&d);
    pages::menu(&mut d, "OPTIONS", "record-automation");
    let (send, _receive) = open_synth_editor(&mut d);
    send(r#"{"type":"automate","key":"filter/cutoff"}"#);
    d.frame(vec![]);
    send(r#"{"type":"automate","key":"tone/drive"}"#);
    d.frame(vec![]);
    super::mixer::rack_envelopes(
        &mut d,
        &[
            "acid/instrument/filter/cutoff",
            "acid/instrument/tone/drive",
        ],
    );
    assert_eq!(token(&d), before);
    d.space();
    d.wait(|s| s.playing());
    send(r#"{"type":"begin","key":"filter/cutoff"}"#);
    send(r#"{"type":"begin","key":"tone/drive"}"#);
    send(r#"{"type":"set","key":"filter/cutoff","value":980.0}"#);
    send(r#"{"type":"set","key":"tone/drive","value":4.0}"#);
    d.frame(vec![]);
    assert!(d.app.gesture.is_some());
    d.pull(1200);
    d.wait(|s| s.position >= 1200);
    send(r#"{"type":"set","key":"filter/cutoff","value":2200.0}"#);
    send(r#"{"type":"set","key":"tone/drive","value":10.0}"#);
    send(r#"{"type":"end","key":"filter/cutoff"}"#);
    d.frame(vec![]);
    assert!(d.app.gesture.is_some());
    assert_eq!(token(&d), before);
    send(r#"{"type":"end","key":"tone/drive"}"#);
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
fn pact_parameter_changes_in_one_edit_undo_together() {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), "acid-sub.pact", SYNTH);
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_track","kind":"instrument","id":"acid","pact_file":file}));
    settle(&mut d, &t);
    let before = score(&d).clone();
    let t = token(&d);
    d.app
        .edit(json!({"op":"plugin_set","track":"acid","params":{
            "filter/cutoff":2500.0,"tone/drive":8.0
        }}));
    settle(&mut d, &t);
    let params = &score(&d)["instruments"]["acid"]["params"];
    assert_eq!(params["filter/cutoff"], 2500.0);
    assert_eq!(params["tone/drive"], 8.0);
    super::mixer::undo(&mut d);
    assert_eq!(score(&d), &before);
}

#[test]
fn pact_window_offers_the_bundled_web_editor_and_undoes_a_whole_drag() {
    let mut d = super::untitled::launch();
    let file = write_pact(
        d.dir.path(),
        "gain.pact",
        include_bytes!("../../../tests/fixtures/pact/gain.pact"),
    );
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_effect","track":"master","pact_file":file}));
    settle(&mut d, &t);
    let effects = score(&d)["effects"].as_object().unwrap();
    let id = effects.keys().next().unwrap().clone();
    let win = Win::Effect(id.clone());
    d.app.open_window(win.clone());
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let shown = texts(&mut d);
    assert!(shown.iter().any(|s| s == "Open editor"), "{shown:?}");
    assert!(!shown.iter().any(|s| s == "This plugin has no editor."));

    let before = score(&d).clone();
    let pin = before["effects"][&id]["bundle_pin"].as_str().unwrap();
    let (send, _receive) = d.app.editor.plugins.test_editor(pin);
    click(&mut d, &format!("pact-editor-{id}"));
    let t = token(&d);
    send(r#"{"type":"ready"}"#);
    send(r#"{"type":"begin","key":"gain"}"#);
    for value in [0.35, 0.625] {
        send(&format!(r#"{{"type":"set","key":"gain","value":{value}}}"#));
        d.frame(vec![]);
        assert!(!d.app.pending());
        assert_eq!(score(&d), &before);
    }
    send(r#"{"type":"end","key":"gain"}"#);
    settle(&mut d, &t);
    assert_eq!(score(&d)["effects"][&id]["params"]["gain"], 0.625);
    super::mixer::undo(&mut d);
    assert_eq!(score(&d), &before);
}

#[test]
fn agent_view_opens_in_the_plugin_and_back_and_undo_reuse_the_editor() {
    let mut d = super::untitled::launch();
    let file = write_pact(
        d.dir.path(),
        "gain.pact",
        include_bytes!("../../../tests/fixtures/pact/gain.pact"),
    );
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_effect","track":"master","pact_file":file}));
    settle(&mut d, &t);
    let before = score(&d).clone();
    let id = before["effects"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    let pin = before["effects"][id]["bundle_pin"].as_str().unwrap();
    let win = Win::Effect(id.clone());
    d.app.close_window(win.clone());
    let (send, receive) = d.app.editor.plugins.test_editor(pin);
    let view = json!({"title":"Dial in the bass", "controls":[{"param":"gain","label":"Level","group":"Output"}]});
    let t = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"plugin_view","effect":id,"view":view})));
    settle(&mut d, &t);
    send(r#"{"type":"ready"}"#);
    d.frame(vec![]);
    assert_eq!(d.app.editor.windows.focused(), Some(&win));
    assert_eq!(receive()["presentation"]["view"], view);
    assert!(texts(&mut d).iter().any(|s| s.contains("Dial in the bass")));

    let t = token(&d);
    send(r#"{"type":"closeview"}"#);
    settle(&mut d, &t);
    assert_eq!(receive()["presentation"], json!({"view":null}));
    assert_eq!(score(&d), &before);
    super::mixer::undo(&mut d);
    assert_eq!(receive()["presentation"]["view"], view);
    let t = token(&d);
    click(&mut d, &format!("pact-view-{id}-back"));
    settle(&mut d, &t);
    assert_eq!(receive()["presentation"], json!({"view":null}));
    assert_eq!(score(&d), &before);
}

fn drop_instrument(d: &mut Desktop, plugin: PathBuf) {
    super::pages::show_rack(d);
    let point = at(d, "rack-drop");
    let t = token(d);
    d.files(Some(point), &[plugin], true);
    settle(d, &t);
    d.app.close_window(Win::MidiClip);
    d.frame(vec![]);
}

#[test]
fn headless_pact_windows_keep_wrapper_settings_and_audio_edits() {
    let mut d = super::untitled::launch();
    let synth_pact = write_pact(d.dir.path(), "acid-sub.pact", SYNTH);
    let fx_pact = write_pact(d.dir.path(), "gain-drive.pact", FX);

    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    drop_instrument(&mut d, synth_pact);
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
    assert!(
        shown.iter().any(|s| s == "This plugin has no editor."),
        "{shown:?}"
    );
    assert!(!shown
        .iter()
        .any(|s| s == "Open editor" || s == "Cut itself"));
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

    let t = token(&d);
    d.app
        .edit(json!({"op":"plugin_set","track":"acid-sub","params":{"filter/cutoff":2500.0}}));
    settle(&mut d, &t);
    assert_eq!(
        score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"],
        2500.0
    );
    assert_ne!(before_audio, d.render(16_000));

    let old_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    d.app
        .edit(json!({"op":"plugin_tool","track":"acid-sub","tool":"brighten","arguments":{}}));
    settle(&mut d, &t);
    let new_drive = score(&d)["instruments"]["acid-sub"]["params"]["tone/drive"]
        .as_f64()
        .unwrap();
    assert!(
        (new_drive - (old_drive + 6.0)).abs() < 1e-3,
        "expected brighten tool to add 6 dB drive: {old_drive} -> {new_drive}"
    );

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
        fx_texts.iter().any(|s| s == "This plugin has no editor."),
        "{fx_texts:?}"
    );
    assert!(!fx_texts.iter().any(|s| s == "Open editor" || s == "Boost"));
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
    let audio = d.render(8192);
    let t = token(&d);
    d.app
        .edit(json!({"op":"plugin_set","effect":"gain-drive","params":{"drive/boost":12.0}}));
    settle(&mut d, &t);
    assert_eq!(
        score(&d)["effects"]["gain-drive"]["params"]["drive/boost"],
        12.0
    );
    assert_ne!(super::mixer::hear(&mut d), audio);
    d.app.close_window(Win::Effect("gain-drive".into()));
    for _ in 0..4 {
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
    d.app.inspect_mixer("keys");
    d.frame(vec![]);
    d.frame(vec![]);
    let path = write_pact(d.dir.path(), "gain-drive.pact", FX);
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
fn dropping_effects_requires_an_existing_strip_and_keeps_both_on_that_insert() {
    let mut d = super::untitled::launch();
    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    let first = write_pact(d.dir.path(), "first.pact", FX);
    let second = write_pact(d.dir.path(), "second.pact", FX);
    let initial = token(&d);
    let add = at(&d, "mixer-append-insert");
    d.files(Some(add), std::slice::from_ref(&first), true);
    super::pages::saved(&mut d);
    assert_eq!(token(&d), initial);
    assert!(!d.app.pages.probes.contains_key("mixer-insert"));
    click(&mut d, "mixer-append-insert");
    settle(&mut d, &initial);
    assert_eq!(d.app.editor.track, "insert");
    click(&mut d, "mixer-backing");
    let target = at(&d, "mixer-insert");
    let t = token(&d);
    d.files(Some(target), &[first, second], true);
    settle(&mut d, &t);
    let view = &d.app.song.as_ref().unwrap().pages.as_ref().unwrap().view;
    let inserts: Vec<_> = view
        .tracks
        .iter()
        .filter(|t| t.kind == philoop_music::playlist::Kind::Bus)
        .collect();
    assert_eq!(inserts.len(), 1);
    let insert = inserts[0];
    assert_eq!(insert.id, "insert");
    assert_eq!(insert.name, "Insert");
    assert_eq!(
        score(&d)["tracks"][&insert.id]["effects"],
        json!(["gain-drive", "gain-drive-2"])
    );
    assert!(d.app.unconfirmed.is_empty());
}

#[test]
fn dropping_pact_effects_on_a_strip_fills_its_first_free_slot() {
    let mut d = super::pages::open();
    d.app.editor.bottom.height = Some(525.);
    d.app.inspect_mixer("keys");
    d.frame(vec![]);
    d.frame(vec![]);
    let original = score(&d).clone();
    let dry = super::mixer::hear(&mut d);
    let path = write_pact(d.dir.path(), "gain-drive.pact", FX);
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
    write_pact(&library, "acid-sub.pact", SYNTH);
    write_pact(&library, "gain-drive.pact", FX);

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
    let t = token(&d);
    click(&mut d, "mixer-append-insert");
    settle(&mut d, &t);
    d.app.inspect_mixer("keys");
    for _ in 0..3 {
        d.frame(vec![]);
    }
    let instrument = write_pact(d.dir.path(), "acid-sub.pact", SYNTH);
    let effect = write_pact(d.dir.path(), "gain-drive.pact", FX);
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

    assert_drop_refused(&mut d, &effect, "mixer-tool-inspector");
    assert_drop_refused(&mut d, &instrument, "mixer-insert");
    assert_drop_refused(&mut d, &instrument, "mixer-keys");
    click(&mut d, "mixer-keys");
    assert_drop_refused(&mut d, &instrument, "mixer-slot-2");
}

#[test]
fn save_to_library_dialog_auto_populates_browser_preserves_baked_state_and_deletes_cleanly() {
    let mut d = super::untitled::launch();
    let synth_pact = write_pact(d.dir.path(), "acid-sub.pact", SYNTH);
    let fx_pact = write_pact(d.dir.path(), "gain-drive.pact", FX);

    assert!(d.app.editor.browser.folders.is_empty());

    d.app.editor.bottom.height = Some(525.);
    d.app.show_pane(crate::editor::Pane::Mixer);
    d.frame(vec![]);
    drop_instrument(&mut d, synth_pact);
    d.app.open_window(Win::Instrument("acid-sub".into()));
    for _ in 0..4 {
        d.frame(vec![]);
    }
    let orig_cutoff = score(&d)["instruments"]["acid-sub"]["params"]["filter/cutoff"]
        .as_f64()
        .unwrap();
    let t = token(&d);
    d.app
        .edit(json!({"op":"plugin_set","track":"acid-sub","params":{"filter/cutoff":3000.0}}));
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
    d.app.inspect_mixer("acid-sub");
    d.frame(vec![]);
    for (target, item) in [
        ("mixer-acid-sub", "mixer-track-save-library"),
        ("rack-name-acid-sub", "track-menu-save-library"),
    ] {
        if target.starts_with("rack") {
            super::pages::show_rack(&mut d);
        }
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

const DOWNBEAT: &[u8] = include_bytes!("../../../tests/fixtures/pact/downbeat.pact");
const LANTERN: &[u8] = include_bytes!("../../../tests/fixtures/pact/lantern.pact");

fn pact_song(bundle: &[u8], id: &str, beats: u64) -> Desktop {
    let mut d = super::untitled::launch();
    let file = write_pact(d.dir.path(), &format!("{id}.pact"), bundle);
    for op in [
        json!({"op":"add_track","kind":"instrument","id":id,"pact_file":file}),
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

fn song_with_failing_effect() -> Desktop {
    let mut d = pact_song(DOWNBEAT, "lead", 4);
    let file = write_pact(
        d.dir.path(),
        "broken.pact",
        include_bytes!("../../../tests/fixtures/pact/error-effect.pact"),
    );
    let t = token(&d);
    d.app
        .edit(json!({"op":"add_effect","track":"lead","pact_file":file}));
    settle(&mut d, &t);
    d
}

#[test]
fn a_failed_undo_reports_the_plugin_frame_and_keeps_the_saved_revision() {
    let mut d = song_with_failing_effect();
    let file = write_pact(d.dir.path(), "gain-drive.pact", FX);
    let t = token(&d);
    assert!(d
        .app
        .edit(json!({"op":"add_effect","track":"lead","pact_file":file})));
    settle(&mut d, &t);
    let saved = token(&d);
    d.key(Key::Z, Modifiers::COMMAND);
    let failure = super::pages::try_settle(&mut d, &saved).unwrap_err();
    assert!(
        failure.contains("A plugin failed to process audio at frame 128"),
        "{failure}"
    );
    assert_eq!(d.app.display_status(), failure);
    assert_eq!(token(&d), saved);
    assert_eq!(
        philoop::snapshot(&d.workspace(), None).unwrap()["token"],
        saved
    );
    assert_eq!(d.app.pages.history(true).as_deref(), Some(saved.as_str()));
}

fn fail_plugin_during_gain_edit(stale: bool) -> (Desktop, u64, String) {
    let mut d = song_with_failing_effect();
    d.caught_up();
    d.space();
    d.pull(128);

    let resume = d.pause_control();
    let control = d.app.control.as_mut().unwrap();
    let generation = control.generation;
    if stale {
        control.generation += 1;
    }
    control.queue_for_test(
        |s| assert!(s.pull(128).is_err()),
        json!({"op":"track","track":"lead","field":"gain","value":0.5,"gesture":"level"}),
    );
    resume.send(()).unwrap();
    let message = d.wait_for_error();
    assert!(!d.app.playing());
    (d, generation, message)
}

#[test]
fn a_plugin_failure_reports_the_frame_and_preserves_a_queued_edit() {
    let (mut d, generation, message) = fail_plugin_during_gain_edit(false);
    assert_eq!(message, "A plugin failed to process audio at frame 128");
    assert_eq!(d.app.control.as_ref().unwrap().generation, generation);
    d.app.dialog = Dialog::None;
    d.saved();
    let saved = philoop::snapshot(&d.workspace(), None).unwrap();
    assert_eq!(saved["score"]["tracks"]["lead"]["gain"], 0.5);
    assert_eq!(saved["token"], token(&d));
    assert_eq!(score(&d)["tracks"]["lead"]["gain"], 0.5);
}

#[test]
fn a_plugin_failure_and_a_conflicting_edit_are_both_reported() {
    let (d, _, message) = fail_plugin_during_gain_edit(true);
    assert!(message.contains("Another edit arrived"), "{message}");
    assert!(
        message.contains("A plugin failed to process audio at frame 128"),
        "{message}"
    );
    assert_ne!(
        d.inspect(|s| s.object("tracks", "lead"))["value"]["gain"],
        0.5
    );
}

#[test]
fn a_pact_instrument_hears_the_meter_project_settings_set() {
    let mut d = pact_song(DOWNBEAT, "downbeat", 12);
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
    let mut d = pact_song(DOWNBEAT, "downbeat", 12);
    let t = token(&d);
    d.app
        .edit(json!({"op":"arrange","edits":[{"path":["tempo"],"value":[[0, 100], [2, 140]]}]}));
    settle(&mut d, &t);
    plays_as_rendered(&mut d, 100_000);
}

#[test]
fn recolouring_or_renaming_a_playing_track_reaches_its_pact_instrument() {
    let mut d = pact_song(LANTERN, "lantern", 64);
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
