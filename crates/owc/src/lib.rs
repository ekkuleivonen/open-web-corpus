mod browser;
mod contribution;
pub use contribution::Limits;
pub mod daemon;
mod data_centre;
mod discovery;
pub mod display;
mod doctor;
pub mod format;
pub mod mcp;
pub mod moving;
pub mod network;
pub mod query;
mod release;
mod running_peer;
pub use running_peer::fleet::is_removed_on_disk;

#[cfg(test)]
#[path = "../../query_cases.rs"]
mod query_cases;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
