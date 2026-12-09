use std::alloc::{Layout, System, handle_alloc_error};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use cap::Cap;
use minicbor::encode::write::Writer;
use minicbor::{Decode, Encode};
use url::Url;

use crate::{Format, ParseError, Rows, parse};

pub const PARSE_ARGUMENT: &str = "parse-document";

const OUT_OF_MEMORY: &[u8] = b"memory allocation of ";

pub type Memory = Cap<System>;

pub const fn memory() -> Memory {
    Cap::new(System, usize::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    pub memory: usize,
    pub time: Duration,
}

impl Default for ParseLimits {
    fn default() -> ParseLimits {
        ParseLimits {
            memory: 1 << 30,
            time: Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParseProgram {
    path: PathBuf,
    limits: ParseLimits,
}

#[derive(Encode, Decode)]
struct Request<'a> {
    #[n(0)]
    memory: usize,
    #[n(1)]
    format: Format,
    #[b(2)]
    content_type: Option<&'a str>,
    #[b(3)]
    page: &'a str,
    #[cbor(b(4), with = "minicbor::bytes")]
    document: &'a [u8],
}

enum Event {
    Ended(io::Result<Ended>),
    Stop,
}

struct Ended {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub struct Running(Sender<Event>);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.send(Event::Stop);
    }
}

impl ParseProgram {
    pub fn new(path: impl Into<PathBuf>, limits: ParseLimits) -> ParseProgram {
        ParseProgram {
            path: path.into(),
            limits,
        }
    }

    pub fn parse(
        &self,
        document: &[u8],
        format: Format,
        content_type: Option<&str>,
        page: &Url,
    ) -> Result<Rows, ParseError> {
        let (sender, receiver) = mpsc::channel();
        let _running = self.start(document, format, content_type, page, move |parsed| {
            let _ = sender.send(parsed);
        });
        receiver.recv().unwrap_or(Err(ParseError::Crashed))
    }

    pub fn start(
        &self,
        document: &[u8],
        format: Format,
        content_type: Option<&str>,
        page: &Url,
        done: impl FnOnce(Result<Rows, ParseError>) + Send + 'static,
    ) -> Running {
        let request = minicbor::to_vec(Request {
            memory: self.limits.memory,
            format,
            content_type,
            page: page.as_str(),
            document,
        })
        .expect("encoding into memory cannot fail");
        let (sender, events) = mpsc::channel();
        let running = Running(sender.clone());
        let (path, time) = (self.path.clone(), self.limits.time);
        thread::spawn(move || {
            if let Some(parsed) = supervise(&path, time, request, sender, events) {
                done(parsed);
            }
        });
        running
    }
}

fn supervise(
    path: &Path,
    time: Duration,
    request: Vec<u8>,
    sender: Sender<Event>,
    events: Receiver<Event>,
) -> Option<Result<Rows, ParseError>> {
    let Ok(mut child) = Command::new(path)
        .arg(PARSE_ARGUMENT)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Some(Err(ParseError::Crashed));
    };
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    thread::spawn(move || {
        let _ = stdin.write_all(&request);
        drop(stdin);
        let mut ended = Ended {
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        let read = stdout
            .read_to_end(&mut ended.stdout)
            .and_then(|_| stderr.read_to_end(&mut ended.stderr))
            .map(|_| ended);
        let _ = sender.send(Event::Ended(read));
    });
    match events.recv_timeout(time) {
        Ok(Event::Ended(Ok(ended))) => Some(match child.wait() {
            Ok(status) if status.success() => {
                minicbor::decode(&ended.stdout).unwrap_or(Err(ParseError::Crashed))
            }
            Ok(_) if ended.stderr.starts_with(OUT_OF_MEMORY) => Err(ParseError::MemoryExceeded),
            _ => Err(ParseError::Crashed),
        }),
        Ok(Event::Ended(Err(_))) => {
            stop(&mut child);
            Some(Err(ParseError::Crashed))
        }
        Err(RecvTimeoutError::Timeout) => {
            stop(&mut child);
            Some(Err(ParseError::TimedOut))
        }
        Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => {
            stop(&mut child);
            None
        }
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn parse_document(memory: &Memory) -> ExitCode {
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .read_to_end(&mut input)
        .expect("the request is read");
    let request: Request = minicbor::decode(&input).expect("the request is whole");
    if memory.set_limit(request.memory).is_err() {
        handle_alloc_error(Layout::new::<u8>());
    }
    let page = Url::parse(request.page).expect("the page is an address");
    let parsed = parse(
        request.document,
        request.format,
        request.content_type,
        &page,
    );
    let mut output = BufWriter::new(io::stdout().lock());
    minicbor::encode(&parsed, Writer::new(&mut output)).expect("the rows are written");
    output.flush().expect("the rows are written");
    ExitCode::SUCCESS
}
