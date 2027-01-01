use anyhow::Result;
use philoop_agent::Desk;
use philoop_engine::pact;
use serde_json::{json, Value};
use std::{fs, path::Path};

const SYNTH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tests/fixtures/pact/acid-sub.pact"
);
const FX: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tests/fixtures/pact/gain-drive.pact"
);
const WARM_SUB: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tests/fixtures/pact/warm-sub.pact"
);

fn rms(frames: &[[f32; 2]]) -> f32 {
    let sum: f64 = frames
        .iter()
        .map(|[l, r]| f64::from(*l) * f64::from(*l) + f64::from(*r) * f64::from(*r))
        .sum();
    (sum / (frames.len().max(1) * 2) as f64).sqrt() as f32
}

fn tok(v: &Value) -> &str {
    v["token"].as_str().unwrap()
}

#[test]
fn pact_automation_tracks_its_plugin_through_clone_reroute_and_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut desk = Desk::default();
    let song = dir.path().join("curves.phlp");
    let start = desk.request(&json!({"op":"new","path":song}), false)?;
    let mut token = start["token"].clone();
    let mut edit = |mut cmd: Value| -> Result<Value> {
        cmd["token"] = token.clone();
        let view = desk.request(&cmd, false)?;
        token = view["token"].clone();
        Ok(view["score"]["playlist"]["automation"].clone())
    };
    let signal = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/pact/signal.pact"
    );
    edit(json!({"op":"add_track","kind":"instrument"}))?;
    edit(json!({"op":"add_track","kind":"instrument","id":"lead","pact_file":signal}))?;
    edit(json!({"op":"add_effect","track":"lead","pact_file":FX}))?;
    let cutoff = "instrument/filter/cutoff";
    let boost = "effect/gain-drive/drive/boost";
    let channel = |mode: &str, row: u16, source: Value| {
        json!({"mode":mode,"bypass":false,"clips":[{
            "id":"1","tick":0,"length":3840,"row":row,"mute":false,"offset":0,"source":source
        }]})
    };
    let lane = channel(
        "linear",
        3,
        json!({"points":[[0,500.0],[960,4020.0]],"bends":{"0":0.5}}),
    );
    let fx = channel("step", 4, json!({"points":[[0,-3.0],[960,6.0]]}));
    let write = |track, parameter, lane: &Value| json!({"op":"automation","track":track,"parameter":parameter,"lane":lane});
    assert!(edit(write("sampler", cutoff, &lane)).is_err());
    assert!(edit(write("master", boost, &fx)).is_err());
    let discrete = "instrument/mode";
    let mut steps = json!({"points":[[0,0.0],[960,1.0]]});
    assert!(edit(write("lead", discrete, &steps)).is_err());
    steps["mode"] = json!("step");
    edit(write("lead", discrete, &steps))?;
    edit(json!({"op":"automation","track":"lead","parameter":discrete,"remove":true}))?;
    edit(json!({"op":"instrument","track":"lead","pact_file":SYNTH}))?;
    edit(write("lead", cutoff, &json!({"points":[[0,500.0]]})))?;
    assert!(edit(write("lead", "instrument/filter/unknown", &lane)).is_err());
    assert!(edit(write("lead", cutoff, &fx)).is_err());
    edit(write("lead", cutoff, &lane))?;
    assert!(edit(json!({"op":"arrange","edits":[{
        "path":["instruments","lead","automation"],
        "value":{"filter/cutoff":{"mode":"step","points":[[0,500.0]]}}
    }]}))
    .is_err());
    edit(write("lead", boost, &fx))?;
    edit(json!({"op":"route_effect","track":"lead","effect":"gain-drive","connected":false}))?;
    let cloned = edit(json!({"op":"clone_track","track":"lead","id":"double"}))?;
    assert_eq!(cloned["double"][cutoff], lane);
    assert_eq!(cloned["double"]["effect/gain-drive-2/drive/boost"], fx);
    assert!(cloned["double"].get(boost).is_none());
    let routed =
        edit(json!({"op":"route_effect","track":"master","effect":"gain-drive","connected":true}))?;
    assert_eq!(routed["backing"][boost], fx);
    assert_eq!(routed["lead"], json!({cutoff:lane}));
    let replaced = edit(json!({"op":"replace_effect","track":"master","slot":1,"kind":"gain"}))?;
    assert!(replaced.get("backing").is_none());
    let removed = edit(json!({"op":"remove_effect","track":"double","slot":1}))?;
    assert_eq!(removed["double"], json!({cutoff:lane}));
    let reset = edit(json!({"op":"track","track":"lead","reset":true}))?;
    assert_eq!(reset["lead"][cutoff], lane);
    let sampler = edit(json!({"op":"instrument","track":"lead"}))?;
    assert_eq!(sampler, json!({"double":{cutoff:lane}}));
    let deleted = edit(json!({"op":"delete_track","track":"double"}))?;
    assert!(deleted.is_null());
    Ok(())
}

