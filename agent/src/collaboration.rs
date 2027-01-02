use super::*;
use std::{borrow::Cow, cell::OnceCell, time::Duration};

pub(super) struct Agent(pub(super) String);

impl Agent {
    pub(super) fn session(id: Uuid) -> String {
        format!("agent/{id}")
    }
}

impl Default for Agent {
    fn default() -> Self {
        Self(
            std::env::var("PHILOOP_AGENT_SESSION")
                .ok()
                .and_then(|id| Uuid::try_parse(&id).ok())
                .map_or_else(|| "agent".into(), Self::session),
        )
    }
}

#[derive(Default)]
pub(super) struct Options<'a> {
    pub(super) merge: bool,
    keep_timing: bool,
    operation: Option<Uuid>,
    preview_origin: Option<&'a str>,
    watch: Option<&'a Value>,
    pub(super) chain: Option<&'a Chain>,
}

impl Options<'_> {
    pub(super) fn validate_inputs(&self, score: &Value) -> Result<()> {
        if let Some(paths) = self.watch {
            for path in paths
                .as_array()
                .filter(|v| !v.is_empty())
                .context("Expected watch to list score paths")?
            {
                let mut item = score;
                for key in path
                    .as_array()
                    .filter(|v| !v.is_empty())
                    .context("Expected a nonempty score path")?
                {
                    let name = key
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .context("Expected a score path component")?;
                    item = item
                        .get(name)
                        .context("Watched path is missing from the reviewed score")?;
                }
            }
        }
        Ok(())
    }
}

/// After the first concurrent change in a sequence, each remaining operation
/// still assumes the result of the previous one without the unseen changes.
#[derive(Default)]
pub(super) struct Chain {
    pub(super) before: Option<(Value, Value)>,
    pub(super) after: OnceCell<(Value, Value)>,
}

pub(super) fn options(cmd: &Value, desktop: bool) -> Result<(Cow<'_, Value>, Options<'_>)> {
    let op = field(cmd, "op")?;
    let editable =
        PLANNED.contains(&op) || FILED.contains(&op) || matches!(op, "edit" | "section" | "import");
    let mut clean = Cow::Borrowed(cmd);
    let merge = if editable && op != "reverse_edit" {
        if let Some(strict) = cmd.get("strict") {
            clean.to_mut().as_object_mut().unwrap().remove("strict");
            !strict
                .as_bool()
                .context("Expected strict to be true or false")?
        } else {
            true
        }
    } else {
        false
    };
    let operation = if cmd.get("operation_id").is_some() {
        ensure!(
            desktop && cmd["direct"] == true && (editable || matches!(op, "undo" | "redo")),
            "Only the desktop assigns pending operation IDs"
        );
        let id = Uuid::try_parse(field(cmd, "operation_id")?)?;
        ensure!(
            cmd["operation_id"] == id.to_string(),
            "Invalid operation ID"
        );
        clean
            .to_mut()
            .as_object_mut()
            .unwrap()
            .remove("operation_id");
        Some(id)
    } else {
        None
    };
    let preview_origin = if cmd.get("preview_origin").is_some() {
        ensure!(
            operation.is_some() && merge,
            "Expected a queued desktop edit"
        );
        clean
            .to_mut()
            .as_object_mut()
            .unwrap()
            .remove("preview_origin");
        Some(field(cmd, "preview_origin")?)
    } else {
        None
    };
    let watch = cmd.get("watch");
    if watch.is_some() {
        ensure!(
            editable && op != "reverse_edit",
            "Expected a musical edit with watch"
        );
        clean.to_mut().as_object_mut().unwrap().remove("watch");
    }
    Ok((
        clean,
        Options {
            merge,
            keep_timing: !desktop
                && std::env::var_os("PHILOOP_KEEP_TIMING").is_some_and(|v| v == "1"),
            operation,
            preview_origin,
            watch,
            chain: None,
        },
    ))
}

/// Preserve the original plan across races. A fresh view is used to merge
/// that plan, never to reinterpret the original command with different inputs.
pub(super) struct Submission<'a> {
    editor: &'a music::ProjectEditor,
    pub path: &'a Path,
    pub base: &'a Value,
    pub command: &'a Value,
    actor: &'a str,
    options: Options<'a>,
}

impl<'a> Submission<'a> {
    pub(super) fn new(
        editor: &'a music::ProjectEditor,
        path: &'a Path,
        base: &'a Value,
        command: &'a Value,
        actor: &'a str,
        options: Options<'a>,
    ) -> Self {
        Self {
            editor,
            path,
            base,
            command,
            actor,
            options,
        }
    }

    fn annotate(&self, mut result: Value, against: &Value) -> Value {
        if against["token"] != self.base["token"] {
            result["rebased_from"] = self.base["token"].clone();
            result["applied_to"] = against["token"].clone();
        }
        result
    }

