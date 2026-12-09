use std::alloc::System;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use owc_parse::process::PARSE_ARGUMENT;
use owc_parse::{Format, ParseError, ParseLimits, ParseProgram, Rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use url::Url;

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const HEARTBEAT: &str = "heartbeat:";

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    match arguments.get(1).map(String::as_str) {
        Some(PARSE_ARGUMENT) => misbehave(),
        Some("peer") => drop_a_running_parse_and_exit(Path::new(&arguments[2])),
        _ => {
            both_outputs_are_read_at_once();
            what_the_peer_keeps_is_bounded();
            dropping_a_running_parse_ends_its_process_first();
            #[cfg(unix)]
            a_process_that_closed_its_outputs_is_still_held_to_its_time();
        }
    }
}

fn misbehave() {
    let mut request = Vec::new();
    std::io::stdin().read_to_end(&mut request).unwrap();
    let request = String::from_utf8_lossy(&request).into_owned();
    if request.contains("error-flood") {
        std::io::stderr().write_all(&[b'e'; 128 << 10]).unwrap();
        std::process::exit(1);
    }
    if request.contains("output-flood") {
        std::io::stdout().write_all(&vec![b'o'; 16 << 20]).unwrap();
        std::process::exit(0);
    }
    if request.contains("long-errors") {
        std::io::stderr().write_all(&vec![b'e'; 16 << 20]).unwrap();
        std::process::exit(1);
    }
    #[cfg(unix)]
    if request.contains("closed-and-asleep") {
        use std::os::unix::process::CommandExt;
        let error = Command::new("sh")
            .args(["-c", "exec 1>&- 2>&-; sleep 2"])
            .exec();
        panic!("{error}");
    }
    if let Some(at) = request.find(HEARTBEAT) {
        let path: String = request[at + HEARTBEAT.len()..]
            .chars()
            .take_while(|character| *character != '\n')
            .collect();
        for beat in 0..300 {
            std::fs::write(&path, beat.to_string()).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn program(limits: ParseLimits) -> ParseProgram {
    ParseProgram::new(std::env::current_exe().unwrap(), limits)
}

fn parsed(limits: ParseLimits, document: &str) -> Result<Rows, ParseError> {
    let page = Url::parse("http://example.com/").unwrap();
    program(limits).parse(document.as_bytes(), Format::Html, None, &page)
}

fn both_outputs_are_read_at_once() {
    let limits = ParseLimits {
        time: Duration::from_secs(2),
        ..ParseLimits::default()
    };
    let started = Instant::now();
    assert_eq!(
        parsed(limits, "error-flood").err(),
        Some(ParseError::Crashed)
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

fn what_the_peer_keeps_is_bounded() {
    let limits = ParseLimits {
        memory: 1 << 20,
        time: Duration::from_secs(5),
    };
    for (document, reason) in [
        ("output-flood", ParseError::MemoryExceeded),
        ("long-errors", ParseError::Crashed),
    ] {
        let region = Region::new(COUNTING);
        let ended = parsed(limits, document).err();
        let allocated = region.change().bytes_allocated;
        assert_eq!(ended, Some(reason), "{document}");
        assert!(allocated < 8 << 20, "{document}: {allocated}");
    }
}

fn heartbeat(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn drop_a_running_parse_and_exit(path: &Path) {
    let page = Url::parse("http://example.com/").unwrap();
    let document = format!("{HEARTBEAT}{}\n", path.display());
    let running = program(ParseLimits::default()).start(
        document.as_bytes(),
        Format::Html,
        None,
        &page,
        |_| {},
    );
    while heartbeat(path).is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    for _ in 0..cores {
        std::thread::spawn(|| {
            loop {
                std::hint::spin_loop();
            }
        });
    }
    drop(running);
    std::process::exit(0);
}

fn dropping_a_running_parse_ends_its_process_first() {
    let path: PathBuf = std::env::temp_dir().join(format!("owc-heartbeat-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let status = Command::new(std::env::current_exe().unwrap())
        .arg("peer")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let before = heartbeat(&path);
    std::thread::sleep(Duration::from_millis(100));
    let after = heartbeat(&path);
    let _ = std::fs::remove_file(&path);
    assert_eq!(before, after);
}

#[cfg(unix)]
fn a_process_that_closed_its_outputs_is_still_held_to_its_time() {
    let limits = ParseLimits {
        time: Duration::from_millis(200),
        ..ParseLimits::default()
    };
    let started = Instant::now();
    assert_eq!(
        parsed(limits, "closed-and-asleep").err(),
        Some(ParseError::TimedOut)
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    let page = Url::parse("http://example.com/").unwrap();
    let running = program(ParseLimits::default()).start(
        b"closed-and-asleep",
        Format::Html,
        None,
        &page,
        |_| {},
    );
    std::thread::sleep(Duration::from_millis(100));
    let stopping = Instant::now();
    drop(running);
    assert!(stopping.elapsed() < Duration::from_secs(1));
}
