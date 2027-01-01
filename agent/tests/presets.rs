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
    "/../tests/fixtures/pact/gain.pact"
);

fn pack_request(root: &Path) -> Result<Value> {
    let wasm = root.join("acid.wasm");
    fs::write(
        &wasm,
        pact::load_bundle(Path::new(SYNTH))?.decode_wasm().unwrap(),
    )?;
    let editor = root.join("editor");
    fs::create_dir(&editor)?;
    fs::write(editor.join("index.html"), "<body>Acid Sub</body>")?;
    fs::write(
        editor.join("agent-view.js"),
        "window.pact.onAgentView(view => { document.title = view?.title ?? 'Acid Sub' })",
    )?;
    Ok(json!({"op":"pact_pack","wasm_file":wasm,"editor_dir":editor,"out":root.join("acid.pact")}))
}

fn bank() -> Value {
    json!([
        {"id":"wood","name":"Wood","bank":"Winds","author":"Ari","description":"Warm reed",
         "tags":["Mellow","Solo"],"params":{"tone/drive":8.0,"filter/res":0.75,"filter/cutoff":500.0,"env/release":60.0}},
        {"id":"glass","name":"Glass","bank":"Keys","params":{"tone/drive":0.875}}
    ])
}

struct Song {
    desk: Desk,
    view: Value,
}

impl Song {
    fn new(root: &Path) -> Result<Self> {
        let mut desk = Desk::default();
        let mut command = pack_request(root)?;
        let presets = bank();
        command["pact_presets"] = json!([presets[0]]);
        let packed = desk.request(&command, false)?;
        let view = desk.request(&json!({"op":"new","path":root.join("song.phlp")}), false)?;
        let mut song = Self { desk, view };
        song.edit(json!({"op":"add_track","kind":"instrument","id":"lead",
            "pact_file":packed["path"],"pact_presets":[presets[1]]}))?;
        Ok(song)
    }

    fn request(&mut self, mut cmd: Value) -> Result<Value> {
        cmd["token"] = self.view["token"].clone();
        self.desk.request(&cmd, false)
    }

    fn edit(&mut self, cmd: Value) -> Result<()> {
        self.view = self.request(cmd)?;
        Ok(())
    }

    fn load(&mut self, id: &str) -> Result<()> {
        self.edit(json!({"op":"load_preset","track":"lead","id":id}))
    }

    fn lead(&self) -> &Value {
        &self.view["score"]["instruments"]["lead"]
    }

    fn note(&mut self) -> Result<()> {
        self.edit(json!({"op":"add_clip","track":"lead","tick":0}))?;
        self.edit(json!({"op":"notes","clip":self.view["id"],
            "set":{"a":{"tick":0,"duration":960,"pitch":60,"velocity":105}}}))
    }

    fn preview(&self) -> Result<Vec<[f32; 2]>> {
        self.desk
            .preview(self.view["token"].as_str().unwrap(), &json!([0, 4096]))
    }

    fn audition(&mut self, mut target: Value) -> Result<Vec<[f32; 2]>> {
        target["op"] = json!("preview_preset");
        target["start"] = json!(128);
        target["stop"] = json!(4096);
        let mut reply = self.request(target)?;
        let mix = reply["target"].as_str().unwrap().to_owned();
        assert_eq!(reply["start"], 128);
        assert_eq!(reply["stop"], 4096);
        let current = self.desk.request(&json!({"op":"inspect"}), false)?;
        assert_eq!(current["token"], self.view["token"]);
        assert_eq!(current["score"], self.view["score"]);
        Ok(serde_json::from_value(reply["targets"][mix].take())?)
    }
}

#[test]
fn independent_controls_merge_even_when_the_original_plugin_used_defaults() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = Song::new(dir.path())?;
    let before = song.view["token"].clone();
    let set =
        |params: Value| json!({"op":"plugin_set","token":before,"track":"lead","params":params});
    song.edit(set(json!({"filter/cutoff":1250.0})))?;
    let latest = song.desk.request(&set(json!({"tone/drive":8.0})), false)?;
    let params = &latest["score"]["instruments"]["lead"]["params"];
    assert_eq!(params["filter/cutoff"], 1250.0);
    assert_eq!(params["tone/drive"], 8.0);
    assert!(song
        .desk
        .request(&set(json!({"filter/cutoff":850.0})), false)
        .is_err());
    Ok(())
}