#[test]
fn a_plugin_knob_saves_without_rendering_the_song() -> Result<()> {
    let mut desk = Desk::default();
    let dir = tempfile::tempdir()?;
    let song = dir.path().join("knob.phlp");
    let mut view = desk.request(&json!({"op": "new", "path": song, "bpm": 120}), false)?;
    view = desk.request(
        &json!({"op": "add_track", "token": tok(&view), "kind": "instrument",
            "pact_file": SYNTH, "name": "Acid Sub"}),
        false,
    )?;
    let track = view["id"].as_str().unwrap().to_owned();
    assert!(view["score"]["tracks"].get("backing").is_none());
    view = desk.request(
        &json!({"op": "arrange", "token": tok(&view), "edits": [
            {"path": ["effects", "late"], "value": {"op": "patch", "graph": {"nodes": {
                "x": {"op": "control", "value": 0.0, "events": [{"frame": 48000, "value": 1e30}]},
                "y": {"op": "mul", "a": "x", "b": "x"}}, "outputs": ["y", "y"]}}},
            {"path": ["tracks", "backing"], "value": {"effects": ["late"]}}
        ]}),
        false,
    )?;
    assert!(desk.preview(tok(&view), &json!([0, 96000])).is_err());
    view = desk.request(
        &json!({"op": "plugin_set", "token": tok(&view), "track": track,
            "params": {"filter/cutoff": 2500.0}}),
        false,
    )?;
    assert_eq!(
        view["score"]["instruments"][&track]["params"]["filter/cutoff"],
        2500.0
    );
    let request = json!({"op":"parameters","track":track,"token":tok(&view)});
    let controls = desk.request(&request, false)?;
    let cutoff = &controls["parameters"]["instrument/filter/cutoff"];
    assert_eq!(cutoff["base"], 2500.0);
    assert_eq!(cutoff["default"], 500.0);
    assert_eq!(cutoff["min"], 40.0);
    assert_eq!(cutoff["max"], 18000.0);
    assert_eq!(cutoff["curve"], "log");
    let master = desk.request(&json!({"op":"parameters","track":"master"}), false)?;
    assert!(master["parameters"].get("effect/late/x").is_none());
    desk.request(
        &json!({"op":"arrange","token":tok(&view),"edits":[{
            "path":["instruments",track,"automation"],
            "value":{"filter/cutoff":{"mode":"step","points":[[0,500.0]]}}
        }]}),
        false,
    )?;
    let updated = desk.request(&json!({"op":"parameters","track":track}), false)?;
    let available = &updated["parameters"];
    assert!(available.get("instrument/filter/cutoff").is_none());
    assert!(available.get("instrument/filter/res").is_some());
    Ok(())
}

#[test]
fn pack_wasm_without_a_song_and_import_the_bundle() -> Result<()> {
    let mut desk = Desk::default();
    let dir = tempfile::tempdir()?;
    let wasm = dir.path().join("sub.wasm");
    let out = dir.path().join("sub.pact");
    let fixture = pact::load_bundle(Path::new(WARM_SUB))?;
    let bytes = fixture.decode_wasm().unwrap();
    fs::write(&wasm, &bytes)?;

    let described = desk.request(&json!({"op": "describe"}), false)?;
    let pack_help = desk.request(&json!({"op":"describe","operation":"pact_pack"}), false)?;
    let spec = &described["pact"];
    assert_eq!(spec["abi_version"], 1);
    assert_eq!(spec["bundle_format"], "pact.bundle/2");
    assert_eq!(pack_help["editor"], spec["editor"]);
    assert!(spec["editor"]["bridge"]
        .as_str()
        .unwrap()
        .contains("pact.setParameter"));
    assert!(spec["editor"]["bridge"]
        .as_str()
        .unwrap()
        .contains("pact.openAutomation"));
    assert!(spec.get("ui_schema").is_none());
    let view_help = desk.request(&json!({"op":"describe","operation":"plugin_view"}), false)?;
    assert_eq!(view_help["agent_view"], spec["editor"]["agent_view"]);
    assert!(view_help["agent_view"]
        .as_str()
        .unwrap()
        .contains("onAgentView"));
    assert!(pack_help.get("token").is_none());
    assert_eq!(pack_help["host"], spec["host"]);
    let host = spec["host"].as_str().unwrap();
    for name in [
        "pact_describe",
        "pact_process",
        "pact_set_transport",
        "pact_set_track_info",
        "pact_set_render_mode",
    ] {
        assert!(host.contains(name), "{name} missing from {host}");
    }
    let editor = dir.path().join("ui");
    fs::create_dir_all(editor.join("assets"))?;
    let js = b"document.body.textContent = window.pact.getParameter('filter/cutoff')";
    let html = b"<body><script src='assets/main.js'></script>";
    let agent_js = b"window.pact.onAgentView(view => { document.title = view?.title ?? 'Sub' })";
    fs::write(editor.join("index.html"), html)?;
    fs::write(editor.join("assets/main.js"), js)?;
    fs::write(editor.join("agent-view.js"), agent_js)?;
    let cmd = json!({
        "op": "pact_pack", "wasm_file": wasm, "out": out, "editor_dir": editor
    });
    let packed = desk.request(&cmd, false)?;
    assert_eq!(packed["ok"], true);
    assert_eq!(packed["path"], json!(out));
    assert_eq!(packed["wasm_bytes"], bytes.len());
    assert_eq!(packed["wasm_sha256"], fixture.wasm_sha256);
    assert_eq!(packed["manifest"], serde_json::to_value(&fixture.manifest)?);
    assert_eq!(packed["has_editor"], true);
    let bundle = pact::load_bundle(&out)?;
    assert_eq!(serde_json::to_value(&bundle)?, packed["bundle"]);
    assert_eq!(bundle.decode_wasm().unwrap(), bytes);
    assert!(bundle.source.is_none() && bundle.source_language.is_none());
    let files = bundle.editor.as_ref().unwrap().decode().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(files["index.html"].1.as_slice(), html);
    assert_eq!(files["assets/main.js"].1.as_slice(), js);
    assert_eq!(files["agent-view.js"].1.as_slice(), agent_js);
    let before = fs::read(&out)?;
    assert!(desk.request(&cmd, false).is_err());
    assert_eq!(fs::read(&out)?, before);
    fs::remove_file(wasm)?;
    fs::remove_dir_all(editor)?;

    let new = desk.request(
        &json!({"op":"new","path":dir.path().join("song.phlp")}),
        false,
    )?;
    let track = desk.request(
        &json!({
            "op":"add_track","token":tok(&new),"kind":"instrument","pact_file":out
        }),
        false,
    )?;
    assert_eq!(track["manifest"], packed["manifest"]);
    let info = desk.request(&json!({"op":"plugin_inspect","track":track["id"]}), false)?;
    assert_eq!(info["has_source"], false);
    assert_eq!(info["has_editor"], true);
    assert!(info.get("auto_view").is_none());
    let selected =
        json!({"title":"Filter","controls":[{"param":"filter/cutoff","label":"Cutoff"}]});
    let focused = desk.request(
        &json!({"op":"plugin_view","track":track["id"],"token":tok(&track),"view":selected}),
        false,
    )?;
    let after = desk.request(&json!({"op":"plugin_inspect","track":track["id"]}), false)?;
    assert_eq!(after["active_view"], selected);
    assert_eq!(after["params"], info["params"]);
    assert_eq!(after["state"], info["state"]);
    let saved = dir.path().join("renamed.pact");
    desk.request(&json!({"op":"save_plugin","token":tok(&focused),"track":track["id"],"path":saved,"name":"Renamed"}), false)?;
    let renamed = pact::load_bundle(&saved)?;
    assert_eq!(renamed.manifest.name, "Renamed");
    assert_eq!(renamed.editor, bundle.editor);
    Ok(())
}

