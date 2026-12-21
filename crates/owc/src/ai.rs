use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, McpServer, McpServerStdio, NewSessionRequest,
    PermissionOptionKind, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionModeId, SessionNotification,
    SessionUpdate, SetSessionModeRequest, SystemPrompt, TextContent, ToolCallId, ToolCallStatus,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent};
use flate2::read::GzDecoder;
use owc_control::{Client, ClientError, peer_dir};
use sha2::{Digest, Sha256};

use crate::format::start_command_hint;
use crate::mcp;

pub const CLAUDE_ACP_VERSION: &str = "0.118.1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    TarGz,
    Zip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveSpec {
    pub url: String,
    pub sha256: String,
    pub binary_name: String,
    pub kind: ArchiveKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKindDecision {
    ReadOnlyOwc,
    CrawlOwc,
    Other,
}

pub struct RunOptions {
    pub data_dir: PathBuf,
    pub data_flag: Option<PathBuf>,
    pub prompt: String,
    pub agent_override: Option<String>,
    pub allow_crawl: bool,
}

pub fn claude_acp_spec() -> Option<ArchiveSpec> {
    let (file, sha256, kind, binary_name) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "claude-agent-acp-linux-x64.tar.gz",
            "803c87cf98d0b4e2b2ac14bf7d29b8c95618df77f6be6bf6b6d1170ec6b568d3",
            ArchiveKind::TarGz,
            "claude-agent-acp",
        ),
        ("linux", "aarch64") => (
            "claude-agent-acp-linux-arm64.tar.gz",
            "fe94ba58d0057920098b038c367af9ccf8bdc129cdaaf4f158876b22a54907bb",
            ArchiveKind::TarGz,
            "claude-agent-acp",
        ),
        ("macos", "aarch64") => (
            "claude-agent-acp-darwin-arm64.zip",
            "70b58429c886114e06c808ae7f3fa5367999920d2859eceaff6321aa431cabf0",
            ArchiveKind::Zip,
            "claude-agent-acp",
        ),
        ("macos", "x86_64") => (
            "claude-agent-acp-darwin-x64.zip",
            "e3a36cbbeb9bd322ece5c8acd032a07858ad50a3a2f6b26a796caf1d8d7c54a5",
            ArchiveKind::Zip,
            "claude-agent-acp",
        ),
        ("windows", "x86_64") => (
            "claude-agent-acp-windows-x64.zip",
            "85c91056fc299783b94dbb2bf73589b8f13b5ed77320baefcf75f867ea39222b",
            ArchiveKind::Zip,
            "claude-agent-acp.exe",
        ),
        ("windows", "aarch64") => (
            "claude-agent-acp-windows-arm64.zip",
            "8736f2bed479f92ae9531d43a0fc47308d506ba5d456034cb2c4c7bbe1ac7019",
            ArchiveKind::Zip,
            "claude-agent-acp.exe",
        ),
        _ => return None,
    };
    Some(ArchiveSpec {
        url: format!(
            "https://github.com/agentclientprotocol/claude-agent-acp/releases/download/v{CLAUDE_ACP_VERSION}/{file}"
        ),
        sha256: sha256.to_owned(),
        binary_name: binary_name.to_owned(),
        kind,
    })
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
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
    let exe = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    if let Some(found) = find_in_path(exe) {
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

fn safe_relative_path(path: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe path in archive: {}", path.display()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("empty path in archive".into());
    }
    Ok(clean)
}

fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let mut file =
        File::open(path).map_err(|error| format!("reading downloaded archive: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| format!("hashing downloaded archive: {error}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut actual = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut actual, "{byte:02x}");
    }
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(format!(
            "archive checksum mismatch: expected {expected_hex}, got {actual}"
        ));
    }
    Ok(())
}

