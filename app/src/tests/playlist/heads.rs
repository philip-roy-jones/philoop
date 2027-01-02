use super::super::mixer::right_click_with;
use super::*;
use crate::editor::{fl_palette, parse_hex_color, RenameTarget};
use crate::style::{ink, DARK, WHITE};

const P: PointerButton = PointerButton::Primary;
const S: PointerButton = PointerButton::Secondary;

fn rows(d: &Desktop) -> Value {
    json!(data(d).playlist.rows)
}

/// The lanes whose light is on, and those with a solo ring.
fn lights(d: &mut Desktop) -> (Vec<u16>, Vec<u16>) {
    let drawn: Vec<_> = (1..=7)
        .map(|n| (n, light_and_solo_ring(d, &format!("lane-light-{n}"))))
        .collect();
    let pick = |on: fn(&(bool, bool)) -> bool| {
        drawn
            .iter()
            .filter(|(_, light)| on(light))
            .map(|(n, _)| *n)
            .collect()
    };
    (pick(|light| light.0), pick(|light| light.1))
}

fn press(d: &mut Desktop, n: u16, button: PointerButton, keys: Modifiers) {
    let old = token(d);
    let light = format!("lane-light-{n}");
    if button == S {
        right_click_with(d, &light, keys);
    } else {
        d.tap_with(at(d, &light), keys);
    }
    settle(d, &old);
}

/// The opacity of the first clip's body on a lane.
fn body(d: &mut Desktop, lane: u16) -> u8 {
    let at = spot(d, lane, 0.5 * TICKS);
    d.frame_output(vec![], false)
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r)
                if r.rect.contains(at)
                    && (30. ..60.).contains(&r.rect.height())
                    && (1..255).contains(&r.fill.a()) =>
            {
                Some(r.fill.a())
            }
            _ => None,
        })
        .expect("a clip")
}

/// The fill and text color of a lane's header.
fn header(d: &mut Desktop, n: u16, text: &str) -> (Color32, Color32) {
    let at = at(d, &format!("playlist-lane-{n}"));
    let shapes = d.frame_output(vec![], false).shapes;
    let fill = shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.contains(at) && r.rect.width() < 90. => Some(r.fill),
            _ => None,
        })
        .next_back()
        .expect("a header");
    let ink = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == text => {
                Some(t.galley.job.sections[0].format.color)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing {text}"));
    (fill, ink)
}

#[test]
fn the_lane_light_and_card_order_respond_while_the_writer_is_locked() {
    let mut d = Desktop::open("0", Output::Manual);
    front(&mut d);
    click(&mut d, "picker-Audio");
    let row = data(&d)
        .view
        .playlist_order
        .iter()
        .position(|id| id == "keys")
        .unwrap()
        + 1;
    let revision = data(&d).revision;
    let old = token(&d);
    let cards = data(&d).view.picker.audio.clone();
    assert_eq!(cards.len(), 2);
    let position = |d: &Desktop, card: &str| {
        let clip = card.strip_prefix("clip:").unwrap();
        at(d, &format!("picker-audio-{clip}")).y
    };
    assert!(position(&d, &cards[0]) < position(&d, &cards[1]));
    let light = at(&d, &format!("lane-light-{row}"));
    let writer = rusqlite::Connection::open(d.workspace()).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    d.motion(light);
    d.button(light, true);
    d.button(light, false);
    assert!(!data(&d).lanes.heard(row as u16));
    assert!(d.app.edit(json!({"op":"move_card","card":cards[1]})));
    d.app.show_release();
    d.frame(vec![]);
    assert_eq!(data(&d).revision, revision);
    assert!(position(&d, &cards[1]) < position(&d, &cards[0]));
    assert!(!light_and_solo_ring(&mut d, &format!("lane-light-{row}")).0);
    d.app.set_range(Some([24_000, 30_000]));
    d.space();
    let live = d.pull(128);
    assert!(live.iter().all(|s| s[0].abs() < 1e-5));
    assert!(live.iter().any(|s| s[1].abs() > 1e-5));
    assert!(d.app.pending());
    assert_eq!(token(&d), old);
    writer.execute_batch("ROLLBACK").unwrap();
    settle(&mut d, &old);
    assert_eq!(data(&d).view.picker.audio[0], cards[1]);
    assert!(!data(&d).lanes.heard(row as u16));
    assert!(d.app.unconfirmed.is_empty());
    compare(&live, &d.render(24_128)[24_000..]);
}

