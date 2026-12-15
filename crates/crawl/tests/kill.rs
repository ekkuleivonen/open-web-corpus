mod common;

use libtest_mimic::{Arguments, Trial};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{OnlyThis, TestLookup, TestServer, addresses, parse_program, stored};
use owc_crawl::file::{CrawlFile, State};
use owc_crawl::{CEILING, CrawlRequest, Pattern, crawl};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::ParseLimits;
use owc_store::Store;

const PATTERN: &str = "*.small.co.uk/*";
const RUNS: usize = 60;

fn keep_crawling(data: &Path, port: u16) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let resuming = CrawlFile::all(data)
            .unwrap()
            .iter()
            .any(|file| file.state == State::Running);
        println!("{}", if resuming { "carrying on" } else { "starting" });
        let fetcher = Fetcher::with(
            TestLookup::new(),
            OnlyThis(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)),
            Limits::default(),
            Pace {
                interval: Duration::from_millis(10),
                longest_wait: Duration::from_secs(2),
            },
        );
        let mut store = Store::open(data).unwrap();
        let request = CrawlRequest {
            pattern: Pattern::parse(&format!("http://*.small.co.uk:{port}/*")).unwrap(),
            from: None,
            limit: CEILING,
        };
        crawl(
            &fetcher,
            &mut store,
            data,
            &request,
            &parse_program(ParseLimits::default()),
            |_| {},
        )
        .await
        .unwrap();
    });
}

fn below(seed: &mut u64, limit: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % limit
}

fn kill_at_random_moments(data: &Path, server: &TestServer, runtime: &tokio::runtime::Runtime) {
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
        | 1;
    println!("kill test seed {seed}");
    let (mut kills, mut carried_on) = (0, 0);
    for run in 0..RUNS {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("child")
            .arg(data)
            .arg(server.main.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .collect::<Vec<_>>()
        });
        let last_run = run == RUNS - 1;
        if !last_run {
            std::thread::sleep(Duration::from_millis(40 + below(&mut seed, 300)));
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                kills += 1;
            }
        }
        child.wait().unwrap();
        let lines = reader.join().unwrap();
        carried_on += lines.iter().filter(|line| *line == "carrying on").count();
        if CrawlFile::all(data)
            .unwrap()
            .iter()
            .any(|file| file.state == State::Finished)
        {
            break;
        }
        assert!(!last_run, "the crawl never finished");
    }
    let expected = runtime.block_on(server.expected(PATTERN, None));
    let captures = stored(data, "small.co.uk");
    let urls: Vec<&str> = captures
        .iter()
        .map(|stored| stored.record.url.as_str())
        .collect();
    let unique: BTreeSet<String> = urls.iter().map(|url| (*url).to_owned()).collect();
    assert_eq!(unique.len(), urls.len(), "a page was captured twice");
    assert_eq!(unique, addresses(&expected));
    let requests = runtime
        .block_on(server.log())
        .iter()
        .filter(|line| line["listener"] == "main")
        .count();
    assert!(
        requests <= urls.len() + kills,
        "{requests} requests for {} pages and {kills} kills",
        urls.len()
    );
    assert!(
        carried_on >= 2,
        "only {carried_on} runs carried on an unfinished crawl"
    );
    println!(
        "kill test: {} pages, {kills} kills, {carried_on} runs carried on, {requests} requests, none lost or doubled",
        urls.len()
    );
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.get(1).map(String::as_str) == Some("child") {
        keep_crawling(Path::new(&arguments[2]), arguments[3].parse().unwrap());
        return;
    }
    let test = Trial::test("kill_at_random_moments", || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(TestServer::start());
        let data = common::test_peer::folder().unwrap();
        kill_at_random_moments(data.path(), &server, &runtime);
        Ok(())
    });
    libtest_mimic::run(&Arguments::from_args(), vec![test]).exit();
}
