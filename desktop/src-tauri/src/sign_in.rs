use std::fs;
#[cfg(not(unix))]
use std::path::Path;
#[cfg(unix)]
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

#[cfg(unix)]
use owc_control::remote::KEY_LOGIN;
use owc_control::remote::validate_alias;
use serde::Serialize;
#[cfg(unix)]
use tokio::{
    process::Command,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

#[cfg(unix)]
const ASK: &str = r#"#!/bin/sh
case "$1" in
  *fingerprint*) name=key ;;
  *passphrase*) name=passphrase ;;
  *) name=password ;;
esac
printf '%s\n' "$1" > "$OWC_ASKED/$name"
if [ "$name" = key ]; then answer=$OWC_KEY; else answer=$OWC_PASSWORD; fi
[ -n "$answer" ] && printf '%s\n' "$answer"
"#;
#[cfg(unix)]
const UNREACHABLE: &str =
    "Couldn’t reach that computer. Check the address, that it’s on and that SSH is allowed there.";
#[cfg(unix)]
const ATTEMPTS: u32 = 6;
#[cfg(unix)]
const PAUSE: Duration = Duration::from_secs(10);
#[cfg(unix)]
const CHANGED: &str = "This computer’s key isn’t the one you trusted before. If you didn’t reinstall it, someone may be pretending to be it. To trust the new key, remove the old one in Terminal:";

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum SignIn {
    Ready,
    Trust { key: String },
    Password { wrong: bool },
    Passphrase { wrong: bool },
}

#[cfg(unix)]
struct Asked(tempfile::TempDir);

#[cfg(unix)]
impl Asked {
    fn new() -> std::io::Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix("owc-ask-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let helper = folder.path().join("ask");
        fs::write(&helper, ASK)?;
        fs::set_permissions(helper, fs::Permissions::from_mode(0o700))?;
        Ok(Self(folder))
    }

    fn command(&self, program: &str, key: Option<&str>, password: Option<&str>) -> Command {
        let mut command = Command::new(program);
        command
            .env("SSH_ASKPASS", self.0.path().join("ask"))
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("OWC_ASKED", self.0.path())
            .env("OWC_KEY", key.unwrap_or_default())
            .env("OWC_PASSWORD", password.unwrap_or_default())
            .kill_on_drop(true)
            .stdin(Stdio::null());
        command
    }

    fn about(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.0.path().join(name)).ok()
    }
}

#[cfg(unix)]
fn options(command: &mut Command) -> &mut Command {
    command.args([
        "-oStrictHostKeyChecking=ask",
        "-oNumberOfPasswordPrompts=1",
        "-oConnectTimeout=10",
        "-oControlMaster=no",
        "-oControlPath=none",
        "-oForwardAgent=no",
        "-oAddKeysToAgent=yes",
    ])
}

#[cfg(unix)]
async fn try_ssh(
    ssh: &str,
    asked: &Asked,
    key: Option<&str>,
    password: Option<&str>,
) -> Result<std::process::Output, String> {
    let mut command = asked.command("ssh", key, password);
    options(&mut command)
        .args(["-T", "-oClearAllForwardings=yes", "--", ssh, "true"])
        .stdout(Stdio::null());
    timeout(Duration::from_secs(40), command.output())
        .await
        .map_err(|_| UNREACHABLE)?
        .map_err(|e| e.to_string())
}

#[cfg(unix)]
async fn sign_in_with(
    ssh: &str,
    home: &Path,
    key: Option<&str>,
    password: Option<&str>,
) -> Result<SignIn, String> {
    validate_alias(ssh)?;
    let mut attempt = 0;
    let (asked, output) = loop {
        let asked = Asked::new().map_err(|e| e.to_string())?;
        let output = try_ssh(ssh, &asked, key, password).await?;
        attempt += 1;
        if output.status.success()
            || attempt == ATTEMPTS
            || !blocked(&String::from_utf8_lossy(&output.stderr))
        {
            break (asked, output);
        }
        sleep(PAUSE).await;
    };
    let errors = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        if asked.about("password").is_some() {
            use_key(ssh, home, &asked, key, password).await?;
        }
        return Ok(SignIn::Ready);
    }
    if errors.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        let fix = errors
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("ssh-keygen"))
            .unwrap_or("ssh-keygen -R <computer>");
        return Err(format!("{CHANGED} {fix}"));
    }
    if asked.about("password").is_some() {
        return Ok(SignIn::Password {
            wrong: password.is_some(),
        });
    }
    if asked.about("passphrase").is_some() {
        return Ok(SignIn::Passphrase {
            wrong: password.is_some(),
        });
    }
    if let Some(question) = asked.about("key")
        && let Some(found) = question
            .split_whitespace()
            .find(|word| word.starts_with("SHA256:"))
    {
        let found = found.trim_end_matches('.');
        if key != Some(found) {
            return Ok(SignIn::Trust { key: found.into() });
        }
    }
    Err(if errors.contains("Permission denied") {
        KEY_LOGIN
    } else {
        UNREACHABLE
    }
    .into())
}

#[cfg(unix)]
async fn own_key(ssh: &str, home: &Path) -> Result<PathBuf, String> {
    let output = Command::new("ssh")
        .args(["-G", "--", ssh])
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let settings = String::from_utf8_lossy(&output.stdout).into_owned();
    let existing = settings
        .lines()
        .filter_map(|line| line.strip_prefix("identityfile "))
        .map(|path| match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(path),
        })
        .find(|path| path.is_file() && path.with_added_extension("pub").is_file());
    if let Some(path) = existing {
        return Ok(path);
    }
    let folder = home.join(".ssh");
    let path = folder.join("id_ed25519");
    if path.exists() {
        return Err(KEY_LOGIN.into());
    }
    if !folder.exists() {
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&path)
        .stdin(Stdio::null())
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if made.success() {
        Ok(path)
    } else {
        Err("Couldn’t make an SSH key on this computer.".into())
    }
}

