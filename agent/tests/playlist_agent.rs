mod fixture;

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdout, Stdio},
};

const WARM_SUB: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tests/fixtures/pact/warm-sub.pact"
);

struct Caller {
    child: Child,
    reader: BufReader<ChildStdout>,
    mcp: bool,
}
impl Caller {
    fn start(mcp: bool) -> Result<Self> {
        Self::start_in(mcp, None)
    }
    fn start_in(mcp: bool, home: Option<&std::path::Path>) -> Result<Self> {
        Self::session(mcp, home, None)
    }
    fn session(mcp: bool, home: Option<&std::path::Path>, id: Option<uuid::Uuid>) -> Result<Self> {
        Self::launch(mcp, home, id, false)
    }
    fn launch(
        mcp: bool,
        home: Option<&std::path::Path>,
        id: Option<uuid::Uuid>,
        keep_timing: bool,
    ) -> Result<Self> {
        let mut cmd = philoop_engine::helper(env!("CARGO_BIN_EXE_philoop-agent"));
        if keep_timing {
            cmd.env("PHILOOP_KEEP_TIMING", "1");
        } else {
            cmd.env_remove("PHILOOP_KEEP_TIMING");
        }
        if let Some(id) = id {
            cmd.env("PHILOOP_AGENT_SESSION", id.to_string());
        }
        if let Some(home) = home {
            cmd.env("PHILOOP_HOME", home);
        }
        if mcp {
            cmd.arg("--mcp");
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self { child, reader, mcp };
        if mcp {
            let init=client.post(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}))?;
            assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
            let info = client.post(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))?;
            assert_eq!(info["result"]["tools"][0]["name"], "philoop");
        }
        Ok(client)
    }
    fn exchange(&mut self, cmd: Value) -> Result<String> {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{cmd}")?;
        input.flush()?;
        let mut line = String::new();
        self.reader.read_line(&mut line)?;
        Ok(line)
    }
    fn post(&mut self, cmd: Value) -> Result<Value> {
        Ok(serde_json::from_str(&self.exchange(cmd)?)?)
    }
    fn tool(&mut self, cmd: Value) -> Result<Value> {
        let mut v = self.post(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "philoop", "arguments": cmd}
        }))?;
        let r = v.get_mut("result").context("No tool result")?.take();
        ensure!(r["isError"] != true, "{r}");
        Ok(r)
    }
    fn response(&mut self, cmd: Value) -> Result<String> {
        if !self.mcp {
            return self.exchange(cmd);
        }
        let mut r = self.tool(cmd)?;
        match r.pointer_mut("/content/0/text").map(Value::take) {
            Some(Value::String(s)) => Ok(s),
            _ => anyhow::bail!("No command response"),
        }
    }
    fn call(&mut self, cmd: Value) -> Result<Value> {
        if self.mcp && cmd["op"] == "listen" {
            return self.tool(cmd);
        }
        let v: Value = serde_json::from_str(&self.response(cmd)?)?;
        if !self.mcp {
            ensure!(v.get("error").is_none(), "{}", v["error"]);
        }
        Ok(v)
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}

fn preview_frames(reply: &str) -> Result<Vec<[f32; 2]>> {
    #[derive(Deserialize)]
    struct Preview {
        target: String,
        targets: BTreeMap<String, Vec<[f32; 2]>>,
        #[serde(flatten)]
        fields: BTreeMap<String, Value>,
    }
    let mut preview: Preview = serde_json::from_str(reply)?;
    if let Some(error) = preview.fields.get("error") {
        anyhow::bail!("{error}");
    }
    preview
        .targets
        .remove(&preview.target)
        .context("Missing preview target")
}

#[test]
fn preview_requires_the_selected_stereo_audio_and_no_error() -> Result<()> {
    let mut p = json!({"target":"mix","targets":{"stem":[[0,0]],"mix":[[0.5,-0.25],[0,1]]}});
    assert_eq!(preview_frames(&p.to_string())?, [[0.5, -0.25], [0., 1.]]);
    p["error"] = json!("failed");
    assert!(preview_frames(&p.to_string()).is_err());
    assert!(preview_frames(r#"{"target":"mix","targets":{"stem":[]}}"#).is_err());
    assert!(preview_frames(r#"{"target":"mix","targets":{"mix":[[0]]}}"#).is_err());
    Ok(())
}

#[test]
fn cli_and_mcp_select_and_clear_only_the_requested_plugin_view() -> Result<()> {
    let gain = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/pact/gain.pact"
    );
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut client = Caller::start(mcp)?;
        let new = client.call(json!({"op":"new","path":dir.path().join("gain.phlp")}))?;
        let add = |token: &Value| json!({"op":"add_effect","track":"master","token":token,"pact_file":gain});
        let first = client.call(add(&new["token"]))?;
        let second = client.call(add(&first["token"]))?;
        let inspect = json!({"op":"plugin_inspect","effect":first["id"]});
        let help = client.call(json!({"op":"describe","operation":"plugin_view"}))?;
        let mut command = help["example"].clone();
        command["token"] = second["token"].clone();
        command["effect"] = first["id"].clone();
        for bad in [
            json!({"title":"Legacy","body":{"type":"knob","param":"gain"}}),
            json!({"title":"Invalid","controls":[{"param":"gain","type":"knob"}]}),
            json!({"title":"Missing","controls":[{"param":"missing"}]}),
            json!({"title":"Twice","controls":[{"param":"gain"},{"param":"gain"}]}),
            json!({"title":"Invalid","controls":[{"param":"gain","label":"\n"}]}),
        ] {
            let mut invalid = command.clone();
            invalid["view"] = bad;
            assert!(client.call(invalid).is_err());
        }
        let mut both = command.clone();
        both["clear"] = json!(true);
        assert!(client.call(both).is_err());
        let focused = client.call(command.clone())?;
        let selected = client.call(inspect.clone())?;
        assert_eq!(selected["active_view"], command["view"]);
        let other = client.call(json!({"op":"plugin_inspect","effect":second["id"]}))?;
        assert_eq!(other["active_view"], Value::Null);
        let mut expected = second["score"].clone();
        let id = first["id"].as_str().unwrap();
        expected["effects"][id]["view"] = command["view"].clone();
        assert_eq!(focused["score"], expected);
        let cleared = client
            .call(json!({"op":"plugin_view","effect":id,"token":focused["token"],"clear":true}))?;
        assert_eq!(cleared["score"], second["score"]);
        assert_eq!(client.call(inspect)?["active_view"], Value::Null);
    }
    Ok(())
}

#[test]
fn live_timing_lock_checks_the_result_of_each_write() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("parts.phlp");
        let id = Some(uuid::Uuid::new_v4());
        let mut free = Caller::session(false, None, id)?;
        let start = free.call(json!({"op":"new","path":path}))?;
        let tempo = free.call(json!({"op":"tempo","token":start["token"],"bpm":164}))?;
        let mut part = Caller::launch(mcp, None, id, true)?;
        part.call(json!({"op":"open","path":path}))?;
        let t = &tempo["token"];
        let preview = part.call(json!({"op":"preview_revert","token":t,"target":t}))?;
        for cmd in [
            json!({"op":"tempo","token":t,"bpm":92}),
            json!({"op":"swing","token":t,"swing":0.2}),
            json!({"op":"edit","token":t,"edits":[{"path":["playlist","swing"],"value":0.25}]}),
            json!({"op":"arrange","token":t,"edits":[{"path":["meter"],"value":[3,4]}]}),
            json!({"op":"automation","token":t,"track":"master","parameter":"tempo",
                "lane":{"mode":"step","points":[[0,120],[960,60]]}}),
            json!({"op":"undo","token":t,"checked":preview["digest"]}),
            json!({"op":"revert","token":t,"target":t,"checked":preview["digest"]}),
        ] {
            let error = part.call(cmd.clone()).unwrap_err();
            assert!(
                error.to_string().contains("Song timing is locked"),
                "{cmd} {error}"
            );
        }
        assert_eq!(part.call(json!({"op":"inspect"}))?["token"], *t);
        let added = part.call(
            json!({"op":"add_track","token":start["token"],"kind":"instrument","id":"piano"}),
        )?;
        assert_eq!(added["applied_to"], *t);
        assert_eq!(added["score"]["tempo"], tempo["score"]["tempo"]);
        let local = part.call(json!({"op":"sequence","token":added["token"],"operations":[
            {"op":"track","track":"piano","swing_mix":0.5},{"op":"tempo","bpm":92}]}))?;
        assert_eq!(local["failed_index"], 1, "{local}");
        assert_eq!(local["receipts"].as_array().unwrap().len(), 1);
        assert!(local["stopped"]
            .as_str()
            .unwrap()
            .contains("Song timing is locked"));
        assert_eq!(
            part.call(json!({"op":"inspect"}))?["score"]["tempo"],
            tempo["score"]["tempo"]
        );
        let curve = part.call(json!({"op":"add_automation","token":local["token"],"id":"1"}))?;
        let link = json!({"op":"link_automation","token":curve["token"],"id":"1","track":"master","parameter":"tempo"});
        let error = part.call(link.clone()).unwrap_err();
        assert!(
            error.to_string().contains("Song timing is locked"),
            "{error}"
        );
        free.call(link)?;
    }
    Ok(())
}

#[test]
fn chats_catch_up_on_unseen_edits_and_keep_independent_undo_stacks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("shared.phlp");
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    let mut a = Caller::session(false, None, Some(first))?;
    let mut b = Caller::session(true, None, Some(second))?;
    let start = a.call(json!({"op":"new","path":path}))?;
    b.call(json!({"op":"open","path":path}))?;
    let speed = a.call(json!({"op":"tempo","token":start["token"],"bpm":130}))?;
    let info = b.call(json!({"op":"inspect"}))?;
    assert_eq!(
        info["activity"]["changes"][0]["actor"],
        format!("agent/{first}")
    );
    assert_eq!(
        info["activity"]["changes"][0]["summary"][0],
        "Tempo 130 BPM"
    );
    assert_eq!(info["can_undo"], false);
    assert!(b.call(json!({"op":"inspect"}))?.get("activity").is_none());
    let swing = b.call(json!({"op":"swing","token":start["token"],"swing":0.2}))?;
    assert_eq!(swing["applied_to"], speed["token"]);
    let current = a.call(json!({"op":"inspect"}))?;
    assert_eq!(current["undo_target"], speed["token"]);
    assert_eq!(
        current["activity"]["changes"][0]["actor"],
        format!("agent/{second}")
    );
    assert_eq!(swing["undo_target"], swing["token"]);
    let proposal =
        a.call(json!({"op":"preview_revert","token":current["token"],"target":speed["token"]}))?;
    let reversed =
        a.call(json!({"op":"undo","token":current["token"],"checked":proposal["digest"]}))?;
    assert_eq!(reversed["score"]["playlist"]["swing"], 0.2);
    assert_eq!(reversed["score"]["tempo"], start["score"]["tempo"]);
    let mut last = reversed["token"].clone();
    for bpm in 100..122 {
        let v = a.call(json!({"op":"tempo","token":last,"bpm":bpm}))?;
        last = v["token"].clone();
    }
    let page = b.call(json!({"op":"activity","since":swing["token"]}))?;
    assert_eq!(page["more"], true);
    assert_eq!(page["through"], last);
    assert_eq!(page["changes"].as_array().unwrap().len(), 20);
    assert_eq!(b.call(json!({"op":"inspect"}))?["activity"], page);
    a.call(json!({"op":"tempo","token":last,"bpm":148}))?;
    let rest = b.call(json!({"op":"activity","since":page["next"],"token":page["through"]}))?;
    assert_eq!(rest["next"], last);
    assert_eq!(rest["changes"].as_array().unwrap().len(), 3);
    assert_eq!(rest["more"], false);
    let tail = b.call(json!({"op":"inspect"}))?;
    assert_eq!(tail["activity"]["since"], page["next"]);
    assert_eq!(tail["activity"]["changes"].as_array().unwrap().len(), 4);
    assert!(b.call(json!({"op":"inspect"}))?.get("activity").is_none());
    let change = b.call(json!({"op":"changes","since":last}))?;
    assert_eq!(change["changes"][0]["edits"][0]["value"][0][1], 148);
    assert!(b
        .call(json!({"op":"changes","since":last,"token":last}))
        .is_err());
    assert!(a
        .call(json!({"op":"activity","since":"different.0"}))
        .is_err());
    Ok(())
}

#[test]
fn activity_skips_only_this_chat_and_pages_across_its_own_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("shared.phlp");
    let chat = uuid::Uuid::new_v4();
    let peer = uuid::Uuid::new_v4();
    let mut writer = Caller::session(false, None, Some(chat))?;
    let mut reader = Caller::session(true, None, Some(chat))?;
    let mut other = Caller::session(false, None, Some(peer))?;
    let start = writer.call(json!({"op":"new","path":path}))?;
    reader.call(json!({"op":"open","path":path}))?;
    other.call(json!({"op":"open","path":path}))?;
    let tempo = |client: &mut Caller, base: &Value, bpm: u32| {
        client.call(json!({"op":"tempo","token":base["token"],"bpm":bpm}))
    };
    let first = tempo(&mut writer, &start, 128)?;
    let own = tempo(&mut writer, &first, 129)?;
    assert!(reader
        .call(json!({"op":"inspect"}))?
        .get("activity")
        .is_none());
    let mut head = own.clone();
    for bpm in 100..120 {
        head = tempo(&mut other, &head, bpm)?;
    }
    let before_gap = head["token"].clone();
    for i in 0..103 {
        head = tempo(&mut writer, &head, 120 + i % 2)?;
    }
    let after_gap = head["token"].clone();
    let last = tempo(&mut other, &head, 132)?;
    let bounded = reader.call(json!({"op":"activity","since":before_gap,"token":after_gap}))?;
    assert_eq!(bounded["changes"], json!([]));
    assert_eq!(bounded["next"], after_gap);
    assert_eq!(bounded["more"], false);
    let page = reader.call(json!({"op":"inspect"}))?["activity"].clone();
    assert_eq!(page["since"], own["token"]);
    assert_eq!(page["next"], after_gap);
    assert_eq!(page["more"], true);
    let rows = page["changes"].as_array().unwrap();
    assert_eq!(rows.len(), 20);
    assert!(rows
        .iter()
        .all(|row| row["actor"] == format!("agent/{peer}")));
    let mixed = reader.call(json!({"op":"swing","token":after_gap,"swing":0.15}))?;
    assert_eq!(mixed["activity"]["since"], after_gap);
    assert_eq!(mixed["activity"]["next"], mixed["token"]);
    assert_eq!(mixed["activity"]["changes"].as_array().unwrap().len(), 1);
    assert_eq!(mixed["activity"]["changes"][0]["token"], last["token"]);
    assert!(reader
        .call(json!({"op":"inspect"}))?
        .get("activity")
        .is_none());
    for op in ["activity", "changes"] {
        let mut cmd = json!({"op":op,"since":last["token"]});
        if op == "activity" {
            assert!(reader
                .call(json!({"op":op,"since":last["token"],"include_self":1}))
                .is_err());
            assert_eq!(reader.call(cmd.clone())?["changes"], json!([]));
            cmd["include_self"] = json!(true);
        }
        let all = reader.call(cmd)?;
        assert_eq!(all["changes"][0]["actor"], format!("agent/{chat}"));
        assert_eq!(all["next"], mixed["token"]);
    }
    Ok(())
}

#[test]
fn describe_guides_a_listen_edit_and_checked_undo_without_a_manual() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("beat.phlp");
        let hit = dir.path().join("hit.wav");
        fixture::write_sound(&hit, "Kick")?;
        let mut client = Caller::start(mcp)?;
        let guide = client.call(json!({"op":"describe"}))?;
        let commands = &guide["commands"];
        let operations = guide["operations"].as_array().unwrap();
        for operation in operations {
            let op = operation.as_str().unwrap();
            let summary = &commands[op]["summary"];
            assert!(
                summary.is_string() || guide["playlist"][op].is_string(),
                "{op}"
            );
        }
        for (op, help) in commands.as_object().unwrap() {
            assert!(operations.iter().any(|name| name == op));
            assert_eq!(&help["example"]["op"], op);
        }
        for op in philoop_agent::PLANNED.iter().chain(philoop_agent::FILED) {
            assert!(operations.iter().any(|name| name == op), "{op}");
        }
        let cable = client.call(json!({"op":"describe","operation":"connect"}))?;
        assert_eq!(
            cable["fields"],
            json!(["track", "to", "new_insert", "from", "gain", "pre", "remove"])
        );
        assert!(cable["example"].get("from").is_none());
        assert_eq!(cable["example"]["track"], "midi/kick.1");
        assert_eq!(cable["example"]["new_insert"], "Insert");
        let clip = client.call(json!({"op":"describe","operation":"add_clip"}))?;
        assert!(clip["example"].get("track").is_none());
        for (operation, fields) in [
            ("add_pattern", json!(["name", "id"])),
            ("place_pattern", json!(["pattern", "tick", "row", "id"])),
            ("delete_pattern", json!(["pattern"])),
        ] {
            let guide = client.call(json!({"op":"describe","operation":operation}))?;
            assert_eq!(guide["fields"], fields);
            assert_eq!(guide["example"]["op"], operation);
        }
        let notes = client.call(json!({"op":"describe","operation":"notes"}))?;
        assert_eq!(notes["example"]["clip"], "midi.1");
        assert_eq!(notes["example"]["set"]["hit"], guide["playlist"]["note"]);
        assert_eq!(
            notes["fields"],
            json!(["clip", "instrument", "set", "remove"])
        );
        assert_eq!(notes["example"]["instrument"], "snare");
        let listen = client.call(json!({"op":"describe","operation":"listen"}))?;
        assert_eq!(listen, commands["listen"]);
        assert_eq!(
            listen["arguments"]["properties"]["windows"]["items"]["properties"]["instrument"]
                ["type"],
            "string"
        );
        assert!(client
            .call(json!({"op":"describe","operation":"unknown"}))
            .is_err());
        let mut create = commands["new"]["example"].clone();
        create["path"] = json!(path);
        let empty = client.call(create)?;
        let mut import = guide["examples"]["import"].clone();
        import["path"] = json!(hit);
        import["token"] = empty["token"].clone();
        let song = client.call(import)?;
        let mut window = listen["example"].clone();
        window["token"] = song["token"].clone();
        let original = client.call(window.clone())?;
        let example = |op: &str, token: &Value| {
            let mut request = commands[op]["example"].clone();
            request["token"] = token.clone();
            request
        };
        for op in [
            "start_monitor",
            "audition",
            "pull",
            "cancel",
            "stop_monitor",
        ] {
            let reply = client.call(example(op, &song["token"]))?;
            if op == "pull" {
                assert_eq!(reply["audio"].as_array().unwrap().len(), 2400);
            }
        }
        let draft = client.response(example("preview", &song["token"]))?;
        let edit = client.call(example("edit", &song["token"]))?;
        let fresh = philoop_music::render(
            &path,
            edit["token"].as_str().unwrap(),
            0,
            2400,
            philoop_music::Registry::default(),
        )?;
        assert!(preview_frames(&draft)? == fresh);
        assert!(client.call(window.clone()).is_err());
        let current = client.call(commands["inspect"]["example"].clone())?;
        assert_eq!(current["token"], edit["token"]);
        window["token"] = current["token"].clone();
        let pair = client.call(window.clone())?;
        assert!(original["content"][1]["data"].is_string());
        assert_eq!(pair["content"][1], original["content"][1]);
        assert_eq!(
            pair["content"][2]["data"],
            STANDARD.encode(philoop_agent::listen::wav(48000, &fresh, true)?)
        );
        assert_ne!(pair["content"][2]["data"], original["content"][1]["data"]);
        let mut preview = example("preview_revert", &current["token"]);
        preview["target"] = current["undo_target"].clone();
        let proposal = client.call(preview)?;
        assert_eq!(proposal["digest"], song["digest"]);
        let mut undo = example("undo", &current["token"]);
        undo["checked"] = current["digest"].clone();
        assert!(client.call(undo.clone()).is_err());
        undo["checked"] = proposal["digest"].clone();
        let restored = client.call(undo)?;
        assert_eq!(restored["score"], song["score"]);
        window["token"] = restored["token"].clone();
        assert_eq!(client.call(window)?["content"][2], original["content"][1]);
    }
    Ok(())
}

