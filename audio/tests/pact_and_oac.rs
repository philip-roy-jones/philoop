use anyhow::{bail, Result};
use philoop_engine::{
    batch, oac, pact,
    plugin::{
        AudioPortInfo, ParamInfo, PluginCapabilities, PluginCategory as NativeCategory,
        PluginDescriptor, PluginFormat,
    },
    session::{Edit, Output, Session, Stop},
};
use serde_json::json;
use std::{fs, path::Path};

const TEST_SYNTH: &str = r#"
plugin "Parity Synth" {
    id: "org.pact.test.parity-synth",
    kind: instrument,
    voices: 4,
}

param cutoff: hz = 1600.0 (40.0..18000.0, log, group: "Filter")
param rel:    ms = 40.0   (5.0..1000.0, log, group: "Env")

voice {
    let phase: f32 = 0.0;
    let env: Adsr;
    let filt: Svf;

    fn render(note: Note) -> (f32, f32) {
        let dt = note.hz * inv_sample_rate;
        phase = wrap(phase + dt);
        let osc = saw_blep(phase, dt) * 0.6 + sine(phase * 0.5) * 0.3;
        let g = env.tick(note.gate, 4.0, 20.0, 0.8, rel);
        let y = filt.lowpass(osc, cutoff, 0.2) * g * note.velocity * 0.5;
        (y, y)
    }
}
"#;

const TEST_FX: &str = r#"
plugin "Parity Sat" {
    id: "org.pact.test.parity-sat",
    kind: effect,
}

param drive: db = 6.0 (0.0..24.0, group: "Drive")

fn process(l: f32, r: f32) -> (f32, f32) {
    let g = db_to_lin(drive);
    (tanh(l * g), tanh(r * g))
}
"#;

