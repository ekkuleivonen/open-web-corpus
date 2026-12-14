mod reads;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::Duration;

use clap::{ArgGroup, Parser, Subcommand};
use owc::daemon::serve;
use owc::format::{
    answer_table, crawl_file, crawl_summary, log_line, parse_crawl_request, start_command_hint,
};
use owc::network::{Membership, Network, Protection};
use owc_control::{
    Client, ClientError, CrawlArgs, QueryAnswer, StatusInfo, peer_dir, prepare_run_dir,
    resolve_data_dir,
};
use owc_fetcher::Fetcher;
use owc_parse::process::{Memory, PARSE_ARGUMENT, memory, parse_document};
use owc_parse::{ParseLimits, ParseProgram};
use tokio::time::{Instant, sleep, timeout};

#[global_allocator]
static MEMORY: Memory = memory();

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Open Web Corpus: the public web, kept as tables.
#[derive(Parser)]
#[command(name = "owc", version)]
struct Owc {
    /// Where OWC keeps its data. Defaults to ~/.local/share/owc.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show this peer, its offer and its direct neighbours.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Show this peer's recent events, oldest first.
    Logs {
        /// Print JSON instead, newest first.
        #[arg(long)]
        json: bool,
        /// How many recent events to show, from 1 to 250.
        #[arg(long, default_value_t = owc_control::MAX_LOG_ENTRIES, value_parser = clap::value_parser!(u16).range(1..=i64::from(owc_control::MAX_LOG_ENTRIES)))]
        limit: u16,
    },
    #[command(about = "Save one verified visit from a sealed archive as a WARC file")]
    Visit {
        capture_id: String,
        #[arg(long, short, help = "New .warc.gz file to write")]
        output: PathBuf,
        #[arg(long, help = "Only look in sealed files on this computer")]
        local: bool,
    },
    /// Run a read-only SQL query over the corpus.
    #[command(group(
        ArgGroup::new("sql_input")
            .required(true)
            .multiple(false)
            .args(["query", "file"])
    ))]
    Sql {
        /// The SQL query to run.
        query: Option<String>,
        /// A file holding the SQL query.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Ask for a crawl of an address pattern.
    #[command(group(
        ArgGroup::new("crawl_input")
            .required(true)
            .multiple(false)
            .args(["pattern", "file"])
    ))]
    Crawl {
        /// The address pattern, such as '*.example.com/*' or 'http://example.com/docs/*'.
        pattern: Option<String>,
        /// The page to start from, instead of the pattern's own start.
        #[arg(long, conflicts_with = "file")]
        from: Option<String>,
        /// The most pages to capture, up to 1,000,000.
        #[arg(long, conflicts_with = "file")]
        limit: Option<u64>,
        /// A file of up to 10,000 patterns, one per line, each with its own --limit or --from if wanted.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Start, run, stop or verify this machine's peer.
    Peer {
        #[command(subcommand)]
        command: PeerCommand,
    },
    /// Create a network, join one or invite another computer.
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
}

#[derive(Subcommand)]
enum PeerCommand {
    #[command(about = "Recover a stopped collection and check every signed visit and body")]
    Verify,

    /// Resume the existing peer in the background and wait until it is ready.
    Start,
    /// Run this peer in the foreground and listen on its control socket.
    Run,
    /// Stop a running peer cleanly, keeping its data.
    Stop,
}

#[derive(Subcommand)]
enum NetworkCommand {
    /// Create a network of one and start this peer.
    Create {
        #[command(flatten)]
        protection: Protection,
        /// Optional display label, not an invitation or folder name.
        #[arg(long)]
        name: Option<String>,
        /// Leave the peer stopped until peer start or peer run.
        #[arg(long)]
        no_start: bool,
    },
    /// Print a private invitation for another computer. Share it only with trusted people.
    Invite,
    /// Join the invited network and start a new peer, without waiting for neighbours.
    Join {
        ticket: String,
        #[arg(long, help = "Leave the peer stopped to set limits before connecting")]
        no_start: bool,
    },
}

enum ProbeError {
    NotRunning,
    TimedOut,
    Failed(ClientError),
}

async fn probe_status(peer_dir: &Path, limit: Duration) -> Result<StatusInfo, ProbeError> {
    match timeout(limit, async {
        Client::connect(peer_dir).await?.status().await
    })
    .await
    {
        Ok(Ok(info)) => Ok(info),
        Ok(Err(ClientError::NotRunning(_))) => Err(ProbeError::NotRunning),
        Ok(Err(error)) => Err(ProbeError::Failed(error)),
        Err(_) => Err(ProbeError::TimedOut),
    }
}