#[test]
fn cli_and_mcp_discover_the_song_controls_and_saved_lanes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("controls.phlp");
    fixture::create(&path)?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let guide = mcp.call(json!({"op":"describe","operation":"parameters"}))?;
    assert_eq!(guide["example"]["op"], "parameters");
    cli.call(json!({"op":"open","path":path}))?;
    mcp.call(json!({"op":"open","path":path}))?;
    let before = cli.call(json!({"op":"inspect"}))?;
    let read = json!({"op":"parameters","track":"keys"});
    let catalog = mcp.call(read.clone())?;
    assert_eq!(catalog, cli.call(read.clone())?);
    assert_eq!(catalog["token"], before["token"]);
    let controls = &catalog["parameters"];
    let key = "effect/colour/Brightness";
    let brightness = &controls[key];
    assert_eq!(brightness["unit"], "Hz");
    assert_eq!(brightness["base"], 3600.0);
    assert_eq!(brightness["max"], 20000.0);
    assert_eq!(brightness["default_mode"], "linear");
    assert!(brightness["lane"].is_null());
    assert_eq!(controls["gain"]["display"], "gain");
    assert_eq!(controls["pan"]["display"], "pan");
    assert_eq!(controls["slot/colour/mix"]["display"], "percent");
    assert_eq!(controls["mute"]["default_mode"], "step");
    assert!(controls.get("tempo").is_none());
    let master = cli.call(json!({"op":"parameters","track":"master"}))?;
    assert_eq!(master["track"], "backing");
    assert!(master["parameters"]["tempo"].is_object());
    assert!(master["parameters"].get(key).is_none());
    for invalid in [
        json!({"op":"parameters"}),
        json!({"op":"parameters","track":"unknown"}),
        json!({"op":"parameters","track":"keys","lane":{}}),
    ] {
        assert!(mcp.call(invalid).is_err());
    }
    assert_eq!(before, cli.call(json!({"op":"inspect"}))?);
    let saved = cli.call(json!({
        "op":"automation","token":catalog["token"],"track":catalog["track"],"parameter":key,
        "lane":{"points":[[0,brightness["max"]]],"mode":"step"}
    }))?;
    assert!(mcp
        .call(json!({"op":"parameters","track":"keys","token":before["token"]}))
        .is_err());
    let after = mcp.call(read)?;
    assert_eq!(after["token"], saved["token"]);
    assert_eq!(after["parameters"][key]["base"], brightness["base"]);
    assert_eq!(after["parameters"][key]["lane"], json!({"mode":"step"}));
    Ok(())
}

#[test]
fn cli_and_mcp_share_one_meter() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("meter.phlp");
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let described = mcp.call(json!({"op":"describe"}))?;
    assert!(described["playlist"]["time"]
        .as_str()
        .is_some_and(|text| text.contains("meter")));
    let new = cli.call(json!({"op":"new","path":path,"playlist":true,"bpm":90}))?;
    mcp.call(json!({"op":"open","path":path}))?;
    let waltz = mcp.call(
        json!({"op":"arrange","token":new["token"],"edits":[{"path":["meter"],"value":[3,4]}]}),
    )?;
    let seen = cli.call(json!({"op":"inspect"}))?;
    assert_eq!(seen["token"], waltz["token"]);
    assert_eq!(seen["score"]["meter"], json!([3, 4]));
    let compound = cli.call(
        json!({"op":"arrange","token":waltz["token"],"edits":[{"path":["meter"],"value":[12,8]}]}),
    )?;
    assert_eq!(compound["score"]["playlist"], new["score"]["playlist"]);
    assert_eq!(
        mcp.call(json!({"op":"inspect"}))?["score"]["meter"],
        json!([12, 8])
    );
    Ok(())
}

#[test]
fn cli_and_mcp_change_the_tempo_and_keep_things_on_their_bars() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("tempo.phlp");
    let wav = dir.path().join("hit.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.25, -0.5]; 12000], false)?,
    )?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let described = mcp.call(json!({"op":"describe"}))?;
    assert!(described["operations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|op| op == "tempo"));
    assert!(described["playlist"]["tempo"]
        .as_str()
        .is_some_and(|text| text.contains("on its bar")));
    let new = cli.call(json!({"op":"new","path":path,"playlist":true}))?;
    assert_eq!(new["score"]["tempo"], json!([[0, 140]]));
    mcp.call(json!({"op":"open","path":path}))?;
    let beat = |bpm: Value, beats: u64| {
        philoop_music::beat_frame(&json!({"tempo":[[0, bpm]]}), 48000, &json!(beats)).unwrap()
    };
    let marked = mcp.call(json!({"op":"arrange","token":new["token"],"edits":[
        {"path":["playlist","markers","Drop"],"value":8 * 960}]}))?;
    let placed = cli.call(
        json!({"op":"import","path":wav,"start":beat(json!(140), 4),"token":marked["token"]}),
    )?;
    assert_eq!(placed["id"], "hit");
    let before = &placed["score"]["clips"]["hit"]["span"];
    assert_eq!(
        *before,
        json!([beat(json!(140), 4), beat(json!(140), 4) + 12000])
    );
    let slower = mcp.call(json!({"op":"tempo","token":placed["token"],"bpm":120}))?;
    let seen = cli.call(json!({"op":"inspect"}))?;
    assert_eq!(seen["token"], slower["token"]);
    assert_eq!(seen["score"]["tempo"], json!([[0, 120]]));
    assert_eq!(seen["score"]["playlist"]["markers"]["Drop"], 7680);
    assert_eq!(
        seen["score"]["clips"]["hit"]["span"],
        json!([96000, 108000])
    );
    assert_eq!(seen["score"]["playlist"], placed["score"]["playlist"]);
    let fine = cli.call(json!({"op":"tempo","token":slower["token"],"bpm":98.125}))?;
    assert_eq!(fine["score"]["tempo"], json!([[0, 98.125]]));
    assert_eq!(fine["score"]["playlist"]["markers"]["Drop"], 7680);
    let start = beat(json!(98.125), 4);
    assert_eq!(
        fine["score"]["clips"]["hit"]["span"],
        json!([start, start + 12000])
    );
    let back =
        mcp.call(json!({"op":"reverse_edit","token":fine["token"],"target":fine["token"]}))?;
    let back =
        cli.call(json!({"op":"reverse_edit","token":back["token"],"target":slower["token"]}))?;
    assert_eq!(back["score"]["tempo"], json!([[0, 140]]));
    assert_eq!(back["score"]["playlist"], placed["score"]["playlist"]);
    assert_eq!(back["score"]["clips"], placed["score"]["clips"]);
    for bpm in [
        json!(9.999),
        json!(522.001),
        json!(140.0001),
        json!("fast"),
        json!(-90),
    ] {
        for client in [&mut cli, &mut mcp] {
            let refused = client
                .call(json!({"op":"tempo","token":back["token"],"bpm":bpm}))
                .err()
                .context("accepted a tempo outside the range")?;
            assert!(refused.to_string().contains("10 to 522 BPM"), "{refused}");
        }
    }
    for bpm in [10, 522] {
        let edge =
            cli.call(json!({"op":"new","path":dir.path().join(format!("{bpm}.phlp")),"bpm":bpm}))?;
        assert_eq!(edge["score"]["tempo"], json!([[0, bpm]]));
    }
    let refused = cli.call(json!({"op":"new","path":dir.path().join("fast.phlp"),"bpm":523}));
    assert!(refused.is_err());
    let classic = dir.path().join("classic.phlp");
    let timeline = mcp.call(json!({"op":"new","path":classic,"playlist":false}))?;
    assert_eq!(timeline["score"]["tempo"], json!([[0, 108]]));
    assert!(mcp
        .call(json!({"op":"tempo","token":timeline["token"],"bpm":120}))
        .is_err());
    Ok(())
}

fn gesture(
    client: &mut Caller,
    receipts: &mut Vec<Value>,
    mut cmd: Value,
    v: &Value,
) -> Result<Value> {
    cmd["token"] = v["token"].clone();
    let next = client.call(cmd.clone())?;
    ensure!(
        next["changed"] == true && next["edit_token"] == next["token"],
        "{cmd} made no edit"
    );
    receipts.push(next["edit_token"].clone());
    Ok(next)
}

fn render(path: &std::path::Path, v: &Value, stop: u64) -> Result<Vec<[f32; 2]>> {
    philoop_music::render(
        path,
        v["token"].as_str().unwrap(),
        0,
        stop,
        philoop_music::Registry::default(),
    )
}

#[test]
fn cli_and_mcp_build_a_song_from_the_empty_project() -> Result<()> {
    const BAR: u64 = 96000;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("tracks.phlp");
    let wav = dir.path().join("Clap.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.5, 0.25]; 4800], false)?,
    )?;
    let bass_wav = dir.path().join("Sub Bass.wav");
    let bass_frames = fixture::write_sound(&bass_wav, "Bass")?;
    let kick_wav = dir.path().join("Kick.wav");
    let kick_frames = fixture::write_sound(&kick_wav, "Kick")?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let described = mcp.call(json!({"op":"describe"}))?;
    let operations = described["operations"].as_array().unwrap();
    for op in [
        "add_track",
        "track",
        "connect",
        "graph_position",
        "lane",
        "solo",
        "delete_track",
        "clone_track",
        "move_track",
        "move_playlist_track",
        "move_card",
        "group_tracks",
        "add_automation",
        "automation_curve",
        "automation_clip",
        "link_automation",
        "track_eq",
        "instrument",
        "load_sample",
        "sampler",
        "add_pattern",
        "place_pattern",
        "delete_pattern",
        "add_clip",
        "notes",
        "clip",
        "duplicate_clip",
        "unlink_clip",
        "move_clip",
        "delete_clip",
        "trim_clip",
        "slice_clip",
        "mute_clip",
        "slip_clip",
        "group_clips",
        "merge_clips",
        "import",
        "audio_source",
        "place_audio",
        "add_effect",
        "replace_effect",
        "move_effect",
        "effect_mix",
        "remove_effect",
        "route_effect",
    ] {
        assert!(operations.iter().any(|o| o == op), "{op}");
        assert!(described["playlist"][op].is_string(), "{op}");
    }
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    assert!(text(&described["session"]).contains("no instruments"));
    assert!(text(&described["playlist"]["model"]).contains("kind (instrument, audio or bus)"));
    assert!(text(&described["playlist"]["model"]).contains("one cable per destination"));
    assert!(text(&described["playlist"]["model"]).contains("free lanes for every song"));
    assert!(text(&described["playlist"]["model"]).contains("playlist.rows/<lane number>"));
    assert!(text(&described["playlist"]["lane"]).contains("click a lane's light"));
    assert!(text(&described["playlist"]["solo"]).contains("rows to the list of Playlist lanes"));
    assert!(text(&described["playlist"]["model"]).contains("F8 to open the Routing graph"));
    assert!(text(&described["playlist"]["model"]).contains("Right-click a cable to disconnect it"));
    assert!(text(&described["playlist"]["model"]).contains("sweep across cables"));
    let model = text(&described["playlist"]["model"]);
    assert!(model.contains("Double-click a card or its placement"));
    assert!(text(&described["playlist"]["import"]).contains("source:true"));
    assert!(model.contains("Master followed by the buses in track order"));
    assert!(model.contains("Add an insert in the Mixer or the Routing graph"));
    assert!(model.contains("Outputs > Add insert creates an insert"));
    assert!(model.contains("keeping existing cables"));
    assert!(text(&described["playlist"]["connect"]).contains("new_insert"));
    assert!(text(&described["playlist"]["add_track"]).contains("defaults to the name Insert"));
    assert!(model.contains("several rack instruments, each with its own notes"));
    assert!(model.contains("F6 to focus the Instrument rack in the piano roll"));
    assert!(model.contains("F7 to open the MIDI clip editor"));
    assert!(model.contains("piano roll sidebar"));
    assert!(model.contains("Instruments without notes in this clip appear dimmed"));
    assert!(text(&described["playlist"]["notes"]).contains("Use any rack instrument directly"));
    assert!(text(&described["playlist"]["add_clip"]).contains("Omit track"));
    assert!(text(&described["playlist"]["clips"]).contains("linked copy that shares the notes"));
    let new = cli.call(json!({"op":"new","path":path,"bpm":120}))?;
    assert_eq!(new["score"]["tracks"], json!({}));
    assert_eq!(
        new["score"]["playlist"],
        json!({"samplers":{},"patterns":{},"placements":{},"rows":{},"markers":{}})
    );
    assert_eq!(new["score"]["instruments"], json!({}));
    assert_eq!(new["frames"], BAR);
    mcp.call(json!({"op":"open","path":path}))?;
    let mut receipts = vec![];
    let r = &mut receipts;
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"add_track","kind":"instrument"}),
        &new,
    )?;
    assert_eq!(v["id"], "sampler");
    assert_eq!(
        v["score"]["tracks"],
        json!({"sampler":{"kind":"instrument","name":"Sampler","position":0}})
    );
    assert_eq!(v["score"]["playlist"]["samplers"], json!({"sampler":{}}));
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"add_track","kind":"instrument","file":bass_wav}),
        &v,
    )?;
    assert_eq!(v["id"], "sub-bass");
    assert_eq!(
        v["score"]["playlist"]["samplers"]["sub-bass"],
        json!({"take":"Sub Bass","frames":bass_frames})
    );
    assert_eq!(
        v["score"]["tracks"]["sub-bass"],
        json!({"kind":"instrument","name":"Sub Bass","position":1})
    );
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"add_track","kind":"instrument","file":kick_wav}),
        &v,
    )?;
    assert_eq!(v["id"], "kick");
    assert_eq!(
        v["score"]["playlist"]["samplers"]["kick"],
        json!({"take":"Kick","frames":kick_frames})
    );
    assert_eq!(v["score"]["takes"]["Kick"], "Samples/Kick.wav");
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"add_track","kind":"instrument","file":wav,"at":1}),
        &v,
    )?;
    assert_eq!(v["id"], "clap");
    assert_eq!(v["score"]["tracks"]["clap"]["name"], "Clap");
    assert_eq!(v["score"]["tracks"]["clap"]["position"], 1);
    assert_eq!(v["score"]["tracks"]["sub-bass"]["position"], 2);
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"load_sample","track":"sampler","file":wav}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["samplers"]["sampler"],
        json!({"take":"Clap 2","frames":4800})
    );
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"add_track","kind":"bus","name":"Low end"}),
        &v,
    )?;
    assert_eq!(v["id"], "low-end");
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"track","track":"sub-bass","name":"Bass","gain":0.8,"pan":-0.5,"output":"low-end"}),
        &v,
    )?;
    let seen = mcp.call(json!({"op":"inspect"}))?;
    assert_eq!(seen["token"], v["token"]);
    assert_eq!(
        seen["score"]["tracks"]["sub-bass"],
        json!({"kind":"instrument","name":"Bass","position":0,"gain":0.8,"pan":-0.5,"output":"low-end"})
    );
    let same = mcp.call(
        json!({"op":"track","token":v["token"],"track":"sub-bass","gain":0.8,"output":"low-end"}),
    )?;
    assert_eq!(
        (same["changed"].clone(), same["edit_token"].clone()),
        (json!(false), Value::Null)
    );
    assert_eq!(same["token"], v["token"]);
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"add_effect","track":"low-end","kind":"lowpass"}),
        &v,
    )?;
    assert_eq!(v["id"], "lowpass");
    assert_eq!(
        v["score"]["tracks"]["low-end"]["effects"],
        json!(["lowpass"])
    );
    assert_eq!(
        v["score"]["effects"]["lowpass"]["graph"]["nodes"]["Brightness"]["value"],
        3600.0
    );
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"route_effect","track":"low-end","effect":"lowpass","connected":false}),
        &v,
    )?;
    assert_eq!(v["score"]["tracks"]["low-end"]["effects"], json!([]));
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"route_effect","track":"low-end","effect":"lowpass","connected":true}),
        &v,
    )?;
    assert_eq!(
        v["score"]["tracks"]["low-end"]["effects"],
        json!(["lowpass"])
    );
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"add_clip","track":"kick","tick":0}),
        &v,
    )?;
    assert_eq!(v["id"], "kick.1");
    assert_eq!(v["frames"], BAR);
    let list = &v["score"]["playlist"];
    assert_eq!(
        list["placements"]["kick.1"],
        json!({"pattern":"kick.1","tick":0,"track":"kick"})
    );
    assert_eq!(
        list["patterns"]["kick.1"],
        json!({"name":"Kick","events":{}})
    );
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"notes","clip":"kick.1","set":{
            "one":{"tick":0,"duration":240,"pitch":60,"velocity":110}}}),
        &v,
    )?;
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"add_clip","track":"sub-bass","tick":0,"name":"Verse"}),
        &v,
    )?;
    assert_eq!(v["id"], "sub-bass.1");
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"notes","clip":"sub-bass.1","set":{
            "low":{"tick":960,"duration":960,"pitch":48,"velocity":100}}}),
        &v,
    )?;
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"duplicate_clip","clip":"sub-bass.1"}),
        &v,
    )?;
    assert_eq!(v["id"], "sub-bass.2");
    assert_eq!(
        v["score"]["playlist"]["placements"]["sub-bass.2"],
        json!({"pattern":"sub-bass.2","tick":3840,"track":"sub-bass"})
    );
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"move_clip","clip":"sub-bass.2","tick":7680}),
        &v,
    )?;
    assert_eq!(v["frames"], 3 * BAR);
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"notes","clip":"sub-bass.2","remove":["low"]}),
        &v,
    )?;
    let audio = render(&path, &v, 3 * BAR)?;
    let bass = |at: u64| audio[at as usize..at as usize + 4800].to_vec();
    assert!(bass(24000).iter().any(|f| f[0].abs() > 0.001));
    assert!(bass(2 * BAR + 24000).iter().all(|f| *f == [0.; 2]));
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"duplicate_clip","clip":"sub-bass.1","tick":3840,"linked":true}),
        &v,
    )?;
    assert_eq!(v["id"], "sub-bass.3");
    assert_eq!(
        v["score"]["playlist"]["placements"]["sub-bass.3"]["pattern"],
        "sub-bass.1"
    );
    let before = render(&path, &v, 3 * BAR)?;
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"notes","clip":"sub-bass.3","set":{
            "low":{"tick":960,"duration":960,"pitch":50,"velocity":100}}}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["patterns"]["sub-bass.1"]["events"]["low"]["pitch"],
        50
    );
    let linked = render(&path, &v, 3 * BAR)?;
    let beat = |audio: &[[f32; 2]], bar: u64| {
        let at = (bar * BAR + 24000) as usize;
        audio[at..at + 24000].to_vec()
    };
    assert_ne!(beat(&linked, 0), beat(&before, 0));
    assert_ne!(beat(&linked, 1), beat(&before, 1));
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"unlink_clip","clip":"sub-bass.3"}),
        &v,
    )?;
    assert_eq!(v["id"], "sub-bass.3");
    let list = &v["score"]["playlist"];
    assert_eq!(list["placements"]["sub-bass.3"]["pattern"], "sub-bass.3");
    assert_eq!(
        list["patterns"]["sub-bass.3"],
        list["patterns"]["sub-bass.1"]
    );
    assert!(render(&path, &v, 3 * BAR)? == linked);
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"clip","clip":"sub-bass.3","name":"Turn"}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["patterns"]["sub-bass.3"]["name"],
        "Turn"
    );
    assert_eq!(
        v["score"]["playlist"]["patterns"]["sub-bass.1"]["name"],
        "Verse"
    );
    let v = gesture(
        &mut mcp,
        r,
        json!({"op":"delete_clip","clip":"sub-bass.3"}),
        &v,
    )?;
    assert!(v["score"]["playlist"]["placements"]
        .get("sub-bass.3")
        .is_none());
    assert_eq!(
        v["score"]["playlist"]["patterns"]["sub-bass.3"]["name"],
        "Turn"
    );
    let v = gesture(&mut cli, r, json!({"op":"delete_track","track":"clap"}), &v)?;
    assert!(v["score"]["tracks"].get("clap").is_none());
    assert!(v["score"]["playlist"]["samplers"].get("clap").is_none());
    assert!(v["score"]["takes"]["Clap"].is_string());
    assert_eq!(v["score"]["tracks"]["kick"]["position"], 1);
    assert_eq!(v["score"]["tracks"]["sub-bass"]["position"], 0);
    let v = gesture(&mut mcp, r, json!({"op":"import","path":wav,"start":0}), &v)?;
    assert_eq!(
        (v["id"].clone(), v["track"].clone()),
        (json!("clap"), json!("clap"))
    );
    assert_eq!(
        v["score"]["tracks"]["clap"],
        json!({"kind":"audio","name":"Clap","position":3})
    );
    assert_eq!(
        v["score"]["clips"]["clap"],
        json!({"take":"Clap 3","span":[0,4800],"track":"clap"})
    );
    let v = gesture(
        &mut cli,
        r,
        json!({"op":"import","path":wav,"start":BAR,"track":"clap"}),
        &v,
    )?;
    assert_eq!(v["id"], "clap-2");
    assert_eq!(v["score"]["clips"]["clap-2"]["track"], "clap");
    let done = cli.call(json!({"op":"sequence","token":v["token"],"operations":[
        {"op":"add_track","kind":"instrument","name":"Chorus"},
        {"op":"add_clip","track":"chorus","tick":0}
    ]}))?;
    assert_eq!(done["outcomes"][0]["id"], "chorus");
    assert_eq!(done["outcomes"][1]["id"], "chorus.1");
    let seen = mcp.call(json!({"op":"inspect"}))?;
    assert_eq!(seen["score"]["playlist"]["samplers"]["chorus"], json!({}));
    receipts.extend(done["receipts"].as_array().unwrap().iter().cloned());
    let t = &done["token"];
    for (cmd, reason) in [
        (
            json!({"op":"add_clip","track":"kick","tick":0,"lane":2}),
            "Unexpected field lane",
        ),
        (
            json!({"op":"add_clip","track":"low-end","tick":0}),
            "MIDI clips go on instrument tracks",
        ),
        (
            json!({"op":"add_clip","track":1,"tick":0}),
            "by its track ID",
        ),
        (
            json!({"op":"move_clip","clip":"kick.1","track":"clap"}),
            "MIDI clips go on instrument tracks",
        ),
        (
            json!({"op":"import","path":wav,"track":"kick"}),
            "Audio clips go on audio tracks",
        ),
        (
            json!({"op":"track","track":"kick","output":"sub-bass"}),
            "isn't a bus",
        ),
        (
            json!({"op":"track","track":"low-end","output":"low-end"}),
            "itself",
        ),
        (
            json!({"op":"connect","track":"low-end","to":"low-end"}),
            "itself",
        ),
        (
            json!({"op":"track","track":"kick","gain":2.0}),
            "gain from 0 to 1.903",
        ),
        (
            json!({"op":"notes","clip":"kick.1","set":{"x":{"channel":"kick","tick":0,"duration":240,"pitch":60,"velocity":90}}}),
            "channel",
        ),
        (
            json!({"op":"add_track","kind":"instrument","voice":"Kick"}),
            "Unexpected field voice",
        ),
        (
            json!({"op":"add_track","kind":"audio","file":wav}),
            "Instruments go on instrument tracks",
        ),
        (
            json!({"op":"add_track","kind":"sampler"}),
            "instrument, audio or bus",
        ),
        (
            json!({"op":"add_effect","track":"kick","kind":"reverb"}),
            "gain or lowpass",
        ),
        (
            json!({"op":"load_sample","track":"low-end","file":wav}),
            "Choose a Sampler track",
        ),
        (
            json!({"op":"instrument","track":"low-end","file":wav}),
            "Instruments go on instrument tracks",
        ),
        (
            json!({"op":"solo","tracks":["master"]}),
            "Master has no solo",
        ),
        (json!({"op":"unlink_clip","clip":"kick.1"}), "isn't linked"),
    ] {
        for client in [&mut cli, &mut mcp] {
            let mut cmd = cmd.clone();
            cmd["token"] = t.clone();
            let error = client.call(cmd).err().context("accepted a mistake")?;
            assert!(error.to_string().contains(reason), "{error}");
        }
    }
    assert_eq!(cli.call(json!({"op":"inspect"}))?["token"], *t);
    let mut head = t.clone();
    for (i, receipt) in receipts.iter().rev().enumerate() {
        let client = if i % 2 == 0 { &mut cli } else { &mut mcp };
        head = client.call(json!({"op":"reverse_edit","token":head,"target":receipt}))?["token"]
            .clone();
    }
    let back = cli.call(json!({"op":"inspect"}))?;
    assert_eq!(back["token"], head);
    assert_eq!(back["score"]["tracks"], new["score"]["tracks"]);
    assert_eq!(back["score"]["playlist"], new["score"]["playlist"]);
    assert_eq!(back["score"]["instruments"], new["score"]["instruments"]);
    assert_eq!(back["score"]["clips"], new["score"]["clips"]);
    assert_eq!(back["frames"], BAR);
    Ok(())
}

