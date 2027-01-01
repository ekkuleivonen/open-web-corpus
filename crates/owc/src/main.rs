mod computers;
mod reads;
mod replace;
mod setup;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::Duration;

use clap::{ArgGroup, Parser, Subcommand, ValueEnum};
use owc::daemon::{DaemonOptions, FleetAutoUpdate, ServeOutcome, serve_with_update};
use owc::display::{Theme, short_id, write_stderr, write_stdout};
use owc::format::{
    answer_delimited, answer_json, answer_jsonl, answer_table, crawl_file, crawl_summary,
    doctor_report, format_client_error, log_line, parse_crawl_request,
};
use owc::network::{Membership, Network, SOLO_REFUSAL};
use owc_control::{
    Client, ClientError, CrawlArgs, DeleteViewRequest, PROTOCOL_VERSION, QueryAnswer,
    SaveViewRequest, StatusInfo, peer_dir, prepare_run_dir, resolve_data_dir,
};
use owc_fetcher::Fetcher;
use setup::Start;
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const PEERS_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, ValueEnum)]
enum SqlOutputFormat {
    Table,
    Json,
    Jsonl,
    Csv,
    Tsv,
}

/// Open Web Corpus: the public web, kept as tables.
#[derive(Parser)]
#[command(
    name = "owc",
    version,
    after_help = "IP Geolocation by DB-IP (https://db-ip.com/) · Country Lite, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)\nData-centre addresses from OpenASN · owc notices prints the credits and licences"
)]
struct Owc {
    /// Where OWC keeps its data. Defaults to ~/.local/share/owc.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Show current peer reports on this network’s board")]
    Board {
        #[arg(long, help = "Print JSON instead")]
        json: bool,
        #[arg(long, help = "Show full 64-character peer IDs and all peers")]
        full: bool,
        #[arg(long, help = "Show all peers without truncating for the terminal")]
        all: bool,
    },
    /// Show this peer, its contribution and its neighbours.
    Status {
        #[arg(long, help = "Print JSON instead")]
        json: bool,
        #[arg(long, help = "Show full 64-character IDs and every known peer")]
        full: bool,
    },
    /// Show this peer's recent events, oldest first.
    Logs {
        /// Print JSON instead, newest first.
        #[arg(long)]
        json: bool,
        /// How many recent events to show, from 1 to 250.
        #[arg(long, default_value_t = owc_control::MAX_LOG_ENTRIES, value_parser = clap::value_parser!(u16).range(1..=i64::from(owc_control::MAX_LOG_ENTRIES)))]
        limit: u16,
        /// Show only events at this level and above.
        #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(owc_control::LOG_LEVELS))]
        level: Option<String>,
    },
    /// Check the running peer's captures, sealed files and local SQL inputs.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Look up a URL or search captured pages in the corpus")]
    Query {
        #[arg(long, help = "Print JSON instead")]
        json: bool,
        #[arg(
            long,
            value_parser = clap::value_parser!(u32).range(1..=200),
            help = "Maximum number of results to show, from 1 to 200"
        )]
        limit: Option<u32>,
        #[arg(
            required = true,
            num_args = 1..,
            help = "URL or query terms (supports site:, page:, pattern:)"
        )]
        input: Vec<String>,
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
        /// A file holding the SQL query, or '-' to read from standard input.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Output format: table, json, jsonl, csv or tsv.
        #[arg(long, value_enum, default_value_t = SqlOutputFormat::Table)]
        format: SqlOutputFormat,
        /// Print JSON instead of a table.
        #[arg(long, conflicts_with = "format")]
        json: bool,
        /// Exit non-zero if any holder is missing or captures await indexing.
        #[arg(long)]
        require_complete: bool,
    },
    /// Ask for a crawl of an address pattern.
    #[command(subcommand_negates_reqs=true, args_conflicts_with_subcommands=true, group(
        ArgGroup::new("crawl_input")
            .required(true)
            .multiple(false)
            .args(["pattern", "file"])
    ))]
    Crawl {
        /// The address pattern, such as '*.example.com/*' or 'http://example.com/docs/*'.
        pattern: Option<String>,
        #[command(subcommand)]
        command: Option<CrawlCommand>,
        /// The page to start from, instead of the pattern's own start.
        #[arg(long, conflicts_with = "file")]
        from: Option<String>,
        /// The most pages to capture, up to 1,000,000. Also used as default with --file.
        #[arg(long)]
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
    #[command(
        about = "Join with either invitation. Paste it at the hidden prompt, not on the command line"
    )]
    Join {
        #[arg(long, help = "Read the invitation from redirected standard input")]
        stdin: bool,
        #[arg(
            long,
            help = "Recover your fleet with a network invitation and matching backup"
        )]
        fleet_secret: Option<PathBuf>,
        #[command(flatten)]
        start: Start,
    },
    #[command(
        about = "Run a stdio MCP server (sql, crawl, status, visualize, save_view, delete_view) for the connected peer"
    )]
    Mcp {
        #[arg(
            long,
            help = "Disable crawl, save_view and delete_view so only sql, status and visualize can run"
        )]
        read_only: bool,
        #[arg(long, help = "Disable the crawl tool")]
        no_crawl: bool,
        #[arg(long, help = "Disable the save_view and delete_view tools")]
        no_views: bool,
        #[arg(
            long,
            help = "Connect directly to a control Unix socket instead of a local data directory"
        )]
        socket: Option<PathBuf>,
    },
    #[command(about = "Start a new network or invite another person")]
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
    #[command(about = "List, inspect, save or delete documented views under views.*")]
    View {
        #[command(subcommand)]
        command: ViewCommand,
    },
    #[command(about = "Print the credits and licences for the data-centre addresses")]
    Notices,
    #[command(about = "Install the browser this release renders pages with")]
    Browser {
        #[command(subcommand)]
        command: BrowserCommand,
    },
    #[command(about = "Check for a newer OWC release and upgrade this installation")]
    Update {
        #[arg(
            long,
            help = "Check whether a newer release is available without installing it"
        )]
        check: bool,
        #[arg(long, help = "Print JSON instead")]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ViewCommand {
    #[command(about = "List saved views under views.*")]
    List {
        #[arg(long, help = "Print JSON instead")]
        json: bool,
    },
    #[command(about = "Show a saved view’s SQL, description, columns and dependencies")]
    Show {
        #[arg(help = "View name under views.*")]
        name: String,
        #[arg(long, help = "Print JSON instead")]
        json: bool,
    },
    #[command(
        about = "Save or validate a view under views.*",
        group(
            ArgGroup::new("view_sql_input")
                .required(true)
                .multiple(false)
                .args(["sql", "file"])
        )
    )]
    Save {
        #[arg(help = "View name under views.*")]
        name: String,
        #[arg(help = "The SELECT query for the view")]
        sql: Option<String>,
        #[arg(long, help = "Read the SELECT query from a file")]
        file: Option<PathBuf>,
        #[arg(long, help = "Short description of what the view means")]
        description: Option<String>,
        #[arg(
            long = "description-file",
            conflicts_with = "description",
            help = "Read the view description from a file"
        )]
        description_file: Option<PathBuf>,
        #[arg(
            long = "column",
            value_name = "NAME=DESCRIPTION",
            help = "Describe an output column (repeatable)"
        )]
        columns: Vec<String>,
        #[arg(long, help = "Overwrite an existing view with the same name")]
        replace: bool,
        #[arg(long, help = "Validate the view without saving it")]
        dry_run: bool,
        #[arg(long, help = "Print JSON instead")]
        json: bool,
    },
    #[command(about = "Delete a saved view")]
    Delete {
        #[arg(help = "View name under views.*")]
        name: String,
        #[arg(long, help = "Also delete views that depend on this view")]
        cascade: bool,
        #[arg(long, help = "Print JSON instead")]
        json: bool,
    },
}

