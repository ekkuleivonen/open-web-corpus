use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use owc_ai::{AgentSession, SessionConfig, SessionEvent, StopReason, ToolCallStatus, ToolPolicy};
use owc_control::{Client, peer_dir};

pub use owc_ai::{
    ANTIGRAVITY_ACP_VERSION, ArchiveKind, ArchiveSpec, CLAUDE_ACP_VERSION, CODEX_ACP_VERSION,
    ToolKindDecision, antigravity_acp_spec, classify_tool, claude_acp_spec, ensure_cached_binary,
    format_acp_error, normalize_owc_tool_name, safe_relative_path,
};

use crate::format::format_client_error;

pub struct RunOptions {
    pub data_dir: PathBuf,
    pub data_flag: Option<PathBuf>,
    pub prompt: String,
    pub agent_override: Option<String>,
    pub allow_crawl: bool,
    pub allow_views: bool,
}

#[derive(Default)]
struct TraceState {
    tools: HashMap<String, ToolTrace>,
    pending_text: String,
}

#[derive(Default)]
struct ToolTrace {
    name: String,
    printed_call: bool,
}

fn format_tool_call_line(name: &str, input: Option<&serde_json::Value>) -> Option<String> {
    match name {
        "mcp__owc__sql" => {
            let query = input?.get("query")?.as_str()?;
            let compact = query.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(format!("→ sql: {compact}"))
        }
        "mcp__owc__crawl" => {
            let pattern = input?.get("pattern")?.as_str()?;
            let limit = input
                .and_then(|v| v.get("limit"))
                .and_then(serde_json::Value::as_u64)
                .map(|n| format!(" (limit {n})"))
                .unwrap_or_default();
            Some(format!("→ crawl: {pattern}{limit}"))
        }
        "mcp__owc__status" => {
            let crawl = input
                .and_then(|v| v.get("crawl"))
                .and_then(serde_json::Value::as_str);
            match crawl {
                Some(key) => Some(format!("→ status: {key}")),
                None => Some("→ status".to_owned()),
            }
        }
        "mcp__owc__visualize" => {
            let title = input?.get("title")?.as_str()?;
            let kind = input
                .and_then(|v| v.get("kind"))
                .and_then(serde_json::Value::as_str)
                .map(|k| format!(" ({k})"))
                .unwrap_or_default();
            Some(format!("→ visualize{kind}: {title}"))
        }
        "mcp__owc__save_view" => {
            let name = input?.get("name")?.as_str()?;
            Some(format!("→ save_view: views.{name}"))
        }
        "mcp__owc__delete_view" => {
            let name = input?.get("name")?.as_str()?;
            let cascade = if input
                .and_then(|v| v.get("cascade"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                " (cascade)"
            } else {
                ""
            };
            Some(format!("→ delete_view: views.{name}{cascade}"))
        }
        _ => None,
    }
}

fn format_tool_result_summary(text: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(summary) = parsed
        .get("coverage")
        .and_then(|c| c.get("summary"))
        .and_then(serde_json::Value::as_str)
    {
        let count = match parsed.get("total_rows").and_then(serde_json::Value::as_u64) {
            Some(total) => {
                let noun = if total == 1 { "row" } else { "rows" };
                format!("{total} {noun}")
            }
            None => {
                let returned = parsed
                    .get("returned_rows")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                format!("{returned}+ rows")
            }
        };
        let truncated =
            if parsed.get("truncated").and_then(serde_json::Value::as_bool) == Some(true) {
                " (truncated)"
            } else {
                ""
            };
        return Some(format!("  {count}{truncated} · {summary}"));
    }
    if let Some(message) = parsed.get("message").and_then(serde_json::Value::as_str) {
        return Some(format!("  {message}"));
    }
    None
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|error| format!("resolving data directory: {error}"))
    }
}