#[cfg(unix)]
async fn use_key(
    ssh: &str,
    home: &Path,
    asked: &Asked,
    key: Option<&str>,
    password: Option<&str>,
) -> Result<(), String> {
    let identity = own_key(ssh, home).await?;
    let (name, port) = match ssh.strip_prefix("ssh://") {
        Some(rest) => rest.rsplit_once(':').unwrap_or((rest, "22")),
        None => (ssh, ""),
    };
    let mut copied = String::new();
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            sleep(PAUSE).await;
        }
        let mut command = asked.command("ssh-copy-id", key, password);
        command.arg("-i").arg(identity.with_added_extension("pub"));
        if !port.is_empty() {
            command.args(["-p", port]);
        }
        let output = timeout(Duration::from_secs(60), command.arg(name).output())
            .await
            .map_err(|_| UNREACHABLE)?
            .map_err(|e| e.to_string())?;
        let works = owc_control::remote::remote_command(ssh)?
            .arg("true")
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if works.status.success() {
            return Ok(());
        }
        copied = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !blocked(&copied) && !blocked(&String::from_utf8_lossy(&works.stderr)) {
            break;
        }
    }
    eprintln!("ssh-copy-id: {copied}");
    Err("Signed in, but couldn’t set up an SSH key there. OWC needs one to come back without your password.".into())
}

#[cfg(unix)]
fn blocked(errors: &str) -> bool {
    [
        "Connection reset",
        "Connection closed",
        "Not allowed at this time",
    ]
    .iter()
    .any(|reason| errors.contains(reason))
}

#[cfg(not(unix))]
async fn sign_in_with(
    _ssh: &str,
    _home: &Path,
    _key: Option<&str>,
    _password: Option<&str>,
) -> Result<SignIn, String> {
    Err("Signing in to remote computers over SSH isn’t supported on Windows yet.".into())
}

#[tauri::command]
pub async fn sign_in(
    app: tauri::AppHandle,
    ssh: String,
    key: Option<String>,
    password: Option<String>,
) -> Result<SignIn, String> {
    use tauri::Manager;
    let password = password.map(Zeroizing::new);
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    sign_in_with(
        &ssh,
        &home,
        key.as_deref(),
        password.as_ref().map(|p| p.as_str()),
    )
    .await
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Host {
    pub name: String,
    pub address: Option<String>,
}

fn hosts(config: &str) -> Vec<Host> {
    let mut found: Vec<Host> = Vec::new();
    let mut current = Vec::new();
    for line in config.lines() {
        let line = line.trim();
        let Some((word, rest)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let rest = rest.trim().trim_start_matches('=').trim();
        match word.to_ascii_lowercase().as_str() {
            "host" => {
                current.clear();
                for name in rest.split_whitespace() {
                    if validate_alias(name).is_ok() && !found.iter().any(|h| h.name == name) {
                        current.push(found.len());
                        found.push(Host {
                            name: name.into(),
                            address: None,
                        });
                    }
                }
            }
            "match" => current.clear(),
            "hostname" => {
                for index in &current {
                    found[*index].address.get_or_insert_with(|| rest.into());
                }
            }
            _ => (),
        }
    }
    found.retain(|host| {
        host.address
            .as_deref()
            .is_none_or(|a| !a.contains("github.com") && !a.contains("gitlab.com"))
            && !matches!(
                host.name.as_str(),
                "github.com" | "gitlab.com" | "bitbucket.org"
            )
    });
    found
}

#[tauri::command]
pub fn ssh_hosts(app: tauri::AppHandle) -> Vec<Host> {
    use tauri::Manager;
    app.path()
        .home_dir()
        .ok()
        .and_then(|home| fs::read_to_string(home.join(".ssh/config")).ok())
        .map(|config| hosts(&config))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_settings_offer_named_computers_only() {
        let config = "Host *\n  User me\nHost studio lab\n  HostName 192.168.1.20\nHost !no *.example.org\nHost code\n  Hostname github.com\nhost=nas\n";
        assert_eq!(
            hosts(config),
            [
                ("studio", Some("192.168.1.20")),
                ("lab", Some("192.168.1.20")),
                ("nas", None)
            ]
            .map(|(name, address)| Host {
                name: name.into(),
                address: address.map(Into::into)
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "needs a real computer to sign in to"]
    async fn signing_in_asks_to_trust_then_for_a_password_and_then_neither() {
        let var = |name| std::env::var(name).unwrap();
        let (ssh, password) = (var("OWC_TEST_SSH"), var("OWC_TEST_SSH_PASSWORD"));
        let home = PathBuf::from(var("HOME"));
        let ask = async |key: Option<&str>, password: Option<&str>| {
            sign_in_with(&ssh, &home, key, password).await.unwrap()
        };
        let SignIn::Trust { key } = ask(None, None).await else {
            panic!("a new computer was trusted without asking");
        };
        let key = Some(key.as_str());
        assert_eq!(ask(key, None).await, SignIn::Password { wrong: false });
        assert_eq!(ask(key, Some("no")).await, SignIn::Password { wrong: true });
        assert_eq!(ask(key, Some(&password)).await, SignIn::Ready);
        assert_eq!(ask(None, None).await, SignIn::Ready);
    }
}
