use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use serde::Serialize;

use crate::shell_path::{effective_path, find_executable_in_path, resolve_executable_path};

pub const CLAUDE_HARNESS_ID: &str = "claude";
pub const CODEX_HARNESS_ID: &str = "codex";
pub const ANTIGRAVITY_HARNESS_ID: &str = "antigravity";
pub const PI_HARNESS_ID: &str = "pi";
pub const OVERRIDE_HARNESS_ID: &str = "override";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessInfo {
    pub id: String,
    pub display_name: String,
    pub available: bool,
    pub is_claude: bool,
    pub detail: String,
}

pub(crate) enum LaunchPlan {
    Claude {
        cli: PathBuf,
        path_env: OsString,
    },
    Codex {
        cli: PathBuf,
        path_env: OsString,
    },
    Pi {
        cli: PathBuf,
        path_env: OsString,
    },
    Acp {
        harness_id: String,
        display_name: String,
        agent: AcpAgent,
    },
}

fn find_claude_cli(path_env: &OsString) -> Option<PathBuf> {
    find_executable_in_path("claude", path_env)
}

fn find_codex_cli(path_env: &OsString) -> Option<PathBuf> {
    find_executable_in_path("codex", path_env)
}

fn find_antigravity_cli(path_env: &OsString) -> Option<PathBuf> {
    find_executable_in_path("agy", path_env)
        .or_else(|| find_executable_in_path("antigravity", path_env))
}

fn find_pi_cli(path_env: &OsString) -> Option<PathBuf> {
    find_executable_in_path("pi", path_env)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn split_windows_args(input: &str) -> Result<Vec<String>, ()> {
    let mut args = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut arg = String::new();
        let mut in_quotes = false;
        while let Some(c) = chars.next() {
            if !in_quotes && c.is_whitespace() {
                break;
            }
            if c == '\\' {
                let mut slashes = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    for _ in 0..(slashes / 2) {
                        arg.push('\\');
                    }
                    chars.next();
                    if slashes % 2 == 1 {
                        arg.push('"');
                    } else {
                        in_quotes = !in_quotes;
                    }
                } else {
                    for _ in 0..slashes {
                        arg.push('\\');
                    }
                }
            } else if c == '"' {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    arg.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            } else {
                arg.push(c);
            }
        }
        if in_quotes {
            return Err(());
        }
        args.push(arg);
    }
    Ok(args)
}

fn parse_acp_agent(command: &str) -> Result<AcpAgent, ()> {
    let trimmed = command.trim();
    if trimmed.starts_with('{') {
        return AcpAgent::from_str(trimmed).map_err(|_| ());
    }
    #[cfg(windows)]
    {
        let parts = split_windows_args(trimmed)?;
        AcpAgent::from_args(parts).map_err(|_| ())
    }
    #[cfg(not(windows))]
    {
        AcpAgent::from_str(trimmed).map_err(|_| ())
    }
}

fn safe_override_label(raw: &str) -> (String, String, bool) {
    let trimmed = raw.trim();
    let executable = if let Ok(agent) = parse_acp_agent(trimmed) {
        Some(agent.config().command().to_string_lossy().into_owned())
    } else if trimmed.starts_with('{') {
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
    let stem = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".cmd"))
        .or_else(|| lower.strip_suffix(".bat"))
        .or_else(|| lower.strip_suffix(".com"))
        .unwrap_or(&lower);
    if lower.contains("claude") {
        ("Claude Code".to_owned(), CLAUDE_HARNESS_ID.to_owned(), true)
    } else if lower.contains("codex") {
        ("Codex".to_owned(), CODEX_HARNESS_ID.to_owned(), false)
    } else if lower.contains("antigravity") || stem == "agy" {
        (
            "Antigravity".to_owned(),
            ANTIGRAVITY_HARNESS_ID.to_owned(),
            false,
        )
    } else {
        (basename.to_owned(), OVERRIDE_HARNESS_ID.to_owned(), false)
    }
}

