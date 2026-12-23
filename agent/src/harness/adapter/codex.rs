//! Codex CLI and npm distribution.
use super::*;
mod events;
mod server;

const CODEX_EFFORTS: &[&str] = &["", "low", "medium", "high", "xhigh", "max", "ultra"];
const CODEX_CUSTOM_EFFORTS: &[&str] = &[
    "", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

const ISOLATION: &str = "Philoop · Temporary home. Requests no user config, hooks, automatic skill instructions, plugins or apps. Ask for approval uses a private Codex home. Other modes keep the sign-in directory and may read global instructions there.";
const CODE_MODE: &str = "In Code Mode, use audio(block) for MCP audio and text(block.text) for metadata. Never print base64.";

pub(super) static ADAPTER: Adapter = Adapter {
    id: "codex",
    name: "Codex",
    modes: &[
        PermissionMode::Ask,
        PermissionMode::Auto,
        PermissionMode::FullAccess,
    ],
    windows_dirs: &[("LOCALAPPDATA", "Programs/OpenAI/Codex/bin")],
    installation: Installation::Npm {
        package: "@openai/codex",
        entries: &["bin/codex.js"],
    },
    default_model: "gpt-6.3-astra",
    models: &[
        model("gpt-6.3-astra", "GPT-6.3 Astra", CODEX_EFFORTS, ""),
        model("gpt-6.2-astra", "GPT-6.2 Astra", CODEX_EFFORTS, ""),
        model("gpt-6.2-sol", "GPT-6.2 Sol", CODEX_EFFORTS, ""),
        model("gpt-6.1-sol", "GPT-6.1 Sol", CODEX_EFFORTS, ""),
        model("gpt-6.1-terra", "GPT-6.1 Terra", CODEX_EFFORTS, ""),
        model("gpt-6-astra", "GPT-6 Astra", CODEX_EFFORTS, ""),
        model("gpt-6-sol", "GPT-6 Sol", CODEX_EFFORTS, ""),
        model("gpt-6-luna", "GPT-6 Luna", CODEX_EFFORTS, ""),
    ],
    custom_efforts: CODEX_CUSTOM_EFFORTS,
    isolation: Isolation {
        description: ISOLATION,
        variables: &[
            "CODEX_API_KEY",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_ORG_ID",
            "OPENAI_PROJECT",
        ],
        prepare: sign_in,
    },
    plain_paths: false,
    audio: Audio::Inline {
        code_mode: Some(CODE_MODE),
    },
    launch,
    decode: events::decode,
};

fn sign_in(child: &mut Command, home: &Path, mode: PermissionMode) -> Result<()> {
    let store = env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::home_dir()
                .map(|p| p.join(".codex"))
                .filter(|p| p.is_dir())
        });
    if let Some(store) = &store {
        ensure!(store.is_absolute(), "Choose an absolute CODEX_HOME");
    }
    if mode == PermissionMode::Ask {
        return server::isolate(child, home, store.as_deref());
    }
    if let Some(store) = store {
        child.env("CODEX_HOME", store);
    }
    Ok(())
}

fn launch(r: &Request<'_>) -> Result<Invocation> {
    let tools = r
        .tools
        .iter()
        .map(|t| format!("{t}={{approval_mode=\"approve\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    let config = format!(
        "mcp_servers.{}={{command={},args={},required=true,tool_timeout_sec=150,tools={{{tools}}}}}",
        r.server, json!(r.host), json!(["--listen", r.folder])
    );
    let mut args = Vec::<String>::new();
    let protocol: Option<Box<dyn Protocol>> = match r.mode {
        PermissionMode::Ask => {
            args.extend(["app-server".into(), "--stdio".into()]);
            for setting in [
                "approval_policy=\"on-request\"",
                "approvals_reviewer=\"user\"",
                "sandbox_mode=\"read-only\"",
            ] {
                args.extend(["-c".into(), setting.into()]);
            }
            Some(Box::new(server::Server::new(r)))
        }
        PermissionMode::Auto | PermissionMode::FullAccess => {
            args.extend([
                "exec".into(),
                "--json".into(),
                "--model".into(),
                r.model.into(),
            ]);
            if r.mode == PermissionMode::Auto {
                args.push("--approve-for-me".into());
            } else {
                args.extend(["--sandbox".into(), "danger-full-access".into()]);
            }
            args.extend([
                "--skip-git-repo-check".into(),
                "--ignore-user-config".into(),
            ]);
            None
        }
        PermissionMode::AcceptEdits => bail!("Codex does not offer Accept edits"),
    };
    args.extend(["-c".into(), config]);
    if r.mode == PermissionMode::FullAccess {
        args.extend(["-c".into(), "approval_policy=\"never\"".into()]);
    }
    for setting in [
        "features.hooks=false",
        "skills.include_instructions=false",
        "features.plugins=false",
        "features.apps=false",
    ] {
        args.extend(["-c".into(), setting.into()]);
    }
    if !r.effort.is_empty() {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{}\"", r.effort),
        ]);
    }
    if protocol.is_none() {
        args.push("-".into());
    }
    Ok(Invocation {
        protocol,
        args,
        input: r.stdin.into(),
        files: vec![],
    })
}