#[test]
fn pack_validates_wasm_and_editor_before_publishing() -> Result<()> {
    let mut desk = Desk::default();
    let dir = tempfile::tempdir()?;
    let wasm = dir.path().join("effect.wasm");
    let out = dir.path().join("effect.pact");
    let fx = pact::load_bundle(Path::new(FX))?;
    fs::write(&wasm, fx.decode_wasm().unwrap())?;
    let packed = desk.request(&json!({"op":"pact_pack","wasm_file":wasm}), false)?;
    assert_eq!(packed["manifest"]["category"], "effect");
    assert_eq!(packed["has_editor"], false);
    assert!(packed["bundle"].get("editor").is_none());
    assert!(packed["path"].is_null());
    assert!(!out.exists());
    let pack = json!({"op":"pact_pack","wasm_file":wasm,"out":out});
    for (field, value) in [
        ("pact_theme", json!({})),
        ("pact_ui", json!({})),
        ("editor_dir", json!("ui")),
        ("editor_dir", json!(wasm)),
        ("editor_dir", json!(null)),
        ("source", json!("unsupported")),
        ("wasm_file", json!("effect.wasm")),
    ] {
        let mut bad = pack.clone();
        bad[field] = value;
        assert!(desk.request(&bad, false).is_err(), "{field}");
        assert!(!out.exists());
    }
    let ui = dir.path().join("ui");
    fs::create_dir(&ui)?;
    let mut edited = pack.clone();
    edited["editor_dir"] = json!(ui);
    assert!(desk.request(&edited, false).is_err());
    let index = ui.join("index.html");
    fs::write(&index, "<body>Editor</body>")?;
    let err = desk.request(&edited, false).unwrap_err();
    assert!(format!("{err:#}").contains("agent-view.js"));
    let agent_js = ui.join("agent-view.js");
    fs::write(&agent_js, "  ")?;
    assert!(desk.request(&edited, false).is_err());
    fs::write(agent_js, "window.pact.onAgentView(view => {})")?;
    fs::write(&index, [0xff])?;
    assert!(desk.request(&edited, false).is_err());
    fs::write(&index, "<body>Editor</body>")?;
    let big = ui.join("big.png");
    fs::File::create(&big)?.set_len(pact::spec::MAX_EDITOR_BYTES as u64)?;
    assert!(desk.request(&edited, false).is_err());
    fs::remove_file(big)?;
    let mut traversal = edited.clone();
    traversal["editor_dir"] = json!(ui.join("../ui"));
    assert!(desk.request(&traversal, false).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&index, ui.join("linked.html"))?;
        assert!(desk.request(&edited, false).is_err());
    }
    assert!(!out.exists());
    for invalid in [b"invalid".as_slice(), b"\0asm\x01\0\0\0".as_slice()] {
        fs::write(&wasm, invalid)?;
        assert!(desk.request(&pack, false).is_err());
        assert!(!out.exists());
    }
    Ok(())
}

