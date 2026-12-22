use std::path::{Path, PathBuf};
use std::str::FromStr;

use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use serde::Serialize;

use crate::archive::{
    ANTIGRAVITY_ACP_VERSION, ArchiveSpec, CLAUDE_ACP_VERSION, antigravity_acp_spec,
    claude_acp_spec, ensure_cached_binary, is_executable_file, is_verified_cached_binary,
};

pub const CLAUDE_HARNESS_ID: &str = "claude";
pub const CODEX_HARNESS_ID: &str = "codex";
pub const ANTIGRAVITY_HARNESS_ID: &str = "antigravity";
pub const OVERRIDE_HARNESS_ID: &str = "override";
pub const CODEX_ACP_VERSION: &str = "2.16.1";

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
    pub harness_id: String,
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
    StartCodexNpx {
        npx: PathBuf,
        cli: PathBuf,
    },
    DownloadAntigravity {
        cache_dir: PathBuf,
        spec: ArchiveSpec,
    },
}

impl LaunchPlan {
    pub fn harness_id(&self) -> &str {
        match self {
            Self::Ready(resolved) => &resolved.harness_id,
            Self::DownloadClaude { .. } => CLAUDE_HARNESS_ID,
            Self::StartCodexNpx { .. } => CODEX_HARNESS_ID,
            Self::DownloadAntigravity { .. } => ANTIGRAVITY_HARNESS_ID,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Ready(resolved) => &resolved.display_name,
            Self::DownloadClaude { .. } => "Claude Code",
            Self::StartCodexNpx { .. } => "Codex",
            Self::DownloadAntigravity { .. } => "Antigravity",
        }
    }