#[test]
fn pact_session_and_batch_are_bit_identical_for_instrument_plus_effect() -> Result<()> {
    let synth_out = pact_lang::compile(TEST_SYNTH).expect("compile synth");
    let fx_out = pact_lang::compile(TEST_FX).expect("compile fx");

    let dir = tempfile::tempdir()?;
    let proj_dir = dir.path().join("song");
    let plugins_dir = proj_dir.join("Plugins");
    let store_dir = dir.path().join("store");
    fs::create_dir_all(&plugins_dir)?;

    let synth_path = plugins_dir.join("parity-synth.pact");
    let fx_path = plugins_dir.join("parity-sat.pact");
    fs::write(&synth_path, serde_json::to_vec(&synth_out.bundle)?)?;
    fs::write(&fx_path, serde_json::to_vec(&fx_out.bundle)?)?;

    let rate = 48_000u32;
    let frames = 2048usize;
    let raw_events = json!([
        {"frame": 32,  "midi": [144, 48, 110], "note_id": "n1"},
        {"frame": 160, "midi": [144, 55, 95],  "note_id": "n2"},
        {"frame": 900, "midi": [128, 48, 0],   "note_id": "n1"},
        {"frame": 1100,"midi": [128, 55, 0],   "note_id": "n2"}
    ]);

    let project = json!({
        "format": "philoop.graph/1",
        "rate": rate,
        "frames": frames,
        "output": "fx",
        "nodes": {
            "synth": {
                "op": "pact",
                "files": {"bundle": "Plugins/parity-synth.pact"},
                "params": {"filter/cutoff": 2400.0},
                "events": raw_events,
            },
            "fx": {
                "op": "pact",
                "files": {"bundle": "Plugins/parity-sat.pact"},
                "inputs": {"audio": "synth"},
                "params": {"drive/drive": 8.0},
            }
        }
    });
    let (rendered, _) = batch::local::run(
        &json!({
            "action": "render",
            "project": project,
            "root": proj_dir,
            "store": store_dir,
            "targets": ["fx"],
        }),
        |_| bail!("unexpected kernel"),
    )?;
    let manifest = Path::new(rendered["manifest"].as_str().unwrap());
    let batch_audio = batch::local::audio(manifest, "fx", [0, frames])?;
    assert_eq!(batch_audio.channels, 2);
    for target in ["synth", "fx"] {
        for start in [0, 351] {
            let (_, clips) = batch::local::run(
                &json!({
                    "action":"preview","fresh":true,"project":project,"root":proj_dir,
                    "store":store_dir,"targets":[target],"windows":[[start,start+128]]
                }),
                |_| bail!("unexpected kernel"),
            )?;
            assert_eq!(
                clips[target].data,
                batch::local::audio(manifest, target, [start, start + 128])?.data
            );
        }
    }

    let stop = Stop::default();
    let epoch = stop.epoch();
    let mut session = Session::with_stop(rate, 128, Output::Manual, stop)?;
    let synth_bundle = pact::load_bundle(&synth_path)?;
    let fx_bundle = pact::load_bundle(&fx_path)?;
    let timeline = pact::parse_midi_events(&raw_events)?;

    let inst = pact::PactInstrument::open(
        &synth_bundle,
        rate,
        timeline,
        None,
        Some(&json!({"filter/cutoff": 2400.0})),
        pact::HostInfo::default(),
    )?;
    let fx = pact::PactEffect::open(
        &fx_bundle,
        rate,
        None,
        Some(&json!({"drive/drive": 8.0})),
        pact::HostInfo::default(),
        false,
    )?;

    session.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.0, 1.0],
            },
            Edit::Insert {
                id: 1,
                effect: Box::new(fx),
            },
            Edit::Bus {
                id: 2,
                parent: Some(1),
                level: [1.0, 1.0],
            },
            Edit::Insert {
                id: 2,
                effect: Box::new(inst),
            },
        ],
    )?;
    session.play(epoch, vec![[0, frames as u64]], false)?;

    let mut session_frames = Vec::with_capacity(frames);
    while session_frames.len() < frames {
        let want = (frames - session_frames.len()).min(128);
        session_frames.extend(session.pull(want)?);
    }

    let peak = session_frames
        .iter()
        .flatten()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(peak > 0.1, "expected audible synth output, peak={peak}");
    for (i, pair) in session_frames.iter().enumerate() {
        assert_eq!(
            pair[0].to_bits(),
            batch_audio.row(0)[i].to_bits(),
            "left channel mismatch at frame {i}"
        );
        assert_eq!(
            pair[1].to_bits(),
            batch_audio.row(1)[i].to_bits(),
            "right channel mismatch at frame {i}"
        );
    }

    session.play_from(epoch, vec![[0, frames as u64]], false, 0, 600)?;
    let struck = session.pull(512)?;
    let peak = struck
        .iter()
        .flatten()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(peak > 0.1, "the chord sounding at frame 600 stayed silent");

    session.submit(
        1,
        2,
        vec![Edit::Control {
            id: 1,
            name: "drive/drive".into(),
            value: 20.0,
            ramp: 0,
        }],
    )?;
    session.play(epoch, vec![[0, 512]], false)?;
    let driven = session.pull(256)?;
    assert_ne!(
        driven[100][0].to_bits(),
        session_frames[100][0].to_bits(),
        "live Control ride must change PACT output"
    );
    Ok(())
}

const TEMPO_SYNTH: &str = r#"
plugin "Tempo Synth" {
    id: "org.pact.test.tempo-synth",
    kind: instrument,
    voices: 2,
}

voice {
    fn render(note: Note) -> (f32, f32) {
        let y = note.gate * tempo / 1000.0;
        (y, y)
    }
}
"#;

const TEMPO_FX: &str = r#"
plugin "Tempo Fx" {
    id: "org.pact.test.tempo-fx",
    kind: effect,
}

fn process(l: f32, r: f32) -> (f32, f32) {
    let g = tempo / 240.0;
    (l * g, r * g)
}
"#;

