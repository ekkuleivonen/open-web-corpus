#![allow(dead_code)]

#[path = "../../../test_peer.rs"]
pub mod test_peer;

#[path = "../../../test_server.rs"]
mod test_server;

#[path = "../../../parse_program.rs"]
mod parse_program;

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use owc_crawl::{CrawlRequest, Pattern, Report, crawl};
use owc_parse::ParseLimits;
use owc_store::{Part, Store, Stored};
pub use parse_program::parse_program;
use serde_json::Value;
pub use test_server::*;
use url::Url;

impl TestServer {
    pub fn pattern(&self, text: &str) -> String {
        let (host, path) = text.split_once('/').unwrap_or((text, ""));
        format!("http://{host}:{}/{path}", self.main)
    }

    pub fn url(&self, host_and_path: &str) -> Url {
        let (host, path) = host_and_path.split_once('/').unwrap_or((host_and_path, ""));
        Url::parse(&format!("http://{host}:{}/{path}", self.main)).unwrap()
    }

    pub async fn expected(&self, pattern: &str, from: Option<&str>) -> Value {
        let mut target = format!(
            "/expected?pattern={pattern}&port={}&fingerprints=1",
            self.main
        );
        if let Some(from) = from {
            target.push_str(&format!("&from={from}"));
        }
        serde_json::from_str(&self.control_get(&target).await).unwrap()
    }

    pub async fn crawl(
        &self,
        peer: &mut Peer,
        pattern: &str,
        from: Option<&str>,
        limit: u64,
    ) -> io::Result<Report> {
        let request = CrawlRequest {
            pattern: Pattern::parse(&self.pattern(pattern)).unwrap(),
            from: from.map(|from| self.url(from)),
            limit,
        };
        let data = peer.data.path().to_owned();
        let program = parse_program(ParseLimits::default());
        crawl(
            &self.fetcher(),
            &mut peer.store,
            &data,
            &request,
            &program,
            |_| {},
        )
        .await
    }
}

pub struct Peer {
    pub data: tempfile::TempDir,
    pub store: Store,
}

impl Peer {
    pub fn new() -> Peer {
        let data = test_peer::folder().unwrap();
        let store = Store::open(data.path()).unwrap();
        Peer { data, store }
    }

    pub fn stored(&self, site: &str) -> Vec<Stored> {
        self.store.captures(&Part::whole_site(site)).unwrap()
    }
}

pub fn stored(data: &Path, site: &str) -> Vec<Stored> {
    let store = Store::open(data).unwrap();
    store.captures(&Part::whole_site(site)).unwrap()
}

pub fn addresses(value: &Value) -> BTreeSet<String> {
    value["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|address| address.as_str().unwrap().to_owned())
        .collect()
}