#[test]
fn a_lane_light_mutes_and_solos_like_fl_studio_in_one_undo_step_each() {
    let mut d = open();
    let all = d.prefix(BAR);
    let clips = data(&d).playlist.placements.clone();
    assert_eq!(rows(&d), json!({}));
    assert_eq!(lights(&mut d), (vec![1, 2, 3, 4, 5, 6, 7], vec![]));
    let (none, ctrl) = (Modifiers::NONE, Modifiers::CTRL);
    let on = json!({"solo":true});
    let off = json!({"mute":true});
    let both = json!({"mute":true,"solo":true});
    let steps = [
        (1, P, none, json!({"1":off}), vec![2, 3, 4, 5, 6, 7], vec![]),
        (3, S, none, json!({"1":off,"3":on}), vec![3], vec![3]),
        (1, P, none, json!({"1":both,"3":on}), vec![1, 3], vec![1, 3]),
        (3, P, none, json!({"1":both,"3":{}}), vec![1], vec![1]),
        (
            4,
            S,
            ctrl,
            json!({"1":both,"3":{},"4":on}),
            vec![1, 4],
            vec![1, 4],
        ),
        (1, S, ctrl, json!({"1":off,"3":{},"4":on}), vec![4], vec![4]),
        (
            2,
            P,
            ctrl,
            json!({"1":off,"2":on,"3":{},"4":{}}),
            vec![2],
            vec![2],
        ),
        (
            2,
            P,
            none,
            json!({"1":off,"2":off,"3":{},"4":{}}),
            vec![3, 4, 5, 6, 7],
            vec![],
        ),
        (
            5,
            S,
            none,
            json!({"1":off,"2":off,"3":{},"4":{},"5":on}),
            vec![5],
            vec![5],
        ),
        (
            5,
            S,
            none,
            json!({"1":off,"2":off,"3":{},"4":{},"5":{}}),
            vec![3, 4, 5, 6, 7],
            vec![],
        ),
        (
            1,
            P,
            none,
            json!({"1":{},"2":off,"3":{},"4":{},"5":{}}),
            vec![1, 3, 4, 5, 6, 7],
            vec![],
        ),
    ];
    let mut earlier = vec![];
    for (i, (n, button, keys, saved, lit, ringed)) in steps.into_iter().enumerate() {
        earlier.push(rows(&d));
        press(&mut d, n, button, keys);
        assert_eq!(rows(&d), saved, "step {i}");
        assert_eq!(lights(&mut d), (lit, ringed), "step {i}");
        if i == 0 {
            assert_ne!(d.prefix(BAR), all);
        }
    }
    assert!(!d.app.pages.probes.contains_key("lane-menu-rename"));
    assert_eq!(data(&d).playlist.placements, clips);
    for (i, saved) in earlier.into_iter().enumerate().rev() {
        undo(&mut d);
        assert_eq!(rows(&d), saved, "undo {i}");
    }
    assert_eq!(lights(&mut d), (vec![1, 2, 3, 4, 5, 6, 7], vec![]));
    assert_eq!(d.prefix(BAR), all);
}

#[test]
fn clips_on_a_silent_lane_look_muted_without_the_muted_badge() {
    let mut d = open();
    let badges = |d: &mut Desktop| {
        texts(d)
            .iter()
            .filter(|t| *t == egui_phosphor::regular::SPEAKER_SLASH)
            .count()
    };
    let plain = badges(&mut d);
    let bright = [1, 2, 3].map(|n| body(&mut d, n));
    press(&mut d, 2, P, Modifiers::NONE);
    d.frame(vec![Input::PointerGone]);
    let muted = [1, 2, 3].map(|n| body(&mut d, n));
    assert_eq!([muted[0], muted[2]], [bright[0], bright[2]]);
    assert!(muted[1] < bright[1] / 2, "{muted:?} {bright:?}");
    press(&mut d, 2, S, Modifiers::NONE);
    d.frame(vec![Input::PointerGone]);
    let solo = [1, 2, 3].map(|n| body(&mut d, n));
    assert_eq!(solo[1], bright[1]);
    assert!(
        solo[0] < bright[0] / 2 && solo[2] < bright[2] / 2,
        "{solo:?}"
    );
    assert_eq!(badges(&mut d), plain);
}