fn resolve_override_executable(cfg: &AcpAgentConfig, path_env: &OsString) -> Option<PathBuf> {
    let cmd = cfg.command();
    if cmd.components().count() > 1 || cmd.is_absolute() {
        return resolve_executable_path(cmd);
    }
    let name = cmd.to_str()?;
    if let Some(explicit_path) = cfg.environment().get("PATH") {
        return find_executable_in_path(name, &OsString::from(explicit_path));
    }
    find_executable_in_path(name, path_env)
}

fn override_executable_available(cfg: &AcpAgentConfig, path_env: &OsString) -> bool {
    resolve_override_executable(cfg, path_env).is_some()
}

pub fn detect_harnesses(_data_dir: &Path, agent_override: Option<&str>) -> Vec<HarnessInfo> {
    let path_env = effective_path();
    detect_harnesses_in_path(&path_env, agent_override, true)
}

pub(crate) fn detect_harnesses_in_path(
    path_env: &OsString,
    agent_override: Option<&str>,
    read_env_override: bool,
) -> Vec<HarnessInfo> {
    let mut harnesses = Vec::new();
    let explicit = agent_override
        .filter(|v| !v.trim().is_empty())
        .map(|v| (v.to_owned(), "Configured via agent override"))
        .or_else(|| {
            if !read_env_override {
                return None;
            }
            std::env::var("OWC_AI_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| (v, "Configured via OWC_AI_AGENT"))
        });

    if let Some((command, source_detail)) = explicit {
        let (display_name, _, is_claude) = safe_override_label(&command);
        let (available, detail) = match parse_acp_agent(&command) {
            Ok(agent) => {
                let cfg = agent.into_config();
                if override_executable_available(&cfg, path_env) {
                    (true, source_detail.to_owned())
                } else {
                    (false, format!("Executable not found for '{display_name}'"))
                }
            }
            Err(_) => (false, format!("Invalid agent command for '{display_name}'")),
        };
        harnesses.push(HarnessInfo {
            id: OVERRIDE_HARNESS_ID.to_owned(),
            display_name,
            available,
            is_claude,
            detail,
        });
    }

    if find_claude_cli(path_env).is_some() {
        harnesses.push(HarnessInfo {
            id: CLAUDE_HARNESS_ID.to_owned(),
            display_name: "Claude Code".to_owned(),
            available: true,
            is_claude: true,
            detail: "Ready".to_owned(),
        });
    } else {
        harnesses.push(HarnessInfo {
            id: CLAUDE_HARNESS_ID.to_owned(),
            display_name: "Claude Code".to_owned(),
            available: false,
            is_claude: true,
            detail: "Install Claude Code (`claude`) and sign in".to_owned(),
        });
    }

    if find_codex_cli(path_env).is_some() {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            is_claude: false,
            detail: "Ready".to_owned(),
        });
    } else {
        harnesses.push(HarnessInfo {
            id: CODEX_HARNESS_ID.to_owned(),
            display_name: "Codex".to_owned(),
            available: false,
            is_claude: false,
            detail: "Install Codex (`codex`) and sign in".to_owned(),
        });
    }

    if find_antigravity_cli(path_env).is_some() {
        harnesses.push(HarnessInfo {
            id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            available: true,
            is_claude: false,
            detail: "Ready".to_owned(),
        });
    } else {
        harnesses.push(HarnessInfo {
            id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            available: false,
            is_claude: false,
            detail: "Install Antigravity CLI (`agy`) and sign in".to_owned(),
        });
    }

    let pi = find_pi_cli(path_env).is_some();
    harnesses.push(HarnessInfo {
        id: PI_HARNESS_ID.to_owned(),
        display_name: "Pi".to_owned(),
        available: pi,
        is_claude: false,
        detail: if pi {
            "Ready"
        } else {
            "Install Pi (`pi`) and sign in"
        }
        .to_owned(),
    });

    harnesses
}