fn format_client_error(error: ClientError, data_flag: Option<&Path>) -> String {
    match error {
        ClientError::NotRunning(path) => {
            let hint = start_command_hint(data_flag);
            format!(
                "peer is not running ({}); start it with `{hint}`",
                path.display()
            )
        }
        other => other.to_string(),
    }
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            if let Some(signal) = terminate.as_mut() {
                signal.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

fn ignore_hangup() {
    use tokio::signal::unix::{SignalKind, signal};
    if let Ok(mut hangup) = signal(SignalKind::hangup()) {
        tokio::spawn(async move { while hangup.recv().await.is_some() {} });
    }
}

async fn initialise(
    data: &Path,
    network: Network,
    no_start: bool,
) -> Result<Option<String>, String> {
    let folder = peer_dir(data);
    let duplicate = || {
        format!(
            "a peer already exists in {}; use `owc peer start` or a fresh --data folder",
            data.display()
        )
    };
    if folder.try_exists().map_err(|e| e.to_string())? {
        return Err(duplicate());
    }
    fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let stage = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(data)
        .map_err(|e| e.to_string())?;
    let saved = network
        .initialise(stage.path())
        .map_err(|e| e.to_string())?;
    fs::rename(stage.path(), &folder).map_err(|e| {
        if folder.exists() {
            duplicate()
        } else {
            e.to_string()
        }
    })?;
    fs::File::open(data)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| e.to_string())?;
    if no_start {
        Ok(Some(format!(
            "network {}\npeer {}\nstatus stopped",
            saved.network.id(),
            saved.peer
        )))
    } else {
        run_peer_start(data).await
    }
}

async fn run_peer_start(data: &Path) -> Result<Option<String>, String> {
    let peer_dir = peer_dir(data);
    let (saved, _) = Membership::load(&peer_dir)?;
    let network = saved.network.id();
    match probe_status(&peer_dir, PROBE_TIMEOUT).await {
        Ok(_) => return Err(format!("peer for {network} is already running")),
        Err(ProbeError::TimedOut) => {
            return Err(format!("peer control socket for {network} is unresponsive"));
        }
        Err(ProbeError::NotRunning) => {}
        Err(ProbeError::Failed(error)) => return Err(error.to_string()),
    }
    let run_dir =
        prepare_run_dir(&peer_dir).map_err(|error| format!("{}: {error}", peer_dir.display()))?;
    let log_path = run_dir.join("peer.log");
    let log_offset = fs::metadata(&log_path).map_or(0, |meta| meta.len());
    let log_stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    let log_stderr = log_stdout
        .try_clone()
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    let exe =
        std::env::current_exe().map_err(|error| format!("finding owc executable: {error}"))?;
    let mut command = ProcessCommand::new(exe);
    command.arg("--data").arg(data).args(["peer", "run"]);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_stderr))
        .process_group(0)
        .spawn()
        .map_err(|error| format!("starting peer: {error}"))?;
    let child_pid = child.id();

    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("checking peer process: {error}"))?
        {
            let detail = recent_log(&log_path, log_offset);
            if detail.is_empty() {
                return Err(format!("peer exited with {status}"));
            }
            return Err(format!("peer exited with {status}: {detail}"));
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let detail = recent_log(&log_path, log_offset);
            if detail.is_empty() {
                return Err(format!("peer for {network} did not become ready in time"));
            }
            return Err(format!(
                "peer for {network} did not become ready in time: {detail}"
            ));
        }
        let remaining = deadline.saturating_duration_since(now);
        if let Ok(info) = probe_status(&peer_dir, remaining.min(PROBE_TIMEOUT)).await
            && info.pid == Some(child_pid)
        {
            return Ok(Some(format!(
                "peer started (network {network}, peer {})",
                info.peer_id
            )));
        }
        sleep(Duration::from_millis(20)).await;
    }
}

fn recent_log(path: &Path, offset: u64) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let start = (offset as usize).min(bytes.len());
    String::from_utf8_lossy(&bytes[start..]).trim().to_owned()
}

