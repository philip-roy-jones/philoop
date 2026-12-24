use anyhow::{ensure, Context, Result};
use philoop_engine::session::{Edit, Output, Session};
use std::{
    thread,
    time::{Duration, Instant},
};

/// Play a fixed number of full blocks through the mixer and its wall-clock sink.
pub(super) fn run(
    round: usize,
    runtime: super::Runtime,
    rate: u32,
    frames: usize,
    tracks: usize,
    mix: &super::Workload<'_>,
) -> Result<Vec<[f32; 2]>> {
    ensure!(tracks > 0, "empty paced mix");
    let mut edits = vec![Edit::Bus {
        id: 0,
        parent: None,
        level: [1. / tracks as f32; 2],
    }];
    let mut id = 0;
    for _ in 0..tracks {
        let mut parent = 0;
        let chain = mix.create(runtime, rate)?;
        for effect in chain.into_iter().rev() {
            id += 1;
            edits.push(Edit::Bus {
                id,
                parent: Some(parent),
                level: [1.; 2],
            });
            edits.push(Edit::Insert { id, effect });
            if parent == 0 {
                edits.push(Edit::Meter { id });
            }
            parent = id;
        }
    }

    let mut session = Session::new(rate, frames, Output::Paced)?;
    let blocks = (3 * rate as usize).div_ceil(frames);
    let length = blocks * frames;
    session.submit(0, 1, edits)?;
    let start = Instant::now();
    session.play(
        session.stop_handle().epoch(),
        vec![[0, length as u64]],
        false,
    )?;
    let status = loop {
        let s = session.status();
        ensure!(
            !s.failed && s.gaps == 0 && s.capture_dropped == 0,
            "broken paced stream: {s:?}"
        );
        if !s.starting && !s.playing && s.position == length as u64 {
            break s;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "paced sink stalled: {s:?}"
        );
        thread::sleep(Duration::from_millis(5));
    };
    let elapsed = start.elapsed();
    let timing = session.timing();
    ensure!(
        timing.active_blocks == blocks as u64,
        "unexpected paced block count: {timing:?}"
    );
    let capture = session.capture();
    let offset = status.started_at as usize;
    let audio = capture
        .get(offset..offset + length)
        .context("truncated paced mix")?;
    let latency = mix.latency();
    for (i, block) in audio.chunks_exact(frames).enumerate() {
        ensure!(
            block.iter().flatten().all(|s| s.is_finite())
                && ((i + 1) * frames <= latency || block.iter().flatten().any(|s| *s != 0.)),
            "invalid or silent paced block {i}"
        );
    }
    let peaks = session.peaks();
    ensure!(
        peaks.len() == tracks && peaks.values().all(|p| p.iter().any(|x| *x > 0.)),
        "silent paced track"
    );
    println!(
        "{}",
        serde_json::json!({
            "mode": "paced", "workload":mix.name,"packed": mix.packed, "unroll":mix.unroll, "round": round, "runtime": format!("{runtime:?}"), "rate": rate, "frames": frames, "tracks": tracks,
            "audio_seconds": length as f64 / rate as f64, "wall_seconds": elapsed.as_secs_f64(),
            "budget_us": frames as f64 * 1e6 / rate as f64,
            "mean_process_us": timing.process_ns as f64 / blocks as f64 / 1e3,
            "misses": status.misses, "gaps": status.gaps, "capture_dropped": status.capture_dropped,
            "timing": timing
        })
    );
    Ok(audio.to_vec())
}