    fn remember(&self, edits: &[Value]) -> Result<()> {
        if let Some(chain) = self.options.chain {
            let score = music::project_edits(&self.base["score"], edits)?;
            chain
                .after
                .get_or_init(|| (self.base["token"].clone(), score));
        }
        Ok(())
    }

    fn same(&self, current: &Value) -> Value {
        let mut same = current.clone();
        same["changed"] = json!(false);
        same["edit_token"] = Value::Null;
        self.annotate(same, current)
    }

    pub(super) fn unchanged(&self) -> Result<Value> {
        let current = inspect_as(self.path, None, self.actor)?;
        let expected = field(self.base, "token")?;
        let actual = field(&current, "token")?;
        ensure!(
            expected == actual
                || (self.options.merge
                    && expected.split_once('.').map(|(id, _)| id)
                        == actual.split_once('.').map(|(id, _)| id)),
            "The song changed while checking the edit"
        );
        if self.options.chain.is_some_and(|c| c.before.is_some()) || expected != actual {
            ensure!(
                self.merge(&current, &[])?.is_empty(),
                "Edit conflict. The requested value changed."
            );
            self.remember(&[])?;
        }
        Ok(self.same(&current))
    }

    pub(super) fn run(&self, mut request: Value) -> Result<Value> {
        request["actor"] = json!(self.actor);
        request["expected"] = self.base["token"].clone();
        if self.options.keep_timing
            && matches!(
                request["op"].as_str(),
                Some("edit" | "revert" | "undo" | "redo")
            )
        {
            request["keep_timing"] = json!(true);
        }
        if !self.base["score"]["playlist"].is_object()
            || !matches!(
                request["op"].as_str(),
                Some("edit" | "revert" | "undo" | "redo")
            )
        {
            return music::project(self.path, request);
        }
        let id = self.options.operation.unwrap_or_else(Uuid::now_v7);
        request["operation_id"] = json!(id.to_string());
        if !self.options.merge || request["op"] != "edit" {
            return music::project(self.path, request);
        }
        let mut current = Cow::Borrowed(self.base);
        let original = request["edits"]
            .as_array()
            .context("Expected score edits")?
            .clone();
        if let Some(origin) = self.options.preview_origin {
            let preview = json!({"token":origin, "score":self.base["score"]});
            music::rebase_edits(
                self.path,
                &preview,
                self.base,
                &original,
                self.command,
                false,
            )?;
        }
        let mut force = self.options.chain.is_some_and(|c| c.before.is_some());
        for attempt in 0..=8 {
            if force || attempt > 0 {
                let next = inspect_as(self.path, None, self.actor)?;
                if force || next["token"] != current["token"] {
                    let merged = match self.merge(&next, &original) {
                        Err(e) if e.is::<music::ConcurrentEdit>() => continue,
                        other => other?,
                    };
                    self.remember(&original)?;
                    if merged.is_empty() {
                        return Ok(self.same(&next));
                    }
                    request["expected"] = next["token"].clone();
                    request["edits"] = Value::Array(merged);
                    current = Cow::Owned(next);
                    force = false;
                }
            }
            match self.editor.project(self.path, request.clone()) {
                Ok(next) => return Ok(self.annotate(next, &current)),
                Err(error) if error.is::<music::ConcurrentEdit>() => {}
                Err(error) => return Err(error),
            }
            std::thread::sleep(Duration::from_millis(1 << attempt.min(5)));
        }
        bail!("The song is still changing. The edit wasn't applied. Check recent activity before retrying.")
    }

    fn merge(&self, current: &Value, edits: &[Value]) -> Result<Vec<Value>> {
        let command = self.command;
        let mut checked = Cow::Borrowed(command);
        if let Some(watch) = self.options.watch {
            checked.to_mut()["watch"] = watch.clone();
        }
        let merge = |base, latest, edits| {
            music::rebase_edits(
                self.path,
                base,
                latest,
                edits,
                &checked,
                self.actor == "musician",
            )
        };
        if command["op"] == "plugin_set" && command["state"].is_null() {
            let root = self.path.parent().context("Missing song folder")?;
            let mut baseline = command.clone();
            baseline["params"] = json!({});
            let normalize = |view: &Value| -> Result<Value> {
                let mut view = view.clone();
                let defaults = pact::set_edits(root, &view, &baseline)?;
                view["score"] = music::project_edits(&view["score"], &defaults)?;
                Ok(view)
            };
            let base = normalize(self.base)?;
            let latest = normalize(current)?;
            let intended = pact::set_edits(root, &base, command)?;
            let merged = merge(&base, &latest, &intended)?;
            let planned = music::project_edits(&latest["score"], &merged)?;
            let applied = pact::set_edits(root, current, command)?;
            let actual = music::project_edits(&current["score"], &applied)?;
            ensure!(
                planned == actual,
                "The plugin sound changed. Check its current controls before editing."
            );
            return Ok(applied);
        }
        let merged = merge(self.base, current, edits)?;
        ArrangementEdit::check_rebased(current, command, &merged)?;
        Ok(merged)
    }
}
