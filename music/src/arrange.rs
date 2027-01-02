use crate::{
    parameter::{Mixer, Strip},
    score::{Score, TapKind},
    time::Clock,
};
use anyhow::{ensure, Context, Result};
use philoop_engine::batch::project;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub fn span(score: &Value, rate: u32, frames: u64, interval: &Value) -> Result<[u64; 2]> {
    Clock::new(rate, frames, score)?.span(score, interval)
}
pub fn beat_frame(score: &Value, rate: u32, beat: &Value) -> Result<u64> {
    Clock::new(rate, u64::MAX, score)?.position(&json!({"beat":beat}))
}

pub(crate) use philoop_engine::batch::digest;
pub(crate) fn object(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object()
        .filter(|m| m.keys().all(|k| !k.is_empty()))
        .context("expected object with nonempty keys")
}
pub(crate) fn rows<'a>(
    v: &'a Value,
    key: &str,
) -> Result<impl Iterator<Item = (&'a String, &'a Value)>> {
    Ok(v.get(key).map(object).transpose()?.into_iter().flatten())
}
pub(crate) fn names<'a>(v: &'a Value, key: &str) -> Result<impl Iterator<Item = &'a str>> {
    let list = v
        .get(key)
        .map(|x| x.as_array().context("expected ID list"))
        .transpose()?;
    let ids = list
        .into_iter()
        .flatten()
        .map(|x| x.as_str().context("expected string ID"))
        .collect::<Result<Vec<_>>>()?;
    Ok(ids.into_iter())
}
pub(crate) fn silence() -> Value {
    json!({"op":"patch","graph":{"nodes":{"z":{"op":"control","value":0}},"outputs":["z","z"]}})
}
pub(crate) fn validate(graph: &Value) -> Result<()> {
    for (_, node) in rows(graph, "nodes")? {
        ensure!(
            matches!(
                node["op"].as_str(),
                Some("sample" | "mix" | "fader" | "patch" | "plugin" | "native" | "pact")
            ),
            "unsupported graph operation {}",
            node["op"]
        );
    }
    let target = graph["output"].as_str().context("output")?.to_string();
    project::validate_nodes(graph, &[target], |id, n| {
        let owned = n["op"] == "native";
        ensure!(
            !owned || id.starts_with("score/instrument/") || id.starts_with("score/effect/"),
            "processor outside arrangement"
        );
        Ok(owned)
    })?;
    Ok(())
}
fn select(map: &Map<String, Value>, keep: impl Fn(&str) -> bool) -> Value {
    Value::Object(
        map.iter()
            .filter(|(k, _)| keep(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

fn mix(inputs: Value) -> Value {
    let mut node = json!({"op":"mix"});
    node["inputs"] = inputs;
    node
}

pub fn arrange(graph: &Value, raw: &Value) -> Result<Value> {
    validate(graph)?;
    let backing = crate::length::backing(graph)?;
    if let Some(prev) = graph["metadata"].get("arrangement") {
        let old = select(object(&graph["nodes"])?, |k| k.starts_with("score/"));
        ensure!(
            object(prev)?.len() == 4
                && prev.get("score").is_some()
                && old.get("score/mix").is_some()
                && prev["digest"] == digest(&old)?,
            "score/ nodes were edited or arrangement metadata conflicts"
        );
    }
    Ok(compile(graph, raw, backing)?.0)
}

/// Reuse the immutable graph admitted by workspace::revision. Every replacement
/// score and its complete generated graph still go through compilation and validation.
pub(crate) fn recompile(base: &Value, raw: &Value) -> Result<(Value, Score)> {
    let graph = &base["project"];
    compile(graph, raw, crate::length::backing(graph)?)
}

fn compile(
    base: &Value,
    raw: &Value,
    (backing, backing_frames): (&str, u64),
) -> Result<(Value, Score)> {
    let floor = crate::length::floor(base)?;
    let rate = base["rate"].as_u64().context("rate")?.try_into()?;
    let frames = crate::length::end(raw, rate, floor)?;
    let mut graph = json!({});
    for (key, value) in base.as_object().context("expected project")? {
        graph[key] = match key.as_str() {
            "nodes" => select(object(value)?, |id| !id.starts_with("score/")),
            "metadata" => {
                let meta = value.as_object().context("expected object metadata")?;
                ensure!(
                    !meta.contains_key("philoop"),
                    "open the sealed revision first"
                );
                select(meta, |k| k != "arrangement")
            }
            _ => value.clone(),
        };
    }
    graph["frames"] = json!(frames);
    if base["metadata"].get("arrangement").is_none() {
        ensure!(
            object(&base["nodes"])?.len() == object(&graph["nodes"])?.len(),
            "reserved score/ namespace"
        );
        graph["output"] = json!("score/mix");
    }
    ensure!(
        !backing.starts_with("score/") && graph["nodes"].get(backing).is_some(),
        "invalid backing"
    );
    let tracks = raw.get("tracks").is_some();
    for key in object(raw)?.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "tempo" | "meter" | "regions" | "takes" | "clips" | "backing_gain"
            ) || tracks
                && matches!(
                    key.as_str(),
                    "tracks" | "notes" | "instruments" | "effects" | "playlist"
                ),
            "unknown score field {key}"
        );
    }
    let mut data =
        json!({"rate":rate,"frames":frames,"output":graph["output"],"layout":{"tracks":{}}});
    data["score"] = raw.clone();
    let score = Score::load(data)?;
    let authored = raw;
    let raw = &score.raw;
    for (_, v) in rows(raw, "regions")? {
        ensure!(v.is_array(), "expected region pair");
        score.span(v)?;
    }
    let mut nodes = json!({});
    for (id, path) in rows(raw, "takes")? {
        nodes[format!("score/take/{id}")] = json!({"op":"sample","files":{"audio":path}});
    }
    let mut sources = BTreeMap::from([("backing", json!({"backing":backing}))]);
    for id in score.track_ids() {
        sources.entry(id).or_insert_with(|| json!({}));
    }
    let mut voices: BTreeMap<&str, Value> = BTreeMap::new();
    for (id, v) in rows(raw, "clips")? {
        let clip = score.validated_clip(id, v)?;
        let [a, b] = clip.span;
        let [left, right] = clip.fades;
        let gain = clip.gain;
        let point = |frame: u64, level| Value::Array(vec![Value::from(frame), level]);
        let mut points = if left > 0 {
            vec![point(a, 0.into()), point(a + left - 1, gain.clone())]
        } else {
            vec![point(a, gain.clone())]
        };
        if right > 0 {
            if b - right > points.last().unwrap()[0].as_u64().unwrap() {
                points.push(point(b - right, gain))
            }
            points.push(point(b - 1, 0.into()));
        } else if b < score.frames {
            if left > 0 && b > a + left {
                points.push(point(b - 1, gain))
            }
            points.push(point(b, 0.into()));
        }
        let key = format!("score/clip/{id}");
        let mut sample = json!({"op":"sample","files":{"audio":clip.file},
            "params":{"start":a,"offset":clip.offset},
            "automation":{"gain":{"mode":if left+right>0 {"linear"}else{"step"}}}});
        sample["params"]["speed"] = v.get("speed").cloned().unwrap_or_else(|| 1.into());
        sample["automation"]["gain"]["points"] = Value::Array(points);
        nodes[&key] = sample;
        let swap = v["sampler_swap"] == true;
        if swap || clip.balance != [1.; 2] {
            let sample = format!("score/sample/{id}");
            let stereo = format!("score/stereo/{id}");
            let input = nodes[&key].take();
            nodes[&sample] = input;
            nodes[&stereo] =
                json!({"op":"mix","inputs":{"sample":sample,"silence":"score/silence"}});
            nodes[&key] = json!({"op":"patch","inputs":{"input":stereo},"graph":{"nodes":{
                "L":{"op":"input","channel":u8::from(swap)},"R":{"op":"input","channel":u8::from(!swap)},
                "l":{"op":"control","value":clip.balance[0]},"r":{"op":"control","value":clip.balance[1]},
                "left":{"op":"mul","a":"L","b":"l"},"right":{"op":"mul","a":"R","b":"r"}
            },"outputs":["left","right"]}});
            if !tracks {
                nodes["score/silence"] = silence();
            }
        }
        if score.muted_clips.contains(id) {
            continue;
        }
        let inputs = if v["sampler"] == true {
            voices.entry(clip.track).or_insert_with(|| json!({}))
        } else {
            sources.get_mut(clip.track).context("unknown clip track")?
        };
        inputs[&key] = json!(key);
    }
    let gain = json!({"backing":raw.get("backing_gain").unwrap_or(&json!(1))});
    if tracks {
        compile_tracks(&score, sources, voices, &gain, &mut nodes)?
    } else {
        let mut master = mix(sources.remove("backing").unwrap());
        master["params"] = gain;
        nodes["score/mix"] = master;
    }
    graph["metadata"]["arrangement"] = json!({"backing":backing,
        "backing_frames":backing_frames,"digest":digest(&nodes)?});
    graph["metadata"]["arrangement"]["score"] = authored.clone();
    let all = graph["nodes"].as_object_mut().unwrap();
    all.append(nodes.as_object_mut().unwrap());
    validate(&graph)?;
    Ok((graph, score))
}

pub(crate) fn gain_graph(levels: [Value; 2]) -> Value {
    let mut patch = json!({});
    for (i, (side, value)) in ["left", "right"].iter().zip(levels).enumerate() {
        let input = format!("in_{side}");
        let level = format!("gain_{side}");
        patch[&input] = json!({"op":"input","channel":i});
        patch[&level] = json!({"op":"control","value":value});
        patch[*side] = json!({"op":"mul","a":input,"b":level});
    }
    json!({"nodes":patch,"outputs":["left","right"]})
}

fn gain_stage(input: &str, levels: [Value; 2]) -> Value {
    json!({"op":"patch","inputs":{"input":input},"graph":gain_graph(levels)})
}

pub(crate) fn curve(lane: &crate::automation::Lane) -> Value {
    let mut curve = json!({"mode":lane.mode,"points":lane.points});
    if !lane.bends.is_empty() {
        curve["bends"] = json!(lane.bends);
    }
    curve
}

fn track_fader(score: &Score, id: &str, stem: &str) -> Value {
    if let Some(lanes) = score.automation.get(id).filter(|_| !score.silent(id)) {
        let mut automation = Map::new();
        for field in [Strip::Gain, Strip::Pan] {
            if let Some(lane) = lanes.get(field.key()) {
                automation.insert(field.key().into(), curve(lane));
            }
        }
        if !automation.is_empty() {
            let t = &score.raw["tracks"][id];
            let base = |f: Strip| t[f.key()].as_f64().unwrap_or(f.scale().default);
            return json!({
                "op":"fader","inputs":{"audio":stem},"pan_law":score.pan_law,
                "params":{"gain":base(Strip::Gain),"pan":base(Strip::Pan)},
                "automation":automation
            });
        }
    }
    let levels = score.balance(id).map(|(value, integer)| {
        if integer {
            json!(value as i64)
        } else {
            json!(value)
        }
    });
    gain_stage(stem, levels)
}

fn wet_blend(dry: &str, wet: &str, mix: f32, controls: Option<Value>) -> Value {
    let d = 1.0f32 - mix;
    let mut blend = json!({
        "op": "patch",
        "inputs": {"input": dry, "backing": wet},
        "graph": {
            "nodes": {
                "dl": {"op": "input", "channel": 0},
                "dr": {"op": "input", "channel": 1},
                "wl": {"op": "backing", "channel": 0},
                "wr": {"op": "backing", "channel": 1},
                "kd": {"op": "control", "value": f64::from(d)},
                "kw": {"op": "control", "value": f64::from(mix)},
                "adl": {"op": "mul", "a": "dl", "b": "kd"},
                "adr": {"op": "mul", "a": "dr", "b": "kd"},
                "awl": {"op": "mul", "a": "wl", "b": "kw"},
                "awr": {"op": "mul", "a": "wr", "b": "kw"},
                "l": {"op": "add", "a": "adl", "b": "awl"},
                "r": {"op": "add", "a": "adr", "b": "awr"}
            },
            "outputs": ["l", "r"]
        }
    });
    if let Some(Value::Object(extra)) = controls {
        let nodes = &mut blend["graph"]["nodes"];
        nodes.as_object_mut().unwrap().extend(extra);
        nodes["kd"] = json!({"op":"sub","a":"one","b":"kw"});
    }
    blend
}

fn voice_stage(score: &Score, id: &str, mut inputs: Value, nodes: &mut Value) -> String {
    inputs["silence"] = json!("score/silence");
    let voices = format!("score/voices/{id}");
    nodes[&voices] = mix(inputs);
    let mut source = voices;
    let sampler = &score.raw["playlist"]["samplers"][id];
    if sampler["swap_stereo"] == true {
        let swapped = format!("score/swap/{id}");
        let mut spec = crate::mixer::swap_stereo_patch();
        spec["inputs"] = json!({"input": source});
        nodes[&swapped] = spec;
        source = swapped;
    }
    if sampler["invert_phase"] == true {
        let inverted = format!("score/polarity/{id}");
        nodes[&inverted] = gain_stage(&source, score.sampler_level(id).map(|v| json!(v)));
        source = inverted;
    }
    source
}

fn compile_tracks(
    score: &Score,
    mut sources: BTreeMap<&str, Value>,
    mut voices: BTreeMap<&str, Value>,
    gain: &Value,
    nodes: &mut Value,
) -> Result<()> {
    let raw = &score.raw;
    let playlist = raw["playlist"].is_object();
    let zero = "score/silence";
    nodes[zero] = silence();
    let mut assigned = BTreeSet::new();
    let mut seen_fx = BTreeSet::new();
    let mut inserts = BTreeMap::new();
    let mut track = |id: &str, mut ports: Value, nodes: &mut Value| -> Result<(String, String)> {
        let t = &raw["tracks"][id];
        if raw["tracks"].get(id).is_some() {
            score.validate("tracks", id)?;
            ensure!(
                object(t)?
                    .keys()
                    .all(|s| crate::score::track_field(s, playlist)),
                "unknown track field"
            );
        }
        for inst in names(t, "instruments")? {
            ensure!(
                raw["instruments"].get(inst).is_some() && assigned.insert(inst.to_owned()),
                "unknown or duplicate instrument {inst}"
            );
            let key = format!("score/instrument/{inst}");
            ports[&key] = json!(key);
        }
        let mut stereo_source = false;
        if playlist && id != "backing" {
            if let Some(spec) = raw["instruments"].get(id) {
                let mut key = format!("score/instrument/{id}");
                if crate::playlist::plays_notes(spec) {
                    key = voice_stage(score, id, json!({"instrument":key}), nodes);
                    stereo_source = true;
                }
                ports[&key] = json!(key);
            }
            if raw["playlist"]["samplers"].get(id).is_some() {
                let hits = voices.remove(id).unwrap_or(json!({}));
                let key = voice_stage(score, id, hits, nodes);
                ports[&key] = json!(key);
                stereo_source = true;
            }
            if t["kind"] == "bus" && !object(&ports)?.is_empty() {
                stereo_source = true;
            }
        }
        if playlist
            && id == "backing"
            && raw["tracks"]
                .as_object()
                .is_some_and(|m| m.keys().any(|k| k != "backing"))
        {
            stereo_source = true;
        }
        if object(&ports)?.is_empty() || (playlist && !stereo_source) {
            ports["silence"] = json!(zero);
        }
        let mut signal = format!("score/source/{id}");
        nodes[&signal] = mix(ports);
        if id == "backing" {
            nodes[&signal]["params"] = gain.clone();
        }
        let fx_on = score.rack_enabled(id);
        let effects = if playlist {
            score.active_effects(id)
        } else {
            names(t, "effects")?.collect()
        };
        for fx in effects {
            ensure!(
                raw["effects"].get(fx).is_some() && seen_fx.insert(fx.to_owned()),
                "unknown or duplicate effect {fx}"
            );
            if !fx_on {
                continue;
            }
            let fx_node = format!("score/effect/{fx}");
            let mix = score.fx_mix(fx);
            let controls = score.wet_controls(id, fx, Some(mix));
            if mix != 1.0 || controls.is_some() {
                let dry = format!("score/dry/{fx}");
                nodes[&dry] = json!({"op":"mix","inputs":{"audio":signal,"silence":zero}});
                inserts.insert(fx.to_owned(), dry.clone());
                let wet_in = format!("score/wet_in/{fx}");
                nodes[&wet_in] = json!({"op":"mix","inputs":{"audio":fx_node,"silence":zero}});
                let blended = format!("score/wet/{fx}");
                nodes[&blended] = wet_blend(&dry, &wet_in, mix, controls);
                signal = blended;
            } else {
                inserts.insert(fx.to_owned(), signal);
                signal = fx_node;
            }
        }
        if let Some(mut dsp) = score.strip_patch(id) {
            let pre = format!("score/pre_dsp/{id}");
            nodes[&pre] = json!({"op":"mix","inputs":{"audio":signal,"silence":zero}});
            let dsp_node = format!("score/dsp/{id}");
            dsp["inputs"] = json!({"input": pre});
            nodes[&dsp_node] = dsp;
            signal = dsp_node;
        }
        let stem = format!("score/stem/{id}");
        nodes[&stem] = json!({"op":"mix","inputs":{"audio":signal,"silence":zero}});
        let output = format!("score/track/{id}");
        nodes[&output] = track_fader(score, id, &stem);
        Ok((stem, output))
    };
    if score.routed() {
        let order = crate::mixer::Routes::read(raw).order()?;
        let mut extra: BTreeMap<String, Value> = BTreeMap::new();
        for (topo, id) in order.iter().enumerate().rev() {
            let mut ports = sources.remove(id.as_str()).unwrap_or_else(|| json!({}));
            if let Some(Value::Object(incoming)) = extra.remove(id) {
                for (k, v) in incoming {
                    ports[&k] = v;
                }
            }
            let (stem, out) = track(id, ports, nodes)?;
            if id == "backing" {
                nodes["score/mix"] = json!({"op":"mix","inputs":{"backing":out}});
                continue;
            }
            let rank = 9999 - topo;
            let mut feed = |dst: &str, port: u8, node: &str| {
                extra.entry(dst.to_owned()).or_insert_with(|| json!({}))
                    [format!("0_send_{rank:04}_{id}_{port}")] = json!(node);
            };
            if let Some(dst) = score.parallel_dry(id) {
                feed(dst, 0, &out);
            }
            let legacy = raw["tracks"][id].get("outputs").is_none();
            for tap in score.output_taps(id) {
                let dst = tap.dst;
                let (g, from, name) = if tap.pre {
                    (score.pre_send_gain(id, &dst, tap.gain), &stem, "pre")
                } else {
                    (score.effective_send_gain(id, &dst, tap.gain), &out, "send")
                };
                let port = match tap.kind {
                    TapKind::LegacyDry => 0,
                    TapKind::Track => {
                        u8::from(!legacy || raw["tracks"][id]["sends"].get(&dst).is_some())
                    }
                    TapKind::Pattern(pre) => 2 + u8::from(pre),
                };
                let lane = score
                    .automation
                    .get(id)
                    .and_then(|lanes| lanes.get(&Mixer::Output(&dst).key()))
                    .filter(|_| !tap.pre || !score.silent(id));
                let node = if tap.kind != TapKind::Track {
                    if tap.pre && score.silent(id) {
                        continue;
                    }
                    from.clone()
                } else if let Some(lane) = lane {
                    let key = format!("score/{name}/{id}/{dst}");
                    nodes[&key] = json!({
                        "op":"fader","inputs":{"audio":from},"pan_law":score.pan_law,
                        "automation":{"gain":curve(lane)}
                    });
                    key
                } else if legacy && g == 0.0 {
                    continue;
                } else if g == 1.0 {
                    from.clone()
                } else {
                    let k = format!("score/{name}/{id}/{dst}");
                    nodes[&k] = gain_stage(from, [json!(f64::from(g)), json!(f64::from(g))]);
                    k
                };
                if let Some(gate) = tap.gate {
                    let key = format!("score/route/{id}/{dst}/{port}");
                    nodes[&key] = json!({
                        "op":"fader","inputs":{"audio":node},"pan_law":score.pan_law,
                        "automation":{"gain":curve(&gate)}
                    });
                    feed(&dst, port, &key);
                } else {
                    feed(&dst, port, &node);
                }
            }
        }
    } else {
        let master = sources.remove("backing").unwrap_or(json!({}));
        let mut outputs = vec![];
        for (id, ports) in sources {
            outputs.push(track(id, ports, nodes)?.1);
        }
        let mut index = 0;
        while outputs.len() > 1 {
            let mut next = vec![];
            for pair in outputs.chunks(2) {
                if pair.len() == 1 {
                    next.push(pair[0].clone());
                    continue;
                }
                let key = format!("score/sum/{index}");
                nodes[&key] = json!({"op":"mix","inputs":{"left":pair[0],"right":pair[1]}});
                next.push(key);
                index += 1;
            }
            outputs = next;
        }
        let mut ports = master;
        if let Some(sum) = outputs.pop() {
            ports["tracks"] = json!(sum);
        }
        let (_, output) = track("backing", ports, nodes)?;
        nodes["score/mix"] = json!({"op":"mix","inputs":{"backing":output}});
    }
    ensure!(voices.is_empty(), "Sampler notes without a Sampler");
    type Midi<'a> = (u64, u8, &'a str, u64, u64, u64);
    let mut midi: BTreeMap<&str, Vec<Midi<'_>>> = BTreeMap::new();
    for (id, n) in rows(raw, "notes")? {
        let [a, b] = score.validate_note(n)?;
        let inst = n["instrument"].as_str().unwrap();
        let chan = n["channel"].as_u64().unwrap_or(0);
        let pitch = n["pitch"].as_u64().unwrap();
        let m = midi.entry(inst).or_default();
        m.push((a, 144, id, chan, pitch, n["velocity"].as_u64().unwrap()));
        if b < score.frames {
            m.push((b, 128, id, chan, pitch, n["release"].as_u64().unwrap_or(0)));
        }
    }
    for (kind, prefix) in [
        ("instruments", "score/instrument/"),
        ("effects", "score/effect/"),
    ] {
        for (id, node) in rows(raw, kind)? {
            let op = node["op"].as_str().context("processor op")?;
            ensure!(
                node.get("inputs").is_none_or(|v| v == &json!({})),
                "explicit processor inputs"
            );
            let mut spec = node.clone();
            let relative = |p: &str| {
                !p.is_empty()
                    && !p.contains(['\\', ':'])
                    && p.split('/').all(|part| !matches!(part, "" | "." | ".."))
            };
            if op == "native" {
                let source = node["source"].as_str().context("native source")?;
                ensure!(relative(source), "invalid source");
                if let Some(files) = node.get("files") {
                    let files = object(files)?;
                    ensure!(
                        !files.contains_key("kernel")
                            && files.values().all(|v| v.as_str().is_some_and(relative)),
                        "invalid native file map or reserved kernel"
                    );
                }
                spec["files"]["kernel"] = json!(source);
            }
            if matches!(op, "plugin" | "pact") {
                spec["tempo"] = json!(score.clock.tempo_changes());
                spec["meter"] = json!(crate::audio::song_meter(raw));
            }
            if op == "patch" {
                score.automate_patch(&mut spec["graph"], kind, id);
            }
            if op == "pact" {
                spec.as_object_mut().unwrap().remove("view");
                spec.as_object_mut().unwrap().remove("preset");
                let automation = score.device_automation(kind, id, score.frames);
                if !automation.is_null() {
                    spec["automation"] = automation;
                }
                let bundle = node["files"]["bundle"]
                    .as_str()
                    .context("pact bundle file")?;
                ensure!(relative(bundle), "invalid pact bundle path");
                let tracks = raw["tracks"].as_object();
                let owner = tracks.and_then(|tracks| {
                    let listed = tracks.iter().find(|(track, row)| {
                        if kind == "effects" {
                            return score.active_effects(track).contains(&id.as_str());
                        }
                        names(row, "instruments")
                            .is_ok_and(|mut names| names.any(|n| n == id.as_str()))
                    });
                    match listed {
                        Some((owner, _)) => Some(owner.as_str()),
                        None if kind == "instruments" && tracks.contains_key(id.as_str()) => {
                            Some(id.as_str())
                        }
                        None => None,
                    }
                });
                if let Some(owner) = owner {
                    let location = if kind == "instruments" {
                        philoop_engine::pact::spec::TrackLocation::Instrument
                    } else {
                        philoop_engine::pact::spec::TrackLocation::PreFader
                    };
                    spec["track"] = json!(philoop_engine::pact::spec::TrackInfo {
                        location,
                        ..crate::audio::track_info(score, owner)
                    });
                }
            }
            if kind == "effects" {
                ensure!(
                    matches!(op, "native" | "plugin" | "patch" | "mix" | "pact"),
                    "invalid insert"
                );
                if op == "plugin" {
                    ensure!(
                        crate::workspace::valid_hash(&node["binary_sha256"]),
                        "missing plugin pin"
                    );
                }
                let port = if op == "patch" { "input" } else { "audio" };
                spec["inputs"] = json!({port:inserts.get(id).map_or(zero,String::as_str)});
            } else {
                ensure!(
                    matches!(op, "native" | "sample" | "patch" | "pact"),
                    "invalid instrument"
                );
                if let Some(mut events) = midi.remove(id.as_str()) {
                    events.sort_unstable();
                    if spec.get("events").is_none() {
                        spec["events"] = json!([]);
                    }
                    let list = spec["events"].as_array_mut().context("instrument events")?;
                    let has_authored_events = !list.is_empty();
                    list.extend(events.into_iter().map(|(f, status, key, c, p, v)| {
                        let mut event =
                            json!({"frame":f,"midi":[status as u64+c,p,v],"note_id":key});
                        if status == 144
                            && raw["notes"][key]["pan"].as_f64().is_some_and(|v| v != 0.)
                        {
                            event["pan"] = raw["notes"][key]["pan"].clone();
                        }
                        event
                    }));
                    if has_authored_events {
                        list.sort_by_key(|e| e["frame"].as_u64());
                    }
                }
            }
            nodes[format!("{prefix}{id}")] = spec;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed() -> Value {
        json!({"format":"philoop.graph/1","rate":8000,"frames":8000,
            "metadata":{"title":"Study"},"output":"bed","nodes":{"bed":silence()}})
    }

    #[test]
    fn recompile_preserves_downstream_routing_and_replaces_generated_nodes() -> Result<()> {
        let old = json!({"takes":{"one":"dry.wav"},"clips":{"hit":{"span":[0,120],"take":"one"}}});
        let mut graph = arrange(&bed(), &old)?;
        graph["nodes"]["bus"] = json!({"op":"mix","inputs":{"input":"score/mix"}});
        graph["output"] = json!("bus");
        let raw = json!({
            "tracks":{"lead":{"instruments":["keys"]}},
            "instruments":{"keys":{"op":"native","source":"keys.rs"}},
            "notes":{
                "z":{"instrument":"keys","pitch":60,"velocity":100,"span":[0,40]},
                "a":{"instrument":"keys","pitch":60,"velocity":90,"span":[40,80]}
            }
        });
        let base = json!({"project":graph});
        let (next, score) = recompile(&base, &raw)?;
        assert_eq!(next, arrange(&graph, &raw)?);
        assert_eq!(next["metadata"]["title"], "Study");
        assert_eq!(next["output"], "bus");
        assert_eq!(next["nodes"]["bus"], graph["nodes"]["bus"]);
        assert!(next["nodes"].get("score/clip/hit").is_none());
        assert!(next["nodes"].get("score/take/one").is_none());
        assert_eq!(score.raw, raw);
        assert_eq!(next["frames"], score.frames);
        let events = &next["nodes"]["score/instrument/keys"]["events"];
        assert_eq!(
            events[1],
            json!({"frame":40,"midi":[128,60,0],"note_id":"z"})
        );
        assert_eq!(
            events[2],
            json!({"frame":40,"midi":[144,60,90],"note_id":"a"})
        );
        Ok(())
    }

    #[test]
    fn recompile_checks_namespace_score_and_all_output_connections() -> Result<()> {
        let mut bare = bed();
        bare["nodes"]["score/reserved"] = silence();
        assert!(recompile(&json!({"project":bare}), &json!({})).is_err());
        let original =
            json!({"takes":{"one":"dry.wav"},"clips":{"hit":{"span":[0,120],"take":"one"}}});
        let mut graph = arrange(&bed(), &original)?;
        graph["nodes"]["bus"] = json!({"op":"mix","inputs":{"input":"score/clip/hit"}});
        graph["output"] = json!("bus");
        let base = json!({"project":graph});
        assert!(recompile(&base, &original).is_ok());
        assert!(recompile(&base, &json!({})).is_err());
        let mut invalid = original;
        invalid["clips"]["hit"]["fade_in"] = json!(121);
        assert!(recompile(&base, &invalid).is_err());
        Ok(())
    }
}
