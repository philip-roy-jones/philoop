//! A minimal embedding. No project, audio device, host commands or file chooser.
use anyhow::Result;
use egui::{
    pos2, vec2, CentralPanel, Context, Event, Frame, Key, Modifiers, PointerButton, RawInput, Rect,
    Shape,
};
use pact_host::{
    library::PresetLibrary,
    presets::{PresetAction, PresetInfo, PresetSession},
    spec::{PluginBundle, Transport},
    PactEngine,
};
use pact_ui::PluginEditor;
use serde_json::json;

fn plugin() -> PluginBundle {
    pact_lang::compile(
        r#"
        plugin "Glass" { id: "org.pact.test.glass", kind: effect }
        param gain: pct = 0.5 (0.0..1.0)
        preset "soft" ("Soft", bank: "Levels") { gain = 0.25; }
        preset "full" ("Full", bank: "Levels") { gain = 1.0; }
        fn process(l: f32, r: f32) -> (f32, f32) { (l * gain, r * gain) }
    "#,
    )
    .unwrap()
    .bundle
}

fn sample(session: &mut PresetSession<'_>) -> Result<f32> {
    let mut out = [0.; 16];
    session.instance().process(
        &[&[1.; 16], &[1.; 16]],
        &mut [&mut out, &mut [0.; 16]],
        16,
        &[],
        &Transport::default(),
    )?;
    Ok(out[15])
}

fn bounds() -> Rect {
    Rect::from_min_size(pos2(37., 49.), vec2(500., 460.))
}

