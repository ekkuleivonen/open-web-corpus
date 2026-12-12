use owc_control::{network_dir, socket_path};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

pub struct Tunnel {
    child: Child,
    folder: TempDir,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn validate_alias(alias: &str) -> Result<(), String> {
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

fn ssh() -> Command {
    let mut command = Command::new("ssh");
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

const FAILED: &str = "SSH could not connect. Check the computer’s identity, your SSH agent and socket forwarding, then retry.";

impl Tunnel {
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.path().join("peer")
    }

    pub async fn open(alias: &str, network: &str, data: Option<&str>) -> Result<Self, String> {
        validate_alias(alias)?;
        timeout(Duration::from_secs(25), Self::start(alias, network, data))
            .await
            .map_err(|_| "SSH timed out. Check your SSH setup and retry.".to_owned())?
    }

    async fn start(alias: &str, network: &str, data: Option<&str>) -> Result<Self, String> {
        let root = match data {
            Some(path) => PathBuf::from(path),
            None => {
                let output = remote_command(alias)?
                    .arg(r#"printf %s "$HOME""#)
                    .output()
                    .await
                    .map_err(|e| e.to_string())?;
                if !output.status.success() {
                    return Err(FAILED.into());
                }
                PathBuf::from(
                    String::from_utf8(output.stdout)
                        .map_err(|_| "Invalid remote home directory")?,
                )
                .join(".local/share/owc")
            }
        };
        let remote = socket_path(&network_dir(&root, network));
        let path = remote.to_str().ok_or("Invalid remote path")?;
        if !remote.is_absolute()
            || path.len() > 107
            || path.contains([':', '\\', '[', ']', '%'])
            || path.chars().any(char::is_control)
        {
            return Err(
                "Use a short absolute remote data folder (Linux socket limit: 107 bytes).".into(),
            );
        }
        let folder = tempfile::Builder::new()
            .prefix("owc-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")
            .map_err(|e| e.to_string())?;
        let local = folder.path().join("peer");
        let child = ssh()
            .args([
                "-N",
                "-oExitOnForwardFailure=yes",
                "-oStreamLocalBindMask=0177",
                "-L",
            ])
            .arg(format!("{}:{path}", local.display()))
            .args(["--", alias])
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut tunnel = Self { child, folder };
        loop {
            if tunnel
                .child
                .try_wait()
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Err(FAILED.into());
            }
            if local.exists() {
                return Ok(tunnel);
            }
            sleep(Duration::from_millis(25)).await;
        }
    }
}