async fn run_command(cli: Owc) -> Result<ExitCode, String> {
    let data_flag = cli.data.clone();
    let data = resolve_data_dir(cli.data)?;
    if data
        .join("networks")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        eprintln!(
            "owc: this folder contains data from an older OWC layout; keep it and choose a fresh --data folder"
        );
        return Ok(ExitCode::from(owc_control::OLDER_LAYOUT_EXIT));
    }
    let peer_dir = peer_dir(&data);
    let client_error = |error| format_client_error(error, data_flag.as_deref());
    let output = match cli.command {
        Command::Status { json } => reads::status(&peer_dir, data_flag.as_deref(), json)
            .await
            .map(Some),
        Command::Logs { json, limit } => {
            let logs = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .logs(limit)
                .await
                .map_err(client_error)?;
            reads::logs(logs, json).map(Some)
        }
        Command::Visit {
            capture_id,
            output,
            local,
        } => {
            let id = blake3::Hash::from_hex(&capture_id)
                .map_err(|_| "expected a 64-digit hexadecimal capture ID")?;
            let visit = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .visit(*id.as_bytes(), local)
                .await
                .map_err(client_error)?;
            let save = || -> std::io::Result<()> {
                let dir = output
                    .parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let mut file = tempfile::NamedTempFile::new_in(dir)?;
                file.write_all(&visit.warc)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(&output)?;
                Ok(())
            };
            save().map_err(|error| format!("{}: {error}", output.display()))?;
            Ok(Some(format!(
                "verified {capture_id}: {} WARC bytes, {} chunk bytes and {} verification bytes received; saved {}",
                visit.warc.len(),
                visit.chunk_bytes,
                visit.proof_bytes,
                output.display()
            )))
        }
        Command::Sql { query, file } => {
            let sql = match (query, file) {
                (Some(query), _) => query,
                (None, Some(path)) => fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?,
                (None, None) => unreachable!("clap requires a query or --file"),
            };
            let started = Instant::now();
            let mut answer = QueryAnswer {
                columns: Vec::new(),
                rows: Vec::new(),
            };
            let summaries = owc_query::references(&sql) == Ok(owc_query::Tables::Crawls);
            let pending = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .sql(sql, |part| {
                    answer.columns = part.columns;
                    answer.rows.extend(part.rows);
                })
                .await
                .map_err(client_error)?;
            Ok(Some(answer_table(
                &answer,
                started.elapsed(),
                pending,
                summaries,
            )))
        }
        Command::Crawl {
            pattern,
            from,
            limit,
            file,
        } => {
            let crawls = match (pattern, file) {
                (_, Some(path)) => crawl_file(
                    &fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?,
                )
                .map_err(|error| format!("{}: {error}", path.display()))?,
                (Some(pattern), None) => {
                    let args = CrawlArgs {
                        pattern,
                        from,
                        limit,
                    };
                    parse_crawl_request(&args)?;
                    vec![args]
                }
                (None, None) => unreachable!("clap requires a pattern or --file"),
            };
            Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .crawls_until(
                    crawls,
                    |event| eprint!("{}", log_line(&event) + "\n"),
                    |report| {
                        let _ = std::io::stderr().flush();
                        println!("{}", crawl_summary(&report));
                    },
                    tokio::signal::ctrl_c(),
                )
                .await
                .map_err(client_error)?;
            Ok(None)
        }
        Command::Peer { command } => match command {
            PeerCommand::Verify => {
                let (saved, _, store) = Membership::open_store(&peer_dir)?;
                let id = saved.peer;
                let count = store
                    .verify()
                    .map_err(|error| format!("verifying {id}: {error}"))?;
                let noun = if count == 1 { "capture" } else { "captures" };
                let replicas = owc::verify_archives(&peer_dir)
                    .map_err(|error| format!("verifying archives: {error:#}"))?;
                let mut message = format!("verified {count} {noun} for peer {id}");
                if replicas != 0 {
                    let noun = if replicas == 1 { "replica" } else { "replicas" };
                    message.push_str(&format!("; {replicas} {noun}"));
                }
                Ok(Some(message))
            }
            PeerCommand::Start => run_peer_start(&data).await,
            PeerCommand::Run => {
                ignore_hangup();
                let owc = std::env::current_exe()
                    .map_err(|error| format!("finding owc executable: {error}"))?;
                let program = ParseProgram::new(owc, ParseLimits::default());
                serve(peer_dir, Fetcher::new(), program, shutdown_signal()).await?;
                Ok(None)
            }
            PeerCommand::Stop => {
                Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .stop()
                    .await
                    .map_err(client_error)?;
                Ok(Some("peer stopped".to_owned()))
            }
        },
        Command::Network { command } => match command {
            NetworkCommand::Create {
                name,
                no_start,
                protection,
            } => initialise(&data, Network::create(name, protection)?, no_start).await,
            NetworkCommand::Join { ticket, no_start } => {
                initialise(&data, Network::join(&ticket)?, no_start).await
            }
            NetworkCommand::Invite => timeout(PROBE_TIMEOUT, async {
                Client::connect(&peer_dir).await?.invite().await
            })
            .await
            .map_err(|_| "peer control socket is unresponsive")?
            .map(Some)
            .map_err(client_error),
        },
    }?;
    if let Some(output) = output {
        println!("{output}");
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == PARSE_ARGUMENT)
    {
        return parse_document(&MEMORY);
    }
    run()
}

#[tokio::main]
async fn run() -> ExitCode {
    match run_command(Owc::parse()).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("owc: {error}");
            ExitCode::FAILURE
        }
    }
}
