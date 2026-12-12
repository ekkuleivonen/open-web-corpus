pub mod frame;
pub mod networks;
pub mod offer;
pub mod protocol;
pub mod settings_text;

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
pub use offer::{OFFER_FILE, Offer, parse_bandwidth, parse_size};
pub use protocol::{
    AccessRequestInfo, COMMAND_CALLBACK, COMMAND_CRAWL, COMMAND_FIND_LINES, COMMAND_LIST,
    COMMAND_MEMBER_APPROVE, COMMAND_MEMBER_MAKE_ADMIN, COMMAND_MEMBER_MAKE_OWNER,
    COMMAND_MEMBER_REMOVE, COMMAND_MEMBER_REMOVE_ADMIN, COMMAND_MEMBER_REQUESTS,
    COMMAND_MEMBER_STEP_DOWN, COMMAND_NETWORK_EDIT, COMMAND_NETWORK_SHOW, COMMAND_PUNCH,
    COMMAND_REACH_PEER, COMMAND_RESTART_LIST, COMMAND_SEND_DIRECT, COMMAND_SEND_MESSAGE,
    COMMAND_SQL, COMMAND_STATUS, COMMAND_STOP, COMMAND_SYNC_STATE, COMMAND_TAKE_MESSAGES,
    CaptureEvent, ControlError, CrawlArgs, CrawlReport, ErrorCode, InboxMessage, LineHolderInfo,
    LineQueryArgs, ListInfo, NetworkRecordView, NetworkSettingsInput, PROTOCOL_VERSION, PeerReach,
    QueryAnswer, RESPONSE_ACCESS_REQUESTS, RESPONSE_ANSWER, RESPONSE_ANSWER_DONE, RESPONSE_CAPTURE,
    RESPONSE_CRAWL_DONE, RESPONSE_ERROR, RESPONSE_LINES, RESPONSE_LIST, RESPONSE_MESSAGES,
    RESPONSE_NETWORK_RECORD, RESPONSE_OK, RESPONSE_STATUS, RESPONSE_STOPPED, ReliablePeerInfo,
    Request, Response, SendMessageArgs, StatusInfo, Value,
};
pub use settings_text::{format_editable_settings, parse_settings_overrides, settings_diff};

#[cfg(unix)]
pub use client::{Client, ClientError};
#[cfg(unix)]
pub use transport::{
    ControlListener, MAX_SOCKET_PATH_BYTES, RUN_DIR, SOCKET_NAME, prepare_run_dir, socket_path,
};
