use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct CpuUsage {
    #[n(0)]
    pub elapsed_ms: u64,
    #[n(1)]
    pub cpu_ms: u64,
    #[n(2)]
    pub contributed_millicore_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct MemoryUsage {
    #[n(0)]
    pub elapsed_ms: u64,
    #[n(1)]
    pub resident_bytes: u64,
    #[n(2)]
    pub contributed_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct Usage {
    #[n(0)]
    pub cpu: Option<CpuUsage>,
    #[n(1)]
    pub memory: Option<MemoryUsage>,
    #[n(2)]
    pub stored_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[cbor(index_only)]
#[serde(rename_all = "lowercase")]
pub enum Connection {
    #[n(0)]
    Direct,
    #[n(1)]
    Mixed,
    #[n(2)]
    Relayed,
}

impl Connection {
    pub const ALL: [Self; 3] = [Self::Direct, Self::Mixed, Self::Relayed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Mixed => "mixed",
            Self::Relayed => "relayed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize)]
pub struct PeerReport {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub fleet_id: String,
    #[n(2)]
    pub published: u64,
    #[n(3)]
    pub contribution: crate::Contribution,
    #[n(4)]
    pub usage: Usage,
    #[n(5)]
    #[serde(skip)]
    pub software_version: Option<String>,
    #[n(6)]
    pub renders_pages: bool,
    #[n(7)]
    pub connection: Option<Connection>,
    #[n(8)]
    pub holds_archive: Option<bool>,
    #[n(9)]
    pub holds_index: Option<bool>,
    #[n(10)]
    pub not_ready: Vec<String>,
    #[n(11)]
    pub reliability_step: Option<u8>,
    #[n(12)]
    pub total_step: Option<u16>,
    #[n(13)]
    pub data_centre: Option<bool>,
    #[n(14)]
    pub slow_disk: Option<bool>,
    #[n(15)]
    pub displaced: Option<bool>,
    #[n(16)]
    #[cbor(default)]
    pub lock_reason: Option<crate::LockReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize)]
pub struct NetworkView {
    #[n(0)]
    pub connected_peer: String,
    #[n(1)]
    pub neighbours: bool,
    #[n(2)]
    pub catching_up: bool,
    #[n(3)]
    pub reports: Vec<PeerReport>,
    #[n(4)]
    #[serde(skip)]
    pub last_board_match: Option<u64>,
}
