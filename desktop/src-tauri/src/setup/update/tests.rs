use super::*;
use crate::setup::tests::Linux;
use std::fs;

fn installation() -> Linux {
    let linux = Linux::new();
    let root = linux.0.path();
    fs::create_dir_all(root.join(".local/bin")).unwrap();
    fs::create_dir_all(root.join(".local/share/owc")).unwrap();
    linux.tool("tar", r#"cp "$HOME/release" "$4/owc""#);
    let program = r#"
set -eu
if [ "$1" = --version ]; then
  if [ -f "$HOME/restarted" ]; then version=${NEW_VERSION:-$version}; fi
  echo "owc $version"; exit
fi
if [ "$3" = network ]; then
  state=running
  if [ -f "$HOME/stopped" ]; then state=stopped; fi
  if [ -f "$HOME/unknown" ]; then state=unresponsive; fi
  network=NETWORK
  peer=PEER
  if [ -f "$HOME/restarted" ]; then
    network=${NEW_NETWORK:-$network}
    peer=${NEW_PEER:-$peer}
    protocol=${NEW_PROTOCOL:-$protocol}
  fi
  echo "{\"version\":1,\"controlProtocol\":$protocol,\"networks\":[{\"name\":\"active\",\"networkId\":\"$network\",\"peerId\":\"$peer\",\"state\":\"$state\"},{\"name\":\"quiet\",\"networkId\":null,\"peerId\":\"QUIET\",\"state\":\"stopped\"}]}"
  exit
fi
echo "$version $4 $6" >> "$HOME/actions"
case "$6" in
  stop) touch "$HOME/stopped" ;;
  start) [ -z "${FAIL_START:-}" ] || exit 1; rm "$HOME/stopped"; touch "$HOME/restarted" ;;
esac"#
        .replace("=NETWORK", &format!("={}", "ab".repeat(32)))
        .replace("=PEER", &format!("={}", "cd".repeat(32)))
        .replace("QUIET", &"ef".repeat(32));
    linux.tool(
        ".local/bin/owc",
        &format!("version=0.0.1; protocol=1\n{program}"),
    );
    linux.tool(
        "release",
        &format!("version={VERSION}; protocol={PROTOCOL_VERSION}\n{program}"),
    );
    linux
}

fn download(linux: &Linux) -> Command {
    let mut command = linux.command();
    command.env("SUMS", "e80b71cd14d3cbd65f4173abcbfcf01a545dbca32a72d575108b553a648cc96f  owc-aarch64-unknown-linux-gnu.tar.gz");
    command
}

#[tokio::test]
async fn bad_digest_or_changed_state_leaves_the_old_peer_running() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    let mut bad = download(&linux);
    bad.env("SUMS", "bad  owc-aarch64-unknown-linux-gnu.tar.gz");
    assert!(apply(bad, &old).await.unwrap_err().contains("SHA-256"));
    assert_eq!(
        inspect(linux.command(), "box").await.unwrap().installed,
        old
    );
    fs::write(linux.0.path().join("unknown"), "").unwrap();
    assert_eq!(apply(download(&linux), &old).await.unwrap_err(), CHANGED);
    assert!(
        inspect(linux.command(), "box")
            .await
            .unwrap()
            .blocked
            .is_some()
    );
    assert!(!linux.0.path().join("actions").exists());
}

#[tokio::test]
async fn only_running_peers_stop_with_the_old_program_and_start_with_the_new_one() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    apply(download(&linux), &old).await.unwrap();
    let new = inspect(linux.command(), "box").await.unwrap().installed;
    assert_eq!(new.networks, old.networks);
    assert_eq!(
        fs::read_to_string(linux.0.path().join("actions")).unwrap(),
        format!("0.0.1 active stop\n{VERSION} active start\n")
    );
}

#[tokio::test]
async fn restart_must_match_both_ids_protocol_and_version() {
    for (key, value) in [
        ("NEW_NETWORK", "00".repeat(32)),
        ("NEW_PEER", "11".repeat(32)),
        ("NEW_PROTOCOL", "1".into()),
        ("NEW_VERSION", "0.0.1".into()),
    ] {
        let linux = installation();
        let old = inspect(linux.command(), "box").await.unwrap().installed;
        let mut cmd = download(&linux);
        cmd.env(key, value);
        assert!(
            apply(cmd, &old)
                .await
                .unwrap_err()
                .contains("After restarting active")
        );
    }
}

#[tokio::test]
async fn failed_restart_names_the_stopped_peer_and_does_not_retry() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    let mut cmd = download(&linux);
    cmd.env("FAIL_START", "yes");
    let message = apply(cmd, &old).await.unwrap_err();
    assert!(message.contains("active") && message.contains("Start peer"));
    let current = inspect(linux.command(), "box").await.unwrap().installed;
    assert_eq!(current.networks[0].state, PeerState::Stopped);
    assert_eq!(
        fs::read_to_string(linux.0.path().join("actions"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[tokio::test]
async fn wrong_release_cannot_stop_a_peer_even_with_a_valid_digest() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    let release = linux.0.path().join("release");
    let program = fs::read_to_string(&release).unwrap();
    fs::write(release, program.replace(VERSION, "0.0.2")).unwrap();
    assert!(
        apply(download(&linux), &old)
            .await
            .unwrap_err()
            .contains("download does not match")
    );
    assert!(!linux.0.path().join("actions").exists());
    assert_eq!(
        inspect(linux.command(), "box").await.unwrap().installed,
        old
    );
}
