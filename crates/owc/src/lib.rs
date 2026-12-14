pub mod daemon;
mod discovery;
pub mod format;
pub mod network;
mod offer;
mod replication;
pub use replication::verify_archives;

#[cfg(test)]
#[path = "../../parse_program.rs"]
mod parse_program;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
