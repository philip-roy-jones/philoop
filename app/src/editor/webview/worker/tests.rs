use super::*;

#[cfg(windows)]
#[test]
fn webview2_checks_registration_and_switches_plugin_owned_views() -> Result<()> {
    use philoop_engine::pact::spec::WebEditor;
    use std::{
        collections::BTreeMap,
        time::{Duration, Instant},
    };
    use tao::platform::{run_return::EventLoopExtRunReturn, windows::EventLoopBuilderExtWindows};

    if wry::webview_version().is_err() {
        return Ok(());
    }
    let editor = WebEditor::from_files(BTreeMap::from([
        (
            "index.html".into(),
            br#"<script src="main.js"></script>"#.to_vec(),
        ),
        (
            "main.js".into(),
            br#"
            pact.onParameterChange("gain", value => {
                pact.beginEdit("gain");
                pact.setParameter("gain", value / 2);
                pact.endEdit("gain");
            });
            pact.setParameter("gain", pact.getParameter("gain") / 2);
        "#
            .to_vec(),
        ),
        (
            "agent-view.js".into(),
            br#"
            let focused = false;
            pact.onAgentView(view => {
                if (view) {
                    if (view.title !== "Gain" || view.controls[0].param !== "gain") throw Error();
                    focused = true;
                    pact.closeAgentView();
                } else if (focused) {
                    pact.setParameter("gain", pact.getParameter("gain") / 2);
                }
            });
            "#
            .to_vec(),
        ),
    ]))
    .map_err(anyhow::Error::msg)?;
    let launch = Launch {
        title: "test".into(),
        editor,
        params: BTreeMap::from([("gain".to_owned(), 0.5)]),
        view: None,
    };
    let mut events = EventLoopBuilder::<String>::with_user_event()
        .with_any_thread(true)
        .build();
    let window = WindowBuilder::new().with_visible(false).build(&events)?;
    let mut run = |launch: Launch,
                   count: usize,
                   respond: fn(&str) -> Option<&'static str>|
     -> Result<Vec<String>> {
        let proxy = events.create_proxy();
        let view = builder(launch, move |msg| {
            let _ = proxy.send_event(msg.to_owned());
        })?
        .build(&window)?;
        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        events.run_return(|event, _, flow| {
            *flow = ControlFlow::WaitUntil(deadline);
            if let Event::UserEvent(raw) = event {
                if let Some(script) = respond(&raw) {
                    view.evaluate_script(script).unwrap();
                }
                received.push(raw);
            }
            if received.len() >= count || Instant::now() >= deadline {
                *flow = ControlFlow::Exit;
            }
        });
        Ok(received)
    };
    let received = run(launch, 7, |message| match message {
        r#"{"type":"ready"}"# => Some(
            r#"window.__pactUpdate({params:{gain:0.75},telemetry:{},presentation:{view:{title:"Gain",controls:[{param:"gain"}]}}})"#,
        ),
        r#"{"type":"closeview"}"# => {
            Some(r#"window.__pactUpdate({params:{},telemetry:{},presentation:{view:null}})"#)
        }
        _ => None,
    })?;
    assert_eq!(
        received,
        [
            r#"{"type":"set","key":"gain","value":0.25}"#,
            r#"{"type":"ready"}"#,
            r#"{"type":"begin","key":"gain"}"#,
            r#"{"type":"set","key":"gain","value":0.375}"#,
            r#"{"type":"end","key":"gain"}"#,
            r#"{"type":"closeview"}"#,
            r#"{"type":"set","key":"gain","value":0.1875}"#,
        ]
    );

    let gain: philoop_engine::pact::spec::PluginBundle = serde_json::from_slice(include_bytes!(
        "../../../../../tests/fixtures/pact/gain.pact"
    ))?;
    let launch = Launch {
        title: "Gain".into(),
        editor: gain.editor.unwrap(),
        params: BTreeMap::from([("gain".to_owned(), 0.625)]),
        view: Some(serde_json::from_value(serde_json::json!({
            "title":"Shape <bass>", "controls":[{"param":"gain","label":"Weight","group":"Mix"}]
        }))?),
    };
    let messages = run(launch, 3, |message| match message {
        r#"{"type":"ready"}"# => Some(
            r#"
            window.original = document.querySelector('#gain');
            window.color = getComputedStyle(original).backgroundImage;
            const banner = document.querySelector('#agent');
            if (!banner.hidden && banner.querySelector('h1').textContent === "Shape <bass>" &&
                document.querySelector('label').textContent === 'Weight' &&
                document.querySelector('header span').textContent === 'Mix') {
                banner.querySelector('button').click();
            } else { ipc.postMessage('wrong selection'); }
        "#,
        ),
        r#"{"type":"closeview"}"# => Some(
            r#"
            window.__pactUpdate({params:{},telemetry:{},presentation:{view:null}});
            const same = original === document.querySelector('#gain') &&
                original.valueAsNumber === 0.625 &&
                getComputedStyle(original).backgroundImage === window.color &&
                document.querySelector('label').textContent === 'GAIN' &&
                document.querySelector('#agent').hidden;
            ipc.postMessage(same ? 'restored' : 'wrong control');
        "#,
        ),
        _ => None,
    })?;
    assert_eq!(
        messages,
        [r#"{"type":"ready"}"#, r#"{"type":"closeview"}"#, "restored"]
    );
    let editor = WebEditor::from_files(BTreeMap::from([
        (
            "index.html".into(),
            b"<title>Missing callback</title>".to_vec(),
        ),
        ("agent-view.js".into(), b"void 0;".to_vec()),
    ]))
    .map_err(anyhow::Error::msg)?;
    let invalid = Launch {
        title: "invalid".into(),
        params: BTreeMap::new(),
        editor,
        view: None,
    };
    assert_eq!(run(invalid, 1, |_| None)?, [r#"{"type":"invalid"}"#]);
    Ok(())
}

#[test]
fn only_the_packaged_document_can_send_messages() {
    assert!(trusted(ENTRY));
    for url in [
        "pact://localhost/",
        "pact://localhost/other.html",
        "pact://localhost.evil/index.html",
        "https://example.com/index.html",
        "file:///index.html",
    ] {
        assert!(!trusted(url));
    }
}

#[test]
fn resource_lookup_is_limited_to_verified_assets() {
    let files = EditorFiles::from([("main.js".into(), ("text/javascript".into(), vec![1, 2]))]);
    let load = |url: &str| {
        resource(
            &files,
            &Request::builder().uri(url).body(Vec::new()).unwrap(),
        )
    };
    let response = load("pact://localhost/main.js");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(response.headers()["content-security-policy"], POLICY);
    for url in [
        "pact://remote/main.js",
        "pact://localhost/../main.js",
        "file://localhost/main.js",
        "pact://localhost/%2e%2e/main.js",
    ] {
        assert_eq!(load(url).status(), 404);
    }
}