fn extract_archive(archive: &Path, dest: &Path, kind: ArchiveKind) -> Result<(), String> {
    match kind {
        ArchiveKind::TarGz => {
            let file = File::open(archive)
                .map_err(|error| format!("opening archive {}: {error}", archive.display()))?;
            let mut tar = tar::Archive::new(GzDecoder::new(file));
            let entries = tar
                .entries()
                .map_err(|error| format!("reading tar archive: {error}"))?;
            for entry in entries {
                let mut entry = entry.map_err(|error| format!("reading tar entry: {error}"))?;
                let raw_path = entry
                    .path()
                    .map_err(|error| format!("reading tar entry path: {error}"))?;
                let rel = safe_relative_path(&raw_path)?;
                let target = dest.join(&rel);
                if entry.header().entry_type().is_dir() {
                    fs::create_dir_all(&target)
                        .map_err(|error| format!("creating {}: {error}", target.display()))?;
                    continue;
                }
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("creating {}: {error}", parent.display()))?;
                }
                let mut out = File::create(&target)
                    .map_err(|error| format!("creating {}: {error}", target.display()))?;
                io::copy(&mut entry, &mut out)
                    .map_err(|error| format!("extracting {}: {error}", target.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
                }
            }
            Ok(())
        }
        ArchiveKind::Zip => {
            let file = File::open(archive)
                .map_err(|error| format!("opening archive {}: {error}", archive.display()))?;
            let mut zip = zip::ZipArchive::new(file)
                .map_err(|error| format!("reading zip archive: {error}"))?;
            for idx in 0..zip.len() {
                let mut entry = zip
                    .by_index(idx)
                    .map_err(|error| format!("reading zip entry: {error}"))?;
                let Some(enclosed) = entry.enclosed_name() else {
                    return Err(format!("unsafe path in zip archive: {:?}", entry.name()));
                };
                let rel = safe_relative_path(&enclosed)?;
                let target = dest.join(&rel);
                if entry.is_dir() {
                    fs::create_dir_all(&target)
                        .map_err(|error| format!("creating {}: {error}", target.display()))?;
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("creating {}: {error}", parent.display()))?;
                }
                let mut out = File::create(&target)
                    .map_err(|error| format!("creating {}: {error}", target.display()))?;
                io::copy(&mut entry, &mut out)
                    .map_err(|error| format!("extracting {}: {error}", target.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Some(mode) = entry.unix_mode() {
                        let _ =
                            fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777));
                    }
                }
            }
            Ok(())
        }
    }
}

pub async fn ensure_cached_binary(cache_dir: &Path, spec: &ArchiveSpec) -> Result<PathBuf, String> {
    let binary_path = cache_dir.join(&spec.binary_name);
    if is_executable_file(&binary_path) {
        return Ok(binary_path);
    }
    let parent = cache_dir
        .parent()
        .ok_or_else(|| format!("invalid cache path {}", cache_dir.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("creating {}: {error}", parent.display()))?;

    let archive_tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("creating temporary download file: {error}"))?;
    let archive_path = archive_tmp.path().to_path_buf();

    let mut response = reqwest::get(&spec.url)
        .await
        .map_err(|error| format!("downloading {}: {error}", spec.url))?;
    if !response.status().is_success() {
        return Err(format!(
            "downloading {} failed with HTTP {}",
            spec.url,
            response.status()
        ));
    }
    let mut out = File::create(&archive_path)
        .map_err(|error| format!("writing {}: {error}", archive_path.display()))?;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("reading download stream: {error}"))?
    {
        out.write_all(&chunk)
            .map_err(|error| format!("writing download: {error}"))?;
    }
    out.flush()
        .map_err(|error| format!("flushing download: {error}"))?;
    drop(out);

    verify_sha256(&archive_path, &spec.sha256)?;

    let stage = tempfile::Builder::new()
        .prefix("stage-")
        .tempdir_in(parent)
        .map_err(|error| format!("creating staging directory: {error}"))?;
    extract_archive(&archive_path, stage.path(), spec.kind)?;

    let staged_binary = stage.path().join(&spec.binary_name);
    if !staged_binary.is_file() {
        return Err(format!(
            "downloaded archive did not contain {}",
            spec.binary_name
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755));
    }

    if cache_dir.exists() {
        let _ = fs::remove_dir_all(cache_dir);
    }
    let stage_path = stage.keep();
    if let Err(error) = fs::rename(&stage_path, cache_dir) {
        let _ = fs::remove_dir_all(&stage_path);
        if is_executable_file(&binary_path) {
            return Ok(binary_path);
        }
        return Err(format!(
            "moving extracted bridge into {}: {error}",
            cache_dir.display()
        ));
    }
    Ok(binary_path)
}

