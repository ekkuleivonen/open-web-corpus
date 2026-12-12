use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

pub(super) struct Linux(pub(super) tempfile::TempDir);

impl Linux {
    pub(super) fn new() -> Self {
        let linux = Self(tempfile::tempdir_in("/tmp").unwrap());
        linux.tool(
            "uname",
            r#"case "$1" in -m) echo aarch64;; *) echo Linux;; esac"#,
        );
        linux.tool("getconf", "exit 0");
        linux.tool("nproc", "echo 2");
        linux.tool(
            "awk",
            r#"if [ "$2" = /proc/meminfo ]; then echo 900000; else exec /usr/bin/awk "$@"; fi"#,
        );
        linux.tool("flock", "exit 0");
        linux.tool(
            "mv",
            r#"if [ "$1" = -Tn ] || [ "$1" = -fT ]; then shift; fi; exec /bin/mv "$@""#,
        );
        linux.tool(
            "curl",
            r#"case "$2" in
                */SHA256SUMS.txt) printf '%s\n' "$SUMS" > "$4";;
                *) echo fixture > "$4";;
            esac"#,
        );
        linux
    }

    pub(super) fn tool(&self, name: &str, body: &str) {
        let file = self.0.path().join(name);
        fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub(super) fn command(&self) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .env("HOME", self.0.path())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()));
        cmd
    }

    async fn request(&self) -> Request {
        let mut remote = Remote::open(self.command(), None).unwrap();
        let computer = remote.check("linux".into()).await.unwrap().computer;
        if computer.installed {
            remote.networks().await.unwrap();
        }
        remote.finish().await.unwrap();
        Request {
            computer,
            network: "lab".into(),
        }
    }
}

#[tokio::test]
async fn unsupported_or_unwritable_destinations_fail_before_download() {
    let linux = Linux::new();
    let r = linux.request().await;
    linux.tool("uname", "echo unsupported");
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("Linux")
    );
    assert!(!linux.0.path().join(".local").exists());
    let other = Linux::new();
    fs::write(other.0.path().join(".local"), "occupied").unwrap();
    assert!(
        prepare(other.command(), &r)
            .await
            .unwrap_err()
            .contains("permissions")
    );
}

#[tokio::test]
async fn missing_or_wrong_archive_digest_stops_before_extraction() {
    let linux = Linux::new();
    linux.tool("tar", r#"touch "$HOME/extracted"; exit 1"#);
    let r = linux.request().await;
    for sums in ["", "bad  owc-aarch64-unknown-linux-gnu.tar.gz"] {
        let mut cmd = linux.command();
        cmd.env("SUMS", sums);
        assert!(prepare(cmd, &r).await.unwrap_err().contains("SHA-256"));
        assert!(!linux.0.path().join("extracted").exists());
        assert!(!linux.0.path().join(".local/bin/owc").exists());
    }
}

#[tokio::test]
async fn interrupted_setup_does_not_publish_or_replace_a_peer() {
    let linux = Linux::new();
    let root = linux.0.path();
    fs::create_dir_all(root.join(".local/bin")).unwrap();
    symlink(crate::bundled_owc().unwrap(), root.join(".local/bin/owc")).unwrap();
    let r = linux.request().await;
    let mut remote = Remote::open(linux.command(), Some(&r)).unwrap();
    remote.check("linux".into()).await.unwrap();
    remote.proceed().await.unwrap();
    assert!(remote.networks().await.unwrap().is_empty());
    remote.proceed().await.unwrap();
    let peer = remote.networks().await.unwrap().remove(0).peer_id;
    remote.child.stdin.take();
    assert!(remote.finish().await.is_err());
    let data = root.join(".local/share/owc");
    assert!(!data.join("networks/lab").exists());
    let saved = prepare(linux.command(), &r).await.unwrap();
    assert_ne!(peer, saved.peer_id);
    let key = data.join("networks/lab/peer.key");
    let original = fs::read(&key).unwrap();
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("already exists")
    );
    assert_eq!(fs::read(key).unwrap(), original);
}