    pub fn is_claude(&self) -> bool {
        match self {
            Self::Ready(resolved) => resolved.is_claude,
            Self::DownloadClaude { .. } => true,
            Self::StartCodexNpx { .. } | Self::DownloadAntigravity { .. } => false,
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
                    harness_id: CLAUDE_HARNESS_ID.to_owned(),
                    display_name: "Claude Code".to_owned(),
                    agent: AcpAgent::new(cfg),
                    is_claude: true,
                })
            }
            Self::StartCodexNpx { npx, cli } => {
                on_status("Starting Codex…".into());
                let pkg = format!("@agentclientprotocol/codex-acp@{CODEX_ACP_VERSION}");
                let cfg = AcpAgentConfig::new(npx)
                    .args(["-y", &pkg])
                    .env("CODEX_PATH", cli.display().to_string());
                Ok(ResolvedAgent {
                    harness_id: CODEX_HARNESS_ID.to_owned(),
                    display_name: "Codex".to_owned(),
                    agent: AcpAgent::new(cfg),
                    is_claude: false,
                })
            }
            Self::DownloadAntigravity { cache_dir, spec } => {
                on_status("Setting up Antigravity (one-time download, ~130 MB)…".into());
                let bin = ensure_cached_binary(&cache_dir, &spec).await?;
                let cfg = AcpAgentConfig::new(bin).args(["acp", "--process-per-session"]);
                Ok(ResolvedAgent {
                    harness_id: ANTIGRAVITY_HARNESS_ID.to_owned(),
                    display_name: "Antigravity".to_owned(),
                    agent: AcpAgent::new(cfg),
                    is_claude: false,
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

fn find_home_executable(rel_paths: &[&str]) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    for rel in rel_paths {
        let candidate = home.join(rel);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn find_claude_cli() -> Option<PathBuf> {
    find_in_path("claude")
        .or_else(|| find_home_executable(&[".local/bin/claude", ".claude/local/claude"]))
}

fn claude_acp_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir
        .join("agents")
        .join("claude-agent-acp")
        .join(CLAUDE_ACP_VERSION)
}

fn find_codex_cli() -> Option<PathBuf> {
    find_in_path("codex").or_else(|| {
        find_home_executable(&[
            ".local/bin/codex",
            ".codex/packages/standalone/current/bin/codex",
        ])
    })
}

fn find_codex_acp() -> Option<PathBuf> {
    find_in_path("codex-acp").or_else(|| find_home_executable(&[".local/bin/codex-acp"]))
}

fn find_npx() -> Option<PathBuf> {
    find_in_path("npx")
}

fn antigravity_acp_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir
        .join("agents")
        .join("antigravity-acp")
        .join(ANTIGRAVITY_ACP_VERSION)
}

fn find_antigravity_cli(data_dir: &Path) -> Option<PathBuf> {
    if let Some(found) = find_in_path("agy").or_else(|| {
        find_home_executable(&[
            ".local/bin/agy",
            ".antigravity/bin/agy",
            ".gemini/antigravity/bin/agy",
        ])
    }) {
        return Some(found);
    }
    if let Some(found) = find_in_path("antigravity").or_else(|| {
        find_home_executable(&[".local/bin/antigravity", ".antigravity/bin/antigravity"])
    }) {
        return Some(found);
    }
    let cached = antigravity_acp_cache_dir(data_dir).join("antigravity");
    if is_verified_cached_binary(&cached) {
        return Some(cached);
    }
    None
}

fn has_antigravity_account() -> bool {
    if std::env::var("GEMINI_API_KEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && (home.join(".gemini/antigravity").exists()
            || home.join(".gemini/antigravity-cli").exists())
    {
        return true;
    }
    false
}

fn safe_override_label(raw: &str) -> (String, String, bool) {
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
    if lower.contains("claude") {
        ("Claude Code".to_owned(), CLAUDE_HARNESS_ID.to_owned(), true)
    } else if lower.contains("codex") {
        ("Codex".to_owned(), CODEX_HARNESS_ID.to_owned(), false)
    } else if lower.contains("antigravity") || lower == "agy" {
        (
            "Antigravity".to_owned(),
            ANTIGRAVITY_HARNESS_ID.to_owned(),
            false,
        )
    } else {
        (basename.to_owned(), OVERRIDE_HARNESS_ID.to_owned(), false)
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
        let (display_name, _, is_claude) = safe_override_label(&command);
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

    let codex_acp = find_codex_acp();
    let codex_cli = find_codex_cli();
    let npx = find_npx();
    if codex_acp.is_some() {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            needs_download: false,
            is_claude: false,
            detail: "Ready".to_owned(),
        });
    } else if codex_cli.is_some() && npx.is_some() {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            needs_download: false,
            is_claude: false,
            detail: "Ready (via npx)".to_owned(),
        });
    } else if codex_cli.is_some() {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: false,
            needs_download: false,
            is_claude: false,
            detail: "Install Node.js (npx) or codex-acp to connect Codex".to_owned(),
        });
    } else {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: false,
            needs_download: false,
            is_claude: false,
            detail: "Not found on PATH — install Codex CLI and sign in".to_owned(),
        });
    }

    if find_antigravity_cli(data_dir).is_some() {
        harnesses.push(HarnessInfo {
            id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            available: true,
            needs_download: false,
            is_claude: false,
            detail: "Ready".to_owned(),
        });
    } else if has_antigravity_account() && antigravity_acp_spec().is_some() {
        harnesses.push(HarnessInfo {
            id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            available: true,
            needs_download: true,
            is_claude: false,
            detail: "One-time bridge download required (~130 MB)".to_owned(),
        });
    } else {
        harnesses.push(HarnessInfo {
            id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            available: false,
            needs_download: false,
            is_claude: false,
            detail: "Not found on PATH — install Antigravity CLI (agy) and sign in".to_owned(),
        });
    }

    harnesses
}

