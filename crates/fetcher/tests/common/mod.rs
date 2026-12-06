#![allow(dead_code)]

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use owc_fetcher::{AddressCheck, Capture, Fetcher, Limits, Lookup, Pace};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use url::Url;

pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

pub struct TestServer {
    child: Child,
    pub main: u16,
    pub control: u16,
    pub canary: u16,
    log: PathBuf,
}

impl TestServer {
    pub async fn start() -> TestServer {
        TestServer::start_with(&["--no-replay"]).await
    }

    pub async fn start_with(arguments: &[&str]) -> TestServer {
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let log = root.join("target/test-server").join(format!(
            "fetcher-{}-{}.jsonl",
            std::process::id(),
            STARTED.fetch_add(1, Ordering::SeqCst)
        ));
        let mut child = Command::new("python3")
            .args(["-m", "testserver", "--port", "0", "--control-port", "0"])
            .args(["--canary-port", "0", "--log"])
            .arg(&log)
            .args(arguments)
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
            canary: port("canary"),
            child,
            log,
        }
    }

    pub fn url(&self, host: &str, path: &str) -> Url {
        Url::parse(&format!("http://{host}:{}{path}", self.main)).unwrap()
    }

    pub fn address(&self) -> SocketAddr {
        SocketAddr::new(LOOPBACK, self.main)
    }

    pub async fn log(&self) -> Vec<Value> {
        let text = reqwest::get(format!("http://127.0.0.1:{}/log", self.control))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub async fn hosts(&self) -> Value {
        reqwest::get(format!("http://127.0.0.1:{}/hosts", self.control))
            .await
            .unwrap()
            .text()
            .await
            .map(|text| serde_json::from_str(&text).unwrap())
            .unwrap()
    }

    pub fn fetcher(&self) -> Fetcher<TestLookup, OnlyThis> {
        self.fetcher_with(Limits::default())
    }

    pub fn fetcher_with(&self, limits: Limits) -> Fetcher<TestLookup, OnlyThis> {
        Fetcher::with(
            TestLookup::new(),
            OnlyThis(self.address()),
            limits,
            fast_pace(),
        )
    }

    pub async fn fetch(&self, host: &str, path: &str) -> Capture {
        self.fetcher().fetch(&self.url(host, path)).await
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.log);
    }
}

pub fn short_limits() -> Limits {
    Limits {
        max_document_bytes: 10 * 1024 * 1024,
        connect: Duration::from_secs(1),
        response: Duration::from_secs(2),
    }
}

pub fn fast_pace() -> Pace {
    Pace {
        interval: Duration::from_millis(1),
        longest_wait: Duration::from_secs(2),
    }
}

pub struct TestLookup {
    names: HashMap<String, Vec<IpAddr>>,
}

impl TestLookup {
    pub fn new() -> TestLookup {
        TestLookup {
            names: HashMap::from([(
                "localhost".to_owned(),
                vec![LOOPBACK, IpAddr::V6(Ipv6Addr::LOCALHOST)],
            )]),
        }
    }

    pub fn and(mut self, name: &str, addresses: &[IpAddr]) -> TestLookup {
        self.names.insert(name.to_owned(), addresses.to_vec());
        self
    }
}

fn is_test_name(name: &str) -> bool {
    name.ends_with(".test") || name == "small.co.uk" || name.ends_with(".small.co.uk")
}

impl Lookup for TestLookup {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        let addresses = match self.names.get(name) {
            Some(addresses) => addresses.clone(),
            None if is_test_name(name) => vec![LOOPBACK],
            None => return Err(io::Error::new(io::ErrorKind::NotFound, name.to_owned())),
        };
        Ok(addresses
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect())
    }
}

pub struct OnlyThis(pub SocketAddr);

impl AddressCheck for OnlyThis {
    fn allows(&self, address: SocketAddr) -> bool {
        address == self.0
    }
}

pub fn hrefs(document: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(document);
    text.split("href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}
