mod archive;
mod harness;
mod instructions;
mod session;

pub use agent_client_protocol::v1::schema::{StopReason, ToolCallStatus};
pub use archive::{
    ArchiveKind, ArchiveSpec, CLAUDE_ACP_VERSION, claude_acp_spec, ensure_cached_binary,
    safe_relative_path,
};
pub use harness::{
    CLAUDE_HARNESS_ID, HarnessInfo, OVERRIDE_HARNESS_ID, detect_harnesses, format_acp_error,
};
pub use instructions::{
    SCHEMA_MD, SCHEMA_RESOURCE_URI, ai_instructions, mcp_instructions, schema_tables,
};
pub use session::{
    AgentSession, CrawlPolicy, SessionConfig, SessionEvent, ToolKindDecision, classify_tool,
    extract_output_text,
};
