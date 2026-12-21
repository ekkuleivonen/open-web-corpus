mod archive;
mod harness;
mod session;

pub use agent_client_protocol::v1::schema::{StopReason, ToolCallStatus};
pub use archive::{
    ArchiveKind, ArchiveSpec, CLAUDE_ACP_VERSION, claude_acp_spec, ensure_cached_binary,
    safe_relative_path,
};
pub use harness::{HarnessInfo, detect_harnesses, format_acp_error};
pub use session::{
    AgentSession, CrawlPolicy, SessionConfig, SessionEvent, ToolKindDecision, classify_tool,
    extract_output_text,
};
