//! Antigravity ACP and stream-json, with a private MCP directory for WAV delivery.
use super::*;
mod acp;
mod events;

const AGY_4_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
const AGY_3_EFFORTS: &[&str] = &["low", "medium", "high"];
const AGY_CUSTOM_EFFORTS: &[&str] = &["", "low", "medium", "high", "xhigh", "max"];

const ISOLATION: &str = "Philoop · Temporary home for settings, hooks and skills. Antigravity can reuse your system sign-in without loading your personal profile.";

pub(super) static ADAPTER: Adapter = Adapter {
    id: "agy",
    name: "Antigravity",
    modes: &[
        PermissionMode::Ask,
        PermissionMode::AcceptEdits,
        PermissionMode::Auto,
        PermissionMode::FullAccess,
    ],
    windows_dirs: &[("LOCALAPPDATA", "agy/bin")],
    installation: Installation::Manual {
        url: Some("https://antigravity.google/docs/getting-started?tab=cli"),
        command: Some(if cfg!(windows) {
            "irm https://antigravity.google/cli/install.ps1 | iex"
        } else {
            "curl -fsSL https://antigravity.google/cli/install.sh | bash"
        }),
        login: Some("agy login"),
    },
    default_model: "gemini-helium",
    models: &[
        model("gemini-4-neon", "Gemini Neon", AGY_4_EFFORTS, "high"),
        model("gemini-4-carbon", "Gemini Carbon", AGY_3_EFFORTS, "medium"),
        model("gemini-helium", "Gemini Helium", AGY_4_EFFORTS, "high"),
        model(
            "gemini-4-hydrogen",
            "Gemini Hydrogen",
            AGY_4_EFFORTS,
            "medium",
        ),
        model(
            "gemini-pro-orchestrator-neon",
            "Orchestrator (Neon)",
            &[],
            "",
        ),
        model("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[], ""),
        model(
            "claude-opus-5-5",
            "Claude Opus 5.5",
            AGY_3_EFFORTS,
            "medium",
        ),
        model(
            "claude-sonnet-5-5",
            "Claude Sonnet 5.5",
            AGY_3_EFFORTS,
            "medium",
        ),
    ],
    custom_efforts: AGY_CUSTOM_EFFORTS,
    isolation: Isolation {
        description: ISOLATION,
        variables: &[
            "GEMINI_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "AGY_ADC_AUTH",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_CLOUD_QUOTA_PROJECT",
        ],
        prepare: |child, home, _| {
            child.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
            if let Some(profile) = env::home_dir().filter(|path| path.is_absolute()) {
                antigravity_sign_in(&profile, home)?;
            }
            Ok(())
        },
    },
    plain_paths: true,
    audio: Audio::WaveFiles {
        read_tool: "read_file",
    },
    launch,
    decode: events::decode,
};

fn launch(r: &Request<'_>) -> Result<Invocation> {
    let mcp_dir = r.folder.join("mcp");
    let prompt = format!("Follow the Philoop JSON request.\n\n{}", r.stdin);
    let mode = match r.mode {
        PermissionMode::Ask => Some("default"),
        PermissionMode::AcceptEdits => Some("accept-edits"),
        PermissionMode::Auto => Some("auto"),
        PermissionMode::FullAccess => None,
    };
    if let Some(mode) = mode {
        return acp::launch(r, &mcp_dir, mode, prompt);
    }
    let settings_file = r.folder.join("settings.json");
    let eager: serde_json::Map<String, Value> = r
        .tools
        .iter()
        .map(|&t| (t.to_owned(), json!({"eager":true})))
        .collect();
    let mcp_config = json!({"mcpServers":{
        (r.server): {
            "command":r.host,
            "args":["--listen",r.folder],
            "enabledTools":r.tools,
            "timeoutSeconds":150,
            "tools":eager,
        }
    }});
    let mut allow = vec![
        format!("mcp({}/*)", r.server),
        format!("read_file({})", mcp_dir.display()),
        format!("command({})", r.host.display()),
    ];
    if let Some(host_dir) = r.host.parent() {
        allow.push(format!("read_file({})", host_dir.display()));
    }
    let settings = json!({"trustedWorkspaces":[r.root,mcp_dir],"permissions":{"allow":allow}});
    let mut args = vec![
        "--no-server".into(),
        "--add-dir".into(),
        mcp_dir.to_str().context("Invalid MCP directory")?.into(),
        "--settings".into(),
        settings_file
            .to_str()
            .context("Invalid settings path")?
            .into(),
        "--model".into(),
        r.model.into(),
        "--dangerously-skip-permissions".into(),
    ];
    if !r.effort.is_empty() {
        args.extend(["--effort".into(), r.effort.into()]);
    }
    args.extend(
        [
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ]
        .map(String::from),
    );
    let input = format!("{}\n", json!({"event":"user","message":{"content":prompt}}));
    Ok(Invocation {
        args,
        input,
        protocol: None,
        files: vec![
            SetupFile {
                key: "mcp_config",
                path: "mcp/.agents/mcp_config.json",
                value: mcp_config,
            },
            SetupFile {
                key: "settings",
                path: "settings.json",
                value: settings,
            },
        ],
    })
}

// EXTERNAL: agy checks for this empty marker before looking up the unified session in the OS keyring.
fn antigravity_sign_in(profile: &Path, home: &Path) -> Result<()> {
    const MARKER: &str = ".gemini/antigravity-unified-session";
    if profile
        .join(MARKER)
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == 0)
    {
        fs::create_dir(home.join(".gemini"))?;
        fs::File::create_new(home.join(MARKER))?;
    }
    Ok(())
}

#[test]
fn antigravity_ignores_missing_and_unrecognized_sign_in_markers() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let run = tempfile::tempdir()?;
    let dir = profile.path().join(".gemini");
    fs::create_dir(&dir)?;
    let marker = dir.join("antigravity-unified-session");
    antigravity_sign_in(profile.path(), run.path())?;
    assert!(!run.path().join(".gemini").exists());
    fs::write(&marker, b"unexpected contents")?;
    antigravity_sign_in(profile.path(), run.path())?;
    assert!(!run.path().join(".gemini").exists());
    assert_eq!(fs::read(&marker)?, b"unexpected contents");
    Ok(())
}