#[test]
fn cli_and_mcp_refuse_the_removed_and_earlier_operations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("refuse.phlp");
    fixture::create(&path)?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let v = cli.call(json!({"op":"open","path":path}))?;
    mcp.call(json!({"op":"open","path":path}))?;
    let described = mcp.call(json!({"op":"describe"}))?;
    let removed = [
        "add_channel",
        "channel",
        "delete_channel",
        "clone_channel",
        "reorder_channels",
        "solo_channel",
        "add_filter_group",
        "rename_filter_group",
        "delete_filter_group",
        "group_channels",
        "new_pattern",
        "rename_pattern",
        "pattern",
        "split_pattern",
        "clone_pattern",
        "place",
        "make_unique",
        "insert",
        "solo_insert",
        "route_insert",
        "send",
        "insert_eq",
        "insert_mixer_tracks",
        "delete_mixer_tracks",
        "reorder_inserts",
        "trim_inserts",
        "set_inserts",
        "solo_track",
        "reorder_tracks",
    ];
    let earlier = [
        "demo",
        "set_hit",
        "set_pattern_hit",
        "move_placement",
        "move_pattern",
        "clone_to_track",
        "render_track",
        "restore_track",
        "load_pad",
        "print_graph",
        "graph_digest",
        "graph_drafts",
        "save_graph_draft",
        "fork",
        "branch_take",
        "take_links",
        "compare_take",
        "adopt_take",
        "show_workspace",
        "publish",
        "bundle",
    ];
    for op in removed.iter().chain(&earlier) {
        assert!(
            described["operations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|o| o != op),
            "{op}"
        );
        assert!(described["playlist"].get(*op).is_none(), "{op}");
        for client in [&mut cli, &mut mcp] {
            let error = client
                .call(json!({"op":op,"token":v["token"]}))
                .err()
                .context("accepted an earlier operation")?;
            assert!(error.to_string().contains("Unknown"), "{op}: {error}");
        }
    }
    for (cmd, field) in [
        (json!({"op":"delete_pattern","clip":"kick.1"}), "clip"),
        (json!({"op":"notes","pattern":"kick.1","set":{}}), "pattern"),
        (json!({"op":"connect","track":"kick","send":"room"}), "send"),
        (
            json!({"op":"move_clip","placement":"kick.8","tick":0}),
            "placement",
        ),
        (
            json!({"op":"add_effect","insert":4,"kind":"gain"}),
            "insert",
        ),
        (
            json!({"op":"route_effect","insert":4,"effect":"colour","connected":false}),
            "insert",
        ),
        (json!({"op":"track","track":"keys","locked":true}), "locked"),
        (
            json!({"op":"sampler","channel":"kick","reverse":true}),
            "channel",
        ),
        (
            json!({"op":"group_clips","placements":["kick.1"],"group":"g"}),
            "placements",
        ),
        (json!({"op":"import","path":"x.wav","insert":2}), "insert"),
        (json!({"op":"start_monitor","pattern":"kick.1"}), "pattern"),
    ] {
        for client in [&mut cli, &mut mcp] {
            let mut cmd = cmd.clone();
            cmd["token"] = v["token"].clone();
            let error = client.call(cmd).err().context("accepted an old field")?;
            assert!(
                error
                    .to_string()
                    .contains(&format!("Unexpected field {field}")),
                "{error}"
            );
        }
    }
    assert_eq!(cli.call(json!({"op":"inspect"}))?["token"], v["token"]);
    Ok(())
}

#[test]
fn cli_and_mcp_refuse_a_demo_song() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("demo.phlp");
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    for client in [&mut cli, &mut mcp] {
        let refused = client
            .call(json!({"op":"new","path":path,"demo":true,"bpm":120}))
            .err()
            .context("new accepted demo")?;
        assert!(refused.to_string().contains("no demo song"), "{refused}");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
    }
    Ok(())
}

#[test]
fn two_processes_one_playlist() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("beat.phlp");
    let wav = dir.path().join("direct.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.25, -0.5]; 12000], false)?,
    )?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let new = cli.call(json!({"op":"new","path":path,"playlist":true,"bpm":120}))?;
    let opened = mcp.call(json!({"op":"open","path":path}))?;
    assert_eq!(new["digest"], opened["digest"]);
    let sampler = mcp.call(
        json!({"op":"add_track","kind":"instrument","id":"sampler","file":wav,"token":new["token"]}),
    )?;
    assert_eq!(sampler["score"]["clips"], json!({}));
    let placed =
        cli.call(json!({"op":"import","path":wav,"start":48000,"token":sampler["token"]}))?;
    assert_eq!(placed["track"], "direct");
    let clip =
        mcp.call(json!({"op":"add_clip","token":placed["token"],"track":"sampler","tick":0}))?;
    let beat = mcp.call(json!({"op":"notes","token":clip["token"],"clip":clip["id"],
        "set":{"one":{"tick":0,"duration":240,"pitch":60,"velocity":127}}}))?;
    let target = dir.path().join("final.wav");
    cli.call(json!({"op":"export","path":target,"token":beat["token"]}))?;
    let data = hound::WavReader::open(target)?
        .into_samples::<f32>()
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(data.len(), 192000);
    assert!((data[0] - 0.25).abs() < 1e-6);
    assert_eq!(data[24000], 0.);
    assert_eq!(data[96000], 0.25);
    let heard = mcp
        .call(json!({"op":"listen","token":beat["token"],"arguments":{"start":0,"stop":96000}}))?;
    let bytes = STANDARD.decode(
        heard["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["type"] == "audio")
            .context("Missing audio")?["data"]
            .as_str()
            .unwrap(),
    )?;
    let listen = hound::WavReader::new(std::io::Cursor::new(bytes))?
        .into_samples::<i16>()
        .collect::<Result<Vec<_>, _>>()?;
    assert!(listen
        .iter()
        .copied()
        .eq(data.iter().map(|s| (s * 32768.).round() as i16)));
    let filtered = mcp
        .call(json!({"op":"add_effect","token":beat["token"],"track":"master","kind":"lowpass"}))?;
    assert_eq!(
        filtered["score"]["tracks"]["backing"]["effects"],
        json!(["lowpass"])
    );
    let changed=mcp.call(json!({"op":"arrange","token":filtered["token"],"edits":[{"path":["effects","lowpass","graph","nodes","Brightness","value"],"value":560}]}))?;
    let read = cli.call(json!({"op":"inspect"}))?;
    assert_eq!(
        read["score"]["effects"]["lowpass"]["graph"]["nodes"]["Brightness"]["value"],
        560
    );
    let undone =
        cli.call(json!({"op":"reverse_edit","token":read["token"],"target":changed["token"]}))?;
    let seen = mcp.call(json!({"op":"inspect"}))?;
    assert_eq!(seen["token"], undone["token"]);
    assert_eq!(seen["digest"], filtered["digest"]);
    Ok(())
}

#[test]
fn a_new_song_follows_its_clips_hits_and_recordings() -> Result<()> {
    const BAR: u64 = 96000;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("grow.phlp");
    let wav = dir.path().join("long.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.25, -0.5]; 300_000], false)?,
    )?;
    let kick_wav = dir.path().join("Kick.wav");
    fixture::write_sound(&kick_wav, "Kick")?;
    let keys_wav = dir.path().join("Keys.wav");
    fixture::write_sound(&keys_wav, "Keys")?;
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let listing = || -> Result<Vec<std::ffi::OsString>> {
        let mut names = std::fs::read_dir(dir.path())?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    };
    let before = listing()?;
    for (option, value) in [("seconds", 30), ("bars", 4)] {
        for client in [&mut cli, &mut mcp] {
            let refused = client
                .call(json!({"op":"new","path":path,"playlist":true,option:value}))
                .map_or_else(|e| e.to_string(), |_| format!("new accepted {option}"));
            assert!(refused.contains("no fixed length"), "{refused}");
            assert_eq!(listing()?, before);
        }
    }
    let new = cli.call(json!({"op":"new","path":path,"playlist":true,"bpm":120}))?;
    assert!(new["score"].get("length").is_none());
    assert_eq!(new["frames"], BAR);
    mcp.call(json!({"op":"open","path":path}))?;
    let kit = cli
        .call(json!({"op":"add_track","token":new["token"],"kind":"instrument","file":kick_wav}))?;
    let placed = mcp.call(
        json!({"op":"add_clip","token":kit["token"],"track":"kick","tick":30720,"id":"late"}),
    )?;
    assert_eq!(placed["frames"], 9 * BAR);
    let kick = cli.call(
        json!({"op":"notes","token":placed["token"],"clip":"late","set":{
        "one":{"tick":3600,"duration":240,"pitch":60,"velocity":127}}}),
    )?;
    assert_eq!(kick["frames"], 9 * BAR);
    let sampler = mcp.call(
        json!({"op":"add_track","token":kick["token"],"kind":"instrument","file":keys_wav}),
    )?;
    let chord = cli.call(
        json!({"op":"add_clip","token":sampler["token"],"track":"keys",
        "tick":34560,"name":"Chord","id":"echo"}),
    )?;
    let keys = mcp.call(
        json!({"op":"notes","token":chord["token"],"clip":"echo","set":{
        "last":{"tick":3600,"duration":240,"pitch":72,"velocity":110}}}),
    )?;
    assert_eq!(keys["frames"], 10 * BAR);
    let ringing = dir.path().join("ringing.wav");
    let out = cli.call(json!({"op":"export","path":ringing,"token":keys["token"]}))?;
    let heard = hound::WavReader::open(&ringing)?
        .into_samples::<f32>()
        .collect::<Result<Vec<_>, _>>()?;
    let frames = heard.len() as u64 / 2;
    assert!(
        frames > 10 * BAR + 4800 && frames < 10 * BAR + 30 * 48000,
        "{frames}"
    );
    let silence = philoop_music::length::SILENCE;
    assert!(heard[heard.len() - 2..].iter().any(|x| x.abs() > silence));
    let fresh = philoop_music::render(
        &path,
        keys["token"].as_str().unwrap(),
        0,
        frames + 96000,
        philoop_music::Registry::default(),
    )?;
    assert!(
        heard
            == fresh[..frames as usize]
                .iter()
                .flatten()
                .copied()
                .collect::<Vec<_>>()
    );
    assert!(fresh[frames as usize..]
        .iter()
        .flatten()
        .all(|x| x.abs() <= silence));
    assert_eq!(out["exported"], true);
    let samples = |p: &std::path::Path| -> Result<Vec<f32>> {
        Ok(hound::WavReader::open(p)?
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()?)
    };
    let end = 2 * 10 * BAR as usize;
    let cut = dir.path().join("cut.wav");
    mcp.call(json!({"op":"export","path":cut,"token":keys["token"],"tail":"cut"}))?;
    assert!(samples(&cut)? == heard[..end]);
    let looped = dir.path().join("loop.wav");
    cli.call(json!({"op":"export","path":looped,"token":keys["token"],"tail":"wrap"}))?;
    let wrapped = samples(&looped)?;
    assert_eq!(wrapped.len(), end);
    for (i, x) in wrapped.iter().enumerate() {
        let folded = heard[i] + heard.get(end + i).copied().unwrap_or(0.);
        assert!((x - folded).abs() <= silence, "{i}");
    }
    let part = dir.path().join("part.wav");
    cli.call(json!({"op":"export","path":part,"token":keys["token"],"regions":[[0,96000]],"tail":"wrap"}))?;
    assert_eq!(samples(&part)?.len(), 2 * 96000);
    let kept = dir.path().join("kept.wav");
    mcp.call(
        json!({"op":"export","path":kept,"token":keys["token"],"regions":[[9 * BAR, 10 * BAR]]}),
    )?;
    let kept = samples(&kept)?;
    assert!(kept.len() > 2 * BAR as usize);
    assert!(kept == heard[2 * 9 * BAR as usize..]);
    let long =
        mcp.call(json!({"op":"import","path":wav,"start":10 * BAR,"token":keys["token"]}))?;
    assert_eq!(long["frames"], 14 * BAR);
    let target = dir.path().join("grown.wav");
    cli.call(json!({"op":"export","path":target,"token":long["token"]}))?;
    let data = hound::WavReader::open(&target)?
        .into_samples::<f32>()
        .collect::<Result<Vec<_>, _>>()?;
    let at = |frame: u64| [data[2 * frame as usize], data[2 * frame as usize + 1]];
    assert_eq!(data.len() as u64, 2 * 14 * BAR);
    assert!((9 * BAR..9 * BAR + 4800).any(|f| at(f) != [0.; 2]));
    assert_eq!(at(10 * BAR + 299_999), [0.25, -0.5]);
    assert_eq!(at(10 * BAR + 300_000), [0.; 2]);
    let clip = long["id"].as_str().context("Missing recording")?;
    let shorter = cli.call(json!({"op":"arrange","token":long["token"],"edits":[
        {"path":["playlist","placements","late"]},
        {"path":["playlist","patterns","late"]},
        {"path":["playlist","placements","echo"]},
        {"path":["playlist","patterns","echo"]},
        {"path":["clips",clip]}]}))?;
    assert_eq!(shorter["frames"], BAR);
    let undone =
        mcp.call(json!({"op":"reverse_edit","token":shorter["token"],"target":shorter["token"]}))?;
    assert_eq!(undone["frames"], 14 * BAR);
    assert_eq!(undone["digest"], long["digest"]);
    Ok(())
}

