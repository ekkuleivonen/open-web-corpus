use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::Duration;

use clap::{ArgGroup, Parser, Subcommand};
use owc::daemon::{DaemonOptions, NetOptions, serve_with_options};
use owc::format::{answer_table, crawl_summary, log_line, parse_crawl_request, start_command_hint};
use owc_control::{
    Client, ClientError, CrawlArgs, PeerReach, QueryAnswer, StatusInfo, check_legacy_layout,
    list_networks, network_dir, prepare_run_dir, resolve_data_dir, resolve_network,
    selected_network, set_selected_network,
};
use owc_fetcher::Fetcher;
use owc_net::Multiaddr;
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
    /// Where OWC keeps its data. Defaults to $XDG_DATA_HOME/owc, or ~/.local/share/owc.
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
    /// Show the network, your peers, what this peer is doing, and active crawls.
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
        #[arg(long)]
        limit: Option<u64>,
        /// A file of patterns, one per line.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Show what the network watches about its connections and reliable peers.
    Stats {
        /// Show numbers for the last 24 hours.
        #[arg(long = "24h")]
        last_24h: bool,
    },
    /// Remove a capture, page or host from the corpus, or lift an earlier removal.
    #[command(group(
        ArgGroup::new("remove_target")
            .required(true)
            .multiple(false)
            .args(["capture", "page", "host", "lift"])
    ))]
    Remove {
        /// Remove one capture by its capture id.
        #[arg(long)]
        capture: Option<String>,
        /// Remove one page and all its captures.
        #[arg(long)]
        page: Option<String>,
        /// Remove every page and capture from one host.
        #[arg(long)]
        host: Option<String>,
        /// Lift an earlier removal by its removal id.
        #[arg(long)]
        lift: Option<String>,
        /// A short note saying why.
        #[arg(long)]
        note: Option<String>,
    },
    /// Manage this machine's peer and your other peers in the network.
    Peer {
        #[command(subcommand)]
        command: PeerCommand,
    },
    /// Manage networks on this machine and this network's settings.
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
    /// Manage members, admins and owners in this network.
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
}

#[derive(Subcommand)]
enum PeerCommand {
    /// Start this peer in the background and wait until it is ready.
    Start {
        /// QUIC multiaddr to listen on (repeatable).
        #[arg(long)]
        listen: Vec<String>,
        /// Seed open peer QUIC multiaddr to connect to (repeatable).
        #[arg(long)]
        seed: Vec<String>,
        /// Do not ask the router to open a port when connecting to seeds.
        #[arg(long)]
        no_port_map: bool,
    },
    /// Run this peer in the foreground and listen on its control socket.
    Run {
        /// QUIC multiaddr to listen on (repeatable).
        #[arg(long)]
        listen: Vec<String>,
        /// Seed open peer QUIC multiaddr to connect to (repeatable).
        #[arg(long)]
        seed: Vec<String>,
        /// Do not ask the router to open a port when connecting to seeds.
        #[arg(long)]
        no_port_map: bool,
    },
    /// Stop a running peer cleanly, keeping its membership and data.
    Stop {
        /// Target another of your peers in this network by its peer id.
        #[arg(long)]
        peer: Option<String>,
    },
    /// Set up a peer on this machine, ask to join a network, and start it.
    #[command(group(
        ArgGroup::new("join_mode")
            .required(false)
            .multiple(false)
            .args(["address", "code"])
    ))]
    Join {
        /// Address of another network to join, instead of the main network.
        #[arg(long)]
        address: Option<String>,
        /// One-time code from `owc peer add` to link another of your machines.
        #[arg(long)]
        code: Option<String>,
        /// Do not start the peer automatically after joining.
        #[arg(long)]
        no_start: bool,
    },
    /// Show a one-time code for adding another machine as one of your peers.
    Add,
    /// List your peers in this network.
    List,
    /// Change what a peer offers and which sites it works on.
    Offer {
        /// Target another of your peers in this network by its peer id.
        #[arg(long)]
        peer: Option<String>,
        /// Storage offered, such as 500GB.
        #[arg(long)]
        storage: Option<String>,
        /// Bandwidth offered, such as 50GB/day.
        #[arg(long)]
        bandwidth: Option<String>,
        /// CPU cores offered.
        #[arg(long)]
        cores: Option<u32>,
        /// Memory offered, such as 8GB.
        #[arg(long)]
        memory: Option<String>,
        /// Minimum other sites linking to a site before this peer works on it.
        #[arg(long)]
        linking_sites: Option<u64>,
        /// Minimum members asking for a site before this peer works on it.
        #[arg(long)]
        asking_members: Option<u64>,
    },
    /// Leave the network gracefully, handing off parts and closing the router port.
    Leave {
        /// Target another of your peers in this network by its peer id.
        #[arg(long)]
        peer: Option<String>,
    },
}

