//! Opt-in playback on the default stereo device. Build philoop-output and
//! set PHILOOP_OUTPUT to its absolute path. With clang++ and wasm-ld on PATH,
//! run cargo test --locked --release -p philoop --bin philoop --features device-bench
//! tests::device::desktop_playback -- --ignored --exact --nocapture.
use super::*;
use anyhow::{ensure, Result};
use philoop_engine::pact::{shared_engine, spec::PluginBundle};
use std::fs;

#[path = "../../../benches/pact/compiler.rs"]
mod compiler;
use compiler::Kernel;

const RATE: u32 = 48_000;
const TRACKS: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum Workload {
    Light,
    Heavy,
    StaticGain,
    EditGain,
}

fn bundle(kind: Kernel) -> Result<Vec<u8>> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    compiler::prepare(&dir, kind)?;
    let bytes = fs::read(compiler::compile(&dir, kind, true, true, true)?)?;
    let core = shared_engine()?.compile(&bytes)?;
    let inst = core.instantiate(f64::from(RATE), 128, None, None)?;
    let plugin =
        PluginBundle::from_wasm(inst.manifest().clone(), &bytes).map_err(anyhow::Error::msg)?;
    Ok(serde_json::to_vec(&plugin)?)
}

fn song(heavy: bool, gain: bool) -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("Plugins"))?;
    let mut files = json!({});
    let mut install = |name: &str, bytes: &[u8]| -> Result<Value> {
        let file = format!("Plugins/{name}.pact");
        let path = dir.path().join(&file);
        fs::write(&path, bytes)?;
        files[&file] = json!(philoop::hash(&path)?);
        Ok(json!({"op":"pact","files":{"bundle":file}}))
    };
    let synth = install("synth", &bundle(Kernel::Synth)?)?;
    let chain: &[Kernel] = if heavy {
        &[Kernel::Drive, Kernel::Convolution, Kernel::Spectral]
    } else {
        &[Kernel::Eq, Kernel::Gain]
    };
    let inserts = chain
        .iter()
        .map(|&kind| install(&format!("{kind:?}"), &bundle(kind)?))
        .collect::<Result<Vec<_>>>()?;
    let mut score = json!({
        "tempo":[[0,120]],"tracks":{"backing":{"mute":true,"gain":0.0}},
        "instruments":{},"effects":{},
        "playlist":{"patterns":{},"placements":{},"markers":{"End":64 * 960}}
    });
    for n in 0..TRACKS {
        let id = format!("track-{n}");
        let mut names = vec![];
        for (i, fx) in inserts.iter().enumerate() {
            let name = format!("fx-{n}-{i}");
            score["effects"][&name] = fx.clone();
            names.push(name);
        }
        if gain && n == 0 {
            score["effects"]["level"] = install(
                "level",
                include_bytes!("../../../tests/fixtures/pact/gain.pact"),
            )?;
            names.push("level".to_owned());
        }
        score["tracks"][&id] = json!({"kind":"instrument","position":n,"name":id,"effects":names});
        score["instruments"][&id] = synth.clone();
    }
    let path = dir.path().join("test.phlp");
    let view = philoop_music::project(
        &path,
        json!({"op":"create","rate":RATE,"score":score,"files":files}),
    )?;
    // SAFETY: Never attach the output device until the muted master has been verified.
    let muted = philoop_music::render(
        &path,
        view["token"].as_str().unwrap(),
        0,
        4096,
        Default::default(),
    )?;
    ensure!(
        muted.iter().all(|x| *x == [0.; 2]),
        "benchmark master must be silent"
    );
    Ok(dir)
}

