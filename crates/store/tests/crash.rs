#[path = "../../parse_program.rs"]
mod parse_program;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use owc_parse::{ParseLimits, ParseProgram};
use owc_store::{CaptureRecord, Part, Store};

const SEGMENT_BYTES: u64 = 64 * 1024;
const KILLS: usize = 30;

fn program() -> ParseProgram {
    parse_program::parse_program(ParseLimits::default())
}

fn part() -> Part {
    Part::whole_site("crash.test")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn keep_recording(dir: &Path) -> ! {
    let mut store = Store::open_with(dir, SEGMENT_BYTES, program()).expect("the store opens");
    let mut stdout = std::io::stdout().lock();
    let mut capture = 0u64;
    loop {
        let record = CaptureRecord::new(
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
        let kept = store
            .record(&part(), record, document)
            .expect("recording works");
        writeln!(stdout, "kept {} {}", kept.sequence, hex(&kept.capture_id)).unwrap();
        stdout.flush().unwrap();
        if capture % 40 == 39 {
            store.seal(&part()).expect("sealing works");
        }
        capture += 1;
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
        let lines = Arc::new(Mutex::new(Vec::new()));
        let reader = {
            let lines = lines.clone();
            let stdout = child.stdout.take().unwrap();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    lines.lock().unwrap().push(line);
                }
            })
        };
        thread::sleep(Duration::from_millis(30 + random.below(300)));
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
        for line in lines.lock().unwrap().iter() {
            let fields: Vec<&str> = line.split(' ').collect();
            if let ["kept", sequence, id] = fields[..]
                && id.len() == 64
            {
                acknowledged.push((sequence.parse().unwrap(), id.to_owned()));
            }
        }
        let store = Store::open_with(dir, SEGMENT_BYTES, program())
            .unwrap_or_else(|error| panic!("kill {kill}: {error}"));
        let stored = if store.parts().contains(&part()) {
            store
                .captures(&part())
                .unwrap_or_else(|error| panic!("kill {kill}: {error}"))
        } else {
            Vec::new()
        };
        for (sequence, id) in &acknowledged {
            let found = stored.get(*sequence as usize - 1);
            assert_eq!(
                found.map(|stored| hex(&stored.capture_id)).as_deref(),
                Some(id.as_str()),
                "kill {kill}: recorded capture {sequence} is missing or changed"
            );
        }
    }
    let segments = std::fs::read_dir(dir.join("parts/-crash.test/-"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("segment-")
        })
        .count();
    println!(
        "crash test: {} captures recorded across {KILLS} kills, {segments} segments, none lost",
        acknowledged.len()
    );
    assert!(
        acknowledged.len() > 200,
        "too few captures to mean anything"
    );
    assert!(segments > 2, "too few seals to mean anything");
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.get(1).map(String::as_str) == Some("child") {
        keep_recording(Path::new(&arguments[2]));
    }
    if arguments.iter().any(|argument| argument == "--ignored") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    kill_at_random_moments(dir.path());
}