#[test]
fn removed_plugin_fields_cannot_create_an_empty_sampler_or_alter_a_song() -> Result<()> {
    let mut desk = Desk::default();
    let dir = tempfile::tempdir()?;
    let song = dir.path().join("song.phlp");
    let described = desk.request(&json!({"op":"describe"}), false)?;
    assert!(described.get("pact_language").is_none());
    assert!(desk
        .request(&json!({"op":"describe","operation":"pact_compile"}), false)
        .is_err());
    let new = desk.request(&json!({"op":"new","path":song}), false)?;
    let sampler = desk.request(
        &json!({"op":"add_track","kind":"instrument","token":new["token"]}),
        false,
    )?;
    let before = fs::read(&song)?;
    assert!(desk
        .request(&json!({"op":"pact_compile","source":"unsupported"}), false)
        .is_err());
    for mut cmd in [
        json!({"op":"add_track","kind":"instrument"}),
        json!({"op":"instrument","track":"sampler","pact_file":SYNTH}),
        json!({"op":"add_effect","track":"sampler","slot":1}),
        json!({"op":"replace_effect","track":"sampler","slot":1}),
    ] {
        cmd["token"] = sampler["token"].clone();
        for field in ["pact_source", "pact_ui", "pact_theme", "editor_dir"] {
            let mut bad = cmd.clone();
            bad[field] = json!("unsupported");
            let err = desk.request(&bad, false).unwrap_err();
            assert!(format!("{err:#}").contains(field), "{bad}: {err:#}");
            assert_eq!(fs::read(&song)?, before);
        }
    }
    assert!(!dir.path().join("Plugins").exists());
    Ok(())
}

