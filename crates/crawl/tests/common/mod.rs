#![allow(dead_code)]

use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use owc_crawl::{CrawlRequest, Pattern, Report, crawl};
use owc_fetcher::{AddressCheck, Fetcher, Limits, Lookup, Pace};
use owc_store::{Part, Store, Stored};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use url::Url;

pub struct TestServer {
    child: Child,
    pub main: u16,
    pub control: u16,
    log: PathBuf,
}

impl TestServer {
    pub async fn start() -> TestServer {
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let log = root.join("target/test-server").join(format!(
            "crawl-{}-{}.jsonl",
            std::process::id(),
            STARTED.fetch_add(1, Ordering::SeqCst)
        ));
        let mut child = Command::new("python3")
            .args(["-m", "testserver", "--port", "0", "--control-port", "0"])
            .args(["--canary-port", "0", "--no-replay", "--log"])
            .arg(&log)
            .current_dir(&root)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("python3 runs the test server");
        let stdout = child.stdout.take().unwrap();
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).await.unwrap();
        let port = |label: &str| -> u16 {
            let after = line.split(&format!("{label} ")).nth(1).expect(&line);
            let address = after.split([',', ' ']).next().unwrap();
            address.rsplit(':').next().unwrap().parse().unwrap()
        };
        TestServer {
            main: port("main"),
            control: port("control"),
            child,
            log,
        }
    }

    pub fn pattern(&self, text: &str) -> String {
        let (host, path) = text.split_once('/').unwrap_or((text, ""));
        format!("http://{host}:{}/{path}", self.main)
    }

    pub fn url(&self, host_and_path: &str) -> Url {
        let (host, path) = host_and_path.split_once('/').unwrap_or((host_and_path, ""));
        Url::parse(&format!("http://{host}:{}/{path}", self.main)).unwrap()
    }

    async fn control_get(&self, target: &str) -> String {
        reqwest::get(format!("http://127.0.0.1:{}{target}", self.control))
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    pub async fn log(&self) -> Vec<Value> {
        self.control_get("/log")
            .await
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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

    pub fn fetcher(&self) -> Fetcher<TestLookup, OnlyThis> {
        Fetcher::with(
            TestLookup,
            OnlyThis(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.main)),
            Limits::default(),
            fast_pace(),
        )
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
        crawl(&self.fetcher(), &mut peer.store, &data, &request, |_| {}).await
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.log);
    }
}

pub fn fast_pace() -> Pace {
    Pace {
        interval: Duration::from_millis(1),
        longest_wait: Duration::from_secs(2),
    }
}

pub struct TestLookup;

impl Lookup for TestLookup {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        if name.ends_with(".test") || name == "small.co.uk" || name.ends_with(".small.co.uk") {
            Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)])
        } else {
            Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
        }
    }
}

pub struct OnlyThis(pub SocketAddr);

impl AddressCheck for OnlyThis {
    fn allows(&self, address: SocketAddr) -> bool {
        address == self.0
    }
}

pub struct Peer {
    pub data: tempfile::TempDir,
    pub store: Store,
}

impl Peer {
    pub fn new() -> Peer {
        let data = tempfile::tempdir().unwrap();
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