fn measure(workload: Workload) -> Result<()> {
    let heavy = workload != Workload::Light;
    let gain = matches!(workload, Workload::StaticGain | Workload::EditGain);
    let edits = workload == Workload::EditGain;
    let dir = song(heavy, gain)?;
    let app = Studio::start(
        &Context::default(),
        json!({"op":"open","path":dir.path().join("test.phlp"),"work_root":dir.path().join("Working")}),
        Output::Device,
    )?;
    let mut d = Desktop { app, dir };
    d.wait(|s| s.control.is_some() && s.song.is_some() && !s.opening());
    d.frame(vec![]);
    d.check();
    let before = d.status();
    let start = Instant::now();
    d.space();
    let mut first = None;
    let mut active = [false; TRACKS];
    let mut committed = 0u64;
    let mut ui = Vec::with_capacity(512);
    let mut changes = 0;
    let mut token = before["token"].clone();
    let mut next = start;
    let status = loop {
        let frame = Instant::now();
        d.frame(vec![]);
        ui.push(frame.elapsed().as_nanos() as u64);
        d.check();
        let status = d.status();
        if status["token"] != token {
            changes += 1;
            token = status["token"].clone();
        }
        ensure!(
            status["failed"] == false && status["fault"].is_null(),
            "{status}"
        );
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "playback timeout {status}"
        );
        let played = status["frame"].as_u64().unwrap();
        if status["playing"] == true && played > 0 {
            first.get_or_insert(start.elapsed());
            ensure!(d.app.fl_level_track("backing") == [0.; 2], "master unmuted");
            for (i, seen) in active.iter_mut().enumerate() {
                *seen |= d.app.fl_level_track(&format!("track-{i}"))[0] > 0.;
            }
            if edits
                && committed < 12
                && played >= (committed + 1) * u64::from(RATE) / 2
                && !d.app.pending()
            {
                let gain = if committed.is_multiple_of(2) {
                    0.25
                } else {
                    0.75
                };
                ensure!(
                    d.app
                        .edit(json!({"op":"plugin_set","effect":"level","params":{"gain":gain}})),
                    "gain edit refused"
                );
                committed += 1;
            }
            if played >= 8 * u64::from(RATE) {
                break status;
            }
        }
        next += Duration::from_secs_f64(1. / 60.);
        thread::sleep(next.saturating_duration_since(Instant::now()));
    };
    let elapsed = start.elapsed();
    d.space();
    d.check();
    ensure!(active.iter().all(|x| *x), "missing track signal {active:?}");
    if edits {
        ensure!(
            committed == 12 && changes == committed && !d.app.pending(),
            "finished {changes} of {committed} parameter edits"
        );
    }
    let (request, mut ns) = d.inspect(|s| s.stop_handle().device_timings()).unwrap();
    ensure!(request > 0 && ns.len() >= 3000, "incomplete render trace");
    let (preroll_steps, preroll_ns, max_preroll_ns, first_pcm_ns) =
        d.inspect(|s| s.stop_handle().device_preroll()).unwrap();
    ensure!(
        first_pcm_ns > 0 && preroll_ns <= first_pcm_ns,
        "incomplete first PCM trace"
    );
    let first_ns = ns[0];
    let max_after_first = ns[1..].iter().copied().max().unwrap();
    let over_period = |times: &[u64]| {
        times
            .iter()
            .filter(|&&t| t * u64::from(RATE) > 128_000_000_000)
            .count()
    };
    let over_after_first = over_period(&ns[1..]);
    ns.sort_unstable();
    ui.sort_unstable();
    let quantile = |per_mille: usize| ns[(ns.len() * per_mille).div_ceil(1000) - 1];
    let delta = |key: &str| status[key].as_u64().unwrap() - before[key].as_u64().unwrap();
    println!(
        "{}",
        json!({
            "mode":"device", "heavy":heavy, "tracks":TRACKS, "rate":status["rate"],
            "instances":TRACKS * (if heavy {4} else {3}) + usize::from(gain),
            "gain_edits":committed, "ui_frames":ui.len(), "played_frames":status["frame"],
            "ui_p99_ns":ui[(ui.len()*99).div_ceil(100)-1],
            "wall_seconds":elapsed.as_secs_f64(), "first_observed_ms":first.unwrap().as_secs_f64()*1000.,
            "realtime":status["realtime"], "max_request_frames":request,
            "blocks":ns.len(), "mean_ns":ns.iter().sum::<u64>()/ns.len() as u64,
            "p50_ns":quantile(500), "p99_ns":quantile(990), "p999_ns":quantile(999),
            "preroll_steps":preroll_steps,"preroll_ns":preroll_ns,
            "max_preroll_ns":max_preroll_ns,"first_pcm_ns":first_pcm_ns,
            "first_ns":first_ns, "max_after_first_ns":max_after_first,
            "max_ns":ns.last().unwrap(), "over_period":over_period(&ns),
            "over_period_after_first":over_after_first,
            "misses":delta("missed"), "gap_frames":delta("gaps")
        })
    );
    Ok(())
}

#[test]
#[ignore = "requires release builds, a default 48 kHz stereo device, clang++ and wasm-ld"]
fn desktop_playback() -> Result<()> {
    for workload in [
        Workload::Light,
        Workload::Heavy,
        Workload::StaticGain,
        Workload::EditGain,
    ] {
        measure(workload)?;
    }
    Ok(())
}