#[test]
fn cli_and_mcp_listen_to_bars_added_after_the_first_listen() -> Result<()> {
    const BAR: u64 = 96000;
    const SECOND: u64 = 48000;
    let listen = |client: &mut Caller, token: &Value, start: u64| {
        let heard = client.call(json!({"op":"listen","token":token,
            "arguments":{"start":start,"stop":start + SECOND}}))?;
        let content = heard["content"].as_array().context("Missing content")?;
        let info: Value =
            serde_json::from_str(content[0]["text"].as_str().context("Missing text")?)?;
        let wavs = content[1..]
            .iter()
            .map(|a| -> Result<Vec<u8>> {
                Ok(STANDARD.decode(a["data"].as_str().context("Missing audio")?)?)
            })
            .collect::<Result<Vec<_>>>()?;
        anyhow::Ok((info, wavs))
    };
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("outro.phlp");
        let mut client = Caller::start(mcp)?;
        let new = client.call(json!({"op":"new","path":path,"playlist":true,"bpm":120}))?;
        assert_eq!(new["frames"], BAR);
        let (_, original) = listen(&mut client, &new["token"], 0)?;
        let file = dir.path().join("Keys.wav");
        fixture::write_sound(&file, "Keys")?;
        let keys = client
            .call(json!({"op":"add_track","token":new["token"],"kind":"instrument","file":file}))?;
        let first =
            client.call(json!({"op":"add_clip","token":keys["token"],"track":"keys","tick":0}))?;
        let note = client.call(
            json!({"op":"notes","token":first["token"],"clip":"keys.1","set":{
            "high":{"tick":0,"duration":240,"pitch":72,"velocity":110}}}),
        )?;
        let outro = client.call(
            json!({"op":"duplicate_clip","token":note["token"],"clip":"keys.1","tick":76800}),
        )?;
        assert_eq!(outro["frames"], 21 * BAR);
        let (info, heard) = listen(&mut client, &outro["token"], 20 * BAR)?;
        assert_eq!(info["audio"], json!(["current"]));
        let fresh = philoop_music::render(
            &path,
            outro["token"].as_str().unwrap(),
            20 * BAR,
            20 * BAR + SECOND,
            philoop_music::Registry::default(),
        )?;
        assert!(fresh.iter().flatten().any(|x| x.abs() > 0.001));
        assert!(heard == [philoop_agent::listen::wav(48000, &fresh, true)?]);
        let (info, paired) = listen(&mut client, &outro["token"], 0)?;
        assert_eq!(info["audio"], json!(["original", "current"]));
        assert!(paired[0] == original[0] && paired[1] != original[0]);
        let reach = 21 * BAR + 30 * SECOND;
        listen(&mut client, &outro["token"], reach - SECOND)?;
        let past = listen(&mut client, &outro["token"], reach);
        assert!(past.is_err_and(|e| e.to_string().contains("Stay inside")));
        let window = |clip: &str| {
            json!({"op":"listen","token":outro["token"],"arguments":{"windows":[
                {"clip":clip,"event":"high","before":0,"after":4800}]}})
        };
        let heard = client.call(window("keys.2"))?;
        let info: Value = serde_json::from_str(heard["content"][0]["text"].as_str().unwrap())?;
        assert_eq!(info["frames"], json!([20 * BAR, 20 * BAR + 4800]));
        assert_eq!(
            (info["clip"].clone(), info["event"].clone()),
            (json!("keys.2"), json!("high"))
        );
        let missing = client.call(
            json!({"op":"listen","token":outro["token"],"arguments":{"windows":[
            {"clip":"keys.2","event":"gone","after":4800}]}}),
        )?;
        let info: Value = serde_json::from_str(missing["content"][0]["text"].as_str().unwrap())?;
        assert_eq!(info["missing"], true);
    }
    Ok(())
}
impl Caller {
    fn monitor_status(&mut self, token: &Value) -> Result<Value> {
        let q = json!({"op":"monitor_status","token":token});
        if !self.mcp {
            return self.post(q);
        }
        let r=self.post(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"philoop","arguments":q}}))?;
        Ok(serde_json::from_str(
            r["result"]["content"][0]["text"]
                .as_str()
                .context("status")?,
        )?)
    }
}

#[test]
fn monitor_lifecycle_preserves_every_outcome_and_pins_the_audition() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("monitor.phlp");
        let mut client = Caller::start(mcp)?;
        let mut peer = Caller::start(!mcp)?;
        let v = client.call(json!({"op":"new","playlist":true,"path":path,"bpm":120}))?;
        let mut head = v["token"].clone();
        peer.call(json!({"op":"open","path":path}))?;
        let db = rusqlite::Connection::open(&path)?;
        let start = |token: &Value| json!({"op":"start_monitor","token":token,"visits":[[0,4096]],"repeat":true});
        let ride = |token: &Value, id: &str, x: f64| json!({"op":"audition","token":token,"gesture":id,"edits":[{"path":["tracks","backing","gain"],"value":x}]});
        for scenario in ["pull", "invalid", "stop", "reject"] {
            client.call(start(&head))?;
            if scenario == "reject" {
                db.execute_batch("CREATE TRIGGER fail_write BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT,'reject test'); END;")?;
            }
            db.execute_batch("BEGIN IMMEDIATE")?;
            let mut ids = vec![];
            for (i, x) in [0.21, 0.93].into_iter().enumerate() {
                let id = format!("{scenario}-{i}");
                client.call(ride(&head, &id, x))?;
                let v = client.call(json!({"op":"release","token":head,"gesture":id}))?;
                ids.push(v["operation"].clone());
            }
            let private = client.call(json!({"op":"pull","token":head,"frames":128}))?;
            assert_eq!(private["heard"]["private"], true);
            assert_eq!(private["heard"]["verified_before_pull"], head);
            assert_eq!(private["heard"]["operations"], json!(ids));
            assert!(client.call(start(&head)).is_err());
            assert!(client.call(json!({"op":"open","path":path})).is_err());
            if matches!(scenario, "stop" | "reject") {
                client.call(ride(&head, "held", 0.78))?;
                let t = std::time::Instant::now();
                let r = client.call(json!({"op":"stop_monitor","token":head}))?;
                eprintln!(
                    "MCP={mcp} {scenario} Stop response while locked {:?}",
                    t.elapsed()
                );
                assert!(t.elapsed().as_secs_f64() < 1.);
                assert_eq!(r["stopped"], true);
                assert_eq!(r["pending"], 2);
                assert_eq!(r["receipts"][0]["gesture"], "held");
                assert_eq!(r["pending_operations"][1]["operation"], ids[1]);
            }
            db.execute_batch("ROLLBACK")?;
            let begin = std::time::Instant::now();
            if scenario != "reject" {
                let n = head
                    .as_str()
                    .unwrap()
                    .rsplit_once('.')
                    .unwrap()
                    .1
                    .parse::<u64>()?
                    + 2;
                while db.query_row("SELECT COUNT(*) FROM changes", [], |r| r.get::<_, u64>(0))? < n
                {
                    ensure!(begin.elapsed().as_secs() < 12, "Save timeout");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            let mut seen = vec![];
            if scenario == "invalid" {
                assert!(client
                    .call(json!({"op":"pull","token":head,"frames":0}))
                    .is_err());
            }
            if scenario == "pull" {
                let v = client.call(json!({"op":"pull","token":head,"frames":128}))?;
                head = v["state"]["token"].clone();
                seen.extend(v["state"]["receipts"].as_array().unwrap().clone());
            }
            loop {
                let state = client.monitor_status(&head)?;
                head = state["token"].clone();
                seen.extend(state["receipts"].as_array().context("No receipts")?.clone());
                if state["pending"] == 0 {
                    break;
                }
                ensure!(begin.elapsed().as_secs() < 12, "No outcome");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            eprintln!("MCP={mcp} {scenario} {seen:?}");
            assert_eq!(seen.len(), 2);
            for (i, e) in seen.iter().enumerate() {
                assert_eq!(e["operation"], ids[i]);
                assert_eq!(e["gesture"], format!("{scenario}-{i}"));
                if scenario == "reject" {
                    assert_eq!(e["kind"], "rejected");
                    assert!(e["edits"].is_array());
                } else {
                    assert_eq!(e["kind"], "saved");
                    assert!(e["token"].is_string());
                }
            }
        }
        db.execute_batch("DROP TRIGGER fail_write")?;
        client.call(start(&head))?;
        client.call(ride(&head, "stale", 0.15))?;
        let current = peer.call(json!({"op":"track","token":head,"track":"master","gain":0.48}))?;
        for q in [
            json!({"op":"pull","token":head,"frames":128}),
            ride(&head, "stale", 0.25),
            json!({"op":"release","gesture":"stale","token":head}),
            json!({"op":"commit","gesture":"stale","token":current["token"]}),
        ] {
            assert!(client.call(q).is_err());
        }
        assert_eq!(
            peer.call(json!({"op":"inspect"}))?["token"],
            current["token"]
        );
    }
    Ok(())
}

#[test]
fn neutral_sequence_never_claims_the_musicians_receipt() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("neutral.phlp");
        fixture::create(&path)?;
        let mut c = Caller::start(mcp)?;
        let v = c.call(json!({"op":"open","path":path}))?;
        let mut desk = philoop_agent::Desk::default();
        desk.request(&json!({"op":"open","path":path}), false)?;
        let mut snare = v["score"]["playlist"]["patterns"]["snare.1"]["events"]["snare-4"].clone();
        snare["velocity"] = json!(75);
        let before = desk.request(
            &json!({"op":"notes","token":v["token"],"clip":"snare.1","set":{"snare-4":snare}}),
            true,
        )?;
        let token = &before["token"];
        let level = v["score"]["tracks"]["kick"]["gain"].clone();
        assert!(level.is_f64());
        let gain = |x: Value| json!({"op":"arrange","edits":[{"path":["tracks","kick","gain"],"value":x}]});
        let neutral = gain(level.clone());
        let clean = c.call(json!({"op":"sequence","token":token,"operations":[neutral]}))?;
        assert_eq!(clean["token"], *token);
        assert_eq!(clean["receipts"], json!([]));
        assert!(clean["outcomes"][0]["edit_token"].is_null());
        let mut direct = neutral.clone();
        direct["token"] = token.clone();
        let same = c.call(direct)?;
        assert_eq!(same["changed"], false);
        assert!(same["edit_token"].is_null());
        assert_eq!(
            c.call(json!({"op":"edit_history","token":token}))?["history"],
            json!([[], []])
        );
        c.call(json!({"op":"start_monitor","token":token,"visits":[[0,128]]}))?;
        c.call(
            json!({"op":"audition","token":token,"gesture":"neutral","edits":neutral["edits"]}),
        )?;
        let same = c.call(json!({"op":"commit","token":token,"gesture":"neutral"}))?;
        assert!(same["edit_token"].is_null());
        assert_eq!(same["token"], *token);
        let quiet = json!({"op":"track","track":"kick","gain":level});
        let missing = json!({"op":"notes","clip":"snare.1","remove":["missing"]});
        let batch=c.call(json!({"op":"sequence","token":token,"operations":[neutral,gain(json!(0.35)),gain(json!(0.35)),quiet,missing,gain(json!(1.0))]}))?;
        assert_eq!(batch["failed_index"], 4);
        assert!(batch["stopped"].as_str().unwrap().contains("Missing note"));
        assert_eq!(batch["receipts"].as_array().unwrap().len(), 2);
        assert_eq!(batch["outcomes"][1]["edit_token"], batch["receipts"][0]);
        assert_eq!(batch["outcomes"][3]["edit_token"], batch["receipts"][1]);
        assert_eq!(batch["outcomes"][2]["changed"], false);
        assert!(!batch["receipts"].as_array().unwrap().contains(token));
        assert_eq!(c.call(json!({"op":"inspect"}))?["score"], before["score"]);
        let mut head = batch["token"].clone();
        for receipt in batch["receipts"].as_array().unwrap().iter().rev() {
            let undo = c.call(json!({"op":"reverse_edit","target":receipt,"token":head}))?;
            assert_eq!(undo["score"]["playlist"], before["score"]["playlist"]);
            head = undo["token"].clone();
        }
    }
    Ok(())
}

#[test]
fn bypass_and_edit_a_nested_distortion() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("bass.phlp");
    let kick_wav = root.path().join("Kick.wav");
    fixture::write_sound(&kick_wav, "Kick")?;
    let bass_wav = root.path().join("Bass.wav");
    fixture::write_sound(&bass_wav, "Bass")?;
    let mut cli = Caller::start(false)?;
    let v = cli.call(json!({"op":"new","path":path,"playlist":true,"bpm":120}))?;
    let mut nodes = json!({"Input/Gain":{"op":"control","value":9.0},"Output/Gain":{"op":"control","value":0.7}});
    for i in 0..2 {
        nodes[format!("Input/in{i}")] = json!({"op":"input","channel":i});
        nodes[format!("Input/amp{i}")] =
            json!({"op":"mul","a":format!("Input/in{i}"),"b":"Input/Gain"});
        nodes[format!("Color/Shape/Drive/curve{i}")] =
            json!({"op":"tanh","input":format!("Input/amp{i}")});
        nodes[format!("Output/out{i}")] =
            json!({"op":"mul","a":format!("Color/Shape/Drive/curve{i}"),"b":"Output/Gain"});
    }
    let kit =
        cli.call(json!({"op":"add_track","token":v["token"],"kind":"instrument","file":kick_wav}))?;
    let clip = cli
        .call(json!({"op":"add_clip","token":kit["token"],"track":"kick","tick":0,"id":"beat"}))?;
    let beat = cli.call(
        json!({"op":"notes","token":clip["token"],"clip":"beat","set":{
        "kick":{"tick":240,"pitch":60,"duration":120,"velocity":100}}}),
    )?;
    let kick = &beat["score"]["playlist"]["patterns"]["beat"]["events"]["kick"]["tick"];
    let bass = cli.call(
        json!({"op":"add_track","token":beat["token"],"kind":"instrument",
        "file":bass_wav,"id":"low","name":"Bass Synth"}),
    )?;
    let song=cli.call(json!({"op":"arrange","token":bass["token"],"edits":[
    {"path":["tracks","low","effects"],"value":["Distortion"]},
    {"path":["effects","Distortion"],"value":{"op":"patch","graph":{"nodes":nodes,"outputs":["Output/out0","Output/out1"]}}},
    {"path":["playlist","patterns","bass1"],"value":{"name":"Answer","events":{"low":{"tick":kick,"pitch":36,"velocity":95,"duration":960}}}},
    {"path":["playlist","placements","bass1"],"value":{"pattern":"bass1","tick":0,"track":"low"}}
 ]}))?;
    let task = philoop_agent::harness::task(
        &path,
        &song,
        &json!({"track":"low","text":"Make the bass grittier."}),
    )?;
    let verified = philoop_agent::harness::verify_request(&path, &task)?;
    let mut mcp = Caller::start(true)?;
    let open = mcp.call(json!({"op":"open","path":path}))?;
    assert_eq!(open["token"], verified["token"]);
    assert_eq!(open["digest"], verified["digest"]);
    let listen = |client: &mut Caller, v: &Value| {
        client.call(
            json!({"op":"listen","token":v["token"],"arguments":{"start":42000,"stop":48000}}),
        )
    };
    let old = listen(&mut mcp, &open)?;
    ensure!(
        task["request"].as_str().unwrap().contains("grittier"),
        "Unhandled request"
    );
    let wave = |v: &Value| -> Result<Vec<f32>> {
        let out = root
            .path()
            .join(format!("{}.wav", v["token"].as_str().unwrap()));
        let mut client = Caller::start(false)?;
        client.call(json!({"op":"open","path":path}))?;
        client.call(json!({"op":"export","token":v["token"],"path":out}))?;
        Ok(hound::WavReader::open(out)?
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()?)
    };
    let before = wave(&open)?;
    let shaped = mcp.call(json!({"op":"arrange","token":open["token"],"edits":[
    {"path":["effects","Distortion","graph","nodes","Color/Shape/Drive/curve0","op"],"value":"sin"},
    {"path":["effects","Distortion","graph","nodes","Input/Gain","value"],"value":5.0}
    ]}))?;
    assert_ne!(old["content"], listen(&mut mcp, &shaped)?["content"]);
    let wet = wave(&shaped)?;
    assert!(wet[84000..96000].iter().any(|s| s.abs() > 0.001));
    assert!(wet != before);
    let dry=cli.call(json!({"op":"route_effect","token":shaped["token"],"track":"low","effect":"Distortion","connected":false}))?;
    assert!(wet != wave(&dry)?);
    let again=cli.call(json!({"op":"route_effect","token":dry["token"],"track":"low","effect":"Distortion","connected":true}))?;
    assert!(wet == wave(&again)?);
    Ok(())
}

#[test]
fn checked_playlist_history_across_clients() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.phlp");
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    let main = cli.call(json!({"op":"new","path":path}))?;
    assert!(main["score"]["playlist"].is_object());
    let gain=cli.call(json!({"op":"arrange","token":main["token"],"edits":[{"path":["tracks","backing","gain"],"value":0.45}]}))?;
    mcp.call(json!({"op":"open","path":path}))?;
    let pan=mcp.call(json!({"op":"arrange","token":gain["token"],"edits":[{"path":["tracks","backing","pan"],"value":0.75}]}))?;
    let mut head = pan["token"].clone();
    assert!(cli
        .call(json!({"op":"undo","token":gain["token"],"checked":main["digest"]}))
        .is_err());
    for (i, (op, want, counts)) in [
        ("undo", &gain, [1, 1]),
        ("undo", &main, [0, 2]),
        ("redo", &gain, [1, 1]),
        ("redo", &pan, [2, 0]),
    ]
    .into_iter()
    .enumerate()
    {
        let client = if i % 2 == 0 { &mut cli } else { &mut mcp };
        client.call(json!({"op":"open","path":path}))?;
        let v = client.call(json!({"op":op,"token":head,"checked":want["digest"]}))?;
        assert_eq!(v["score"], want["score"]);
        head = v["token"].clone();
        let reopened = client.call(json!({"op":"open","path":path}))?;
        let status =
            philoop_music::Session::open_native(&path, "agent", philoop_music::Stop::default())?
                .status();
        for response in [&v, &reopened, &status] {
            assert_eq!(response["can_undo"], counts[0] > 0);
            assert_eq!(response["can_redo"], counts[1] > 0);
        }
        let history = client.call(json!({"op":"edit_history","token":head}))?;
        assert_eq!(
            [0, 1].map(|k| history["history"][k].as_array().unwrap().len()),
            counts
        );
    }
    Ok(())
}

