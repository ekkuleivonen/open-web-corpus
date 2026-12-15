use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct Point {
    #[n(0)]
    pub url: String,
    #[n(1)]
    #[serde(rename = "visit")]
    pub capture: Option<(i64, [u8; 32])>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub enum Selection {
    #[n(0)]
    Site(#[n(0)] String),
    #[n(1)]
    Url(#[n(0)] String),
    #[n(2)]
    Range(#[n(0)] Point, #[n(1)] Point),
    #[n(3)]
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct Candidate {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub version: String,
    #[n(2)]
    pub first: Point,
    #[n(3)]
    pub last: Point,
    #[n(4)]
    #[serde(rename = "visits")]
    pub captures: u64,
    #[n(5)]
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct View {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub version: String,
    #[n(2)]
    pub committed: u64,
    #[n(3)]
    pub parsed: u64,
    #[n(4)]
    pub holders: Vec<String>,
    #[n(5)]
    pub available: Vec<String>,
    #[n(6)]
    pub parts: Vec<Candidate>,
    #[n(7)]
    pub missing_branch: bool,
    #[n(8)]
    pub unchecked: Vec<String>,
    #[n(9)]
    pub stale: Vec<String>,
    #[n(10)]
    pub limited: bool,
    #[n(11)]
    pub sealed: Option<Sealed>,
    #[n(12)]
    pub partial: Option<std::collections::BTreeMap<String, Vec<String>>>,
    #[n(13)]
    pub reachable: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct Sealed {
    #[n(0)]
    pub version: String,
    #[n(1)]
    pub captures: u64,
    #[n(2)]
    pub holders: Vec<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct Plan {
    #[n(0)]
    pub views: Vec<View>,
    #[n(1)]
    pub indexes: Vec<String>,
    #[n(2)]
    pub incomplete: bool,
    #[n(3)]
    pub limited: bool,
}
