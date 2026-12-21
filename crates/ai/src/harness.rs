use std::path::{Path, PathBuf};
use std::str::FromStr;

use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use serde::Serialize;

use crate::archive::{
    ArchiveSpec, CLAUDE_ACP_VERSION, claude_acp_spec, ensure_cached_binary, is_executable_file,
    is_verified_cached_binary,
};

pub const CLAUDE_HARNESS_ID: &str = "claude";
pub const OVERRIDE_HARNESS_ID: &str = "override";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessInfo {
    pub id: String,
    pub display_name: String,
    pub available: bool,
    pub needs_download: bool,
    pub is_claude: bool,
    pub detail: String,
}

pub(crate) struct ResolvedAgent {
    pub display_name: String,
    pub agent: AcpAgent,
    pub is_claude: bool,
}

pub(crate) enum LaunchPlan {
    Ready(ResolvedAgent),
    DownloadClaude {
        cache_dir: PathBuf,
        spec: ArchiveSpec,
        cli: PathBuf,
    },
}

impl LaunchPlan {
    pub fn display_name(&self) -> &str {
        match self {
            Self::Ready(resolved) => &resolved.display_name,
            Self::DownloadClaude { .. } => "Claude Code",
        }
    }

    pub fn is_claude(&self) -> bool {
        match self {
            Self::Ready(resolved) => resolved.is_claude,
            Self::DownloadClaude { .. } => true,
        }
    }

