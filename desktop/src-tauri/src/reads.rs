use crate::connection::{Connection, Target};
use crate::{Connections, Session, bundled_owc, ssh::remote_command};
use owc_control::resolve_data_dir;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const INVALID: &str = "Incomplete or invalid owc JSON. Check the installation.";
const MAX_BYTES: u64 = 34 << 20;

#[derive(Deserialize)]
pub(crate) struct Status {
    version: u32,
    #[serde(rename = "controlProtocol")]
    pub control_protocol: Option<u32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub peer: Option<Peer>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerState {
    Running,
    Stopped,
    Unresponsive,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub network_id: String,
    pub name: Option<String>,
    pub peer_id: String,
    pub state: PeerState,
}

impl Peer {
    pub fn matches(&self, connection: &Connection) -> bool {
        self.peer_id == connection.peer_id
    }
}

pub async fn local_peer(data: &Path) -> Result<Option<Peer>, String> {
    let command = local_command(data, &["status", "--json"])?;
    compatible_peer(&output(command).await?)
}

pub async fn find(target: &Target) -> Result<Option<Peer>, String> {
    discover(target.ssh.clone(), target.data.clone()).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diary {
    version: u32,
    peer_id: String,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
pub struct Entry {
    id: String,
    fields: Value,
}

fn check_version(version: u32) -> Result<(), String> {
    if version != 1 {
        return Err(format!(
            "Unsupported owc JSON format {version}. This app reads version 1."
        ));
    }
    Ok(())
}

pub(crate) fn compatible_peer(bytes: &[u8]) -> Result<Option<Peer>, String> {
    let result = status(bytes)?;
    match result.control_protocol {
        Some(owc_control::PROTOCOL_VERSION) => Ok(result.peer),
        Some(n) if n > owc_control::PROTOCOL_VERSION => Err("Update this app before using the newer remote owc.".into()),
        _ => Err("Update owc to a release compatible with this app. No existing installation was replaced.".into()),
    }
}

pub(crate) fn status(bytes: &[u8]) -> Result<Status, String> {
    let result: Status = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    check_version(result.version)?;
    let valid = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(peer) = &result.peer
        && (!valid(&peer.network_id) || !valid(&peer.peer_id))
    {
        return Err(INVALID.into());
    }
    Ok(result)
}

pub(crate) fn entries(session: &Session, bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let result: Diary = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    check_version(result.version)?;
    if !session.matches_peer(&result.peer_id) {
        return Err(
            "The diary belongs to a different peer. Reconnect to check the connection.".into(),
        );
    }
    if result.entries.len() > 250
        || result.entries.iter().any(|e| {
            e.id.is_empty() || !e.fields["time"].is_string() || !e.fields["what"].is_string()
        })
    {
        return Err(INVALID.into());
    }
    Ok(result.entries)
}

pub(crate) fn remote_owc(data: Option<&str>, args: &[&str]) -> Result<String, String> {
    let mut command = String::from(r#"exec "$HOME/.local/bin/owc""#);
    if let Some(path) = data {
        if !Path::new(path).is_absolute() || path.chars().any(char::is_control) {
            return Err("Use an absolute remote data folder.".into());
        }
        command.push_str(&format!(" --data '{}'", path.replace('\'', "'\\''")));
    } else {
        command.push_str(r#" --data "$HOME/.local/share/owc""#);
    }
    command.push(' ');
    command.push_str(&args.join(" "));
    Ok(command)
}

fn failure(code: Option<i32>) -> &'static str {
    match code {
        Some(255) | None => "The SSH connection failed. Check the connection and retry.",
        Some(127) => "owc is missing from ~/.local/bin on the remote computer.",
        Some(126) => "Permission denied running owc on the remote computer.",
        Some(2) => "Update owc on the chosen computer to support JSON reads.",
        Some(code) if code == i32::from(owc_control::OLDER_LAYOUT_EXIT) => {
            "This folder contains data from an older version of OWC. Stop its peers with that version, then back up and move the whole data folder aside before setting up a new peer."
        }
        _ => "owc could not read the peer files. Check the data folder and its permissions.",
    }
}

fn local_command(data: &Path, args: &[&str]) -> Result<Command, String> {
    let mut command = Command::new(bundled_owc()?);
    command.arg("--data").arg(data).args(args);
    Ok(command)
}

async fn read(ssh: Option<&str>, data: Option<&str>, args: &[&str]) -> Result<Vec<u8>, String> {
    let command = if let Some(alias) = ssh {
        let mut command = remote_command(alias)?;
        command.arg(remote_owc(data, args)?);
        command
    } else {
        if data.is_some() {
            return Err("Use the local data folder.".into());
        }
        local_command(&resolve_data_dir(None)?, args)?
    };
    output(command).await
}

async fn output(mut command: Command) -> Result<Vec<u8>, String> {
    timeout(Duration::from_secs(30), async {
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start the read: {e}"))?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("The owc reply was too large.".into());
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(failure(status.code()).into());
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| "Timed out reading from the chosen computer.")?
}

#[tauri::command]
pub async fn discover(ssh: Option<String>, data: Option<String>) -> Result<Option<Peer>, String> {
    compatible_peer(&read(ssh.as_deref(), data.as_deref(), &["status", "--json"]).await?)
}

pub async fn verified_diary(session: &Session) -> Result<Vec<Entry>, String> {
    session
        .until_closed(
            async {
                if session.status().await?.peer.is_none() {
                    return Err("Connect to a verified running peer first.".into());
                }
                let target = session.target();
                let bytes = read(
                    target.ssh.as_deref(),
                    target.data.as_deref(),
                    &["peer", "diary", "--json", "--limit", "250"],
                )
                .await?;
                entries(session, &bytes)
            },
            "The connection changed.",
        )
        .await
}

#[tauri::command]
pub async fn diary(
    state: tauri::State<'_, Connections>,
    generation: u64,
) -> Result<Vec<Entry>, String> {
    verified_diary(&state.session(generation)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn older_local_data_needs_a_backup_not_a_permissions_change() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::create_dir(dir.path().join("networks")).unwrap();
        let error = local_peer(dir.path()).await.unwrap_err();
        assert!(
            error.contains("older") && error.contains("back up"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn empty_discovery_requires_a_complete_supported_reply_and_successful_exit() {
        let empty = r#"{"peer":null,"version":1}"#;
        assert!(status(empty.as_bytes()).unwrap().peer.is_none());
        assert!(status(&empty.as_bytes()[..empty.len() - 1]).is_err());
        assert!(status(br#"{"peer":null,"version":2}"#).is_err());
        assert!(status(br#"{"version":1}"#).is_err());
        for (code, diagnostic) in [
            (127, "missing"),
            (126, "Permission"),
            (255, "SSH"),
            (1, "permissions"),
        ] {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                &format!("echo '{empty}'; echo private >&2; exit {code}"),
            ]);
            let error = output(command).await.unwrap_err();
            assert!(error.contains(diagnostic) && !error.contains("private"));
        }
    }

    #[test]
    fn remote_data_folder_is_one_literal_argument() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink("/usr/bin/printf", bin.join("owc")).unwrap();
        let path = "/a b'$(echo other)'";
        let script = remote_owc(Some(path), &["status", "--json"]).unwrap();
        let result = std::process::Command::new("sh")
            .env("HOME", dir.path())
            .args(["-c", &script.replace("/owc\"", "/owc\" '%s\\n'")])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("--data\n{path}\nstatus\n--json\n")
        );
    }
}
