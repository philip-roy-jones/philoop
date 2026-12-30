use super::*;
use philoop_engine::pact::spec::{PluginBundle, TelemetryKind, TelemetrySpec, ToolSpec};

impl Connection {
    pub(in crate::editor) fn test_channel(pin: &str) -> (Self, impl Fn(&str), impl Fn() -> Value) {
        let (updates, recv) = mpsc::sync_channel(2);
        let (send, messages) = mpsc::sync_channel(64);
        let connection = Self {
            bridge: Bridge::default(),
            last: Params::default(),
            pin: pin.to_owned(),
            presentation: None,
            updates,
            messages,
        };
        (
            connection,
            move |raw| {
                send.try_send(serde_json::from_str(raw).unwrap()).unwrap();
            },
            move || serde_json::to_value(recv.try_recv().unwrap()).unwrap(),
        )
    }
}

fn manifest() -> Manifest {
    serde_json::from_slice::<PluginBundle>(include_bytes!(
        "../../../../tests/fixtures/pact/gain.pact"
    ))
    .unwrap()
    .manifest
}

#[test]
fn drag_previews_coalesce_before_one_release() {
    let manifest = manifest();
    let mut bridge = Bridge::default();
    for raw in [
        r#"{"type":"begin","key":"gain"}"#,
        r#"{"type":"set","key":"gain","value":0.35}"#,
        r#"{"type":"set","key":"gain","value":0.75}"#,
    ] {
        bridge.receive(&manifest, serde_json::from_str(raw).unwrap());
    }
    assert!(bridge.changes.is_empty());
    assert_eq!(bridge.preview["gain"], 0.75);
    bridge.receive(&manifest, Message::End { key: "gain".into() });
    bridge.receive(&manifest, Message::Cancel);
    assert!(!bridge.cancel);
    assert!(bridge.held.is_empty() && bridge.preview.is_empty());
    assert_eq!(bridge.changes, Params::from([("gain".into(), 0.75)]));
}

#[test]
fn blur_cancels_the_current_drag_and_ignores_its_late_updates() {
    let manifest = manifest();
    let mut bridge = Bridge::default();
    let change = || Message::Set {
        key: "gain".into(),
        value: Value::from(0.4),
    };
    bridge.receive(&manifest, Message::Begin { key: "gain".into() });
    bridge.receive(&manifest, change());
    bridge.receive(&manifest, Message::Cancel);
    assert!(bridge.cancel);
    bridge.discard();
    bridge.receive(&manifest, change());
    bridge.receive(&manifest, Message::End { key: "gain".into() });
    assert!(bridge.held.is_empty() && bridge.preview.is_empty() && bridge.changes.is_empty());
    bridge.receive(&manifest, change());
    assert_eq!(bridge.changes["gain"], 0.4);
}

#[test]
fn editor_cannot_choose_a_target_or_send_host_commands() {
    let mut manifest = manifest();
    let mut bridge = Bridge::default();
    for raw in [
        r#"{"type":"set","key":"gain","value":0.5,"effect":"other"}"#,
        r#"{"type":"set","key":"gain","value":0.5,"track":"other"}"#,
        r#"{"type":"automate","key":"gain","track":"other"}"#,
        r#"{"type":"tool","name":"save","args":{},"op":"save_song"}"#,
        r#"{"type":"command","op":"new"}"#,
    ] {
        assert!(serde_json::from_str::<Message>(raw).is_err());
    }
    for (key, value) in [("gain", 3.), ("gain", f64::NAN), ("unknown", 0.5)] {
        bridge.receive(
            &manifest,
            Message::Set {
                key: key.into(),
                value: Value::from(value),
            },
        );
    }
    manifest.params[0].readonly = true;
    bridge.receive(&manifest, Message::Automate { key: "gain".into() });
    assert!(bridge.automation.is_none());
    bridge.receive(
        &manifest,
        Message::Set {
            key: "gain".into(),
            value: Value::from(0.4),
        },
    );
    assert!(bridge.changes.is_empty());
}

#[test]
fn only_declared_tools_and_telemetry_cross_the_bridge() {
    let mut manifest = manifest();
    manifest.tools = vec![ToolSpec {
        name: "reset".into(),
        description: String::new(),
        input_schema: Value::Null,
    }];
    manifest.telemetry = vec![TelemetrySpec {
        id: 0,
        key: "peak".into(),
        name: "Peak".into(),
        kind: TelemetryKind::Meter,
        len: 2,
    }];
    let mut bridge = Bridge::default();
    for key in ["peak", "unknown", "reset"] {
        bridge.receive(
            &manifest,
            Message::Subscribe {
                key: key.into(),
                enabled: true,
            },
        );
        bridge.receive(
            &manifest,
            Message::Tool {
                name: key.into(),
                args: serde_json::json!({}),
            },
        );
    }
    assert_eq!(bridge.tools, vec![("reset".into(), serde_json::json!({}))]);
    assert_eq!(bridge.subscriptions, BTreeSet::from(["peak".into()]));
    bridge.receive(
        &manifest,
        Message::Subscribe {
            key: "peak".into(),
            enabled: false,
        },
    );
    assert!(bridge.subscriptions.is_empty());
}
