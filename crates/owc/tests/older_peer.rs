#[allow(dead_code)]
mod check_page;

use std::fs;
use std::path::Path;
use std::time::Duration;

use minicbor::Encode;
use owc_control::{
    ControlListener, ErrorCode, PROTOCOL_VERSION, RESPONSE_STATUS, Request, Response, peer_dir,
    read_frame, write_frame,
};
use owc_store::{CaptureRecord, Segment, Store};
use serde_json::Value;
use tokio::process::Command;

const OLDER: u32 = 21;

#[derive(Encode)]
#[cbor(map)]
struct OlderStatus<'a> {
    #[n(0)]
    peer: &'a str,
    #[n(1)]
    version: u32,
    #[n(4)]
    network: &'a str,
    #[n(11)]
    fleet: &'a str,
}

#[derive(Encode)]
#[cbor(map)]
struct OlderReply<'a> {
    #[n(0)]
    version: u32,
    #[n(1)]
    kind: u32,
    #[n(2)]
    status: OlderStatus<'a>,
}

struct Computer(tempfile::TempDir);

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::process::Command::new(env!("CARGO_BIN_EXE_owc"))
            .arg("--data")
            .arg(self.0.path())
            .args(["peer", "stop"])
            .output();
    }
}

impl Computer {
    async fn with_a_capture() -> Self {
        #[cfg(unix)]
        let dir = tempfile::Builder::new()
            .prefix("owc")
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(not(unix))]
        let dir = tempfile::Builder::new().prefix("owc").tempdir().unwrap();
        let computer = Self(dir);
        computer
            .run(&["network", "create", "--yes", "--no-start"])
            .await;
        let folder = peer_dir(computer.0.path());
        let mut store = Store::open(&folder).unwrap();
        let segment = Segment::from_key("example.com");
        let mut record = CaptureRecord::new("https://example.com/", 1, "saved");
        record.http_status = Some(200);
        store
            .record_response(&segment, record, Some(b"page"), Some(b"page"))
            .unwrap();
        store.seal().unwrap().unwrap();
        store.finish_index(&segment).unwrap();
        computer
    }

    async fn command(&self, args: &[&str]) -> (bool, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_owc"))
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .arg("--data")
            .arg(self.0.path())
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    async fn run(&self, args: &[&str]) -> String {
        let (success, stdout, stderr) = self.command(args).await;
        assert!(success, "{stderr}");
        stdout
    }

    async fn refused(&self, args: &[&str]) -> String {
        let (success, stdout, stderr) = self.command(args).await;
        assert!(!success, "{stdout}");
        stderr
    }

    async fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.run(args).await).unwrap()
    }
}

fn warcs(dir: &Path) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(warcs(&path));
        } else if path.to_string_lossy().ends_with(".warc.gz") {
            found.push(fs::read(path).unwrap());
        }
    }
    found
}

async fn answer_as(listener: &ControlListener, version: u32) {
    let mut stream = listener.accept().await.unwrap();
    let request: Request = read_frame(&mut stream).await.unwrap().unwrap();
    assert_eq!(request.version, PROTOCOL_VERSION);
    let mut error = Response::error(ErrorCode::IncompatibleVersion, "different version");
    error.version = version;
    write_frame(&mut stream, &error).await.unwrap();
}

