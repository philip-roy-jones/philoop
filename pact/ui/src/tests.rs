use super::*;
use egui::{
    pos2, vec2, Context, Event, Id, Key, Modifiers, PointerButton, RawInput, Rect, UiBuilder,
};
use pact_host::spec::Preset;
use std::{collections::BTreeMap, sync::mpsc};

#[derive(Default)]
struct MemoryBank {
    reads: usize,
    controls: BTreeMap<String, Pos2>,
    picker: Option<PresetFileChoice>,
}

impl PresetFiles for MemoryBank {
    fn open(&mut self) -> PresetFileChoice {
        self.picker.take().unwrap()
    }
    fn export(&mut self, name: &str) -> PresetFileChoice {
        assert!(!name.is_empty());
        self.open()
    }
}

impl PresetHost for MemoryBank {
    fn files(&mut self) -> Option<&mut dyn PresetFiles> {
        self.picker.is_some().then_some(self)
    }

    fn catalog(&mut self) -> Result<Vec<PresetEntry>> {
        self.reads += 1;
        let factory = |id: &str, bank: &str, tag: &str| {
            PresetEntry::new(
                &Preset {
                    id: id.into(),
                    name: id.into(),
                    bank: bank.into(),
                    tags: vec![tag.into()],
                    ..Default::default()
                },
                None,
            )
        };
        Ok(vec![
            PresetEntry::initial(),
            factory("Felt", "Keys", "soft"),
            factory("Glass", "Bells", "bright"),
        ])
    }

    fn probe(&mut self, key: &str, at: Pos2) {
        self.controls.insert(key.into(), at);
    }
}

#[derive(Default)]
struct Window {
    ctx: Context,
    theme: ResolvedTheme,
    editor: PresetEditor,
    bank: MemoryBank,
    selection: Option<PresetSelection>,
}

impl Window {
    fn picker(&mut self) -> mpsc::Sender<Option<PathBuf>> {
        let (sender, receiver) = mpsc::channel();
        self.bank.picker = Some(PresetFileChoice::Pending(receiver));
        sender
    }

    fn frame(&mut self, width: f32, events: Vec<Event>) -> Option<PresetAction> {
        self.embedded(Rect::from_min_size(Pos2::ZERO, vec2(width, 580.)), events)
    }

    fn embedded(&mut self, bounds: Rect, events: Vec<Event>) -> Option<PresetAction> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 640.))),
            events,
            ..Default::default()
        };
        let mut result = None;
        self.bank.controls.clear();
        let open = self.editor.is_open();
        let output = self.ctx.run(input, |ctx| {
            let mut host = Ui::new(ctx.clone(), Id::new("host"), UiBuilder::new());
            let mut ui = host.new_child(UiBuilder::new().max_rect(bounds));
            let action = self
                .editor
                .show(
                    &mut ui,
                    &self.theme,
                    self.selection.as_ref(),
                    &mut self.bank,
                )
                .unwrap();
            result = action.or_else(|| result.take());
            if open && self.editor.is_open() {
                assert_eq!(ui.min_rect(), bounds);
            }
        });
        if open && self.editor.is_open() {
            for shape in output.shapes {
                assert!(
                    bounds.contains_rect(shape.clip_rect),
                    "{:?} outside {bounds:?}",
                    shape.clip_rect
                );
            }
        }
        result
    }

    fn click(&mut self, key: &str) -> Option<PresetAction> {
        for _ in 0..3 {
            self.frame(600., vec![]);
        }
        self.click_at(self.bank.controls[key])
    }

    fn click_at(&mut self, pos: Pos2) -> Option<PresetAction> {
        self.frame(600., vec![Event::PointerMoved(pos)]);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.frame(600., vec![button(true)]);
        self.frame(600., vec![button(false)])
    }

    fn press(&mut self, key: Key) -> Option<PresetAction> {
        self.frame(
            600.,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        )
    }
}

#[test]
fn editor_steps_with_a_cached_catalog_and_only_lists_matching_sounds() {
    let mut window = Window::default();
    for width in [180., 240., 345., 650.] {
        window.frame(width, vec![]);
        let mut x = 0.;
        for key in ["prev", "browse", "next", "reset", "save"] {
            let point = window.bank.controls[key];
            assert!(
                point.x > x && point.x < width,
                "{key} at {point:?} in {width}"
            );
            x = point.x;
        }
    }
    assert_eq!(window.bank.reads, 0);
    assert_eq!(
        window.click("next"),
        Some(PresetAction::LoadId("factory:Felt".into()))
    );
    assert_eq!(
        window.click("prev"),
        Some(PresetAction::LoadId("factory:Glass".into()))
    );
    assert_eq!(window.bank.reads, 1);
    window.click("browse");
    window.frame(600., vec![Event::Text("bright".into())]);
    assert_eq!(window.bank.reads, 2);
    assert!(window.bank.controls.contains_key("item-factory:Glass"));
    assert!(!window.bank.controls.contains_key("item-factory:Felt"));
    assert!(!window.bank.controls.contains_key("open-file"));
    assert_eq!(
        window.click("item-factory:Glass"),
        Some(PresetAction::LoadId("factory:Glass".into()))
    );
    assert!(!window.editor.is_open());
}

