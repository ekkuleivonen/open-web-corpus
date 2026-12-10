use std::alloc::{Layout, System, handle_alloc_error};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use cap::Cap;
use minicbor::encode::write::Writer;
use minicbor::{Decode, Encode};
use url::Url;

use crate::{Format, ParseError, Rows, parse};

pub const PARSE_ARGUMENT: &str = "parse-document";

const OUT_OF_MEMORY: &[u8] = b"memory allocation of ";

const ERROR_OUTPUT_KEPT: usize = 4 << 10;

const EXIT_POLL: Duration = Duration::from_millis(1);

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
    Output(io::Result<Option<Vec<u8>>>),
    Errors(Vec<u8>),
    Stop,
}

struct Exit {
    success: bool,
    output: Vec<u8>,
    errors: Vec<u8>,
}

pub struct Running {
    stop: Sender<Event>,
    finished: Receiver<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.stop.send(Event::Stop);
        let _ = self.finished.recv();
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
    ) -> io::Result<Result<Rows, ParseError>> {
        let (sender, receiver) = mpsc::channel();
        let _running = self.start(document, format, content_type, page, move |parsed| {
            let _ = sender.send(parsed);
        });
        receiver
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("the parse was stopped")))
    }

    pub fn start(
        &self,
        document: &[u8],
        format: Format,
        content_type: Option<&str>,
        page: &Url,
        done: impl FnOnce(io::Result<Result<Rows, ParseError>>) + Send + 'static,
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
        let (finished_sender, finished) = mpsc::channel();
        let running = Running {
            stop: sender.clone(),
            finished,
        };
        let (path, limits) = (self.path.clone(), self.limits);
        thread::spawn(move || {
            let ended = supervise(&path, limits, request, sender, events);
            drop(finished_sender);
            if let Some(ended) = ended {
                done(ended.map(|exit| exit.and_then(rows)));
            }
        });
        running
    }
}

fn supervise(
    path: &Path,
    limits: ParseLimits,
    request: Vec<u8>,
    sender: Sender<Event>,
    events: Receiver<Event>,
) -> Option<io::Result<Result<Exit, ParseError>>> {
    let mut child = match Command::new(path)
        .arg(PARSE_ARGUMENT)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return Some(Err(error)),
    };
    let deadline = Instant::now() + limits.time;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    thread::spawn(move || {
        let _ = stdin.write_all(&request);
    });
    let output_sender = sender.clone();
    thread::spawn(move || {
        let _ = output_sender.send(Event::Output(read_at_most(stdout, limits.memory)));
    });
    thread::spawn(move || {
        let _ = sender.send(Event::Errors(read_the_start(stderr)));
    });
    let (mut output, mut errors) = (None, None);
    loop {
        let mut wait = deadline.saturating_duration_since(Instant::now());
        if output.is_some() && errors.is_some() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Some(Ok(Ok(Exit {
                        success: status.success(),
                        output: output.unwrap_or_default(),
                        errors: errors.unwrap_or_default(),
                    })));
                }
                Ok(None) => {}
                Err(error) => {
                    stop(&mut child);
                    return Some(Err(error));
                }
            }
            wait = wait.min(EXIT_POLL);
        }
        match events.recv_timeout(wait) {
            Ok(Event::Output(Ok(Some(kept)))) => output = Some(kept),
            Ok(Event::Output(Ok(None))) => {
                stop(&mut child);
                return Some(Ok(Err(ParseError::MemoryExceeded)));
            }
            Ok(Event::Output(Err(error))) => {
                stop(&mut child);
                return Some(Err(error));
            }
            Ok(Event::Errors(kept)) => errors = Some(kept),
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => {
                stop(&mut child);
                return None;
            }
            Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                stop(&mut child);
                return Some(Ok(Err(ParseError::TimedOut)));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn read_at_most(stdout: ChildStdout, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut kept = Vec::new();
    stdout
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut kept)?;
    Ok((kept.len() <= limit).then(|| {
        kept.shrink_to_fit();
        kept
    }))
}

fn read_the_start(mut stderr: ChildStderr) -> Vec<u8> {
    let mut kept = Vec::new();
    let _ = (&mut stderr)
        .take(ERROR_OUTPUT_KEPT as u64)
        .read_to_end(&mut kept);
    let _ = io::copy(&mut stderr, &mut io::sink());
    kept
}

fn rows(exit: Exit) -> Result<Rows, ParseError> {
    match exit.success {
        true => minicbor::decode(&exit.output).unwrap_or(Err(ParseError::Crashed)),
        false if exit.errors.starts_with(OUT_OF_MEMORY) => Err(ParseError::MemoryExceeded),
        false => Err(ParseError::Crashed),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_running_parse_waits_until_its_process_is_gone() {
        let (stop, events) = mpsc::channel();
        let (gone, finished) = mpsc::channel();
        thread::spawn(move || {
            let _ = events.recv();
            thread::sleep(Duration::from_millis(100));
            drop(gone);
        });
        let started = Instant::now();
        drop(Running { stop, finished });
        assert!(started.elapsed() >= Duration::from_millis(100));
    }
}
