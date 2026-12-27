mod data;
pub mod fleet;
pub mod frame;
pub mod protocol;
pub mod reports;

#[cfg(unix)]
pub mod client;
#[cfg(unix)]
pub mod remote;
#[cfg(unix)]
pub mod service;
#[cfg(unix)]
pub mod transport;

#[cfg(unix)]
pub use data::suggested_network_name;
pub use data::{
    MAX_INVITATION, MAX_INVITATION_INPUT, check_network_name, data_dir, default_data_dir,
    is_default_data_dir, peer_dir, resolve_data_dir,
};
pub use frame::{
    FrameError, MAX_FRAME_BYTES, MAX_REQUEST_FRAME_BYTES, read_frame, read_frame_with_limit,
    write_frame,
};
pub use protocol::{
    BrowserCheck, COMMAND_BROWSER_REINSTALL, COMMAND_BROWSER_SANDBOX, COMMAND_CRAWL,
    COMMAND_DELETE_VIEW, COMMAND_DOCTOR, COMMAND_INVITE, COMMAND_LIST_VIEWS, COMMAND_LOGS,
    COMMAND_QUERY, COMMAND_SAVE_VIEW, COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, CaptureCoverage,
    CaptureEvent, ChunkHealth, Contribution, ControlError, CrawlArgs, CrawlReport, CrawlState,
    CrawlStatus, DeleteViewRequest, DoctorReport, ErrorCode, FetchMemory, LOG_LEVELS, LockReason,
    LogEntry, MAX_LOG_ENTRIES, MoveStatus, PROTOCOL_VERSION, PeerLock, Problem, QueryAnswer,
    QueryHit, QueryMode, QueryReply, QueryStatus, RESPONSE_ANSWER, RESPONSE_ANSWER_DONE,
    RESPONSE_BROWSER_REINSTALL, RESPONSE_BROWSER_SANDBOX, RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE,
    RESPONSE_ERROR, RESPONSE_QUERY, RESPONSE_STATUS, RESPONSE_STOPPED, RESPONSE_VIEW,
    RESPONSE_VIEWS, RESPONSE_VIEWS_DELETED, RecentLogs, Request, Response, SaveViewRequest,
    SealedFile, StatusInfo, TimeOn, Uptime, Value, ViewColumn, ViewInfo,
};

#[cfg(unix)]
pub use client::{Client, ClientError, StartedCrawl};
#[cfg(unix)]
pub use transport::{
    ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, SOCKET_NAME, check_socket_path,
    prepare_run_dir, socket_path,
};