#[derive(Subcommand)]
enum BrowserCommand {
    #[command(
        about = "Download and check this release’s browser. Works without a peer and does nothing if it is already installed"
    )]
    Install,
    #[command(
        about = "Allow the browser to run without its OS sandbox when the system blocks sandboxing"
    )]
    AllowWithoutSandbox,
    #[command(about = "Require the browser’s OS sandbox (default)")]
    RequireSandbox,
}

#[derive(Subcommand)]
enum CrawlCommand {
    #[command(about = "List crawls started on this computer")]
    List {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Check a saved crawl without fetching pages")]
    Status {
        #[arg(long)]
        json: bool,
        #[arg(value_name = "SITE/NAME")]
        name: String,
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
    #[command(about = "Hand over this computer’s pages and delete its peer")]
    Delete {
        #[arg(long, hide = true, conflicts_with_all = ["review", "reviewed", "yes"])]
        finish: Option<String>,
        #[arg(long, help = "Confirm without interactive review")]
        yes: bool,
        #[arg(long, help = "Delete even if pages would be lost")]
        discard: bool,
        #[arg(long, hide = true, conflicts_with = "reviewed")]
        review: bool,
        #[arg(long, hide = true)]
        reviewed: Option<String>,
    },
}

#[derive(Subcommand)]
enum NetworkCommand {
    #[command(about = "Start a new network and its first peer")]
    Create {
        /// Optional display label, not an invitation or folder name.
        #[arg(long)]
        name: Option<String>,
        #[arg(
            long,
            conflicts_with = "name",
            help = "Start in solo mode without creating a shareable network"
        )]
        solo: bool,
        #[command(flatten)]
        start: Start,
    },
    #[command(
        about = "Print a network invitation for someone else's fleet. Never includes your fleet secret"
    )]
    Invite {
        #[arg(
            long,
            help = "Change the network's name first. Refused once someone has joined"
        )]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum FleetCommand {
    #[command(
        about = "Save your fleet secret to a new private file. Anyone with it can act as your fleet"
    )]
    Backup(PrivateFile),
    #[command(about = "Write a fleet invitation for your own computer. Contains your fleet secret")]
    Invite(FleetInvite),
    #[command(about = "Add your own Linux computer over SSH, installing OWC there if needed")]
    Add(computers::Add),
    #[command(about = "Remove one of your computers. With --over, OWC there is reset")]
    Remove(computers::Remove),
}

#[derive(clap::Args)]
struct PrivateFile {
    file: PathBuf,
    #[arg(long, hide = true)]
    expected_peer: Option<String>,
}

#[derive(clap::Args)]
struct FleetInvite {
    #[arg(required_unless_present = "stdout", conflicts_with = "stdout")]
    file: Option<PathBuf>,
    #[arg(long, hide = true)]
    expected_peer: Option<String>,
    #[arg(long, hide = true, requires = "expected_peer")]
    stdout: bool,
}

fn strip_view_schema(name: &str) -> &str {
    name.strip_prefix("views.").unwrap_or(name)
}

