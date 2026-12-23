//! Configuration for one desktop Send. Only the child sees these changes.
use super::*;

/// Only the selected adapter gets its listed sign-in variables. Its callback
/// runs after Philoop creates a private home and only in isolated mode.
pub(super) struct Isolation {
    pub description: &'static str,
    pub variables: &'static [&'static str],
    pub prepare: fn(&mut Command, &Path) -> Result<()>,
}

#[derive(Clone, Copy)]
pub(super) enum Configuration {
    Isolated(&'static Isolation),
    Personal,
}

impl Configuration {
    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Isolated(profile) => profile.description,
            Self::Personal => "Personal · Uses your agent settings, skills, hooks and environment. Editor session variables are removed.",
        }
    }

    pub(super) fn apply(self, child: &mut Command, folder: &Path) -> Result<()> {
        let Self::Isolated(profile) = self else {
            detach(child);
            return Ok(());
        };

        let home = plain_path(folder).join("home");
        fs::create_dir(&home)?;
        child
            .env_clear()
            .env("HOME", &home)
            .env("USERPROFILE", &home);
        #[cfg(windows)]
        for (key, dir) in [("APPDATA", "Roaming"), ("LOCALAPPDATA", "Local")] {
            let path = home.join("AppData").join(dir);
            fs::create_dir_all(&path)?;
            child.env(key, path);
        }
        child.env("PHILOOP_HOME", crate::home()?);
        for (key, value) in env::vars_os() {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            let name = upper.as_str();
            let common = matches!(
                name,
                "PATH"
                    | "PATHEXT"
                    | "SYSTEMROOT"
                    | "WINDIR"
                    | "COMSPEC"
                    | "SYSTEMDRIVE"
                    | "PROGRAMFILES"
                    | "PROGRAMFILES(X86)"
                    | "PROGRAMDATA"
                    | "PROGRAMW6432"
                    | "PROCESSOR_ARCHITECTURE"
                    | "OS"
                    | "USERNAME"
                    | "USER"
                    | "LOGNAME"
                    | "SHELL"
                    | "TMPDIR"
                    | "TEMP"
                    | "TMP"
                    | "LANG"
                    | "LANGUAGE"
                    | "TZ"
                    | "HTTPS_PROXY"
                    | "HTTP_PROXY"
                    | "ALL_PROXY"
                    | "NO_PROXY"
                    | "SSL_CERT_FILE"
                    | "SSL_CERT_DIR"
                    | "NODE_EXTRA_CA_CERTS"
                    | "XDG_RUNTIME_DIR"
                    | "DBUS_SESSION_BUS_ADDRESS"
            ) || name.starts_with("LC_");
            if common || profile.variables.contains(&name) {
                child.env(key, value);
            }
        }
        (profile.prepare)(child, &home)
    }
}

pub(super) fn detach(child: &mut Command) {
    for (key, _) in env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("ORCA_")
            || name.starts_with("VSCODE_")
            || matches!(
                name.as_str(),
                "CODEX_THREAD_ID"
                    | "CODEX_SESSION_ID"
                    | "CODEX_TOOL_CALL_ID"
                    | "CODEX_INTERNAL_ORIGINATOR_OVERRIDE"
                    | "CLAUDECODE"
                    | "CLAUDE_CODE_SESSION_ID"
                    | "CLAUDE_JOB_DIR"
                    | "TERM_PROGRAM"
                    | "TERM_PROGRAM_VERSION"
            )
        {
            child.env_remove(key);
        }
    }
}
