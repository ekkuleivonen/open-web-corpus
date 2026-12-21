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
if [ "$3" = status ] && [ "$4" = --json ]; then
  state=running
  if [ -f "$HOME/stopped" ]; then state=stopped; fi
  if [ -f "$HOME/unknown" ]; then state=unresponsive; fi
  peer=PEER
  if [ -f "$HOME/restarted" ]; then
    peer=${NEW_PEER:-$peer}
    protocol=${NEW_PROTOCOL:-$protocol}
  fi
  echo "{\"version\":1,\"controlProtocol\":$protocol,\"peer\":{\"networkId\":\"NETWORK\",\"fleetId\":\"FLEET\",\"peerId\":\"$peer\",\"state\":\"$state\"}}"
  exit
fi
echo "$version $3 $4" >> "$HOME/actions"
case "$4" in
  stop) touch "$HOME/stopped" ;;
  start) [ -z "${FAIL_START:-}" ] || exit 1; rm "$HOME/stopped"; touch "$HOME/restarted" ;;
esac"#
        .replace("=PEER", &format!("={}", "cd".repeat(32)))
        .replace("FLEET", &"ba".repeat(32))
        .replace("NETWORK", &"ef".repeat(32));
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

fn peer_actions(root: &std::path::Path) -> Option<String> {
    let actions = fs::read_to_string(root.join("actions")).ok()?;
    let peer: String = actions
        .lines()
        .filter(|line| !line.ends_with(" browser install"))
        .map(|line| format!("{line}\n"))
        .collect();
    (!peer.is_empty()).then_some(peer)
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
    assert_eq!(new.peer, old.peer);
    assert_eq!(
        fs::read_to_string(linux.0.path().join("actions")).unwrap(),
        format!("{VERSION} browser install\n0.0.1 peer stop\n{VERSION} peer start\n")
    );
}

#[tokio::test]
async fn a_browser_that_cannot_be_installed_leaves_the_old_peer_running() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    let release = linux.0.path().join("release");
    let program = fs::read_to_string(&release).unwrap();
    fs::write(
        release,
        program.replace(
            "set -eu\n",
            "set -eu\n[ \"${3:-}\" != browser ] || exit 1\n",
        ),
    )
    .unwrap();
    let error = apply(download(&linux), &old).await.unwrap_err();
    assert!(error.contains("Could not install the browser"), "{error}");
    assert_eq!(peer_actions(linux.0.path()), None);
    assert_eq!(
        inspect(linux.command(), "box").await.unwrap().installed,
        old
    );
}

#[tokio::test]
async fn restart_must_match_peer_id_protocol_and_version() {
    for (key, value) in [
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
                .contains("After restarting the peer")
        );
    }
}