#[test]
fn headless_agent_plays_edits_tools_undoes_and_transfers_pact_song() -> Result<()> {
    let mut desk = Desk::default();
    let dir = tempfile::tempdir()?;
    let legacy = dir.path().join("legacy.pact");
    let mut compiled = pact::load_bundle(Path::new(SYNTH))?;
    compiled.source_language = Some("pact".into());
    compiled.source = Some("Archived source need not be compilable".into());
    fs::write(&legacy, serde_json::to_vec(&compiled)?)?;
    let song_a = dir.path().join("StudioA").join("track.phlp");
    std::fs::create_dir_all(song_a.parent().unwrap())?;
    let mut view = desk.request(&json!({"op": "new", "path": song_a, "bpm": 120}), false)?;

    view = desk.request(
        &json!({
            "op": "add_track",
            "token": tok(&view),
            "kind": "instrument",
            "pact_file": legacy,
            "name": "Acid Sub",
        }),
        false,
    )?;
    let ch_id = view["id"].as_str().unwrap().to_owned();
    assert_eq!(ch_id, "acid-sub");
    assert_eq!(view["score"]["instruments"][&ch_id]["op"], "pact");
    assert_eq!(view["score"]["tracks"][&ch_id]["kind"], "instrument");
    assert_eq!(view["score"]["tracks"][&ch_id]["name"], "Acid Sub");
    assert!(view["score"]["playlist"]["samplers"].get(&ch_id).is_none());
    let bundle_rel = view["score"]["instruments"][&ch_id]["files"]["bundle"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(bundle_rel.starts_with("Plugins/"));
    let imported = pact::load_bundle(&song_a.parent().unwrap().join(&bundle_rel))?;
    assert_eq!(imported.source_language, compiled.source_language);
    assert_eq!(imported.source, compiled.source);
    assert_eq!(imported.wasm_sha256, compiled.wasm_sha256);

    view = desk.request(
        &json!({
            "op": "add_clip",
            "token": tok(&view),
            "track": ch_id,
            "tick": 0,
        }),
        false,
    )?;
    let clip = view["id"].as_str().unwrap().to_owned();
    view = desk.request(
        &json!({
            "op": "notes",
            "token": tok(&view),
            "clip": clip,
            "set": {
                "n1": {"tick": 0,   "duration": 960, "pitch": 45, "velocity": 110},
                "n2": {"tick": 240, "duration": 720, "pitch": 52, "velocity": 100},
            }
        }),
        false,
    )?;

    let audio_base = desk.preview(tok(&view), &json!([0, 24000]))?;
    let rms_base = rms(&audio_base);
    assert!(
        rms_base > 0.01,
        "expected audible PACT synth chord, rms={rms_base}"
    );

    let info = desk.request(
        &json!({"op": "plugin_inspect", "token": tok(&view), "track": ch_id}),
        false,
    )?;
    assert_eq!(info["format"], "pact");
    assert_eq!(info["has_source"], true);
    assert_eq!(info["manifest"]["id"], "org.pact.test.acid-sub");
    assert_eq!(info["params"]["filter/cutoff"]["value"], 500.0);
    assert_eq!(info["has_editor"], false);
    let err = desk
        .request(
            &json!({"op":"plugin_view","track":ch_id,"token":tok(&view),
        "view":{"title":"Filter","controls":[{"param":"filter/cutoff"}]}}),
            false,
        )
        .unwrap_err();
    assert!(err.to_string().contains("no editor"));
    assert!(desk
        .request(
            &json!({
                "op": "plugin_set",
                "token": tok(&view),
                "track": ch_id,
                "params": {"filter/typo": 1000.0}
            }),
            false
        )
        .is_err());

    view = desk.request(
        &json!({
            "op": "plugin_set",
            "token": tok(&view),
            "track": ch_id,
            "params": {"filter/cutoff": 2500.0}
        }),
        false,
    )?;
    let audio_bright = desk.preview(tok(&view), &json!([0, 24000]))?;
    assert_ne!(
        audio_base, audio_bright,
        "raising cutoff must change rendered synth output"
    );

    let tool_res = desk.request(
        &json!({
            "op": "plugin_tool",
            "token": tok(&view),
            "track": ch_id,
            "tool": "brighten",
            "arguments": {"multiplier": 2.0, "drive_db": 8.0}
        }),
        false,
    )?;
    assert_eq!(tool_res["reply"], json!({"ok": true, "tool": "brighten"}));
    assert!(
        (tool_res["state"]["params"]["filter/cutoff"]
            .as_f64()
            .unwrap()
            - 5000.0)
            .abs()
            < 1e-3
    );
    assert!((tool_res["state"]["params"]["tone/drive"].as_f64().unwrap() - 10.0).abs() < 1e-3);
    view = tool_res;

    let before_fx_digest = view["digest"].clone();
    view = desk.request(
        &json!({
            "op": "add_effect",
            "token": tok(&view),
            "track": "master",
            "pact_file": FX,
            "params": {"drive/boost": 12.0}
        }),
        false,
    )?;
    let after_fx_digest = view["digest"].clone();
    let fx_id = view["id"].as_str().unwrap().to_owned();
    let fx_info = desk.request(
        &json!({"op": "plugin_inspect", "token": tok(&view), "effect": fx_id}),
        false,
    )?;
    assert_eq!(fx_info["has_editor"], false);
    assert_eq!(fx_info["params"]["drive/boost"]["value"], 12.0);

    let audio_with_fx = desk.preview(tok(&view), &json!([0, 24000]))?;
    assert!(
        rms(&audio_with_fx) > rms_base,
        "driven PACT Master effect must increase signal energy"
    );

    view = desk.request(
        &json!({"op": "undo", "token": tok(&view), "checked": before_fx_digest}),
        false,
    )?;
    assert!(view["score"]["effects"].get(&fx_id).is_none());
    view = desk.request(
        &json!({"op": "redo", "token": tok(&view), "checked": after_fx_digest}),
        false,
    )?;
    assert!(view["score"]["effects"].get(&fx_id).is_some());

    let song_b = dir.path().join("ProducerB").join("collab.phlp");
    std::fs::create_dir_all(song_b.parent().unwrap())?;
    philoop_music::copy_workspace(&song_a, &song_b)?;

    let mut desk_b = Desk::default();
    let view_b: Value = desk_b.request(&json!({"op": "open", "path": song_b}), false)?;
    let audio_b = desk_b.preview(view_b["token"].as_str().unwrap(), &json!([0, 24000]))?;
    assert_eq!(
        audio_with_fx, audio_b,
        "reopened portable .phlp with embedded PACT synth & effect must render bit-identically"
    );
    Ok(())
}

#[test]
fn built_in_effects_replace_or_precede_pact_effects_on_mono_audio_tracks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let wav_path = dir.path().join("mono.wav");
    {
        let mut w = hound::WavWriter::create(
            &wav_path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for i in 0..4800 {
            w.write_sample(0.3 * (i as f32 * 0.05).sin())?;
        }
        w.finalize()?;
    }
    let song = dir.path().join("mono.phlp");
    let mut desk = Desk::default();
    let v = desk.request(&json!({"op": "new", "path": song}), false)?;
    let imported = desk.request(
        &json!({"op": "import", "token": tok(&v), "path": wav_path, "start": 0}),
        false,
    )?;
    let track = imported["track"].as_str().unwrap().to_owned();

    let with_pact = desk.request(
        &json!({"op": "add_effect", "token": tok(&imported), "track": track, "slot": 1, "pact_file": FX}),
        false,
    )?;
    let replaced = desk.request(
        &json!({"op": "replace_effect", "token": tok(&with_pact), "track": track, "slot": 1, "kind": "gain"}),
        false,
    )?;
    assert!(rms(&desk.preview(tok(&replaced), &json!([0, 4800]))?) > 0.05);

    let cleared = desk.request(
        &json!({"op": "remove_effect", "token": tok(&replaced), "track": track, "slot": 1}),
        false,
    )?;
    let slot2 = desk.request(
        &json!({"op": "add_effect", "token": tok(&cleared), "track": track, "slot": 2, "pact_file": FX}),
        false,
    )?;
    let slot1 = desk.request(
        &json!({"op": "add_effect", "token": tok(&slot2), "track": track, "slot": 1, "kind": "gain"}),
        false,
    )?;
    assert!(rms(&desk.preview(tok(&slot1), &json!([0, 4800]))?) > 0.05);
    Ok(())
}

#[path = "../../tests/fixtures/readonly.rs"]
mod readonly;

#[test]
fn readonly_snapshots_are_not_writes() -> Result<()> {
    let bundle = readonly::bundle(pact::load_bundle(Path::new(SYNTH))?, "filter/res");
    let mut inst = pact::shared_engine()?
        .compile_bundle(&bundle)?
        .instantiate(48000., 128, None, None)?;
    assert_eq!(
        serde_json::to_value(inst.manifest())?,
        serde_json::to_value(&bundle.manifest)?
    );
    let p = &bundle.manifest.params[1];
    assert!(p.readonly);
    let legacy = json!({&p.key:0.75, p.id.to_string():0.8,"filter/cutoff":800.});
    pact::apply_bundle_and_spec_state(
        &mut inst,
        &bundle,
        Some(&json!({"params":{&p.key:0.6}})),
        Some(&legacy),
    )?;
    assert_eq!(inst.get_param(p.id)?, 0.25);
    assert_eq!(inst.get_param(bundle.manifest.params[0].id)?, 800.);
    assert!(inst.get_state()?["params"].get(&p.key).is_none());
    assert!(inst.set_state(&json!({"params":{&p.key:0.7}})).is_err());
    Ok(())
}

#[test]
fn readonly_sibling_survives_edit_undo_tool_and_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let song = dir.path().join("music.phlp");
    let file = dir.path().join("acid.pact");
    let bundle = readonly::bundle(pact::load_bundle(Path::new(SYNTH))?, "filter/res");
    std::fs::write(&file, serde_json::to_vec(&bundle)?)?;
    let mut desk = Desk::default();
    let new = desk.request(&json!({"op":"new","path":song,"bpm":120}), false)?;
    let added = desk.request(
        &json!({"op":"add_track","token":tok(&new),"kind":"instrument","pact_file":file}),
        false,
    )?;
    let track = added["id"].as_str().unwrap().to_owned();
    let check = |v: &Value| {
        let node = &v["score"]["instruments"][&track];
        for params in [&node["params"], &node["state"]["params"]] {
            assert!(params.get("filter/cutoff").is_some());
            assert!(params.get("filter/res").is_none());
        }
    };
    check(&added);
    let view = play_a_note(&mut desk, added, &track)?;
    let hear = |d: &Desk, v: &Value| d.preview(tok(v), &json!([0, 12000]));
    let original = hear(&desk, &view)?;
    assert!(rms(&original) > 0.001);
    let history = json!({"op":"edit_history","token":tok(&view)});
    let before = desk.request(&history, false)?;
    let bytes = std::fs::read(&song)?;
    for patch in [
        json!({"params":{"filter/res":0.8,"filter/cutoff":900.}}),
        json!({"params":{bundle.manifest.params[1].id.to_string():true}}),
        json!({"state":{"params":{"filter/res":0.5}}}),
        json!({"state":{"params":{"filter/res":true}}}),
    ] {
        let mut cmd = patch;
        cmd["op"] = json!("plugin_set");
        cmd["token"] = view["token"].clone();
        cmd["track"] = json!(track);
        let err = desk.request(&cmd, false).unwrap_err();
        assert!(format!("{err:#}").contains("read-only"), "{err:#}");
        assert_eq!(bytes, std::fs::read(&song)?);
        assert_eq!(before, desk.request(&history, false)?);
    }
    for path in [
        json!(["instruments", track, "params", "filter/res"]),
        json!(["instruments", track, "state", "params", "filter/res"]),
    ] {
        let raw = json!({"op":"arrange","token":tok(&view),"edits":[{"path":path,"value":0.75}]});
        let err = desk.request(&raw, false).unwrap_err();
        assert!(format!("{err:#}").contains("read-only"), "{err:#}");
        assert_eq!(bytes, std::fs::read(&song)?);
        assert_eq!(before, desk.request(&history, false)?);
    }
    let edited = desk.request(&json!({"op":"plugin_set","track":track,"token":tok(&view),"params":{"filter/cutoff":1800.}}),false)?;
    check(&edited);
    let sound = hear(&desk, &edited)?;
    assert_ne!(original, sound);
    let reverse = |d: &mut Desk, v: &Value| {
        d.request(
            &json!({"op":"reverse_edit","target":tok(v),"token":tok(v)}),
            false,
        )
    };
    let undo = reverse(&mut desk, &edited)?;
    assert_eq!(original, hear(&desk, &undo)?);
    let redo = reverse(&mut desk, &undo)?;
    assert_eq!(sound, hear(&desk, &redo)?);
    let tool = desk.request(&json!({"op":"plugin_tool","track":track,"token":tok(&redo),"tool":"brighten","arguments":{}}),false)?;
    check(&tool);
    let brighter = hear(&desk, &tool)?;
    assert_ne!(sound, brighter);
    let copy = dir.path().join("copy/song.phlp");
    std::fs::create_dir(copy.parent().unwrap())?;
    philoop_music::copy_workspace(&song, &copy)?;
    let mut fresh = Desk::default();
    let open = fresh.request(&json!({"op":"open","path":copy}), false)?;
    check(&open);
    assert_eq!(open["score"], tool["score"]);
    assert_eq!(brighter, hear(&fresh, &open)?);
    Ok(())
}

