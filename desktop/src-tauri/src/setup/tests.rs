use owc_control::remote::{Remote, Request, compatible_peer};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tokio::process::Command;

pub(super) struct Linux(pub(super) tempfile::TempDir);

impl Linux {
    pub(super) fn new() -> Self {
        let linux = Self(tempfile::tempdir_in("/tmp").unwrap());
        linux.tool(
            "uname",
            r#"case "$1" in -m) echo aarch64;; -n) echo studio;; *) echo Linux;; esac"#,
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
            assert!(compatible_peer(line.as_bytes()).unwrap().is_none());
        }
        remote.finish().await.unwrap();
        Request {
            computer,
            peer_id: None,
            again: false,
            discard: false,
        }
    }
}

async fn prepare(command: Command, request: &Request) -> Result<bool, String> {
    Ok(Remote::prepare(command, request).await?.is_some())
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
    assert!(!prepare(cmd, &r).await.unwrap());
    assert!(linux.request().await.computer.installed);
    assert!(!linux.0.path().join(".local/share/owc/peer").exists());
}

#[tokio::test]
async fn never_install_through_a_redirected_folder() {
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
            .contains("permissions")
    );
    assert!(!root.join(".local/bin").exists());
    assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);
}
