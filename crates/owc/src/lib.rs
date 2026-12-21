pub mod ai;
mod browser;
mod contribution;
pub use contribution::Limits;
pub mod daemon;
mod discovery;
pub mod display;
mod doctor;
pub mod format;
pub mod mcp;
pub mod network;
pub mod query;
mod replication;

#[cfg(test)]
#[path = "../../parse_program.rs"]
mod parse_program;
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
