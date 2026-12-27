use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take},
    process::{Child, ChildStdout, Command},
    task::JoinHandle,
    time::timeout,
};

pub const LOST: &str = "The connection was lost. Add the computer again to finish.";
const UPDATE: &str = "Check the data folder and update owc to a release compatible with this app. No existing installation was replaced.";
const NEWER: &str = "That computer has a newer OWC. Update this one first.";
pub const INVALID: &str = "Could not read the remote computer’s details.";
pub const KEY_LOGIN: &str = "This computer refused key login, and OWC doesn’t use passwords. Set up key login in a terminal with ssh-copy-id user@computer, then retry.";

pub fn refused_key_login(errors: &[u8]) -> bool {
    String::from_utf8_lossy(errors).contains("Permission denied (")
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Computer {
    pub ssh: String,
    pub user: String,
    pub home: String,
    pub arch: String,
    pub boot: String,
    pub hostname: String,
    pub installed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Preparation {
    Install,
    Update,
    Ready,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub computer: Computer,
    pub cores: u32,
    pub storage_mb: u64,
    pub preparation: Preparation,
    pub peer: Option<Peer>,
}

pub struct Request {
    pub computer: Computer,
    pub peer_id: Option<String>,
    pub again: bool,
    pub discard: bool,
}

impl Request {
    fn validate(&self, check: &Check) -> Result<(), String> {
        if self.computer != check.computer {
            return Err("The computer or installation changed. Check it again.".into());
        }
        if format!("{}/.local/share/owc/peer/run/owc.sock", self.computer.home).len() > 107 {
            return Err("Use a shorter folder name for the Linux socket.".into());
        }
        Ok(())
    }
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub const MANUAL: &str = "Cannot safely check this installation. On the remote computer, check owc status and stop the peer before updating manually.";

pub fn with_installer(script: &str) -> String {
    let installer = include_str!("../../../site/public/headless-install.sh");
    format!(
        r#"owc_installer() {{
    sh -c {} headless-install "$@"
}}
install_release() {{
    unset OWC_BASE_URL OWC_ARCH OWC_OS
    OWC_NO_BROWSER=1 OWC_NO_PATH=1 OWC_INSTALL_DIR="$tmpbin" OWC_VERSION={} owc_installer
}}
configure_path() {{
    unset OWC_OS
    OWC_INSTALL_DIR="$bin" owc_installer --path-only
}}
{}"#,
        quote(installer),
        env!("CARGO_PKG_VERSION"),
        script
    )
}

fn script(request: Option<&Request>) -> String {
    let body = with_installer(include_str!("setup.sh"));
    let action = match request {
        None => "check".to_string(),
        Some(r) if !r.computer.installed => "install".into(),
        Some(r) => [
            Some("join"),
            r.again.then_some("--again"),
            r.discard.then_some("--discard"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" "),
    };
    format!("exec sh -c {} setup {action}", quote(&body))
}

pub struct Remote {
    pub lost: &'static str,
    pub child: Child,
    output: BufReader<Take<ChildStdout>>,
    errors: Option<JoinHandle<Vec<u8>>>,
    notice: Option<String>,
}

impl Remote {
    pub fn open(command: Command, request: Option<&Request>) -> Result<Self, String> {
        Self::spawn(command, script(request))
    }

    pub async fn prepare(command: Command, request: &Request) -> Result<Option<Self>, String> {
        let mut remote = Self::spawn(command, script(Some(request)))?;
        let check = remote.check(request.computer.ssh.clone()).await?;
        request.validate(&check)?;
        remote.proceed().await?;
        let line = remote.line().await?;
        let found = compatible_peer(line.as_bytes())?;
        if !check.computer.installed {
            remote.proceed().await?;
            remote.peer().await?;
            remote.finish().await?;
            return Ok(None);
        }
        if found.map(|peer| peer.peer_id) != request.peer_id {
            return Err("The peer there changed. Check the computer again.".into());
        }
        Ok(Some(remote))
    }

    pub async fn join(mut self, invitation: &str) -> Result<(Peer, Option<String>), String> {
        self.proceed().await?;
        if self.line().await? != "ready" {
            return Err(INVALID.into());
        }
        self.child
            .stdin
            .take()
            .unwrap()
            .write_all(invitation.as_bytes())
            .await
            .map_err(|_| LOST)?;
        let peer = self.peer().await?.ok_or(LOST)?;
        self.finish().await?;
        Ok((peer, self.notice.take()))
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn spawn(mut command: Command, script: String) -> Result<Self, String> {
        let mut child = command
            .arg(script)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let output = BufReader::new(child.stdout.take().unwrap().take(8 << 20));
        let mut stderr = child.stderr.take().unwrap();
        let errors = tokio::spawn(async move {
            let mut kept = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut kept).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            kept
        });
        Ok(Self {
            lost: LOST,
            child,
            output,
            errors: Some(errors),
            notice: None,
        })
    }

    async fn said(&mut self) -> Vec<u8> {
        match self.errors.take() {
            Some(errors) => timeout(Duration::from_secs(1), errors)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    pub async fn finish(&mut self) -> Result<(), String> {
        let message = match self.child.wait().await.map_err(|_| self.lost)?.code() {
            Some(0) => {
                let errors = self.said().await;
                self.notice =
                    crate::service::extract_service_notice(&String::from_utf8_lossy(&errors));
                return Ok(());
            }
            Some(20) => "Use Linux with glibc on x86-64 or ARM64.",
            Some(21) => "Check Linux utilities, including flock, curl or wget, tar and sha256sum.",
            Some(22) => "Check write permissions for the installation and data folders.",
            Some(23) => UPDATE,
            Some(25) => {
                "Could not download, verify SHA-256 or run the matching release. Check the release and available disk space."
            }
            Some(26) => {
                "Another change is in progress on that computer. Try again when it finishes."
            }
            Some(28) => {
                "Could not install the browser for this release. Check that the computer can reach GitHub and has about 500 MB free."
            }
            Some(29) => {
                "Installed owc into ~/.local/bin, but could not add it to PATH in the shell startup file. Check permissions on the remote computer’s shell startup file."
            }
            Some(30) => MANUAL,
            Some(31) => "Another change is in progress. Check again when it finishes.",
            Some(32) => "Could not replace owc. Check the installation and the stopped peer.",
            Some(33) => {
                "This owc belongs to the Open Web Corpus desktop app. Update the desktop app on that computer so both stay in sync."
            }
            Some(27) => {
                let errors = self.said().await;
                let reason = String::from_utf8_lossy(&errors);
                let reason = reason
                    .lines()
                    .rev()
                    .find_map(|line| line.strip_prefix("owc: "));
                return Err(match reason {
                    Some(reason) => format!("OWC couldn’t join there: {reason}"),
                    None => "OWC couldn’t join there.".into(),
                });
            }
            Some(255) => {
                let errors = self.said().await;
                if refused_key_login(&errors) {
                    return Err(KEY_LOGIN.into());
                }
                return Err(format!(
                    "SSH failed. Check the computer’s identity and login. {}",
                    self.lost
                ));
            }
            _ => self.lost,
        };
        Err(message.into())
    }

    pub async fn line(&mut self) -> Result<String, String> {
        let mut line = String::new();
        if self
            .output
            .read_line(&mut line)
            .await
            .map_err(|_| INVALID)?
            == 0
        {
            self.finish().await?;
            return Err(INVALID.into());
        }
        Ok(line.strip_suffix('\n').ok_or(self.lost)?.into())
    }

    pub async fn proceed(&mut self) -> Result<(), String> {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"yes\n")
            .await
            .map_err(|_| LOST.into())
    }

    pub async fn check(&mut self, ssh: String) -> Result<Check, String> {
        let line = self.line().await?;
        let fields: Vec<_> = line.split('\t').collect();
        let [
            user,
            home,
            arch,
            cores,
            _,
            storage,
            installed,
            boot,
            hostname,
        ] = fields.as_slice()
        else {
            return Err(INVALID.into());
        };
        if boot.is_empty()
            || !home.starts_with('/')
            || home.contains([':', '\\', '[', ']', '%'])
            || home.chars().any(char::is_control)
        {
            return Err(INVALID.into());
        }
        let mb = |s: &str| {
            s.parse::<u64>()
                .ok()
                .and_then(|n| n.checked_mul(1024))
                .map(|n| n / 1_000_000)
                .ok_or(INVALID)
        };
        let installed = match *installed {
            "0" => false,
            "1" => true,
            _ => return Err(INVALID.into()),
        };
        Ok(Check {
            computer: Computer {
                ssh,
                user: user.to_string(),
                home: home.to_string(),
                arch: arch.to_string(),
                boot: boot.to_string(),
                hostname: hostname.to_string(),
                installed,
            },
            cores: cores.parse().map_err(|_| INVALID)?,
            storage_mb: mb(storage)?,
            preparation: if installed {
                Preparation::Ready
            } else {
                Preparation::Install
            },
            peer: None,
        })
    }

    pub async fn peer(&mut self) -> Result<Option<Peer>, String> {
        compatible_peer(self.line().await?.as_bytes())
    }
}

pub async fn check_remote(ssh: String) -> Result<Check, String> {
    timeout(Duration::from_secs(40), async {
        let mut remote = Remote::open(remote_command(&ssh)?, None)?;
        let mut check = remote.check(ssh).await?;
        if check.computer.installed {
            let status = status(remote.line().await?.as_bytes())?;
            match status.control_protocol {
                Some(n) if n > crate::PROTOCOL_VERSION => return Err(NEWER.into()),
                Some(crate::PROTOCOL_VERSION) => (),
                _ => check.preparation = Preparation::Update,
            }
            check.peer = status.peer;
        }
        remote.finish().await?;
        Ok(check)
    })
    .await
    .map_err(|_| "SSH check timed out.")?
}

const INVALID_JSON: &str = "Incomplete or invalid owc JSON. Check the installation.";
#[derive(Deserialize)]
pub struct Status {
    version: u32,
    #[serde(rename = "controlProtocol")]
    pub control_protocol: Option<u32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub peer: Option<Peer>,
    pub recommended: Option<crate::Contribution>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerState {
    Running,
    Stopped,
    Incompatible,
    Unresponsive,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub fleet_id: Option<String>,
    pub network_id: String,
    pub name: Option<String>,
    pub peer_id: String,
    pub state: PeerState,
    #[serde(default)]
    pub solo: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub fleet_ids: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub removed: Vec<String>,
    #[serde(default)]
    pub moving: Option<crate::MoveStatus>,
}

fn or_default<'de, D, T>(input: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(input)?.unwrap_or_default())
}

impl Peer {
    fn is_alone(&self) -> bool {
        self.solo
            || !self
                .fleet_ids
                .keys()
                .any(|id| *id != self.peer_id && !self.removed.contains(id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Already,
    Here,
    There,
    Ask,
}

pub fn direction(here: &Peer, there: Option<&Peer>) -> Result<Direction, String> {
    let Some(there) = there else {
        return Ok(Direction::Here);
    };
    if there.fleet_id == here.fleet_id {
        return Ok(Direction::Already);
    }
    if there.network_id == here.network_id {
        return Err("That computer is already in this network, but not as one of yours. Delete its peer there first.".into());
    }
    Ok(if there.solo {
        Direction::Here
    } else if here.solo {
        Direction::There
    } else if there.is_alone() {
        Direction::Here
    } else if here.is_alone() {
        Direction::There
    } else {
        Direction::Ask
    })
}

fn check_version(version: u32) -> Result<(), String> {
    if version != 1 {
        return Err(format!(
            "Unsupported owc JSON format {version}. This app reads version 1."
        ));
    }
    Ok(())
}

pub fn compatible_peer(bytes: &[u8]) -> Result<Option<Peer>, String> {
    let result = status(bytes)?;
    match result.control_protocol {
        Some(crate::PROTOCOL_VERSION) => Ok(result.peer),
        Some(n) if n > crate::PROTOCOL_VERSION => Err(NEWER.into()),
        _ => Err("Update owc to a release compatible with this app. No existing installation was replaced.".into()),
    }
}

pub fn status(bytes: &[u8]) -> Result<Status, String> {
    let result: Status = serde_json::from_slice(bytes).map_err(|_| INVALID_JSON)?;
    check_version(result.version)?;
    let valid = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(peer) = &result.peer
        && (!valid(&peer.network_id) || !valid(&peer.peer_id))
    {
        return Err(INVALID_JSON.into());
    }
    Ok(result)
}

pub fn validate_alias(alias: &str) -> Result<(), String> {
    let (name, port) = match alias.strip_prefix("ssh://") {
        Some(rest) => rest.rsplit_once(':').unwrap_or((rest, "22")),
        None => (alias, "22"),
    };
    if name.is_empty()
        || name.starts_with('-')
        || port.parse::<u16>().is_err()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
    {
        return Err("Use a computer name, user@computer or ssh://user@computer:port.".into());
    }
    Ok(())
}

pub fn remote_command(alias: &str) -> Result<tokio::process::Command, String> {
    validate_alias(alias)?;
    let mut command = tokio::process::Command::from(ssh());
    command
        .kill_on_drop(true)
        .args(["-oClearAllForwardings=yes", "--", alias]);
    Ok(command)
}

pub fn ssh() -> std::process::Command {
    let mut command = std::process::Command::new("ssh");
    command
        .args([
            "-T",
            "-Snone",
            "-oControlMaster=no",
            "-oStrictHostKeyChecking=yes",
            "-oBatchMode=yes",
            "-oConnectTimeout=10",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=2",
            "-oForkAfterAuthentication=no",
            "-oForwardAgent=no",
        ])
        .stdin(Stdio::null());
    command
}

impl crate::fleet::Amounts {
    pub fn arguments(&self) -> Vec<String> {
        [
            ("--cpu-millicores", self.cpu_millicores),
            ("--memory-bytes", self.memory_bytes),
            ("--disk-bytes", self.disk_bytes),
        ]
        .into_iter()
        .filter_map(|(flag, value)| value.map(|n| format!("{flag}={n}")))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn failed_ssh(errors: &str) -> String {
        let mut command = Command::new("sh");
        command.args(["-c", &format!("printf '%s\\n' '{errors}' >&2; exit 255")]);
        let mut remote = Remote::spawn(command, "ssh".into()).unwrap();
        remote.finish().await.unwrap_err()
    }

    fn peer(id: &str, network: &str, solo: bool, others: &[&str]) -> Peer {
        Peer {
            fleet_id: Some(format!("{id}-fleet")),
            network_id: network.into(),
            name: None,
            peer_id: id.into(),
            state: PeerState::Running,
            solo,
            fleet_ids: [id]
                .iter()
                .chain(others)
                .map(|id| (id.to_string(), String::new()))
                .collect(),
            removed: Vec::new(),
            moving: None,
        }
    }

    #[test]
    fn the_computer_that_is_alone_moves_and_only_two_shared_networks_need_a_question() {
        let mine = |solo, others: &[&str]| peer("mine", "a", solo, others);
        let theirs = |solo, others: &[&str]| peer("theirs", "b", solo, others);
        for (here, there, expected) in [
            (mine(true, &[]), None, Direction::Here),
            (mine(true, &[]), Some(theirs(true, &[])), Direction::Here),
            (mine(true, &[]), Some(theirs(false, &[])), Direction::There),
            (
                mine(false, &[]),
                Some(theirs(false, &["x"])),
                Direction::There,
            ),
            (
                mine(false, &["x"]),
                Some(theirs(false, &[])),
                Direction::Here,
            ),
            (
                mine(false, &["x"]),
                Some(theirs(false, &["y"])),
                Direction::Ask,
            ),
        ] {
            assert_eq!(direction(&here, there.as_ref()), Ok(expected));
        }
        let mut gone = theirs(false, &["y"]);
        gone.removed.push("y".into());
        assert_eq!(
            direction(&mine(false, &["x"]), Some(&gone)),
            Ok(Direction::Here)
        );
        let mut same = theirs(false, &[]);
        same.fleet_id = mine(false, &[]).fleet_id;
        assert_eq!(
            direction(&mine(false, &[]), Some(&same)),
            Ok(Direction::Already)
        );
        assert!(direction(&mine(false, &[]), Some(&peer("other", "a", false, &[]))).is_err());
    }

    #[tokio::test]
    async fn a_refused_key_login_says_to_set_up_key_login() {
        assert_eq!(
            failed_ssh("user@computer: Permission denied (publickey,password).").await,
            KEY_LOGIN
        );
        assert!(
            failed_ssh("Host key verification failed.")
                .await
                .starts_with("SSH failed. Check the computer’s identity and login.")
        );
    }
}
