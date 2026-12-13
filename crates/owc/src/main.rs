mod reads;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::Duration;

use clap::{ArgGroup, Parser, Subcommand};
use owc::daemon::serve;
use owc::format::{
    answer_table, crawl_file, crawl_summary, hex, log_line, parse_crawl_request, start_command_hint,
};
use owc_control::{
    Client, ClientError, CrawlArgs, QueryAnswer, StatusInfo, list_networks, network_dir,
    prepare_run_dir, resolve_data_dir, resolve_network, selected_network, set_selected_network,
    validate_network_name,
};
use owc_fetcher::Fetcher;
use owc_keys::PeerKey;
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
    /// Which network to act on. Defaults to the selected network, or owc-main.
    #[arg(short = 'n', long, global = true)]
    network: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show this peer and what it is doing.
    Status,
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
    /// Manage the networks on this machine.
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
}

#[derive(Subcommand)]
enum PeerCommand {
    #[command(about = "Recover a stopped collection and check every signed visit and body")]
    Verify,
    #[command(about = "Copy a stopped, older collection to a new network in WARC format")]
    Convert { name: String },
    Diary {
        #[arg(long, required = true)]
        json: bool,
        #[arg(long, default_value_t = 250, value_parser = clap::value_parser!(u16).range(1..=250))]
        limit: u16,
    },

    /// Start this peer in the background and wait until it is ready.
    Start,
    /// Run this peer in the foreground and listen on its control socket.
    Run,
    /// Stop a running peer cleanly, keeping its data.
    Stop,
}

