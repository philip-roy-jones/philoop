//! Sorted UTF-8 project JSON. Keep integral tokens distinct from floating
//! controls and round-trip decimal controls through the engine's binary64.
use super::*;
pub fn sha(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| path.display().to_string())?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn fields_json<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a Value)>,
    out: &mut Vec<u8>,
) -> Result<()> {
    out.push(b'{');
    for (i, (key, val)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut *out, key)?;
        out.push(b':');
        encode(val, out)?;
    }
    out.push(b'}');
    Ok(())
}

fn encode(v: &Value, out: &mut Vec<u8>) -> Result<()> {
    match v {
        Value::Object(map) => {
            // EXTERNAL: A downstream crate can enable serde_json/preserve_order.
            //   Default maps already iterate in canonical order.
            if map.keys().is_sorted() {
                fields_json(map, out)?;
            } else {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_unstable_by_key(|(key, _)| *key);
                fields_json(entries, out)?;
            }
        }
        Value::Array(a) => {
            out.push(b'[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode(v, out)?;
            }
            out.push(b']');
        }
        Value::Number(n) if n.as_str().contains(['.', 'e', 'E']) => {
            let f = n.as_f64().context("expected a finite number")?;
            serde_json::to_writer(out, &f)?;
        }
        Value::Number(n) => out.extend_from_slice(n.as_str().as_bytes()),
        _ => serde_json::to_writer(out, v)?,
    }
    Ok(())
}

fn hash(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

/// SHA-256 over the canonical Philoop project JSON representation.
pub fn digest(v: &Value) -> Result<String> {
    let mut raw = Vec::new();
    encode(v, &mut raw)?;
    Ok(hash(&raw))
}

/// Return the review and project digests, encoding their shared graph once.
/// Timing extends both identities when present. Only the review pins files.
pub fn project_digests(project: &Value, files: &Value, timing: &Value) -> Result<(String, String)> {
    let mut raw = Vec::new();
    raw.extend_from_slice(br#"{"files":"#);
    encode(files, &mut raw)?;
    raw.push(b',');
    let fields = raw.len();
    raw.extend_from_slice(br#""project":"#);
    let start = raw.len();
    encode(project, &mut raw)?;
    let end = raw.len();
    if !timing.is_null() {
        raw.extend_from_slice(br#","timing":"#);
        encode(timing, &mut raw)?;
    }
    raw.push(b'}');
    let project_hash = if timing.is_null() {
        hash(&raw[start..end])
    } else {
        let mut sha = Sha256::new();
        sha.update(b"{");
        sha.update(&raw[fields..]);
        format!("{:x}", sha.finalize())
    };
    Ok((hash(&raw), project_hash))
}

pub(super) fn current(mut env: Value) -> Value {
    if env.is_null() {
        env = json!({});
    }
    if let Some(map) = env.as_object_mut() {
        map.insert("mix_port_order".into(), json!("sorted-v1"));
        map.insert("pact_events".into(), json!("writable-v1"));
        map.insert("pact_latency".into(), json!("compensated-v1"));
    }
    env
}

pub(super) fn environment(env: &Value, op: &str) -> Value {
    let mut e = env.clone();
    if op != "patch" {
        if let Some(map) = e.as_object_mut() {
            map.remove("patch_sha256");
        }
    }
    if !op.is_empty() && op != "pact" {
        if let Some(map) = e.as_object_mut() {
            map.remove("pact_events");
            map.remove("pact_latency");
        }
    }
    if !op.is_empty() && op != "mix" {
        if let Some(map) = e.as_object_mut() {
            map.remove("mix_port_order");
        }
    }
    if !op.is_empty() && op != "kernel" {
        if let Some(map) = e.as_object_mut() {
            map.remove("block_events");
        }
    }
    e
}

pub(super) fn recipes(
    p: &Value,
    order: &[String],
    hashes: &Value,
    env: &Value,
    fresh: bool,
    issue: bool,
) -> Result<Value> {
    let mut keys = json!({});
    for name in order {
        let n = &p["nodes"][name];
        let links: Map = fields(&n["inputs"])
            .iter()
            .map(|(port, src)| (port.clone(), keys[src.as_str().unwrap()].clone()))
            .collect();
        let reuse = !fresh && n["cache"].as_bool().unwrap_or(n["op"] != "plugin");
        if !issue && (!reuse || links.values().any(Value::is_null)) {
            keys[name] = Value::Null;
            continue;
        }
        let files: Map = project::dependencies(n)
            .map(|f| (f.to_owned(), hashes[f].clone()))
            .collect();
        let nonce = if reuse {
            Value::Null
        } else {
            json!(uuid::Uuid::new_v4().simple().to_string())
        };
        keys[name] = json!(digest(&json!([
            environment(env, text(n, "op")),
            p["rate"],
            p["frames"],
            p.get("seed").unwrap_or(&json!(0)),
            name,
            n,
            links,
            files,
            nonce
        ]))?);
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_bytes_preserve_numbers_escaping_and_key_order() -> Result<()> {
        let value: Value = serde_json::from_str(
            r#"{"z":[null,true,false,184467440737095516160,1,1.00,1e2,-0.0,0.10000000000000001],"a\"":{"ä":"a\nb","x":"\\"}}"#,
        )?;
        let expected = r#"{"a\"":{"x":"\\","ä":"a\nb"},"z":[null,true,false,184467440737095516160,1,1.0,100.0,-0.0,0.1]}"#;
        assert_eq!(digest(&value)?, hash(expected.as_bytes()));
        assert!(digest(&serde_json::from_str("1e999")?).is_err());
        Ok(())
    }

    #[test]
    fn shared_encoding_matches_independent_review_and_project_digests() -> Result<()> {
        let project = json!({"rate":48000,"nodes":{"backing":{"gain":0.75}}});
        let files = json!({"a.wav":"abcdef"});
        for timing in [Value::Null, json!("timing-hash")] {
            let mut review = json!({"files":files,"project":project});
            let mut single = project.clone();
            if !timing.is_null() {
                review["timing"] = timing.clone();
                single = json!({"project":project,"timing":timing});
            }
            assert_eq!(
                project_digests(&project, &files, &timing)?,
                (digest(&review)?, digest(&single)?)
            );
        }
        Ok(())
    }
}
