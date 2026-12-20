#[path = "../../test_peer.rs"]
mod test_peer;

#[path = "../../parse_program.rs"]
mod parse_program;

use libtest_mimic::{Arguments, Trial};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use owc_store::{
    CaptureRecord, Readers, RowsBuilder, RowsPolicy, RowsTable, Segment, Store, build_missing_rows,
    read_rows_batches, snapshot,
};

const KILLS: usize = 30;

fn segment() -> Segment {
    Segment::from_key("crash.test")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn keep_recording(dir: &Path) -> ! {
    let mut store = Store::open(dir).expect("the store opens");
    let mut stdout = std::io::stdout().lock();
    let mut capture = 0u64;
    let mut group = Vec::new();
    loop {
        let mut record = CaptureRecord::new(
            &format!("http://crash.test/{capture}"),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos() as i64,
            "r1",
        );
        let text = "<p>a page</p>".repeat((capture as usize * 37) % 1500);
        let document = match capture % 7 {
            0 => None,
            1 => Some(&b""[..]),
            _ => Some(text.as_bytes()),
        };
        record.http_status = document.map(|_| 200);
        group.push(store.prepare(record, document, document).unwrap());
        capture += 1;
        if group.len() < 4 {
            continue;
        }
        for kept in store.archive_group(&group).expect("recording works") {
            writeln!(stdout, "kept {} {}", kept.sequence, hex(&kept.capture_id)).unwrap();
            stdout.flush().unwrap();
            if kept.sequence.is_multiple_of(23) {
                store.finish_index(&segment()).expect("sealing works");
            }
            if kept.sequence.is_multiple_of(17) {
                store.seal().expect("WARC sealing works");
            }
        }
        group.clear();
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

fn kill_at_random_moments(dir: &Path) {
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
        | 1;
    println!("crash test seed {seed}");
    let mut random = Random(seed);
    let mut acknowledged: Vec<(u64, String)> = Vec::new();
    for kill in 0..KILLS {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("child")
            .arg(dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, lines) = mpsc::channel();
        let reader = {
            let stdout = child.stdout.take().unwrap();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    send.send(line).unwrap();
                }
            })
        };
        let mut seen = Vec::new();
        for _ in 0..8 + random.below(12) {
            seen.push(
                lines
                    .recv_timeout(Duration::from_secs(10))
                    .expect("the writer should keep confirming captures"),
            );
        }
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
        for line in seen.into_iter().chain(lines.try_iter()) {
            let fields: Vec<&str> = line.split(' ').collect();
            if let ["kept", sequence, id] = fields[..]
                && id.len() == 64
            {
                acknowledged.push((sequence.parse().unwrap(), id.to_owned()));
            }
        }
        let store = Store::open(dir).unwrap_or_else(|error| panic!("kill {kill}: {error}"));
        let stored = if store.segments().contains(&segment()) {
            store
                .captures(&segment())
                .unwrap_or_else(|error| panic!("kill {kill}: {error}"))
        } else {
            Vec::new()
        };
        assert_eq!(stored.len() % 4, 0, "kill {kill}: partial group");
        for (sequence, id) in &acknowledged {
            let found = stored.get(*sequence as usize - 1);
            assert_eq!(
                found.map(|stored| hex(&stored.capture_id)).as_deref(),
                Some(id.as_str()),
                "kill {kill}: recorded capture {sequence} is missing or changed"
            );
        }
    }
    let chunks = Store::open(dir)
        .unwrap()
        .sealed_files("crash.test")
        .unwrap()
        .len();
    println!(
        "crash test: {} captures recorded across {KILLS} kills, {chunks} chunks, none lost",
        acknowledged.len()
    );
    assert!(
        acknowledged.len() > 200,
        "too few captures to mean anything"
    );
    assert!(chunks > 2, "too few seals to mean anything");
}