#[test]
fn readonly_sibling_stays_out_of_writable_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("acid.pact");
    let bundle = readonly::bundle(pact::load_bundle(Path::new(SYNTH))?, "filter/res");
    std::fs::write(&file, serde_json::to_vec(&bundle)?)?;
    let view = json!({"files":{"acid.pact":philoop_agent::hash(&file)?},
        "score":{"instruments":{"acid":{"op":"pact","files":{"bundle":"acid.pact"},
            "params":{"filter/cutoff":900.}}}}});
    let edits = philoop_agent::pact::set_edits(
        &dir.path().canonicalize()?,
        &view,
        &json!({"track":"acid","params":{"filter/cutoff":1200.}}),
    )?;
    let next = philoop_music::project_edits(&view["score"], &edits)?;
    let node = &next["instruments"]["acid"];
    assert_eq!(node["params"]["filter/cutoff"], 1200.);
    philoop_engine::pact::inspect_bundle(&bundle, node.get("state"), node.get("params"))?;
    assert!(node["params"].get("filter/res").is_none());
    Ok(())
}

fn play_a_note(desk: &mut Desk, view: Value, track: &str) -> Result<Value> {
    let clip = desk.request(
        &json!({"op": "add_clip", "token": tok(&view), "track": track, "tick": 0}),
        false,
    )?;
    desk.request(
        &json!({
            "op": "notes",
            "token": tok(&clip),
            "clip": clip["id"],
            "set": {
                "n1": {"tick": 0, "duration": 960, "pitch": 45, "velocity": 110}
            }
        }),
        false,
    )
}

