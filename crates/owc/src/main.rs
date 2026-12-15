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
    answer_table, crawl_file, crawl_summary, doctor_report, log_line, parse_crawl_request,
    start_command_hint,
};
use owc::network::{Membership, Network, Protection};
use owc_control::{
    Client, ClientError, CrawlArgs, QueryAnswer, StatusInfo, peer_dir, prepare_run_dir,
    resolve_data_dir,
};
use owc_fetcher::Fetcher;
use owc_keys::FleetSecret;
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
    /// Show this peer, its contribution and its direct neighbours.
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
    /// Check the running peer's captures, sealed files, SQL inputs and copies.
    Doctor {
        #[arg(long)]
        json: bool,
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
    /// Start, run or stop this machine's peer.
    Peer {
        #[command(subcommand)]
        command: PeerCommand,
    },
    #[command(about = "Back up your fleet secret, add your own computer or remove a peer ID")]
    Fleet {
        #[command(subcommand)]
        command: FleetCommand,
    },
    /// Create a network, join one or invite another person.
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
}

#[derive(Subcommand)]
enum PeerCommand {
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
    #[command(
        about = "Print a network invitation for someone else's fleet. Never includes your fleet secret"
    )]
    Invite,
    #[command(about = "Use a network invitation to start a fresh fleet or recover yours")]
    Join {
        ticket: String,
        #[arg(
            long,
            help = "Recover your fleet using its saved fleet secret for this network"
        )]
        fleet_secret: Option<PathBuf>,
        #[arg(long, help = "Leave the peer stopped to set limits before connecting")]
        no_start: bool,
    },
}

#[derive(Subcommand)]
enum FleetCommand {
    #[command(
        about = "Save your fleet secret to a new private file. Anyone with it can act as your fleet"
    )]
    Backup { file: PathBuf },
    #[command(about = "Write a fleet invitation for your own computer. Contains your fleet secret")]
    Invite { file: PathBuf },
    #[command(about = "Add this computer to your fleet using a private fleet invitation")]
    Join {
        file: PathBuf,
        #[arg(long, help = "Leave the peer stopped to set limits before connecting")]
        no_start: bool,
    },
    #[command(
        about = "Remove one peer ID in your fleet. Anyone with the fleet secret can still create a new peer"
    )]
    Remove { peer_id: String },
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
    fleet: Option<FleetSecret>,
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
    let saved = match fleet {
        Some(fleet) => network.initialise_fleet(stage.path(), fleet),
        None => network.initialise(stage.path()),
    }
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
    eprintln!(
        "Save your fleet secret somewhere safe with `owc fleet backup <file>` using this data folder. Anyone with it can act as your fleet. OWC cannot recover it for you."
    );
    if no_start {
        Ok(Some(format!(
            "network {}\nfleet {}\npeer {}\nstatus stopped",
            saved.network.id(),
            saved.fleet_id,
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
    let invite = async || {
        timeout(PROBE_TIMEOUT, async {
            Client::connect(&peer_dir).await?.invite().await
        })
        .await
        .map_err(|_| "peer control socket is unresponsive")?
        .map_err(client_error)
    };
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
        Command::Doctor { json } => {
            let report = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .doctor()
                .await
                .map_err(client_error)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&report).map_err(|error| error.to_string())?
                );
            } else {
                println!("{}", doctor_report(&report));
            }
            return Ok(if report.healthy() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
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
            let status = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .sql(sql, |part| {
                    answer.columns = part.columns;
                    answer.rows.extend(part.rows);
                })
                .await
                .map_err(client_error)?;
            Ok(Some(answer_table(&answer, started.elapsed(), status)))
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
        Command::Fleet { command } => {
            match command {
                FleetCommand::Backup { file } => {
                    Membership::load(&peer_dir)?;
                    FleetSecret::load(&peer_dir)
                        .and_then(|fleet| fleet.save(&file))
                        .map_err(|e| e.to_string())?;
                    Ok(Some("Fleet secret saved. Keep it private and safe.".into()))
                }
                FleetCommand::Invite { file } => {
                    Network::invite_fleet(&peer_dir, &invite().await?, &file)?;
                    Ok(Some("Fleet invitation saved. It contains your fleet secret. Only transfer it to your own computer.".into()))
                }
                FleetCommand::Join { file, no_start } => {
                    let (network, fleet) = Network::join_fleet(&file)?;
                    initialise(&data, network, Some(fleet), no_start).await
                }
                FleetCommand::Remove { peer_id } => {
                    Client::connect(&peer_dir)
                        .await
                        .map_err(client_error)?
                        .remove(peer_id)
                        .await
                        .map_err(client_error)?;
                    Ok(Some("Peer ID removed. Anyone with the fleet secret can still create a new peer.".into()))
                }
            }
        }
        Command::Network { command } => match command {
            NetworkCommand::Create {
                name,
                no_start,
                protection,
            } => initialise(&data, Network::create(name, protection)?, None, no_start).await,
            NetworkCommand::Join {
                ticket,
                fleet_secret,
                no_start,
            } => {
                let fleet = fleet_secret
                    .map(|file| FleetSecret::decode(&fs::read(file)?))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                initialise(&data, Network::join(&ticket)?, fleet, no_start).await
            }
            NetworkCommand::Invite => invite().await.map(Some),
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