fn frame(ctx: &Context, plugin: &mut PluginEditor<'_>, events: Vec<Event>) -> String {
    let mut input = RawInput {
        screen_rect: Some(bounds()),
        events,
        ..Default::default()
    };
    plugin.route_input(ctx, &mut input);
    assert!(!input
        .events
        .iter()
        .any(|e| matches!(e, Event::Text(_) | Event::Key { pressed: true, .. })));
    let output = ctx.run(input, |ctx| {
        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
            plugin.show(ui).unwrap();
            for key in ["prev", "next", "browse", "reset", "save"] {
                assert!(ctx.read_response(ui.id().with(("preset", key))).is_none());
            }
            assert!(ctx
                .read_response(ui.id().with(("pact-preset-view", "Save preset")))
                .is_none());
        });
    });
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The wide header is 42 points high, with Save, Reset and Next at the right.
fn click_header(ctx: &Context, plugin: &mut PluginEditor<'_>, from_right: f32) -> String {
    let pos = bounds().right_top() + vec2(-from_right, 21.);
    frame(ctx, plugin, vec![]);
    frame(ctx, plugin, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(
            ctx,
            plugin,
            vec![Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    frame(ctx, plugin, vec![])
}

fn submit(ctx: &Context, plugin: &mut PluginEditor<'_>, text: &str) -> String {
    frame(ctx, plugin, vec![Event::Text(text.into())]);
    for pressed in [true, false] {
        frame(
            ctx,
            plugin,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    frame(ctx, plugin, vec![])
}

#[test]
fn plugin_editor_controls_the_processor_with_and_without_a_custom_faceplate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = PactEngine::new(Default::default())?;
    let mut bundle = plugin();
    for custom in [false, true] {
        if custom {
            bundle.ui = Some(serde_json::from_value(json!({
                "width":380,"body":{"type":"knob","param":"gain","radius":24}
            }))?);
        }
        let session = PresetSession::with_library(
            &engine,
            &bundle,
            PresetLibrary::new(temp.path()),
            44_100.,
            64,
        )?;
        let mut plugin = PluginEditor::new(session);
        assert_eq!(sample(plugin.session())?, 0.5);
        let header = click_header(&Context::default(), &mut plugin, 146.);
        assert!(header.contains("Soft"));
        assert_eq!(plugin.session().selection().unwrap().name, "Soft");
        assert_eq!(sample(plugin.session())?, 0.25);
    }
    Ok(())
}

#[test]
fn browser_save_and_failure_replace_the_faceplate_inside_the_editor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = PactEngine::new(Default::default())?;
    let mut bundle = plugin();
    bundle.ui = Some(serde_json::from_value(json!({
        "width":380, "body":{"type":"text", "text":"Glass amplifier"}
    }))?);
    let session = PresetSession::with_library(
        &engine,
        &bundle,
        PresetLibrary::new(temp.path()),
        44_100.,
        64,
    )?;
    let mut editor = PluginEditor::new(session);
    let ctx = Context::default();
    assert!(frame(&ctx, &mut editor, vec![]).contains("Glass amplifier"));
    let browser = click_header(&ctx, &mut editor, 300.);
    assert!(browser.contains("Browse presets") && !browser.contains("Glass amplifier"));
    assert_eq!(
        browser.contains("Open file"),
        cfg!(feature = "native-files")
    );
    assert!(submit(&ctx, &mut editor, "soft").contains("Glass amplifier"));
    assert_eq!(sample(editor.session())?, 0.25);

    std::fs::write(temp.path().join(&bundle.wasm_sha256), b"occupied")?;
    let form = click_header(&ctx, &mut editor, 51.);
    assert!(form.contains("Save preset") && !form.contains("Glass amplifier"));
    assert_eq!(form.contains("Export"), cfg!(feature = "native-files"));
    let error = submit(&ctx, &mut editor, "Velvet");
    assert!(error.contains("Preset unavailable") && !error.contains("Glass amplifier"));
    assert!(error.contains("Expected a PACT preset directory"));
    assert_eq!(editor.session().selection().unwrap().name, "Soft");
    assert_eq!(sample(editor.session())?, 0.25);
    Ok(())
}

#[test]
fn two_independent_engines_share_sounds_and_restore_without_the_library() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let first = PactEngine::new(Default::default())?;
    let bundle = plugin();
    let mut a = PresetSession::with_library(
        &first,
        &bundle,
        PresetLibrary::new(temp.path()),
        48_000.,
        128,
    )?;
    a.perform(PresetAction::LoadId("factory:soft".into()))?;
    a.set_param("gain", 0.75)?;
    let saved = a.perform(PresetAction::Save {
        info: PresetInfo {
            name: "Velvet".into(),
            tags: vec!["satin".into()],
            ..Default::default()
        },
        path: None,
    })?;
    assert!(a.selection().unwrap().modified);

    let other = PactEngine::new(Default::default())?;
    let copy = serde_json::from_slice(&serde_json::to_vec(&bundle)?)?;
    let mut b =
        PresetSession::with_library(&other, &copy, PresetLibrary::new(temp.path()), 96_000., 256)?;
    let found = b
        .catalog()?
        .into_iter()
        .find(|p| p.matches("user satin"))
        .unwrap();
    assert_eq!(found.id, saved.id);
    b.perform(PresetAction::LoadId(found.id))?;
    assert_eq!(sample(&mut a)?, sample(&mut b)?);
    assert_eq!(sample(&mut b)?, 0.75);
    let snapshot = serde_json::to_vec(&b.snapshot()?)?;
    let path = saved.path.unwrap();
    std::fs::remove_file(&path)?;
    b.perform(PresetAction::LoadId("factory:full".into()))?;
    assert!(b.perform(PresetAction::Open(path)).is_err());
    assert_eq!(b.selection().unwrap().name, "Full");
    assert_eq!(sample(&mut b)?, 1.);
    assert_eq!(sample(&mut a)?, 0.75);
    b.restore(&serde_json::from_slice(&snapshot)?)?;
    let current = b.selection().unwrap();
    assert_eq!(current.id, saved.id);
    assert!(!current.modified);
    assert_eq!(sample(&mut b)?, 0.75);
    Ok(())
}
