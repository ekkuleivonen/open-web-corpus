pub mod frame;
pub mod networks;
pub mod protocol;

#[cfg(unix)]
pub mod client;
#[cfg(unix)]
pub mod transport;

pub use frame::{
    FrameError, MAX_FRAME_BYTES, MAX_REQUEST_FRAME_BYTES, read_frame, read_frame_with_limit,
    write_frame,
};
pub use networks::{
    MAIN_NETWORK, MAX_NETWORK_NAME_LEN, NETWORKS_DIR, SELECTED_NETWORK_FILE, check_legacy_layout,
    data_dir, list_networks, network_dir, resolve_data_dir, resolve_network, selected_network,
    set_selected_network, validate_network_name,
};
pub use protocol::{
    COMMAND_CALLBACK, COMMAND_CRAWL, COMMAND_FIND_LINES, COMMAND_PUNCH, COMMAND_SEND_DIRECT,
    COMMAND_SEND_MESSAGE, COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, COMMAND_TAKE_MESSAGES,
    CaptureEvent, ControlError, CrawlArgs, CrawlReport, ErrorCode, InboxMessage, LineHolderInfo,
    LineQueryArgs, PROTOCOL_VERSION, PeerReach, QueryAnswer, RESPONSE_ANSWER, RESPONSE_ANSWER_DONE,
    RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE, RESPONSE_ERROR, RESPONSE_LINES, RESPONSE_MESSAGES,
    RESPONSE_OK, RESPONSE_STATUS, RESPONSE_STOPPED, Request, Response, SendMessageArgs, StatusInfo,
    Value,
};

#[cfg(unix)]
pub use client::{Client, ClientError};
#[cfg(unix)]
pub use transport::{
    ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, SOCKET_NAME, prepare_run_dir, socket_path,
};
