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
        linux.tool("cat", "echo boot");
        linux.tool(
            "awk",
            r#"if [ "$2" = /proc/meminfo ]; then echo 900000; else exec /usr/bin/awk "$@"; fi"#,
        );
        linux.tool(
            "flock",
            r#"[ "$1" = -n ] || exit 2
exec /usr/bin/perl -e 'use Fcntl ":flock"; open(my $dir, "<&=", $ARGV[0]) or exit 2; exit(flock($dir, LOCK_EX | LOCK_NB) ? 0 : 1)' "$2""#,
        );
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
            .env("HOME", self.0.path().canonicalize().unwrap())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()));
        cmd
    }

    async fn request(&self) -> Request {
        let mut remote = Remote::open(self.command(), None).unwrap();
        let computer = remote.check("linux".into()).await.unwrap().computer;
        if computer.installed {
            let line = remote.line().await.unwrap();
            assert!(remote::compatible_peer(line.as_bytes()).unwrap().is_none());
            assert!(
                remote::status(line.as_bytes())
                    .unwrap()
                    .recommended
                    .unwrap()
                    .cpu_millicores
                    .is_some()
            );
        }
        remote.finish().await.unwrap();
        Request {
            computer,
            name: "News: Alice’s 'reviews' $(false)".into(),
            limits: serde_json::from_str(r#"{"cpu_millicores":13}"#).unwrap(),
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
    linux.tool(
        ".local/bin/owc",
        &format!(
            "exec {} \"$@\"",
            remote::quote(crate::bundled_owc().unwrap().to_str().unwrap())
        ),
    );
    let r = linux.request().await;
    let mut remote = Remote::open(linux.command(), Some(&r)).unwrap();
    remote.check("linux".into()).await.unwrap();
    remote.proceed().await.unwrap();
    assert!(remote.peer().await.unwrap().is_none());
    remote.proceed().await.unwrap();
    let peer = remote.peer().await.unwrap().unwrap().peer_id;
    remote.child.stdin.take();
    assert!(remote.finish().await.is_err());
    let data = root.join(".local/share/owc");
    assert!(!data.join("peer").exists());
    let saved = prepare(linux.command(), &r).await.unwrap().unwrap();
    let limits: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join("peer/contribution.json")).unwrap()).unwrap();
    assert_eq!(limits["cpu_millicores"], 13);
    let disk_bytes = limits["disk_bytes"].as_u64().unwrap();
    assert!(disk_bytes > 0);
    if disk_bytes >= 1 << 30 {
        assert_eq!(disk_bytes % (1 << 30), 0);
    }
    assert_ne!(peer, saved.peer_id);
    let key = data.join("peer/peer.key");
    let original = fs::read(&key).unwrap();
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("already exists")
    );
    assert_eq!(fs::read(key).unwrap(), original);
}

#[tokio::test]
async fn a_changed_destination_cannot_install_and_installing_alone_never_creates_a_peer() {
    let linux = Linux::new();
    let r = linux.request().await;
    linux.tool("cat", "echo changed");
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("changed")
    );
    assert!(!linux.0.path().join(".local").exists());
    linux.tool("cat", "echo boot");
    linux.tool("ln", r#"shift; exec /bin/ln "$@""#);
    linux.tool("tar", r#"cp "$RELEASE" "$4/owc""#);
    let mut cmd = linux.command();
    cmd.env("RELEASE", crate::bundled_owc().unwrap()).env("SUMS", "e80b71cd14d3cbd65f4173abcbfcf01a545dbca32a72d575108b553a648cc96f  owc-aarch64-unknown-linux-gnu.tar.gz");
    assert!(prepare(cmd, &r).await.unwrap().is_none());
    assert!(linux.request().await.computer.installed);
    assert!(!linux.0.path().join(".local/share/owc/peer").exists());
}

#[tokio::test]
async fn never_install_over_existing_data_or_through_a_redirected_folder() {
    let linux = Linux::new();
    let root = linux.0.path();
    let r = linux.request().await;
    let data = root.join(".local/share/owc");
    let existing = root.join("existing");
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    fs::create_dir(&existing).unwrap();
    symlink(&existing, &data).unwrap();
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("permissions")
    );
    fs::remove_file(&data).unwrap();
    fs::create_dir(&data).unwrap();
    symlink(&existing, data.join("peer")).unwrap();
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("already exists")
    );
    assert!(!root.join(".local/bin").exists());
    assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);
}
