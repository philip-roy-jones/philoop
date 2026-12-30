use super::*;
use crate::pact as runtime;
use audio::Signal;
use pact_spec::{
    abi::{RENDER_OFFLINE, RENDER_REALTIME},
    PluginCategory, TrackInfo,
};
use store::Product;

pub(super) fn load(job: &Job, node: &Value, root: &Path) -> Result<pact_spec::PluginBundle> {
    let rel = text(&node["files"], "bundle");
    let path = store::input(&root.canonicalize()?, rel)?;
    let bundle =
        runtime::load_pinned(&path, job.hashes[rel].as_str().context("missing PACT pin")?)?;
    ensure!(
        bundle.manifest.latency_samples as usize <= crate::session::MAX_PLUGIN_LATENCY,
        "PACT latency exceeds the mixer limit"
    );
    Ok(bundle)
}

pub(super) fn process(
    job: &Job,
    node: &Value,
    root: &Path,
    input: Option<&Signal>,
) -> Result<Product> {
    let bundle = load(job, node, root)?;

    let is_instrument = bundle.manifest.category == PluginCategory::Instrument;
    let in_ch = if is_instrument { 0u32 } else { 2u32 };
    let out_ch = 2u32;
    let frames = job.frames;
    let latency = bundle.manifest.latency_samples as usize;
    let total = frames
        .checked_add(latency)
        .context("PACT render too long")?;
    let block_size = 128usize;

    let compiled = runtime::shared_engine()?.compile_bundle(&bundle)?;
    let mut inst = compiled.instantiate(
        job.rate as f64,
        block_size as u32,
        Some(in_ch),
        Some(out_ch),
    )?;
    inst.use_background_deadline();
    runtime::apply_bundle_and_spec_state(
        &mut inst,
        &bundle,
        node.get("state"),
        node.get("params"),
    )?;
    inst.set_render_mode(match node["render_mode"].as_str() {
        Some("offline") => RENDER_OFFLINE,
        _ => RENDER_REALTIME,
    })?;
    if let Some(track) = node.get("track") {
        let track: TrackInfo =
            serde_json::from_value(track.clone()).context("invalid PACT track")?;
        inst.set_track_info(&track)?;
    }

    let mut events = runtime::parse_midi_events(&node["events"])?;
    let ramps = runtime::Ramps::read(inst.manifest(), &node["automation"])?;
    events.extend(runtime::step_events(inst.manifest(), &node["automation"])?);
    runtime::sort_timeline_events(&mut events);

    let mut out = Signal::new(2, frames)?;
    let zero_in = vec![0.0f32; block_size];
    let mut out_l = vec![0.0f32; block_size];
    let mut out_r = vec![0.0f32; block_size];
    let mut block_events = Vec::with_capacity(pact_spec::abi::MAX_EVENTS_PER_BLOCK);
    let mut ev_idx = 0usize;
    let time = runtime::Tempo::read(node.get("tempo"), node.get("meter"))?;

    let mut start = 0usize;
    while start < total {
        let draining = start >= frames;
        let position = start.min(frames - 1) as u64;
        block_events.clear();
        let count = if draining {
            if inst.receives_transport() {
                1
            } else {
                (total - start).min(block_size)
            }
        } else {
            let (_, count) = time.run(position, (frames - start).min(block_size));
            let count = ramps.block_len(position, count, 0, &events[ev_idx..]);
            ensure!(
                count > 0,
                "Too many simultaneous PACT events at frame {start}"
            );
            let end = (start + count) as u64;
            while let Some(te) = events.get(ev_idx) {
                if te.frame >= end {
                    break;
                }
                let local_frame = (te.frame - position) as u32;
                block_events.push(runtime::with_event_frame(te.event, local_frame));
                ev_idx += 1;
            }
            ramps.merge(position, count, &mut block_events);
            count
        };
        let transport = time.transport_for(&inst, position, job.rate as f64, true, None);

        if is_instrument {
            inst.process(
                &[],
                &mut [&mut out_l[..count], &mut out_r[..count]],
                count,
                &block_events,
                &transport,
            )?;
        } else {
            let (in_l, in_r): (&[f32], &[f32]) = match input.filter(|_| !draining) {
                Some(sig) if sig.channels >= 2 => (
                    &sig.row(0)[start..start + count],
                    &sig.row(1)[start..start + count],
                ),
                Some(sig) if sig.channels == 1 => (
                    &sig.row(0)[start..start + count],
                    &sig.row(0)[start..start + count],
                ),
                _ => (&zero_in[..count], &zero_in[..count]),
            };
            inst.process(
                &[in_l, in_r],
                &mut [&mut out_l[..count], &mut out_r[..count]],
                count,
                &block_events,
                &transport,
            )?;
        }

        if start + count > latency {
            let skip = latency.saturating_sub(start);
            let range = start + skip - latency..start + count - latency;
            out.row_mut(0)[range.clone()].copy_from_slice(&out_l[skip..count]);
            out.row_mut(1)[range].copy_from_slice(&out_r[skip..count]);
        }
        start += count;
    }

    Ok(Product {
        signal: out,
        state: None,
        checkpoints: None,
    })
}