#[tokio::test]
async fn failed_restart_leaves_the_peer_stopped_and_does_not_retry() {
    let linux = installation();
    let old = inspect(linux.command(), "box").await.unwrap().installed;
    let mut cmd = download(&linux);
    cmd.env("FAIL_START", "yes");
    let message = apply(cmd, &old).await.unwrap_err();
    assert!(message.contains("Start peer"));
    let current = inspect(linux.command(), "box").await.unwrap().installed;
    assert_eq!(current.peer.unwrap().state, PeerState::Stopped);
    assert_eq!(peer_actions(linux.0.path()).unwrap().lines().count(), 2);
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

#[tokio::test]
async fn check_identity_and_boot_before_a_single_restart_and_leave_a_stopped_peer_stopped_on_update()
 {
    let linux = installation();
    let root = linux.0.path();
    let installed = inspect(linux.command(), "helsinki")
        .await
        .unwrap()
        .installed;
    let member = Member {
        network_id: "ef".repeat(32),
        fleet_id: "ba".repeat(32),
        peer_id: "cd".repeat(32),
    };
    target(&installed, &member).unwrap();
    assert!(
        inspect_at(linux.command(), "helsinki", Some("~/.local/share/owc"))
            .await
            .unwrap_err()
            .contains("absolute")
    );
    let mut unresponsive = installed.clone();
    unresponsive.peer.as_mut().unwrap().state = PeerState::Unresponsive;
    assert!(
        target(&unresponsive, &member)
            .unwrap_err()
            .contains("Check owc status")
    );
    for field in ["peerId", "networkId", "fleetId"] {
        let mut changed = serde_json::to_value(&installed).unwrap();
        changed["peer"][field] = "ab".repeat(32).into();
        assert!(target(&serde_json::from_value(changed).unwrap(), &member).is_err());
    }
    linux.tool("cat", "echo another-boot");
    assert_eq!(
        lifecycle(linux.command(), &installed, Action::Restart)
            .await
            .unwrap_err(),
        CHANGED
    );
    linux.tool("cat", "echo boot");
    assert!(!root.join("actions").exists());
    lifecycle(linux.command(), &installed, Action::Restart)
        .await
        .unwrap();
    lifecycle(linux.command(), &installed, Action::Stop)
        .await
        .unwrap();
    assert!(
        lifecycle(linux.command(), &installed, Action::Restart)
            .await
            .is_err()
    );
    let stopped = inspect(linux.command(), "helsinki")
        .await
        .unwrap()
        .installed;
    assert_eq!(stopped.peer.as_ref().unwrap().state, PeerState::Stopped);
    apply(download(&linux), &stopped).await.unwrap();
    assert_eq!(
        peer_actions(root).unwrap(),
        "0.0.1 peer stop\n0.0.1 peer start\n0.0.1 peer stop\n"
    );
    let new = inspect(linux.command(), "helsinki")
        .await
        .unwrap()
        .installed;
    assert_eq!(new.peer, stopped.peer);
    lifecycle(linux.command(), &new, Action::Start)
        .await
        .unwrap();
    assert_eq!(
        inspect(linux.command(), "helsinki")
            .await
            .unwrap()
            .installed
            .peer,
        installed.peer
    );
}

#[tokio::test]
async fn cancel_or_recover_before_confirmation_and_do_not_repeat_an_interrupted_restart() {
    let linux = installation();
    let root = linux.0.path();
    let installed = inspect(linux.command(), "box").await.unwrap().installed;
    let mut failed = Command::new("sh");
    failed.args(["-c", "exit 255"]);
    assert!(
        inspect(failed, "box")
            .await
            .unwrap_err()
            .contains("SSH failed")
    );
    let recovered = lifecycle_checked(linux.command(), &installed, Action::Restart, async {
        Err("Already reachable".into())
    })
    .await;
    assert_eq!(recovered.unwrap_err(), "Already reachable");
    assert!(!root.join("actions").exists());
    let mut lost = linux.command();
    lost.arg(
        r#"owc=$HOME/.local/bin/owc
    data=$HOME/.local/share/owc
    printf '%s\t%s\t%s\t%s\tboot\n' "$(id -un)" "$HOME" "$("$owc" --version)" "$data"
    "$owc" --data "$data" status --json
    read -r step
    "$owc" --data "$data" peer "$step"
    exit 255"#,
    );
    let result = lifecycle(lost, &installed, Action::Restart).await;
    assert!(result.unwrap_err().contains("interrupted"));
    assert_eq!(
        fs::read_to_string(root.join("actions")).unwrap(),
        "0.0.1 peer stop\n"
    );
    assert!(root.join("stopped").exists());
}

#[tokio::test]
async fn adding_over_ssh_keeps_the_ticket_out_of_arguments_and_starts_a_distinct_peer_in_my_fleet()
{
    use owc_control::{
        Client,
        fleet::{Icon, Limit, Operation, Profile, Reply},
        peer_dir, remote,
    };
    let linux = Linux::new();
    let root = linux.0.path();
    let remote_data = root.join(".local/share/owc");
    let laptop = root.join("laptop");
    let cli = crate::bundled_owc().unwrap();
    struct Stop(std::path::PathBuf);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = std::process::Command::new(crate::bundled_owc().unwrap())
                .arg("--data")
                .arg(&self.0)
                .args(["peer", "stop"])
                .output();
        }
    }
    let _peers = [Stop(laptop.clone()), Stop(remote_data.clone())];
    fs::create_dir_all(root.join(".local/bin")).unwrap();
    linux.tool(
        ".local/bin/owc",
        r#"printf '%s\n' "$@" >> "$HOME/commands"
exec "$RELEASE" "$@""#,
    );
    linux.tool(
        "ssh",
        r#"printf '%s\n' "$@" >> "$HOME/commands"
while [ "$1" != -- ]; do shift; done
[ "$2" = linux ] || exit 255
exec sh -c "$3""#,
    );
    let created = Command::new(&cli)
        .arg("--data")
        .arg(&laptop)
        .args(["network", "create", "--yes", "--name", "Nordic news"])
        .output()
        .await
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let client = async || Client::connect(&peer_dir(&laptop)).await.unwrap();
    let first = client().await.status().await.unwrap();
    let mut check = linux.command();
    check.env("RELEASE", &cli);
    let mut remote = Remote::open(check, None).unwrap();
    let mut computer = remote.check("linux".into()).await.unwrap().computer;
    assert!(remote.peer().await.unwrap().is_none());
    remote.finish().await.unwrap();
    let add = async |computer: &remote::Computer| {
        Command::new(&cli)
            .arg("--data")
            .arg(&laptop)
            .args([
                "fleet",
                "add",
                "linux",
                "--expected-peer",
                &first.peer_id,
                "--cpu-millicores=17",
                "--reviewed",
            ])
            .arg(serde_json::to_string(computer).unwrap())
            .env("RELEASE", &cli)
            .env("HOME", root.canonicalize().unwrap())
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .output()
            .await
            .unwrap()
    };
    computer.boot = "changed".into();
    assert!(!add(&computer).await.status.success());
    assert!(!remote_data.join("peer").exists());
    computer.boot = "boot".into();
    let result = add(&computer).await;
    assert!(result.status.success(), "{result:?}");
    let id = String::from_utf8(result.stdout).unwrap().trim().to_owned();
    let other = async || {
        Client::connect(&peer_dir(&remote_data))
            .await
            .unwrap()
            .status()
            .await
            .unwrap()
    };
    let added = other().await;
    assert_eq!(added.peer_id, id);
    assert_eq!(added.network_id, first.network_id);
    assert_eq!(added.fleet_id, first.fleet_id);
    assert_ne!(added.peer_id, first.peer_id);
    assert_eq!(added.contribution.cpu_millicores, Some(17));
    assert!(!add(&computer).await.status.success());
    let commands = fs::read_to_string(root.join("commands")).unwrap();
    assert!(!commands.contains("owc3"));
    assert!(commands.contains("-oStrictHostKeyChecking=yes"));
    assert!(commands.contains("\njoin\n--yes\n--stdin\n"));
    let manage = async |op| client().await.fleet(id.clone(), op).await.unwrap();
    let reachable = async || {
        timeout(Duration::from_secs(20), async {
            loop {
                if let Reply::Details(details) = manage(Operation::Inspect).await {
                    break details;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap()
    };
    assert_eq!(reachable().await.peer_id, id);
    let profile = Profile {
        name: "Helsinki".into(),
        icon: Icon::CloudVm,
    };
    assert!(
        matches!(manage(Operation::Rename(profile.clone())).await,Reply::Details(d) if d.profile == profile)
    );
    let edit = Operation::Edit {
        cpu_millicores: Limit::Keep,
        memory_bytes: Limit::At(1),
        disk_bytes: Limit::Keep,
    };
    assert!(
        matches!(manage(edit).await,Reply::Details(d) if d.contribution.memory_bytes == Some(1))
    );
    timeout(Duration::from_secs(5), async {
        while client()
            .await
            .status()
            .await
            .unwrap()
            .neighbours
            .get(&id)
            .and_then(|info| info.as_ref()?.memory_bytes)
            != Some(1)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(other().await.contribution.memory_bytes, Some(1));
    let command = || {
        let mut command = linux.command();
        command.env("RELEASE", &cli);
        command
    };
    let installed = inspect(command(), "linux").await.unwrap().installed;
    assert_eq!(installed.peer.as_ref().unwrap().peer_id, id);
    lifecycle(command(), &installed, Action::Restart)
        .await
        .unwrap();
    let reconnected = reachable().await;
    assert_eq!(reconnected.profile, profile);
    assert_eq!(reconnected.limits.unwrap().memory_bytes, Some(1));
    assert_eq!(other().await.peer_id, id);
    assert_eq!(
        client().await.status().await.unwrap().peer_id,
        first.peer_id
    );
}
