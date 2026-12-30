//! Self-contained portable PACT (`.pact`) bundle that lives directly inside a
//! DAW project (such as `.phlp`) and travels cleanly across Windows, macOS, and Linux.
//!
use crate::{abi::MAX_WASM_BYTES, preset, Manifest, Preset};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const BUNDLE_FORMAT: &str = "pact.bundle/2";
pub const MAX_EDITOR_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EDITOR_FILES: usize = 256;
pub const MAX_EDITOR_PATH: usize = 256;

fn default_true() -> bool {
    true
}

/// Reference stored in a DAW project when a PACT core is installed locally
/// (`redistributable == false`) instead of embedded directly in the song file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreRef {
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_sha256: Option<String>,
    /// Optional fallback frozen stem attachment key when opened on a machine without this core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_stem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleAsset {
    pub mime: String,
    pub sha256: String,
    pub data_b64: String,
}

/// Plugin-owned site with an `index.html` page and an `agent-view.js` entry
/// point. Keys are canonical URL paths relative to the editor root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebEditor {
    pub files: BTreeMap<String, BundleAsset>,
}

/// Verified editor resources by path, each with its MIME type and bytes.
pub type EditorFiles = BTreeMap<String, (String, Vec<u8>)>;

const EDITOR_ENTRIES: [&str; 2] = ["index.html", "agent-view.js"];

fn check_files<T>(files: &BTreeMap<String, T>) -> Result<(), String> {
    for name in EDITOR_ENTRIES {
        if !files.contains_key(name) {
            return Err(format!("PACT editor requires {name}"));
        }
    }
    if files.len() > MAX_EDITOR_FILES {
        return Err(format!("PACT editor exceeds {MAX_EDITOR_FILES} files"));
    }
    Ok(())
}

fn check_resource(path: &str, data: &[u8], budget: &mut usize) -> Result<&'static str, String> {
    if path.len() > MAX_EDITOR_PATH
        || path.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        })
    {
        return Err(format!("invalid PACT editor path {path:?}"));
    }
    *budget = budget
        .checked_sub(data.len())
        .ok_or_else(|| format!("PACT editor exceeds {MAX_EDITOR_BYTES} decoded bytes"))?;
    let mime = match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html",
        Some("js" | "mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        _ => return Err(format!("unsupported PACT editor file {path:?}")),
    };
    if mime.starts_with("text/") || matches!(mime, "application/json" | "image/svg+xml") {
        let text = std::str::from_utf8(data)
            .map_err(|_| format!("expected UTF-8 for PACT editor file {path:?}"))?;
        if EDITOR_ENTRIES.contains(&path) && text.trim().is_empty() {
            return Err(format!("PACT editor {path} is empty"));
        }
    }
    Ok(mime)
}

impl WebEditor {
    pub fn from_files(files: BTreeMap<String, Vec<u8>>) -> Result<Self, String> {
        check_files(&files)?;
        let mut budget = MAX_EDITOR_BYTES;
        let mut assets = BTreeMap::new();
        for (path, bytes) in files {
            let mime = check_resource(&path, &bytes, &mut budget)?;
            assets.insert(
                path,
                BundleAsset {
                    mime: mime.into(),
                    sha256: sha256_hex(&bytes),
                    data_b64: STANDARD.encode(bytes),
                },
            );
        }
        Ok(Self { files: assets })
    }