fn parse_column_descriptions(columns: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    let mut descriptions = BTreeMap::new();
    for entry in columns {
        let Some((name, description)) = entry.split_once('=') else {
            return Err(format!(
                "invalid --column value '{entry}': expected NAME=DESCRIPTION"
            ));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(format!(
                "invalid --column value '{entry}': column name must not be empty"
            ));
        }
        if descriptions
            .insert(name.to_owned(), description.to_owned())
            .is_some()
        {
            return Err(format!("duplicate --column description for '{name}'"));
        }
    }
    Ok(descriptions)
}

fn load_membership(
    dir: &Path,
    expected_peer: Option<&str>,
) -> Result<(Membership, owc_keys::SecretKey), String> {
    let (saved, peer) = Membership::load(dir)?;
    if expected_peer.is_some_and(|id| id != saved.peer.to_string()) {
        return Err("the peer changed; confirm the connection again".into());
    }
    Ok((saved, peer))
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

#[cfg(unix)]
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

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(unix)]
fn ignore_hangup() {
    use tokio::signal::unix::{SignalKind, signal};
    if let Ok(mut hangup) = signal(SignalKind::hangup()) {
        tokio::spawn(async move { while hangup.recv().await.is_some() {} });
    }
}

#[cfg(not(unix))]
fn ignore_hangup() {}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Peers {
    Known,
    Unwatched,
}

async fn finish_peer_start(
    peer_dir: &Path,
    network: &str,
    info: StatusInfo,
    peers: Peers,
) -> Result<Option<String>, String> {
    let theme = Theme::for_stdout();
    let started = if info.is_solo() {
        format!(
            "{} Solo peer started (peer {})",
            theme.ok("✓"),
            short_id(&info.peer_id)
        )
    } else {
        format!(
            "{} Peer started ({} · peer {})",
            theme.ok("✓"),
            reads::network_heading(info.name.as_deref(), network),
            short_id(&info.peer_id)
        )
    };
    let others = info.fleet_ids.keys().any(|id| *id != info.peer_id);
    if peers == Peers::Unwatched || info.is_solo() {
        return Ok(Some(started));
    }
    if !others && info.contacts.is_none() {
        return Ok(Some(format!(
            "{started}\nNo other peers yet. Invite someone with `owc network invite`."
        )));
    }
    if info.neighbours.is_empty() {
        write_stderr(&Theme::for_stderr().muted("Looking for other peers…"));
    }
    let neighbours = wait_for_neighbours(peer_dir, info.neighbours.len()).await;
    Ok(Some(
        if let Some(waiting) = info.waiting().filter(|_| neighbours == 0) {
            format!("{started}\n{waiting} Paste it with `owc join`.")
        } else if neighbours == 0 {
            format!(
                "{started}\nStill looking for other peers in the background. Check with `owc status`."
            )
        } else {
            format!(
                "{started}\nConnected to {neighbours} other {}.",
                if neighbours == 1 { "peer" } else { "peers" }
            )
        },
    ))
}