struct ResolvedAgent {
    display_name: String,
    agent: AcpAgent,
    is_claude: bool,
}

async fn resolve_agent(
    data_dir: &Path,
    agent_override: Option<&str>,
) -> Result<ResolvedAgent, String> {
    let explicit = agent_override.map(str::to_owned).or_else(|| {
        std::env::var("OWC_AI_AGENT")
            .ok()
            .filter(|v| !v.trim().is_empty())
    });
    if let Some(command) = explicit {
        let is_claude = command.contains("claude");
        let agent = AcpAgent::from_str(&command)
            .map_err(|error| format!("invalid agent command '{command}': {error}"))?;
        let display_name = if is_claude {
            "Claude Code".to_owned()
        } else {
            command
        };
        return Ok(ResolvedAgent {
            display_name,
            agent,
            is_claude,
        });
    }

    let claude_cli = find_claude_cli();
    let acp_exe = if cfg!(windows) {
        "claude-agent-acp.exe"
    } else {
        "claude-agent-acp"
    };
    if let Some(path) = find_in_path(acp_exe) {
        let mut cfg = AcpAgentConfig::new(path);
        if let Some(cli) = claude_cli {
            cfg = cfg.env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
        }
        return Ok(ResolvedAgent {
            display_name: "Claude Code".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: true,
        });
    }

    let cache_dir = data_dir
        .join("agents")
        .join("claude-agent-acp")
        .join(CLAUDE_ACP_VERSION);
    let cached_binary = cache_dir.join(acp_exe);
    if is_executable_file(&cached_binary) {
        let mut cfg = AcpAgentConfig::new(cached_binary);
        if let Some(cli) = claude_cli {
            cfg = cfg.env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
        }
        return Ok(ResolvedAgent {
            display_name: "Claude Code".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: true,
        });
    }

    if let Some(cli) = claude_cli {
        let spec = claude_acp_spec().ok_or_else(|| {
            format!(
                "no prebuilt Claude Code bridge for {}/{}; pass --agent <command>",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;
        eprintln!("Setting up Claude Code (one-time download)…");
        let bin = ensure_cached_binary(&cache_dir, &spec).await?;
        let cfg = AcpAgentConfig::new(bin).env("CLAUDE_CODE_EXECUTABLE", cli.display().to_string());
        return Ok(ResolvedAgent {
            display_name: "Claude Code".to_owned(),
            agent: AcpAgent::new(cfg),
            is_claude: true,
        });
    }

    Err("no supported AI harness found; install Claude Code (`claude`) and sign in, or pass --agent <command>".into())
}

pub fn classify_tool(name: &str, title: &str) -> ToolKindDecision {
    let lower_name = name.to_ascii_lowercase();
    let lower_title = title.to_ascii_lowercase();
    let is_owc = lower_name.starts_with("mcp__owc__")
        || lower_name.starts_with("owc:")
        || lower_name.starts_with("owc/")
        || lower_name.starts_with("owc__")
        || lower_title.starts_with("owc:")
        || lower_title.starts_with("owc ");
    if !is_owc {
        return ToolKindDecision::Other;
    }
    let tool = lower_name
        .rsplit_once("__")
        .or_else(|| lower_name.rsplit_once(':'))
        .or_else(|| lower_name.rsplit_once('/'))
        .map(|(_, suffix)| suffix)
        .unwrap_or_else(|| {
            lower_title
                .split_whitespace()
                .last()
                .unwrap_or(lower_name.as_str())
        });
    match tool {
        "sql" | "status" => ToolKindDecision::ReadOnlyOwc,
        "crawl" => ToolKindDecision::CrawlOwc,
        _ => ToolKindDecision::Other,
    }
}

fn request_tool_name(request: &RequestPermissionRequest) -> String {
    if let Some(name) = &request.tool_call.fields.name {
        return name.clone();
    }
    if let Some(name) = request
        .tool_call
        .meta
        .as_ref()
        .and_then(|meta| meta.get("claudeCode"))
        .and_then(|cc| cc.get("toolName"))
        .and_then(serde_json::Value::as_str)
    {
        return name.to_owned();
    }
    String::new()
}

fn pick_permission_option(
    request: &RequestPermissionRequest,
    allow: bool,
) -> RequestPermissionOutcome {
    let preferred = if allow {
        [
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::AllowAlways,
        ]
    } else {
        [
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ]
    };
    let found = preferred.iter().find_map(|kind| {
        request
            .options
            .iter()
            .find(|option| option.kind == *kind)
            .map(|option| option.option_id.clone())
    });
    match found {
        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
        None => RequestPermissionOutcome::Cancelled,
    }
}

async fn confirm_crawl(raw_input: Option<serde_json::Value>) -> bool {
    if !io::stdin().is_terminal() {
        return false;
    }
    tokio::task::spawn_blocking(move || {
        let pattern = raw_input
            .as_ref()
            .and_then(|v| v.get("pattern"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown pattern");
        let limit_text = raw_input
            .as_ref()
            .and_then(|v| v.get("limit"))
            .and_then(serde_json::Value::as_u64)
            .map(|n| format!(" (limit {n})"))
            .unwrap_or_default();
        eprint!("Allow crawl of '{pattern}'{limit_text}? [y/N] ");
        let _ = io::stderr().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_err() {
            return false;
        }
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    })
    .await
    .unwrap_or(false)
}

#[derive(Default)]
struct TraceState {
    tools: HashMap<ToolCallId, ToolTrace>,
    wrote_stdout: bool,
}

#[derive(Default)]
struct ToolTrace {
    name: String,
    printed_call: bool,
}

fn format_tool_call_line(name: &str, input: Option<&serde_json::Value>) -> Option<String> {
    let short = name
        .rsplit_once("__")
        .or_else(|| name.rsplit_once(':'))
        .or_else(|| name.rsplit_once('/'))
        .map(|(_, s)| s)
        .unwrap_or(name);
    match short {
        "sql" => {
            let query = input?.get("query")?.as_str()?;
            let compact = query.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(format!("→ sql: {compact}"))
        }
        "crawl" => {
            let pattern = input?.get("pattern")?.as_str()?;
            let limit = input
                .and_then(|v| v.get("limit"))
                .and_then(serde_json::Value::as_u64)
                .map(|n| format!(" (limit {n})"))
                .unwrap_or_default();
            Some(format!("→ crawl: {pattern}{limit}"))
        }
        "status" => {
            let crawl = input
                .and_then(|v| v.get("crawl"))
                .and_then(serde_json::Value::as_str);
            match crawl {
                Some(key) => Some(format!("→ status: {key}")),
                None => Some("→ status".to_owned()),
            }
        }
        _ => None,
    }
}

fn extract_output_text(
    raw_output: Option<&serde_json::Value>,
    content: Option<&[agent_client_protocol::v1::schema::ToolCallContent]>,
) -> Option<String> {
    if let Some(raw) = raw_output {
        if let Some(text) = raw.as_str() {
            return Some(text.to_owned());
        }
        if let Some(items) = raw.as_array() {
            for item in items {
                if let Some(text) = item.get("text").and_then(serde_json::Value::as_str) {
                    return Some(text.to_owned());
                }
            }
        }
    }
    if let Some(blocks) = content {
        for block in blocks {
            if let agent_client_protocol::v1::schema::ToolCallContent::Content(inner) = block
                && let ContentBlock::Text(text) = &inner.content
            {
                return Some(text.text.clone());
            }
        }
    }
    None
}

fn format_tool_result_summary(
    raw_output: Option<&serde_json::Value>,
    content: Option<&[agent_client_protocol::v1::schema::ToolCallContent]>,
) -> Option<String> {
    let text = extract_output_text(raw_output, content)?;
    let parsed: serde_json::Value = serde_json::from_str(&text).ok()?;
    if let Some(summary) = parsed
        .get("coverage")
        .and_then(|c| c.get("summary"))
        .and_then(serde_json::Value::as_str)
    {
        let total = parsed
            .get("total_rows")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let noun = if total == 1 { "row" } else { "rows" };
        let truncated =
            if parsed.get("truncated").and_then(serde_json::Value::as_bool) == Some(true) {
                " (truncated)"
            } else {
                ""
            };
        return Some(format!("  {total} {noun}{truncated} · {summary}"));
    }
    if let Some(message) = parsed.get("message").and_then(serde_json::Value::as_str) {
        return Some(format!("  {message}"));
    }
    None
}

pub fn format_acp_error(error: &agent_client_protocol::Error, is_claude: bool) -> String {
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    if i32::from(error.code) == -32000
        || lower.contains("authentication required")
        || lower.contains("not logged in")
    {
        if is_claude {
            return "Claude Code isn’t signed in. Run `claude login` (or set ANTHROPIC_API_KEY), then try again.".into();
        }
        return format!("AI harness requires sign-in: {text}");
    }
    text
}

pub async fn run(options: RunOptions) -> Result<(), String> {
    let peer = peer_dir(&options.data_dir);
    if let Err(error) = Client::connect(&peer).await {
        return Err(match error {
            ClientError::NotRunning(path) => {
                let hint = start_command_hint(options.data_flag.as_deref());
                format!(
                    "peer is not running ({}); start it with `{hint}`",
                    path.display()
                )
            }
            other => other.to_string(),
        });
    }

    let resolved = resolve_agent(&options.data_dir, options.agent_override.as_deref()).await?;
    let is_claude = resolved.is_claude;
    let display_name = resolved.display_name;
    let self_exe =
        std::env::current_exe().map_err(|error| format!("finding owc executable: {error}"))?;
    let read_only_mcp = !options.allow_crawl && !io::stdin().is_terminal();

    let mut mcp_args = vec![
        "--data".to_owned(),
        options.data_dir.display().to_string(),
        "mcp".to_owned(),
    ];
    if read_only_mcp {
        mcp_args.push("--read-only".to_owned());
    }
    let mcp_server = McpServer::Stdio(McpServerStdio::new("owc", self_exe).args(mcp_args));

    eprintln!("Using {display_name}");

    let trace = Arc::new(Mutex::new(TraceState::default()));
    let trace_notif = Arc::clone(&trace);
    let allow_crawl = options.allow_crawl;
    let prompt_text = options.prompt;

    let result = agent_client_protocol::Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                match notification.update {
                    SessionUpdate::AgentMessageChunk(chunk) => {
                        if let ContentBlock::Text(text) = chunk.content {
                            let mut stdout = io::stdout().lock();
                            let _ = stdout.write_all(text.text.as_bytes());
                            let _ = stdout.flush();
                            if let Ok(mut guard) = trace_notif.lock() {
                                guard.wrote_stdout = true;
                            }
                        }
                    }
                    SessionUpdate::ToolCall(tc) => {
                        let name = tc.name.clone().unwrap_or_else(|| tc.title.clone());
                        if let Ok(mut guard) = trace_notif.lock() {
                            let entry = guard.tools.entry(tc.tool_call_id).or_default();
                            entry.name = name;
                            if !entry.printed_call
                                && let Some(line) =
                                    format_tool_call_line(&entry.name, tc.raw_input.as_ref())
                            {
                                eprintln!("{line}");
                                entry.printed_call = true;
                            }
                        }
                    }
                    SessionUpdate::ToolCallUpdate(tcu) => {
                        if let Ok(mut guard) = trace_notif.lock() {
                            let entry = guard.tools.entry(tcu.tool_call_id).or_default();
                            if let Some(name) = tcu.fields.name {
                                entry.name = name;
                            }
                            if !entry.printed_call
                                && let Some(line) = format_tool_call_line(
                                    &entry.name,
                                    tcu.fields.raw_input.as_ref(),
                                )
                            {
                                eprintln!("{line}");
                                entry.printed_call = true;
                            }
                            if tcu.fields.status == Some(ToolCallStatus::Completed)
                                && let Some(summary) = format_tool_result_summary(
                                    tcu.fields.raw_output.as_ref(),
                                    tcu.fields.content.as_deref(),
                                )
                            {
                                eprintln!("{summary}");
                            }
                        }
                    }
                    _ => {}
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                let name = request_tool_name(&request);
                let title = request.tool_call.fields.title.as_deref().unwrap_or("");
                let decision = classify_tool(&name, title);
                let allow = match decision {
                    ToolKindDecision::ReadOnlyOwc => true,
                    ToolKindDecision::CrawlOwc => {
                        if allow_crawl {
                            true
                        } else {
                            confirm_crawl(request.tool_call.fields.raw_input.clone()).await
                        }
                    }
                    ToolKindDecision::Other => false,
                };
                responder.respond(RequestPermissionResponse::new(pick_permission_option(
                    &request, allow,
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(
            resolved.agent,
            |connection: ConnectionTo<Agent>| async move {
                let init = connection
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await?;
                let supports_system_prompt = init
                    .agent_capabilities
                    .session_capabilities
                    .system_prompt
                    .is_some();
                let instructions = mcp::instructions();

                let mut session_req = NewSessionRequest::new(
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
                );
                session_req.mcp_servers = vec![mcp_server];
                if supports_system_prompt {
                    session_req.system_prompt = Some(SystemPrompt::new(vec![ContentBlock::Text(
                        TextContent::new(instructions.clone()),
                    )]));
                }
                let mut meta = serde_json::Map::new();
                meta.insert(
                    "claudeCode".into(),
                    serde_json::json!({
                        "options": {
                            "tools": [],
                            "permissionMode": "default"
                        }
                    }),
                );
                session_req.meta = Some(meta);

                let session = connection.send_request(session_req).block_task().await?;
                if session.modes.as_ref().is_some_and(|modes| {
                    modes
                        .available_modes
                        .iter()
                        .any(|m| m.id == SessionModeId::new("default"))
                }) {
                    let _ = connection
                        .send_request(SetSessionModeRequest::new(
                            session.session_id.clone(),
                            SessionModeId::new("default"),
                        ))
                        .block_task()
                        .await;
                }

                let final_prompt = if supports_system_prompt {
                    prompt_text
                } else {
                    format!("{instructions}\n\nQuestion:\n{prompt_text}")
                };

                let _ = connection
                    .send_request(PromptRequest::new(
                        session.session_id,
                        vec![ContentBlock::Text(TextContent::new(final_prompt))],
                    ))
                    .block_task()
                    .await?;
                Ok(())
            },
        )
        .await;

    if let Ok(guard) = trace.lock()
        && guard.wrote_stdout
    {
        println!();
    }

    result.map_err(|error| format_acp_error(&error, is_claude))
}