    pub fn decode(&self) -> Result<EditorFiles, String> {
        check_files(&self.files)?;
        let mut budget = MAX_EDITOR_BYTES;
        let mut files = BTreeMap::new();
        for (path, asset) in &self.files {
            if asset.data_b64.len() > budget.div_ceil(3) * 4 {
                return Err(format!(
                    "PACT editor exceeds {MAX_EDITOR_BYTES} decoded bytes"
                ));
            }
            let bytes = STANDARD
                .decode(&asset.data_b64)
                .map_err(|e| format!("invalid PACT editor base64 for {path:?}: {e}"))?;
            let mime = check_resource(path, &bytes, &mut budget)?;
            if mime != asset.mime || sha256_hex(&bytes) != asset.sha256 {
                return Err(format!(
                    "PACT editor MIME type or checksum mismatch for {path:?}"
                ));
            }
            files.insert(path.clone(), (mime.into(), bytes));
        }
        Ok(files)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginBundle {
    pub format: String,
    pub manifest: Manifest,
    pub wasm_sha256: String,
    pub wasm_b64: String,
    /// When `true` (default for open/custom/vibe-coded cores), hosts may embed
    /// this bundle directly inside project files. When `false` (licensed indie
    /// cores installed locally), hosts reference the core by [`CoreRef`] instead
    /// of copying its `.wasm` binary into shared songs.
    #[serde(default = "default_true")]
    pub redistributable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The editor runs only when the musician opens it in a supporting host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<WebEditor>,
    /// Optional baked default structured JSON state (for example, dialed-in
    /// parameter values and custom patch state captured when saving a plugin
    /// to a User Library). Hosts apply this before song-specific state/params.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_state: Option<serde_json::Value>,
    /// Named factory sounds, in the order supplied by the plugin author.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<Preset>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

impl PluginBundle {
    pub fn from_wasm(manifest: Manifest, wasm: &[u8]) -> Result<Self, String> {
        manifest.validate()?;
        if wasm.is_empty() || wasm.len() > MAX_WASM_BYTES {
            return Err(format!(
                "wasm module size {} must be in 1..={MAX_WASM_BYTES}",
                wasm.len()
            ));
        }
        Ok(Self {
            format: BUNDLE_FORMAT.into(),
            manifest,
            wasm_sha256: sha256_hex(wasm),
            wasm_b64: STANDARD.encode(wasm),
            redistributable: true,
            source_language: None,
            source: None,
            editor: None,
            default_state: None,
            presets: Vec::new(),
        })
    }

    /// Build a lightweight [`CoreRef`] for storing in projects when this core is
    /// installed locally (`redistributable == false`).
    pub fn core_ref(&self, frozen_stem: Option<String>) -> CoreRef {
        CoreRef {
            id: self.manifest.id.clone(),
            version: self.manifest.version.clone(),
            wasm_sha256: Some(self.wasm_sha256.clone()),
            frozen_stem,
        }
    }

    /// Validate the manifest and all bundled resources before loading the DSP.
    pub fn decode_wasm(&self) -> Result<Vec<u8>, String> {
        if self.format != BUNDLE_FORMAT {
            return Err(format!("unsupported bundle format {:?}", self.format));
        }
        self.manifest.validate()?;
        preset::validate_bank(&self.manifest, &self.presets)?;
        if let Some(editor) = &self.editor {
            editor.decode()?;
        }
        let bytes = STANDARD
            .decode(&self.wasm_b64)
            .map_err(|e| format!("invalid wasm base64: {e}"))?;
        if bytes.is_empty() || bytes.len() > MAX_WASM_BYTES {
            return Err(format!(
                "wasm module size {} must be in 1..={MAX_WASM_BYTES}",
                bytes.len()
            ));
        }
        let actual = sha256_hex(&bytes);
        if actual != self.wasm_sha256 {
            return Err(format!(
                "wasm checksum mismatch: expected {}, got {actual}",
                self.wasm_sha256
            ));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BusSpec, Capabilities, Event, NoteExpression, ParamCurve, ParamKind, ParamSpec,
        PluginCategory, TelemetryKind, TelemetrySpec, ToolSpec, EVENT_SIZE,
    };
    use serde_json::json;

    fn sample_manifest() -> Manifest {
        Manifest {
            id: "org.pact.test.synth".into(),
            name: "Test Synth".into(),
            vendor: "PACT".into(),
            version: "0.1.0".into(),
            category: PluginCategory::Instrument,
            description: "Synthetic test instrument".into(),
            audio_inputs: vec![],
            audio_outputs: vec![BusSpec {
                name: "Main".into(),
                channels: 2,
                main: true,
            }],
            latency_samples: 0,
            tail_samples: 4800,
            voices: 8,
            capabilities: Capabilities {
                note_input: true,
                poly_expression: true,
                structured_state: true,
                custom_tools: true,
                transport: true,
                sidechain: false,
            },
            params: vec![
                ParamSpec {
                    id: 1,
                    key: "filter/cutoff".into(),
                    name: "Cutoff".into(),
                    group: "Filter".into(),
                    unit: "Hz".into(),
                    kind: ParamKind::Float,
                    min: 20.0,
                    max: 20000.0,
                    default: 1000.0,
                    curve: ParamCurve::Log,
                    skew: None,
                    labels: vec![],
                    automatable: true,
                    modulatable: true,
                    readonly: false,
                },
                ParamSpec {
                    id: 2,
                    key: "osc/wave".into(),
                    name: "Wave".into(),
                    group: "Osc".into(),
                    unit: String::new(),
                    kind: ParamKind::Enum,
                    min: 0.0,
                    max: 2.0,
                    default: 1.0,
                    curve: ParamCurve::Linear,
                    skew: None,
                    labels: vec!["Sine".into(), "Saw".into(), "Square".into()],
                    automatable: true,
                    modulatable: false,
                    readonly: false,
                },
            ],
            telemetry: vec![TelemetrySpec {
                id: 0,
                key: "output/peak".into(),
                name: "Output Peak".into(),
                kind: TelemetryKind::Meter,
                len: 2,
            }],
            tools: vec![ToolSpec {
                name: "randomize_patch".into(),
                description: "Generate a musical patch variation".into(),
                input_schema: json!({"type": "object"}),
            }],
            state_schema: Some(json!({"type": "object"})),
        }
    }

    #[test]
    fn event_binary_codec_round_trips_every_variant() {
        let cases = [
            Event::NoteOn {
                frame: 13,
                channel: 2,
                key: 60,
                note_id: 42,
                velocity: 0.85,
            },
            Event::NoteOff {
                frame: 99,
                channel: 2,
                key: 60,
                note_id: 42,
                velocity: 0.1,
            },
            Event::NoteChoke {
                frame: 100,
                channel: 0,
                key: 64,
                note_id: -1,
            },
            Event::ParamChange {
                frame: 0,
                id: 7,
                value: 1234.5,
            },
            Event::MidiCc {
                frame: 5,
                channel: 1,
                cc: 74,
                value: 0.5,
            },
            Event::PitchBend {
                frame: 64,
                channel: 3,
                value: -0.25,
            },
            Event::NoteExpression {
                frame: 7,
                channel: 0,
                expression: NoteExpression::Brightness,
                note_id: 9,
                value: 0.75,
            },
        ];
        for ev in cases {
            let mut raw = [0u8; EVENT_SIZE];
            ev.encode(&mut raw);
            let decoded = Event::decode(&raw).expect("decode event");
            assert_eq!(decoded, ev);
            assert_eq!(decoded.frame(), ev.frame());
        }
    }

    #[test]
    fn param_curves_and_formatting_round_trip() {
        let m = sample_manifest();
        let cutoff = m.param_by_key("filter/cutoff").unwrap();
        let norm = cutoff.normalize(632.4555320336759);
        assert!((norm - 0.5).abs() < 1e-6);
        assert!((cutoff.denormalize(norm) - 632.4555320336759).abs() < 1e-4);
        assert_eq!(cutoff.format_default(1250.0), "1.25 kHz");
        let wave = m.param_by_key("osc/wave").unwrap();
        assert_eq!(wave.format_default(1.0), "Saw");
    }

    #[test]
    fn factory_presets_and_standalone_files_preserve_the_sound_and_pin_the_core() {
        let mut bundle = PluginBundle::from_wasm(sample_manifest(), b"\0asm\x01\0\0\0").unwrap();
        let legacy = serde_json::to_value(&bundle).unwrap();
        assert!(legacy.get("presets").is_none());
        assert_eq!(
            serde_json::from_value::<PluginBundle>(legacy).unwrap(),
            bundle
        );

        let lead = json!({
            "id":"lead-1", "name":"Éclat", "bank":"Leads", "tags":["bright"],
            "description":"Brass with bite", "author":"Rui",
            "params":{"osc/wave":2.0}, "state":{"voices":[1,3,5]}
        });
        let init = json!({"id":"init","name":"Init"});
        bundle.editor = Some(WebEditor::from_files(editor_files()).unwrap());
        bundle.presets = serde_json::from_value(json!([lead, init])).unwrap();
        bundle.decode_wasm().unwrap();
        let encoded = serde_json::to_vec(&bundle).unwrap();
        assert_eq!(
            serde_json::from_slice::<PluginBundle>(&encoded).unwrap(),
            bundle
        );
        assert_eq!(
            serde_json::to_value(&bundle.presets).unwrap(),
            json!([lead, init])
        );
        let file = crate::PresetFile::new(&bundle, bundle.presets[0].clone());
        let mut json = serde_json::to_value(&file).unwrap();
        assert_eq!(json["format"], "pact.preset/1");
        assert!(json.get("wasm_b64").is_none());
        assert!(json.get("editor").is_none());
        assert_eq!(
            serde_json::from_value::<crate::PresetFile>(json.clone()).unwrap(),
            file
        );
        json["source"] = json!("code");
        assert!(serde_json::from_value::<crate::PresetFile>(json).is_err());
        bundle.manifest.name = "Renamed".into();
        bundle.manifest.version = "2".into();
        bundle.editor = None;
        file.validate(&bundle).unwrap();
        for property in ["plugin_id", "wasm_sha256", "format"] {
            let mut bad = serde_json::to_value(&file).unwrap();
            bad[property] = json!("different");
            let bad: crate::PresetFile = serde_json::from_value(bad).unwrap();
            assert!(bad.validate(&bundle).is_err());
        }
    }

    #[test]
    fn preset_validation_is_strict_even_during_metadata_only_discovery() {
        let mut manifest = sample_manifest();
        manifest.params[0].readonly = true;
        let mut bundle = PluginBundle::from_wasm(manifest, b"\0asm\x01\0\0\0").unwrap();
        let good = json!({"id":"valid","name":"Valid"});
        bundle.presets = serde_json::from_value(json!([good, good])).unwrap();
        assert!(bundle.decode_wasm().is_err());
        for invalid in [
            json!({"id":""}),
            json!({"id":"../lead"}),
            json!({"id":"factory:lead"}),
            json!({"name":" "}),
            json!({"tags":[""]}),
            json!({"bank":"\n"}),
            json!({"author":"a".repeat(257)}),
            json!({"description":"a".repeat(4097)}),
            json!({"params":{"filter/cutoff":500}}),
            json!({"params":{"2":1}}),
            json!({"params":{"osc/wave":0.5}}),
            json!({"params":{"osc/wave":3}}),
            json!({"state":[]}),
            json!({"state":{"table":"a".repeat(crate::abi::MAX_STATE_BYTES)}}),
        ] {
            let mut raw = good.clone();
            raw.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            bundle.presets = vec![serde_json::from_value(raw).unwrap()];
            assert!(bundle.decode_wasm().is_err());
        }
        let mut preset: Preset = serde_json::from_value(good).unwrap();
        let key = "osc/wave";
        for (kind, value) in [
            (ParamKind::Float, f64::NAN),
            (ParamKind::Float, f64::INFINITY),
            (ParamKind::Int, 1.5),
            (ParamKind::Bool, 2.),
        ] {
            bundle.manifest.params[1].kind = kind;
            preset.params.insert(key.into(), value);
            assert!(preset.validate(&bundle.manifest).is_err());
        }
    }

    #[test]
    fn bundle_verifies_wasm_checksum_and_default_state() {
        let wasm = b"\0asm\x01\0\0\0";
        let mut bundle = PluginBundle::from_wasm(sample_manifest(), wasm).unwrap();
        assert!(bundle.editor.is_none());
        assert!(bundle.default_state.is_none());
        assert_eq!(bundle.decode_wasm().unwrap(), wasm);
        bundle.default_state = Some(json!({"params": {"filter/cutoff": 2400.0}}));

        let text = serde_json::to_string(&bundle).unwrap();
        assert!(!text.contains("\"editor\""));
        let mut parsed: PluginBundle = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, bundle);
        assert_eq!(parsed.decode_wasm().unwrap(), wasm);

        for field in ["theme", "ui", "views"] {
            let mut legacy = serde_json::to_value(&parsed).unwrap();
            legacy[field] = json!({});
            assert!(serde_json::from_value::<PluginBundle>(legacy).is_err());
        }
        let mut legacy = parsed.clone();
        legacy.format = "pact.bundle/1".into();
        assert!(legacy.decode_wasm().is_err());

        parsed.wasm_sha256 = "0".repeat(64);
        assert!(parsed.decode_wasm().is_err());
    }

    fn editor_files() -> BTreeMap<String, Vec<u8>> {
        BTreeMap::from([
            (
                "index.html".into(),
                b"<!doctype html><title>Gain</title>".to_vec(),
            ),
            (
                "agent-view.js".into(),
                b"window.pact.onAgentView(view => {})".to_vec(),
            ),
        ])
    }

    #[test]
    fn both_editor_entries_must_be_nonempty_utf8_on_pack_and_load() {
        for name in EDITOR_ENTRIES {
            let mut files = editor_files();
            let mut web = WebEditor::from_files(files.clone()).unwrap();
            files.remove(name);
            web.files.remove(name);
            assert!(WebEditor::from_files(files.clone()).is_err());
            assert!(web.decode().is_err());
            for bad in [Vec::new(), b" \r\n".to_vec(), vec![0xff]] {
                files.insert(name.into(), bad.clone());
                assert!(WebEditor::from_files(files.clone()).is_err());
                let mut web = WebEditor::from_files(editor_files()).unwrap();
                let file = web.files.get_mut(name).unwrap();
                file.data_b64 = STANDARD.encode(&bad);
                file.sha256 = sha256_hex(&bad);
                assert!(web.decode().is_err());
            }
        }
    }

    #[test]
    fn verify_every_editor_resource_before_admitting_a_bundle() {
        let wasm = b"\0asm\x01\0\0\0";
        let mut bundle = PluginBundle::from_wasm(sample_manifest(), wasm).unwrap();
        let mut files = editor_files();
        files.insert("data/icon.png".into(), vec![137, 80, 78, 71]);
        let web = WebEditor::from_files(files).unwrap();
        bundle.editor = Some(web.clone());
        let encoded = serde_json::to_vec(&bundle).unwrap();
        let parsed: PluginBundle = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(parsed.decode_wasm().unwrap(), wasm);
        let files = parsed.editor.unwrap().decode().unwrap();
        assert_eq!(files["agent-view.js"].0, "text/javascript");
        assert_eq!(files["data/icon.png"].1, [137, 80, 78, 71]);

        let editor = bundle.editor.as_mut().unwrap();
        editor.files.get_mut("agent-view.js").unwrap().data_b64 = STANDARD.encode("another script");
        assert!(bundle.decode_wasm().is_err());
        let mut wrong_mime = web;
        wrong_mime.files.get_mut("data/icon.png").unwrap().mime = "text/html".into();
        bundle.editor = Some(wrong_mime);
        assert!(bundle.decode_wasm().is_err());
    }

    #[test]
    fn editor_paths_match_one_canonical_local_resource() {
        let mut files = editor_files();
        for name in [
            "/x.js",
            "./x.js",
            "a/../x.js",
            "a//b.js",
            "a\\b.js",
            "%2e%2e/a.js",
            "https://host/x.js",
            "x?y.js",
            "x#y.js",
            "x.bin",
        ] {
            let mut invalid = files.clone();
            invalid.insert(name.into(), Vec::new());
            assert!(WebEditor::from_files(invalid).is_err(), "{name}");
        }
        files.insert("x.js".into(), vec![0xff]);
        assert!(WebEditor::from_files(files).is_err());
    }

    #[test]
    fn editor_limits_apply_to_the_whole_site() {
        let mut files = editor_files();
        for i in files.len()..MAX_EDITOR_FILES {
            files.insert(format!("{i}.js"), Vec::new());
        }
        assert!(WebEditor::from_files(files.clone()).is_ok());
        files.insert("extra.js".into(), Vec::new());
        assert!(WebEditor::from_files(files).is_err());
        let mut remaining = MAX_EDITOR_BYTES;
        check_resource("index.html", b"<html>", &mut remaining).unwrap();
        assert_eq!(remaining, MAX_EDITOR_BYTES - 6);
        assert!(check_resource("x.js", b"1234", &mut 3).is_err());
    }

    #[test]
    fn agent_view_is_an_ordered_selection_of_known_parameters() {
        use crate::AgentView;
        let manifest = sample_manifest();
        let spec = json!({"title":"Shape", "controls":[
            {"param":"osc/wave"},
            {"param":"filter/cutoff","label":"Tone","group":"Filter"}
        ]});
        let view = AgentView::parse(&spec, &manifest).unwrap();
        assert!(AgentView::parse(&json!(["Shape", [{"param":"osc/wave"}]]), &manifest).is_err());
        assert!(AgentView::parse(
            &json!({"title":"Shape", "controls":[["osc/wave",null,null]]}),
            &manifest
        )
        .is_err());
        assert_eq!(serde_json::to_value(&view).unwrap(), spec);
        let mut unknown = spec.clone();
        unknown["layout"] = json!("row");
        assert!(serde_json::from_value::<AgentView>(unknown).is_err());
        let mut unknown = spec;
        unknown["controls"][0]["type"] = json!("knob");
        assert!(serde_json::from_value::<AgentView>(unknown).is_err());
        for key in ["missing", "1", "osc/wave"] {
            let mut bad = view.clone();
            bad.controls[1].param = key.into();
            assert!(bad.validate(&manifest).is_err());
        }
    }

    #[test]
    fn agent_view_bounds_text_and_control_count() {
        use crate::{AgentControl, AgentView};
        let mut manifest = sample_manifest();
        let mut view = AgentView {
            title: "é".repeat(120),
            controls: Vec::new(),
        };
        assert!(view.validate(&manifest).is_err());
        for id in 3..36 {
            let mut param = manifest.params[0].clone();
            param.id = id;
            param.key = format!("tone/{id}");
            view.controls.push(AgentControl {
                param: param.key.clone(),
                label: None,
                group: None,
            });
            manifest.params.push(param);
            assert_eq!(view.validate(&manifest).is_ok(), view.controls.len() <= 32);
        }
        view.controls.pop();
        for text in ["  ".to_owned(), "a\nb".to_owned(), "é".repeat(121)] {
            let mut bad = view.clone();
            bad.title = text.clone();
            assert!(bad.validate(&manifest).is_err());
            bad.title = view.title.clone();
            bad.controls[0].label = Some(text.clone());
            assert!(bad.validate(&manifest).is_err());
            bad.controls[0].label = None;
            bad.controls[0].group = Some(text);
            assert!(bad.validate(&manifest).is_err());
        }
    }
}
