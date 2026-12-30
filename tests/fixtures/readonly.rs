use philoop_engine::pact::spec::PluginBundle;

pub fn bundle(mut core: PluginBundle, key: &str) -> PluginBundle {
    let mut wasm = core.decode_wasm().unwrap();
    let old = serde_json::to_vec(&core.manifest).unwrap();
    let offset = wasm.windows(old.len()).position(|w| w == old).unwrap();
    core.manifest
        .params
        .iter_mut()
        .find(|p| p.key == key)
        .unwrap()
        .readonly = true;
    let mut new = serde_json::to_vec(&core.manifest).unwrap();
    new.push(b' ');
    wasm[offset..offset + old.len()].copy_from_slice(&new);
    PluginBundle::from_wasm(core.manifest, &wasm).unwrap()
}
