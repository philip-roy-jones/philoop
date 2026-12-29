//! Built-in CLI adapters. Only this registry selects executable behavior.
//! A song, a saved handoff and a provider's output cannot register adapters.
use super::*;
use configuration::Isolation;

mod antigravity;
mod codex;
#[cfg(test)]
mod tests;

pub(super) static ALL: &[&Adapter] = &[
    &codex::ADAPTER,
    &antigravity::ADAPTER,
    #[cfg(test)]
    &tests::FIXTURE,
];

pub(super) fn find(id: &str) -> Result<&'static Adapter> {
    ALL.iter()
        .copied()
        .find(|a| a.id == id)
        .context("Unknown harness")
}

pub(super) struct Adapter {
    pub id: &'static str,
    pub name: &'static str,
    pub modes: &'static [PermissionMode],
    pub windows_dirs: &'static [(&'static str, &'static str)],
    pub installation: Installation,
    pub models: &'static [Model],
    pub default_model: &'static str,
    pub custom_efforts: &'static [&'static str],
    pub isolation: Isolation,
    pub plain_paths: bool,
    pub audio: Audio,
    pub launch: fn(&Request<'_>) -> Result<Invocation>,
    pub decode: transcript::Decoder,
}

#[derive(Clone, Copy)]
pub(super) enum Installation {
    Npm {
        package: &'static str,
        entries: &'static [&'static str],
    },
    Manual {
        url: Option<&'static str>,
        command: Option<&'static str>,
        login: Option<&'static str>,
    },
}

#[derive(serde::Serialize)]
pub(super) struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub efforts: &'static [&'static str],
    pub default_effort: &'static str,
}

const fn model(
    id: &'static str,
    name: &'static str,
    efforts: &'static [&'static str],
    default_effort: &'static str,
) -> Model {
    Model {
        id,
        name,
        efforts,
        default_effort,
    }
}

impl Adapter {
    pub fn catalog_item(&self) -> Result<Value> {
        let default = self
            .preset(self.default_model)
            .context("Missing default harness model")?;
        let (package, url, command, login) = match self.installation {
            Installation::Npm { package, .. } => (package, None, None, None),
            Installation::Manual {
                url,
                command,
                login,
            } => ("", url, command, login),
        };
        Ok(json!({
            "id":self.id,"name":self.name,"model":default.id,"model_name":default.name,
            "permission_modes":self.modes,
            "effort":default.default_effort,"models":self.models,"custom_efforts":self.custom_efforts,
            "package":package,"install_url":url,"install_command":command,"login_command":login,
        }))
    }

    pub fn path(&self, path: &Path) -> PathBuf {
        if self.plain_paths {
            plain_path(path)
        } else {
            path.to_owned()
        }
    }

    pub fn preset(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }

    /// Validate the request against registered options, never a client's list.
    pub fn selection<'a>(&self, cmd: &'a Value) -> Result<(&'a str, &'a str, String)> {
        let id = field(cmd, "model")?;
        let (name, levels, default) = if let Some(preset) = self.preset(id) {
            (preset.name, preset.efforts, preset.default_effort)
        } else {
            ensure!(cmd["custom_model"] == true, "Choose the harness again");
            ensure!(valid_model_id(id), "Enter a valid model ID");
            (id, self.custom_efforts, "")
        };
        let effort = match cmd.get("effort") {
            None | Some(Value::Null) => default,
            Some(value) => value
                .as_str()
                .context("Choose a supported reasoning level")?,
        };
        ensure!(
            levels.contains(&effort) || levels.is_empty() && effort.is_empty(),
            "Choose a supported reasoning level"
        );
        let label = if effort.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({})", effort_label(effort))
        };
        Ok((id, effort, label))
    }
}

/// The shared listener either returns MCP audio or stages WAVs in the
/// revocable audio folder. Adapters never choose a different output folder.
#[derive(Clone, Copy)]
pub(super) enum Audio {
    Inline { code_mode: Option<&'static str> },
    WaveFiles { read_tool: &'static str },
}

impl Audio {
    pub fn describe(self, listening: &mut Value, scope: &mut Value, folder: &Path) {
        match self {
            Self::Inline {
                code_mode: Some(hint),
            } => {
                listening["code_mode"] = json!(hint);
            }
            Self::Inline { code_mode: None } => {}
            Self::WaveFiles { read_tool } => {
                scope["audio_dir"] = json!(folder.join("mcp").join("audio"));
                listening["audio_files"] = json!(format!("When listen or audio_note returns WAV paths in files or file, call {read_tool} on each WAV path right away to hear the audio."));
            }
        }
    }

    pub fn note_workflow(self) -> String {
        let read = match self {
            Self::WaveFiles { read_tool } => {
                format!(", then call {read_tool} on each returned WAV file path")
            }
            Self::Inline { .. } => String::new(),
        };
        format!("The musician recorded or attached these notes, in order, as part of the request. They can hold speech, singing, humming, playing or a reference recording. Before listen or any edit, call audio_note with each number from 1{read} and follow what you hear together with the request text.")
    }
}

/// Already checked by the shared editor. Building the invocation does no I/O.
pub(super) struct Request<'a> {
    pub root: &'a Path,
    pub host: &'a Path,
    pub folder: &'a Path,
    pub server: &'a str,
    pub tools: &'a [&'a str],
    pub model: &'a str,
    pub effort: &'a str,
    pub mode: PermissionMode,
    pub stdin: &'a str,
}

pub(super) struct Invocation {
    pub protocol: Option<Box<dyn Protocol>>,
    pub args: Vec<String>,
    pub input: String,
    pub files: Vec<SetupFile>,
}

/// The key identifies the exact reviewed document in Details. Only built-in
/// code supplies file names. The launcher creates files after verification.
pub(super) struct SetupFile {
    pub key: &'static str,
    pub path: &'static str,
    pub value: Value,
}

impl SetupFile {
    pub fn stage(&self, folder: &Path) -> Result<()> {
        use std::path::Component;
        let relative = Path::new(self.path);
        ensure!(
            relative.file_name().is_some()
                && relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))),
            "Expected a relative settings file"
        );
        let file = folder.join(relative);
        fs::create_dir_all(file.parent().context("Missing settings directory")?)?;
        fresh(&file, &serde_json::to_vec(&self.value)?)
    }
}