#[test]
fn live_compound_receipts_restore_exact_sound_through_both_clients() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("main.phlp");
        fixture::create(&path)?;
        let mut writer = Caller::start(mcp)?;
        let main = writer.call(json!({"op":"open","path":path}))?;
        let open = json!({"op":"open","path":path});
        let hear = |v: &Value| {
            philoop_music::render(
                &path,
                v["token"].as_str().unwrap(),
                4096,
                8192,
                philoop_music::Registry::default(),
            )
        };
        let wet = hear(&main)?;
        let mut both = vec![
            json!({"path":["tracks","keys","gain"],"value":0.6}),
            json!({"path":["tracks","keys","pan"],"value":0.8}),
        ];
        if mcp {
            both.reverse()
        }
        for (gesture, edits) in [
            (
                "dry",
                json!([{"path":["tracks","keys","effects"],"value":[]}]),
            ),
            (
                "wet",
                json!([{"path":["tracks","keys","effects"],"value":["colour"]}]),
            ),
            ("mix", json!(both)),
        ] {
            let before = writer.call(open.clone())?;
            let original = hear(&before)?;
            let token = &before["token"];
            writer.call(
                json!({"op":"start_monitor","token":token,"visits":[[4096,8192]],"repeat":true}),
            )?;
            writer.call(json!({"op":"pull","token":token,"frames":6887}))?;
            let preview = json!({"op":"audition","token":token,"gesture":gesture,"edits":edits});
            writer.call(preview.clone())?;
            writer.call(json!({"op":"cancel","token":token,"gesture":gesture}))?;
            assert_eq!(philoop_agent::snapshot(&path, None)?["token"], *token);
            writer.call(preview)?;
            let after = writer.call(json!({"op":"commit","token":token,"gesture":gesture}))?;
            let changed = hear(&after)?;
            assert_ne!(original, changed);
            if gesture == "wet" {
                assert_eq!(changed, wet)
            }
            let end = &after["token"];
            writer.call(json!({"op":"stop_monitor","token":end}))?;
            let mut peer = Caller::start(!mcp)?;
            let reopened = peer.call(open.clone())?;
            assert_eq!(reopened["digest"], after["digest"]);
            for status in [&after["monitor"], &after, &reopened] {
                assert_eq!(status["can_undo"], true);
                assert_eq!(status["can_redo"], false);
                assert_eq!(status["undo_target"], *end);
            }
            let prior = peer.call(json!({"op":"preview_revert","token":end,"target":end}))?;
            assert_eq!(prior["digest"], before["digest"]);
            assert!(peer
                .call(json!({"op":"undo","token":end,"checked":after["digest"]}))
                .is_err());
            assert_eq!(philoop_agent::snapshot(&path, None)?["token"], *end);
            let undo = peer.call(json!({"op":"undo","token":end,"checked":before["digest"]}))?;
            assert_eq!(undo["score"], before["score"]);
            assert_eq!(hear(&undo)?, original);
            let ready = writer.call(open.clone())?;
            assert_eq!(ready["can_redo"], true);
            assert_eq!(ready["redo_target"], undo["token"]);
            let redo = writer
                .call(json!({"op":"redo","token":ready["token"],"checked":after["digest"]}))?;
            assert_eq!(redo["score"], after["score"]);
            assert_eq!(hear(&redo)?, changed);
        }
    }
    Ok(())
}

#[test]
fn a_damaged_sound_receipt_cannot_invent_an_undo_or_hide_an_older_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let main = root.join("main.phlp");
    let mut cli = Caller::start(false)?;
    let mut mcp = Caller::start(true)?;
    fixture::create(&main)?;
    let first = cli.call(json!({"op":"open","path":main}))?;
    let changed = cli.call(json!({"op":"arrange","token":first["token"],"edits":[
        {"path":["tracks","kick","gain"],"value":0.6},
        {"path":["tracks","kick","pan"],"value":0.8}
    ]}))?;
    let undo = cli.call(json!({"op":"undo","token":changed["token"],"checked":first["digest"]}))?;
    let redo = cli.call(json!({"op":"redo","token":undo["token"],"checked":changed["digest"]}))?;
    assert_eq!(changed["digest"], redo["digest"]);
    let copy = root.join("broken.phlp");
    for seq in [1, 3] {
        for alter in [
            "UPDATE sound_inverses SET inverse=json_set(inverse,'$[0].value',0.12)",
            "UPDATE sound_inverses SET inverse=json_remove(inverse,'$[1]')",
            "UPDATE sound_inverses SET inverse=json_set(inverse,'$[0].path[2]','foo')",
            "UPDATE sound_inverses SET inverse=json_array(json_extract(inverse,'$[1]'),json_extract(inverse,'$[0]'))",
            "UPDATE changes SET edits=json_array(json_extract(edits,'$[1]'),json_extract(edits,'$[0]'))",
            "DELETE FROM sound_inverses",
        ] {
            std::fs::copy(&main, &copy)?;
            let db=rusqlite::Connection::open(&copy)?;
            assert_eq!(db.execute(&format!("{alter} WHERE sequence=?"),[seq])?,1);
            drop(db);
            let before = std::fs::read(&copy)?;
            let open = json!({"op":"open","path":copy});
            assert!(cli.call(open.clone()).is_err());
            assert!(mcp.call(open).is_err());
            assert!(philoop_music::Session::open_native(&copy,"musician",philoop_music::Stop::default()).is_err());
            for op in ["inspect","preview_revert","undo","edit"] {
                let request=json!({"op":op,"expected":redo["token"],"target":redo["token"],"actor":"musician","checked":undo["digest"],"edits":[{"path":["tracks","backing","gain"],"value":0.3}]});
                assert!(philoop_music::project(&copy,request).is_err(),"{alter} at {seq} accepted by {op}");
            }
            assert_eq!(std::fs::read(&copy)?,before);
        }
    }
    Ok(())
}

struct Turns {
    clients: [Caller; 2],
    step: usize,
    receipts: Vec<Value>,
}
impl Turns {
    fn go(&mut self, cmd: Value, v: &Value) -> Result<Value> {
        let [a, b] = &mut self.clients;
        let (writer, reader) = if self.step.is_multiple_of(2) {
            (a, b)
        } else {
            (b, a)
        };
        self.step += 1;
        let next = gesture(writer, &mut self.receipts, cmd.clone(), v)?;
        ensure!(
            reader.call(json!({"op":"inspect"}))?["token"] == next["token"],
            "{cmd} unseen"
        );
        Ok(next)
    }
    fn fresh(&mut self, path: &std::path::Path, v: &Value, stop: u64) -> Result<Vec<[f32; 2]>> {
        std::thread::scope(|scope| {
            let previews = self.clients.each_mut().map(|client| {
                scope.spawn(move || {
                    let p = client.response(
                        json!({"op":"preview","token":v["token"],"start":0,"stop":stop}),
                    )?;
                    preview_frames(&p)
                })
            });
            let rendered = render(path, v, stop)?;
            for preview in previews {
                let previewed = preview.join().unwrap()?;
                ensure!(previewed == rendered, "preview differs from a fresh render");
            }
            Ok(rendered)
        })
    }
}

fn new_playlist(path: &std::path::Path) -> Result<(Turns, Value)> {
    let mut t = Turns {
        clients: [Caller::start(false)?, Caller::start(true)?],
        step: 0,
        receipts: vec![],
    };
    let song = t.clients[0].call(json!({"op":"new","path":path,"bpm":120}))?;
    t.clients[1].call(json!({"op":"open","path":path}))?;
    Ok((t, song))
}

fn drum_clip(path: &std::path::Path) -> Result<(Turns, Value)> {
    let (mut t, mut song) = new_playlist(path)?;
    for name in ["Kick", "Snare"] {
        let file = path.parent().unwrap().join(format!("{name}.wav"));
        fixture::write_sound(&file, name)?;
        song = t.go(
            json!({"op":"add_track","kind":"instrument","file":file}),
            &song,
        )?;
    }
    let clip = t.go(json!({"op":"add_clip","track":"kick","tick":0}), &song)?;
    let base = t.go(
        json!({"op":"notes","clip":"kick.1","set":{
            "hit":{"tick":0,"duration":240,"pitch":60,"velocity":110}
        }}),
        &clip,
    )?;
    Ok((t, base))
}

#[test]
fn cli_and_mcp_edit_place_and_reuse_a_pattern_outside_the_timeline() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("patterns.phlp");
    let (mut t, song) = new_playlist(&path)?;
    let file = dir.path().join("Kick.wav");
    fixture::write_sound(&file, "Kick")?;
    let song = t.go(
        json!({"op":"add_track","kind":"instrument","file":file}),
        &song,
    )?;
    let added = t.go(json!({"op":"add_pattern","id":"riff"}), &song)?;
    assert_eq!(added["id"], "riff");
    let named = t.go(
        json!({"op":"clip","clip":"midi/riff","name":"Intro","color":"#70CEAB"}),
        &added,
    )?;
    let notes = t.go(
        json!({"op":"notes","clip":"midi/riff","instrument":"kick","set":{
            "first":{"tick":0,"duration":240,"pitch":60,"velocity":110},
            "last":{"tick":7680,"duration":240,"pitch":60,"velocity":100}
        }}),
        &named,
    )?;
    let routed = t.go(
        json!({"op":"connect","track":"midi/riff","from":"master","new_insert":"Intro"}),
        &notes,
    )?;
    let source = t.go(
        json!({"op":"graph_position","track":"midi/riff","x":70,"y":90}),
        &routed,
    )?;
    assert_eq!(source["frames"], song["frames"]);
    assert_eq!(
        source["score"]["playlist"]["patterns"]["riff"]["track"],
        "kick"
    );
    assert!(t
        .fresh(&path, &source, 2400)?
        .iter()
        .flatten()
        .all(|v| *v == 0.));
    let refresh = t.clients[1].call(json!({"op":"refresh"}))?;
    let pages = &refresh["song"]["pages"];
    assert_eq!(pages["clips"], json!([]));
    assert_eq!(pages["bounds"], json!({}));
    assert_eq!(pages["miniatures"], json!({}));
    let pattern = &pages["unplaced"][0];
    assert_eq!(pattern["id"], "midi/riff");
    assert_eq!(pattern["name"], "Intro");
    assert_eq!(pattern["color"], "#70CEAB");
    assert_eq!(pattern["tick"], 0);
    assert_eq!(pattern["length"], 11520);
    assert_eq!(pattern["instruments"], json!(["kick"]));
    assert_eq!(pattern["notes"], 2);
    assert_eq!(pages["midi_sources"][0]["outputs"][0]["bus"], "intro");
    let request =
        json!({"text":"Soften the ending","selection":{"clip":"midi/riff","events":["last"]}});
    let handoff = philoop_agent::harness::task(&path, &source, &request)?;
    assert!(handoff.get("frames").is_none());
    philoop_agent::harness::verify_request(&path, &handoff)?;
    let listen = t.clients[1].call(json!({"op":"listen","token":source["token"],
        "arguments":{"windows":[{"clip":"midi/riff","event":"first","after":2400}]}}))?;
    assert_eq!(listen["content"].as_array().unwrap().len(), 1);
    let info: Value = serde_json::from_str(listen["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(info["missing"], true);
    for mut bad in [
        json!({"op":"place_pattern","pattern":"riff"}),
        json!({"op":"place_pattern","pattern":"riff","tick":0,"row":501}),
        json!({"op":"place_pattern","pattern":"midi/riff","tick":0}),
    ] {
        bad["token"] = source["token"].clone();
        assert!(t.clients[0].call(bad).is_err());
    }
    let first = t.go(
        json!({"op":"place_pattern","pattern":"riff","tick":0,"id":"intro","row":7}),
        &source,
    )?;
    assert_eq!(first["id"], "intro");
    assert_eq!(first["score"]["playlist"]["placements"]["intro"]["row"], 7);
    assert!(first["score"]["playlist"]["patterns"]["riff"]
        .get("track")
        .is_none());
    assert!(t
        .fresh(&path, &first, 2400)?
        .iter()
        .flatten()
        .any(|v| *v != 0.));
    assert!(philoop_agent::harness::task(&path, &first, &request).is_err());
    assert!(t.clients[1]
        .call(json!({"op":"delete_pattern","pattern":"riff","token":first["token"]}))
        .is_err());
    let linked = t.go(
        json!({"op":"place_pattern","pattern":"riff","tick":11520}),
        &first,
    )?;
    let refresh = t.clients[0].call(json!({"op":"refresh"}))?;
    let pages = &refresh["song"]["pages"];
    assert_eq!(pages["unplaced"], json!([]));
    assert_eq!(pages["midi_sources"].as_array().unwrap().len(), 1);
    assert_eq!(pages["clips"].as_array().unwrap().len(), 2);
    assert!(pages["clips"]
        .as_array()
        .unwrap()
        .iter()
        .all(|clip| clip["linked"] == true));
    let once = t.go(json!({"op":"delete_clip","clip":"intro"}), &linked)?;
    let gone = t.go(json!({"op":"delete_clip","clip":linked["id"]}), &once)?;
    assert_eq!(gone["score"], source["score"]);
    let saved = t.clients[1].call(json!({"op":"open","path":path}))?;
    assert_eq!(saved["score"], source["score"]);
    let deleted = t.go(json!({"op":"delete_pattern","pattern":"riff"}), &saved)?;
    let refresh = t.clients[0].call(json!({"op":"refresh"}))?;
    assert_eq!(refresh["song"]["pages"]["unplaced"], json!([]));
    assert_eq!(refresh["song"]["pages"]["midi_sources"], json!([]));
    let restored = t.clients[1]
        .call(json!({"op":"undo","token":deleted["token"],"checked":saved["digest"]}))?;
    assert_eq!(restored["score"], source["score"]);
    Ok(())
}

#[test]
fn unassigned_clips_can_be_routed_and_linked_before_the_first_instrument() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("empty.phlp");
    let (mut t, empty) = new_playlist(&path)?;
    let clip = t.go(json!({"op":"add_clip","tick":0,"name":"Intro"}), &empty)?;
    assert_eq!(clip["id"], "midi.1");
    let place = &clip["score"]["playlist"]["placements"]["midi.1"];
    assert!(place.get("track").is_none());
    assert_eq!(place["row"], 1);
    let refreshed = t.clients[0].call(json!({"op":"refresh"}))?;
    let pages = &refreshed["song"]["pages"];
    assert_eq!(pages["tracks"], json!([]));
    assert_eq!(pages["clips"][0]["track"], "");
    assert_eq!(pages["clips"][0]["instruments"], json!([]));
    assert_eq!(pages["clips"][0]["name"], "Intro");
    assert_eq!(pages["clips"][0]["length"], 3840);
    let node = &pages["midi_sources"][0];
    assert_eq!(node["id"], "midi/midi.1");
    assert!(node["instrument"].is_null());
    assert_eq!(
        node["outputs"],
        json!([{"bus":"backing","name":"Master","gain":1.0,"pre":false}])
    );
    let routed = t.go(
        json!({"op":"connect","track":"midi/midi.1","from":"master","new_insert":"Drums"}),
        &clip,
    )?;
    let linked = t.go(
        json!({"op":"duplicate_clip","clip":"midi.1","id":"repeat","linked":true}),
        &routed,
    )?;
    let file = dir.path().join("Kick.wav");
    fixture::write_sound(&file, "Kick")?;
    let voice = t.go(
        json!({"op":"add_track","kind":"instrument","file":file}),
        &linked,
    )?;
    let selection = json!({"clip":"repeat","instrument":"kick"});
    let task = philoop_agent::harness::task(
        &path,
        &voice,
        &json!({"text":"Write a kick part","track":"kick","selection":selection}),
    )?;
    assert_eq!(task["selection"], selection);
    let mut notes = json!({"op":"notes","clip":"repeat","set":{
        "hit":{"tick":0,"duration":240,"pitch":60,"velocity":110}
    }});
    let mut premature = notes.clone();
    premature["token"] = voice["token"].clone();
    assert!(t.clients[0].call(premature).is_err());
    assert!(t
        .fresh(&path, &voice, 2400)?
        .iter()
        .flatten()
        .all(|s| *s == 0.));
    notes["instrument"] = json!("kick");
    let played = t.go(notes, &voice)?;
    let reopened = t.clients[1].call(json!({"op":"open","path":path}))?;
    assert_eq!(reopened["score"], played["score"]);
    let refreshed = t.clients[1].call(json!({"op":"refresh"}))?;
    let pages = &refreshed["song"]["pages"];
    assert_eq!(pages["midi_sources"].as_array().unwrap().len(), 1);
    assert_eq!(pages["midi_sources"][0]["outputs"][0]["bus"], "drums");
    let placements = pages["clips"].as_array().unwrap();
    assert_eq!(placements.len(), 2);
    for clip in placements {
        assert_eq!(clip["track"], "kick");
        assert_eq!(clip["instruments"], json!(["kick"]));
        assert_eq!(clip["notes"], 1);
    }
    assert!(t
        .fresh(&path, &reopened, 2400)?
        .iter()
        .flatten()
        .any(|s| *s != 0.));
    Ok(())
}

#[test]
fn outputs_add_creates_a_distinct_insert_and_keeps_the_other_cables_in_one_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("outputs.phlp");
    let (mut t, base) = drum_clip(&path)?;
    let first = t.go(json!({"op":"add_track","kind":"bus"}), &base)?;
    assert_eq!(first["id"], "insert");
    assert_eq!(first["score"]["tracks"]["insert"]["name"], "Insert");
    let routed = t.go(
        json!({"op":"connect","track":"kick","to":"insert","gain":0.25,"pre":true}),
        &first,
    )?;
    let added = t.go(
        json!({"op":"connect","track":"kick","new_insert":"Insert"}),
        &routed,
    )?;
    assert_eq!(added["id"], "insert-2");
    let tracks = &added["score"]["tracks"];
    assert_eq!(tracks["insert-2"]["name"], "Insert");
    assert_eq!(tracks["insert-2"]["kind"], "bus");
    assert_eq!(
        tracks["kick"]["outputs"],
        json!({"backing":1.0,"insert":0.25,"insert-2":1.0})
    );
    assert_eq!(tracks["kick"]["pre_outputs"], json!(["insert"]));
    let undone = t.clients[1]
        .call(json!({"op":"undo","token":added["token"],"checked":routed["digest"]}))?;
    assert_eq!(undone["score"], routed["score"]);
    Ok(())
}

#[test]
fn cli_and_mcp_route_by_bus_id_and_save_the_routing_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("routing.phlp");
    let (mut t, base) = drum_clip(&path)?;
    let original = render(&path, &base, 2400)?;
    let route = json!({"op":"connect","track":"kick","from":"master","new_insert":"Drum Mix"});
    let routed = t.go(route.clone(), &base)?;
    assert_eq!(routed["id"], "drum-mix");
    let tracks = &routed["score"]["tracks"];
    assert_eq!(
        tracks.as_object().unwrap().len(),
        base["score"]["tracks"].as_object().unwrap().len() + 1
    );
    assert_eq!(tracks["kick"]["outputs"], json!({"drum-mix":1.0}));
    assert_eq!(tracks["drum-mix"]["name"], "Drum Mix");
    assert!(tracks["drum-mix"].get("insert").is_none());
    assert!(t.fresh(&path, &routed, 2400)? == original);
    let undone =
        t.clients[1].call(json!({"op":"undo","token":routed["token"],"checked":base["digest"]}))?;
    assert_eq!(undone["score"], base["score"]);
    let routed = t.go(route, &undone)?;
    let bus = t.go(
        json!({"op":"add_track","kind":"bus","id":"room","name":"Room","at":0}),
        &routed,
    )?;
    assert_eq!(bus["id"], "room");
    let via = t.go(
        json!({"op":"connect","track":"drum-mix","from":"backing","to":"room"}),
        &bus,
    )?;
    assert_eq!(via["id"], "room");
    let same = t.clients[0]
        .call(json!({"op":"connect","track":"drum-mix","to":"room","token":via["token"]}))?;
    assert_eq!(same["id"], "room");
    assert_eq!(same["changed"], false);
    let sent = t.go(
        json!({"op":"connect","track":"kick","to":"room","gain":0.5}),
        &via,
    )?;
    let mix = t.fresh(&path, &sent, 2400)?;
    assert!(mix != original);
    let moved = t.go(
        json!({"op":"graph_position","track":"room","x":-75.5,"y":40}),
        &sent,
    )?;
    let placed = t.go(
        json!({"op":"graph_position","track":"master","x":260,"y":-10}),
        &moved,
    )?;
    assert!(t.fresh(&path, &placed, 2400)? == mix);
    let reopened = t.clients[1].call(json!({"op":"open","path":path}))?;
    assert_eq!(reopened["score"], placed["score"]);
    let view = t.clients[1].call(json!({"op":"refresh"}))?;
    let pages = &view["song"]["pages"];
    assert_eq!(
        pages["score"]["playlist"]["graph_positions"],
        json!({"room":[-75.5,40.0],"backing":[260.0,-10.0]})
    );
    let strips = pages["tracks"].as_array().unwrap();
    let buses: Vec<_> = strips.iter().filter(|row| row["kind"] == "bus").collect();
    assert_eq!(buses.len(), 2);
    assert!(strips.iter().all(|row| row.get("insert").is_none()));
    assert_eq!(buses[0]["id"], "room");
    let bus = buses[1];
    assert_eq!(bus["id"], "drum-mix");
    assert_eq!(
        bus["outputs"],
        json!([{"bus":"room","name":"Room","gain":1.0,"pre":false}])
    );
    assert_eq!(bus["strip"]["inputs"], json!(["kick"]));
    for mut invalid in [
        json!({"op":"add_track","kind":"bus","insert":37}),
        json!({"op":"add_track","kind":"instrument","insert":23}),
        json!({"op":"connect","track":"room","insert":37}),
        json!({"op":"connect","track":"room","to":"drum-mix"}),
        json!({"op":"connect","track":"kick","new_insert":37}),
        json!({"op":"connect","track":"kick","new_insert":" "}),
        json!({"op":"connect","track":"kick","new_insert":"Return","remove":true}),
        json!({"op":"connect","track":"kick"}),
        json!({"op":"connect","track":"kick","new_insert":"Return","to":"room"}),
        json!({"op":"connect","track":"kick","gain":2.0,"to":"room"}),
        json!({"op":"track","track":"kick","output":"master"}),
        json!({"op":"graph_position","track":"room","x":1}),
        json!({"op":"graph_position","track":"kick","x":1000001,"y":0}),
    ] {
        invalid["token"] = placed["token"].clone();
        assert!(t.clients[0].call(invalid.clone()).is_err(), "{invalid}");
    }
    let clear = t.go(json!({"op":"graph_position","track":"master"}), &placed)?;
    assert_eq!(clear["score"], moved["score"]);
    let clear = t.go(json!({"op":"graph_position","track":"room"}), &clear)?;
    assert_eq!(clear["score"], sent["score"]);
    let direct = t.go(
        json!({"op":"connect","track":"kick","from":"drum-mix","to":"master"}),
        &clear,
    )?;
    assert_eq!(direct["id"], "backing");
    assert_eq!(
        direct["score"]["tracks"]["kick"]["outputs"],
        json!({"backing":1.0,"room":0.5})
    );
    let direct = t.go(
        json!({"op":"connect","track":"drum-mix","from":"room","to":"backing"}),
        &direct,
    )?;
    assert_eq!(direct["id"], "backing");
    assert_eq!(
        direct["score"]["tracks"]["drum-mix"]["outputs"],
        json!({"backing":1.0})
    );
    Ok(())
}