#[derive(Subcommand)]
enum NetworkCommand {
    /// List the networks set up on this machine.
    List,
    /// Choose the selected network for commands on this machine.
    Use {
        /// Name of an existing network on this machine.
        name: String,
    },
    /// Start a new network of one, making you its first owner, and start its peer.
    Create {
        /// Name for the new network.
        name: String,
        /// Do not start the peer automatically after creating the network.
        #[arg(long)]
        no_start: bool,
    },
    /// Print the current network record.
    Show,
    /// Edit the network record, review the change, and publish a new version.
    Edit {
        /// Read the updated network record from a file instead of opening an editor.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Publish without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum MemberCommand {
    /// List pending access requests.
    Requests,
    /// Approve an access request by its member id.
    Approve {
        /// Member id to approve.
        member: String,
    },
    /// Remove a member and all of their peers from the network.
    Remove {
        /// Member id to remove.
        member: String,
    },
    /// Make a member an admin.
    MakeAdmin {
        /// Member id to promote.
        member: String,
    },
    /// Take the admin role away from an admin.
    RemoveAdmin {
        /// Admin's member id.
        member: String,
    },
    /// Make an admin an owner.
    MakeOwner {
        /// Admin's member id.
        member: String,
    },
    /// Give up your own owner role and remain an admin.
    StepDown,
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

fn not_built(command: &str) -> Result<Option<String>, String> {
    Err(format!("{command} is not built yet"))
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

fn parse_multiaddrs(flag: &str, values: &[String]) -> Result<Vec<Multiaddr>, String> {
    values
        .iter()
        .map(|value| {
            value
                .parse::<Multiaddr>()
                .map_err(|error| format!("invalid {flag} address {value}: {error}"))
        })
        .collect()
}

fn format_status(network: &str, status: &StatusInfo) -> String {
    let mut lines = vec![
        format!("network {network}"),
        format!("peer {}", status.peer_id),
        "status running".to_owned(),
    ];
    if let Some(reach) = status.reach.as_deref() {
        lines.push(format!("reach {reach}"));
    }
    if let Some(peers) = status.connected_peers {
        lines.push(format!("peers {peers}"));
    }
    if let Some(open_lines) = status.open_lines.as_deref()
        && !open_lines.is_empty()
    {
        lines.push(format!("open lines {}", open_lines.join(", ")));
    }
    if let Some(held) = status.held_lines
        && held > 0
    {
        lines.push(format!("holding lines {held}"));
    }
    if let Some(port) = status.mapped_port {
        lines.push(format!("mapped port {port}"));
    }
    if let Some(port_map) = status.port_map_status.as_deref() {
        if let Some(ip) = port_map.strip_prefix("cgnat:") {
            lines.push(format!("router carrier NAT ({ip})"));
        } else if let Some(reason) = port_map.strip_prefix("renewal_failed:") {
            lines.push(format!("router port renewal failed ({reason})"));
        }
    }
    if let Some(external) = status.external_addresses.as_deref()
        && !external.is_empty()
    {
        lines.push(format!("external {}", external.join(", ")));
    }
    if let Some(listen) = status.listen_addresses.as_deref()
        && !listen.is_empty()
    {
        lines.push(format!("listen {}", listen.join(", ")));
    }
    if let Some(peer_reach) = status.peer_reach()
        && peer_reach.is_not_open()
    {
        let hint = match status.port_map_status.as_deref() {
            Some(port_map) if port_map.starts_with("cgnat:") => {
                let ip = &port_map["cgnat:".len()..];
                format!(
                    "hint your router's outside address ({ip}) is behind carrier NAT (CGNAT); forwarding ports on your router will not open this peer, so use IPv6 or ask your ISP for a public address"
                )
            }
            Some("mapped") => {
                "hint your router opened a UDP port, but incoming traffic did not reach this peer; check upstream firewalls or carrier NAT, or use IPv6"
                    .to_owned()
            }
            Some(port_map) if port_map.starts_with("renewal_failed:") => {
                "hint renewing the router port failed; check UPnP on your router, or listen on a fixed UDP port (--listen /ip4/0.0.0.0/udp/<port>/quic-v1) and forward it, or use IPv6"
                    .to_owned()
            }
            _ => match peer_reach {
                PeerReach::Hard => {
                    "hint this peer is behind a hard NAT (different outside ports per destination); enable UPnP on your router, forward a fixed UDP port (--listen /ip4/0.0.0.0/udp/<port>/quic-v1), or use IPv6"
                        .to_owned()
                }
                PeerReach::Easy => {
                    "hint this peer is behind an easy NAT; enable UPnP on your router, or listen on a fixed UDP port (--listen /ip4/0.0.0.0/udp/<port>/quic-v1) and forward it, or use IPv6"
                        .to_owned()
                }
                _ => {
                    "hint enable UPnP on your router, or listen on a fixed UDP port (--listen /ip4/0.0.0.0/udp/<port>/quic-v1) and forward it, or use IPv6"
                        .to_owned()
                }
            },
        };
        lines.push(hint);
    }
    lines.push(format!("active crawls {}", status.active_crawls));
    lines.join("\n")
}

async fn run_peer_start(
    data: &Path,
    network: &str,
    listen: &[String],
    seed: &[String],
    no_port_map: bool,
) -> Result<Option<String>, String> {
    parse_multiaddrs("--listen", listen)?;
    parse_multiaddrs("--seed", seed)?;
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
    for addr in listen {
        command.arg("--listen").arg(addr);
    }
    for addr in seed {
        command.arg("--seed").arg(addr);
    }
    if no_port_map {
        command.arg("--no-port-map");
    }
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
    check_legacy_layout(&data)?;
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
            if file.is_some() {
                return not_built("owc crawl --file");
            }
            let pattern = pattern.expect("clap requires pattern or --file");
            let args = CrawlArgs {
                pattern,
                from,
                limit,
            };
            parse_crawl_request(&args)?;
            let network = resolve_network(&data, network_flag.as_deref())?;
            let peer_dir = network_dir(&data, &network);
            let report = Client::connect(&peer_dir)
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?
                .crawl(args, |event| eprintln!("{}", log_line(&event)))
                .await
                .map_err(|error| {
                    format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                })?;
            let _ = std::io::stderr().flush();
            Ok(Some(crawl_summary(&report)))
        }
        Command::Stats { .. } => not_built("owc stats"),
        Command::Remove { .. } => not_built("owc remove"),
        Command::Peer { command } => match command {
            PeerCommand::Start {
                listen,
                seed,
                no_port_map,
            } => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                run_peer_start(&data, &network, &listen, &seed, no_port_map).await
            }
            PeerCommand::Run {
                listen,
                seed,
                no_port_map,
            } => {
                ignore_hangup();
                let options = DaemonOptions {
                    net: Some(NetOptions {
                        listen: parse_multiaddrs("--listen", &listen)?,
                        seeds: parse_multiaddrs("--seed", &seed)?,
                        enable_igd: !no_port_map,
                    }),
                    ..DaemonOptions::default()
                };
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let owc = std::env::current_exe()
                    .map_err(|error| format!("finding owc executable: {error}"))?;
                let program = ParseProgram::new(owc, ParseLimits::default());
                serve_with_options(
                    peer_dir,
                    Fetcher::new(),
                    program,
                    options,
                    shutdown_signal(),
                )
                .await?;
                Ok(None)
            }
            PeerCommand::Stop { peer } => {
                if peer.is_some() {
                    return not_built("remote peer control (--peer)");
                }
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
            PeerCommand::Join { .. } => not_built("owc peer join"),
            PeerCommand::Add => not_built("owc peer add"),
            PeerCommand::List => not_built("owc peer list"),
            PeerCommand::Offer { .. } => not_built("owc peer offer"),
            PeerCommand::Leave { .. } => not_built("owc peer leave"),
        },
        Command::Network { command } => match command {
            NetworkCommand::List => run_network_list(&data).await,
            NetworkCommand::Use { name } => {
                set_selected_network(&data, &name)?;
                Ok(Some(format!("selected network: {name}")))
            }
            NetworkCommand::Create { .. } => not_built("owc network create"),
            NetworkCommand::Show => not_built("owc network show"),
            NetworkCommand::Edit { .. } => not_built("owc network edit"),
        },
        Command::Member { command } => match command {
            MemberCommand::Requests => not_built("owc member requests"),
            MemberCommand::Approve { .. } => not_built("owc member approve"),
            MemberCommand::Remove { .. } => not_built("owc member remove"),
            MemberCommand::MakeAdmin { .. } => not_built("owc member make-admin"),
            MemberCommand::RemoveAdmin { .. } => not_built("owc member remove-admin"),
            MemberCommand::MakeOwner { .. } => not_built("owc member make-owner"),
            MemberCommand::StepDown => not_built("owc member step-down"),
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