#[test]
fn standalone_discovery_uses_bundle_data_without_opening_or_executing_the_plugin() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut desk = Desk::default();
    let mut command = pack_request(dir.path())?;
    command["pact_presets"] = bank();
    let mut packed = desk.request(&command, false)?;
    let file = Path::new(packed["path"].as_str().unwrap()).to_path_buf();
    let bundle = &mut packed["bundle"];
    assert_eq!(bundle["presets"], bank());
    assert!(bundle["editor"].is_object());
    bundle["wasm_b64"] = json!("AQID");
    bundle["wasm_sha256"] = json!(pact::spec::bundle::sha256_hex(&[1, 2, 3]));
    fs::write(&file, serde_json::to_vec(bundle)?)?;
    let command = json!({"op":"list_presets","pact_file":file,"library_dir":dir.path(),"query":"mellow winds"});
    let result = desk.request(&command, false)?;
    assert_eq!(result["plugin_id"], "org.pact.test.acid-sub");
    assert_eq!(result["presets"].as_array().unwrap().len(), 1);
    assert_eq!(result["presets"][0]["id"], "factory:wood");
    assert!(pact::load_bundle(&file).is_err());
    bundle["presets"][0]["params"]["filter/res"] = json!(2.0);
    fs::write(&file, serde_json::to_vec(bundle)?)?;
    assert!(desk.request(&command, false).is_err());
    Ok(())
}

#[test]
fn factory_programs_are_searchable_and_always_start_from_defaults() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let library = dir.path().join("library");
    let mut song = Song::new(dir.path())?;
    let guide = song.desk.request(&json!({"op":"describe"}), false)?;
    assert_eq!(guide["formats"]["pact"], "pact.bundle/2");
    assert_eq!(guide["formats"]["preset"], "pact.preset/1");
    for op in [
        "list_presets",
        "save_preset",
        "load_preset",
        "preview_preset",
    ] {
        let help = song
            .desk
            .request(&json!({"op":"describe","operation":op}), false)?;
        assert!(help["summary"].is_string());
    }
    let help = song
        .desk
        .request(&json!({"op":"describe","operation":"pact_pack"}), false)?;
    assert!(help["fields"]
        .as_array()
        .unwrap()
        .contains(&json!("pact_presets")));
    assert!(help["pact_presets"].is_string());
    assert!(help["example_presets"].is_array());
    let list = json!({"op":"list_presets","track":"lead","library_dir":library});
    let catalog = song.request(list.clone())?;
    let source = pact::bundle_metadata(&dir.path().join("acid.pact"))?;
    assert_eq!(source.presets.len(), 1);
    assert_eq!(source.presets[0].id, "wood");
    let ids: Vec<_> = catalog["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["default", "factory:wood", "factory:glass"]);
    for query in ["wInDs", "ari", "mellow", "warm reed", "Wood"] {
        let mut search = list.clone();
        search["query"] = json!(query);
        let found = song.request(search)?;
        assert_eq!(found["presets"], json!([catalog["presets"][1]]), "{query}");
    }
    let defaults = song.lead()["params"].clone();
    song.load("factory:wood")?;
    let selected = &song.lead()["preset"];
    assert_eq!(selected["id"], "factory:wood");
    assert_eq!(selected["name"], "Wood");
    assert_eq!(selected["source"], "factory");
    assert_eq!(selected["modified"], false);
    assert_eq!(song.lead()["params"], bank()[0]["params"]);
    let info = song.request(json!({"op":"plugin_inspect","track":"lead"}))?;
    assert_eq!(info["factory_presets"], 2);
    assert_eq!(info["preset"], song.lead()["preset"]);
    let token = song.view["token"].clone();
    song.load("factory:wood")?;
    assert_eq!(song.view["token"], token);
    song.edit(json!({"op":"plugin_tool","track":"lead","tool":"brighten"}))?;
    assert_eq!(song.lead()["preset"]["modified"], true);
    song.load("factory:glass")?;
    assert_eq!(
        song.lead()["params"],
        json!({"tone/drive":0.875,"filter/res":0.25,"filter/cutoff":500.0,"env/release":60.0})
    );
    assert_eq!(song.lead()["preset"]["modified"], false);
    song.edit(json!({"op":"plugin_set","track":"lead","params":{"filter/res":0.625}}))?;
    let current = song.request(list)?;
    assert_eq!(current["preset"]["id"], "factory:glass");
    assert_eq!(current["preset"]["modified"], true);
    song.load("default")?;
    assert_eq!(song.lead()["params"], defaults);
    Ok(())
}

