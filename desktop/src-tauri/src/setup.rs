use crate::{
    Connection,
    connection::{Connections, Target, local::Limits},
    reads::{self, Peer, PeerState},
    ssh::remote_command,
};
use serde::{Deserialize, Serialize};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

const LOST: &str =
    "Setup interrupted. Check Find peer first. If the peer is missing, repeat setup.";
const UPDATE: &str = "Check the data folder and update owc to a release compatible with this app. No existing installation was replaced.";
const INVALID: &str = "Could not read the remote computer’s details.";

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Computer {
    ssh: String,
    user: String,
    home: String,
    arch: String,
    boot: String,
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
    recommended: Option<owc_control::Contribution>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    computer: Computer,
    name: String,
    limits: Limits,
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
    let action = match request {
        None => "check".to_string(),
        Some(r) if !r.computer.installed => "install".into(),
        Some(r) => format!(
            "create --name={} {}",
            quote(&r.name),
            r.limits.arguments().join(" ")
        ),
    };
    format!("exec sh -c {} setup {action}", quote(&body))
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
            Some(26) => "The destination is busy or already exists. Check Find peer.",
            Some(27) => "Could not create the peer. Check the data folder permissions.",
            Some(30) => update::MANUAL,
            Some(31) => "Another change is in progress. Check again when it finishes.",
            Some(32) => "Could not replace owc. Check the installation and the stopped peer.",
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

    async fn recommendation(&mut self) -> Result<owc_control::Contribution, String> {
        #[derive(Deserialize)]
        struct Review {
            recommended: owc_control::Contribution,
        }
        serde_json::from_str::<Review>(&self.line().await?)
            .map(|review| review.recommended)
            .map_err(|_| INVALID.into())
    }

    async fn peer(&mut self) -> Result<Option<Peer>, String> {
        reads::compatible_peer(self.line().await?.as_bytes())
    }
}

#[tauri::command]
pub async fn check_remote(ssh: String) -> Result<Check, String> {
    timeout(Duration::from_secs(40), async {
        let mut remote = Remote::open(remote_command(&ssh)?, None)?;
        let mut check = remote.check(ssh).await?;
        if check.computer.installed {
            available(remote.peer().await?)?;
            check.recommended = Some(remote.recommendation().await?);
        }
        remote.finish().await?;
        Ok(check)
    })
    .await
    .map_err(|_| "SSH check timed out.")?
}

async fn prepare(command: Command, r: &Request) -> Result<Option<Connection>, String> {
    owc_control::check_network_name(&r.name)?;
    let mut remote = Remote::open(command, Some(r))?;
    let ssh = r.computer.ssh.clone();
    let check = remote.check(ssh.clone()).await?;
    r.validate(&check)?;
    remote.proceed().await?;
    if !check.computer.installed {
        available(remote.peer().await?)?;
        remote.proceed().await?;
        available(remote.peer().await?)?;
        remote.finish().await?;
        return Ok(None);
    }
    available(remote.peer().await?)?;
    remote.proceed().await?;
    let entry = remote.peer().await?.ok_or(INVALID)?;
    if !matches!(entry.state, PeerState::Stopped) || entry.name.as_ref() != Some(&r.name) {
        return Err("Could not verify the new stopped peer.".into());
    }
    remote.proceed().await?;
    if remote.peer().await?.as_ref() != Some(&entry) {
        return Err("The peer ID changed during setup.".into());
    }
    remote.finish().await?;
    Ok(Some(Connection {
        target: Target {
            ssh: Some(ssh),
            data: None,
        },
        peer_id: entry.peer_id,
    }))
}

#[tauri::command]
pub async fn prepare_remote(
    state: tauri::State<'_, Connections>,
    generation: u64,
    request: Request,
) -> Result<Option<Connection>, String> {
    let choices = state.snapshot();
    if choices.generation != generation || choices.selected.is_some() {
        return Err("The connection changed.".into());
    }
    if choices
        .saved
        .iter()
        .any(|c| c.target.ssh.as_ref() == Some(&request.computer.ssh) && c.target.data.is_none())
    {
        return Err("Check the saved connection first. Setup cannot replace it.".into());
    }
    timeout(
        Duration::from_secs(300),
        prepare(remote_command(&request.computer.ssh)?, &request),
    )
    .await
    .map_err(|_| LOST)?
}

#[cfg(test)]
mod tests;