#[test]
fn saving_emits_typed_metadata_without_requiring_a_file_picker() {
    let mut window = Window::default();
    window.click("save");
    window.frame(600., vec![Event::Text(" Velvet ".into())]);
    assert!(!window.bank.controls.contains_key("save-export"));
    window.click("save-tags");
    window.frame(600., vec![Event::Text("warm, dark".into())]);
    let action = window.click("save-confirm");
    assert_eq!(
        action,
        Some(PresetAction::Save {
            info: PresetInfo {
                name: "Velvet".into(),
                tags: vec!["warm".into(), "dark".into()],
                ..Default::default()
            },
            path: None,
        })
    );
    assert!(!window.editor.is_open());
    assert_eq!(window.bank.reads, 0);
}

#[test]
fn preset_views_fill_only_the_given_rect_and_filter_banks_inline() {
    let mut window = Window::default();
    for (button, controls) in [
        ("browse", ["search", "source-user", "item-factory:Glass"]),
        ("save", ["save-name", "save-description", "save-confirm"]),
    ] {
        window.click(button);
        for width in [548., 240., 180.] {
            let bounds = Rect::from_min_size(pos2(153., 91.), vec2(width, 390.));
            window.embedded(bounds, vec![]);
            assert!(!window.bank.controls.contains_key("next"));
            for key in controls.into_iter().chain(["close"]) {
                let p = window.bank.controls[key];
                assert!(bounds.contains(p), "{key} at {p:?} outside {bounds:?}");
            }
        }
        let small = Rect::from_min_size(pos2(153., 91.), vec2(210., 140.));
        window.embedded(small, vec![]);
        assert!(small.contains(window.bank.controls["close"]));
        if button == "save" {
            window.embedded(
                small,
                vec![
                    Event::PointerMoved(small.center()),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Page,
                        delta: vec2(0., -1.),
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..12 {
                window.embedded(small, vec![]);
            }
            assert!(small.contains(window.bank.controls["save-confirm"]));
        }
        window.click("close");
        assert!(!window.editor.is_open());
    }
    window.click("browse");
    window.click("bank-Keys");
    window.frame(600., vec![]);
    assert!(window.bank.controls.contains_key("item-factory:Felt"));
    assert!(!window.bank.controls.contains_key("item-factory:Glass"));
    window.press(Key::Escape);
    assert!(!window.editor.is_open());
}

#[test]
fn preset_shortcuts_apply_only_to_the_focused_editor() {
    let mut window = Window::default();
    window.click("save");
    window.frame(600., vec![Event::Text("Velvet".into())]);
    window.click_at(pos2(721., 120.));
    assert!(window.press(Key::Enter).is_none());
    assert!(window.press(Key::Escape).is_none());
    assert!(window.editor.is_open());
    window.click("save-name");
    assert!(
        matches!(window.press(Key::Enter), Some(PresetAction::Save { info, .. }) if info.name == "Velvet")
    );
    window.click("browse");
    window.frame(600., vec![Event::Text("bright".into())]);
    assert_eq!(
        window.press(Key::Enter),
        Some(PresetAction::LoadId("factory:Glass".into()))
    );
    window
        .editor
        .report_error("Cannot open this preset.".into());
    window.frame(600., vec![]);
    assert!(window.bank.controls.contains_key("close"));
    window.press(Key::Escape);
    assert!(!window.editor.is_open());
}

#[test]
fn delayed_open_is_cancelable_and_dropped_when_its_browser_closes() {
    let mut window = Window::default();
    window.click("browse");
    let picker = window.picker();
    assert!(window.click("open-file").is_none());
    assert!(window.frame(600., vec![]).is_none());
    picker.send(None).unwrap();
    assert!(window.frame(600., vec![]).is_none());
    assert!(window.editor.is_open());
    let picker = window.picker();
    window.click("open-file");
    window.click("close");
    assert!(picker.send(Some("late.pactpreset".into())).is_err());
    window.click("browse");
    let picker = window.picker();
    window.click("open-file");
    let path = PathBuf::from("current.pactpreset");
    picker.send(Some(path.clone())).unwrap();
    assert_eq!(window.frame(600., vec![]), Some(PresetAction::Open(path)));
    assert!(!window.editor.is_open());
}

#[test]
fn export_protects_existing_files_and_uses_metadata_from_the_request() {
    let mut window = Window::default();
    window.click("save");
    window.frame(600., vec![Event::Text("Velvet".into())]);
    window.bank.picker = Some(PresetFileChoice::Ready(Some(
        std::env::current_exe().unwrap(),
    )));
    assert!(window.click("save-export").is_none());
    assert!(window.editor.is_open());
    let picker = window.picker();
    window.click("save-export");
    window.click("save-bank");
    window.frame(600., vec![Event::Text("Different bank".into())]);
    let path = std::env::temp_dir().join(format!("pact-ui-test-{}.pactpreset", std::process::id()));
    picker.send(Some(path.clone())).unwrap();
    assert_eq!(
        window.frame(600., vec![]),
        Some(PresetAction::Save {
            info: PresetInfo {
                name: "Velvet".into(),
                ..Default::default()
            },
            path: Some(path)
        })
    );
    assert!(!window.editor.is_open());
}
