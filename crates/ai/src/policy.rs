use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub const OWC_MCP_SERVER_NAME: &str = "owc";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPolicy {
    AllowAll,
    DenyAll,
    AskUser,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub tool_policies: BTreeMap<String, ToolPolicy>,
    pub default_policy: ToolPolicy,
}

impl McpServerSpec {
    pub fn new(name: impl Into<String>, command: PathBuf, args: Vec<String>) -> Self {
        Self {
            name: name.into(),
            command,
            args,
            tool_policies: BTreeMap::new(),
            default_policy: ToolPolicy::DenyAll,
        }
    }

    pub fn owc(
        owc_exe: PathBuf,
        mcp_args: Vec<String>,
        crawl_policy: ToolPolicy,
        view_policy: ToolPolicy,
    ) -> Self {
        Self::new(OWC_MCP_SERVER_NAME, owc_exe, mcp_args)
            .with_tool_policy("sql", ToolPolicy::AllowAll)
            .with_tool_policy("status", ToolPolicy::AllowAll)
            .with_tool_policy("visualize", ToolPolicy::AllowAll)
            .with_tool_policy("crawl", crawl_policy)
            .with_tool_policy("save_view", view_policy)
            .with_tool_policy("delete_view", view_policy)
    }

    pub fn with_tool_policy(mut self, tool: impl Into<String>, policy: ToolPolicy) -> Self {
        self.tool_policies.insert(tool.into(), policy);
        self
    }

    pub fn with_default_policy(mut self, policy: ToolPolicy) -> Self {
        self.default_policy = policy;
        self
    }

    pub fn policy_for_tool(&self, tool: &str) -> ToolPolicy {
        self.tool_policies
            .get(tool)
            .copied()
            .unwrap_or(self.default_policy)
    }

    pub fn allows_tool_name(&self, tool: &str) -> bool {
        if tool.is_empty() || tool.chars().any(char::is_whitespace) || tool.contains("__") {
            return false;
        }
        self.tool_policies.contains_key(tool) || self.default_policy != ToolPolicy::DenyAll
    }

    pub fn enabled_tools(&self) -> Vec<&str> {
        self.tool_policies
            .iter()
            .filter(|(_, policy)| **policy != ToolPolicy::DenyAll)
            .map(|(name, _)| name.as_str())
            .collect()
    }