fn plan_claude(path_env: &OsString) -> Result<LaunchPlan, String> {
    if let Some(cli) = find_claude_cli(path_env) {
        return Ok(LaunchPlan::Claude {
            cli,
            path_env: path_env.clone(),
        });
    }
    Err("Claude Code (`claude`) not found; install Claude Code and sign in".into())
}

fn plan_codex(path_env: &OsString) -> Result<LaunchPlan, String> {
    if let Some(cli) = find_codex_cli(path_env) {
        return Ok(LaunchPlan::Codex {
            cli,
            path_env: path_env.clone(),
        });
    }
    Err("Codex (`codex`) not found; install Codex CLI and sign in".into())
}

fn plan_antigravity(path_env: &OsString) -> Result<LaunchPlan, String> {
    if let Some(bin) = find_antigravity_cli(path_env) {
        let mut cfg = AcpAgentConfig::new(bin).args(["acp", "--process-per-session"]);
        let path_str = path_env.to_string_lossy().into_owned();
        if !path_str.is_empty() {
            cfg = cfg.env("PATH", path_str);
        }
        return Ok(LaunchPlan::Acp {
            harness_id: ANTIGRAVITY_HARNESS_ID.to_owned(),
            display_name: "Antigravity".to_owned(),
            agent: AcpAgent::new(cfg),
        });
    }
    Err("Antigravity (`agy`) not found; install Antigravity CLI and sign in".into())
}

fn plan_pi(path_env: &OsString) -> Result<LaunchPlan, String> {
    if let Some(cli) = find_pi_cli(path_env) {
        return Ok(LaunchPlan::Pi {
            cli,
            path_env: path_env.clone(),
        });
    }
    Err("Pi (`pi`) not found; install Pi and sign in".into())
}

pub(crate) fn plan_agent(agent_override: Option<&str>) -> Result<LaunchPlan, String> {
    let path_env = effective_path();
    let trimmed = agent_override.map(str::trim).filter(|v| !v.is_empty());
    match trimmed {
        Some(CLAUDE_HARNESS_ID) => return plan_claude(&path_env),
        Some(CODEX_HARNESS_ID) => return plan_codex(&path_env),
        Some(ANTIGRAVITY_HARNESS_ID) => return plan_antigravity(&path_env),
        Some(PI_HARNESS_ID) => return plan_pi(&path_env),
        Some(OVERRIDE_HARNESS_ID) => {
            let command = std::env::var("OWC_AI_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| "OWC_AI_AGENT is not set".to_owned())?;
            return plan_custom(&command, &path_env);
        }
        Some(command) => return plan_custom(command, &path_env),
        None => {}
    }

    if let Some(command) = std::env::var("OWC_AI_AGENT")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return plan_custom(&command, &path_env);
    }

    if let Ok(plan) = plan_claude(&path_env) {
        return Ok(plan);
    }
    if let Ok(plan) = plan_codex(&path_env) {
        return Ok(plan);
    }
    if let Ok(plan) = plan_antigravity(&path_env) {
        return Ok(plan);
    }
    if let Ok(plan) = plan_pi(&path_env) {
        return Ok(plan);
    }

    Err("no supported AI harness found; install Claude Code (`claude`), Codex (`codex`), Antigravity (`agy`) or Pi (`pi`) and sign in, or pass --agent <command>".into())
}