#[test]
fn a_master_cable_can_move_with_its_level_tap_and_automation_then_disconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cables.phlp");
    let (mut t, base) = drum_clip(&path)?;
    let post = render(&path, &base, 2400)?;
    let pre = t.go(
        json!({"op":"connect","track":"kick","to":"master","pre":true,"gain":0.5}),
        &base,
    )?;
    assert_eq!(
        pre["score"]["tracks"]["kick"]["outputs"],
        json!({"backing":0.5})
    );
    let down = t.go(json!({"op":"track","track":"kick","gain":0.0}), &pre)?;
    let half = t.fresh(&path, &down, 2400)?;
    assert!(half.iter().any(|sample| sample[0].abs() > 0.001));
    assert!(half
        .iter()
        .zip(&post)
        .all(|(a, b)| *a == [b[0] * 0.5, b[1] * 0.5]));
    let automated = t.go(
        json!({"op":"automation","track":"kick","parameter":"output:backing","lane":{"points":[[0,0.1],[60,1.0]]}}),
        &down,
    )?;
    let before = t.fresh(&path, &automated, 2400)?;
    assert!(before != half);
    let moved = t.go(
        json!({"op":"connect","track":"kick","from":"master","new_insert":"Parallel"}),
        &automated,
    )?;
    let kick = &moved["score"]["tracks"]["kick"];
    assert_eq!(kick["outputs"], json!({"parallel":0.5}));
    assert_eq!(kick["pre_outputs"], json!(["parallel"]));
    let lanes = &moved["score"]["playlist"]["automation"]["kick"];
    assert_eq!(
        lanes["output:parallel"],
        automated["score"]["playlist"]["automation"]["kick"]["output:backing"]
    );
    assert!(lanes.get("output:backing").is_none());
    assert!(t.fresh(&path, &moved, 2400)? == before);
    let disconnected = t.go(
        json!({"op":"connect","track":"kick","to":"parallel","remove":true}),
        &moved,
    )?;
    assert_eq!(
        disconnected["score"]["tracks"]["kick"]["outputs"],
        json!({})
    );
    assert!(disconnected["score"]["playlist"]["automation"]["kick"]
        .get("output:parallel")
        .is_none());
    let reopened = t.clients[0].call(json!({"op":"open","path":path}))?;
    assert!(t
        .fresh(&path, &reopened, 2400)?
        .iter()
        .all(|f| *f == [0., 0.]));
    let undo = t.clients[1]
        .call(json!({"op":"undo","token":reopened["token"],"checked":moved["digest"]}))?;
    assert_eq!(undo["score"], moved["score"]);
    assert!(t.fresh(&path, &undo, 2400)? == before);
    Ok(())
}

#[test]
fn cli_and_mcp_list_only_instruments_with_notes_across_linked_clips() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("selection.phlp");
    let (mut t, base) = drum_clip(&path)?;
    let original = render(&path, &base, 2400)?;
    let note = json!({"tick":0,"duration":240,"pitch":60,"velocity":100});
    let both = t.go(
        json!({"op":"notes","clip":"kick.1","instrument":"snare",
        "set":{"hit":note}}),
        &base,
    )?;
    let linked = t.go(
        json!({"op":"duplicate_clip","clip":"kick.1","linked":true}),
        &both,
    )?;
    let pages = t.clients[1].call(json!({"op":"refresh"}))?;
    for clip in pages["song"]["pages"]["clips"].as_array().unwrap() {
        assert_eq!(clip["instruments"], json!(["kick", "snare"]));
        assert_eq!(clip["notes"], 2);
    }
    let snare = t.go(
        json!({"op":"notes","clip":"kick.1","remove":["hit"]}),
        &linked,
    )?;
    let pages = t.clients[0].call(json!({"op":"refresh"}))?;
    assert_eq!(
        pages["song"]["pages"]["clips"][0]["instruments"],
        json!(["snare"])
    );
    let one = render(&path, &snare, 2400)?;
    assert!(one.iter().flatten().any(|v| *v != 0.));
    assert!(one != original);
    let silent = t.go(
        json!({"op":"notes","clip":linked["id"],"instrument":"snare","remove":["hit"]}),
        &snare,
    )?;
    assert_eq!(
        silent["score"]["playlist"]["placements"],
        linked["score"]["playlist"]["placements"]
    );
    assert!(render(&path, &silent, 2400)?
        .iter()
        .flatten()
        .all(|v| *v == 0.));
    let saved = t.clients[1].call(json!({"op":"open","path":path}))?;
    let pattern = &saved["score"]["playlist"]["patterns"]["kick.1"];
    assert!(pattern.get("instruments").is_none());
    assert_eq!(pattern["events"], json!({}));
    assert!(pattern.get("parts").is_none());
    let projection = t.clients[1].call(json!({"op":"refresh"}))?;
    let pages = &projection["song"]["pages"];
    assert_eq!(pages["clips"].as_array().unwrap().len(), 2);
    for clip in pages["clips"].as_array().unwrap() {
        assert_eq!(clip["track"], "kick");
        assert_eq!(clip["instruments"], json!([]));
        assert_eq!(clip["notes"], 0);
        assert_eq!(pages["miniatures"][clip["id"].as_str().unwrap()], json!([]));
    }
    let listen = t.clients[0].call(json!({"op":"listen","token":saved["token"],
        "arguments":{"windows":[{"clip":"kick.1","instrument":"snare","event":"hit","after":2400}]}}))?;
    let info: Value = serde_json::from_str(listen["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(info["missing"], true);
    let restored = t.go(
        json!({"op":"notes","clip":"kick.1","instrument":"snare","set":{"hit":note}}),
        &saved,
    )?;
    assert_eq!(restored["score"], snare["score"]);
    assert_eq!(render(&path, &restored, 2400)?, one);
    let undo = t.clients[1]
        .call(json!({"op":"undo","token":restored["token"],"checked":saved["digest"]}))?;
    assert_eq!(undo["score"], saved["score"]);
    Ok(())
}

#[test]
fn cli_and_mcp_edit_hear_and_restore_independent_parts_of_one_midi_clip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("parts.phlp");
    let (mut t, base) = drum_clip(&path)?;
    let first = render(&path, &base, 2400)?;
    let extra = json!({"tick":4800,"duration":240,"pitch":62,"velocity":90});
    let both = t.go(
        json!({"op":"notes","clip":"kick.1","instrument":"snare",
        "set":{"hit":extra}}),
        &base,
    )?;
    let pattern = &both["score"]["playlist"]["patterns"]["kick.1"];
    assert_eq!(
        pattern["events"],
        base["score"]["playlist"]["patterns"]["kick.1"]["events"]
    );
    assert_eq!(pattern["parts"]["snare"]["hit"]["tick"], 4800);
    assert_eq!(both["frames"], 192000);
    let mixed = render(&path, &both, 122400)?;
    assert!(first.iter().flatten().any(|&v| v != 0.));
    assert_eq!(&mixed[..2400], first);
    assert!(mixed[120000..].iter().flatten().any(|&v| v != 0.));

    let mut reopened = Caller::start(false)?;
    let saved = reopened.call(json!({"op":"open","path":path}))?;
    assert_eq!(saved["score"], both["score"]);
    let projection = reopened.call(json!({"op":"refresh"}))?;
    let pages = &projection["song"]["pages"];
    assert_eq!(pages["clips"].as_array().unwrap().len(), 1);
    assert_eq!(pages["clips"][0]["track"], "kick");
    assert_eq!(pages["clips"][0]["instruments"], json!(["kick", "snare"]));
    assert_eq!(pages["clips"][0]["parts"], json!(["snare"]));
    assert_eq!(pages["clips"][0]["notes"], 2);
    assert_eq!(
        pages["miniatures"]["kick.1"],
        json!([[0, 6000, 60], [120000, 126000, 62]])
    );

    let selection = json!({"clip":"kick.1","instrument":"snare","events":["hit"]});
    let task = philoop_agent::harness::task(
        &path,
        &saved,
        &json!({"text":"Soften the snare","track":"snare","selection":selection}),
    )?;
    philoop_agent::harness::verify_request(&path, &task)?;
    assert_eq!(task["selection"], selection);
    let heard = t.clients[1].call(json!({"op":"listen","token":both["token"],
    "arguments":{"windows":[
        {"clip":"kick.1","event":"hit","after":2400},
        {"clip":"kick.1","event":"hit","instrument":"snare","after":2400}
    ]}}))?;
    for (index, start) in [(0, 0), (2, 120000)] {
        let info: Value = serde_json::from_str(heard["content"][index]["text"].as_str().unwrap())?;
        assert_eq!(info["frames"], json!([start, start + 2400]));
        assert_eq!(
            heard["content"][index + 1]["data"],
            STANDARD.encode(philoop_agent::listen::wav(
                48000,
                &mixed[start..start + 2400],
                true
            )?)
        );
    }
    for instrument in [
        json!("unknown"),
        json!("master"),
        json!(""),
        json!(7),
        Value::Null,
    ] {
        assert!(reopened
            .call(json!({"op":"notes","token":both["token"],"clip":"kick.1",
            "instrument":instrument,"set":{"hit":extra}}))
            .is_err());
    }
    assert_eq!(
        reopened.call(json!({"op":"inspect"}))?["token"],
        both["token"]
    );

    let linked = t.go(
        json!({"op":"duplicate_clip","clip":"kick.1","linked":true}),
        &both,
    )?;
    let removed = t.go(
        json!({"op":"notes","clip":linked["id"],"instrument":"snare",
        "remove":["hit"]}),
        &linked,
    )?;
    assert_eq!(
        removed["score"]["playlist"]["patterns"],
        base["score"]["playlist"]["patterns"]
    );
    let undo =
        reopened.call(json!({"op":"undo","token":removed["token"],"checked":linked["digest"]}))?;
    assert_eq!(undo["score"], linked["score"]);
    Ok(())
}

