pub mod frame;
pub mod protocol;

#[cfg(unix)]
pub mod client;
#[cfg(unix)]
pub mod transport;

pub use frame::{FrameError, MAX_FRAME_BYTES, read_frame, write_frame};
pub use protocol::{
    COMMAND_CRAWL, COMMAND_STATUS, COMMAND_STOP, CaptureEvent, ControlError, CrawlArgs,
    CrawlReport, ErrorCode, PROTOCOL_VERSION, PeerReach, RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE,
    RESPONSE_ERROR, RESPONSE_STATUS, RESPONSE_STOPPED, Request, Response, StatusInfo,
};

#[cfg(unix)]
pub use client::{Client, ClientError};
#[cfg(unix)]
pub use transport::{
    ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, SOCKET_NAME, prepare_run_dir, socket_path,
};