#[test]
fn audition_preserves_automation_pins_and_views_and_undo_restores_the_sound() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = Song::new(dir.path())?;
    song.note()?;
    song.edit(
        json!({"op":"automation","track":"lead","parameter":"instrument/filter/res",
        "lane":{"points":[[0,0.25],[960,0.75]]}}),
    )?;
    song.edit(
        json!({"op":"arrange","edits":[{"path":["playlist","panels","lead"],
        "value":{"name":"Lead","pins":["tone/drive"]}}]}),
    )?;
    song.edit(json!({"op":"plugin_view","track":"lead","view":{
        "title":"Drive","controls":[{"param":"tone/drive"}]}}))?;
    let before = song.view.clone();
    let original = song.preview()?;
    assert!(original.iter().any(|frame| frame[0].abs() > 0.01));
    let draft = song.audition(json!({"track":"lead","id":"factory:wood"}))?;
    song.load("factory:wood")?;
    let after = song.view.clone();
    let wood = song.preview()?;
    assert!(original != wood);
    assert!(draft == wood[128..]);
    assert_eq!(before["files"], after["files"]);
    assert_eq!(before["score"]["playlist"], after["score"]["playlist"]);
    assert_eq!(
        before["score"]["instruments"]["lead"]["view"],
        song.lead()["view"]
    );
    song.edit(json!({"op":"undo","checked":before["digest"]}))?;
    assert_eq!(song.view["score"], before["score"]);
    assert!(song.preview()? == original);
    song.edit(json!({"op":"redo","checked":after["digest"]}))?;
    assert_eq!(song.view["score"], after["score"]);
    assert!(song.preview()? == wood);
    Ok(())
}

#[test]
fn lightweight_preset_round_trips_and_song_travels_without_the_library() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let library = dir.path().join("library");
    let mut song = Song::new(dir.path())?;
    song.note()?;
    song.edit(
        json!({"op":"plugin_set","track":"lead","params":{"tone/drive":0.75,"filter/res":0.625}}),
    )?;
    let expected = song.preview()?;
    let saved = song.request(json!({"op":"save_preset","track":"lead","name":"Copper",
        "library_dir":library,"bank":"Metals","author":"Ari","tags":["Tuned"]}))?;
    assert_eq!(saved["saved"], true);
    assert!(saved["id"].as_str().unwrap().starts_with("user:"));
    let path = Path::new(saved["path"].as_str().unwrap());
    assert_eq!(path.extension().unwrap(), "pactpreset");
    let file: Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(file["preset"]["params"], song.lead()["params"]);
    assert!(file.get("wasm_b64").is_none() && file.get("source").is_none());
    let parent = path.parent().unwrap();
    fs::write(parent.join("broken.pactpreset"), b"{")?;
    let mut incompatible = file.clone();
    incompatible["plugin_id"] = json!("org.pact.other");
    fs::write(
        parent.join("other.pactpreset"),
        serde_json::to_vec(&incompatible)?,
    )?;
    let catalog = song.request(json!({"op":"list_presets","track":"lead",
        "library_dir":library,"query":"tuned"}))?;
    assert_eq!(catalog["presets"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["presets"][0]["id"], saved["id"]);
    assert_eq!(catalog["presets"][0]["bank"], "Metals");
    song.load("factory:wood")?;
    assert!(song.preview()? != expected);
    let draft = song.audition(json!({"track":"lead","library_dir":library,"id":saved["id"]}))?;
    assert!(draft == expected[128..]);
    song.edit(json!({"op":"load_preset","track":"lead","library_dir":library,"id":saved["id"]}))?;
    assert!(song.preview()? == expected);
    assert_eq!(song.lead()["preset"]["source"], "user");
    assert_eq!(song.lead()["preset"]["modified"], false);
    fs::remove_file(path)?;
    let destination = dir.path().join("elsewhere");
    fs::create_dir(&destination)?;
    let copy = destination.join("copy.phlp");
    philoop_music::copy_workspace(song.desk.path()?, &copy)?;
    let mut desk = Desk::default();
    let view = desk.request(&json!({"op":"open","path":copy}), false)?;
    let reopened = Song { desk, view };
    assert_eq!(reopened.lead(), song.lead());
    assert!(reopened.preview()? == expected);
    Ok(())
}