fn parse() -> owc_parse::ParseProgram {
    parse_program::parse_program(owc_parse::ParseLimits::default())
}

fn interrupt_append(dir: &Path) {
    let dom = snapshot(dir)
        .unwrap()
        .remove(0)
        .ranges
        .remove(0)
        .into_iter()
        .find(|f| f.table == RowsTable::Dom)
        .unwrap();
    let clock = move || {
        if dom.path.metadata().unwrap().len() > dom.bytes {
            std::process::exit(42);
        }
        SystemTime::now()
    };
    let builder = RowsBuilder::start_with(
        dir.to_owned(),
        parse(),
        Readers::new(),
        RowsPolicy {
            now: Box::new(clock),
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !builder.is_waiting() {
        assert!(std::time::Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    panic!("the append was not interrupted");
}

fn restart_between_tables() {
    let dir = test_peer::folder().unwrap();
    let dir = dir.path();
    let mut store = Store::open(dir).unwrap();
    let stop = AtomicBool::new(false);
    let mut keep = |n, body: &[u8]| {
        let mut record = CaptureRecord::new("https://crash.test/", n, "r1");
        record.format = Some("html".into());
        record.http_status = Some(200);
        store
            .record_response(&segment(), record, Some(body), Some(body))
            .unwrap();
    };
    keep(1, b"<h2>One</h2>");
    build_missing_rows(dir, &parse(), &stop).unwrap();
    let before = snapshot(dir).unwrap().remove(0).ranges;
    keep(2, b"<h2>Two</h2><a href='/'>home</a>");
    drop(store);
    let status = Command::new(std::env::current_exe().unwrap())
        .arg("interrupt-append")
        .arg(dir)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    assert_eq!(before[0].len(), 2);
    for file in &before[0] {
        let size = file.path.metadata().unwrap().len();
        assert!(size > file.bytes);
        if file.table == RowsTable::Dom {
            std::fs::File::options()
                .write(true)
                .open(&file.path)
                .unwrap()
                .set_len(size - 1)
                .unwrap();
        }
    }
    let store = Store::open(dir).unwrap();
    let interrupted = snapshot(dir).unwrap().remove(0);
    assert_eq!(interrupted.archives[0].through, 1);
    assert_eq!(interrupted.ranges, before);
    let count = |files: &[owc_store::RowsFile], table| {
        files
            .iter()
            .filter(|f| f.table == table)
            .flat_map(|f| read_rows_batches(f, None, 1024).unwrap())
            .map(|b| b.unwrap().num_rows())
            .sum::<usize>()
    };
    assert_eq!(count(&before[0], RowsTable::Documents), 1);
    assert_eq!(count(&before[0], RowsTable::Dom), 6);
    assert_eq!(build_missing_rows(dir, &parse(), &stop).unwrap(), 1);
    assert_eq!(build_missing_rows(dir, &parse(), &stop).unwrap(), 0);
    let after = snapshot(dir).unwrap().remove(0);
    assert_eq!(after.archives[0].through, 2);
    assert_eq!(count(&after.ranges[0], RowsTable::Documents), 2);
    assert_eq!(count(&after.ranges[0], RowsTable::Dom), 14);
    assert_eq!(count(&after.ranges[0], RowsTable::Links), 1);
    assert_eq!(store.verify().unwrap(), 2);
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.get(1).map(String::as_str) == Some("child") {
        keep_recording(Path::new(&arguments[2]));
    }
    if arguments.get(1).map(String::as_str) == Some("interrupt-append") {
        interrupt_append(Path::new(&arguments[2]));
    }
    let append = Trial::test("restart_between_tables", || {
        restart_between_tables();
        Ok(())
    });
    let test = Trial::test("kill_at_random_moments", || {
        let dir = test_peer::folder().unwrap();
        kill_at_random_moments(dir.path());
        Ok(())
    });
    libtest_mimic::run(&Arguments::from_args(), vec![test, append]).exit();
}
