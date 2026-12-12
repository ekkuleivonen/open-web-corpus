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
            network_id: "ab".repeat(32),
            address: "/ip4/127.0.0.1/udp/5555/quic-v1".into(),
            note: "I'm $(touch \"$HOME/oops\")".into(),
            storage: "1MB".into(),
            bandwidth: "1GB/day".into(),
            memory: "512MB".into(),
            cores: 1,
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
async fn interrupted_join_keeps_the_signed_request_and_never_reuses_an_existing_network() {
    let linux = Linux::new();
    let root = linux.0.path();
    fs::create_dir_all(root.join(".local/bin")).unwrap();
    symlink(crate::bundled_owc().unwrap(), root.join(".local/bin/owc")).unwrap();
    let mut r = linux.request().await;
    let mut remote = Remote::open(linux.command(), Some(&r)).unwrap();
    remote.check("linux".into()).await.unwrap();
    remote.proceed().await.unwrap();
    assert!(remote.networks().await.unwrap().is_empty());
    remote.proceed().await.unwrap();
    let peer = remote.networks().await.unwrap().remove(0).peer_id;
    remote.child.stdin.take();
    assert!(remote.finish().await.is_err());
    let data = root.join(".local/share/owc");
    let stage = data.join(".first-peer/networks/new");
    let original = ["trust.cbor", "peer.key", "member.key"]
        .map(|file| (file, fs::read(stage.join(file)).unwrap()));
    r.network_id = "cd".repeat(32);
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("unfinished")
    );
    r.network_id = "ab".repeat(32);
    r.note = "different note".into();
    let result = prepare(linux.command(), &r).await.unwrap();
    assert_eq!(result.peer_id, peer);
    let saved = data.join("networks/lab");
    assert_eq!(
        owc_control::Offer::load(&saved).unwrap().memory_bytes,
        Some(512_000_000)
    );
    assert!(!root.join("oops").exists());
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::json!({
            "target":{"network":"lab","ssh":"linux","data":null},"networkId":r.network_id,"peerId":peer
        })
    );
    for (name, id) in [("other", "ab"), ("lab", "cd")] {
        r.network = name.into();
        r.network_id = id.repeat(32);
        assert!(
            prepare(linux.command(), &r)
                .await
                .unwrap_err()
                .contains("already exists")
        );
    }
    assert!(!stage.exists());
    for (file, bytes) in original {
        assert_eq!(fs::read(saved.join(file)).unwrap(), bytes);
    }
}

#[tokio::test]
async fn a_changed_installation_or_an_excessive_offer_cannot_create_a_peer() {
    let linux = Linux::new();
    let mut r = linux.request().await;
    r.cores = 3;
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("offer")
    );
    assert!(!linux.0.path().join(".local").exists());
    r.cores = 1;
    linux.tool(
        "owc",
        r#"echo '{"version":1,"controlProtocol":1,"networks":[]}'"#,
    );
    let bin = linux.0.path().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink(linux.0.path().join("owc"), bin.join("owc")).unwrap();
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("changed")
    );
    r.computer.installed = true;
    assert!(
        prepare(linux.command(), &r)
            .await
            .unwrap_err()
            .contains("Update owc")
    );
    assert!(bin.join("owc").is_symlink());
    assert!(!linux.0.path().join(".local/share/owc/.first-peer").exists());
}

#[test]
fn a_one_time_code_never_falls_through_to_an_access_request() {
    let mut input = serde_json::json!({
        "computer":{"ssh":"linux","home":"/home/alice","arch":"aarch64","user":"alice","installed":true},
        "network":"lab","networkId":"ab".repeat(32),"address":"/ip4/127.0.0.1/udp/5555/quic-v1",
        "note":"","storage":"1GB","memory":"512MB","bandwidth":"1GB/day","cores":1
    });
    assert!(serde_json::from_value::<Request>(input.clone()).is_ok());
    input["code"] = "one-time".into();
    assert!(serde_json::from_value::<Request>(input).is_err());
}
