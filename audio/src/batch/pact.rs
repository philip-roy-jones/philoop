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
    runtime::load_pinned(&path, job.hashes[rel].as_str().context("missing PACT pin")?)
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
    let block_size = 128usize;

    let compiled = runtime::shared_engine()?.compile_bundle(&bundle)?;
    let mut inst = compiled.instantiate(
        job.rate as f64,
        block_size as u32,
        Some(in_ch),
        Some(out_ch),
    )?;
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
    let mut zero_in = vec![0.0f32; block_size];
    let mut out_l = vec![0.0f32; block_size];
    let mut out_r = vec![0.0f32; block_size];
    let mut block_events = Vec::with_capacity(pact_spec::abi::MAX_EVENTS_PER_BLOCK);
    let mut ev_idx = 0usize;
    let time = runtime::Tempo::read(node.get("tempo"), node.get("meter"))?;

    let mut start = 0usize;
    while start < frames {
        let (_, count) = time.run(start as u64, (frames - start).min(block_size));
        let count = ramps.block_len(start as u64, count, 0, &events[ev_idx..]);
        ensure!(
            count > 0,
            "Too many simultaneous PACT events at frame {start}"
        );
        let transport = time.transport(start as u64, job.rate as f64, true, None);
        let end = (start + count) as u64;
        block_events.clear();
        while let Some(te) = events.get(ev_idx) {
            if te.frame >= end {
                break;
            }
            let local_frame = (te.frame - start as u64) as u32;
            block_events.push(runtime::with_event_frame(te.event, local_frame));
            ev_idx += 1;
        }
        ramps.merge(start as u64, count, &mut block_events);

        if is_instrument {
            inst.process(
                &[],
                &mut [&mut out_l[..count], &mut out_r[..count]],
                count,
                &block_events,
                &transport,
            )?;
        } else {
            let (in_l, in_r): (&[f32], &[f32]) = match input {
                Some(sig) if sig.channels >= 2 => (
                    &sig.row(0)[start..start + count],
                    &sig.row(1)[start..start + count],
                ),
                Some(sig) if sig.channels == 1 => (
                    &sig.row(0)[start..start + count],
                    &sig.row(0)[start..start + count],
                ),
                _ => {
                    zero_in[..count].fill(0.0);
                    (&zero_in[..count], &zero_in[..count])
                }
            };
            inst.process(
                &[in_l, in_r],
                &mut [&mut out_l[..count], &mut out_r[..count]],
                count,
                &block_events,
                &transport,
            )?;
        }

        out.row_mut(0)[start..start + count].copy_from_slice(&out_l[..count]);
        out.row_mut(1)[start..start + count].copy_from_slice(&out_r[..count]);
        start += count;
    }

    Ok(Product {
        signal: out,
        state: None,
        checkpoints: None,
    })
}