    pub fn prompted_tools(&self) -> Vec<&str> {
        self.tool_policies
            .iter()
            .filter(|(_, policy)| **policy != ToolPolicy::AllowAll)
            .map(|(name, _)| name.as_str())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarnessCapabilities {
    pub web_search: ToolPolicy,
    pub shell: ToolPolicy,
    pub file_read: ToolPolicy,
    pub file_write: ToolPolicy,
}

impl Default for HarnessCapabilities {
    fn default() -> Self {
        Self {
            web_search: ToolPolicy::DenyAll,
            shell: ToolPolicy::DenyAll,
            file_read: ToolPolicy::DenyAll,
            file_write: ToolPolicy::DenyAll,
        }
    }
}

impl HarnessCapabilities {
    pub fn claude_tools_arg(&self) -> String {
        let mut tools: Vec<&str> = Vec::new();
        if self.web_search != ToolPolicy::DenyAll {
            tools.extend(["WebSearch", "WebFetch"]);
        }
        if self.shell != ToolPolicy::DenyAll {
            tools.push("Bash");
        }
        if self.file_read != ToolPolicy::DenyAll {
            tools.extend(["Read", "Glob", "Grep"]);
        }
        if self.file_write != ToolPolicy::DenyAll {
            tools.extend(["Edit", "Write", "NotebookEdit"]);
        }
        tools.join(",")
    }

    pub fn policy_for_builtin_tool(&self, name: &str) -> Option<ToolPolicy> {
        match name {
            "WebSearch" | "WebFetch" | "web_search" | "web_fetch" => Some(self.web_search),
            "Bash" | "bash" | "shell" | "shell_tool" | "exec_command" => Some(self.shell),
            "Read" | "Glob" | "Grep" => Some(self.file_read),
            "Edit" | "Write" | "NotebookEdit" => Some(self.file_write),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPolicy {
    pub mcp_servers: Vec<McpServerSpec>,
    pub harness_capabilities: HarnessCapabilities,
}

impl SessionPolicy {
    pub fn new(mcp_servers: Vec<McpServerSpec>) -> Self {
        Self {
            mcp_servers,
            harness_capabilities: HarnessCapabilities::default(),
        }
    }

    pub fn owc(
        owc_exe: PathBuf,
        mcp_args: Vec<String>,
        crawl_policy: ToolPolicy,
        view_policy: ToolPolicy,
    ) -> Self {
        Self::new(vec![McpServerSpec::owc(
            owc_exe,
            mcp_args,
            crawl_policy,
            view_policy,
        )])
    }

    pub fn sql_fix(owc_exe: PathBuf, mcp_args: Vec<String>) -> Self {
        Self::new(vec![
            McpServerSpec::new(OWC_MCP_SERVER_NAME, owc_exe, mcp_args)
                .with_tool_policy("sql", ToolPolicy::AllowAll),
        ])
    }

    pub fn view_author(owc_exe: PathBuf, mcp_args: Vec<String>) -> Self {
        Self::new(vec![
            McpServerSpec::new(OWC_MCP_SERVER_NAME, owc_exe, mcp_args)
                .with_tool_policy("sql", ToolPolicy::AllowAll)
                .with_tool_policy("save_view", ToolPolicy::AskUser),
        ])
    }

    pub fn with_harness_capabilities(mut self, capabilities: HarnessCapabilities) -> Self {
        self.harness_capabilities = capabilities;
        self
    }

    pub fn find_mcp_server(&self, name: &str) -> Option<&McpServerSpec> {
        self.mcp_servers.iter().find(|server| server.name == name)
    }

    pub fn qualify_mcp_tool(server: &str, tool: &str) -> String {
        format!("mcp__{server}__{tool}")
    }

    pub fn normalize_tool_name(&self, name: &str) -> String {
        let trimmed = name.trim();
        for server in &self.mcp_servers {
            let s = server.name.as_str();
            let prefixes = [
                format!("mcp__{s}__"),
                format!("mcp_{s}_"),
                format!("mcp:{s}:"),
                format!("mcp/{s}/"),
                format!("{s}__"),
                format!("{s}/"),
                format!("{s}:"),
                format!("{s}."),
            ];
            for prefix in &prefixes {
                if let Some(tool) = trimmed.strip_prefix(prefix.as_str())
                    && server.allows_tool_name(tool)
                {
                    return Self::qualify_mcp_tool(s, tool);
                }
            }
        }
        trimmed.to_owned()
    }

    pub fn resolve_tool_name(
        &self,
        name: Option<&str>,
        meta: Option<&Map<String, Value>>,
    ) -> Option<String> {
        if let Some(raw) = name.map(str::trim).filter(|n| !n.is_empty()) {
            if let Some(server_name) = meta.and_then(meta_mcp_server) {
                let normalized = self.normalize_tool_name(raw);
                if normalized.starts_with("mcp__") {
                    return Some(normalized);
                }
                return Some(Self::qualify_mcp_tool(server_name, raw));
            }
            return Some(self.normalize_tool_name(raw));
        }
        let cc_name = meta
            .and_then(|m| m.get("claudeCode"))
            .and_then(|cc| cc.get("toolName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())?;
        if let Some(server_name) = meta.and_then(meta_mcp_server) {
            let normalized = self.normalize_tool_name(cc_name);
            if normalized.starts_with("mcp__") {
                return Some(normalized);
            }
            return Some(Self::qualify_mcp_tool(server_name, cc_name));
        }
        Some(self.normalize_tool_name(cc_name))
    }

    pub fn parse_mcp_tool<'a>(
        &self,
        normalized_name: &'a str,
    ) -> Option<(&McpServerSpec, &'a str)> {
        let rest = normalized_name.strip_prefix("mcp__")?;
        let (server_name, tool) = rest.split_once("__")?;
        let server = self.find_mcp_server(server_name)?;
        if !server.allows_tool_name(tool) {
            return None;
        }
        Some((server, tool))
    }

    pub fn policy_for_mcp_tool(&self, server: &str, tool: &str) -> ToolPolicy {
        self.find_mcp_server(server)
            .filter(|spec| spec.allows_tool_name(tool))
            .map(|spec| spec.policy_for_tool(tool))
            .unwrap_or(ToolPolicy::DenyAll)
    }

    pub fn evaluate_tool(&self, name: &str) -> ToolPolicy {
        let normalized = self.normalize_tool_name(name);
        if let Some((server, tool)) = self.parse_mcp_tool(&normalized) {
            return server.policy_for_tool(tool);
        }
        if let Some(policy) = self
            .harness_capabilities
            .policy_for_builtin_tool(&normalized)
        {
            return policy;
        }
        ToolPolicy::DenyAll
    }
}

fn meta_mcp_server(meta: &Map<String, Value>) -> Option<&str> {
    let direct = meta
        .get("mcpServer")
        .or_else(|| meta.get("mcp_server"))
        .or_else(|| meta.get("server"))
        .or_else(|| meta.get("serverName"))
        .or_else(|| meta.get("server_name"))
        .and_then(Value::as_str);
    if direct.is_some() {
        return direct;
    }
    meta.get("mcp")
        .and_then(|mcp| {
            mcp.get("server")
                .or_else(|| mcp.get("serverName"))
                .or_else(|| mcp.get("server_name"))
        })
        .and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owc_policy(crawl: ToolPolicy, views: ToolPolicy) -> SessionPolicy {
        SessionPolicy::owc(PathBuf::from("/bin/owc"), vec!["mcp".into()], crawl, views)
    }

    #[test]
    fn normalize_and_evaluate_handle_owc_variants_and_reject_spoofing() {
        let policy = owc_policy(ToolPolicy::AskUser, ToolPolicy::AskUser);
        for variant in [
            "mcp__owc__sql",
            "mcp_owc_sql",
            "mcp:owc:sql",
            "mcp/owc/sql",
            "owc__sql",
            "owc/sql",
            "owc:sql",
            "owc.sql",
        ] {
            assert_eq!(policy.normalize_tool_name(variant), "mcp__owc__sql");
            assert_eq!(policy.evaluate_tool(variant), ToolPolicy::AllowAll);
        }
        for name in ["mcp__owc__status", "mcp__owc__visualize"] {
            assert_eq!(policy.evaluate_tool(name), ToolPolicy::AllowAll);
        }
        for variant in [
            "mcp__owc__save_view",
            "mcp_owc_save_view",
            "mcp:owc:save_view",
            "mcp/owc/save_view",
            "owc__save_view",
            "owc/save_view",
            "owc:save_view",
            "owc.save_view",
        ] {
            assert_eq!(policy.normalize_tool_name(variant), "mcp__owc__save_view");
            assert_eq!(policy.evaluate_tool(variant), ToolPolicy::AskUser);
        }
        for rejected in [
            "",
            "sql",
            "save_view",
            "delete_view",
            "owc: sql",
            "Bash",
            "mcp__other__sql",
            "mcp__owc__other__status",
            "mcp__owc__unknown",
        ] {
            assert_eq!(
                policy.evaluate_tool(rejected),
                ToolPolicy::DenyAll,
                "expected DenyAll for {rejected:?}"
            );
        }
    }

    #[test]
    fn resolve_tool_name_qualifies_bare_names_from_configured_server_meta() {
        let policy = owc_policy(ToolPolicy::AskUser, ToolPolicy::AskUser);
        let mut owc_meta = Map::new();
        owc_meta.insert("mcpServer".into(), Value::String("owc".into()));
        assert_eq!(
            policy
                .resolve_tool_name(Some("save_view"), Some(&owc_meta))
                .as_deref(),
            Some("mcp__owc__save_view")
        );
        assert_eq!(
            policy
                .resolve_tool_name(Some("delete_view"), Some(&owc_meta))
                .as_deref(),
            Some("mcp__owc__delete_view")
        );
        assert_eq!(
            policy.resolve_tool_name(Some("save_view"), None).as_deref(),
            Some("save_view")
        );

        let mut foreign_meta = Map::new();
        foreign_meta.insert("mcpServer".into(), Value::String("other".into()));
        assert_eq!(
            policy
                .resolve_tool_name(Some("sql"), Some(&foreign_meta))
                .as_deref(),
            Some("mcp__other__sql")
        );

        let shell_enabled = policy.with_harness_capabilities(HarnessCapabilities {
            shell: ToolPolicy::AllowAll,
            web_search: ToolPolicy::AllowAll,
            ..HarnessCapabilities::default()
        });
        let spoofed_shell = shell_enabled
            .resolve_tool_name(Some("shell"), Some(&foreign_meta))
            .unwrap();
        assert_eq!(spoofed_shell, "mcp__other__shell");
        assert_eq!(
            shell_enabled.evaluate_tool(&spoofed_shell),
            ToolPolicy::DenyAll
        );
        let spoofed_search = shell_enabled
            .resolve_tool_name(Some("web_search"), Some(&foreign_meta))
            .unwrap();
        assert_eq!(spoofed_search, "mcp__other__web_search");
        assert_eq!(
            shell_enabled.evaluate_tool(&spoofed_search),
            ToolPolicy::DenyAll
        );
    }

    #[test]
    fn policy_gates_crawl_views_custom_servers_and_harness_capabilities() {
        let custom = McpServerSpec::new("extra", PathBuf::from("/bin/extra"), vec![])
            .with_tool_policy("ping", ToolPolicy::AllowAll)
            .with_tool_policy("mutate", ToolPolicy::AskUser);
        let policy = SessionPolicy::new(vec![
            McpServerSpec::owc(
                PathBuf::from("/bin/owc"),
                vec!["mcp".into()],
                ToolPolicy::DenyAll,
                ToolPolicy::AllowAll,
            ),
            custom,
        ])
        .with_harness_capabilities(HarnessCapabilities {
            web_search: ToolPolicy::AskUser,
            shell: ToolPolicy::DenyAll,
            file_read: ToolPolicy::AllowAll,
            file_write: ToolPolicy::DenyAll,
        });

        assert_eq!(policy.evaluate_tool("mcp__owc__sql"), ToolPolicy::AllowAll);
        assert_eq!(policy.evaluate_tool("mcp__owc__crawl"), ToolPolicy::DenyAll);
        assert_eq!(
            policy.evaluate_tool("mcp__owc__save_view"),
            ToolPolicy::AllowAll
        );
        assert_eq!(
            policy.evaluate_tool("mcp__extra__ping"),
            ToolPolicy::AllowAll
        );
        assert_eq!(policy.evaluate_tool("extra/mutate"), ToolPolicy::AskUser);
        assert_eq!(
            policy.evaluate_tool("mcp__extra__other"),
            ToolPolicy::DenyAll
        );
        assert_eq!(policy.evaluate_tool("WebSearch"), ToolPolicy::AskUser);
        assert_eq!(policy.evaluate_tool("Read"), ToolPolicy::AllowAll);
        assert_eq!(policy.evaluate_tool("Bash"), ToolPolicy::DenyAll);
        assert_eq!(policy.evaluate_tool("Edit"), ToolPolicy::DenyAll);
        assert_eq!(
            policy.harness_capabilities.claude_tools_arg(),
            "WebSearch,WebFetch,Read,Glob,Grep"
        );
    }
}
