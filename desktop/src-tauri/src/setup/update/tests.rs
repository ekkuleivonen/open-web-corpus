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
  known=null
  if [ "$state" = running ]; then known="{\"$peer\":\"FLEET\"}"; fi
  echo "{\"version\":1,\"controlProtocol\":$protocol,\"peer\":{\"fleetIds\":$known,\"networkId\":\"NETWORK\",\"fleetId\":\"FLEET\",\"peerId\":\"$peer\",\"state\":\"$state\"}}"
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
    let mut cmd = download(&linux);
    cmd.env("SHELL", "/bin/bash");
    apply(cmd, &old).await.unwrap();
    let new = inspect(linux.command(), "box").await.unwrap().installed;
    assert_eq!(new.peer, old.peer);
    assert_eq!(
        fs::read_to_string(linux.0.path().join("actions")).unwrap(),
        format!("{VERSION} browser install\n0.0.1 peer stop\n{VERSION} peer start\n")
    );
    assert!(!linux.0.path().join(".bashrc").exists());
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

struct Pair {
    linux: Linux,
    laptop: std::path::PathBuf,
}

impl Drop for Pair {
    fn drop(&mut self) {
        for data in [&self.laptop, &self.there()] {
            let _ = std::process::Command::new(crate::bundled_owc().unwrap())
                .arg("--data")
                .arg(data)
                .args(["peer", "stop"])
                .output();
        }
    }
}

impl Pair {
    fn new() -> Self {
        let linux = Linux::new();
        let root = linux.0.path();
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
        let laptop = root.join("laptop");
        Self { linux, laptop }
    }

    fn there(&self) -> std::path::PathBuf {
        self.linux.0.path().join(".local/share/owc")
    }

    async fn owc(&self, data: &std::path::Path, args: &[&str]) -> std::process::Output {
        let root = self.linux.0.path();
        Command::new(crate::bundled_owc().unwrap())
            .arg("--data")
            .arg(data)
            .args(args)
            .env("RELEASE", crate::bundled_owc().unwrap())
            .env("HOME", root.canonicalize().unwrap())
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .output()
            .await
            .unwrap()
    }

