use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{ArgGroup, Parser, Subcommand};
use owc::daemon::{DaemonOptions, NetOptions, serve_with_options};
use owc::format::{
    answer_table, crawl_file, crawl_summary, log_line, parse_crawl_request, start_command_hint,
};
use owc_control::{
    Client, ClientError, CrawlArgs, ListInfo, NetworkRecordView, NetworkSettingsInput, Offer,
    PeerReach, QueryAnswer, StatusInfo, check_legacy_layout, list_networks, network_dir,
    parse_bandwidth, parse_size, prepare_run_dir, resolve_data_dir, resolve_network,
    selected_network, set_selected_network, validate_network_name,
};
use owc_fetcher::Fetcher;
use owc_membership::{
    NetworkSettings, create_network, format_id, initialize_join, parse_id, validate_note,
};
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
        #[arg(long, conflicts_with = "file")]
        limit: Option<u64>,
        /// A file of up to 10,000 patterns, one per line, each with its own --limit or --from if wanted.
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
        /// Address of a peer in the network to join.
        #[arg(long)]
        address: Option<String>,
        /// Network id of the network to join (64 hex characters).
        #[arg(long)]
        network_id: Option<String>,
        /// Optional note for the network's admins, up to 280 characters.
        #[arg(long)]
        note: Option<String>,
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
        /// How long a shift lasts, in seconds. It cannot be changed later.
        #[arg(long)]
        shift_secs: Option<u64>,
    },
    /// Print the current network record.
    Show,
    /// Print the list of reliable peers in force, and the librarians it gives a shelf.
    Reliable {
        /// The shelf to name the librarians of, by the site name it starts at. The first shelf starts at the empty name.
        #[arg(long, default_value = "")]
        shelf: String,
    },
    /// Sign a new first list of reliable peers from the peers that answer, after a disaster (owners).
    Restart,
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
    if let Some(network_id) = status.network_id.as_deref() {
        lines.push(format!("network id {network_id}"));
    }
    if let Some(member_id) = status.member_id.as_deref() {
        lines.push(format!("member {member_id}"));
    }
    if let Some(role) = status.role.as_deref() {
        lines.push(format!("role {role}"));
    }
    if let Some(version) = status.network_record_version
        && version > 0
    {
        lines.push(format!("network record version {version}"));
    }
    if let Some(reach) = status.reach.as_deref() {
        lines.push(format!("reach {reach}"));
    }
    if let Some(peers) = status.connected_peers {
        lines.push(format!("peers {peers}"));
    }
    if let Some(peer_members) = status.peer_members.as_deref()
        && !peer_members.is_empty()
    {
        let formatted: Vec<String> = peer_members
            .iter()
            .map(|(peer, member)| format!("{peer} (member {member})"))
            .collect();
        lines.push(format!("connected peers {}", formatted.join(", ")));
    }
    if let Some(neighbours) = status.neighbours.as_deref()
        && !neighbours.is_empty()
    {
        lines.push(format!("neighbours {}", neighbours.join(", ")));
    }
    if let Some(announcements) = status.announcements {
        let fingerprint = status.announcements_fingerprint.as_deref().unwrap_or("");
        lines.push(format!(
            "announcements {announcements} fingerprint {}",
            &fingerprint[..fingerprint.len().min(16)]
        ));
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
            let offer = Offer::load(&peer_dir)?;
            Ok(Some(format!(
                "{}\n{}",
                format_status(&network, &status),
                offer.summary()
            )))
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
            PeerCommand::Join {
                address,
                network_id,
                note,
                code,
                no_start,
            } => {
                if code.is_some() {
                    return not_built("owc peer join --code");
                }
                let address = address.ok_or_else(|| {
                    "provide --address <multiaddr> and --network-id <id> to join a network"
                        .to_owned()
                })?;
                let _: Multiaddr = address
                    .parse()
                    .map_err(|error| format!("invalid --address {address}: {error}"))?;
                let network_id_hex = network_id.ok_or_else(|| {
                    "provide --network-id <id> to verify the network you are joining".to_owned()
                })?;
                let network_id = parse_id(&network_id_hex).map_err(|e| e.to_string())?;
                let note = validate_note(note).map_err(|e| e.to_string())?;
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let loaded =
                    initialize_join(&peer_dir, network_id, vec![address], note, now_millis())?;
                let mut lines = vec![
                    "fetching pages uses this connection's network address; sites may rate-limit or challenge it".to_owned(),
                    format!("network {network}"),
                    format!("network id {}", format_id(&network_id)),
                    format!("member {}", format_id(&loaded.member_key.public())),
                    format!("peer {}", format_id(&loaded.peer_key.public())),
                ];
                if !no_start {
                    let started = run_peer_start(&data, &network, &[], &[], false).await?;
                    if let Some(msg) = started {
                        lines.push(msg);
                    }
                }
                lines.push("access request prepared; check approval with `owc status`".to_owned());
                Ok(Some(lines.join("\n")))
            }
            PeerCommand::Add => not_built("owc peer add"),
            PeerCommand::List => not_built("owc peer list"),
            PeerCommand::Offer {
                peer,
                storage,
                bandwidth,
                cores,
                memory,
                asking_members,
            } => {
                if peer.is_some() {
                    return not_built("remote peer control (--peer)");
                }
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                if !peer_dir.is_dir() {
                    return Err(format!(
                        "network {network} has no peer on this machine; start one with `{}`",
                        start_command_hint(data_flag.as_deref(), network_flag.as_deref())
                    ));
                }
                let mut offer = Offer::load(&peer_dir)?;
                let before = offer.clone();
                if let Some(storage) = storage {
                    offer.storage_bytes = Some(parse_size(&storage)?);
                }
                if let Some(bandwidth) = bandwidth {
                    offer.bandwidth_bytes_per_day = Some(parse_bandwidth(&bandwidth)?);
                }
                if let Some(cores) = cores {
                    if cores == 0 {
                        return Err("--cores must be at least 1".to_owned());
                    }
                    offer.cores = Some(cores);
                }
                if let Some(memory) = memory {
                    offer.memory_bytes = Some(parse_size(&memory)?);
                }
                if let Some(asking_members) = asking_members {
                    offer.asking_members = Some(asking_members);
                }
                if offer != before {
                    offer.save(&peer_dir)?;
                }
                Ok(Some(offer.lines().join("\n")))
            }
            PeerCommand::Leave { .. } => not_built("owc peer leave"),
        },
        Command::Network { command } => match command {
            NetworkCommand::List => run_network_list(&data).await,
            NetworkCommand::Use { name } => {
                set_selected_network(&data, &name)?;
                Ok(Some(format!("selected network: {name}")))
            }
            NetworkCommand::Create {
                name,
                no_start,
                shift_secs,
            } => {
                validate_network_name(&name)?;
                let peer_dir = network_dir(&data, &name);
                let mut settings = NetworkSettings::default_for(&name);
                if let Some(shift_secs) = shift_secs {
                    settings.list.shift_secs = shift_secs;
                    settings.list.long_period_secs = settings.list.long_period_secs.max(shift_secs);
                    settings.list.short_period_secs =
                        settings.list.short_period_secs.max(shift_secs);
                }
                let loaded = create_network(&peer_dir, settings, now_millis())?;
                let mut lines = vec![
                    format!("network {name}"),
                    format!("network id {}", format_id(&loaded.state.network_id())),
                    format!("member {}", format_id(&loaded.member_key.public())),
                    format!("peer {}", format_id(&loaded.peer_key.public())),
                ];
                if !no_start {
                    let started = run_peer_start(&data, &name, &[], &[], false).await?;
                    if let Some(msg) = started {
                        lines.push(msg);
                    }
                }
                Ok(Some(lines.join("\n")))
            }
            NetworkCommand::Reliable { shelf } => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let list = Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .list(shelf)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                Ok(Some(format_list(&list)))
            }
            NetworkCommand::Restart => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .restart_list()
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                Ok(Some(
                    "signed a new first list of reliable peers from the peers that answered"
                        .to_owned(),
                ))
            }
            NetworkCommand::Show => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let record = Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .network_show()
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                Ok(Some(format_network_record(&record)))
            }
            NetworkCommand::Edit { file, yes } => {
                let network = resolve_network(&data, network_flag.as_deref())?;
                let peer_dir = network_dir(&data, &network);
                let current = Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .network_show()
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                let text = match file {
                    Some(path) => fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?,
                    None => edit_settings_in_editor(&current)?,
                };
                let updated = parse_settings_overrides(&current, &text)?;
                let diff_lines = settings_diff(&current, &updated);
                if diff_lines.is_empty() {
                    return Ok(Some("no changes".to_owned()));
                }
                if !yes {
                    for line in &diff_lines {
                        eprintln!("{line}");
                    }
                    eprint!(
                        "publish network record version {}? [y/N] ",
                        current.version + 1
                    );
                    let _ = io::stderr().flush();
                    let mut answer = String::new();
                    io::stdin()
                        .read_line(&mut answer)
                        .map_err(|error| format!("reading confirmation: {error}"))?;
                    let normalized = answer.trim().to_ascii_lowercase();
                    if normalized != "y" && normalized != "yes" {
                        return Ok(Some("cancelled".to_owned()));
                    }
                }
                let published = Client::connect(&peer_dir)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?
                    .network_edit(updated)
                    .await
                    .map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                Ok(Some(format_network_record(&published)))
            }
        },
        Command::Member { command } => {
            let network = resolve_network(&data, network_flag.as_deref())?;
            let peer_dir = network_dir(&data, &network);
            let client = Client::connect(&peer_dir).await.map_err(|error| {
                format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
            })?;
            match command {
                MemberCommand::Requests => {
                    let requests = client.member_requests().await.map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                    if requests.is_empty() {
                        return Ok(Some("no pending access requests".to_owned()));
                    }
                    let lines: Vec<String> = requests
                        .into_iter()
                        .map(|req| match req.note {
                            Some(note) => format!("{}  {note}", req.member_id),
                            None => req.member_id,
                        })
                        .collect();
                    Ok(Some(lines.join("\n")))
                }
                MemberCommand::Approve { member } => {
                    client
                        .member_approve(member.clone())
                        .await
                        .map_err(|error| {
                            format_client_error(
                                error,
                                data_flag.as_deref(),
                                network_flag.as_deref(),
                            )
                        })?;
                    Ok(Some(format!("approved member {member}")))
                }
                MemberCommand::Remove { member } => {
                    client
                        .member_remove(member.clone())
                        .await
                        .map_err(|error| {
                            format_client_error(
                                error,
                                data_flag.as_deref(),
                                network_flag.as_deref(),
                            )
                        })?;
                    Ok(Some(format!("removed member {member}")))
                }
                MemberCommand::MakeAdmin { member } => {
                    let record =
                        client
                            .member_make_admin(member.clone())
                            .await
                            .map_err(|error| {
                                format_client_error(
                                    error,
                                    data_flag.as_deref(),
                                    network_flag.as_deref(),
                                )
                            })?;
                    Ok(Some(format!(
                        "made {member} an admin (network record version {})",
                        record.version
                    )))
                }
                MemberCommand::RemoveAdmin { member } => {
                    let record =
                        client
                            .member_remove_admin(member.clone())
                            .await
                            .map_err(|error| {
                                format_client_error(
                                    error,
                                    data_flag.as_deref(),
                                    network_flag.as_deref(),
                                )
                            })?;
                    Ok(Some(format!(
                        "removed admin role from {member} (network record version {})",
                        record.version
                    )))
                }
                MemberCommand::MakeOwner { member } => {
                    let record =
                        client
                            .member_make_owner(member.clone())
                            .await
                            .map_err(|error| {
                                format_client_error(
                                    error,
                                    data_flag.as_deref(),
                                    network_flag.as_deref(),
                                )
                            })?;
                    Ok(Some(format!(
                        "made {member} an owner (network record version {})",
                        record.version
                    )))
                }
                MemberCommand::StepDown => {
                    let record = client.member_step_down().await.map_err(|error| {
                        format_client_error(error, data_flag.as_deref(), network_flag.as_deref())
                    })?;
                    Ok(Some(format!(
                        "stepped down as owner (network record version {})",
                        record.version
                    )))
                }
            }
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn format_list(list: &ListInfo) -> String {
    let mut lines = vec![
        format!("shift = {}", list.shift),
        format!("restart = {}", list.restart),
        format!("fingerprint = {}", list.fingerprint),
        format!("fixed = {}", list.fixed),
        format!("notes = {} of {} watchers", list.notes, list.watchers.len()),
        format!("ranked = {}", list.ranked),
        format!("reliable = {}", list.reliable.len()),
    ];
    for peer in &list.reliable {
        lines.push(format!(
            "reliable peer {} member {} score {:.6} open {} bandwidth {}",
            peer.peer,
            peer.member,
            f64::from(peer.score) / 1_000_000.0,
            peer.open,
            peer.bandwidth
        ));
    }
    for watcher in &list.watchers {
        lines.push(format!("watcher {watcher}"));
    }
    lines.push(format!(
        "librarians of shelf {:?} = {}",
        list.shelf,
        list.librarians.join(" ")
    ));
    lines.join("\n")
}

fn format_network_record(record: &NetworkRecordView) -> String {
    let mut lines = vec![
        format!("network_id = {}", record.network_id),
        format!("version = {}", record.version),
        format!("name = {}", record.name),
        format!("rules = {}", record.rules),
        format!("honour_robots_txt = {}", record.honour_robots_txt),
        format!("browser_rendering = {}", record.browser_rendering),
        format!(
            "per_peer_requests_per_sec = {}",
            record.per_peer_requests_per_sec
        ),
        format!(
            "per_network_requests_per_sec = {}",
            record.per_network_requests_per_sec
        ),
        format!("max_crawl_pages = {}", record.max_crawl_pages),
        format!("max_document_bytes = {}", record.max_document_bytes),
        format!("max_parse_memory_bytes = {}", record.max_parse_memory_bytes),
        format!("max_parse_time_secs = {}", record.max_parse_time_secs),
        format!("copies = {}", record.copies),
        format!("shift_secs = {}", record.shift_secs),
        format!("watchers = {}", record.watchers),
        format!("reliable_one_in = {}", record.reliable_one_in),
        format!("long_period_secs = {}", record.long_period_secs),
        format!("short_period_secs = {}", record.short_period_secs),
        format!("bandwidth_cap = {}", record.bandwidth_cap),
        format!("owners = {}", record.owners.join(", ")),
        format!("admins = {}", record.admins.join(", ")),
    ];
    if !record.former_admins.is_empty() {
        lines.push(format!(
            "former_admins = {}",
            record.former_admins.join(", ")
        ));
    }
    lines.push(format!("signed_by = {}", record.signed_by));
    lines.join("\n")
}

fn escape_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_single_line(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    return Err(format!("unsupported escape sequence \\{other}"));
                }
                None => return Err("trailing backslash in value".to_owned()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn settings_diff(current: &NetworkRecordView, updated: &NetworkSettingsInput) -> Vec<String> {
    let mut changes = Vec::new();
    if current.name != updated.name {
        changes.push(format!("name: {} -> {}", current.name, updated.name));
    }
    if current.rules != updated.rules {
        changes.push(format!(
            "rules: {} -> {}",
            escape_single_line(&current.rules),
            escape_single_line(&updated.rules)
        ));
    }
    if current.honour_robots_txt != updated.honour_robots_txt {
        changes.push(format!(
            "honour_robots_txt: {} -> {}",
            current.honour_robots_txt, updated.honour_robots_txt
        ));
    }
    if current.browser_rendering != updated.browser_rendering {
        changes.push(format!(
            "browser_rendering: {} -> {}",
            current.browser_rendering, updated.browser_rendering
        ));
    }
    if current.per_peer_requests_per_sec != updated.per_peer_requests_per_sec {
        changes.push(format!(
            "per_peer_requests_per_sec: {} -> {}",
            current.per_peer_requests_per_sec, updated.per_peer_requests_per_sec
        ));
    }
    if current.per_network_requests_per_sec != updated.per_network_requests_per_sec {
        changes.push(format!(
            "per_network_requests_per_sec: {} -> {}",
            current.per_network_requests_per_sec, updated.per_network_requests_per_sec
        ));
    }
    if current.max_crawl_pages != updated.max_crawl_pages {
        changes.push(format!(
            "max_crawl_pages: {} -> {}",
            current.max_crawl_pages, updated.max_crawl_pages
        ));
    }
    if current.max_document_bytes != updated.max_document_bytes {
        changes.push(format!(
            "max_document_bytes: {} -> {}",
            current.max_document_bytes, updated.max_document_bytes
        ));
    }
    if current.max_parse_memory_bytes != updated.max_parse_memory_bytes {
        changes.push(format!(
            "max_parse_memory_bytes: {} -> {}",
            current.max_parse_memory_bytes, updated.max_parse_memory_bytes
        ));
    }
    if current.max_parse_time_secs != updated.max_parse_time_secs {
        changes.push(format!(
            "max_parse_time_secs: {} -> {}",
            current.max_parse_time_secs, updated.max_parse_time_secs
        ));
    }
    if current.copies != updated.copies {
        changes.push(format!("copies: {} -> {}", current.copies, updated.copies));
    }
    if current.shift_secs != updated.shift_secs {
        changes.push(format!(
            "shift_secs: {} -> {}",
            current.shift_secs, updated.shift_secs
        ));
    }
    if current.watchers != updated.watchers {
        changes.push(format!(
            "watchers: {} -> {}",
            current.watchers, updated.watchers
        ));
    }
    if current.reliable_one_in != updated.reliable_one_in {
        changes.push(format!(
            "reliable_one_in: {} -> {}",
            current.reliable_one_in, updated.reliable_one_in
        ));
    }
    if current.long_period_secs != updated.long_period_secs {
        changes.push(format!(
            "long_period_secs: {} -> {}",
            current.long_period_secs, updated.long_period_secs
        ));
    }
    if current.short_period_secs != updated.short_period_secs {
        changes.push(format!(
            "short_period_secs: {} -> {}",
            current.short_period_secs, updated.short_period_secs
        ));
    }
    if current.bandwidth_cap != updated.bandwidth_cap {
        changes.push(format!(
            "bandwidth_cap: {} -> {}",
            current.bandwidth_cap, updated.bandwidth_cap
        ));
    }
    changes
}

fn format_editable_settings(record: &NetworkRecordView) -> String {
    [
        format!("name = {}", record.name),
        format!("rules = {}", escape_single_line(&record.rules)),
        format!("honour_robots_txt = {}", record.honour_robots_txt),
        format!("browser_rendering = {}", record.browser_rendering),
        format!(
            "per_peer_requests_per_sec = {}",
            record.per_peer_requests_per_sec
        ),
        format!(
            "per_network_requests_per_sec = {}",
            record.per_network_requests_per_sec
        ),
        format!("max_crawl_pages = {}", record.max_crawl_pages),
        format!("max_document_bytes = {}", record.max_document_bytes),
        format!("max_parse_memory_bytes = {}", record.max_parse_memory_bytes),
        format!("max_parse_time_secs = {}", record.max_parse_time_secs),
        format!("copies = {}", record.copies),
        format!("shift_secs = {}", record.shift_secs),
        format!("watchers = {}", record.watchers),
        format!("reliable_one_in = {}", record.reliable_one_in),
        format!("long_period_secs = {}", record.long_period_secs),
        format!("short_period_secs = {}", record.short_period_secs),
        format!("bandwidth_cap = {}", record.bandwidth_cap),
    ]
    .join("\n")
        + "\n"
}

fn parse_bool(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("invalid boolean for {key}: {other}")),
    }
}