#[test]
fn save_plugin_bakes_tweaked_state_into_user_library_and_reloads_bit_identically() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("UserLibrary");
    let song_a = dir.path().join("SongA").join("a.phlp");
    std::fs::create_dir_all(song_a.parent().unwrap())?;

    let mut desk_a = Desk::default();
    let mut view_a = desk_a.request(&json!({"op": "new", "path": song_a, "bpm": 120}), false)?;
    view_a = desk_a.request(
        &json!({
            "op": "add_track",
            "token": tok(&view_a),
            "kind": "instrument",
            "pact_file": SYNTH,
            "name": "Acid Sub",
        }),
        false,
    )?;
    let ch_a = view_a["id"].as_str().unwrap().to_owned();

    view_a = desk_a.request(
        &json!({
            "op": "plugin_set",
            "token": tok(&view_a),
            "track": ch_a,
            "params": {"filter/cutoff": 3400.0, "tone/drive": 14.0}
        }),
        false,
    )?;
    view_a = play_a_note(&mut desk_a, view_a, &ch_a)?;
    let audio_a = desk_a.preview(tok(&view_a), &json!([0, 24000]))?;
    assert!(rms(&audio_a) > 0.01);

    let saved = desk_a.request(
        &json!({
            "op": "save_plugin",
            "token": tok(&view_a),
            "track": ch_a,
            "name": "Heavy Sub",
            "library_dir": lib_dir,
            "bake_state": true,
        }),
        false,
    )?;
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["name"], "Heavy Sub");
    assert_eq!(saved["baked"], true);
    let saved_path = std::path::PathBuf::from(saved["path"].as_str().unwrap());
    assert!(saved_path.is_file());
    assert_eq!(saved_path.file_name().unwrap(), "heavy-sub.pact");

    let saved_2 = desk_a.request(
        &json!({
            "op": "save_plugin",
            "token": tok(&view_a),
            "track": ch_a,
            "name": "Heavy Sub",
            "library_dir": lib_dir,
            "bake_state": false,
        }),
        false,
    )?;
    let saved_path_2 = std::path::PathBuf::from(saved_2["path"].as_str().unwrap());
    assert_eq!(saved_path_2.file_name().unwrap(), "heavy-sub_2.pact");

    let bundle_baked = philoop_engine::pact::load_bundle(&saved_path)?;
    assert_eq!(bundle_baked.manifest.name, "Heavy Sub");
    assert!(bundle_baked.default_state.is_some());
    assert!(
        (bundle_baked
            .manifest
            .param_by_key("filter/cutoff")
            .unwrap()
            .default
            - 3400.0)
            .abs()
            < 1e-3
    );

    let bundle_clean = philoop_engine::pact::load_bundle(&saved_path_2)?;
    assert!(bundle_clean.default_state.is_none());
    assert!(
        (bundle_clean
            .manifest
            .param_by_key("filter/cutoff")
            .unwrap()
            .default
            - 500.0)
            .abs()
            < 1e-3
    );

    let song_b = dir.path().join("SongB").join("b.phlp");
    std::fs::create_dir_all(song_b.parent().unwrap())?;
    let mut desk_b = Desk::default();
    let mut view_b = desk_b.request(&json!({"op": "new", "path": song_b, "bpm": 120}), false)?;
    view_b = desk_b.request(
        &json!({
            "op": "add_track",
            "token": tok(&view_b),
            "kind": "instrument",
            "pact_file": saved_path,
        }),
        false,
    )?;
    let ch_b = view_b["id"].as_str().unwrap().to_owned();
    assert_eq!(ch_b, "heavy-sub");
    let info_b = desk_b.request(
        &json!({"op": "plugin_inspect", "token": tok(&view_b), "track": ch_b}),
        false,
    )?;
    assert_eq!(info_b["manifest"]["name"], "Heavy Sub");
    assert!((info_b["params"]["filter/cutoff"]["value"].as_f64().unwrap() - 3400.0).abs() < 1e-3);
    assert!((info_b["params"]["tone/drive"]["value"].as_f64().unwrap() - 14.0).abs() < 1e-3);
    let controls = desk_b.request(&json!({"op":"parameters","track":ch_b}), false)?;
    let cutoff = &controls["parameters"]["instrument/filter/cutoff"];
    assert_eq!(cutoff["base"], info_b["params"]["filter/cutoff"]["value"]);
    assert_eq!(cutoff["default"], cutoff["base"]);

    view_b = play_a_note(&mut desk_b, view_b, &ch_b)?;
    let audio_b = desk_b.preview(tok(&view_b), &json!([0, 24000]))?;
    assert_eq!(
        audio_a, audio_b,
        "baked User Library PACT instrument must render bit-identically in a fresh song"
    );

    let export_base = dir.path().join("Exports").join("shared-sub");
    let exp = desk_a.request(
        &json!({
            "op": "save_plugin",
            "token": tok(&view_a),
            "track": ch_a,
            "path": export_base,
        }),
        false,
    )?;
    let exp_path = std::path::PathBuf::from(exp["path"].as_str().unwrap());
    assert_eq!(exp_path.extension().unwrap(), "pact");
    assert!(exp_path.is_file());
    assert!(desk_a
        .request(
            &json!({
                "op": "save_plugin",
                "token": tok(&view_a),
                "track": ch_a,
                "path": exp_path,
            }),
            false,
        )
        .is_err());
    Ok(())
}