    pub async fn resolve<F>(self, on_status: F) -> Result<ResolvedAgent, String>
    where
        F: FnOnce(String),
    {
        match self {
            Self::Ready(resolved) => Ok(resolved),
            Self::DownloadClaude {
                cache_dir,
                spec,
                cli,
            } => {
                on_status("Setting up Claude Code (one-time download, ~190 MB)…".into());
                let bin = ensure_cached_binary(&cache_dir, &spec).await?;
                let cfg = AcpAgentConfig::new(bin)
                    .env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
                Ok(ResolvedAgent {
                    display_name: "Claude Code".to_owned(),
                    agent: AcpAgent::new(cfg),
                    is_claude: true,
                })
            }
        }
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn find_claude_cli() -> Option<PathBuf> {
    if let Some(found) = find_in_path("claude") {
        return Some(found);
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [".local/bin/claude", ".claude/local/claude"] {
            let candidate = home.join(rel);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn claude_acp_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir
        .join("agents")
        .join("claude-agent-acp")
        .join(CLAUDE_ACP_VERSION)
}

fn safe_override_label(raw: &str) -> (String, bool) {
    let trimmed = raw.trim();
    let executable = if trimmed.starts_with('{') {
        serde_json::from_str::<serde_json::Value>(trimmed)
            .ok()
            .and_then(|v| v.get("command")?.as_str().map(str::to_owned))
    } else {
        trimmed.split_whitespace().next().map(str::to_owned)
    };
    let basename = executable
        .as_deref()
        .and_then(|cmd| Path::new(cmd).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("custom AI harness");
    let lower = basename.to_ascii_lowercase();
    let is_claude = lower.contains("claude");
    if is_claude {
        ("Claude Code".to_owned(), true)
    } else {
        (basename.to_owned(), false)
    }
}

pub fn detect_harnesses(data_dir: &Path, agent_override: Option<&str>) -> Vec<HarnessInfo> {
    let mut harnesses = Vec::new();
    let explicit = agent_override
        .filter(|v| !v.trim().is_empty())
        .map(|v| (v.to_owned(), "Configured via agent override"))
        .or_else(|| {
            std::env::var("OWC_AI_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| (v, "Configured via OWC_AI_AGENT"))
        });

    if let Some((command, source_detail)) = explicit {
        let (display_name, is_claude) = safe_override_label(&command);
        let available = AcpAgent::from_str(&command).is_ok();
        let detail = if available {
            source_detail.to_owned()
        } else {
            format!("Invalid agent command for '{display_name}'")
        };
        harnesses.push(HarnessInfo {
            id: OVERRIDE_HARNESS_ID.to_owned(),
            display_name,
            available,
            needs_download: false,
            is_claude,
            detail,
        });
    }

    let claude_cli = find_claude_cli();
    let cache_dir = claude_acp_cache_dir(data_dir);
    let cached_binary = cache_dir.join("claude-agent-acp");
    let has_cached = is_verified_cached_binary(&cached_binary);
    if has_cached {
        harnesses.push(HarnessInfo {
            id: CLAUDE_HARNESS_ID.to_owned(),
            display_name: "Claude Code".to_owned(),
            available: true,
            needs_download: false,
            is_claude: true,
            detail: "Ready".to_owned(),
        });
    } else if claude_cli.is_some() {
        if claude_acp_spec().is_some() {
            harnesses.push(HarnessInfo {
                id: CLAUDE_HARNESS_ID.to_owned(),
                display_name: "Claude Code".to_owned(),
                available: true,
                needs_download: true,
                is_claude: true,
                detail: "One-time bridge download required (~190 MB)".to_owned(),
            });
        } else {
            harnesses.push(HarnessInfo {
                id: CLAUDE_HARNESS_ID.to_owned(),
                display_name: "Claude Code".to_owned(),
                available: false,
                needs_download: false,
                is_claude: true,
                detail: format!(
                    "No prebuilt Claude Code bridge for {}/{}",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ),
            });
        }
    } else {
        harnesses.push(HarnessInfo {
            id: CLAUDE_HARNESS_ID.to_owned(),
            display_name: "Claude Code".to_owned(),
            available: false,
            needs_download: false,
            is_claude: true,
            detail: "Install Claude Code (`claude`) and sign in".to_owned(),
        });
    }

    harnesses
}

pub(crate) fn plan_agent(
    data_dir: &Path,
    agent_override: Option<&str>,
) -> Result<LaunchPlan, String> {
    let trimmed = agent_override.map(str::trim).filter(|v| !v.is_empty());
    let explicit = match trimmed {
        Some(CLAUDE_HARNESS_ID) => None,
        Some(OVERRIDE_HARNESS_ID) => Some(
            std::env::var("OWC_AI_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "OWC_AI_AGENT is not set".to_owned())?,
        ),
        Some(command) => Some(command.to_owned()),
        None => std::env::var("OWC_AI_AGENT")
            .ok()
            .filter(|v| !v.trim().is_empty()),
    };
    if let Some(command) = explicit {
        let (display_name, is_claude) = safe_override_label(&command);
        let agent = AcpAgent::from_str(&command)
            .map_err(|_| format!("invalid agent command for '{display_name}'"))?;
        return Ok(LaunchPlan::Ready(ResolvedAgent {
            display_name,
            agent,
            is_claude,
        }));
    }

    let claude_cli = find_claude_cli();
    let cache_dir = claude_acp_cache_dir(data_dir);
    let cached_binary = cache_dir.join("claude-agent-acp");
    if is_verified_cached_binary(&cached_binary) {
        let mut cfg = AcpAgentConfig::new(cached_binary);
        if let Some(cli) = claude_cli {
            cfg = cfg.env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
        }
        return Ok(LaunchPlan::Ready(ResolvedAgent {
            display_name: "Claude Code".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: true,
        }));
    }

    if let Some(cli) = claude_cli {
        let spec = claude_acp_spec().ok_or_else(|| {
            format!(
                "no prebuilt Claude Code bridge for {}/{}; pass --agent <command>",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;
        return Ok(LaunchPlan::DownloadClaude {
            cache_dir,
            spec,
            cli,
        });
    }

    Err("no supported AI harness found; install Claude Code (`claude`) and sign in, or pass --agent <command>".into())
}

pub fn format_acp_error(error: &agent_client_protocol::Error, is_claude: bool) -> String {
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    if i32::from(error.code) == -32000
        || lower.contains("authentication required")
        || lower.contains("not logged in")
    {
        if is_claude {
            return "Claude Code isn’t signed in. Run `claude auth login` (or set ANTHROPIC_API_KEY), then try again.".into();
        }
        return format!("AI harness requires sign-in: {text}");
    }
    text
}