#[test]
fn a_plugin_and_two_different_desktop_homes_use_one_pact_library() -> Result<()> {
    use philoop_engine::pact::{
        library::PresetLibrary,
        presets::{PresetAction, PresetSession},
    };
    use std::{io::Write, process::Stdio};

    let dir = tempfile::tempdir()?;
    let shared = dir.path().join("pact");
    let mut song = Song::new(dir.path())?;
    song.load("factory:wood")?;
    let open = json!({"op":"open","path":song.desk.path()?});
    let run = |home: &str, mut command: Value| -> Result<Value> {
        command["token"] = song.view["token"].clone();
        let mut child = philoop_engine::helper(env!("CARGO_BIN_EXE_philoop-agent"))
            .env("PHILOOP_HOME", dir.path().join(home))
            .env("PACT_PRESET_HOME", &shared)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        writeln!(child.stdin.take().unwrap(), "{open}\n{command}")?;
        let output = child.wait_with_output()?;
        assert!(output.status.success());
        let text = std::str::from_utf8(&output.stdout)?;
        let reply: Value = serde_json::from_str(text.lines().last().unwrap())?;
        assert!(reply.get("error").is_none(), "{reply}");
        Ok(reply)
    };
    let saved = run(
        "one",
        json!({"op":"save_preset","track":"lead","name":"Cedar"}),
    )?;
    assert!(Path::new(saved["path"].as_str().unwrap()).starts_with(&shared));
    let bundle = pact::load_bundle(
        &dir.path()
            .join(song.lead()["files"]["bundle"].as_str().unwrap()),
    )?;
    let mut plugin = PresetSession::with_library(
        pact::shared_engine()?,
        &bundle,
        PresetLibrary::new(&shared),
        48_000.,
        64,
    )?;
    plugin.perform(PresetAction::LoadId(saved["id"].as_str().unwrap().into()))?;
    assert_eq!(
        plugin.instance().writable_params()?,
        *song.lead()["params"].as_object().unwrap()
    );
    plugin.set_param("filter/res", 0.125)?;
    let second = plugin.perform(PresetAction::Save {
        info: pact::presets::PresetInfo {
            name: "Ash".into(),
            ..Default::default()
        },
        path: None,
    })?;
    let catalog = run(
        "two",
        json!({"op":"list_presets","track":"lead","query":"user"}),
    )?;
    assert_eq!(catalog["presets"][0]["id"], second.id);
    assert_eq!(catalog["presets"][1]["id"], saved["id"]);
    let loaded = run(
        "two",
        json!({"op":"load_preset","track":"lead","id":second.id}),
    )?;
    assert_eq!(
        loaded["score"]["instruments"]["lead"]["params"]["filter/res"],
        0.125
    );
    Ok(())
}

#[test]
fn repeated_names_get_distinct_ids_and_explicit_overwrite_preserves_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = Song::new(dir.path())?;
    let library = dir.path().join("library");
    let save = json!({"op":"save_preset","track":"lead","name":"Wood","library_dir":library});
    let first = song.request(save.clone())?;
    song.load("factory:glass")?;
    let second = song.request(save.clone())?;
    assert_ne!(first["id"], second["id"]);
    assert_ne!(first["path"], second["path"]);
    let list = song.request(json!({"op":"list_presets","track":"lead","query":"Wood",
        "library_dir":library}))?;
    assert_eq!(list["presets"].as_array().unwrap().len(), 3);
    let recall = |preset: &Value| {
        json!({"op":"load_preset","track":"lead",
        "id":preset["id"],"library_dir":library})
    };
    song.edit(recall(&first))?;
    assert_eq!(song.lead()["params"]["tone/drive"], 2.0);
    song.load("factory:wood")?;
    let mut replace = save;
    replace["overwrite"] = json!(true);
    let changed = song.request(replace)?;
    assert_eq!(changed["id"], first["id"]);
    assert_eq!(changed["path"], first["path"]);
    song.edit(recall(&second))?;
    assert_eq!(song.lead()["params"]["tone/drive"], 0.875);
    song.edit(recall(&first))?;
    assert_eq!(song.lead()["params"]["tone/drive"], 8.0);
    Ok(())
}

#[test]
fn effects_switch_programs_in_place_and_share_user_sounds_between_instances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = Song::new(dir.path())?;
    song.note()?;
    let presets = json!([{"id":"soft","name":"Soft","params":{"gain":0.125}}]);
    song.edit(json!({"op":"add_effect","track":"lead","slot":1,
        "pact_file":FX,"pact_presets":presets}))?;
    let first = song.view["id"].clone();
    song.edit(json!({"op":"automation","track":"lead","parameter":format!("effect/{}/gain", first.as_str().unwrap()),
        "lane":{"points":[[0,1.0],[960,0.0]]}}))?;
    let playlist = song.view["score"]["playlist"].clone();
    song.edit(json!({"op":"load_preset","effect":first,"id":"factory:soft"}))?;
    assert_eq!(song.view["score"]["playlist"], playlist);
    let path = dir.path().join("quiet.pactpreset");
    song.request(json!({"op":"save_preset","effect":first,"name":"Quiet","path":path}))?;
    song.edit(json!({"op":"add_effect","track":"lead","slot":2,"kind":"gain"}))?;
    song.edit(json!({"op":"replace_effect","track":"lead","slot":2,
        "pact_file":FX,"pact_presets":presets}))?;
    let second = song.view["id"].as_str().unwrap().to_owned();
    let draft = song.audition(json!({"effect":second,"path":path}))?;
    song.edit(json!({"op":"load_preset","effect":second,"path":path}))?;
    assert!(draft == song.preview()?[128..]);
    assert_eq!(
        song.view["score"]["effects"][&second]["params"]["gain"],
        0.125
    );
    song.edit(json!({"op":"load_preset","effect":second,"id":"factory:soft"}))?;
    assert_eq!(
        song.view["score"]["effects"][&second]["preset"]["source"],
        "factory"
    );
    assert!(song
        .request(json!({"op":"load_preset","track":"lead","path":path}))
        .is_err());
    Ok(())
}

