use anyhow::Result;
use pact_host::{
    library::{read_preset, PresetLibrary},
    spec::{PluginBundle, Preset},
};
use serde_json::json;
use std::{collections::BTreeSet, fs};

fn bundle() -> PluginBundle {
    let manifest = serde_json::from_value(json!({
        "id":"org.pact.library","name":"Light","category":"effect",
        "audio_outputs":[{"name":"Out","channels":2}],
        "params":[{"id":1,"key":"gain","name":"Gain","min":0,"max":1,"default":1}]
    }))
    .unwrap();
    let mut bundle = PluginBundle::from_wasm(manifest, &[1, 2, 3]).unwrap();
    bundle.presets.push(Preset {
        id: "soft".into(),
        name: "Soft".into(),
        bank: "Keys".into(),
        params: [("gain".into(), 0.25)].into(),
        ..Preset::default()
    });
    bundle
}

#[test]
fn library_merges_factory_new_and_legacy_locations_without_running_the_core() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bundle = bundle();
    let legacy = dir.path().join("Plugins");
    let old = PresetLibrary::new(legacy.join("Presets"));
    let mut preset = bundle.presets[0].clone();
    let nested = old.save(&bundle, preset.clone(), None, false, |_| Ok(()))?;
    preset.name = "Loose".into();
    let loose = old.save(
        &bundle,
        preset.clone(),
        Some(&legacy.join("my sound")),
        false,
        |_| Ok(()),
    )?;
    assert!(legacy.join("my sound.pactpreset").is_file());
    let shared = PresetLibrary::new(dir.path().join("shared")).with_fallback(&legacy);
    assert_eq!(shared.catalog(&bundle)?.len(), 4);
    assert!(!shared.root().exists());
    let saved = shared.save(&bundle, preset, None, false, |_| Ok(()))?;
    let dest = shared
        .root()
        .join(&bundle.wasm_sha256)
        .join("loose.pactpreset");
    assert_eq!(saved.path.as_ref(), Some(&dest));
    fs::copy(&dest, legacy.join("duplicate.pactpreset"))?;
    fs::write(shared.root().join("broken.pactpreset"), b"{")?;
    let entries = shared.catalog(&bundle)?;
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0].id, "default");
    assert!(shared.resolve(&bundle, "default")?.1.is_none());
    assert!(entries[1].matches("soft FACTORY Keys"));
    assert_eq!(
        shared.resolve(&bundle, "factory:soft")?.1.as_ref(),
        Some(&bundle.presets[0])
    );
    for entry in [nested, loose, saved] {
        let (resolved, sound) = shared.resolve(&bundle, &entry.id)?;
        assert_eq!(resolved.path, entry.path);
        let path = entry.path.unwrap();
        assert_eq!(sound, shared.load_file(&bundle, &path)?.1);
    }
    Ok(())
}

#[test]
fn simultaneous_saves_never_replace_another_sound() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let library = PresetLibrary::new(dir.path());
    let bundle = bundle();
    let start = std::sync::Barrier::new(4);
    let paths = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    library.save(&bundle, bundle.presets[0].clone(), None, false, |_| Ok(()))
                })
            })
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap().map(|entry| entry.path.unwrap()))
            .collect::<Result<BTreeSet<_>>>()
    })?;
    assert_eq!(paths.len(), 4);
    assert_eq!(library.catalog(&bundle)?.len(), 6);
    let target = paths.first().unwrap();
    let before = read_preset(target, &bundle)?;
    let mut preset = before.clone();
    preset.name = "Changed".into();
    assert!(library
        .save(&bundle, preset.clone(), Some(target), false, |_| Ok(()))
        .is_err());
    assert_eq!(read_preset(target, &bundle)?, before);
    let mut other = bundle.clone();
    other.manifest.id = "other".into();
    assert!(library
        .save(&other, preset.clone(), Some(target), true, |_| Ok(()))
        .is_err());
    assert_eq!(read_preset(target, &bundle)?, before);
    library.save(&bundle, preset, Some(target), true, |_| Ok(()))?;
    let after = read_preset(target, &bundle)?;
    assert_eq!(after.id, before.id);
    assert_eq!(after.name, "Changed");
    Ok(())
}

#[test]
fn paths_are_checked_before_creating_the_library() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let library = PresetLibrary::new(dir.path().join("missing"));
    let mut bundle = bundle();
    let mut preset = bundle.presets[0].clone();
    preset.name = "../../Velvet Glow".into();
    let expected = library
        .root()
        .join(&bundle.wasm_sha256)
        .join("velvet-glow.pactpreset");
    let error = library
        .save(&bundle, preset.clone(), None, false, |path| {
            assert_eq!(path, expected);
            anyhow::bail!("read-only")
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "read-only");
    bundle.wasm_sha256 = "../outside".into();
    assert!(library.catalog(&bundle).is_err());
    assert!(library
        .save(&bundle, preset, None, true, |_| Ok(()))
        .is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}
