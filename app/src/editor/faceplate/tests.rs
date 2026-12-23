use super::*;
use egui::{Event, Key, Modifiers, PointerButton, RawInput};

fn manifest() -> Manifest {
    serde_json::from_value(json!({
        "id":"test.synth", "name":"Test synth", "category":"instrument", "voices":4,
        "audio_outputs":[{"name":"Main","channels":2,"main":true}],
        "params":[
            {"id":0,"key":"cutoff","name":"Cutoff","min":40.0,"max":18000.0,"default":1000.0,"unit":"Hz","curve":"log"},
            {"id":1,"key":"bypass","name":"Bypass","min":0.0,"max":1.0,"default":0.0,"kind":"bool"}
        ],
        "telemetry":[
            {"id":0,"key":"voices","name":"Voices","kind":"voices","len":1},
            {"id":1,"key":"response","name":"Response","kind":"curve","len":3}
        ],
        "tools":[{"name":"brighten","description":"Raise cutoff","input_schema":{"type":"object"}}]
    })).unwrap()
}

#[derive(Default)]
struct Render {
    probes: BTreeMap<String, Pos2>,
    actions: Vec<SurfaceAction>,
    width: f32,
}

fn frame(ctx: &egui::Context, manifest: &Manifest, body: &Value, events: Vec<Event>) -> Render {
    let spec: FaceplateSpec = serde_json::from_value(json!({"body":body})).unwrap();
    spec.validate(manifest).unwrap();
    let mut theme = ResolvedTheme::default();
    theme.spec.control_skins.insert(
        "large".into(),
        ControlSkin {
            tick_marks: true,
            cap: CapStyle::Hardware,
            ..ControlSkin::default()
        },
    );
    let mut out = Render::default();
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 360.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                out.width = ui
                    .scope(|ui| {
                        out.actions = render_faceplate(
                            ui,
                            &spec,
                            &theme,
                            manifest,
                            &BTreeMap::new(),
                            &BTreeMap::from([
                                ("voices".into(), vec![2.]),
                                ("response".into(), vec![-0.5, 0.2, 0.8]),
                            ]),
                            "test",
                            |name, pos| {
                                out.probes.insert(name.to_owned(), pos);
                            },
                        );
                    })
                    .response
                    .rect
                    .width();
            });
        },
    );
    out
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        pointer(pos, true),
        pointer(pos, false),
    ]
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn readonly_discrete_controls_ignore_mouse_and_keyboard() {
    for kind in ["toggle", "select"] {
        for keyboard in [false, true] {
            for readonly in [false, true] {
                let mut m = manifest();
                let p = &mut m.params[1];
                p.readonly = readonly;
                if kind == "select" {
                    p.kind = ParamKind::Enum;
                    p.labels = vec!["Off".into(), "On".into()];
                }
                let body = json!({"type":kind,"param":"bypass"});
                let ctx = egui::Context::default();
                let run = |events| frame(&ctx, &m, &body, events);
                let pos = run(vec![]).probes["test-param-bypass"];
                let mut actions = vec![];
                let mut send = |events| actions.extend(run(events).actions);
                if keyboard {
                    send(vec![key(Key::Tab)]);
                    send(vec![key(Key::Space)]);
                } else {
                    send(click(pos));
                }
                if kind == "select" {
                    send(vec![]);
                    send(click(pos + vec2(0., 42.)));
                }
                let expected = if readonly {
                    vec![]
                } else {
                    vec![SurfaceAction::SetParam {
                        key: "bypass".into(),
                        value: 1.,
                        commit: true,
                    }]
                };
                assert_eq!(
                    actions, expected,
                    "{kind} keyboard={keyboard} readonly={readonly}"
                );
            }
        }
    }
}

#[test]
fn xy_pad_commits_both_axes_on_release_unless_one_is_readonly() {
    for readonly in [None, Some(0_usize), Some(1)] {
        let mut m = manifest();
        if let Some(i) = readonly {
            m.params[i].readonly = true;
        }
        let ctx = egui::Context::default();
        let body = json!({"type":"xy_pad", "x_param":"cutoff","y_param":"bypass"});
        let run = |events| frame(&ctx, &m, &body, events);
        let pos = run(vec![]).probes["test-xy-cutoff-bypass"];
        let end = pos + vec2(40., -40.);
        let down = run(vec![Event::PointerMoved(pos), pointer(pos, true)]);
        let drag = run(vec![Event::PointerMoved(end)]);
        let up = run(vec![pointer(end, false)]);
        if readonly.is_some() {
            assert!(down.actions.is_empty() && drag.actions.is_empty() && up.actions.is_empty());
        } else {
            assert!(
                matches!(up.actions.as_slice(), [
                    SurfaceAction::SetParam { value, commit: true, .. },
                    SurfaceAction::SetParam { value: 1., commit: true, .. }
                ] if *value > 3000.),
                "{:?}",
                up.actions
            );
        }
    }
}

#[test]
fn compact_columns_keep_labeled_controls_side_by_side_and_use_named_skin() {
    let m = manifest();
    let mut body = json!({"type":"row","children":[
        {"type":"column","children":[
            {"type":"knob","param":"cutoff","label":"Punch"},
            {"type":"text","text":"Initial pitch drop"}
        ]},
        {"type":"column","children":[
            {"type":"toggle","param":"bypass"},
            {"type":"text","text":"High-note slide"}
        ]}
    ]});
    let run = |body: &Value| frame(&egui::Context::default(), &m, body, vec![]);
    let plain = run(&body);
    let knob = plain.probes["test-param-cutoff"];
    let toggle = plain.probes["test-param-bypass"];
    assert!(
        toggle.x > knob.x + 60. && plain.width < 340.,
        "width={} probes={:?}",
        plain.width,
        plain.probes
    );
    body["children"][0]["children"][0]["skin"] = json!("large");
    assert!(run(&body).probes["test-param-cutoff"].y > knob.y);
}

#[test]
fn tabs_switch_between_log_knob_and_tool_without_sending_an_edit() {
    let ctx = egui::Context::default();
    let m = manifest();
    let body = json!({"type":"tabs","children":[
        {"type":"section","title":"Filter","children":[
            {"type":"knob","param":"cutoff"},
            {"type":"display","kind":"response_curve","telemetry":"response"}
        ]},
        {"type":"section","title":"Patch","children":[
            {"type":"button","tool":"brighten","args":{"amount":2}},
            {"type":"display","kind":"voice_leds","telemetry":"voices"}
        ]}
    ]});
    let run = |events| frame(&ctx, &m, &body, events);
    let first = run(vec![]);
    let knob = first.probes["test-param-cutoff"];
    assert!(!first.probes.contains_key("test-tool-brighten"));
    let end = knob - vec2(0., 40.);
    run(vec![Event::PointerMoved(knob), pointer(knob, true)]);
    run(vec![Event::PointerMoved(end)]);
    let release = run(vec![pointer(end, false)]);
    assert!(
        matches!(release.actions.as_slice(), [SurfaceAction::SetParam { value, commit:true, .. }] if *value > 1500.)
    );
    assert!(run(click(first.probes["test-tab-1"])).actions.is_empty());
    let second = run(vec![]);
    assert!(!second.probes.contains_key("test-param-cutoff"));
    let tool = second.probes["test-tool-brighten"];
    assert_eq!(
        run(click(tool)).actions,
        vec![SurfaceAction::InvokeTool {
            tool: "brighten".into(),
            args: json!({"amount":2})
        }]
    );
}
