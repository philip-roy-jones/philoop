use super::*;

fn song() -> Value {
    json!({
        "tracks":{
            "keys":{"kind":"instrument","pan":0.35,"sends":{"room":0.4},"effects":["filter"]},
            "room":{"kind":"bus","name":"Hall"}
        },
        "effects":{
            "filter":{"op":"patch","graph":{"nodes":{
                "mode/a":{"op":"control","value":2,"range":{"min":1,"max":5,"step":true}},
                "free":{"op":"control","value":0.5},
                "fixed":{"op":"control","value":0.5,"events":[[0,1]]}
            }}},
            "echo":{"op":"patch","graph":{"nodes":{"feedback":{"op":"control","value":0.5}}}}
        },
        "playlist":{
            "samplers":{"keys":{"frames":48000}},
            "bypassed":{"echo":["keys",1]},
            "automation":{"keys":{"effect/filter/free":{"bypass":true,"points":[[0,15]]}}}
        }
    })
}

#[test]
fn every_declared_control_can_record_reopen_and_validate_its_own_lane() -> Result<()> {
    let score = song();
    for track in ["keys", "room", "backing"] {
        let controls = parameters(&score, track, |_| unreachable!())?;
        let mut seen = BTreeSet::new();
        for p in &controls {
            let key = p.spec.key.as_str();
            assert!(seen.insert(key), "duplicate {key}");
            assert_eq!(resolve(&score, track, key)?.as_ref(), Some(p), "{key}");
            assert!(p.validate_value(p.base), "{key}");
            let mut lane = p.record(None, &[(5, p.spec.min), (50, p.spec.max)]);
            assert_eq!(lane.value(4), Some(p.base), "{key}");
            assert_eq!(lane.mode, p.mode(), "{key}");
            lane.validate(&score, track, key)?;
            if p.mode() == Mode::Step {
                lane.mode = Mode::Linear;
                assert!(lane.validate(&score, track, key).is_err(), "{key}");
                lane.mode = Mode::Step;
                lane.set(6, p.spec.min + 0.5);
                assert!(lane.validate(&score, track, key).is_err(), "{key}");
            }
            lane.set(6, p.spec.max + 1.);
            assert!(lane.validate(&score, track, key).is_err(), "{key}");
        }
        for field in Strip::ALL {
            assert!(seen.contains(field.key()));
        }
        for i in 0..3 {
            for &field in EqField::ALL {
                assert!(seen.contains(Mixer::Eq(i, field).key().as_str()));
            }
        }
        assert_eq!(seen.contains("tempo"), track == "backing");
        assert_eq!(seen.contains("output:backing"), track != "backing");
        assert_eq!(seen.contains("swing_mix"), track == "keys");
        for field in sampler::Field::ALL {
            assert_eq!(seen.contains(field.key()), track == "keys");
        }
        for key in [
            "output:room",
            "slot/echo/mix",
            "slot/filter/bypass",
            "effect/filter/mode/a",
            "effect/echo/feedback",
        ] {
            assert_eq!(seen.contains(key), track == "keys", "{key}");
        }
        assert!(!seen.contains("effect/filter/fixed"));
    }
    Ok(())
}

#[test]
fn dynamic_bindings_keep_their_owner_manual_value_and_full_key() -> Result<()> {
    let score = song();
    let get = |key| resolve(&score, "keys", key).unwrap().unwrap();
    let free = resolve(&score, "keys", "effect/filter/free")?.unwrap();
    assert_eq!(free.base, 0.5);
    assert_eq!(free.spec.max, 15.);
    assert_eq!(get("effect/filter/mode/a").mode(), Mode::Step);
    assert_eq!(get("slot/echo/bypass").base, 1.);
    assert!(get("output:room").compatible(&get("gain")));
    assert!(!get("pan").compatible(&get("stereo_sep")));
    assert_eq!(get("pan").spec.default, 0.);
    assert_eq!(get("pan").base, 0.35);
    for key in [
        "output:room",
        "sampler/reverse",
        "effect/filter/mode/a",
        "slot/echo/mix",
        "swing_mix",
    ] {
        assert!(resolve(&score, "room", key).is_err());
    }
    assert_eq!(
        preview_path(&score, "keys", "effect/filter/mode/a"),
        Some(json!([
            "effects", "filter", "graph", "nodes", "mode/a", "value"
        ]))
    );
    assert!(preview_path(&score, "keys", "sampler/reverse").is_none());
    assert!(parameters(&score, "missing", |_| unreachable!()).is_err());
    Ok(())
}