fn preset_song(path: &std::path::Path) -> Result<(Desk, Value)> {
    let mut desk = Desk::default();
    let new = desk.request(&json!({"op":"new","path":path}), false)?;
    let track=desk.request(&json!({"op":"add_track","token":tok(&new),"kind":"instrument","name":"Acid Sub","pact_file":SYNTH}),false)?;
    Ok((desk, track))
}

#[test]
fn preset_publication_races() -> Result<()> {
    use std::sync::Barrier;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("song.phlp");
    let (_, track) = preset_song(&path)?;
    let mut failures = [0; 2];
    for (mode, field) in ["library_dir", "path"].into_iter().enumerate() {
        for i in 0..8 {
            let dest = dir.path().join(format!("trial-{mode}-{i}.pact"));
            let barrier = Barrier::new(3);
            let writers=["Heavy Sub","HEAVY SUB","heavy sub"].map(|name|json!({"op":"save_plugin","track":track["id"],"name":name,field:dest,"bake_state":false}));
            let results = std::thread::scope(|scope| {
                let threads = writers.each_ref().map(|cmd| {
                    let path = &path;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let mut desk = Desk::default();
                        desk.request(&json!({"op":"open","path":path}), false)
                            .unwrap();
                        barrier.wait();
                        desk.request(cmd, false)
                    })
                });
                threads.map(|t| t.join().unwrap())
            });
            let mut wrong =
                results.iter().filter(|r| r.is_ok()).count() != if mode == 0 { 3 } else { 1 };
            for (cmd, result) in writers.iter().zip(results) {
                if let Ok(saved) = result {
                    let payload: Value =
                        serde_json::from_slice(&std::fs::read(saved["path"].as_str().unwrap())?)?;
                    wrong |= payload["manifest"]["name"] != cmd["name"];
                }
            }
            failures[mode] += usize::from(wrong);
        }
    }
    assert_eq!(failures, [0, 0], "library and explicit path race losses");
    Ok(())
}

#[test]
fn preset_protects_working_saved_and_retained_inputs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let song = dir.path().join("song.phlp");
    let (mut cli, track) = preset_song(&song)?;
    let id = track["id"].clone();
    let played = play_a_note(&mut cli, track, id.as_str().unwrap())?;
    let pcm = cli.preview(tok(&played), &json!([0, 24000]))?;
    let mut desktop = Desk::default();
    desktop.request(
        &json!({"op":"open","path":song,"work_root":dir.path().join("work")}),
        true,
    )?;
    let pin = "Plugins/acid-sub.pact";
    let working = desktop.path()?.parent().unwrap().to_owned();
    let saved = dir.path();
    let reject = |desk: &mut Desk, root: &std::path::Path, desktop: bool| -> Result<()> {
        let original = std::fs::read(root.join(pin))?;
        for path in [
            root.join(pin),
            root.join("Plugins/../Plugins/acid-sub.pact"),
        ] {
            assert!(desk.request(&json!({"op":"save_plugin","track":id,"name":"Changed","overwrite":true,"path":path}),desktop).is_err());
            assert_eq!(std::fs::read(root.join(pin))?, original);
        }
        Ok(())
    };
    reject(&mut desktop, saved, true)?;
    reject(&mut desktop, &working, true)?;
    let export = dir.path().join("independent.pact");
    let save = json!({"op":"save_plugin","track":id,"overwrite":true,"path":export});
    desktop.request(&save, true)?;
    let moved = dir.path().join("moved.phlp");
    std::fs::rename(&song, &moved)?;
    reject(&mut desktop, &working, true)?;
    desktop.request(&save, true)?;
    std::fs::write(&song, b"unknown song")?;
    assert!(desktop.request(&save, true).is_err());
    std::fs::remove_file(&song)?;
    std::fs::rename(&moved, &song)?;
    reject(&mut cli, saved, false)?;
    let fresh = cli.request(&json!({"op":"open","path":song}), false)?;
    assert_eq!(pcm, cli.preview(tok(&fresh), &json!([0, 24000]))?);
    let changed = cli.request(
        &json!({"op":"instrument","track":id,"token":tok(&fresh),"pact_file":WARM_SUB}),
        false,
    )?;
    assert!(changed["files"].get(pin).is_none());
    reject(&mut cli, saved, false)?;
    let undo = cli.request(
        &json!({"op":"undo","token":tok(&changed),"checked":fresh["digest"]}),
        false,
    )?;
    assert_eq!(pcm, cli.preview(tok(&undo), &json!([0, 24000]))?);
    Ok(())
}

#[test]
fn preset_archive_markers_precede_directory_creation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut desk, track) = preset_song(&dir.path().join("song.phlp"))?;
    for marker in [".philoop", "marked"] {
        let root = dir.path().join(marker);
        std::fs::create_dir(&root)?;
        if marker == "marked" {
            std::fs::write(root.join(".philoop.lock"), "")?;
        }
        for field in ["library_dir", "path"] {
            assert!(desk
                .request(
                    &json!({"op":"save_plugin","track":track["id"],field:root.join("missing/new")}),
                    false
                )
                .is_err());
            assert!(!root.join("missing").exists());
        }
    }
    Ok(())
}
