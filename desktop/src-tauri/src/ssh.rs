#[cfg(unix)]
use owc_control::{peer_dir, socket_path};
use std::path::PathBuf;
#[cfg(unix)]
use std::process::{Child, Stdio};
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tempfile::TempDir;
#[cfg(unix)]
use tokio::time::{sleep, timeout};

pub struct Tunnel {
    #[cfg(unix)]
    child: Child,
    #[cfg(unix)]
    folder: TempDir,
}

#[cfg(unix)]
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub use owc_control::remote::remote_command;
#[cfg(unix)]
use owc_control::remote::{KEY_LOGIN, refused_key_login, ssh, validate_alias};

#[cfg(unix)]
const FAILED: &str = "SSH could not connect. Check the computer’s identity, your SSH agent and socket forwarding, then retry.";

impl Tunnel {
    pub fn running(&mut self) -> bool {
        #[cfg(unix)]
        {
            matches!(self.child.try_wait(), Ok(None))
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub fn socket(&self) -> PathBuf {
        #[cfg(unix)]
        {
            self.folder.path().join("peer")
        }
        #[cfg(not(unix))]
        {
            PathBuf::new()
        }
    }

    pub async fn open(alias: &str, data: Option<&str>) -> Result<Self, String> {
        #[cfg(unix)]
        {
            validate_alias(alias)?;
            timeout(Duration::from_secs(25), Self::start(alias, data))
                .await
                .map_err(|_| "SSH timed out. Check your SSH setup and retry.".to_owned())?
        }
        #[cfg(not(unix))]
        {
            let _ = (alias, data);
            Err("Connecting to remote computers over SSH isn’t supported on Windows yet.".into())
        }
    }

    #[cfg(unix)]
    async fn start(alias: &str, data: Option<&str>) -> Result<Self, String> {
        let root = match data {
            Some(path) => PathBuf::from(path),
            None => {
                let output = remote_command(alias)?
                    .arg(r#"printf %s "$HOME""#)
                    .output()
                    .await
                    .map_err(|e| e.to_string())?;
                if !output.status.success() {
                    return Err(if refused_key_login(&output.stderr) {
                        KEY_LOGIN
                    } else {
                        FAILED
                    }
                    .into());
                }
                PathBuf::from(
                    String::from_utf8(output.stdout)
                        .map_err(|_| "Invalid remote home directory")?,
                )
                .join(".local/share/owc")
            }
        };
        let remote = socket_path(&peer_dir(&root));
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
