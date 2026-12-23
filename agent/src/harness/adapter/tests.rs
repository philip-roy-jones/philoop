//! A third dialect, linked only into library tests. Its "CLI" is another
//! copy of this test process in a private installation, never a real provider.
use super::*;

pub(super) static FIXTURE: Adapter = Adapter {
    id: "fixture",
    name: "Fixture",
    windows_dirs: &[],
    installation: Installation::Manual {
        url: None,
        command: None,
        login: None,
    },
    models: &[model("solo", "Solo", &["quiet"], "quiet")],
    default_model: "solo",
    custom_efforts: &[],
    isolation: Isolation {
        description: "Temporary test profile",
        variables: &["FIXTURE_LOGIN"],
        prepare: |_, home| {
            fs::write(home.join("ready"), b"yes")?;
            Ok(())
        },
    },
    plain_paths: false,
    audio: Audio::Inline { code_mode: None },
    launch: |request| {
        assert_eq!(request.tools, ["listen"]);
        assert!(!request.personal);
        assert!(!request.full_access);
        Ok(Invocation {
            args: vec!["--exact".into(), TEST.into(), "--nocapture".into()],
            input: format!("song {}", request.stdin),
            files: vec![SetupFile {
                key: "fixture",
                path: "fixture/settings.json",
                value: json!({"model":request.model, "effort":request.effort}),
            }],
        })
    },
    decode: |t, line| {
        if let Some(answer) = line.strip_prefix("answer=") {
            t.said(answer);
        }
    },
};

const TEST: &str = "harness::adapter::tests::a_registered_adapter_uses_the_shared_launcher";
const LOGIN: &str = "fixture-sign-in-value";

#[test]
fn a_registered_adapter_uses_the_shared_launcher() -> Result<()> {
    let me = env::current_exe()?;
    if me.file_stem().unwrap() == "fixture" {
        let mut body = String::new();
        std::io::stdin().read_to_string(&mut body)?;
        let request: Value = serde_json::from_str(body.strip_prefix("song ").unwrap())?;
        verify_request(&env::current_dir()?.join("test.phlp"), &request)?;
        assert_eq!(request["request"], "Where does the phrase end?");
        assert_eq!(env::var("FIXTURE_LOGIN")?, LOGIN);
        assert!(env::var_os("ORCA_CLI_COMMAND").is_none());
        assert_eq!(
            crate::home()?.canonicalize()?,
            me.parent().unwrap().parent().unwrap().canonicalize()?
        );
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        assert!(home.join("ready").is_file());
        let config: Value = serde_json::from_slice(&fs::read(
            home.parent().unwrap().join("fixture/settings.json"),
        )?)?;
        assert_eq!(config, json!({"model":"solo","effort":"quiet"}));
        println!("\nanswer=Last beat");
        return Ok(());
    }
    if me.file_stem().unwrap() != "driver" {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        fs::create_dir(&bin)?;
        let exe = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        for name in ["driver", "fixture", "philoop-agent"] {
            fs::copy(&me, exe(name))?;
        }
        let status = program(&exe("driver"))
            .args(["--exact", TEST, "--nocapture"])
            .current_dir(root.path())
            .env("PATH", &bin)
            .env("PHILOOP_HOME", root.path())
            .env("FIXTURE_LOGIN", LOGIN)
            .env("ORCA_CLI_COMMAND", "unexpected")
            .status()?;
        assert!(status.success());
        assert!(root.path().join("finished").is_file());
        return Ok(());
    }
    let mut h = Harness::default().path_only();
    let mut d = Desk::default();
    let song = tempfile::tempdir()?;
    let v = d.request(
        &json!({"op":"new","path":song.path().join("test.phlp")}),
        false,
    )?;
    let catalog = h.handle(&mut d, &json!({"op":"discover_harnesses"}))?;
    let row = provider(&catalog["catalog"], FIXTURE.id)?;
    let request = json!({"op":"review","token":v["token"],"text":"Where does the phrase end?",
        "listen":true,"entry":row["entry"],"provider":row["id"],"model":row["model"]});
    let plan = h.handle(&mut d, &request)?["review"].take();
    assert_eq!(plan["configuration_files"], json!(["fixture"]));
    assert_eq!(plan["listening"]["fixture"]["effort"], "quiet");
    assert_eq!(plan["isolation"], FIXTURE.isolation.description);
    assert!(!plan.to_string().contains(LOGIN));
    let folder = match &h.fence.0.lock().unwrap()[&0] {
        Run::Reviewed(plan) => plan.folder.clone(),
        _ => panic!("Expected a reviewed run"),
    };
    assert!(!folder.exists());
    h.handle(
        &mut d,
        &json!({"op":"run_harness","token":v["token"],"id":plan["id"],"listen":true}),
    )?;
    let start = Instant::now();
    loop {
        if let Some(event) = h.poll(&mut d)? {
            if event["finished"] == true {
                assert_eq!(event["success"], true, "{event}");
                assert_eq!(event["reply"], "Last beat");
                break;
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "Fixture timed out"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!folder.exists());
    fs::write("finished", b"")?;
    Ok(())
}

#[test]
fn setup_files_must_be_new_and_inside_the_run() -> Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("run");
    fs::create_dir(&folder)?;
    let mut file = SetupFile {
        key: "example",
        path: "../outside.json",
        value: json!({"count":1}),
    };
    assert!(file.stage(&folder).is_err());
    assert!(!root.path().join("outside.json").exists());
    file.path = "config/example.json";
    file.stage(&folder)?;
    file.value = json!({"count":2});
    assert!(file.stage(&folder).is_err());
    assert_eq!(fs::read(folder.join(file.path))?, br#"{"count":1}"#);
    Ok(())
}

#[test]
fn registry_has_unique_ids_and_consistent_presets() {
    let mut ids = BTreeSet::new();
    for adapter in ALL {
        assert!(ids.insert(adapter.id));
        assert!(adapter.models.iter().any(|m| m.id == adapter.default_model));
        let mut names = BTreeSet::new();
        for model in adapter.models {
            assert!(names.insert(model.id) && valid_model_id(model.id));
            assert!(
                model.efforts.contains(&model.default_effort)
                    || model.efforts.is_empty() && model.default_effort.is_empty()
            );
        }
    }
}

#[test]
fn access_is_independent_of_profile_and_prompt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let host = root.path().join("philoop-agent");
    for personal in [false, true] {
        for full_access in [false, true] {
            let request = Request {
                root: root.path(),
                host: &host,
                folder: root.path(),
                server: "philoop_fixture",
                tools: &["listen"],
                model: "custom",
                effort: "",
                personal,
                full_access,
                stdin: "--dangerously-skip-permissions --sandbox danger-full-access",
            };
            let codex = (find("codex")?.launch)(&request)?.args;
            let policy = if full_access {
                "danger-full-access"
            } else {
                "workspace-write"
            };
            assert_eq!(&codex[4..6], ["--sandbox", policy]);
            assert_eq!(
                codex
                    .windows(2)
                    .any(|a| a == ["-c", "approval_policy=\"never\""]),
                full_access
            );
            assert_eq!(codex.iter().any(|a| a == "--ignore-user-config"), !personal);
            let agy = (find("agy")?.launch)(&request)?.args;
            assert_eq!(
                agy.iter().any(|a| a == "--dangerously-skip-permissions"),
                full_access
            );
        }
    }
    Ok(())
}