fn parse_settings_overrides(
    current: &NetworkRecordView,
    text: &str,
) -> Result<NetworkSettingsInput, String> {
    let mut settings = NetworkSettingsInput {
        name: current.name.clone(),
        rules: current.rules.clone(),
        honour_robots_txt: current.honour_robots_txt,
        browser_rendering: current.browser_rendering,
        per_peer_requests_per_sec: current.per_peer_requests_per_sec,
        per_network_requests_per_sec: current.per_network_requests_per_sec,
        max_crawl_pages: current.max_crawl_pages,
        max_document_bytes: current.max_document_bytes,
        max_parse_memory_bytes: current.max_parse_memory_bytes,
        max_parse_time_secs: current.max_parse_time_secs,
        copies: current.copies,
        shift_secs: current.shift_secs,
        watchers: current.watchers,
        reliable_one_in: current.reliable_one_in,
        long_period_secs: current.long_period_secs,
        short_period_secs: current.short_period_secs,
        bandwidth_cap: current.bandwidth_cap,
    };
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected `key = value`", idx + 1));
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "name" => settings.name = value.to_owned(),
            "rules" => settings.rules = unescape_single_line(value)?,
            "honour_robots_txt" => settings.honour_robots_txt = parse_bool(key, value)?,
            "browser_rendering" => settings.browser_rendering = parse_bool(key, value)?,
            "per_peer_requests_per_sec" => {
                settings.per_peer_requests_per_sec =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "per_network_requests_per_sec" => {
                settings.per_network_requests_per_sec =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_crawl_pages" => {
                settings.max_crawl_pages =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_document_bytes" => {
                settings.max_document_bytes =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_parse_memory_bytes" => {
                settings.max_parse_memory_bytes =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "max_parse_time_secs" => {
                settings.max_parse_time_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "copies" => {
                settings.copies = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "shift_secs" => {
                settings.shift_secs = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "watchers" => {
                settings.watchers = value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "reliable_one_in" => {
                settings.reliable_one_in =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "long_period_secs" => {
                settings.long_period_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "short_period_secs" => {
                settings.short_period_secs =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }
            "bandwidth_cap" => {
                settings.bandwidth_cap =
                    value.parse().map_err(|e| format!("invalid {key}: {e}"))?;
            }

            other => return Err(format!("unknown network setting {other:?}")),
        }
    }
    Ok(settings)
}

fn edit_settings_in_editor(current: &NetworkRecordView) -> Result<String, String> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_owned());
    let mut parts = editor.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| "EDITOR/VISUAL is empty".to_owned())?;
    let args: Vec<&str> = parts.collect();
    let base = std::env::temp_dir();
    let mut path = None;
    let mut file = None;
    for attempt in 0..32u32 {
        let candidate = base.join(format!(
            "owc-network-edit-{}-{}-{attempt}.txt",
            std::process::id(),
            now_millis()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(opened) => {
                path = Some(candidate);
                file = Some(opened);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("{}: {error}", candidate.display())),
        }
    }
    let (Some(path), Some(mut file)) = (path, file) else {
        return Err("could not create temporary editor file".to_owned());
    };
    if let Err(error) = file.write_all(format_editable_settings(current).as_bytes()) {
        let _ = fs::remove_file(&path);
        return Err(format!("{}: {error}", path.display()));
    }
    drop(file);
    let status = ProcessCommand::new(program)
        .args(&args)
        .arg(&path)
        .status()
        .map_err(|error| {
            let _ = fs::remove_file(&path);
            format!("running {editor}: {error}")
        })?;
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()));
    let _ = fs::remove_file(&path);
    if !status.success() {
        return Err(format!("{editor} exited with {status}"));
    }
    text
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
