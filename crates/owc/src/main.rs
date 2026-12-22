mod reads;
mod replace;
mod setup;

use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::Duration;

use clap::{ArgGroup, Parser, Subcommand};
use owc::daemon::serve;
use owc::display::{Theme, short_id, write_stderr, write_stdout};
use owc::format::{
    answer_table, crawl_file, crawl_summary, doctor_report, format_client_error, log_line,
    parse_crawl_request,
};
use owc::network::{Membership, Network, Protection};
use owc_control::{
    Client, ClientError, CrawlArgs, QueryAnswer, StatusInfo, peer_dir, prepare_run_dir,
    resolve_data_dir,
};
use owc_fetcher::Fetcher;
use setup::Start;
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const PEERS_TIMEOUT: Duration = Duration::from_secs(15);

/// Open Web Corpus: the public web, kept as tables.
#[derive(Parser)]
#[command(
    name = "owc",
    version,
    after_help = "IP Geolocation by DB-IP (https://db-ip.com/) · Country Lite, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)"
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
    /// Show this peer, its contribution and its direct neighbours.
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
        /// A file holding the SQL query.
        #[arg(long)]
        file: Option<PathBuf>,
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
    #[command(about = "Ask a question about your network using your local AI harness")]
    Ai {
        #[arg(
            long,
            help = "Harness name (claude, codex, antigravity) or ACP agent command to use instead of automatic detection"
        )]
        agent: Option<String>,
        #[arg(
            long,
            help = "Enable the crawl tool for this session (read-only by default)"
        )]
        allow_crawl: bool,
        #[arg(required = true, num_args = 1.., help = "Question to ask")]
        prompt: Vec<String>,
    },
    #[command(
        about = "Run a stdio MCP server (sql, crawl, status, visualize) for the connected peer"
    )]
    Mcp {
        #[arg(
            long,
            help = "Disable the crawl tool so only sql, status and visualize can run"
        )]
        read_only: bool,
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
    #[command(about = "Install the browser this release renders pages with")]
    Browser {
        #[command(subcommand)]
        command: BrowserCommand,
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
    #[command(about = "List crawls started or watched by my fleet")]
    List {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Add a crawl to my fleet’s crawl list without fetching pages")]
    Watch {
        #[arg(value_name = "SITE/NAME")]
        name: String,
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
}

#[derive(Subcommand)]
enum NetworkCommand {
    #[command(about = "Start a new network and its first peer")]
    Create {
        #[command(flatten)]
        protection: Protection,
        /// Optional display label, not an invitation or folder name.
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        start: Start,
    },
    #[command(
        about = "Print a network invitation for someone else's fleet. Never includes your fleet secret"
    )]
    Invite,
}

#[derive(Subcommand)]
enum FleetCommand {
    #[command(
        about = "Save your fleet secret to a new private file. Anyone with it can act as your fleet"
    )]
    Backup(PrivateFile),
    #[command(about = "Write a fleet invitation for your own computer. Contains your fleet secret")]
    Invite(FleetInvite),
    #[command(about = "Review and add your own Linux computer to this fleet over verified SSH")]
    Add(setup::Add),
    #[command(
        about = "Remove one peer ID in your fleet. Anyone with the fleet secret can still create a new peer"
    )]
    Remove { peer_id: String },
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

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Peers {
    Expected,
    Known,
    Unwatched,
}

async fn run_peer_start(data: &Path, peers: Peers) -> Result<Option<String>, String> {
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
            let theme = Theme::for_stdout();
            let started = format!(
                "{} Peer started ({} · peer {})",
                theme.ok("✓"),
                reads::network_heading(info.name.as_deref(), &network),
                short_id(&info.peer_id)
            );
            let others = info.fleet_ids.keys().any(|id| *id != info.peer_id);
            if peers == Peers::Unwatched {
                return Ok(Some(started));
            }
            if peers == Peers::Known && !others {
                return Ok(Some(format!(
                    "{started}\nNo other peers yet. Invite someone with `owc network invite`."
                )));
            }
            if info.neighbours.is_empty() {
                write_stderr(&Theme::for_stderr().muted("Looking for other peers…"));
            }
            let neighbours = wait_for_neighbours(&peer_dir, info.neighbours.len()).await;
            return Ok(Some(if neighbours == 0 {
                format!(
                    "{started}\nStill looking for other peers in the background. Check with `owc status`."
                )
            } else {
                format!(
                    "{started}\nConnected to {neighbours} other {}.",
                    if neighbours == 1 { "peer" } else { "peers" }
                )
            }));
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
        socket: Some(socket),
    } = cli.command
    {
        owc::mcp::serve_stdio(owc::mcp::PeerTarget::Socket(socket), cli.data, read_only).await?;
        return Ok(ExitCode::SUCCESS);
    }
    let data_flag = cli.data.clone();
    let data = resolve_data_dir(cli.data)?;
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
            let board = Client::connect(&peer_dir)
                .await
                .map_err(client_error)?
                .reports()
                .await
                .map_err(client_error)?;
            Ok(Some(reads::board(
                board,
                json,
                full,
                all,
                io::stdout().is_terminal(),
                &Theme::for_stdout(),
            )))
        }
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
                CrawlCommand::Watch { name } => {
                    let status = client.watch_crawl(name).await.map_err(client_error)?;
                    Ok(Some(format!("Watching {}/{}", status.site, status.name)))
                }
                CrawlCommand::List { json } => {
                    reads::crawls(client, &peer_dir, json).await.map(Some)
                }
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
                ignore_hangup();
                serve(peer_dir, Fetcher::new(), shutdown_signal()).await?;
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
                    client.invite().await.map_err(client_error)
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
            FleetCommand::Add(add) => add.run(&peer_dir).await,
            FleetCommand::Remove { peer_id } => {
                Client::connect(&peer_dir)
                    .await
                    .map_err(client_error)?
                    .remove(peer_id)
                    .await
                    .map_err(client_error)?;
                Ok(Some(
                    "Peer ID removed. Anyone with the fleet secret can still create a new peer."
                        .into(),
                ))
            }
        },
        Command::Ai {
            agent,
            allow_crawl,
            prompt,
        } => {
            owc::ai::run(owc::ai::RunOptions {
                data_dir: data,
                data_flag,
                prompt: prompt.join(" "),
                agent_override: agent,
                allow_crawl,
            })
            .await?;
            Ok(None)
        }
        Command::Mcp { read_only, .. } => {
            owc::mcp::serve_stdio(owc::mcp::PeerTarget::Dir(peer_dir), data_flag, read_only)
                .await?;
            Ok(None)
        }
        Command::Network { command } => match command {
            NetworkCommand::Create {
                name,
                protection,
                start,
            } => {
                start
                    .create(&data, data_flag.as_deref(), name, protection)
                    .await
            }
            NetworkCommand::Invite => invite().await.map(Some),
        },
        Command::Browser { command } => match command {
            BrowserCommand::Install => owc_browser::Browsers::new(&data)
                .install()
                .await
                .map(|folder| {
                    Some(format!(
                        "Browser {} is installed in {}",
                        owc_browser::pin().version,
                        folder.display()
                    ))
                })
                .map_err(|error| format!("{error:#}")),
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
    }?;
    if let Some(output) = output {
        write_stdout(&output);
    }
    Ok(ExitCode::SUCCESS)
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