fn plan_custom(command: &str, path_env: &OsString) -> Result<LaunchPlan, String> {
    let (display_name, harness_id, _) = safe_override_label(command);
    let mut cfg = parse_acp_agent(command)
        .map_err(|_| format!("invalid agent command for '{display_name}'"))?
        .into_config();
    if let Some(resolved) = resolve_override_executable(&cfg, path_env)
        && resolved != cfg.command()
    {
        cfg = AcpAgentConfig::new(resolved)
            .args(cfg.arguments().iter().cloned())
            .envs(
                cfg.environment()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
    }
    if !cfg.environment().contains_key("PATH") {
        let path_str = path_env.to_string_lossy().into_owned();
        if !path_str.is_empty() {
            cfg = cfg.env("PATH", path_str);
        }
    }
    Ok(LaunchPlan::Acp {
        harness_id,
        display_name,
        agent: AcpAgent::new(cfg),
    })
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/' | '=')
}

pub(crate) fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let mut matched = false;
        for prefix in ["sk-ant-", "sk-proj-", "sk-", "AIza", "ghp_", "gho_"] {
            if let Some(after) = rest.strip_prefix(prefix) {
                let len = after
                    .char_indices()
                    .take_while(|&(_, c)| is_token_char(c))
                    .last()
                    .map(|(i, c)| i + c.len_utf8())
                    .unwrap_or(0);
                if len >= 8 {
                    out.push_str("[REDACTED]");
                    rest = &after[len..];
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        for key_prefix in [
            "ANTHROPIC_API_KEY=",
            "OPENAI_API_KEY=",
            "GEMINI_API_KEY=",
            "GOOGLE_API_KEY=",
            "Bearer ",
            "bearer ",
        ] {
            if let Some(after) = rest.strip_prefix(key_prefix) {
                let len = after
                    .char_indices()
                    .take_while(|&(_, c)| is_token_char(c))
                    .last()
                    .map(|(i, c)| i + c.len_utf8())
                    .unwrap_or(0);
                if len >= 4 {
                    out.push_str(key_prefix);
                    out.push_str("[REDACTED]");
                    rest = &after[len..];
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            out.push(ch);
            rest = chars.as_str();
        }
    }
    out
}

pub fn format_harness_error(text: &str, harness_id: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("authentication required")
        || lower.contains("authentication_failed")
        || lower.contains("not logged in")
        || lower.contains("unauthenticated")
        || lower.contains("login required")
        || lower.contains("invalid api key")
        || lower.contains("please run /login")
        || lower.contains("no api key found")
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
            PI_HARNESS_ID => {
                "Pi isn’t signed in. Run `pi`, type `/login`, then try again.".into()
            }
            _ => format!("AI harness requires sign-in: {}", redact_secrets(text)),
        };
    }
    redact_secrets(text)
}

pub fn format_acp_error(error: &agent_client_protocol::Error, harness_id: &str) -> String {
    let text = error.to_string();
    if i32::from(error.code) == -32000 {
        return format_harness_error("authentication required", harness_id);
    }
    format_harness_error(&text, harness_id)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write_exe(dir: &Path, name: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(name);
            fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            let path = dir.join(format!("{name}.cmd"));
            fs::write(&path, b"@echo off\r\nexit /b 0\r\n").unwrap();
        }
    }

    #[test]
    fn safe_override_label_handles_windows_extensions() {
        assert_eq!(
            safe_override_label("agy.exe acp"),
            (
                "Antigravity".to_owned(),
                ANTIGRAVITY_HARNESS_ID.to_owned(),
                false
            )
        );
        assert_eq!(
            safe_override_label("agy.cmd acp"),
            (
                "Antigravity".to_owned(),
                ANTIGRAVITY_HARNESS_ID.to_owned(),
                false
            )
        );
        assert_eq!(
            safe_override_label("claude.exe --print"),
            ("Claude Code".to_owned(), CLAUDE_HARNESS_ID.to_owned(), true)
        );
    }

    #[test]
    fn split_windows_args_preserves_backslashes_and_quoted_paths() {
        assert_eq!(
            split_windows_args(r"python3 C:\Users\priya\mock_acp.py --flag"),
            Ok(vec![
                "python3".to_owned(),
                r"C:\Users\priya\mock_acp.py".to_owned(),
                "--flag".to_owned(),
            ])
        );
        assert_eq!(
            split_windows_args(r#""C:\Program Files\Antigravity\agy.exe" acp --dir "C:\work dir""#),
            Ok(vec![
                r"C:\Program Files\Antigravity\agy.exe".to_owned(),
                "acp".to_owned(),
                "--dir".to_owned(),
                r"C:\work dir".to_owned(),
            ])
        );
        assert_eq!(
            split_windows_args(r#""C:\Program Files\Tool\bin\\" arg"#),
            Ok(vec![
                r"C:\Program Files\Tool\bin\".to_owned(),
                "arg".to_owned(),
            ])
        );
        assert_eq!(split_windows_args(r#""unclosed"#), Err(()));
    }

    #[test]
    fn detect_harnesses_in_path_finds_installed_clis_without_node_or_downloads() {
        let bin = tempfile::tempdir().unwrap();
        write_exe(bin.path(), "claude");
        write_exe(bin.path(), "codex");
        write_exe(bin.path(), "agy");
        write_exe(bin.path(), "pi");

        let found = detect_harnesses_in_path(&bin.path().as_os_str().to_os_string(), None, false);
        assert_eq!(found.len(), 4);
        assert!(found.iter().all(|h| h.available && h.detail == "Ready"));
        assert_eq!(found[0].id, CLAUDE_HARNESS_ID);
        assert_eq!(found[1].id, CODEX_HARNESS_ID);
        assert_eq!(found[2].id, ANTIGRAVITY_HARNESS_ID);
        assert_eq!(found[3].id, PI_HARNESS_ID);

        let empty = tempfile::tempdir().unwrap();
        let none = detect_harnesses_in_path(&empty.path().as_os_str().to_os_string(), None, false);
        assert_eq!(none.len(), 4);
        assert!(none.iter().all(|h| !h.available));
        assert!(none[1].detail.contains("codex"));
        assert!(!none[1].detail.contains("npx"));
    }

    #[test]
    fn custom_override_checks_executable_and_injects_hydrated_path() {
        let bin = tempfile::tempdir().unwrap();
        write_exe(bin.path(), "my-acp");
        let path_env = bin.path().as_os_str().to_os_string();

        let found = detect_harnesses_in_path(&path_env, Some("my-acp --flag"), false);
        assert!(found[0].available);

        let missing = detect_harnesses_in_path(&path_env, Some("missing-acp"), false);
        assert!(!missing[0].available);
        assert!(missing[0].detail.contains("Executable not found"));

        let LaunchPlan::Acp { agent, .. } = plan_custom("my-acp --flag", &path_env).unwrap() else {
            panic!("expected Acp plan");
        };
        #[cfg(unix)]
        let expected_exe = bin.path().join("my-acp");
        #[cfg(windows)]
        let expected_exe = bin.path().join("my-acp.cmd");
        assert_eq!(agent.config().command(), expected_exe.as_path());
        assert_eq!(agent.config().arguments(), &["--flag".to_owned()]);
        assert_eq!(
            agent.config().environment().get("PATH").map(String::as_str),
            bin.path().to_str()
        );

        let explicit = bin.path().join("my-acp");
        let explicit_cmd = format!(r#""{}" --other"#, explicit.display());
        let LaunchPlan::Acp { agent, .. } = plan_custom(&explicit_cmd, &path_env).unwrap() else {
            panic!("expected Acp plan");
        };
        assert_eq!(agent.config().command(), expected_exe.as_path());
        assert_eq!(agent.config().arguments(), &["--other".to_owned()]);
    }

    #[test]
    fn format_harness_error_redacts_secrets_in_diagnostics() {
        let msg = format_harness_error(
            "request failed with Bearer tok_secret12345 and sk-ant-api03-secretvalue999 and OPENAI_API_KEY=abc123xyz",
            CODEX_HARNESS_ID,
        );
        assert!(!msg.contains("tok_secret12345"), "{msg}");
        assert!(!msg.contains("secretvalue999"), "{msg}");
        assert!(!msg.contains("abc123xyz"), "{msg}");
        assert!(msg.contains("[REDACTED]"), "{msg}");
    }
}