async fn run_peer_start(data: &Path, peers: Peers) -> Result<Option<String>, String> {
    let peer_dir = peer_dir(data);
    let saved = {
        let _setup_lock = if data.try_exists().map_err(|e| e.to_string())? {
            let lock = replace::lock_setup(data)?;
            replace::recover_staged_solo_locked(data)?;
            Some(lock)
        } else {
            None
        };
        let (saved, _) = Membership::load(&peer_dir)?;
        saved
    };
    let network = saved.network.id();
    match probe_status(&peer_dir, PROBE_TIMEOUT).await {
        Ok(_) => return Err(format!("peer for {network} is already running")),
        Err(ProbeError::TimedOut) => {
            return Err(format!("peer control socket for {network} is unresponsive"));
        }
        Err(ProbeError::NotRunning) => {}
        Err(ProbeError::Failed(ClientError::Incompatible(version)))
            if version < PROTOCOL_VERSION =>
        {
            return Err(
                "an older peer is running; stop it with `owc peer stop`, then start it again"
                    .into(),
            );
        }
        Err(ProbeError::Failed(error)) => return Err(error.to_string()),
    }
    let run_dir =
        prepare_run_dir(&peer_dir).map_err(|error| format!("{}: {error}", peer_dir.display()))?;
    let log_path = run_dir.join("peer.log");
    let log_offset = fs::metadata(&log_path).map_or(0, |meta| meta.len());
    let exe =
        std::env::current_exe().map_err(|error| format!("finding owc executable: {error}"))?;

    match owc_control::service::start_if_default(data, &exe, &log_path)? {
        owc_control::service::StartOutcome::Managed { notice } => {
            if let Some(notice) = notice {
                write_stderr(&notice);
            }
            let deadline = Instant::now() + START_TIMEOUT;
            loop {
                let now = Instant::now();
                let failed = owc_control::service::is_failed(data);
                if failed || now >= deadline {
                    let detail = {
                        let logged = recent_log(&log_path, log_offset);
                        if logged.is_empty() {
                            owc_control::service::failure_detail(data)
                        } else {
                            logged
                        }
                    };
                    let _ = owc_control::service::disable_and_stop(data);
                    if detail.is_empty() {
                        return Err(format!("peer for {network} did not become ready in time"));
                    }
                    return Err(format!(
                        "peer for {network} did not become ready in time: {detail}"
                    ));
                }
                let remaining = deadline.saturating_duration_since(now);
                if let Ok(info) = probe_status(&peer_dir, remaining.min(PROBE_TIMEOUT)).await {
                    return finish_peer_start(&peer_dir, &network, info, peers).await;
                }
                sleep(Duration::from_millis(20)).await;
            }
        }
        owc_control::service::StartOutcome::Fallback { notice } => {
            write_stderr(&notice);
        }
        owc_control::service::StartOutcome::Registered
        | owc_control::service::StartOutcome::NotDefaultDataDir => {}
    }

    let mut log_options = OpenOptions::new();
    log_options.create(true).append(true);
    #[cfg(unix)]
    log_options.mode(0o600);
    let log_stdout = log_options
        .open(&log_path)
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    let log_stderr = log_stdout
        .try_clone()
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    #[cfg(unix)]
    let (mut child, child_pid) = {
        let mut command = ProcessCommand::new(exe);
        command
            .arg("--data")
            .arg(data)
            .args(["peer", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_stdout))
            .stderr(Stdio::from(log_stderr))
            .process_group(0);
        let child = command
            .spawn()
            .map_err(|error| format!("starting peer: {error}"))?;
        let pid = child.id();
        (child, pid)
    };
    #[cfg(windows)]
    let (child, child_pid) = {
        let mut launch = win_custody::Launch::new(&exe);
        launch
            .arg("--data")
            .arg(data)
            .args(["peer", "run"])
            .stdout(&log_stdout)
            .stderr(&log_stderr)
            .creation_flags(0x0000_0200);
        let child = launch
            .spawn()
            .map_err(|error| format!("starting peer: {error}"))?;
        let pid = child
            .pid()
            .map_err(|error| format!("starting peer: {error}"))?;
        (child, pid)
    };
    #[cfg(not(any(unix, windows)))]
    let (mut child, child_pid) = {
        let mut command = ProcessCommand::new(exe);
        command
            .arg("--data")
            .arg(data)
            .args(["peer", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_stdout))
            .stderr(Stdio::from(log_stderr));
        let child = command
            .spawn()
            .map_err(|error| format!("starting peer: {error}"))?;
        let pid = child.id();
        (child, pid)
    };

    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        #[cfg(not(windows))]
        let exited = child
            .try_wait()
            .map_err(|error| format!("checking peer process: {error}"))?
            .map(|status| status.to_string());
        #[cfg(windows)]
        let exited = child
            .exit_code()
            .map_err(|error| format!("checking peer process: {error}"))?
            .map(|code| format!("exit code: {code}"));
        if let Some(status) = exited {
            let detail = recent_log(&log_path, log_offset);
            if detail.is_empty() {
                return Err(format!("peer exited with {status}"));
            }
            return Err(format!("peer exited with {status}: {detail}"));
        }
        let now = Instant::now();
        if now >= deadline {
            #[cfg(not(windows))]
            {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(windows)]
            {
                let _ = child.terminate(1);
                let _ = child.wait(Some(Duration::from_secs(5)));
            }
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
            return finish_peer_start(&peer_dir, &network, info, peers).await;
        }
        sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_neighbours(peer_dir: &Path, mut neighbours: usize) -> usize {
    let deadline = Instant::now() + PEERS_TIMEOUT;
    while neighbours == 0 && Instant::now() < deadline {
        sleep(Duration::from_millis(250)).await;
        if let Ok(info) = probe_status(peer_dir, PROBE_TIMEOUT).await {
            neighbours = info.neighbours.len();
        }
    }
    neighbours
}

fn recent_log(path: &Path, offset: u64) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let start = (offset as usize).min(bytes.len());
    String::from_utf8_lossy(&bytes[start..]).trim().to_owned()
}

