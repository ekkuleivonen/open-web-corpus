mod common;

use libtest_mimic::{Arguments, Trial};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{OnlyThis, TestLookup, TestServer, addresses, parse_program, stored};
use owc_crawl::file::{CrawlFile, State};
use owc_crawl::{CEILING, CrawlRequest, Pattern, crawl};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::ParseLimits;
use owc_store::Store;
use serde_json::Value;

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

fn kill_at_random_moments(
    data: &Path,
    mut seed: u64,
    runs: &mut Vec<String>,
    server: &TestServer,
    runtime: &tokio::runtime::Runtime,
) {
    println!("kill test seed {seed}");
    let (mut kills, mut carried_on, mut finished) = (0, 0, false);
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
        let mut kill_sent = None;
        if run < RUNS - 1 {
            let moment = 40 + below(&mut seed, 300);
            std::thread::sleep(Duration::from_millis(moment));
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                kill_sent = Some(moment);
            }
        }
        let status = child.wait().unwrap();
        let lines = reader.join().unwrap();
        let killed = kill_sent.is_some() && status.code().is_none();
        kills += usize::from(killed);
        runs.push(format!(
            "run {run}: {}, {}{}",
            lines.join(", "),
            kill_sent.map_or(String::new(), |moment| format!(
                "kill sent after {moment} ms, "
            )),
            status
        ));
        carried_on += lines.iter().filter(|line| *line == "carrying on").count();
        let crawls = CrawlFile::all(data).unwrap();
        if crawls.iter().any(|file| file.state == State::Finished) {
            assert_eq!(crawls.len(), 1, "more than one crawl file");
            finished = true;
            break;
        }
    }
    assert!(finished, "the crawl never finished");
    let expected = runtime.block_on(server.expected(PATTERN, None));
    let captures = stored(data, "small.co.uk");
    let urls: Vec<&str> = captures
        .iter()
        .map(|stored| stored.record.url.as_str())
        .collect();
    let unique: BTreeSet<String> = urls.iter().map(|url| (*url).to_owned()).collect();
    let doubled: Vec<String> = captures
        .iter()
        .filter(|stored| {
            let same = urls.iter().filter(|url| **url == stored.record.url);
            same.count() > 1
        })
        .map(|stored| {
            format!(
                "{} as capture {} of crawl {} at {}",
                stored.record.url, stored.sequence, stored.record.crawl, stored.record.observed_at
            )
        })
        .collect();
    assert!(
        doubled.is_empty(),
        "a page was captured twice:\n{}",
        doubled.join("\n")
    );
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
        let data = tempfile::tempdir().unwrap();
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
            | 1;
        let mut runs = Vec::new();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            kill_at_random_moments(data.path(), seed, &mut runs, &server, &runtime)
        }));
        if let Err(panic) = outcome {
            let data = data.keep();
            println!(
                "kill test failed: seed {seed}, data folder kept at {}",
                data.display()
            );
            let requests: Vec<String> = runtime
                .block_on(server.log())
                .iter()
                .map(Value::to_string)
                .collect();
            for (name, text) in [("runs.txt", runs), ("requests.jsonl", requests)] {
                match std::fs::write(data.join(name), text.join("\n")) {
                    Ok(()) => println!("{name} written to the data folder"),
                    Err(error) => println!("{name} could not be written: {error}"),
                }
            }
            std::panic::resume_unwind(panic);
        }
        Ok(())
    });
    libtest_mimic::run(&Arguments::from_args(), vec![test]).exit();
}