fn plan_claude(data_dir: &Path) -> Result<LaunchPlan, String> {
    let claude_cli = find_claude_cli();
    let cache_dir = claude_acp_cache_dir(data_dir);
    let cached_binary = cache_dir.join("claude-agent-acp");
    if is_verified_cached_binary(&cached_binary) {
        let mut cfg = AcpAgentConfig::new(cached_binary);
        if let Some(cli) = claude_cli {
            cfg = cfg.env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
        }
        return Ok(LaunchPlan::Ready(ResolvedAgent {
            harness_id: CLAUDE_HARNESS_ID.to_owned(),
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

    Err("Claude Code (`claude`) not found; install Claude Code and sign in".into())
}

fn plan_codex() -> Result<LaunchPlan, String> {
    let codex_cli = find_codex_cli();
    if let Some(codex_acp) = find_codex_acp() {
        let mut cfg = AcpAgentConfig::new(codex_acp);
        if let Some(cli) = codex_cli {
            cfg = cfg.env("CODEX_PATH", cli.display().to_string());
        }
        return Ok(LaunchPlan::Ready(ResolvedAgent {
            harness_id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: false,
        }));
    }

    if let Some(cli) = codex_cli {
        let Some(npx) = find_npx() else {
            return Err("Install Node.js (npx) or codex-acp to connect Codex".into());
        };
        return Ok(LaunchPlan::StartCodexNpx { npx, cli });
    }

    Err("Codex (`codex`) not found; install Codex CLI and sign in".into())
}

fn plan_antigravity(data_dir: &Path) -> Result<LaunchPlan, String> {
    if let Some(bin) = find_antigravity_cli(data_dir) {
        let cfg = AcpAgentConfig::new(bin).args(["acp", "--process-per-session"]);
        return Ok(LaunchPlan::Ready(ResolvedAgent {
            harness_id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: false,
        }));
    }

    if has_antigravity_account() {
        let spec = antigravity_acp_spec().ok_or_else(|| {
            format!(
                "no prebuilt Antigravity bridge for {}/{}; pass --agent <command>",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;
        return Ok(LaunchPlan::DownloadAntigravity {
            cache_dir: antigravity_acp_cache_dir(data_dir),
            spec,
        });
    }

    Err("Antigravity (`agy`) not found; install Antigravity CLI and sign in".into())
}

pub(crate) fn plan_agent(
    data_dir: &Path,
    agent_override: Option<&str>,
) -> Result<LaunchPlan, String> {
    let trimmed = agent_override.map(str::trim).filter(|v| !v.is_empty());
    match trimmed {
        Some(CLAUDE_HARNESS_ID) => return plan_claude(data_dir),
        Some(CODEX_HARNESS_ID) => return plan_codex(),
        Some(ANTIGRAVITY_HARNESS_ID) => return plan_antigravity(data_dir),
        Some(OVERRIDE_HARNESS_ID) => {
            let command = std::env::var("OWC_AI_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "OWC_AI_AGENT is not set".to_owned())?;
            return plan_custom(&command);
        }
        Some(command) => return plan_custom(command),
        None => {}
    }

    if let Some(command) = std::env::var("OWC_AI_AGENT")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return plan_custom(&command);
    }

    if let Ok(plan) = plan_claude(data_dir) {
        return Ok(plan);
    }
    if let Ok(plan) = plan_codex() {
        return Ok(plan);
    }
    if let Ok(plan) = plan_antigravity(data_dir) {
        return Ok(plan);
    }

    Err("no supported AI harness found; install Claude Code (`claude`), Codex (`codex`) or Antigravity (`agy`) and sign in, or pass --agent <command>".into())
}

fn plan_custom(command: &str) -> Result<LaunchPlan, String> {
    let (display_name, harness_id, is_claude) = safe_override_label(command);
    let agent = AcpAgent::from_str(command)
        .map_err(|_| format!("invalid agent command for '{display_name}'"))?;
    Ok(LaunchPlan::Ready(ResolvedAgent {
        harness_id,
        display_name,
        agent,
        is_claude,
    }))
}

pub fn format_acp_error(error: &agent_client_protocol::Error, harness_id: &str) -> String {
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    if i32::from(error.code) == -32000
        || lower.contains("authentication required")
        || lower.contains("not logged in")
        || lower.contains("unauthenticated")
        || lower.contains("login required")
    {
        return match harness_id {
            CLAUDE_HARNESS_ID => {
                "Claude Code isn’t signed in. Run `claude auth login` (or set ANTHROPIC_API_KEY), then try again.".into()
            }
            CODEX_HARNESS_ID => {
                "Codex isn’t signed in. Run `codex login` (or set OPENAI_API_KEY), then try again.".into()
            }
            ANTIGRAVITY_HARNESS_ID => {
                "Antigravity isn’t signed in. Run `agy login` (or set GEMINI_API_KEY), then try again.".into()
            }
            _ => format!("AI harness requires sign-in: {text}"),
        };
    }
    text
}
