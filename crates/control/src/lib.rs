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
    MAIN_NETWORK, MAX_NETWORK_NAME_LEN, NETWORKS_DIR, SELECTED_NETWORK_FILE, data_dir,
    list_networks, network_dir, resolve_data_dir, resolve_network, selected_network,
    set_selected_network, validate_network_name,
};
pub use protocol::{
    COMMAND_CRAWL, COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, CaptureEvent, ControlError,
    CrawlArgs, CrawlReport, ErrorCode, PROTOCOL_VERSION, QueryAnswer, RESPONSE_ANSWER,
    RESPONSE_ANSWER_DONE, RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE, RESPONSE_ERROR, RESPONSE_STATUS,
    RESPONSE_STOPPED, Request, Response, StatusInfo, Value,
};

#[cfg(unix)]
pub use client::{Client, ClientError};
#[cfg(unix)]
pub use transport::{
    ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, SOCKET_NAME, prepare_run_dir, socket_path,
};