#[test]
fn pact_plugins_hear_each_tempo_from_its_frame_live_and_offline() -> Result<()> {
    let synth_out = pact_lang::compile(TEMPO_SYNTH).expect("compile synth");
    let fx_out = pact_lang::compile(TEMPO_FX).expect("compile fx");
    let dir = tempfile::tempdir()?;
    let proj_dir = dir.path().join("song");
    let plugins_dir = proj_dir.join("Plugins");
    let store_dir = dir.path().join("store");
    fs::create_dir_all(&plugins_dir)?;
    let synth_path = plugins_dir.join("tempo-synth.pact");
    let fx_path = plugins_dir.join("tempo-fx.pact");
    fs::write(&synth_path, serde_json::to_vec(&synth_out.bundle)?)?;
    fs::write(&fx_path, serde_json::to_vec(&fx_out.bundle)?)?;
    let rate = 48_000u32;
    let frames = 512usize;
    let tempo = json!([
        [0, 80.0, 0.0],
        [100, 150.0, 100.0 * 80.0 / (60.0 * 48_000.0)],
        [
            300,
            100.0,
            (100.0 * 80.0 + 200.0 * 150.0) / (60.0 * 48_000.0)
        ]
    ]);
    let raw_events = json!([
        {"frame": 50,  "midi": [144, 60, 100], "note_id": "n"},
        {"frame": 400, "midi": [128, 60, 0],   "note_id": "n"}
    ]);
    let project = json!({
        "format": "philoop.graph/1",
        "rate": rate,
        "frames": frames,
        "output": "fx",
        "nodes": {
            "synth": {
                "op": "pact",
                "files": {"bundle": "Plugins/tempo-synth.pact"},
                "events": raw_events,
                "tempo": tempo,
            },
            "fx": {
                "op": "pact",
                "files": {"bundle": "Plugins/tempo-fx.pact"},
                "inputs": {"audio": "synth"},
                "tempo": tempo,
            }
        }
    });
    let (rendered, _) = batch::local::run(
        &json!({
            "action": "render",
            "project": project,
            "root": proj_dir,
            "store": store_dir,
            "targets": ["fx"],
        }),
        |_| bail!("unexpected kernel"),
    )?;
    let manifest = Path::new(rendered["manifest"].as_str().unwrap());
    let batch_audio = batch::local::audio(manifest, "fx", [0, frames])?;

    let stop = Stop::default();
    let epoch = stop.epoch();
    let mut session = Session::with_stop(rate, 128, Output::Manual, stop)?;
    let map = pact::HostInfo {
        time: pact::Tempo::read(Some(&tempo), None)?,
        ..pact::HostInfo::default()
    };
    let inst = pact::PactInstrument::open(
        &pact::load_bundle(&synth_path)?,
        rate,
        pact::parse_midi_events(&raw_events)?,
        None,
        None,
        map.clone(),
    )?;
    let fx = pact::PactEffect::open(&pact::load_bundle(&fx_path)?, rate, None, None, map, false)?;
    session.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.0, 1.0],
            },
            Edit::Insert {
                id: 1,
                effect: Box::new(fx),
            },
            Edit::Bus {
                id: 2,
                parent: Some(1),
                level: [1.0, 1.0],
            },
            Edit::Insert {
                id: 2,
                effect: Box::new(inst),
            },
        ],
    )?;
    session.play(epoch, vec![[0, frames as u64]], false)?;
    let live = session.pull(frames)?;
    let heard = |bpm: f32| (bpm / 1000.) * (bpm / 240.);
    for (frame, bpm) in [(99, 80.), (100, 150.), (299, 150.), (300, 100.)] {
        assert_eq!(live[frame], [heard(bpm); 2], "frame {frame}");
    }
    assert_eq!(live[49], [0.; 2]);
    for (i, pair) in live.iter().enumerate() {
        assert_eq!(
            pair[0].to_bits(),
            batch_audio.row(0)[i].to_bits(),
            "left {i}"
        );
        assert_eq!(
            pair[1].to_bits(),
            batch_audio.row(1)[i].to_bits(),
            "right {i}"
        );
    }
    assert_eq!(pact::Tempo::read(None, None)?, pact::Tempo::constant(120.0));
    for bad in [
        json!([[10, 120.0, 0.0]]),
        json!([[0, 120.0, 0.0], [0, 0.0, 0.0]]),
        json!([[0, 90.0, 0.0], [50, 100.0, 0.1], [20, 80.0, 0.2]]),
    ] {
        assert!(pact::Tempo::read(Some(&bad), None).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn a_jump_ends_held_notes_and_strikes_the_ones_sounding_where_it_lands() -> Result<()> {
    let synth = pact_lang::compile(TEST_SYNTH).expect("compile synth");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("parity-synth.pact");
    fs::write(&path, serde_json::to_vec(&synth.bundle)?)?;
    let bundle = pact::load_bundle(&path)?;
    let rate = 48_000u32;
    let events = json!([
        {"frame": 32,  "midi": [144, 48, 110], "note_id": "n1"},
        {"frame": 160, "midi": [144, 55, 95],  "note_id": "n2"},
        {"frame": 900, "midi": [128, 48, 0],   "note_id": "n1"},
        {"frame": 1100,"midi": [128, 55, 0],   "note_id": "n2"}
    ]);
    let open = || -> Result<(Session, u64)> {
        let stop = Stop::default();
        let epoch = stop.epoch();
        let mut s = Session::with_stop(rate, 128, Output::Manual, stop)?;
        let timeline = pact::parse_midi_events(&events)?;
        let inst = pact::PactInstrument::open(
            &bundle,
            rate,
            timeline,
            None,
            None,
            pact::HostInfo::default(),
        )?;
        s.submit(
            0,
            1,
            vec![
                Edit::Bus {
                    id: 1,
                    parent: None,
                    level: [1.0, 1.0],
                },
                Edit::Insert {
                    id: 1,
                    effect: Box::new(inst),
                },
            ],
        )?;
        Ok((s, epoch))
    };
    let loudest = |pcm: Vec<[f32; 2]>| pcm.iter().flatten().fold(0f32, |m, x| m.max(x.abs()));
    let route = vec![[0, 96000]];
    let (mut s, epoch) = open()?;
    s.play(epoch, route.clone(), false)?;
    assert!(loudest(s.pull(400)?) > 0.1);
    s.jump_from(epoch, route.clone(), false, 0, 1200)?;
    s.pull(4800)?;
    let after = loudest(s.pull(1024)?);
    assert!(after < 1e-3, "a held note hangs: {after}");
    let (mut s, epoch) = open()?;
    s.play(epoch, route.clone(), false)?;
    assert_eq!(loudest(s.pull(16)?), 0.);
    s.jump_from(epoch, route, false, 0, 500)?;
    let struck = loudest(s.pull(512)?);
    assert!(
        struck > 0.1,
        "a note crossing the new position stays silent: {struck}"
    );
    Ok(())
}

#[test]
fn oac_bridges_native_clap_and_vst3_descriptors_into_validated_views() -> Result<()> {
    let desc = PluginDescriptor {
        format: PluginFormat::Vst3,
        id: "com.xfer.serum".into(),
        name: "Serum".into(),
        vendor: "Xfer Records".into(),
        version: "1.368".into(),
        index: 0,
        count: 1,
        category: NativeCategory::Instrument,
        capabilities: PluginCapabilities {
            is_instrument: true,
            is_effect: false,
            has_params: true,
            param_count: 3,
            has_state: true,
            has_presets: false,
            has_gui: true,
            supports_note_input: true,
            audio_inputs: 0,
            audio_outputs: 2,
            latency_samples: 0,
            tail_samples: 0,
            structured_state: false,
            custom_tools: false,
        },
        inputs: 0,
        outputs: 2,
        input_ports: vec![],
        output_ports: vec![AudioPortInfo {
            id: 0,
            name: "Main".into(),
            channels: 2,
            main: true,
        }],
        note_inputs: vec![],
        params: vec![
            ParamInfo {
                id: 10,
                name: "Cutoff".into(),
                module: "Filter".into(),
                unit: "Hz".into(),
                flags: 0,
                min: 0.0,
                max: 1.0,
                default: 0.5,
                value: Some(0.5),
                display: Some("1.20 kHz".into()),
                steps: 0,
                readonly: false,
                automatable: true,
                stepped: false,
                bypass: false,
            },
            ParamInfo {
                id: 11,
                name: "Res".into(),
                module: "Filter".into(),
                unit: "%".into(),
                flags: 0,
                min: 0.0,
                max: 1.0,
                default: 0.2,
                value: Some(0.2),
                display: Some("20%".into()),
                steps: 0,
                readonly: false,
                automatable: true,
                stepped: false,
                bypass: false,
            },
            ParamInfo {
                id: 12,
                name: "Bypass".into(),
                module: "".into(),
                unit: "".into(),
                flags: 0,
                min: 0.0,
                max: 1.0,
                default: 0.0,
                value: Some(0.0),
                display: Some("Off".into()),
                steps: 1,
                readonly: false,
                automatable: true,
                stepped: true,
                bypass: true,
            },
        ],
        presets: vec![],
        path: None,
        binary_sha256: None,
    };

    let manifest = oac::manifest_from_plugin(&desc);
    manifest.validate().expect("OAC manifest valid");
    assert_eq!(manifest.params.len(), 3);
    assert!(manifest.param_by_key("filter/cutoff").is_some());
    assert!(manifest.param_by_key("filter/res").is_some());
    assert!(manifest.param_by_key("bypass").is_some());

    let view = oac::auto_view(&manifest);
    oac::validate_view(&manifest, &view)?;
    Ok(())
}

fn visit_synth(events: serde_json::Value) -> Result<(Session, u64)> {
    let bundle = pact_lang::compile(TEST_SYNTH).unwrap().bundle;
    let stop = Stop::default();
    let epoch = stop.epoch();
    let mut s = Session::with_stop(48000, 128, Output::Manual, stop)?;
    let inst = pact::PactInstrument::open(
        &bundle,
        48000,
        pact::parse_midi_events(&events)?,
        None,
        None,
        pact::HostInfo::default(),
    )?;
    s.submit(
        0,
        1,
        vec![
            Edit::Bus {
                id: 1,
                parent: None,
                level: [1.; 2],
            },
            Edit::Insert {
                id: 1,
                effect: Box::new(inst),
            },
        ],
    )?;
    Ok((s, epoch))
}

#[test]
fn selection_tail_follows_the_last_frame_exactly() -> Result<()> {
    let start = json!({"frame":0,"midi":[144,60,112]});
    let (mut reference, e) = visit_synth(json!([start,{"frame":100,"midi":[128,60,0]}]))?;
    reference.play(e, vec![[0, 4096]], false)?;
    let (mut selection, e) = visit_synth(json!([start]))?;
    selection.play_out(e, vec![[0, 100]], 0)?;
    let expected = reference.pull(2048)?;
    let heard = selection.pull(2048)?;
    assert_eq!(heard.iter().zip(expected).position(|(a, b)| *a != b), None);
    Ok(())
}

#[test]
fn loop_never_triggers_a_note_beyond_its_end() -> Result<()> {
    let (mut s, e) = visit_synth(json!([{"frame":105,"midi":[144,60,112]}]))?;
    s.play(e, vec![[0, 100]], true)?;
    assert!(s.pull(900)?.iter().all(|x| *x == [0.; 2]));
    Ok(())
}

#[test]
fn pact_preset_recall_starts_from_wrapper_and_baked_defaults_then_applies_the_patch() -> Result<()>
{
    let mut bundle = pact_lang::compile(TEST_SYNTH).unwrap().bundle;
    let cutoff = "filter/cutoff";
    let release = "env/rel";
    bundle
        .manifest
        .params
        .iter_mut()
        .find(|p| p.key == release)
        .unwrap()
        .default = 100.;
    bundle.default_state = Some(json!({"params":{cutoff:240.}}));
    let (default_state, defaults) = pact::recall_preset(&bundle, None)?;
    assert_eq!(json!(defaults), json!({cutoff:240.,release:100.}));
    assert_eq!(default_state["params"], json!(defaults));
    let patch: pact::spec::Preset = serde_json::from_value(json!({
        "id":"key", "name":"Key", "state":{"params":{cutoff:1200.}}, "params":{cutoff:3600.}
    }))?;
    let (state, params) = pact::recall_preset(&bundle, Some(&patch))?;
    assert_eq!(json!(params), json!({cutoff:3600.,release:100.}));
    let alias = bundle
        .manifest
        .param_by_key(release)
        .unwrap()
        .id
        .to_string();
    let captured = pact::capture_preset(&bundle, Some(&state), Some(&json!({alias:80.})), patch)?;
    assert_eq!(captured.params[release], 80.);
    assert_eq!(captured.params[cutoff], 3600.);
    assert_eq!(
        captured.state.as_ref().unwrap()["params"],
        json!(captured.params)
    );
    bundle.default_state = None;
    let (recalled, values) = pact::recall_preset(&bundle, Some(&captured))?;
    assert_eq!(recalled, captured.state.unwrap());
    assert_eq!(json!(values), json!(captured.params));
    Ok(())
}

#[test]
fn preset_capture_repairs_only_exact_float_endpoint_readbacks() -> Result<()> {
    let bundle = pact_lang::compile(
        r#"
plugin "Width" {id:"org.pact.test.width",kind:effect}
param width: pct = 0.5 (-0.8..0.8)
fn process(l: f32, r: f32) -> (f32, f32) { (l * width, r * width) }
"#,
    )
    .unwrap()
    .bundle;
    let metadata = pact::spec::Preset {
        id: "edge".into(),
        name: "Edge".into(),
        ..Default::default()
    };
    for bound in [-0.8, 0.8] {
        let readback = f64::from(bound as f32);
        assert_ne!(readback, bound);
        let params = json!({"width":readback});
        let state = json!({"params":params});
        let captured =
            pact::capture_preset(&bundle, Some(&state), Some(&params), metadata.clone())?;
        assert_eq!(captured.params["width"], bound);
        assert_eq!(captured.state.as_ref().unwrap()["params"]["width"], bound);
        let (recalled, controls) = pact::recall_preset(&bundle, Some(&captured))?;
        assert_eq!(controls["width"], bound);
        assert_eq!(recalled["params"]["width"], bound);
        let mut requested = metadata.clone();
        requested.params.insert("width".into(), readback);
        assert!(pact::recall_preset(&bundle, Some(&requested)).is_err());
        requested.params.clear();
        requested.state = Some(state);
        assert!(pact::recall_preset(&bundle, Some(&requested)).is_err());
        let invalid = json!({"width":bound * 1.000000001});
        assert!(pact::capture_preset(&bundle, None, Some(&invalid), metadata.clone()).is_err());
    }
    Ok(())
}

#[test]
fn live_preset_selection_tracks_manual_edits_and_ignores_playback_automation() -> Result<()> {
    use pact::presets::{PresetAction, PresetSession};
    use pact::spec::{Event, Transport};

    let source =
        format!("{TEST_FX}\ntool \"soften\" (\"Reduce drive\") {{ drive = drive * 0.5; }}");
    let mut bundle = pact_lang::compile(&source).unwrap().bundle;
    bundle.presets.push(serde_json::from_value(json!({
        "id":"warm", "name":"Warm", "params":{"drive/drive":8.0}
    }))?);
    let id = bundle.manifest.param_by_key("drive/drive").unwrap().id;
    let dir = tempfile::tempdir()?;
    let mut session = PresetSession::with_library(
        pact::shared_engine()?,
        &bundle,
        pact::library::PresetLibrary::new(dir.path()),
        48_000.,
        64,
    )?;
    assert!(session.instance().preset_selection().is_none());
    let load = PresetAction::LoadId("factory:warm".into());
    session.perform(load.clone())?;
    let clean = session.selection().unwrap().clone();
    assert!(!clean.modified);
    assert!(session.set_param("missing", 2.).is_err());
    assert!(session
        .instance()
        .invoke_tool("absent", &json!({}))
        .is_err());
    assert!(session
        .instance()
        .set_state(&json!({"params":{"missing":2.}}))
        .is_err());
    session.instance().process(
        &[&[0.; 8], &[0.; 8]],
        &mut [&mut [0.; 8], &mut [0.; 8]],
        8,
        &[Event::ParamChange {
            frame: 0,
            id,
            value: 10.,
        }],
        &Transport::default(),
    )?;
    assert_eq!(session.instance().get_param(id)?, 10.);
    assert_eq!(session.selection(), Some(&clean));
    session.instance().set_param(id, 2.)?;
    assert!(session.selection().unwrap().modified);
    session.perform(load.clone())?;
    assert_eq!(session.selection(), Some(&clean));
    session
        .instance()
        .set_state(&json!({"params":{"drive/drive":4.}}))?;
    assert!(session.selection().unwrap().modified);
    session.perform(load)?;
    assert_eq!(session.selection(), Some(&clean));
    session.instance().invoke_tool("soften", &json!({}))?;
    assert_eq!(session.instance().get_param(id)?, 4.);
    assert!(session.selection().unwrap().modified);
    Ok(())
}

#[test]
fn malformed_preset_states_cannot_bypass_validation_on_cached_cores() -> Result<()> {
    let mut bundle = pact_lang::compile(TEST_FX).unwrap().bundle;
    let engine = pact::shared_engine()?;
    engine.compile_bundle(&bundle)?;
    let preset = pact::spec::Preset {
        id: "soft".into(),
        name: "Soft".into(),
        ..Default::default()
    };
    for state in [
        json!({"custom":true}),
        json!({"params":[]}),
        json!({"params":{"unknown":0.}}),
        json!({"params":{"drive/drive":100.}}),
        json!({"params":{"drive/drive":"loud"}}),
    ] {
        let mut bad = preset.clone();
        bad.state = Some(state);
        assert!(pact::recall_preset(&bundle, Some(&bad)).is_err());
        bundle.presets.push(bad);
        assert!(engine.compile_bundle(&bundle).is_err());
        bundle.presets.clear();
    }
    for params in [json!([]), json!({"drive/drive":25.}), json!({"missing":0.})] {
        assert!(pact::capture_preset(&bundle, None, Some(&params), preset.clone()).is_err());
    }
    engine.compile_bundle(&bundle)?;
    Ok(())
}

#[test]
fn saved_pact_defaults_match_live_then_score_then_explicit() -> Result<()> {
    let mut bundle = pact_lang::compile(TEST_SYNTH).unwrap().bundle;
    let key = "filter/cutoff";
    bundle.default_state = Some(json!({"params":{key:240.}}));
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("test.pact"), serde_json::to_vec(&bundle)?)?;
    let events = json!([{"frame":0,"midi":[144,60,112]}]);
    let mut previous = Vec::new();
    for (state, params) in [
        (json!({}), json!({})),
        (json!({"params":{key:1200.}}), json!({})),
        (json!({"params":{key:1200.}}), json!({key:3600.})),
    ] {
        let project = json!({"format":"philoop.graph/1","rate":48000,"frames":512,"output":"s","nodes":{"s":{"op":"pact","files":{"bundle":"test.pact"},"events":events,"state":state,"params":params}}});
        let (reply, _) = batch::local::run(
            &json!({"action":"render","project":project,"root":dir.path(),"store":dir.path().join("store"),"targets":["s"]}),
            |_| bail!("unexpected kernel"),
        )?;
        let audio = batch::local::audio(
            Path::new(reply["manifest"].as_str().unwrap()),
            "s",
            [0, 512],
        )?;
        let mut inst = pact::PactInstrument::open(
            &bundle,
            48000,
            pact::parse_midi_events(&events)?,
            Some(&state),
            Some(&params),
            pact::HostInfo::default(),
        )?;
        use philoop_engine::session::Effect;
        let live: Vec<_> = (0..512).map(|i| inst.tick(i, [0.; 2])[0]).collect();
        assert_eq!(
            live.iter().zip(audio.row(0)).position(|(a, b)| a != b),
            None
        );
        assert_ne!(live, previous);
        previous = live;
    }
    Ok(())
}