    async fn ok(&self, data: &std::path::Path, args: &[&str]) -> String {
        let output = self.owc(data, args).await;
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    async fn review(&self) -> serde_json::Value {
        let review = self
            .ok(&self.laptop, &["fleet", "add", "linux", "--review"])
            .await;
        serde_json::from_str(&review).unwrap()
    }

    async fn add(&self, review: &serde_json::Value, keep: &[&str]) -> std::process::Output {
        let reviewed = serde_json::json!({
            "computer": review["computer"],
            "peerId": review["peer"]["peerId"],
            "networkName": review["networkName"],
        })
        .to_string();
        let args = [&["fleet", "add", "linux", "--reviewed", &reviewed], keep].concat();
        self.owc(&self.laptop, &args).await
    }

    async fn status(&self, data: &std::path::Path) -> owc_control::StatusInfo {
        owc_control::Client::connect(&owc_control::peer_dir(data))
            .await
            .unwrap()
            .status()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_computer_on_its_own_adds_resets_and_adds_back_another_over_ssh() {
    let pair = Pair::new();
    let (laptop, there) = (&pair.laptop, &pair.there());
    pair.ok(laptop, &["network", "create", "--solo", "--yes"])
        .await;
    let before = pair.status(laptop).await;

    let mut review = pair.review().await;
    assert_eq!(review["direction"], "here");
    assert_eq!(review["computer"]["hostname"], "studio");
    assert!(review["suggestedName"].is_string());
    assert!(!pair.add(&review, &[]).await.status.success());
    assert!(pair.status(laptop).await.is_solo());
    assert!(!there.join("peer").exists());
    review["networkName"] = "Nordic news".into();
    let mut changed = review.clone();
    changed["computer"]["boot"] = "changed".into();
    assert!(!pair.add(&changed, &[]).await.status.success());
    assert!(!there.join("peer").exists());

    let added = pair.add(&review, &[]).await;
    assert!(added.status.success(), "{added:?}");
    let here = pair.status(laptop).await;
    let other = pair.status(there).await;
    assert_eq!(here.peer_id, before.peer_id);
    assert!(!here.is_solo());
    assert_eq!(here.name.as_deref(), Some("Nordic news"));
    assert_eq!(other.name, here.name);
    assert_eq!(other.network_id, here.network_id);
    assert_eq!(other.fleet_id, here.fleet_id);
    let commands = fs::read_to_string(pair.linux.0.path().join("commands")).unwrap();
    assert!(!commands.contains("owc3"));
    assert!(commands.contains("-oStrictHostKeyChecking=yes"));
    assert!(commands.contains("\njoin\n--yes\n--stdin\n"));

    let review = pair.review().await;
    assert_eq!(review["direction"], "already");
    assert!(pair.add(&review, &[]).await.status.success());
    assert_eq!(pair.status(there).await.peer_id, other.peer_id);

    pair.ok(
        laptop,
        &["fleet", "remove", &other.peer_id, "--over", "linux"],
    )
    .await;
    assert!(!there.join("peer").exists());
    assert!(pair.status(laptop).await.removed.contains(&other.peer_id));

    let review = pair.review().await;
    assert_eq!(review["direction"], "here");
    assert!(review["suggestedName"].is_null());
    assert!(pair.add(&review, &[]).await.status.success());
    let back = pair.status(there).await;
    assert_ne!(back.peer_id, other.peer_id);
    assert_eq!(back.fleet_id, here.fleet_id);
}

#[tokio::test]
async fn a_computer_on_its_own_goes_to_the_network_of_the_one_it_adds() {
    let pair = Pair::new();
    let (laptop, there) = (&pair.laptop, &pair.there());
    pair.ok(laptop, &["network", "create", "--solo", "--yes"])
        .await;
    pair.ok(there, &["network", "create", "--name=Nordic", "--yes"])
        .await;
    let theirs = pair.status(there).await;
    let review = pair.review().await;
    assert_eq!(review["direction"], "there");
    assert!(review["suggestedName"].is_null());
    let added = pair.add(&review, &[]).await;
    assert!(added.status.success(), "{added:?}");
    let here = pair.status(laptop).await;
    assert_eq!(here.name.as_deref(), Some("Nordic"));
    assert_eq!(here.fleet_id, theirs.fleet_id);
    assert_eq!(pair.status(there).await.peer_id, theirs.peer_id);
    let commands = fs::read_to_string(pair.linux.0.path().join("commands")).unwrap();
    assert!(!commands.contains("owc3"));
}

#[tokio::test]
async fn a_removed_computer_that_was_off_comes_back_with_its_pages() {
    let pair = Pair::new();
    let (laptop, there) = (&pair.laptop, &pair.there());
    pair.ok(laptop, &["network", "create", "--name=Home", "--yes"])
        .await;
    let review = pair.review().await;
    assert!(pair.add(&review, &[]).await.status.success());
    let removed = pair.status(there).await.peer_id;
    pair.ok(there, &["peer", "stop"]).await;
    pair.ok(laptop, &["fleet", "remove", &removed]).await;

    let review = pair.review().await;
    assert_eq!(review["direction"], "here");
    let added = pair.add(&review, &[]).await;
    assert!(added.status.success(), "{added:?}");
    let back = pair.status(there).await;
    assert_ne!(back.peer_id, removed);
    assert_eq!(back.fleet_id, pair.status(laptop).await.fleet_id);
}

#[tokio::test]
async fn desktop_symlink_can_be_inspected_and_managed_but_blocks_headless_update() {
    let linux = installation();
    let root = linux.0.path();
    let desktop_dir = root.join(".local/lib/open-web-corpus");
    fs::create_dir_all(&desktop_dir).unwrap();
    fs::rename(root.join(".local/bin/owc"), desktop_dir.join("owc")).unwrap();
    linux.tool(".local/lib/open-web-corpus/owc-desktop", "exit 0");
    std::os::unix::fs::symlink(desktop_dir.join("owc"), root.join(".local/bin/owc")).unwrap();

    let review = inspect(linux.command(), "box").await.unwrap();
    assert!(review.installed.desktop);
    assert!(
        review
            .blocked
            .as_deref()
            .is_some_and(|msg| msg.contains("desktop app")),
        "{review:?}"
    );

    lifecycle(linux.command(), &review.installed, Action::Stop)
        .await
        .unwrap();
    let stopped = inspect(linux.command(), "box").await.unwrap().installed;
    assert_eq!(stopped.peer.as_ref().unwrap().state, PeerState::Stopped);
    lifecycle(linux.command(), &stopped, Action::Start)
        .await
        .unwrap();

    let err = apply(download(&linux), &review.installed)
        .await
        .unwrap_err();
    assert!(err.contains("desktop app"), "{err}");
    assert!(
        fs::symlink_metadata(root.join(".local/bin/owc"))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    let outside = tempfile::tempdir_in("/tmp").unwrap();
    let external = outside.path().join("owc");
    fs::copy(desktop_dir.join("owc"), &external).unwrap();
    fs::remove_file(root.join(".local/bin/owc")).unwrap();
    std::os::unix::fs::symlink(&external, root.join(".local/bin/owc")).unwrap();
    assert_eq!(inspect(linux.command(), "box").await.unwrap_err(), MANUAL);
}

#[tokio::test]
async fn remote_add_and_manage_surface_service_startup_notices() {
    let pair = Pair::new();
    let laptop = &pair.laptop;
    pair.ok(laptop, &["network", "create", "--name=Home", "--yes"])
        .await;
    pair.linux.tool(
        ".local/bin/owc",
        r#"printf '%s\n' "$@" >> "$HOME/commands"
"$RELEASE" "$@"
rc=$?
if [ "$rc" -eq 0 ]; then
  case "$*" in
    *" join "*|*" peer start"*)
      printf 'This peer will start when you log in. To start it after a reboot before anyone logs in, run:\n  sudo loginctl enable-linger alice\n' >&2
      ;;
  esac
fi
exit "$rc""#,
    );

    let mut review = pair.review().await;
    assert_eq!(review["suggestedName"], "Home");
    review["networkName"] = "Nordic news".into();
    let added = pair.add(&review, &[]).await;
    assert!(added.status.success(), "{added:?}");
    for computer in [laptop, &pair.there()] {
        let name = pair.status(computer).await.name;
        assert_eq!(name.as_deref(), Some("Nordic news"));
    }
    let stdout = String::from_utf8_lossy(&added.stdout);
    assert!(
        stdout.contains("\"step\":\"notice\"")
            && stdout.contains("On linux: This peer will start when you log in.")
            && stdout.contains("sudo loginctl enable-linger alice"),
        "{stdout}"
    );

    let linux = installation();
    let root = linux.0.path();
    fs::write(root.join("stopped"), "").unwrap();
    fs::rename(
        root.join(".local/bin/owc"),
        root.join(".local/bin/owc-real"),
    )
    .unwrap();
    linux.tool(
        ".local/bin/owc",
        r#""$HOME/.local/bin/owc-real" "$@"
rc=$?
if [ "$rc" -eq 0 ] && [ "${4:-}" = start ]; then
  printf 'This peer will start when you log in. To start it after a reboot before anyone logs in, run:\n  sudo loginctl enable-linger alice\n' >&2
fi
exit "$rc""#,
    );
    let stopped = inspect(linux.command(), "box").await.unwrap().installed;
    let notice = lifecycle_checked(linux.command(), &stopped, Action::Start, async { Ok(()) })
        .await
        .unwrap();
    let notice = notice.expect("expected remote service startup notice");
    assert!(
        notice.contains("On box: This peer will start when you log in.")
            && notice.contains("sudo loginctl enable-linger alice"),
        "{notice}"
    );

    let upgrade_linux = installation();
    let upgrade_root = upgrade_linux.0.path();
    fs::rename(
        upgrade_root.join("release"),
        upgrade_root.join("release-real"),
    )
    .unwrap();
    upgrade_linux.tool(
        "release",
        r#""$HOME/release-real" "$@"
rc=$?
if [ "$rc" -eq 0 ] && [ "${4:-}" = start ]; then
  printf 'Systemd user services are not available here, so this peer will not start by itself after a reboot.\n' >&2
fi
exit "$rc""#,
    );
    let installed = inspect(upgrade_linux.command(), "vps")
        .await
        .unwrap()
        .installed;
    let upgrade_notice = apply_with_notice(download(&upgrade_linux), &installed)
        .await
        .unwrap()
        .expect("expected remote upgrade startup notice");
    assert!(
        upgrade_notice.contains("On vps:")
            && upgrade_notice.contains("will not start by itself after a reboot."),
        "{upgrade_notice}"
    );
}