#[test]
fn every_track_and_clip_operation_works_through_cli_and_mcp() -> Result<()> {
    const BAR: u64 = fixture::BAR_FRAMES;
    const FAST_BAR: u64 = BAR / 4;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("parity.phlp");
    let wav = dir.path().join("Rim.wav");
    std::fs::write(
        &wav,
        philoop_agent::listen::wav(48000, &[[0.4, 0.2]; 2400], false)?,
    )?;
    fixture::create_with_drums(&path, fixture::Patterns::Linked)?;
    let mut cli = Caller::start(false)?;
    let mcp = Caller::start(true)?;
    let created = cli.call(json!({"op":"open","path":path}))?;
    let mut t = Turns {
        clients: [mcp, cli],
        step: 0,
        receipts: vec![],
    };
    t.clients[0].call(json!({"op":"open","path":path}))?;
    let original = t.fresh(&path, &created, 8 * BAR)?;
    let unlinked = dir.path().join("unlinked.phlp");
    fixture::create(&unlinked)?;
    let reference = philoop_agent::snapshot(&unlinked, None)?;
    for (song, patterns) in [(&created, 11), (&reference, 32)] {
        let list = &song["score"]["playlist"];
        assert_eq!(list["placements"].as_object().unwrap().len(), 32);
        assert_eq!(list["patterns"].as_object().unwrap().len(), patterns);
    }
    assert!(render(&unlinked, &reference, 8 * BAR)? == original);
    let tracks = |v: &Value| v["score"]["tracks"].clone();
    let v = t.go(json!({"op":"solo","tracks":["keys"]}), &created)?;
    assert_eq!(tracks(&v)["keys"]["solo"], true);
    assert!(tracks(&v)["kick"].get("solo").is_none());
    let glass = t.fresh(&path, &v, BAR)?;
    assert!(glass != original[..BAR as usize] && glass.iter().any(|f| f[0].abs() > 0.001));
    let v = t.go(json!({"op":"solo","tracks":["keys","kick"]}), &v)?;
    assert_eq!(tracks(&v)["kick"]["solo"], true);
    let v = t.go(json!({"op":"solo","tracks":[]}), &v)?;
    assert!(tracks(&v)["keys"].get("solo").is_none());
    assert!(t.fresh(&path, &v, 8 * BAR)? == original);
    let v = t.go(json!({"op":"clone_track","track":"keys"}), &v)?;
    assert_eq!(v["id"], "keys-2");
    assert_eq!(tracks(&v)["keys-2"]["position"], 4);
    let v = t.go(json!({"op":"move_track","track":"keys-2","to":0}), &v)?;
    assert_eq!(tracks(&v)["keys-2"]["position"], 0);
    assert_eq!(tracks(&v)["kick"]["position"], 1);
    let v = t.go(json!({"op":"delete_track","track":"keys-2"}), &v)?;
    assert_eq!(v["score"]["tracks"], created["score"]["tracks"]);
    assert_eq!(v["score"]["playlist"], created["score"]["playlist"]);
    assert!(t.fresh(&path, &v, 8 * BAR)? == original);
    let rows = |v: &Value| v["score"]["playlist"]["rows"].clone();
    let v = t.go(
        json!({"op":"lane","row":2,"name":"Backbeat","mute":true}),
        &v,
    )?;
    assert_eq!(rows(&v), json!({"2":{"name":"Backbeat","mute":true}}));
    let v = t.go(json!({"op":"solo","rows":[2]}), &v)?;
    assert!(t.fresh(&path, &v, BAR)? != original[..BAR as usize]);
    let v = t.go(json!({"op":"solo","rows":[]}), &v)?;
    let v = t.go(json!({"op":"lane","row":2,"name":null,"mute":false}), &v)?;
    assert_eq!(rows(&v), json!({"2":{}}));
    assert!(t.fresh(&path, &v, 8 * BAR)? == original);
    let v = t.go(json!({"op":"tempo","bpm":4 * fixture::BPM}), &v)?;
    assert_eq!(v["score"]["tempo"], json!([[0, 4 * fixture::BPM]]));
    assert_eq!(v["frames"], 8 * FAST_BAR);
    let v = t.go(
        json!({"op":"group_tracks","tracks":["kick","snare","hat"],"name":"Drums"}),
        &v,
    )?;
    assert_eq!(v["id"], "drums");
    assert_eq!(
        tracks(&v)["drums"],
        json!({"kind":"bus","name":"Drums","position":0})
    );
    assert_eq!(tracks(&v)["hat"]["output"], "drums");
    let v = t.go(json!({"op":"add_track","kind":"bus","name":"Verb"}), &v)?;
    assert_eq!(v["id"], "verb");
    let v = t.go(json!({"op":"connect","track":"keys","to":"verb"}), &v)?;
    assert_eq!(
        tracks(&v)["keys"]["outputs"],
        json!({"backing":1.0,"verb":1.0})
    );
    let v = t.go(
        json!({"op":"connect","track":"keys","to":"verb","gain":0.5,"pre":true}),
        &v,
    )?;
    assert_eq!(
        tracks(&v)["keys"]["outputs"],
        json!({"backing":1.0,"verb":0.5})
    );
    assert_eq!(tracks(&v)["keys"]["pre_outputs"], json!(["verb"]));
    let v = t.go(json!({"op":"track","track":"verb","output":"drums"}), &v)?;
    assert_eq!(tracks(&v)["verb"]["output"], "drums");
    t.fresh(&path, &v, 2 * FAST_BAR)?;
    let v = t.go(
        json!({"op":"connect","track":"keys","to":"verb","remove":true}),
        &v,
    )?;
    assert_eq!(tracks(&v)["keys"]["outputs"], json!({"backing":1.0}));
    let v = t.go(
        json!({"op":"track_eq","track":"keys","band":1,"db":6.0,"hz":1200.0}),
        &v,
    )?;
    assert_eq!(tracks(&v)["keys"]["eq"][1]["db"], 6.0);
    let v = t.go(
        json!({"op":"track_eq","track":"master","band":0,"db":-3.0}),
        &v,
    )?;
    assert_eq!(tracks(&v)["backing"]["eq"][0]["db"], -3.0);
    let v = t.go(
        json!({"op":"track","track":"pad","mute":true,"stereo_sep":0.5,"swap_stereo":true,
            "invert_phase":true,"delay_samples":64,"fx_enabled":false,"separator":true,"color":"#3366CC"}),
        &v,
    )?;
    assert_eq!(
        tracks(&v)["pad"],
        json!({"kind":"instrument","name":"Pad","position":2,"gain":created["score"]["tracks"]["pad"]["gain"],
            "pan":-0.12,"mute":true,"stereo_sep":0.5,"swap_stereo":true,"invert_phase":true,"delay_samples":64,
            "fx_enabled":false,"separator":true,"color":"#3366CC"})
    );
    let v = t.go(
        json!({"op":"track","track":"kick","cut_self":1,"cut_by":1,"swing_mix":0.5}),
        &v,
    )?;
    assert_eq!(tracks(&v)["kick"]["cut_self"], 1);
    assert_eq!(tracks(&v)["kick"]["swing_mix"], 0.5);
    let v = t.go(json!({"op":"track","track":"pad","reset":true}), &v)?;
    assert_eq!(
        tracks(&v)["pad"],
        json!({"kind":"instrument","name":"Pad","position":2,"separator":true,"color":"#3366CC"})
    );
    let v = t.go(
        json!({"op":"track","track":"master","gain":0.9,"pan":0.1,"color":"#101010","stereo_sep":0.2}),
        &v,
    )?;
    assert_eq!(tracks(&v)["backing"]["gain"], 0.9);
    let v = t.go(
        json!({"op":"instrument","track":"pluck","pact_file":WARM_SUB}),
        &v,
    )?;
    let pact = &v["score"]["instruments"]["pluck"];
    assert_eq!(pact["op"], "pact");
    assert_eq!(pact["files"]["bundle"], "Plugins/warm-sub.pact");
    assert!(v["score"]["playlist"]["samplers"].get("pluck").is_none());
    assert_eq!(v["manifest"]["name"], "Warm Sub");
    let v = t.go(
        json!({"op":"plugin_set","track":"pluck","params":{"filter/cutoff":2500.0}}),
        &v,
    )?;
    assert_eq!(
        v["score"]["instruments"]["pluck"]["params"]["filter/cutoff"],
        2500.0
    );
    let kick = dir.path().join("Kick.wav");
    fixture::write_sound(&kick, "Kick")?;
    let v = t.go(json!({"op":"instrument","track":"pluck","file":kick}), &v)?;
    assert!(v["score"]["instruments"].get("pluck").is_none());
    assert_eq!(
        v["score"]["playlist"]["samplers"]["pluck"],
        json!({"take":"Kick 2","frames":19200})
    );
    let v = t.go(json!({"op":"instrument","track":"pluck","file":wav}), &v)?;
    assert_eq!(
        v["score"]["playlist"]["samplers"]["pluck"],
        json!({"take":"Rim","frames":2400})
    );
    assert_eq!(v["score"]["takes"]["Rim"], "Samples/Rim.wav");
    let v = t.go(json!({"op":"load_sample","track":"pluck","file":wav}), &v)?;
    assert_eq!(v["score"]["playlist"]["samplers"]["pluck"]["take"], "Rim 2");
    let v = t.go(
        json!({"op":"sampler","track":"pluck","reverse":true,"normalize":true,"pitch_cents":200}),
        &v,
    )?;
    let sampler = &v["score"]["playlist"]["samplers"]["pluck"];
    assert_eq!(
        (sampler["reverse"].clone(), sampler["pitch_cents"].clone()),
        (json!(true), json!(200))
    );
    let v = t.go(json!({"op":"instrument","track":"pluck"}), &v)?;
    assert_eq!(v["score"]["playlist"]["samplers"]["pluck"], json!({}));
    let v = t.go(
        json!({"op":"add_clip","track":"pluck","tick":0,"length":1920,"name":"Fill"}),
        &v,
    )?;
    assert_eq!(v["id"], "pluck.1");
    assert_eq!(
        v["score"]["playlist"]["placements"]["pluck.1"]["length"],
        1920
    );
    let v = t.go(
        json!({"op":"notes","clip":"pluck.1","set":{"a":{"tick":0,"duration":240,"pitch":60,"velocity":100}}}),
        &v,
    )?;
    let v = t.go(
        json!({"op":"clip","clip":"keys.1","name":"Intro","color":"#AA5500"}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["patterns"]["keys.1"],
        json!({"name":"Intro","events":created["score"]["playlist"]["patterns"]["keys.1"]["events"],"color":"#AA5500"})
    );
    let v = t.go(
        json!({"op":"duplicate_clip","clip":"keys.1","tick":30720}),
        &v,
    )?;
    assert_eq!(v["id"], "keys.9");
    assert_eq!(v["frames"], 9 * FAST_BAR);
    let v = t.go(
        json!({"op":"duplicate_clip","clip":"keys.9","linked":true}),
        &v,
    )?;
    assert_eq!(v["id"], "keys.10");
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.10"]["pattern"],
        "keys.9"
    );
    let v = t.go(json!({"op":"unlink_clip","clip":"keys.10"}), &v)?;
    assert_eq!(v["id"], "keys.10");
    let v = t.go(
        json!({"op":"move_clip","clip":"keys.10","track":"bass"}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.10"]["track"],
        "bass"
    );
    let v = t.go(json!({"op":"trim_clip","clip":"keys.1","length":1920}), &v)?;
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.1"]["length"],
        1920
    );
    let v = t.go(json!({"op":"mute_clip","clip":"keys.2","mute":true}), &v)?;
    assert_eq!(v["score"]["playlist"]["placements"]["keys.2"]["mute"], true);
    let v = t.go(json!({"op":"slip_clip","clip":"keys.3","delta":240}), &v)?;
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.3"],
        json!({"pattern":"keys.3","tick":7680,"track":"keys","offset":240,"length":3840})
    );
    let v = t.go(json!({"op":"slice_clip","clip":"keys.4","tick":13440}), &v)?;
    assert_eq!(v["id"], "keys.11");
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.11"],
        json!({"pattern":"keys.11","tick":13440,"track":"keys","offset":1920,"length":1920})
    );
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.4"]["length"],
        1920
    );
    let v = t.go(
        json!({"op":"group_clips","clips":["keys.4","keys.11"],"group":"g1"}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["placements"]["keys.11"]["group"],
        "g1"
    );
    let v = t.go(json!({"op":"merge_clips","clips":["keys.5","keys.6"]}), &v)?;
    assert_eq!(v["id"], "keys.12");
    let list = &v["score"]["playlist"];
    for id in ["keys.5", "keys.6"] {
        assert!(list["placements"].get(id).is_none());
        assert_eq!(list["patterns"][id]["track"], "keys");
    }
    assert_eq!(
        list["placements"]["keys.12"],
        json!({"pattern":"keys.12","tick":15360,"track":"keys"})
    );
    assert_eq!(
        list["patterns"]["keys.12"]["events"]
            .as_object()
            .unwrap()
            .len(),
        10
    );
    let v = t.go(json!({"op":"delete_clip","clip":"keys.7"}), &v)?;
    assert!(v["score"]["playlist"]["placements"].get("keys.7").is_none());
    assert_eq!(
        v["score"]["playlist"]["patterns"]["keys.7"]["track"],
        "keys"
    );
    let v = t.go(json!({"op":"import","path":wav,"start":FAST_BAR}), &v)?;
    assert_eq!(
        (v["id"].clone(), v["track"].clone()),
        (json!("rim"), json!("rim"))
    );
    assert_eq!(tracks(&v)["rim"]["kind"], "audio");
    let v = t.go(json!({"op":"group_clips","audio":["rim"],"group":"g1"}), &v)?;
    assert_eq!(v["score"]["clips"]["rim"]["group"], "g1");
    let v = t.go(json!({"op":"add_track","kind":"audio"}), &v)?;
    assert_eq!(v["id"], "audio-1");
    let v = t.go(
        json!({"op":"add_effect","track":"keys","kind":"gain","slot":5}),
        &v,
    )?;
    assert_eq!(v["id"], "gain");
    assert_eq!(v["score"]["playlist"]["fx"]["gain"]["slot"], 4);
    let v = t.go(json!({"op":"effect_mix","effect":"gain","mix":0.5}), &v)?;
    assert_eq!(v["score"]["playlist"]["fx"]["gain"]["mix"], 0.5);
    let v = t.go(
        json!({"op":"move_effect","track":"keys","from":5,"to":12}),
        &v,
    )?;
    assert_eq!(v["score"]["playlist"]["fx"]["gain"]["slot"], 11);
    let v = t.go(
        json!({"op":"route_effect","track":"keys","slot":12,"connected":false}),
        &v,
    )?;
    assert_eq!(tracks(&v)["keys"]["effects"], json!(["colour"]));
    let v = t.go(
        json!({"op":"route_effect","track":"keys","slot":12,"connected":true}),
        &v,
    )?;
    assert_eq!(tracks(&v)["keys"]["effects"], json!(["colour", "gain"]));
    let v = t.go(
        json!({"op":"replace_effect","track":"keys","slot":12,"kind":"lowpass"}),
        &v,
    )?;
    assert_eq!(v["id"], "lowpass");
    assert!(v["score"]["effects"].get("gain").is_none());
    let v = t.go(json!({"op":"remove_effect","track":"keys","slot":12}), &v)?;
    assert!(v["score"]["effects"].get("lowpass").is_none());
    let v = t.go(
        json!({"op":"add_effect","track":"master","kind":"gain"}),
        &v,
    )?;
    assert_eq!(tracks(&v)["backing"]["effects"], json!(["gain"]));
    let mut graph = v["score"]["effects"]["gain"]["graph"].clone();
    graph["nodes"]["Gain"]["value"] = json!(0.8);
    let v = t.go(json!({"op":"edit_patch","id":"gain","graph":graph}), &v)?;
    assert_eq!(
        v["score"]["effects"]["gain"]["graph"]["nodes"]["Gain"]["value"],
        0.8
    );
    let v = t.go(json!({"op":"swing","swing":0.5}), &v)?;
    assert_eq!(v["score"]["playlist"]["swing"], 0.5);
    let v = t.go(json!({"op":"pan_law","pan_law":"triangular"}), &v)?;
    assert_eq!(v["score"]["playlist"]["pan_law"], "triangular");
    let before = v.clone();
    let v = t.go(json!({"op":"delete_track","track":"drums"}), &v)?;
    assert!(tracks(&v)["kick"].get("output").is_none());
    assert!(tracks(&v)["verb"].get("output").is_none());
    let heard = t.fresh(&path, &v, 4 * FAST_BAR)?;
    assert!(heard.iter().any(|f| f[0].abs() > 1e-4));
    let undo =
        t.clients[1].call(json!({"op":"undo","token":v["token"],"checked":before["digest"]}))?;
    assert_eq!(undo["score"], before["score"]);
    let last = t.receipts.pop().context("no gestures")?;
    assert_eq!(last, v["edit_token"]);
    let mut head = undo["token"].clone();
    for (i, receipt) in t.receipts.iter().rev().enumerate() {
        head = t.clients[i % 2].call(json!({"op":"reverse_edit","token":head,"target":receipt}))?
            ["token"]
            .clone();
    }
    let back = t.clients[0].call(json!({"op":"inspect"}))?;
    assert_eq!(back["token"], head);
    assert_eq!(back["frames"], 8 * BAR);
    for key in [
        "tempo",
        "tracks",
        "playlist",
        "instruments",
        "effects",
        "clips",
        "takes",
    ] {
        assert_eq!(back["score"][key], created["score"][key], "{key}");
    }
    assert!(t.fresh(&path, &back, 8 * BAR)? == original);
    Ok(())
}

fn places(v: &Value) -> Vec<String> {
    philoop_music::playlist::track_order(&v["score"])
        .unwrap()
        .into_iter()
        .map(|(id, row)| {
            let parent = row
                .parent()
                .map(|bus| format!("{bus}/"))
                .unwrap_or_default();
            format!("{parent}{id}:{}", row.position)
        })
        .collect()
}

#[test]
fn cli_and_mcp_draw_before_linking_automation_to_multiple_targets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("free.phlp");
    fixture::create(&path)?;
    let mut t = Turns {
        clients: [Caller::start(false)?, Caller::start(true)?],
        step: 0,
        receipts: vec![],
    };
    let song = t.clients[0].call(json!({"op":"open","path":path}))?;
    t.clients[1].call(json!({"op":"open","path":path}))?;
    let before = render(&path, &song, 4800)?;
    assert!(before.iter().flatten().any(|&v| v != 0.));
    let guide = t.clients[1].call(json!({"op":"describe","operation":"add_automation"}))?;
    let empty = t.go(guide["example"].clone(), &song)?;
    assert_eq!(empty["id"], "1");
    assert_eq!(
        empty["score"]["playlist"]["curves"]["1"]["lane"]["points"],
        json!([])
    );
    let moved = t.go(
        json!({"op":"move_playlist_track","track":"pluck","to":0}),
        &empty,
    )?;
    let drawn = t.go(
        json!({"op":"automation_curve","id":"1","lane":{"points":[[0,0],[960,1]],"mode":"step"}}),
        &moved,
    )?;
    assert_eq!(render(&path, &drawn, 4800)?, before);
    let linked = t.go(
        json!({"op":"link_automation","id":"1","track":"master","parameter":"gain"}),
        &drawn,
    )?;
    let both = t.go(
        json!({"op":"link_automation","id":"1","track":"kick","parameter":"pan"}),
        &linked,
    )?;
    let list = &both["score"]["playlist"];
    let targets = &list["curves"]["1"]["targets"];
    assert!(targets.get("backing/gain").is_some() && targets.get("kick/pan").is_some());
    assert_eq!(list["automation"], song["score"]["playlist"]["automation"]);
    assert_eq!(list["order"], moved["score"]["playlist"]["order"]);
    let catalog = t.clients[0].call(json!({"op":"parameters","track":"master"}))?;
    assert_eq!(catalog["parameters"]["gain"]["linked_curve"], "1");
    assert_eq!(catalog["parameters"]["gain"]["lane"]["mode"], "step");
    let muted = t.fresh(&path, &both, 4800)?;
    assert!(muted.iter().flatten().all(|&v| v == 0.));
    t.clients[0].call(json!({"op":"open","path":path}))?;
    let refresh = t.clients[0].call(json!({"op":"refresh"}))?;
    assert_eq!(refresh["song"]["pages"]["playlist_order"], list["order"]);
    assert_eq!(list["order"][0], "pluck");
    assert_eq!(
        refresh["song"]["pages"]["picker"]["automation"],
        json!(["automation:/1"])
    );
    let unlinked = t.go(
        json!({"op":"link_automation","id":"1","track":"master","parameter":"gain","remove":true}),
        &both,
    )?;
    let curve = &unlinked["score"]["playlist"]["curves"]["1"];
    assert_eq!(curve["lane"], list["curves"]["1"]["lane"]);
    assert_eq!(curve["targets"].as_object().unwrap().len(), 1);
    assert!(curve["targets"].get("kick/pan").is_some());
    let cleared = t.go(
        json!({"op":"automation_curve","id":"1","lane":{"points":[]}}),
        &unlinked,
    )?;
    assert_eq!(render(&path, &cleared, 4800)?, before);
    let deleted = t.go(
        json!({"op":"automation_curve","id":"1","remove":true}),
        &cleared,
    )?;
    let mut expected = song["score"].clone();
    for placement in expected["playlist"]["placements"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        let original_lane = ["kick", "snare", "hat", "keys"]
            .iter()
            .position(|id| placement["track"] == *id)
            .unwrap()
            + 1;
        placement["row"] = json!(original_lane);
    }
    expected["playlist"]["order"] = json!(["pluck", "kick", "snare", "hat", "keys", "pad", "bass"]);
    assert_eq!(deleted["score"], expected);
    Ok(())
}

#[test]
fn cli_and_mcp_place_and_move_automation_clips_without_disturbing_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("curves.phlp");
    fixture::create(&path)?;
    let mut t = Turns {
        clients: [Caller::start(false)?, Caller::start(true)?],
        step: 0,
        receipts: vec![],
    };
    let song = t.clients[0].call(json!({"op":"open","path":path}))?;
    t.clients[1].call(json!({"op":"open","path":path}))?;
    let before = render(&path, &song, 4800)?;
    let guide = t.clients[1].call(json!({"op":"describe","operation":"automation_clip"}))?;
    assert_eq!(guide["fields"], json!(["track", "edit"]));
    let row = t.go(json!({"op":"add_automation"}), &song)?;
    let first = t.go(guide["example"].clone(), &row)?;
    assert_eq!(first["id"], "1");
    let linked = t.go(
        json!({"op":"link_automation","id":"1","track":"master","parameter":"gain"}),
        &first,
    )?;
    let edit = |edit: Value| json!({"op":"automation_clip","track":"/1","edit":edit});
    let copied = t.go(
        edit(json!({"action":"duplicate","id":"1","new_id":"2","tick":7680})),
        &linked,
    )?;
    assert_eq!(copied["id"], "2");
    let moved = t.go(edit(json!({"action":"move","id":"2","tick":3840})), &copied)?;
    let curve = &moved["score"]["playlist"]["curves"]["1"];
    assert_eq!(
        curve["targets"],
        linked["score"]["playlist"]["curves"]["1"]["targets"]
    );
    let clips = &curve["lane"]["clips"];
    assert_eq!(clips[1]["tick"], 3840);
    assert_eq!(clips[1]["source"], clips[0]["source"]);
    assert_eq!(clips[1]["source"]["bends"]["0"], 0.5);
    assert_eq!(clips[1]["source"]["points"][0][1], 0.25);
    assert_eq!(
        moved["score"]["playlist"]["placements"],
        song["score"]["playlist"]["placements"]
    );
    assert_ne!(t.fresh(&path, &moved, 4800)?, before);
    let mut conflict = edit(json!({"action":"move","id":"2","tick":100}));
    conflict["token"] = moved["token"].clone();
    assert!(t.clients[1].call(conflict).is_err());
    let reopened = t.clients[0].call(json!({"op":"open","path":path}))?;
    assert_eq!(reopened["score"], moved["score"]);
    let restored = t.clients[1].call(json!({
        "op":"reverse_edit","token":reopened["token"],"target":moved["edit_token"]
    }))?;
    assert_eq!(restored["digest"], copied["digest"]);
    Ok(())
}

#[test]
fn cli_and_mcp_reorder_instruments_and_cards_without_changing_lanes_or_the_mix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rows.phlp");
    fixture::create(&path)?;
    let mut t = Turns {
        clients: [Caller::start(false)?, Caller::start(true)?],
        step: 0,
        receipts: vec![],
    };
    let mut song = t.clients[0].call(json!({"op":"open","path":path}))?;
    t.clients[1].call(json!({"op":"open","path":path}))?;
    for action in [
        json!({"op":"group_tracks","tracks":["kick","snare"],"name":"Drums"}),
        json!({"op":"automation","track":"drums","parameter":"pan","lane":{"points":[[0,-0.5],[960,0.5]]}}),
        json!({"op":"automation","track":"master","parameter":"gain","lane":{"points":[[0,0.2],[960,1.0]]}}),
    ] {
        song = t.go(action, &song)?;
    }
    let before = song.clone();
    let sound = render(&path, &song, 24000)?;
    song = t.go(
        json!({"op":"move_playlist_track","track":"kick","to":8}),
        &song,
    )?;
    let list = &song["score"]["playlist"];
    assert_eq!(
        list["order"],
        json!([
            "snare",
            "hat",
            "keys",
            "pad",
            "bass",
            "pluck",
            "drums/pan",
            "backing/gain",
            "kick"
        ])
    );
    for (track, key, row) in [("drums", "pan", 8), ("backing", "gain", 9)] {
        let clip = &list["automation"][track][key]["clips"][0];
        assert_eq!(clip["row"], row);
        assert_eq!(clip["tick"], 0);
        assert_eq!(
            clip["source"]["points"],
            before["score"]["playlist"]["automation"][track][key]["points"]
        );
    }
    assert_eq!(song["score"]["tracks"], before["score"]["tracks"]);
    assert_eq!(render(&path, &song, 24000)?, sound);

    let pages = |client: &mut Caller| -> Result<Value> {
        Ok(client.call(json!({"op":"refresh"}))?["song"]["pages"].clone())
    };
    let shown = pages(&mut t.clients[0])?;
    assert_eq!(shown["playlist_order"], list["order"]);
    let newest = json!(["automation:backing/gain", "automation:drums/pan"]);
    assert_eq!(shown["picker"]["automation"], newest);
    let moved = t.go(
        json!({"op":"move_card","card":"automation:master/gain","below":"automation:drums/pan"}),
        &song,
    )?;
    for client in &mut t.clients {
        assert_eq!(
            pages(client)?["picker"]["automation"],
            json!(["automation:drums/pan", "automation:backing/gain"])
        );
    }
    let mut same = moved["score"].clone();
    same["playlist"]["picker"] = list["picker"].clone();
    assert_eq!(same, song["score"]);
    assert_eq!(render(&path, &moved, 24000)?, sound);
    let undo =
        t.clients[1].call(json!({"op":"undo","token":moved["token"],"checked":song["digest"]}))?;
    assert_eq!(undo["score"], song["score"]);
    let top = t.go(
        json!({"op":"move_card","card":"automation:drums/pan"}),
        &undo,
    )?;
    let order = pages(&mut t.clients[0])?;
    assert_eq!(order["picker"]["automation"][0], "automation:drums/pan");
    for cmd in [
        json!({"op":"move_playlist_track","track":"master/gain","to":0}),
        json!({"op":"move_card","card":"midi:kick.1"}),
        json!({"op":"move_card","card":"automation:drums/pan","below":"midi:kick.1"}),
        json!({"op":"move_card"}),
    ] {
        let mut cmd = cmd;
        cmd["token"] = top["token"].clone();
        assert!(t.clients[1].call(cmd.clone()).is_err(), "{cmd}");
    }
    Ok(())
}