#[test]
fn invalid_preset_requests_are_atomic_and_reject_changed_cores() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut song = Song::new(dir.path())?;
    let mut bad = json!({"op":"pact_pack","wasm_file":dir.path().join("acid.wasm"),
        "out":dir.path().join("bad.pact"),"pact_presets":[bank()[0],bank()[0]]});
    assert!(song.desk.request(&bad, false).is_err());
    bad["pact_presets"] = json!([{"id":"bad","name":"Unknown","params":{"no-param":1.0}}]);
    assert!(song.desk.request(&bad, false).is_err());
    assert!(!dir.path().join("bad.pact").exists());
    let path = dir.path().join("saved.pactpreset");
    let save = json!({"op":"save_preset","track":"lead","name":"Lead","path":path});
    song.request(save.clone())?;
    let original = fs::read(&path)?;
    let missing = dir.path().join("missing");
    let invalid = dir.path().join("invalid.pactpreset");
    let mut file: Value = serde_json::from_slice(&original)?;
    file["preset"]["params"]["filter/res"] = json!(2.0);
    fs::write(&invalid, serde_json::to_vec(&file)?)?;
    for cmd in [
        save,
        json!({"op":"save_preset","track":"lead","name":" ","library_dir":missing}),
        json!({"op":"save_preset","track":"lead","name":"Bad","path":path,"overwrite":1}),
        json!({"op":"save_preset","track":"lead","name":"Bad","path":path,"library_dir":missing,"overwrite":true}),
        json!({"op":"load_preset","track":"lead","path":invalid}),
        json!({"op":"preview_preset","track":"lead","path":invalid,"start":0,"stop":10}),
        json!({"op":"load_preset","track":"lead","id":"factory:absent"}),
        json!({"op":"load_preset","track":"lead","id":"default","path":path}),
        json!({"op":"load_preset","track":"lead","effect":"other","id":"default"}),
        json!({"op":"add_track","kind":"instrument","pact_presets":bank()}),
        json!({"op":"add_effect","track":"lead","kind":"gain","pact_presets":bank()}),
        json!({"op":"instrument","track":"lead","pact_file":dir.path().join("acid.pact"),"pact_presets":[bank()[0]]}),
        json!({"op":"instrument","track":"lead","pact_file":SYNTH,"pact_presets":[bank()[0],bank()[0]]}),
        json!({"op":"instrument","track":"lead","pact_file":SYNTH,"pact_presets":[
            {"id":"bad","name":"Unknown control","params":{"missing":0.1}}]}),
    ] {
        assert!(song.request(cmd.clone()).is_err(), "{cmd}");
    }
    assert!(!missing.exists());
    assert_eq!(fs::read(&path)?, original);
    let before = song.view["token"].clone();
    let bundle = pact::load_bundle(Path::new(SYNTH))?;
    let mut wasm = bundle.decode_wasm().unwrap();
    wasm.extend_from_slice(b"\x00\x02\x01x");
    let changed = pact::spec::PluginBundle::from_wasm(bundle.manifest, &wasm).unwrap();
    let file = dir.path().join("changed.pact");
    fs::write(&file, serde_json::to_vec(&changed)?)?;
    song.edit(json!({"op":"instrument","track":"lead","pact_file":file,"pact_presets":bank()}))?;
    assert!(song
        .request(json!({"op":"load_preset","track":"lead","path":path}))
        .is_err());
    assert!(song
        .desk
        .request(
            &json!({"op":"load_preset","track":"lead","token":before,
        "id":"factory:wood"}),
            false
        )
        .is_err());
    let inspected = song.desk.request(&json!({"op":"inspect"}), false)?;
    assert_eq!(inspected["token"], song.view["token"]);
    assert_eq!(inspected["score"], song.view["score"]);
    Ok(())
}
