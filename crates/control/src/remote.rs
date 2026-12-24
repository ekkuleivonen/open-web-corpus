use serde::{Deserialize, Serialize};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take},
    process::{Child, ChildStdout, Command},
    task::JoinHandle,
    time::timeout,
};

pub const LOST: &str =
    "Setup interrupted. Check Find peer first. If the peer is missing, repeat setup.";
const UPDATE: &str = "Check the data folder and update owc to a release compatible with this app. No existing installation was replaced.";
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
    pub installed: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub computer: Computer,
    cores: u32,
    memory_mb: u64,
    storage_mb: u64,
    pub version: &'static str,
    pub recommended: Option<crate::Contribution>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub computer: Computer,
    pub name: String,
    pub limits: crate::fleet::Amounts,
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

fn available(peer: Option<Peer>) -> Result<(), String> {
    if peer.is_some() {
        return Err("A peer already exists. Use Find peer to connect.".into());
    }
    Ok(())
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub const MANUAL: &str = "Cannot safely check this installation. On the remote computer, check owc status and stop the peer before updating manually.";

pub fn with_installer(script: &str) -> String {
    let installer = include_str!("../../../site/public/headless-install.sh");
    format!(
        r#"install_release() {{
    unset OWC_BASE_URL OWC_ARCH OWC_OS
    OWC_NO_BROWSER=1 OWC_INSTALL_DIR="$tmpbin" OWC_VERSION={} sh -c {}
}}
{}"#,
        env!("CARGO_PKG_VERSION"),
        quote(installer),
        script
    )
}

fn script(request: Option<&Request>, joining: bool) -> String {
    let body = with_installer(include_str!("setup.sh"));
    let action = match request {
        None => "check".to_string(),
        Some(r) if !r.computer.installed => "install".into(),
        Some(r) if joining => format!("join {}", r.limits.arguments().join(" ")),
        Some(r) => format!(
            "create --name={} {}",
            quote(&r.name),
            r.limits.arguments().join(" ")
        ),
    };
    format!("exec sh -c {} setup {action}", quote(&body))
}

pub struct Remote {
    pub lost: &'static str,
    pub child: Child,
    output: BufReader<Take<ChildStdout>>,
    errors: Option<JoinHandle<Vec<u8>>>,
}

impl Remote {
    pub fn open(command: Command, request: Option<&Request>) -> Result<Self, String> {
        Self::spawn(command, script(request, false))
    }

    pub async fn prepare(
        command: Command,
        request: &Request,
        joining: bool,
    ) -> Result<Option<Self>, String> {
        let mut remote = Self::spawn(command, script(Some(request), joining))?;
        let check = remote.check(request.computer.ssh.clone()).await?;
        request.validate(&check)?;
        remote.proceed().await?;
        let line = remote.line().await?;
        available(compatible_peer(line.as_bytes())?)?;
        if !check.computer.installed {
            remote.proceed().await?;
            available(remote.peer().await?)?;
            remote.finish().await?;
            return Ok(None);
        }
        if joining {
            let max = status(line.as_bytes())?.recommended.ok_or(UPDATE)?;
            let limits = request.limits;
            for (limit, recommended) in [
                (limits.cpu_millicores, max.cpu_millicores),
                (limits.memory_bytes, max.memory_bytes),
                (limits.disk_bytes, max.disk_bytes),
            ] {
                if limit.is_some_and(|n| recommended.is_none_or(|r| n > r)) {
                    return Err(
                        "The computer’s resources changed. Review the contribution again.".into(),
                    );
                }
            }
        }
        Ok(Some(remote))
    }

    pub async fn join(mut self, invitation: &str) -> Result<Peer, String> {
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
        Ok(peer)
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
        })
    }

    pub async fn finish(&mut self) -> Result<(), String> {
        let message = match self.child.wait().await.map_err(|_| self.lost)?.code() {
            Some(0) => return Ok(()),
            Some(20) => "Use Linux with glibc on x86-64 or ARM64.",
            Some(21) => "Check Linux utilities, including flock, curl or wget, tar and sha256sum.",
            Some(22) => "Check write permissions for the installation and data folders.",
            Some(23) => UPDATE,
            Some(25) => {
                "Could not download, verify SHA-256 or run the matching release. Check the release and available disk space."
            }
            Some(26) => "The destination is busy or already exists. Check Find peer.",
            Some(27) => "Could not create the peer. Check the data folder permissions.",
            Some(28) => {
                "Could not install the browser for this release. Check that the computer can reach GitHub and has about 500 MB free."
            }
            Some(30) => MANUAL,
            Some(31) => "Another change is in progress. Check again when it finishes.",
            Some(32) => "Could not replace owc. Check the installation and the stopped peer.",
            Some(255) => {
                let errors = match self.errors.take() {
                    Some(errors) => timeout(Duration::from_secs(1), errors)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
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
        let [user, home, arch, cores, memory, storage, installed, boot] = fields.as_slice() else {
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
        Ok(Check {
            computer: Computer {
                ssh,
                user: user.to_string(),
                home: home.to_string(),
                arch: arch.to_string(),
                boot: boot.to_string(),
                installed: match *installed {
                    "0" => false,
                    "1" => true,
                    _ => return Err(INVALID.into()),
                },
            },
            cores: cores.parse().map_err(|_| INVALID)?,
            memory_mb: mb(memory)?,
            storage_mb: mb(storage)?,
            version: env!("CARGO_PKG_VERSION"),
            recommended: None,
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
            let line = remote.line().await?;
            available(compatible_peer(line.as_bytes())?)?;
            check.recommended = Some(status(line.as_bytes())?.recommended.ok_or(UPDATE)?);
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
        Some(n) if n > crate::PROTOCOL_VERSION => Err("Update this app before using the newer remote owc.".into()),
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
    if alias.is_empty()
        || alias.starts_with('-')
        || !alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
    {
        return Err("Use a computer name or SSH alias, optionally with user@.".into());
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
