//! Decode older saved view trees into the same controls as plugin faceplates.
use super::{knob, Node, ThemeSpec};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Map, Value};

pub(super) fn upgrade(fields: &mut Map<String, Value>, theme: Option<&ThemeSpec>) -> Result<()> {
    ensure!(
        !fields.contains_key("body"),
        "view cannot have both root and body"
    );
    let root = fields.remove("root").context("missing view root")?;
    let defaults;
    let theme = match theme {
        Some(theme) => theme,
        None => {
            defaults = ThemeSpec::default();
            &defaults
        }
    };
    fields.insert("body".into(), node(root, 0, theme)?);
    for (old, new) in [("preferred_width", "width"), ("preferred_height", "height")] {
        if let Some(value) = fields.remove(old) {
            fields.insert(new.into(), value);
        }
    }
    Ok(())
}

fn node(mut value: Value, depth: usize, theme: &ThemeSpec) -> Result<Value> {
    ensure!(depth <= 32, "view layout nesting exceeds 32 levels");
    let size = match value["size"].as_str() {
        Some("sm") => 0.75,
        Some("lg") => 1.25,
        Some("md") | None => 1.0,
        _ => bail!("unknown control size"),
    };
    let kind = value["kind"].as_str().unwrap_or_default().to_owned();
    let skin = value["skin"].as_str().map(str::to_owned);
    let color = match value["emphasis"].as_str() {
        Some("warn") => Some(&theme.palette.warn),
        Some("muted") => Some(&theme.palette.muted),
        Some("accent") if value["node"] == "label" => Some(&theme.palette.accent),
        Some("accent") => Some(&theme.palette.accent_secondary),
        _ => None,
    };
    match value["node"].as_str() {
        Some("layout") => {
            let children = match value.get_mut("children") {
                None => Vec::new(),
                Some(Value::Array(items)) => std::mem::take(items)
                    .into_iter()
                    .map(|c| node(c, depth + 1, theme))
                    .collect::<Result<Vec<_>>>()?,
                _ => bail!("expected layout children"),
            };
            let layout = match kind.as_str() {
                "row" | "grid" | "column" | "tabs" => kind.as_str(),
                "split" => "row",
                "group" => {
                    let content = if children.len() > 1 {
                        vec![json!({"type":"row","children":children})]
                    } else {
                        children
                    };
                    return Ok(json!({"type":"section","title":value["title"],"children":content}));
                }
                _ => bail!("unknown layout {kind:?}"),
            };
            let body = json!({"type":layout, "columns":value["columns"], "children":children});
            if value["title"].is_string() {
                Ok(json!({"type":"section","title":value["title"],"children":[body]}))
            } else {
                Ok(body)
            }
        }
        Some("control") => {
            let label = &value["label"];
            let param = &value["param"];
            match kind.as_str() {
                "button" => Ok(
                    json!({"type":"button","skin":skin,"color":color,"tool":value["tool"],"args":value["tool_args"],"label":label}),
                ),
                "knob" | "fader" | "toggle" | "select" => Ok(json!({
                    "type":kind,"param":param,"label":label,"skin":skin,"color":color,
                    "radius":24.0*size,"height":92.0*size
                })),
                "xy_pad" => {
                    let (x, y) = if param.is_null() {
                        (&value["params"][0], &value["params"][1])
                    } else {
                        (param, &value["params"][0])
                    };
                    Ok(
                        json!({"type":"xy_pad","skin":skin,"color":color,"x_param":x,"y_param":y,"label":label,"size":120.0*size}),
                    )
                }
                "envelope" | "eq_curve" => {
                    let mut params: Vec<String> = match value.get("params") {
                        Some(keys) => serde_json::from_value(keys.clone())?,
                        None => vec![],
                    };
                    let display = if kind == "eq_curve" {
                        if let Some(key) = param.as_str() {
                            params.insert(0, key.into());
                        }
                        "filter"
                    } else {
                        "adsr"
                    };
                    let knobs: Vec<Node> = params
                        .iter()
                        .map(|key| knob(key.clone(), 18.0, skin.clone()))
                        .collect();
                    Ok(json!({"type":"column","children":[
                        {"type":"display","kind":display,"color":color,"params":params,"title":label,"height":56},
                        {"type":"row","children":knobs}
                    ]}))
                }
                _ => bail!("unknown control {kind:?}"),
            }
        }
        Some("visualizer") => {
            ensure!(value["telemetry"].is_string(), "missing telemetry key");
            Ok(
                json!({"type":"display","kind":kind,"telemetry":value["telemetry"],
                "title":value["label"],"height":value["height"]}),
            )
        }
        Some("label") => Ok(
            json!({"type":"text","color":color,"text":value["text"],"bold":value["emphasis"]=="accent"}),
        ),
        Some("spacer") => Ok(json!({"type":"spacer","size":8.0*size})),
        _ => bail!("unknown view node"),
    }
}
