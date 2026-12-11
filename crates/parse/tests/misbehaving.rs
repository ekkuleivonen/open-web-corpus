use libtest_mimic::{Arguments, Trial};
use std::alloc::System;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use owc_parse::process::PARSE_ARGUMENT;
use owc_parse::{Format, ParseError, ParseLimits, ParseProgram, Rows};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use url::Url;

#[global_allocator]
static COUNTING: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const HEARTBEAT: &str = "heartbeat:";

fn main() {
    if std::env::args().nth(1).as_deref() == Some(PARSE_ARGUMENT) {
        misbehave();
        return;
    }
    let tests: Vec<(&str, fn())> = vec![
        (
            "both_outputs_are_read_at_once",
            both_outputs_are_read_at_once,
        ),
        (
            "what_the_peer_keeps_is_bounded",
            what_the_peer_keeps_is_bounded,
        ),
        (
            "dropping_a_running_parse_stops_its_process",
            dropping_a_running_parse_stops_its_process,
        ),
        #[cfg(unix)]
        (
            "a_process_that_closed_its_outputs_is_still_held_to_its_time",
            a_process_that_closed_its_outputs_is_still_held_to_its_time,
        ),
    ];
    let tests = tests
        .into_iter()
        .map(|(name, test)| {
            Trial::test(name, move || {
                test();
                Ok(())
            })
        })
        .collect();
    let mut arguments = Arguments::from_args();
    arguments.test_threads = Some(1);
    libtest_mimic::run(&arguments, tests).exit();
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
        use std::process::Command;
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
    program(limits)
        .parse(document.as_bytes(), Format::Html, None, &page)
        .expect("the parse program runs")
}

fn both_outputs_are_read_at_once() {
    let limits = ParseLimits {
        time: Duration::from_secs(2),
        ..ParseLimits::default()
    };
    assert_eq!(
        parsed(limits, "error-flood").err(),
        Some(ParseError::Crashed)
    );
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

fn dropping_a_running_parse_stops_its_process() {
    let path: PathBuf = std::env::temp_dir().join(format!("owc-heartbeat-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let page = Url::parse("http://example.com/").unwrap();
    let document = format!("{HEARTBEAT}{}\n", path.display());
    let running = program(ParseLimits::default()).start(
        document.as_bytes(),
        Format::Html,
        None,
        &page,
        |_| {},
    );
    let started = Instant::now();
    while heartbeat(&path).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(running);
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
    assert_eq!(
        parsed(limits, "closed-and-asleep").err(),
        Some(ParseError::TimedOut)
    );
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