#[test]
fn tracks_nest_under_their_bus_through_cli_and_mcp() -> Result<()> {
    const BAR: u64 = 96000;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("nest.phlp");
    fixture::create(&path)?;
    let mut cli = Caller::start(false)?;
    let mcp = Caller::start(true)?;
    let created = cli.call(json!({"op":"open","path":path}))?;
    let mut t = Turns {
        clients: [mcp, cli],
        step: 0,
        receipts: vec![],
    };
    t.clients[0].call(json!({"op":"open","path":path}))?;
    let original = t.fresh(&path, &created, 4 * BAR)?;
    let v = t.go(
        json!({"op":"group_tracks","tracks":["hat","snare"],"name":"Drums"}),
        &created,
    )?;
    assert_eq!(v["id"], "drums");
    assert_eq!(
        places(&v),
        [
            "kick:0",
            "drums:1",
            "drums/snare:0",
            "drums/hat:1",
            "keys:2",
            "pad:3",
            "bass:4",
            "pluck:5"
        ]
    );
    let v = t.go(json!({"op":"track","track":"kick","output":"drums"}), &v)?;
    let grouped = [
        "drums:0",
        "drums/snare:0",
        "drums/hat:1",
        "drums/kick:2",
        "keys:1",
        "pad:2",
        "bass:3",
        "pluck:4",
    ];
    assert_eq!(places(&v), grouped);
    let v = t.go(json!({"op":"solo","tracks":["drums"]}), &v)?;
    let drums = t.fresh(&path, &v, 4 * BAR)?;
    let v = t.go(
        json!({"op":"move_playlist_track","track":"keys","to":1}),
        &v,
    )?;
    assert_eq!(
        v["score"]["playlist"]["order"],
        json!(["kick", "keys", "snare", "hat", "pad", "bass", "pluck"])
    );
    assert_eq!(places(&v), grouped);
    assert!(t.fresh(&path, &v, 4 * BAR)? == drums);
    let order = v["score"]["playlist"]["order"].clone();
    let v = t.go(json!({"op":"move_track","track":"keys","to":1}), &v)?;
    assert_eq!(v["score"]["playlist"]["order"], order);
    assert_eq!(
        places(&v),
        [
            "drums:0",
            "drums/keys:0",
            "drums/snare:1",
            "drums/hat:2",
            "drums/kick:3",
            "pad:1",
            "bass:2",
            "pluck:3"
        ]
    );
    assert!(t.fresh(&path, &v, 4 * BAR)? != drums);
    let v = t.go(json!({"op":"track","track":"keys","output":"master"}), &v)?;
    assert_eq!(places(&v), grouped);
    assert!(t.fresh(&path, &v, 4 * BAR)? == drums);
    let v = t.go(json!({"op":"solo","tracks":[]}), &v)?;
    let v = t.go(json!({"op":"track","track":"drums","folded":true}), &v)?;
    assert_eq!(v["score"]["tracks"]["drums"]["folded"], true);
    for client in &mut t.clients {
        let refused = client
            .call(json!({"op":"move_playlist_track","token":v["token"],"track":"drums","to":0}));
        let error = format!("{:#}", refused.unwrap_err());
        assert!(error.contains("Choose an instrument"), "{error}");
        let refused =
            client.call(json!({"op":"track","token":v["token"],"track":"keys","folded":true}));
        let error = format!("{:#}", refused.unwrap_err());
        assert!(error.contains("Only a bus folds"), "{error}");
    }
    let before = v.clone();
    let v = t.go(json!({"op":"delete_track","track":"drums"}), &v)?;
    assert_eq!(
        places(&v),
        ["snare:0", "hat:1", "kick:2", "keys:3", "pad:4", "bass:5", "pluck:6"]
    );
    assert!(t.fresh(&path, &v, 4 * BAR)? == original);
    let undo =
        t.clients[1].call(json!({"op":"undo","token":v["token"],"checked":before["digest"]}))?;
    assert_eq!(undo["score"], before["score"]);
    let last = t.receipts.pop().context("no gestures")?;
    assert_eq!(last, v["edit_token"]);
    let mut head = undo["token"].clone();
    for (i, receipt) in t.receipts.iter().rev().enumerate() {
        head = t.clients[i % 2].call(json!({"op":"reverse_edit","token":head,"target":receipt}))?
            ["token"]
            .clone();
    }
    let back = t.clients[0].call(json!({"op":"inspect"}))?;
    assert_eq!(back["token"], head);
    assert_eq!(back["score"]["tracks"], created["score"]["tracks"]);
    assert_eq!(back["score"]["playlist"], created["score"]["playlist"]);
    assert!(t.fresh(&path, &back, 4 * BAR)? == original);
    Ok(())
}

#[test]
fn preset_requests_validate_every_field_before_writing() -> Result<()> {
    for mcp in [false, true] {
        let dir = tempfile::tempdir()?;
        let song = dir.path().join("test.phlp");
        let home = dir.path().join("private");
        let mut client = Caller::start_in(mcp, Some(&home))?;
        let new = client.call(json!({"op":"new","path":song}))?;
        let track=client.call(json!({"op":"add_track","kind":"instrument","name":"Warm Sub","token":new["token"],"pact_file":WARM_SUB}))?;
        let id = &track["id"];
        let mut peer = Caller::start(!mcp)?;
        peer.call(json!({"op":"open","path":song}))?;
        let valid=peer.call(json!({"op":"plugin_set","track":id,"token":track["token"],"params":{"filter/cutoff":1200}}))?;
        let mut before = client.call(json!({"op":"inspect"}))?;
        let activity = before.as_object_mut().unwrap().remove("activity").unwrap();
        assert_eq!(activity["next"], valid["token"]);
        let lib = dir.path().join("missing");
        let mut invalid = vec![];
        for params in [
            json!({"filter/cutoff":900,"tone/drive":"bad"}),
            json!({"tone/drive":null}),
        ] {
            if client
                .call(json!({"op":"plugin_set","track":id,"token":valid["token"],"params":params}))
                .is_ok()
            {
                invalid.push(params);
            }
        }
        for args in [
            json!({"library_dir":123}),
            json!({"library_dir":" "}),
            json!({"path":123}),
            json!({"path":" "}),
            json!({"path":dir.path().join("other")}),
            json!({"overwrite":0}),
            json!({"bake_state":null}),
            json!({"name":1}),
            json!({"token":false}),
            json!({"token":null}),
            json!({"token":track["token"]}),
        ] {
            let mut cmd = json!({"op":"save_plugin","track":id,"library_dir":lib});
            cmd.as_object_mut()
                .unwrap()
                .extend(args.as_object().unwrap().clone());
            if client.call(cmd).is_ok() {
                invalid.push(args);
            }
        }
        client.call(json!({"op":"plugin_inspect","track":id}))?;
        client.call(json!({"op":"plugin_inspect","track":id,"token":valid["token"]}))?;
        for token in [json!(1), Value::Null, track["token"].clone()] {
            if client
                .call(json!({"op":"plugin_inspect","track":id,"token":token}))
                .is_ok()
            {
                invalid.push(token);
            }
        }
        assert!(invalid.is_empty(), "{invalid:?}");
        assert_eq!(before, client.call(json!({"op":"inspect"}))?);
        assert!(!lib.exists() && !dir.path().join("other.pact").exists());
        assert!(!home.join("Plugins").exists());
        client.call(json!({"op":"save_plugin","track":id}))?;
        assert_eq!(std::fs::read_dir(home.join("Plugins"))?.count(), 1);
        client.call(
            json!({"op":"save_plugin","track":id,"token":valid["token"],"library_dir":lib}),
        )?;
        client.call(json!({"op":"save_plugin","track":id,"library_dir":lib,"overwrite":true}))?;
        assert_eq!(std::fs::read_dir(lib)?.count(), 1);
    }
    Ok(())
}

#[test]
fn desktop_save_refuses_a_divergent_history_at_the_same_sequence() -> Result<()> {
    use philoop_agent::Desk;
    for _ in 0..3 {
        let dir = tempfile::tempdir()?;
        let song = dir.path().join("test.phlp");
        let mut client = Caller::start(false)?;
        client.call(json!({"op":"new","path":song}))?;
        let prepare = |bpm| -> Result<_> {
            let mut desk = Desk::default();
            desk.request(
                &json!({"op":"open","path":song,"work_root":dir.path().join("work")}),
                true,
            )?;
            let start = desk.request(&json!({"op":"inspect"}), false)?;
            let edit = desk.request(
                &json!({"op":"tempo","token":start["token"],"bpm":bpm}),
                false,
            )?;
            Ok((desk, edit))
        };
        let (mut first, a) = prepare(110)?;
        let (mut second, b) = prepare(120)?;
        assert_eq!(a["token"], b["token"]);
        let save = json!({"op":"save_song","token":a["token"],"overwrite":true,"path":song});
        first.request(&save, true)?;
        let seen = client.call(json!({"op":"inspect"}))?;
        let disk = std::fs::read(&song)?;
        assert!(second.request(&save, true).is_err());
        assert_eq!(disk, std::fs::read(&song)?);
        assert_eq!(
            second.request(&json!({"op":"inspect"}), false)?["digest"],
            b["digest"]
        );
        let copy = dir.path().join("copy.phlp");
        second.request(
            &json!({"op":"save_song","token":b["token"],"path":copy}),
            true,
        )?;
        let reversed =
            client.call(json!({"op":"reverse_edit","token":seen["token"],"target":a["token"]}))?;
        assert_eq!(reversed["score"]["tempo"], json!([[0, 140]]));
        assert_eq!(
            client.call(json!({"op":"open","path":copy}))?["digest"],
            b["digest"]
        );
    }
    Ok(())
}

#[test]
fn noisy_native_probe_leaves_both_protocols_usable() -> Result<()> {
    let Some(cc) = ["gcc", "clang"].into_iter().find(|cc| {
        philoop_engine::helper(cc)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    }) else {
        eprintln!("skipping noisy CLAP fixture: gcc or clang required");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let fixture = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/gain.clap.c"),
    )?;
    for fail in [true, false] {
        let source = dir.path().join("probe.c");
        let module = dir.path().join(format!("noisy-{fail}.clap"));
        let init = if fail {
            "return false;"
        } else {
            "return path!=NULL;"
        };
        let instrumented=fixture.replace("static bool begin(Text path) { return path!=NULL; }",&format!(r#"static bool begin(Text path) {{ puts("initializing gain"); fflush(stdout); {init} }}"#));
        assert_ne!(instrumented, fixture);
        std::fs::write(&source, format!("#include <stdio.h>\n{instrumented}"))?;
        let mut compiler = philoop_engine::helper(cc);
        if !cfg!(windows) {
            compiler.arg("-fPIC");
        }
        ensure!(compiler
            .current_dir(dir.path())
            .args(["-std=c11", "-shared"])
            .arg(&source)
            .arg("-o")
            .arg(&module)
            .status()?
            .success());
        for mcp in [false, true] {
            let mut client = Caller::start(mcp)?;
            let song = client.call(
                json!({"op":"new","path":dir.path().join(format!("test-{fail}-{mcp}.phlp"))}),
            )?;
            let result = client.call(json!({"op":"plugin_inspect","plugin_path":module}));
            assert_eq!(result.is_err(), fail, "{result:?}");
            assert_eq!(
                client.call(json!({"op":"inspect"}))?["digest"],
                song["digest"]
            );
        }
    }
    Ok(())
}

#[test]
fn backup_never_adopts_an_unverified_destination() -> Result<()> {
    use philoop_agent::Desk;
    use std::fs;
    for continuing in [false, true] {
        for case in [
            "peer",
            "replacement",
            "same",
            "missing",
            "renamed",
            "deleted_after",
            "other",
        ] {
            let dir = tempfile::tempdir()?;
            let song = dir.path().join("song.phlp");
            let backup = dir.path().join("backup.phlp");
            let copy = dir.path().join("copy.phlp");
            let work = dir.path().join("work");
            let mut peer = Desk::default();
            Desk::default().request(&json!({"op":"new","path":backup,"bpm":120}), false)?;
            let bytes = fs::read(&backup)?;
            let initial = peer.request(&json!({"op":"new","path":song,"bpm":100}), false)?;
            let mut desk = Desk::default();
            let original_path = song.canonicalize()?;
            if continuing {
                desk.request(&json!({"op":"open","path":song,"work_root":work}), true)?;
            }
            match case {
                "missing" => fs::remove_file(&song)?,
                "renamed" => fs::rename(&song, dir.path().join("moved.phlp"))?,
                "peer" => {
                    peer.request(
                        &json!({"op":"tempo","token":initial["token"],"bpm":135}),
                        false,
                    )?;
                }
                "replacement" => fs::write(&song, b"unrelated")?,
                "other" => {
                    fs::copy(&song, &copy)?;
                }
                _ => {}
            }
            let target = if case == "other" { &copy } else { &song };
            let old_name = if case == "other" {
                target.canonicalize()?
            } else {
                original_path
            };
            let opened = desk.request(
                &json!({
                    "op":"open", "path":backup, "work_root":work,
                    "revert":{"title":"song","saved_path":old_name}
                }),
                true,
            )?;
            assert_eq!(opened["reverted"], true);
            assert_ne!(desk.path()?, backup.canonicalize()?);
            let view = desk.request(&json!({"op":"inspect"}), false)?;
            assert_eq!(view["score"]["tempo"], json!([[0, 120]]));
            if case == "deleted_after" {
                fs::remove_file(target)?;
            }
            let before = fs::read(target).ok();
            let mut save =
                json!({"op":"save_song","overwrite":true,"path":target,"token":view["token"]});
            let result = desk.request(&save, true);
            let verified = continuing && case == "same";
            assert_eq!(
                result.is_ok(),
                verified,
                "continuing={continuing} {case} {result:?}"
            );
            if !verified {
                assert_eq!(fs::read(target).ok(), before);
                save["overwrite"] = json!(false);
                if before.is_some() {
                    assert!(desk.request(&save, true).is_err());
                    save["path"] = json!(dir.path().join("new.phlp"));
                }
                desk.request(&save, true)?;
            }
            let reopened = peer.request(&json!({"op":"open","path":save["path"]}), false)?;
            assert_eq!(reopened["digest"], view["digest"]);
            assert_eq!(bytes, fs::read(backup)?);
        }
    }
    Ok(())
}

#[test]
fn save_reservation_releases_after_exit_and_excludes_writers() -> Result<()> {
    use philoop_agent::Desk;
    use std::fs;
    const CHILD: &str = "PHILOOP_TEST_INTERRUPTED_SAVE";
    if let Some(marker) = std::env::var_os(CHILD) {
        let held = fs::File::create_new(marker)?;
        held.try_lock()?;
        std::process::exit(73);
    }
    let d = tempfile::tempdir()?;
    let path = d.path().join("song.phlp");
    let marker = path.with_extension("phlp.saving");
    let mut agent = Desk::default();
    let start = agent.request(&json!({"op":"new","path":path}), false)?;
    let mut desk = Desk::default();
    desk.request(
        &json!({"op":"open","path":path,"work_root":d.path().join("work")}),
        true,
    )?;
    let save = json!({"op":"save_song","path":path,"overwrite":true,"token":start["token"]});
    let bytes = fs::read(&path)?;
    let child = philoop_engine::helper(std::env::current_exe()?)
        .args([
            "--exact",
            "save_reservation_releases_after_exit_and_excludes_writers",
        ])
        .env(CHILD, &marker)
        .status()?;
    assert_eq!(child.code(), Some(73));
    desk.request(&save, true)?;
    let locked = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&marker)?;
    locked.try_lock()?;
    let saved = fs::read(&path)?;
    assert!(desk.request(&save, true).is_err());
    let edit = json!({"op":"tempo","token":start["token"],"bpm":135});
    assert!(agent.request(&edit, false).is_err());
    assert_eq!(saved, fs::read(&path)?);
    drop(locked);
    for suffix in ["phlp-journal", "phlp-wal", "phlp-shm"] {
        let journal = path.with_extension(suffix);
        fs::write(&journal, b"pending")?;
        assert!(desk.request(&save, true).is_err());
        assert_eq!(fs::read(&journal)?, b"pending");
        fs::remove_file(journal)?;
    }
    desk.request(&save, true)?;
    agent.request(&edit, false)?;
    assert!(desk.request(&save, true).is_err());
    assert_ne!(bytes, fs::read(path)?);
    Ok(())
}

#[test]
fn desktop_save_races_an_agent_or_a_new_file_without_overwriting_the_winner() -> Result<()> {
    use philoop_agent::Desk;
    for create in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("song.phlp");
        let mut peer = Desk::default();
        let original = peer.request(&json!({"op":"new","path":path}), false)?;
        let mut desktop = Desk::default();
        desktop.request(
            &json!({"op":"open","path":path,"work_root":dir.path().join("work")}),
            true,
        )?;
        let edited = desktop.request(
            &json!({"op":"tempo","token":original["token"],"bpm":120}),
            false,
        )?;
        if create {
            std::fs::remove_file(&path)?;
        }
        let cmd = if create {
            json!({"op":"new","path":path,"bpm":135})
        } else {
            json!({"op":"tempo","token":original["token"],"bpm":135})
        };
        let barrier = std::sync::Barrier::new(2);
        let (ours, theirs) = std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                barrier.wait();
                peer.request(&cmd, false).is_ok()
            });
            barrier.wait();
            let ours = desktop.request(
                &json!({"op":"save_song","path":path,"token":edited["token"],"overwrite":!create}),
                true,
            );
            (ours.is_ok(), other.join().unwrap())
        });
        assert_ne!(ours, theirs);
        let winner = if ours { 120 } else { 135 };
        assert_eq!(
            philoop_agent::snapshot(&path, None)?["score"]["tempo"],
            json!([[0, winner]])
        );
        assert_eq!(
            philoop_agent::snapshot(desktop.path()?, None)?["digest"],
            edited["digest"]
        );
    }
    Ok(())
}

#[test]
fn directly_opening_an_autosave_never_targets_the_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = dir
        .path()
        .join("Backup")
        .join("Groove (autosaved on 12-19-2026 at 9h05)_2");
    std::fs::create_dir_all(&folder)?;
    let backup = folder.join("Groove.phlp");
    let mut desk = philoop_agent::Desk::default();
    desk.request(&json!({"op":"new","path":backup,"bpm":100}), false)?;
    let bytes = std::fs::read(&backup)?;
    let opened = desk.request(
        &json!({"op":"open","path":backup,"work_root":dir.path().join("work")}),
        true,
    )?;
    assert!(opened["song"]["saved_path"].is_null());
    assert_eq!(opened["reverted"], true);
    let edit = desk.request(
        &json!({"op":"tempo","bpm":120,"token":opened["song"]["token"]}),
        false,
    )?;
    let mut save = json!({"op":"save_song","path":backup,"overwrite":true,"token":edit["token"]});
    assert!(desk.request(&save, true).is_err());
    save["path"] = json!(dir.path().join("recovered.phlp"));
    save["overwrite"] = json!(false);
    desk.request(&save, true)?;
    assert_eq!(std::fs::read(&backup)?, bytes);
    Ok(())
}
