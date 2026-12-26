use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

use crate::Contribution;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub enum Icon {
    #[n(0)]
    Laptop,
    #[n(1)]
    Desktop,
    #[n(2)]
    Server,
    #[n(3)]
    #[serde(rename = "Cloud VM")]
    CloudVm,
    #[default]
    #[n(4)]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub icon: Icon,
}

impl Profile {
    pub fn valid(&self) -> bool {
        self.name.is_empty() || crate::check_network_name(&self.name).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Amounts {
    #[n(0)]
    pub cpu_millicores: Option<u64>,
    #[n(1)]
    pub memory_bytes: Option<u64>,
    #[n(2)]
    pub disk_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub enum Limit {
    #[n(0)]
    Keep,
    #[n(1)]
    Recommended,
    #[n(2)]
    At(#[n(0)] u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Operation {
    #[n(0)]
    Inspect,
    #[n(1)]
    Rename(#[n(0)] Profile),
    #[n(2)]
    Edit {
        #[n(0)]
        cpu_millicores: Limit,
        #[n(1)]
        memory_bytes: Limit,
        #[n(2)]
        disk_bytes: Limit,
    },
    #[n(3)]
    Leave,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handover {
    #[n(0)]
    pub without_copy: u64,
    #[n(1)]
    pub without_copy_sites: Vec<String>,
    #[n(2)]
    pub one_copy: u64,
    #[n(3)]
    pub one_copy_sites: Vec<String>,
    #[n(4)]
    pub waiting: u64,
    #[n(5)]
    pub alone: bool,
    #[n(6)]
    #[cbor(default)]
    #[serde(default)]
    pub unreachable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    #[n(0)]
    pub peer_id: String,
    #[n(1)]
    pub version: String,
    #[n(2)]
    pub profile: Profile,
    #[n(3)]
    pub capacity: Amounts,
    #[n(4)]
    pub available: Amounts,
    #[n(5)]
    pub limits: Option<Amounts>,
    #[n(6)]
    pub recommended: Contribution,
    #[n(7)]
    pub contribution: Contribution,
    #[n(8)]
    pub active_crawls: u32,
    #[n(9)]
    pub patterns: Vec<String>,
    #[n(10)]
    pub logs: Option<Vec<String>>,
    #[n(11)]
    pub stored_bytes: u64,
    #[n(12)]
    pub sites_held: Option<u64>,
    #[n(13)]
    pub handover: Option<Handover>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub enum Reply {
    #[n(0)]
    Details(#[n(0)] Box<Details>),
    #[n(1)]
    Unreachable,
    #[n(2)]
    Rejected,
    #[n(3)]
    Failed(#[n(0)] String),
    #[n(4)]
    UnsupportedProtocol,
    #[n(5)]
    Deleting(#[n(0)] Box<Handover>, #[n(1)] bool),
    #[n(6)]
    Unconfirmed(#[n(0)] Box<Handover>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum HandoverRequest {
    #[n(0)]
    Progress,
    #[n(1)]
    Delete,
    #[n(2)]
    Discard,
    #[n(3)]
    Move,
}