#[derive(Subcommand)]
enum NetworkCommand {
    /// List the networks set up on this machine.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Choose the selected network for commands on this machine.
    Use {
        /// Name of an existing network on this machine.
        name: String,
    },
    /// Set up a new network on this machine, with its own data and peer key, and start its peer.
    Create {
        /// Name for the new network.
        name: String,
        /// Do not start the peer automatically after creating the network.
        #[arg(long)]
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

fn format_client_error(
    error: ClientError,
    data_flag: Option<&Path>,
    network_flag: Option<&str>,
) -> String {
    match error {
        ClientError::NotRunning(path) => {
            let hint = start_command_hint(data_flag, network_flag);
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

fn verified(count: u64, name: &str) -> String {
    let noun = if count == 1 { "capture" } else { "captures" };
    format!("verified {count} {noun} in {name}")
}

async fn run_network_list(data: &Path) -> Result<Option<String>, String> {
    let selected = selected_network(data)?;
    let names = list_networks(data)?;
    if names.is_empty() {
        return Ok(Some(format!("no networks yet (selected: {selected})")));
    }
    let mut lines = Vec::with_capacity(names.len());
    for name in names {
        let marker = if name == selected { '*' } else { ' ' };
        let peer_dir = network_dir(data, &name);
        let state = match probe_status(&peer_dir, PROBE_TIMEOUT).await {
            Ok(status) => format!(
                "running  peer {}  active crawls {}",
                status.peer_id, status.active_crawls
            ),
            Err(ProbeError::TimedOut) => "unresponsive".to_owned(),
            Err(ProbeError::NotRunning | ProbeError::Failed(_)) => "stopped".to_owned(),
        };
        lines.push(format!("{marker} {name}  {state}"));
    }
    Ok(Some(lines.join("\n")))
}

fn format_status(network: &str, status: &StatusInfo) -> String {
    [
        format!("network {network}"),
        format!("peer {}", status.peer_id),
        "status running".to_owned(),
        format!("active crawls {}", status.active_crawls),
    ]
    .join("\n")
}

async fn run_peer_start(data: &Path, network: &str) -> Result<Option<String>, String> {
    let peer_dir = network_dir(data, network);
    match probe_status(&peer_dir, PROBE_TIMEOUT).await {
        Ok(_) => return Err(format!("peer for {network} is already running")),
        Err(ProbeError::TimedOut) => {
            return Err(format!("peer control socket for {network} is unresponsive"));
        }
        Err(ProbeError::NotRunning) => {}
        Err(ProbeError::Failed(error)) => return Err(error.to_string()),
    }
    fs::create_dir_all(&peer_dir).map_err(|error| format!("{}: {error}", peer_dir.display()))?;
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
    command
        .arg("--data")
        .arg(data)
        .arg("--network")
        .arg(network)
        .args(["peer", "run"]);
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

async fn run_command(cli: Owc) -> Result<Option<String>, String> {
    let data_flag = cli.data.clone();
    let network_flag = cli.network.clone();
    let data = resolve_data_dir(cli.data)?;
    match cli.command {
        Command::Status => {
            let network = resolve_network(&data, network_flag.as_deref())?;
            let peer_dir = network_dir(&data, &network);
            let status = timeout(PROBE_TIMEOUT, async {
                Client::connect(&peer_dir).await?.status().await
            })
            .await
            .map_err(|_| format!("peer control socket for {network} timed out"))?
            .map_err(|error| {
                format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
            })?;
            Ok(Some(format_status(&network, &status)))
        }
        Command::Sql { query, file } => {
            let sql = match (query, file) {
                (Some(query), _) => query,
                (None, Some(path)) => fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?,
                (None, None) => unreachable!("clap requires a query or --file"),
            };
            let network = resolve_network(&data, network_flag.as_deref())?;
            let peer_dir = network_dir(&data, &network);
            let started = Instant::now();
            let mut answer = QueryAnswer {
                columns: Vec::new(),
                rows: Vec::new(),
            };
            Client::connect(&peer_dir)
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?
                .sql(sql, |part| {
                    answer.columns = part.columns;
                    answer.rows.extend(part.rows);
                })
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?;
            Ok(Some(answer_table(&answer, started.elapsed())))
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
            let network = resolve_network(&data, network_flag.as_deref())?;
            let peer_dir = network_dir(&data, &network);
            Client::connect(&peer_dir)
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?
                .crawls(
                    crawls,
                    |event| eprintln!("{}", log_line(&event)),
                    |report| {
                        let _ = std::io::stderr().flush();
                        println!("{}", crawl_summary(&report));
                    },
                )
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?;
            Ok(None)
        }
        Command::Peer { command } => match command {
            PeerCommand::Diary { limit, .. } => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                reads::diary(&network_dir(&data, &network), usize::from(limit)).map(Some)
            }
            PeerCommand::Verify => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let dir = network_dir(&data, &network);
                if !dir.join(owc_keys::PEER_KEY_FILE).is_file() {
                    return Err(format!("no peer key for network {network:?}"));
                }
                let count = owc_store::Store::open(&dir)
                    .and_then(|store| store.verify())
                    .map_err(|error| format!("verifying {network}: {error}"))?;
                Ok(Some(verified(count, &network)))
            }
            PeerCommand::Convert { name } => {
                validate_network_name(&name)?;
                let network = resolve_network(&data, network_flag.as_deref())?;
                let owc = std::env::current_exe().map_err(|error| error.to_string())?;
                let program = ParseProgram::new(owc, ParseLimits::default());
                let count = owc_store::convert(
                    &network_dir(&data, &network),
                    &network_dir(&data, &name),
                    &program,
                )
                .map_err(|error| format!("converting {network}: {error}"))?;
                Ok(Some(format!(
                    "{}; {network} is unchanged",
                    verified(count, &name)
                )))
            }
            PeerCommand::Start => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                run_peer_start(&data, &network).await
            }
            PeerCommand::Run => {
                ignore_hangup();
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let owc = std::env::current_exe()
                    .map_err(|error| format!("finding owc executable: {error}"))?;
                let program = ParseProgram::new(owc, ParseLimits::default());
                serve(peer_dir, Fetcher::new(), program, shutdown_signal()).await?;
                Ok(None)
            }
            PeerCommand::Stop => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .stop()
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                Ok(Some("peer stopped".to_owned()))
            }
        },
        Command::Network { command } => match command {
            NetworkCommand::List { json: true } => reads::networks(&data).await.map(Some),
            NetworkCommand::List { json: false } => run_network_list(&data).await,
            NetworkCommand::Use { name } => {
                set_selected_network(&data, &name)?;
                Ok(Some(format!("selected network: {name}")))
            }
            NetworkCommand::Create { name, no_start } => {
                validate_network_name(&name)?;
                let peer_dir = network_dir(&data, &name);
                if peer_dir.exists() {
                    return Err(format!("network {name} already exists on this machine"));
                }
                let key = PeerKey::load_or_create(&peer_dir)
                    .map_err(|error| format!("{}: {error}", peer_dir.display()))?;
                let mut lines = vec![
                    format!("network {name}"),
                    format!("peer {}", hex(&key.public())),
                ];
                if !no_start && let Some(started) = run_peer_start(&data, &name).await? {
                    lines.push(started);
                }
                Ok(Some(lines.join("\n")))
            }
        },
    }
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
        Ok(Some(output)) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("owc: {error}");
            ExitCode::FAILURE
        }
    }
}
