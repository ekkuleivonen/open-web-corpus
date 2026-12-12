use crate::{
    Connection,
    connection::Target,
    reads::{self, Network, PeerState},
    ssh::remote_command,
};
use owc_control::validate_network_name;
use serde::{Deserialize, Serialize};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

const LOST: &str =
    "Setup interrupted. Check Find peers first. If the peer is missing, repeat setup.";
const UPDATE: &str = "Check the data folder and update owc to a release compatible with this app. No existing installation was replaced.";
const INVALID: &str = "Could not read the remote computer’s details.";

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Computer {
    ssh: String,
    user: String,
    home: String,
    arch: String,
    installed: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    computer: Computer,
    cores: u32,
    memory_mb: u64,
    storage_mb: u64,
    version: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    computer: Computer,
    network: String,
}

impl Request {
    fn validate(&self, check: &Check) -> Result<(), String> {
        if self.computer != check.computer {
            return Err("The computer or installation changed. Check it again.".into());
        }
        validate_network_name(&self.network)?;
        if format!(
            "{}/.local/share/owc/networks/{}/run/owc.sock",
            self.computer.home, self.network
        )
        .len()
            > 107
        {
            return Err("Use a shorter folder name for the Linux socket.".into());
        }
        Ok(())
    }

    fn available(&self, networks: &[Network]) -> Result<(), String> {
        if networks.iter().any(|n| n.name == self.network) {
            return Err("A peer already exists for this name. Use Find peers to connect.".into());
        }
        Ok(())
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub mod update;

fn with_installer(script: &str) -> String {
    let installer = include_str!("../../../site/public/install.sh");
    format!(
        r#"install_release() {{
    unset OWC_BASE_URL OWC_ARCH OWC_OS
    OWC_INSTALL_DIR="$tmpbin" OWC_VERSION={} sh -c {}
}}
{}"#,
        env!("CARGO_PKG_VERSION"),
        quote(installer),
        script
    )
}

fn script(request: Option<&Request>) -> String {
    let body = with_installer(include_str!("setup.sh"));
    let mut cmd = format!("exec sh -c {} setup", quote(&body));
    if let Some(r) = request {
        cmd.push(' ');
        cmd.push_str(&quote(&r.network));
    }
    cmd
}

struct Remote {
    lost: &'static str,
    child: Child,
    output: BufReader<Take<ChildStdout>>,
}

impl Remote {
    fn open(command: Command, request: Option<&Request>) -> Result<Self, String> {
        Self::spawn(command, script(request))
    }

    fn spawn(mut command: Command, script: String) -> Result<Self, String> {
        let mut child = command
            .arg(script)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let output = BufReader::new(child.stdout.take().unwrap().take(8 << 20));
        Ok(Self {
            lost: LOST,
            child,
            output,
        })
    }

    async fn finish(&mut self) -> Result<(), String> {
        let message = match self.child.wait().await.map_err(|_| self.lost)?.code() {
            Some(0) => return Ok(()),
            Some(20) => "Use Linux with glibc on x86-64 or ARM64.",
            Some(21) => "Check Linux utilities, including flock, curl or wget, tar and sha256sum.",
            Some(22) => "Check write permissions for the installation and data folders.",
            Some(23) => UPDATE,
            Some(25) => {
                "Could not download, verify SHA-256 or run the matching release. Check the release and available disk space."
            }
            Some(26) => "The destination is busy or already exists. Check Find peers.",
            Some(27) => "Could not create the peer. Check the data folder permissions.",
            Some(30) => update::MANUAL,
            Some(31) => "Another change is in progress. Check again when it finishes.",
            Some(32) => "Could not replace owc. Check the installation and stopped peers.",
            Some(255) => {
                return Err(format!(
                    "SSH failed. Check the computer’s identity and login. {}",
                    self.lost
                ));
            }
            _ => self.lost,
        };
        Err(message.into())
    }

    async fn line(&mut self) -> Result<String, String> {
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

    async fn proceed(&mut self) -> Result<(), String> {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"yes\n")
            .await
            .map_err(|_| LOST.into())
    }

    async fn check(&mut self, ssh: String) -> Result<Check, String> {
        let line = self.line().await?;
        let fields: Vec<_> = line.split('\t').collect();
        let [user, home, arch, cores, memory, storage, installed] = fields.as_slice() else {
            return Err(INVALID.into());
        };
        if !home.starts_with('/')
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
        })
    }

    async fn networks(&mut self) -> Result<Vec<Network>, String> {
        reads::compatible_networks(self.line().await?.as_bytes())
    }
}

#[tauri::command]
pub async fn check_remote(ssh: String) -> Result<Check, String> {
    timeout(Duration::from_secs(40), async {
        let mut remote = Remote::open(remote_command(&ssh)?, None)?;
        let check = remote.check(ssh).await?;
        if check.computer.installed {
            remote.networks().await?;
        }
        remote.finish().await?;
        Ok(check)
    })
    .await
    .map_err(|_| "SSH check timed out.")?
}

async fn prepare(command: Command, r: &Request) -> Result<Connection, String> {
    let mut remote = Remote::open(command, Some(r))?;
    let ssh = r.computer.ssh.clone();
    let check = remote.check(ssh.clone()).await?;
    r.validate(&check)?;
    remote.proceed().await?;
    if !check.computer.installed {
        r.available(&remote.networks().await?)?;
        remote.proceed().await?;
    }
    r.available(&remote.networks().await?)?;
    remote.proceed().await?;
    let staged = remote.networks().await?;
    let [entry] = staged.as_slice() else {
        return Err(INVALID.into());
    };
    if entry.name != "new" || !matches!(entry.state, PeerState::Stopped) {
        return Err("Could not verify the new stopped peer.".into());
    }
    let connection = Connection {
        target: Target {
            ssh: Some(ssh),
            network: r.network.clone(),
            data: None,
        },

        peer_id: entry.peer_id.clone(),
    };
    remote.proceed().await?;
    if !remote
        .networks()
        .await?
        .iter()
        .any(|n| n.matches(&connection))
    {
        return Err("The peer ID changed during setup.".into());
    }
    remote.finish().await?;
    Ok(connection)
}

#[tauri::command]
pub async fn prepare_remote(request: Request) -> Result<Connection, String> {
    timeout(
        Duration::from_secs(300),
        prepare(remote_command(&request.computer.ssh)?, &request),
    )
    .await
    .map_err(|_| LOST)?
}

#[cfg(test)]
mod tests;