#[test]
fn a_lane_header_takes_a_name_and_color_from_its_menu_and_resets() {
    let mut d = open();
    let plain = header(&mut d, 3, "Lane 3");
    let menu = |d: &mut Desktop, item: &str| {
        d.right_click(at(d, "playlist-lane-3"));
        d.pause();
        click(d, &format!("lane-menu-{item}"));
    };
    let old = token(&d);
    menu(&mut d, "reset");
    d.pause();
    assert_eq!(token(&d), old);
    d.key(Key::Escape, Modifiers::NONE);

    menu(&mut d, "rename");
    assert_eq!(d.app.editor.rename.target, Some(RenameTarget::Lane(3)));
    assert!(d.app.editor.rename.text.is_empty());
    d.frame(vec![Input::Text("Top loops".into())]);
    d.app.editor.rename.color = Some("#c2b24e".into());
    d.key(Key::Enter, Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(
        rows(&d),
        json!({"3":{"name":"Top loops","color":"#c2b24e"}})
    );
    let fill = parse_hex_color("#c2b24e").unwrap();
    assert_eq!(header(&mut d, 3, "Top loops"), (fill, DARK));

    press(&mut d, 3, P, Modifiers::NONE);
    let old = token(&d);
    menu(&mut d, "rename");
    assert_eq!(d.app.editor.rename.text, "Top loops");
    d.app.editor.rename.text = "  ".into();
    d.key(Key::Enter, Modifiers::NONE);
    settle(&mut d, &old);
    assert_eq!(rows(&d), json!({"3":{"color":"#c2b24e","mute":true}}));
    assert_eq!(header(&mut d, 3, "Lane 3"), (fill, DARK));

    let old = token(&d);
    menu(&mut d, "reset");
    settle(&mut d, &old);
    assert_eq!(rows(&d), json!({"3":{"mute":true}}));
    assert_eq!(header(&mut d, 3, "Lane 3"), plain);
    for _ in 0..4 {
        undo(&mut d);
    }
    assert_eq!(rows(&d), json!({}));
}

#[test]
fn lane_changes_from_an_agent_appear_by_name_in_the_change_history() {
    let mut d = open();
    let mut agent = philoop::Desk::default();
    let song = agent
        .request(&json!({"op":"open","path":d.workspace()}), false)
        .unwrap();
    let mut last = song["token"].clone();
    for (edit, text) in [
        (
            json!({"op":"lane","row":3,"name":"Tops","color":"#c2b24e","mute":true}),
            "Lane 3 → Tops (Lane 3)\nTops (Lane 3)   Changed color\nTops (Lane 3)   Muted",
        ),
        (json!({"op":"solo","rows":[3]}), "Tops (Lane 3)   Solo on"),
        (
            json!({"op":"lane","row":3,"name":null,"solo":false}),
            "Tops → Lane 3\nLane 3   Solo off",
        ),
    ] {
        let old = token(&d);
        let mut edit = edit.clone();
        edit["token"] = last;
        last = agent.request(&edit, false).unwrap()["token"].clone();
        settle(&mut d, &old);
        assert_eq!(d.app.agent.history()[0], format!("External edit\n{text}"));
    }
}

#[test]
fn a_lane_name_reads_on_every_palette_color() {
    let light = |c: Color32| Rgba::from(c).intensity() + 0.05;
    let contrast = |a: Color32, b: Color32| {
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    };
    for fill in fl_palette() {
        let text = ink(fill);
        let other = if text == WHITE { DARK } else { WHITE };
        assert!(contrast(text, fill) >= contrast(other, fill), "{fill:?}");
        assert!(contrast(text, fill) > 3.9, "{fill:?}");
    }
    assert_eq!([ink(Color32::WHITE), ink(Color32::BLACK)], [DARK, WHITE]);
}

#[test]
fn a_long_lane_name_stops_before_the_light_on_the_shortest_lanes() {
    let mut d = open();
    let old = token(&d);
    d.app
        .edit(json!({"op":"lane","row":3,"name":"A very long lane name","solo":true}));
    settle(&mut d, &old);
    let ends = |d: &mut Desktop| {
        let name = d
            .frame_output(vec![], false)
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text().starts_with("A very long") => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("a name");
        let light = Rect::from_center_size(at(d, "lane-light-3"), Vec2::splat(18.));
        (name, light)
    };
    let (name, light) = ends(&mut d);
    assert!(name.right() > light.left() && name.bottom() < light.top());
    d.key(Key::Z, Modifiers::NONE);
    let from = spot(&d, 1, 0.) - vec2(0., 26.);
    for _ in 0..3 {
        d.sweep(from, from + vec2(600., 800.), Modifiers::NONE);
    }
    let lane = at(&d, "lane-light-4") - at(&d, "lane-light-3");
    assert!((lane.y - 40.).abs() < 0.1, "{lane:?}");
    let (name, light) = ends(&mut d);
    assert!(name.right() < light.left(), "{name:?} {light:?}");
}
