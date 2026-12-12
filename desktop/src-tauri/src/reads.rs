use crate::connection::{Connection, Target};
use crate::{Connections, Session, bundled_owc, ssh::remote_command};
use owc_control::{resolve_data_dir, validate_network_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const INVALID: &str = "Incomplete or invalid owc JSON. Check the installation.";
const MAX_BYTES: u64 = 34 << 20;

#[derive(Deserialize)]
pub(crate) struct List {
    version: u32,
    #[serde(rename = "controlProtocol")]
    pub control_protocol: Option<u32>,
    pub networks: Vec<Network>,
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
pub struct Network {
    pub name: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub network_id: Option<String>,
    pub peer_id: String,
    pub state: PeerState,
}

impl Network {
    pub fn matches(&self, connection: &Connection) -> bool {
        self.name == connection.target.network
            && self.network_id == connection.network_id
            && self.peer_id == connection.peer_id
    }
}

pub async fn local_networks(data: &Path) -> Result<Vec<Network>, String> {
    let command = local_command(data, &["network", "list", "--json"])?;
    list(&output(command).await?)
}

pub async fn find(target: &Target) -> Result<Option<Network>, String> {
    Ok(discover(target.ssh.clone(), target.data.clone())
        .await?
        .into_iter()
        .find(|entry| entry.name == target.network))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diary {
    version: u32,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    network_id: Option<String>,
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

fn list(bytes: &[u8]) -> Result<Vec<Network>, String> {
    Ok(network_list(bytes)?.networks)
}

pub(crate) fn compatible_networks(bytes: &[u8]) -> Result<Vec<Network>, String> {
    let result = network_list(bytes)?;
    match result.control_protocol {
        Some(owc_control::PROTOCOL_VERSION) => Ok(result.networks),
        Some(n) if n > owc_control::PROTOCOL_VERSION => Err("Update this app before using the newer remote owc.".into()),
        _ => Err("Update owc to a release compatible with this app. No existing installation was replaced.".into()),
    }
}

pub(crate) fn network_list(bytes: &[u8]) -> Result<List, String> {
    let result: List = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    check_version(result.version)?;
    let valid = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    for item in &result.networks {
        if validate_network_name(&item.name).is_err()
            || !valid(&item.peer_id)
            || !item.network_id.as_deref().is_none_or(valid)
        {
            return Err(INVALID.into());
        }
    }
    Ok(result)
}

pub(crate) fn entries(session: &Session, bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let result: Diary = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    check_version(result.version)?;
    if !session.matches_ids(result.network_id.as_deref(), &result.peer_id) {
        return Err(
            "The diary belongs to a different network or peer. Reconnect to check the connection."
                .into(),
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
        _ => "owc could not read the peer files. Check the data folder and its permissions.",
    }
}

fn local_command(data: &Path, args: &[&str]) -> Result<Command, String> {
    let mut command = Command::new(bundled_owc()?);
    command.arg("--data").arg(data).args(args);
    Ok(command)
}

async fn read(
    ssh: Option<&str>,
    data: Option<&str>,
    network: Option<&str>,
) -> Result<Vec<u8>, String> {
    let args: &[&str] = match network {
        Some(name) => &[
            "--network",
            validate_network_name(name)?,
            "peer",
            "diary",
            "--json",
            "--limit",
            "250",
        ],
        None => &["network", "list", "--json"],
    };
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
pub async fn discover(ssh: Option<String>, data: Option<String>) -> Result<Vec<Network>, String> {
    list(&read(ssh.as_deref(), data.as_deref(), None).await?)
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
                    Some(&target.network),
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
    async fn empty_discovery_requires_a_complete_supported_reply_and_successful_exit() {
        let empty = r#"{"networks":[],"version":1}"#;
        assert!(list(empty.as_bytes()).unwrap().is_empty());
        assert!(list(&empty.as_bytes()[..empty.len() - 1]).is_err());
        assert!(list(br#"{"networks":[],"version":2}"#).is_err());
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
        let script = remote_owc(Some(path), &["network", "list", "--json"]).unwrap();
        let result = std::process::Command::new("sh")
            .env("HOME", dir.path())
            .args(["-c", &script.replace("/owc\"", "/owc\" '%s\\n'")])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("--data\n{path}\nnetwork\nlist\n--json\n")
        );
    }
}
