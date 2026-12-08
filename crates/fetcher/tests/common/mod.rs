#![allow(dead_code)]

#[path = "../../../test_server.rs"]
mod test_server;

use std::time::Duration;

use owc_fetcher::{Capture, Limits};
pub use test_server::*;
use url::Url;

impl TestServer {
    pub fn url(&self, host: &str, path: &str) -> Url {
        Url::parse(&format!("http://{host}:{}{path}", self.main)).unwrap()
    }

    pub async fn fetch(&self, host: &str, path: &str) -> Capture {
        self.fetcher().fetch(&self.url(host, path)).await
    }
}

pub fn short_limits() -> Limits {
    Limits {
        max_document_bytes: 10 * 1024 * 1024,
        connect: Duration::from_secs(1),
        response: Duration::from_secs(2),
    }
}

pub fn hrefs(document: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(document);
    text.split("href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}