pub async fn run(options: RunOptions) -> Result<(), String> {
    let data_dir = absolute_path(&options.data_dir)?;
    let peer = peer_dir(&data_dir);
    let client = Client::connect(&peer)
        .await
        .map_err(|error| format_client_error(error, options.data_flag.as_deref()))?;
    let instructions = match client.list_views().await {
        Ok(views) => {
            owc_ai::ai_instructions_with_views(&owc_ai::format_fleet_views_for_instructions(&views))
        }
        Err(_) => owc_ai::ai_instructions(),
    };

    let self_exe =
        std::env::current_exe().map_err(|error| format!("finding owc executable: {error}"))?;
    let mut mcp_args = vec![
        "--data".to_owned(),
        data_dir.display().to_string(),
        "mcp".to_owned(),
    ];
    match (options.allow_crawl, options.allow_views) {
        (false, false) => mcp_args.push("--read-only".to_owned()),
        (false, true) => mcp_args.push("--no-crawl".to_owned()),
        (true, false) => mcp_args.push("--no-views".to_owned()),
        (true, true) => {}
    }

    let config = SessionConfig {
        data_dir,
        agent_override: options.agent_override,
        owc_exe: self_exe,
        mcp_args,
        instructions,
        crawl_policy: if options.allow_crawl {
            ToolPolicy::AllowAll
        } else {
            ToolPolicy::DenyAll
        },
        view_policy: if options.allow_views {
            ToolPolicy::AllowAll
        } else {
            ToolPolicy::DenyAll
        },
    };

    let (session, mut events) = AgentSession::start(config).await?;
    session.send_prompt(options.prompt)?;

    let mut trace = TraceState::default();
    let mut stop_reason = None;

    while let Some(event) = events.recv().await {
        match event {
            SessionEvent::StatusMessage { text } => eprintln!("{text}"),
            SessionEvent::Ready { display_name } => eprintln!("Using {display_name}"),
            SessionEvent::TextDelta { text } => trace.pending_text.push_str(&text),
            SessionEvent::ToolCall {
                id,
                name,
                raw_input,
            } => {
                if !trace.pending_text.trim().is_empty() {
                    eprintln!("{}", trace.pending_text.trim());
                }
                trace.pending_text.clear();
                let entry = trace.tools.entry(id).or_default();
                entry.name = name.unwrap_or_default();
                if !entry.printed_call
                    && let Some(line) = format_tool_call_line(&entry.name, raw_input.as_ref())
                {
                    eprintln!("{line}");
                    entry.printed_call = true;
                }
            }
            SessionEvent::ToolCallUpdate {
                id,
                name,
                status,
                raw_input,
                output_text,
                ..
            } => {
                let entry = trace.tools.entry(id).or_default();
                if let Some(name) = name {
                    entry.name = name;
                }
                if !entry.printed_call
                    && let Some(line) = format_tool_call_line(&entry.name, raw_input.as_ref())
                {
                    eprintln!("{line}");
                    entry.printed_call = true;
                }
                if status == Some(ToolCallStatus::Completed)
                    && let Some(summary) =
                        output_text.as_deref().and_then(format_tool_result_summary)
                {
                    eprintln!("{summary}");
                }
            }
            SessionEvent::PermissionRequest { request_id, .. } => {
                let _ = session.respond_permission(&request_id, false);
            }
            SessionEvent::TurnDone {
                stop_reason: reason,
            } => {
                stop_reason = Some(reason);
                break;
            }
            SessionEvent::TurnError { message } => {
                session.close().await;
                return Err(message);
            }
            SessionEvent::Closed => break,
        }
    }

    session.close().await;

    let stop_reason = stop_reason.ok_or_else(|| "AI harness closed unexpectedly".to_owned())?;
    let final_text = trace.pending_text;

    if stop_reason != StopReason::EndTurn {
        if !final_text.trim().is_empty() {
            eprintln!("{}", final_text.trim());
        }
        return Err(format!("AI harness stopped early ({stop_reason:?})"));
    }
    if final_text.trim().is_empty() {
        return Err("AI harness returned no answer".into());
    }
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(final_text.as_bytes())
        .map_err(|error| format!("writing answer: {error}"))?;
    if !final_text.ends_with('\n') {
        stdout
            .write_all(b"\n")
            .map_err(|error| format!("writing answer: {error}"))?;
    }
    stdout
        .flush()
        .map_err(|error| format!("flushing answer: {error}"))?;
    Ok(())
}