async fn run_command(cli: Owc) -> Result<ExitCode, String> {
    if let Command::Mcp {
        read_only,
        no_crawl,
        no_views,
        socket: Some(socket),
    } = cli.command
    {
        owc::mcp::serve_stdio(
            owc::mcp::PeerTarget::Socket(socket),
            cli.data,
            !read_only && !no_crawl,
            !read_only && !no_views,
        )
        .await?;
        return Ok(ExitCode::SUCCESS);
    }
    let data_flag = cli.data.clone();
    let data = resolve_data_dir(cli.data)?;
    let peer_dir = peer_dir(&data);
    let client_error = |error| format_client_error(error, data_flag.as_deref());
    let invite = async |name: Option<String>| {
        timeout(PROBE_TIMEOUT, async {
            Client::connect(&peer_dir).await?.invite(name).await
        })
        .await
        .map_err(|_| "peer control socket is unresponsive")?
        .map_err(client_error)
    };
    let output = match cli.command {
        Command::Join {
            stdin,
            fleet_secret,
            start,
        } => {
            start
                .join(&data, data_flag.as_deref(), stdin, fleet_secret)
                .await
        }
        Command::Status { json, full } => {
            match reads::status(
                &peer_dir,
                data_flag.as_deref(),
                json,
                full,
                &Theme::for_stdout(),
                &Theme::for_stderr(),
            )
            .await?
            {
                reads::StatusOutput::Running(text) => Ok(Some(text)),
                reads::StatusOutput::Offline(text) => {
                    write_stderr(&text);
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        Command::Board { json, full, all } => {
            let (board, browser) = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .reports_with_browser()
                .await
                .map_err(client_error)?;
            Ok(Some(reads::board(
                board,
                browser.as_ref(),
                json,
                full,
                all,
                io::stdout().is_terminal(),
                &Theme::for_stdout(),
            )))
        }
        Command::Logs { json, limit, level } => {
            let logs = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .logs(limit, level.as_deref())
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
        Command::Query { json, limit, input } => {
            let reply = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .query(input.join(" "), limit)
                .await
                .map_err(client_error)?;
            Ok(Some(reads::query(
                reply,
                json,
                io::stdout().is_terminal(),
                &Theme::for_stdout(),
            )))
        }
        Command::Sql {
            query,
            file,
            format,
            json,
            require_complete,
        } => {
            let sql = match (query, file) {
                (Some(query), _) => query,
                (None, Some(path)) if path.as_os_str() == "-" => {
                    let mut buf = String::new();
                    io::stdin()
                        .read_to_string(&mut buf)
                        .map_err(|error| format!("stdin: {error}"))?;
                    buf
                }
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
            let elapsed = started.elapsed();
            let effective = if json { SqlOutputFormat::Json } else { format };
            let output = match effective {
                SqlOutputFormat::Table => answer_table(&answer, elapsed, status.clone()),
                SqlOutputFormat::Json => answer_json(&answer, elapsed, &status),
                SqlOutputFormat::Jsonl => {
                    write_stderr(&format!(
                        "({} rows, {:.1} s, {status})\n",
                        answer.rows.len(),
                        elapsed.as_secs_f64()
                    ));
                    answer_jsonl(&answer)
                }
                SqlOutputFormat::Csv => {
                    write_stderr(&format!(
                        "({} rows, {:.1} s, {status})\n",
                        answer.rows.len(),
                        elapsed.as_secs_f64()
                    ));
                    answer_delimited(&answer, ',')
                }
                SqlOutputFormat::Tsv => {
                    write_stderr(&format!(
                        "({} rows, {:.1} s, {status})\n",
                        answer.rows.len(),
                        elapsed.as_secs_f64()
                    ));
                    answer_delimited(&answer, '\t')
                }
            };
            if require_complete && !status.is_complete() {
                write_stdout(&format!("{output}\n"));
                return Err(format!("incomplete coverage: {status}"));
            }
            Ok(Some(output))
        }
        Command::Crawl {
            command: Some(command),
            ..
        } => {
            let client = Client::connect(&peer_dir).await.map_err(client_error)?;
            match command {
                CrawlCommand::Status { name, json } => {
                    let status = client.crawl_status(name).await.map_err(client_error)?;
                    Ok(Some(if json {
                        serde_json::json!(status).to_string()
                    } else {
                        status.text
                    }))
                }
                CrawlCommand::List { json } => reads::crawls(client, json).await.map(Some),
            }
        }
        Command::Crawl {
            command: None,
            pattern,
            from,
            limit,
            file,
        } => {
            let crawls = match (pattern, file) {
                (_, Some(path)) => {
                    let mut parsed = crawl_file(
                        &fs::read_to_string(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?,
                    )
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                    if let Some(default_limit) = limit {
                        for entry in &mut parsed {
                            if entry.limit.is_none() {
                                entry.limit = Some(default_limit);
                            }
                        }
                    }
                    parsed
                }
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
                .crawls_with_updates_until(
                    crawls,
                    |event| eprint!("{}", log_line(&event) + "\n"),
                    |report| {
                        let _ = std::io::stderr().flush();
                        println!("{}", crawl_summary(&report));
                    },
                    |message| eprintln!("{message}"),
                    |error| eprintln!("owc: {error}"),
                    tokio::signal::ctrl_c(),
                )
                .await
                .map_err(client_error)?;
            Ok(None)
        }
        Command::Peer { command } => match command {
            PeerCommand::Start => run_peer_start(&data, Peers::Known).await,
            PeerCommand::Run => {
                owc::network::check_deletion(&peer_dir)?;
                ignore_hangup();
                let logs = owc_logs::subscriber(&peer_dir)
                    .map_err(|error| format!("cannot open the logs: {error}"))?;
                tracing::subscriber::set_global_default(logs)
                    .map_err(|error| format!("cannot start the logs: {error}"))?;
                let fleet_auto_update = (!owc_update::updates_disabled())
                    .then(|| {
                        owc_update::current_target()
                            .ok()
                            .map(|target_triple| FleetAutoUpdate {
                                source: owc_update::ReleaseSource::from_env(),
                                current_version: env!("CARGO_PKG_VERSION").to_owned(),
                                target_triple: target_triple.to_owned(),
                                install_path: std::env::current_exe().ok(),
                                target_path_override: None,
                                poll_interval: Duration::from_secs(15),
                                jitter_max: Duration::from_secs(30),
                                run_browser_install: true,
                            })
                    })
                    .flatten();
                let options = DaemonOptions {
                    fleet_auto_update,
                    ..DaemonOptions::default()
                };
                let log_path = peer_dir.join(owc_control::RUN_DIR).join("peer.log");
                match serve_with_update(peer_dir, Fetcher::new(), options, shutdown_signal())
                    .await?
                {
                    ServeOutcome::Stopped => Ok(None),
                    ServeOutcome::RestartForUpdate { executable, .. } => {
                        owc_control::service::refresh_executable_if_installed(
                            &data,
                            &executable,
                            &log_path,
                        );
                        #[cfg(unix)]
                        {
                            let mut command = ProcessCommand::new(&executable);
                            if let Some(dir) = data_flag.as_deref() {
                                command.arg("--data").arg(dir);
                            }
                            let error = command.args(["peer", "run"]).exec();
                            Err(format!("could not restart owc after fleet update: {error}"))
                        }
                        #[cfg(windows)]
                        {
                            let log_stdout = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&log_path)
                                .ok();
                            let log_stderr =
                                log_stdout.as_ref().and_then(|file| file.try_clone().ok());
                            let mut launch = win_custody::Launch::new(&executable);
                            if let Some(dir) = data_flag.as_deref() {
                                launch.arg("--data").arg(dir);
                            }
                            launch
                                .args(["peer", "run"])
                                .creation_flags(0x0800_0000 | 0x0000_0200);
                            if let (Some(stdout), Some(stderr)) =
                                (log_stdout.as_ref(), log_stderr.as_ref())
                            {
                                launch.stdout(stdout).stderr(stderr);
                            }
                            launch.spawn().map_err(|error| {
                                format!("could not restart owc after fleet update: {error}")
                            })?;
                            Ok(None)
                        }
                        #[cfg(not(any(unix, windows)))]
                        {
                            let mut command = ProcessCommand::new(&executable);
                            if let Some(dir) = data_flag.as_deref() {
                                command.arg("--data").arg(dir);
                            }
                            command
                                .args(["peer", "run"])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null());
                            command.spawn().map_err(|error| {
                                format!("could not restart owc after fleet update: {error}")
                            })?;
                            Ok(None)
                        }
                    }
                }
            }
            PeerCommand::Stop => replace::stop(&data, data_flag.as_deref()).await,
            PeerCommand::Delete {
                finish: Some(id),
                discard,
                ..
            } => replace::finish_deletion(&data, &id, discard).await,
            PeerCommand::Delete {
                finish: None,
                review,
                reviewed,
                yes,
                discard,
            } => replace::delete(&data, review, reviewed, yes, discard).await,
        },
        Command::Fleet { command } => match command {
            FleetCommand::Backup(output) => {
                load_membership(&peer_dir, output.expected_peer.as_deref())?
                    .0
                    .fleet_secret(&peer_dir)?
                    .save(&output.file)
                    .map_err(|e| e.to_string())?;
                Ok(Some("Fleet secret saved. Keep it private and safe.".into()))
            }
            FleetCommand::Invite(output) => {
                if output.stdout && std::io::stdout().is_terminal() {
                    return Err("refusing to write a fleet invitation to a terminal".into());
                }
                let (saved, peer) = load_membership(&peer_dir, output.expected_peer.as_deref())?;
                if saved.solo {
                    return Err(SOLO_REFUSAL.into());
                }
                let ticket = timeout(PROBE_TIMEOUT, async {
                    let mut client = Client::connect(&peer_dir).await.map_err(client_error)?;
                    let current = client.check_target().await.map_err(client_error)?;
                    if current.peer_id != saved.peer.to_string()
                        || current.fleet_id != saved.fleet_id.to_string()
                        || current.network_id != saved.network.id()
                        || current.removed.contains(&current.peer_id)
                    {
                        return Err("Not a current member of this fleet.".into());
                    }
                    client.invite(None).await.map_err(client_error)
                })
                .await
                .map_err(|_| "peer control socket is unresponsive")??;
                if output.stdout {
                    let invitation = Zeroizing::new(Network::fleet_invitation(
                        &peer_dir, &saved, &peer, &ticket,
                    )?);
                    let mut stdout = std::io::stdout().lock();
                    stdout
                        .write_all(invitation.as_bytes())
                        .and_then(|()| stdout.flush())
                        .map_err(|error| format!("writing fleet invitation: {error}"))?;
                    Ok(None)
                } else {
                    let path = output
                        .file
                        .as_deref()
                        .expect("clap requires FILE or --stdout");
                    Network::invite_fleet(&peer_dir, &saved, &peer, &ticket, path)?;
                    Ok(Some("Fleet invitation saved. It contains your fleet secret. Transfer it privately to your own computer, then delete both copies.".into()))
                }
            }
            FleetCommand::Add(add) => add.run(&data).await,
            FleetCommand::Remove(remove) => remove.run(&data).await,
        },
        Command::Mcp {
            read_only,
            no_crawl,
            no_views,
            ..
        } => {
            owc::mcp::serve_stdio(
                owc::mcp::PeerTarget::Dir(peer_dir),
                data_flag,
                !read_only && !no_crawl,
                !read_only && !no_views,
            )
            .await?;
            Ok(None)
        }
        Command::Network { command } => match command {
            NetworkCommand::Create { name, solo, start } => {
                start.create(&data, data_flag.as_deref(), name, solo).await
            }
            NetworkCommand::Invite { name } => {
                let (saved, _) = Membership::load(&peer_dir)?;
                if saved.solo {
                    return Err(SOLO_REFUSAL.into());
                }
                invite(name).await.map(Some)
            }
        },
        Command::View { command } => match command {
            ViewCommand::List { json } => {
                let views = Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .list_views()
                    .await
                    .map_err(client_error)?;
                Ok(Some(reads::views_list(&views, json, &Theme::for_stdout())))
            }
            ViewCommand::Show { name, json } => {
                let lookup = strip_view_schema(&name);
                let views = Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .list_views()
                    .await
                    .map_err(client_error)?;
                let view = views
                    .iter()
                    .find(|view| view.name == lookup)
                    .ok_or_else(|| format!("view '{lookup}' not found"))?;
                Ok(Some(reads::view_detail(view, json, &Theme::for_stdout())))
            }
            ViewCommand::Save {
                name,
                sql,
                file,
                description,
                description_file,
                columns,
                replace,
                dry_run,
                json,
            } => {
                let sql = match (sql, file) {
                    (Some(sql), _) => sql,
                    (None, Some(path)) => fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?,
                    (None, None) => unreachable!("clap requires SQL or --file"),
                };
                let description = match (description, description_file) {
                    (Some(description), _) => description,
                    (None, Some(path)) => fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?,
                    (None, None) => String::new(),
                };
                let column_descriptions = parse_column_descriptions(columns)?;
                let view = Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .save_view(SaveViewRequest {
                        name,
                        sql,
                        description,
                        column_descriptions,
                        dry_run,
                        create_only: !replace,
                    })
                    .await
                    .map_err(client_error)?;
                if json && dry_run {
                    let mut value =
                        serde_json::to_value(&view).map_err(|error| error.to_string())?;
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("dry_run".to_owned(), serde_json::Value::Bool(true));
                    }
                    Ok(Some(value.to_string()))
                } else {
                    let theme = Theme::for_stdout();
                    let detail = reads::view_detail(&view, json, &theme);
                    Ok(Some(if !json && dry_run {
                        format!(
                            "{}\n\n{detail}",
                            theme.ok("Dry run passed — view not saved.")
                        )
                    } else {
                        detail
                    }))
                }
            }
            ViewCommand::Delete {
                name,
                cascade,
                json,
            } => {
                let name = strip_view_schema(&name).to_owned();
                let deleted = Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .delete_view(DeleteViewRequest { name, cascade })
                    .await
                    .map_err(client_error)?;
                Ok(Some(if json {
                    serde_json::to_string(&deleted).map_err(|error| error.to_string())?
                } else {
                    let names: Vec<String> = deleted
                        .into_iter()
                        .map(|view| format!("views.{view}"))
                        .collect();
                    format!("Deleted: {}", names.join(", "))
                }))
            }
        },
        Command::Notices => Ok(Some(
            include_str!("../data-centres/NOTICES.md")
                .trim_end()
                .to_owned(),
        )),
        Command::Browser { command } => match command {
            BrowserCommand::Install => {
                let folder = owc_browser::Browsers::new(&data)
                    .reinstall()
                    .await
                    .map_err(|error| format!("{error:#}"))?;
                Ok(Some(format!(
                    "Browser {} is installed in {}",
                    owc_browser::pin().version,
                    folder.display()
                )))
            }
            BrowserCommand::AllowWithoutSandbox | BrowserCommand::RequireSandbox => {
                let allow = matches!(command, BrowserCommand::AllowWithoutSandbox);
                match Client::connect(&peer_dir).await {
                    Ok(client) => {
                        client
                            .set_browser_sandbox(allow)
                            .await
                            .map_err(client_error)?;
                    }
                    Err(ClientError::NotRunning(_)) => {
                        owc_browser::Browsers::new(&data)
                            .set_allow_no_sandbox(allow)
                            .map_err(|error| format!("{error:#}"))?;
                    }
                    Err(error) => return Err(client_error(error)),
                }
                Ok(Some(if allow {
                    "Allowed the browser to run without its OS sandbox when the system blocks sandboxing."
                        .to_owned()
                } else {
                    "Required the browser’s OS sandbox for rendering pages.".to_owned()
                }))
            }
        },
        Command::Update { check, json } => {
            run_update(&data, data_flag.as_deref(), &peer_dir, check, json)
                .await
                .map(Some)
        }
    }?;
    if let Some(output) = output {
        write_stdout(&output);
    }
    Ok(ExitCode::SUCCESS)
}

async fn run_update(
    data: &Path,
    data_flag: Option<&Path>,
    peer_dir: &Path,
    check_only: bool,
    json: bool,
) -> Result<String, String> {
    let current = env!("CARGO_PKG_VERSION");
    let source = owc_update::ReleaseSource::from_env();
    if check_only {
        let outcome = owc_update::check_for_update(&source, current, Some(data))
            .await
            .map_err(|error| format!("could not check for updates: {error:#}"))?;
        if json {
            let value = match outcome {
                owc_update::CheckOutcome::Disabled => serde_json::json!({
                    "version": 1,
                    "current": current,
                    "status": "disabled",
                }),
                owc_update::CheckOutcome::UpToDate { current, latest } => serde_json::json!({
                    "version": 1,
                    "current": current,
                    "latest": latest,
                    "status": "upToDate",
                }),
                owc_update::CheckOutcome::Ahead { current, latest } => serde_json::json!({
                    "version": 1,
                    "current": current,
                    "latest": latest,
                    "status": "ahead",
                }),
                owc_update::CheckOutcome::UpdateAvailable { current, latest } => {
                    serde_json::json!({
                        "version": 1,
                        "current": current,
                        "latest": latest.version,
                        "url": latest.url,
                        "status": "updateAvailable",
                    })
                }
            };
            return Ok(value.to_string());
        }
        return Ok(match outcome {
            owc_update::CheckOutcome::Disabled => {
                format!(
                    "Update checks are disabled ({} is set). Current version: {current}.",
                    owc_update::NO_UPDATE_CHECK_ENV
                )
            }
            owc_update::CheckOutcome::UpToDate { current, .. } => {
                format!("owc {current} is up to date.")
            }
            owc_update::CheckOutcome::Ahead { current, latest } => {
                format!("owc {current} is ahead of the latest published release ({latest}).")
            }
            owc_update::CheckOutcome::UpdateAvailable { current, latest } => {
                format!(
                    "Update available: {} (current: {current})\nRun `owc update` to upgrade.\n{}",
                    latest.version, latest.url
                )
            }
        });
    }

    let exe = std::env::current_exe().map_err(|error| format!("cannot locate owc: {error}"))?;
    let install_path =
        owc_update::check_cli_install_target(&exe).map_err(|error| format!("{error:#}"))?;
    let target_triple = owc_update::current_target().map_err(|error| format!("{error:#}"))?;
    let outcome = owc_update::check_for_update(&source, current, Some(data))
        .await
        .map_err(|error| format!("could not check for updates: {error:#}"))?;
    let latest = match outcome {
        owc_update::CheckOutcome::Disabled => {
            return Err(format!(
                "update checks are disabled ({} is set); unset it to run `owc update`",
                owc_update::NO_UPDATE_CHECK_ENV
            ));
        }
        owc_update::CheckOutcome::UpToDate { current, latest } => {
            if json {
                return Ok(serde_json::json!({
                    "version": 1,
                    "current": current,
                    "latest": latest,
                    "status": "upToDate",
                    "updated": false,
                })
                .to_string());
            }
            return Ok(format!("owc {current} is already up to date."));
        }
        owc_update::CheckOutcome::Ahead { current, latest } => {
            if json {
                return Ok(serde_json::json!({
                    "version": 1,
                    "current": current,
                    "latest": latest,
                    "status": "ahead",
                    "updated": false,
                })
                .to_string());
            }
            return Ok(format!(
                "owc {current} is ahead of the latest published release ({latest})."
            ));
        }
        owc_update::CheckOutcome::UpdateAvailable { latest, .. } => latest,
    };

    let staged = owc_update::stage_cli(
        &source,
        current,
        &latest.version,
        target_triple,
        Some(data),
        true,
    )
    .await
    .map_err(|error| format!("{error:#}"))?;

    let mut restart_peer = false;
    match Client::connect(peer_dir).await {
        Ok(client) => {
            client.stop().await.map_err(|error| {
                format!(
                    "could not stop the running peer, so nothing was replaced: {}",
                    format_client_error(error, data_flag)
                )
            })?;
            replace::wait_stopped(peer_dir).await.map_err(|error| {
                format!(
                    "could not confirm the running peer stopped, so nothing was replaced: {error}"
                )
            })?;
            owc_control::service::stop_for_update(data).map_err(|error| {
                format!("could not stop the peer service, so nothing was replaced: {error}")
            })?;
            restart_peer = true;
        }
        Err(ClientError::NotRunning(_)) => {}
        Err(error) => {
            return Err(format!(
                "could not check the running peer, so nothing was replaced: {}",
                format_client_error(error, data_flag)
            ));
        }
    }

    if let Err(error) = owc_update::replace_executable(&staged.binary, None) {
        if restart_peer {
            let _ = run_peer_start(data, Peers::Known).await;
        }
        return Err(format!("{error:#}"));
    }

    if restart_peer {
        let mut command = ProcessCommand::new(&install_path);
        if let Some(dir) = data_flag {
            command.arg("--data").arg(dir);
        }
        command.args(["peer", "start"]).stdin(Stdio::null());
        if json {
            command.stdout(Stdio::null());
        }
        let status = command
            .status()
            .map_err(|error| {
                format!(
                    "updated owc to {}, but could not restart the peer: {error}. Start it with `owc peer start`.",
                    staged.version
                )
            })?;
        if !status.success() {
            return Err(format!(
                "updated owc to {}, but the peer did not start again. Start it with `owc peer start`.",
                staged.version
            ));
        }
    }

    if json {
        return Ok(serde_json::json!({
            "version": 1,
            "previous": current,
            "current": staged.version,
            "url": latest.url,
            "updated": true,
            "peerRestarted": restart_peer,
        })
        .to_string());
    }
    if restart_peer {
        Ok(format!(
            "Updated owc from {current} to {}.\nRestarted the peer.",
            staged.version
        ))
    } else {
        Ok(format!("Updated owc from {current} to {}.", staged.version))
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Owc::try_parse().unwrap_or_else(|error| {
        if error.use_stderr() && error.to_string().contains("owc3") {
            eprintln!("owc: do not put invitations on the command line. Use `owc join`.");
            std::process::exit(2);
        }
        error.exit()
    });
    match run_command(cli).await {
        Ok(code) => code,
        Err(error) => {
            write_stderr(&format!("owc: {error}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_column_descriptions;
    use std::collections::BTreeMap;

    #[test]
    fn parse_column_descriptions_handles_equals_and_rejects_bad_entries() {
        let parsed = parse_column_descriptions(vec![
            "site=Canonical site name".into(),
            "filter=a=b=c".into(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            BTreeMap::from([
                ("filter".into(), "a=b=c".into()),
                ("site".into(), "Canonical site name".into()),
            ])
        );
        assert!(parse_column_descriptions(vec!["missing_separator".into()]).is_err());
        assert!(parse_column_descriptions(vec!["=empty name".into()]).is_err());
        assert!(parse_column_descriptions(vec!["   =blank name".into()]).is_err());
        assert!(parse_column_descriptions(vec!["a=one".into(), "a=two".into()]).is_err());
    }
}
