use super::*;

const PAGE: usize = 20;
const FIELDS: usize = 6;

pub(crate) fn position(token: &str) -> Result<(&str, u64)> {
    let (id, seq) = token.rsplit_once('.').context("Invalid song revision")?;
    let number = seq.parse::<u64>()?;
    ensure!(seq == number.to_string(), "Invalid song revision");
    Ok((id, number))
}

fn brief(text: &str) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(100).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn describe(edit: &Value) -> String {
    let path = edit["path"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let name = brief(
        &path
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" / "),
    );
    match edit.get("value") {
        None => format!("Removed {name}"),
        Some(Value::Object(map)) => {
            let detail = [
                "name", "pattern", "track", "pitch", "velocity", "tick", "row", "color", "mute",
                "solo",
            ]
            .into_iter()
            .filter_map(|k| {
                let v = map.get(k)?;
                (!v.is_object() && !v.is_array() && !v.is_null())
                    .then(|| format!("{k} {}", brief(&v.to_string())))
            })
            .collect::<Vec<_>>()
            .join(", ");
            if detail.is_empty() {
                format!("Changed {name}")
            } else {
                format!("{name} ({})", brief(&detail))
            }
        }
        Some(Value::Array(items)) if name == "tempo" && items.len() == 1 => {
            format!("Tempo {} BPM", brief(&items[0][1].to_string()))
        }
        Some(Value::Array(items)) => format!("Changed {name} ({} entries)", items.len()),
        Some(v) => format!("{name} → {}", brief(&v.to_string())),
    }
}

/// A page ends no later than the snapshot that accompanies it. If more
/// changes arrive while preparing audio, the next window will include them.
pub(crate) fn since(path: &Path, since: &str, through: &str, actor: Option<&str>) -> Result<Value> {
    if since == through {
        return Ok(
            json!({"since":since,"through":through,"next":through,"more":false,"changes":[]}),
        );
    }
    page(path, since, Some(through), actor)
}

fn page(path: &Path, since: &str, through: Option<&str>, actor: Option<&str>) -> Result<Value> {
    let exclude = actor.filter(|name| name.starts_with("agent/"));
    let read = |token: &str| music::project(path, json!({"op":"changes","since":token}));
    let mut log = read(since)?;
    let through = through.unwrap_or(field(&log, "token")?).to_owned();
    let (id, first) = position(since)?;
    let (workspace, end) = position(&through)?;
    ensure!(
        id == workspace && first <= end,
        "Expected an earlier revision of this song"
    );
    let mut next = first;
    let mut changes = vec![];
    'pages: loop {
        let (song, head) = position(field(&log, "token")?)?;
        ensure!(song == id && head >= end, "Song was replaced");
        let start = next;
        for row in log["changes"].as_array().context("Missing song history")? {
            let seq = row["sequence"].as_u64().context("Missing change number")?;
            if seq > end {
                break 'pages;
            }
            let actor = field(row, "actor")?;
            if Some(actor) != exclude {
                if changes.len() == PAGE {
                    break 'pages;
                }
                changes.push(summary(row, actor, format!("{id}.{seq}"))?);
            }
            next = seq;
        }
        if next == end {
            break;
        }
        ensure!(next > start, "Missing song history");
        log = read(&format!("{id}.{next}"))?;
    }
    Ok(
        json!({"since":since,"through":through,"next":format!("{id}.{next}"),"more":next<end,"changes":changes}),
    )
}

fn summary(row: &Value, actor: &str, token: String) -> Result<Value> {
    let edits = row["edits"].as_array().context("Missing change details")?;
    let (cards, edits): (Vec<_>, Vec<_>) = edits
        .iter()
        .partition(|e| e["path"][0] == "playlist" && e["path"][1] == "picker");
    let mut changed: Vec<_> = edits.iter().take(FIELDS).map(|e| describe(e)).collect();
    if edits.is_empty() && !cards.is_empty() {
        changed.push("Reordered the picker".into());
    }
    let mut summary = json!({
        "token":token, "actor":brief(actor),
        "action":row["action"],
        "summary":changed,
        "omitted":edits.len().saturating_sub(FIELDS)
    });
    for key in ["operation_id", "reverses"] {
        if let Some(value) = row.get(key) {
            summary[key] = value.clone();
        }
    }
    if let Some(when) = row["operation_id"]
        .as_str()
        .and_then(|s| Uuid::try_parse(s).ok())
        .and_then(|id| id.get_timestamp())
    {
        let (sec, ns) = when.to_unix();
        if let Some(at) = chrono::DateTime::from_timestamp(sec as i64, ns) {
            summary["submitted_at"] = json!(at.to_rfc3339());
        }
    }
    Ok(summary)
}

impl Desk {
    pub(super) fn activity(&self, cmd: &Value) -> Result<Value> {
        let path = self.path()?;
        let from = field(cmd, "since")?;
        let expected = cmd.get("token").map(|_| field(cmd, "token")).transpose()?;
        if cmd["op"] == "changes" {
            let mut query = json!({"op":"changes","since":from});
            if let Some(token) = expected {
                query["expected"] = json!(token);
            }
            return music::project(path, query);
        }
        let actor = match cmd.get("include_self") {
            None | Some(Value::Bool(false)) => Some(self.agent.0.as_str()),
            Some(Value::Bool(true)) => None,
            _ => bail!("Expected include_self to be true or false"),
        };
        page(path, from, expected, actor)
    }

    pub(super) fn observe(&mut self, reply: &mut Value) {
        let Some(through) = reply["token"].as_str().map(str::to_owned) else {
            return;
        };
        let Some(from) = self.seen.as_deref() else {
            self.seen = Some(through);
            return;
        };
        if from == through {
            return;
        }
        if reply["edit_token"] == through
            && position(from)
                .ok()
                .zip(position(&through).ok())
                .is_some_and(|((a, old), (b, new))| a == b && old.checked_add(1) == Some(new))
        {
            self.seen = Some(through);
            return;
        }
        if let Ok(page) = self
            .path()
            .and_then(|path| since(path, from, &through, Some(&self.agent.0)))
        {
            self.seen = page["next"].as_str().map(str::to_owned);
            if page["changes"].as_array().is_some_and(|v| !v.is_empty()) {
                reply["activity"] = page;
            }
        }
    }
}