#[tokio::test]
async fn an_older_peer_is_stopped_only_after_it_confirms_its_peer_network_and_fleet() {
    let computer = Computer::with_a_capture().await;
    let saved = computer.json(&["status", "--json"]).await["peer"].clone();
    let folder = peer_dir(computer.0.path());
    let archive = warcs(&folder);
    assert_eq!(archive.len(), 1);
    let listener = ControlListener::bind(&folder).unwrap();
    let ids = saved.clone();
    let server = tokio::spawn(async move {
        answer_as(&listener, OLDER).await;
        answer_as(&listener, OLDER).await;
        answer_as(&listener, PROTOCOL_VERSION + 1).await;
        answer_as(&listener, OLDER - 1).await;
        for wrong in ["peerId", "networkId", "fleetId", ""] {
            answer_as(&listener, OLDER).await;
            let mut stream = listener.accept().await.unwrap();
            let mut check = Request::check_target();
            check.version = OLDER;
            assert_eq!(read_frame(&mut stream).await.unwrap(), Some(check));
            let id = |name: &str| {
                if name == wrong {
                    "wrong"
                } else {
                    ids[name].as_str().unwrap()
                }
            };
            let reply = OlderReply {
                version: OLDER,
                kind: RESPONSE_STATUS,
                status: OlderStatus {
                    version: OLDER,
                    peer: id("peerId"),
                    network: id("networkId"),
                    fleet: id("fleetId"),
                },
            };
            write_frame(&mut stream, &reply).await.unwrap();
            let next: Option<Request> = read_frame(&mut stream).await.unwrap();
            if !wrong.is_empty() {
                assert_eq!(next, None, "told a peer with the wrong {wrong} to stop");
                continue;
            }
            let mut stop = Request::stop();
            stop.version = OLDER;
            assert_eq!(next, Some(stop));
            let mut stopped = Response::stopped();
            stopped.version = OLDER;
            write_frame(&mut stream, &stopped).await.unwrap();
        }
    });
    let status = computer.json(&["status", "--json"]).await;
    assert_eq!(status["peer"]["state"], "incompatible");
    let start = computer.refused(&["peer", "start"]).await;
    assert!(start.contains("an older peer is running"), "{start}");
    let newer = computer.refused(&["peer", "stop"]).await;
    assert!(newer.contains("update this client"), "{newer}");
    let ancient = computer.refused(&["peer", "stop"]).await;
    assert!(ancient.contains("too old"), "{ancient}");
    let replace = ["network", "create", "--yes", "--replace", "--no-start"];
    let review = computer.json(&["peer", "delete", "--review"]).await;
    let fingerprint = review["fingerprint"].as_str().unwrap();
    for args in [
        &replace[..],
        &["peer", "delete", "--reviewed", fingerprint],
        &["peer", "stop"],
    ] {
        let refused = computer.refused(args).await;
        assert!(refused.contains("could not verify"), "{refused}");
    }
    assert_eq!(warcs(&folder), archive);
    assert_eq!(computer.run(&["peer", "stop"]).await, "peer stopped\n");
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    let stopped = computer.json(&["status", "--json"]).await["peer"].clone();
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["peerId"], saved["peerId"]);
    assert_eq!(warcs(&folder), archive);

    computer.run(&[&replace[..], &["--discard"]].concat()).await;
    let replaced = computer.json(&["status", "--json"]).await["peer"].clone();
    assert_ne!(replaced["peerId"], saved["peerId"]);
    assert!(warcs(&folder).is_empty());
    assert_eq!(fs::read_dir(computer.0.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn deleting_a_running_peer_needs_the_review_of_that_peer() {
    let computer = Computer::with_a_capture().await;
    computer.run(&["peer", "start"]).await;
    let refused = computer.refused(&["peer", "delete"]).await;
    assert!(refused.contains("confirm in a terminal"), "{refused}");
    let changed = computer
        .refused(&["peer", "delete", "--reviewed", "another peer"])
        .await;
    assert!(changed.contains("changed since the review"), "{changed}");
    let status = computer.json(&["status", "--json"]).await;
    assert_eq!(status["peer"]["state"], "running");

    let review = computer.json(&["peer", "delete", "--review"]).await;
    assert_eq!(review["peerId"], status["peer"]["peerId"]);
    assert_eq!(review["archiveFiles"], 1);
    computer
        .run(&[
            "peer",
            "delete",
            "--discard",
            "--reviewed",
            review["fingerprint"].as_str().unwrap(),
        ])
        .await;
    assert_eq!(fs::read_dir(computer.0.path()).unwrap().count(), 0);
    let empty = computer.json(&["peer", "delete", "--review"]).await;
    assert!(empty.is_null());
}

#[tokio::test]
async fn replacing_a_stopped_peer_never_silently_deletes_the_only_copy() {
    let computer = Computer::with_a_capture().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    let refused = computer
        .refused(&["network", "create", "--yes", "--replace", "--no-start"])
        .await;
    assert!(
        refused.contains("only") && refused.contains("--discard"),
        "{refused}"
    );
    assert!(refused.contains(&folder.display().to_string()), "{refused}");
    assert_eq!(before, warcs(&folder));
    assert_eq!(
        computer.json(&["status", "--json"]).await["peer"]["state"],
        "running"
    );
    let refused = computer.refused(&["peer", "delete", "--yes"]).await;
    assert!(
        refused.contains("1 site") && refused.contains("--discard"),
        "{refused}"
    );
    assert_eq!(before, warcs(&folder));
    computer
        .run(&["peer", "delete", "--discard", "--yes"])
        .await;
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_peer_that_cannot_start_keeps_its_files_until_discard_is_explicit() {
    let computer = Computer::with_a_capture().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    let run = owc_control::prepare_run_dir(&folder).unwrap();
    fs::create_dir(run.join("peer.log")).unwrap();
    let refused = computer.refused(&["peer", "delete", "--yes"]).await;
    assert!(
        refused.contains("could not start") && refused.contains("--discard"),
        "{refused}"
    );
    assert!(refused.contains(&folder.display().to_string()), "{refused}");
    assert!(refused.contains("crawl list and saved views"), "{refused}");
    assert_eq!(before, warcs(&folder));
    let (deleted, _, message) = computer
        .command(&["peer", "delete", "--yes", "--discard"])
        .await;
    assert!(
        deleted && message.contains("until its report expires"),
        "{message}"
    );
    assert!(!folder.exists());
}

async fn marked_peer() -> (Computer, Value) {
    let computer = Computer::with_a_capture().await;
    let review = computer.json(&["peer", "delete", "--review"]).await;
    let folder = peer_dir(computer.0.path());
    let id = review["peerId"].as_str().unwrap();
    fs::write(folder.join("deleting"), id).unwrap();
    (computer, review)
}

#[tokio::test]
async fn reviewing_a_marked_peer_needs_fresh_confirmation_to_delete_it() {
    let (computer, previous) = marked_peer().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    let review = computer.json(&["peer", "delete", "--review"]).await;
    assert!(
        review["interrupted"]
            .as_str()
            .unwrap()
            .contains("1 standard WARC file")
    );
    assert_ne!(review["fingerprint"], previous["fingerprint"]);
    let delete = async |review: &Value| {
        computer
            .command(&[
                "peer",
                "delete",
                "--reviewed",
                review["fingerprint"].as_str().unwrap(),
            ])
            .await
    };
    assert!(!delete(&previous).await.0);
    assert_eq!(before, warcs(&folder));
    assert!(folder.join("deleting").is_file());
    let other = computer.0.path().join("networks");
    fs::create_dir(&other).unwrap();
    assert!(delete(&review).await.0);
    assert!(!folder.exists());
    assert!(other.exists());
}

#[tokio::test]
async fn a_restored_peer_starts_only_after_the_person_removes_the_marker() {
    let (computer, _) = marked_peer().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    let message = computer.refused(&["peer", "start"]).await;
    assert!(
        message.contains("restored")
            && message.contains(&folder.join("deleting").display().to_string()),
        "{message}"
    );
    assert_eq!(before, warcs(&folder));
    fs::remove_file(folder.join("deleting")).unwrap();
    computer.run(&["peer", "start"]).await;
    assert_eq!(before, warcs(&folder));
}

#[tokio::test]
async fn a_marked_peer_waits_for_confirmation_without_starting_or_losing_its_files() {
    for action in ["start", "run"] {
        let (computer, _) = marked_peer().await;
        let folder = peer_dir(computer.0.path());
        let before = warcs(&folder);
        let error =
            tokio::time::timeout(Duration::from_secs(10), computer.refused(&["peer", action]))
                .await
                .unwrap();
        assert!(
            error.contains(
                "This peer was being deleted when OWC stopped. To finish, run `owc peer delete`."
            ),
            "{error}"
        );
        computer
            .refused(&["network", "create", "--yes", "--replace"])
            .await;
        let message = computer.refused(&["peer", "delete"]).await;
        assert!(
            message.contains("1 standard WARC file") && message.contains("confirm"),
            "{message}"
        );
        assert_eq!(before, warcs(&folder));
        assert!(folder.join("deleting").is_file());
        let run = owc_control::prepare_run_dir(&folder).unwrap();
        fs::create_dir(run.join("peer.log")).unwrap();
        computer.run(&["peer", "delete", "--yes"]).await;
        assert!(!folder.exists());
    }
}

#[tokio::test]
async fn finishing_over_ssh_checks_the_peer_id_and_the_marker_while_locked() {
    let (computer, review) = marked_peer().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    let id = review["peerId"].as_str().unwrap();
    computer
        .refused(&["peer", "delete", "--finish", &"f".repeat(64)])
        .await;
    fs::write(folder.join("deleting"), "f".repeat(64)).unwrap();
    computer.refused(&["peer", "delete", "--finish", id]).await;
    computer.refused(&["peer", "delete", "--yes"]).await;
    assert_eq!(before, warcs(&folder));
    fs::write(folder.join("deleting"), id).unwrap();
    computer.run(&["peer", "delete", "--finish", id]).await;
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_restarted_peer_never_accepts_a_delete_from_the_old_connection() {
    let computer = Computer::with_a_capture().await;
    let folder = peer_dir(computer.0.path());
    let before = warcs(&folder);
    computer.run(&["peer", "start"]).await;
    let review = computer.json(&["peer", "delete", "--review"]).await;
    let id = review["peerId"].as_str().unwrap();
    let mut client = owc_control::Client::connect(&folder).await.unwrap();
    client.leave(id.into()).await.unwrap();
    client
        .handover(owc_control::fleet::HandoverRequest::Progress)
        .await
        .unwrap();
    computer.run(&["peer", "stop"]).await;
    computer.run(&["peer", "start"]).await;
    assert!(
        client
            .handover(owc_control::fleet::HandoverRequest::Discard)
            .await
            .is_err()
    );
    let reason = computer.refused(&["peer", "delete", "--finish", id]).await;
    assert!(reason.contains("did not confirm"), "{reason}");
    assert_eq!(before, warcs(&folder));
}

#[tokio::test]
async fn signing_our_own_removal_requires_a_committed_deletion() {
    let computer = Computer::with_a_capture().await;
    let folder = peer_dir(computer.0.path());
    computer.run(&["peer", "start"]).await;
    let review = computer.json(&["peer", "delete", "--review"]).await;
    let id = review["peerId"].as_str().unwrap();
    let client = owc_control::Client::connect(&folder).await.unwrap();
    assert!(client.remove(id.into()).await.is_err());
}
