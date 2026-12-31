use super::*;
use owc_control::{ControlListener, PROTOCOL_VERSION, Request, Response, read_frame, write_frame};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    state: Connections,
    listener: ControlListener,
}

fn status(peer: &str) -> Response {
    Response::status(StatusInfo {
        peer_id: peer.into(),
        protocol_version: PROTOCOL_VERSION,
        active_crawls: 0,
        pid: None,
        network_id: "abcd".repeat(16),
        fleet_id: "ef01".repeat(16),
        fleet_ids: Default::default(),
        removed: Vec::new(),
        board_peers: 0,
        contacts: None,
        chunks: Default::default(),
        fetch_memory: None,
        browser: None,
        software_version: None,
        name: None,
        contribution: Default::default(),
        sql: None,
        neighbours: Default::default(),
        solo: None,
        moving: None,
        damaged_files: vec![],
        connections: Default::default(),
        uptime: None,
        lock: None,
        can_rename: false,
        disk_full: false,
    })
}

impl Fixture {
    async fn confirmed() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let data = dir.path().join("data");
        let path = dir.path().join("book");
        let state = Connections::load(path.clone(), data.clone()).unwrap();
        state
            .select(state.snapshot().generation, Some(Target::local()))
            .unwrap();
        fs::create_dir_all(peer_dir(&data)).unwrap();
        let listener = ControlListener::bind(&peer_dir(&data)).unwrap();
        let mut fixture = Self {
            _dir: dir,
            state,
            listener,
        };
        let session = fixture.state.active().unwrap();
        let (seen, _) = tokio::join!(session.status(), fixture.reply(status("peer")));
        let seen = seen.unwrap();
        assert!(seen.peer.is_none());
        let (confirmed, _) = tokio::join!(
            fixture
                .state
                .confirm(seen.generation, seen.confirm.unwrap()),
            fixture.reply(status("peer"))
        );
        confirmed.unwrap();
        fixture.state = Connections::load(path, data).unwrap();
        fixture
    }
    async fn expect_no_command(&self, response: Response) {
        let mut stream = self.reply(response).await;
        assert!(
            timeout(
                Duration::from_secs(2),
                read_frame::<_, Request>(&mut stream)
            )
            .await
            .unwrap()
            .unwrap()
            .is_none()
        );
    }
    async fn reply(&self, response: Response) -> owc_control::ControlStream {
        let mut stream = timeout(Duration::from_secs(2), self.listener.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            read_frame::<_, Request>(&mut stream).await.unwrap(),
            Some(Request::check_target())
        );
        write_frame(&mut stream, &response).await.unwrap();
        stream
    }
}

#[tokio::test]
async fn a_crawl_request_explains_that_the_connected_peer_stopped() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    drop(fixture.listener);
    let args = owc_control::CrawlArgs {
        pattern: "example.org/*".into(),
        from: None,
        limit: Some(1),
    };
    let refusal = session
        .call(true, Some(&"abcd".repeat(16)), |client| {
            client.request_crawl(args)
        })
        .await
        .unwrap_err();
    assert_eq!(refusal, STOPPED);
}

#[tokio::test]
async fn a_reinstalled_peer_does_not_receive_a_change() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    {
        let (result, ()) = tokio::join!(
            session.call(true, None, Client::stop),
            fixture.expect_no_command(status("new"))
        );
        assert_eq!(result.unwrap_err(), MISMATCH);
    }
    let (result, _) = tokio::join!(session.status(), fixture.reply(status("new")));
    let candidate = result.unwrap().confirm.unwrap();
    let (result, _) = tokio::join!(
        fixture.state.confirm(session.generation(), candidate),
        fixture.reply(status("third"))
    );
    assert_eq!(result.unwrap_err(), MISMATCH);
}

#[tokio::test]
async fn protocol_mismatch_says_which_side_to_update_before_sending_sql() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    for (version, side) in [
        (PROTOCOL_VERSION - 1, "update owc"),
        (PROTOCOL_VERSION + 1, "update this client"),
    ] {
        let mut response =
            Response::error(owc_control::ErrorCode::IncompatibleVersion, "incompatible");
        response.version = version;
        let (result, ()) = tokio::join!(
            crate::answer(session.clone(), "select 1".into(), None),
            fixture.expect_no_command(response)
        );
        assert!(result.err().unwrap().contains(side));
    }
}

#[tokio::test]
async fn an_empty_answer_does_not_hide_unindexed_captures() {
    use owc_control::{CaptureCoverage, QueryStatus};
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    for (coverage, uncertain) in [
        (QueryStatus::Local, false),
        (
            QueryStatus::Holders {
                handing_over: 1,
                unconfirmed_segments: false,
                different_indexers: false,
                moving: false,
                unchecked_versions: false,
                damaged: None,
                expected: 1,
                answered: 1,
                missing: Vec::new(),
                captures: CaptureCoverage {
                    ready: 1,
                    archived: 1,
                },
                holders: Default::default(),
            },
            true,
        ),
        (
            QueryStatus::Holders {
                handing_over: 0,
                unconfirmed_segments: false,
                different_indexers: false,
                moving: false,
                unchecked_versions: false,
                damaged: None,
                expected: 1,
                answered: 1,
                missing: Vec::new(),
                captures: CaptureCoverage {
                    ready: 0,
                    archived: 1,
                },
                holders: Default::default(),
            },
            true,
        ),
    ] {
        let (result, ()) = tokio::join!(
            crate::answer(session.clone(), "select 1 limit 0".into(), None),
            async {
                let mut stream = fixture.reply(status("peer")).await;
                read_frame::<_, Request>(&mut stream)
                    .await
                    .unwrap()
                    .unwrap();
                write_frame(&mut stream, &Response::answer_done(coverage.clone()))
                    .await
                    .unwrap();
            }
        );
        let answer = result.unwrap();
        assert_eq!(answer.indexing_uncertain, uncertain);
        assert_eq!(answer.coverage, coverage.to_string());
    }
}

#[tokio::test]
async fn switching_closes_the_query_and_rejects_late_answers_and_errors() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let task = tokio::spawn(crate::answer(session.clone(), "select 1".into(), None));
    let mut stream = fixture.reply(status("peer")).await;
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::sql("select 1".into()))
    );
    fixture
        .state
        .select(
            fixture.state.snapshot().generation,
            Some(Target {
                ssh: Some("other".into()),
                data: None,
            }),
        )
        .unwrap();
    let _ = write_frame(
        &mut stream,
        &Response::answer_done(owc_control::QueryStatus::Local),
    )
    .await;
    assert_eq!(
        timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .err()
            .unwrap(),
        CHANGED
    );
    assert!(fixture.state.session(session.generation()).is_err());
    assert_eq!(
        session
            .until_closed(async { Err::<(), _>("old error".into()) }, CHANGED)
            .await
            .unwrap_err(),
        CHANGED
    );
}

#[tokio::test]
async fn disconnect_after_sending_a_change_reports_unknown_and_leaves_the_peer_alone() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let task = tokio::spawn(async move { session.call(true, None, Client::stop).await });
    let mut stream = fixture.reply(status("peer")).await;
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::stop())
    );
    fixture
        .state
        .select(fixture.state.snapshot().generation, None)
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err(),
        UNKNOWN
    );
    assert!(
        read_frame::<_, Request>(&mut stream)
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.listener.path().exists());
    assert!(fixture.state.active().is_err());
    assert!(
        timeout(Duration::from_millis(100), fixture.listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn logs_are_read_over_the_checked_control_connection() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let task = tokio::spawn(async move { crate::recent_logs(&session, None).await });
    let mut stream = fixture.listener.accept().await.unwrap();
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::check_target())
    );
    write_frame(&mut stream, &status("peer")).await.unwrap();
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::logs(250, None))
    );
    let line = r#"{"timestamp":"2026-12-14T10:00:00.000000Z","level":"INFO","message":"fetch","status":200}"#;
    let logs = owc_control::RecentLogs {
        peer_id: "peer".into(),
        entries: vec![owc_control::LogEntry {
            id: "7:0".into(),
            line: line.into(),
        }],
    };
    write_frame(&mut stream, &Response::logs(logs))
        .await
        .unwrap();
    let entries = task.await.unwrap().unwrap();
    assert_eq!(entries[0].id, "7:0");
    assert_eq!(entries[0].fields["status"], 200);
}

#[tokio::test]
async fn forgetting_the_active_connection_preserves_the_peer_and_stays_disconnected() {
    let fixture = Fixture::confirmed().await;
    let state = &fixture.state;
    let session = state.active().unwrap();
    let file = session.local_folder().unwrap().join("peer.key");
    fs::write(&file, b"untouched").unwrap();
    let choices = state.snapshot();
    state.forget(choices.generation, &choices.saved[0]).unwrap();
    assert!(state.active().is_err());
    assert_eq!(session.status().await.err().unwrap(), CHANGED);
    let reopened = Connections::load(state.path.clone(), state.local_data.clone()).unwrap();
    assert!(reopened.snapshot().saved.is_empty());
    assert!(reopened.active().is_err());
    assert!(fixture.listener.path().exists());
    assert_eq!(fs::read(file).unwrap(), b"untouched");
}

#[tokio::test]
async fn a_late_edit_cannot_replace_a_new_selection() {
    let fixture = Fixture::confirmed().await;
    let state = &fixture.state;
    let choices = state.snapshot();
    let old = &choices.saved[0];
    let mut next = old.clone();
    next.target.ssh = Some("other".into());
    let edit = |generation| {
        state.replace(
            Some(next.target.clone()),
            Some(next.clone()),
            Some(old),
            Some(generation),
            true,
        )
    };
    state.select(choices.generation, None).unwrap();
    assert_eq!(edit(choices.generation).unwrap_err(), CHANGED);
    assert!(state.active().is_err());
    edit(state.snapshot().generation).unwrap();
    let reopened = Connections::load(state.path.clone(), state.local_data.clone()).unwrap();
    assert!(reopened.active().is_err());
    assert_eq!(reopened.snapshot().saved, vec![next]);
}

#[tokio::test]
async fn restart_requires_a_stop_reply_from_the_saved_peer() {
    let fixture = Fixture::confirmed().await;
    let state = &fixture.state;
    let generation = state.snapshot().generation;
    let (result, ()) = tokio::join!(
        state.perform(generation, PeerAction::Restart),
        fixture.expect_no_command(status("other"))
    );
    assert_eq!(result.err().unwrap(), MISMATCH);
    let (result, ()) = tokio::join!(state.perform(generation, PeerAction::Restart), async {
        let mut stream = fixture.reply(status("peer")).await;
        assert_eq!(
            read_frame::<_, Request>(&mut stream).await.unwrap(),
            Some(Request::stop())
        );
        assert!(
            state
                .perform(generation, PeerAction::Start)
                .await
                .err()
                .unwrap()
                .contains("in progress")
        );
        drop(stream);
    });
    assert!(result.err().unwrap().contains("unknown"));
    assert_eq!(state.snapshot().generation, generation);
}

#[tokio::test]
async fn lifecycle_checks_the_folder_and_only_restarts_the_chosen_peer() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path();
    let owc = crate::bundled_owc().unwrap();
    let state = Connections::load(data.join("book"), data.into()).unwrap();
    let target = Target::local();
    assert!(
        std::process::Command::new(&owc)
            .arg("--data")
            .arg(data)
            .args([
                "network",
                "create",
                "--yes",
                "--name",
                "My collection",
                "--no-start"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let entry = crate::reads::local_peer(data).await.unwrap().unwrap();
    assert_eq!(entry.name.as_deref(), Some("My collection"));
    let saved = Connection {
        target: target.clone(),
        peer_id: entry.peer_id,
        pending: None,
        name: None,
    };
    {
        let bad = Connection {
            peer_id: "new".into(),
            ..saved.clone()
        };
        state
            .replace(Some(target.clone()), Some(bad), None, None, true)
            .unwrap();
        assert_eq!(
            state.active().unwrap().stopped().await.unwrap_err(),
            MISMATCH
        );
    }
    state
        .replace(Some(target), Some(saved.clone()), None, None, true)
        .unwrap();
    let started = state
        .perform(state.snapshot().generation, PeerAction::Start)
        .await
        .unwrap();
    let before = state
        .active()
        .unwrap()
        .inspect(true)
        .await
        .unwrap()
        .unwrap()
        .1;
    let restarted = state
        .perform(started.generation, PeerAction::Restart)
        .await
        .unwrap();
    let after = state
        .active()
        .unwrap()
        .inspect(true)
        .await
        .unwrap()
        .unwrap()
        .1;
    let stopped = state
        .perform(restarted.generation, PeerAction::Stop)
        .await
        .unwrap();
    assert_ne!(before.pid, after.pid);
    assert_eq!(after.peer_id, saved.peer_id);

    assert_eq!(stopped.selected, Some(Target::local()));
    assert!(
        state
            .active()
            .unwrap()
            .status()
            .await
            .unwrap()
            .peer
            .is_none()
    );
    let reopened = Connections::load(data.join("book"), data.into()).unwrap();
    assert_eq!(reopened.snapshot().selected, Some(Target::local()));
    assert!(
        crate::reads::local_peer(data).await.unwrap().unwrap().state
            == crate::reads::PeerState::Stopped
    );
}

async fn answer_as_older(listener: ControlListener, peer: crate::reads::Peer) {
    loop {
        let mut stream = listener.accept().await.unwrap();
        while let Some(request) = read_frame::<_, Request>(&mut stream).await.unwrap() {
            let stop = request
                == Request {
                    version: 21,
                    ..Request::stop()
                };
            let mut response = if request.version != 21 {
                Response::error(owc_control::ErrorCode::IncompatibleVersion, "older")
            } else if stop {
                Response::stopped()
            } else {
                let mut response = status(&peer.peer_id);
                let info = response.status.as_mut().unwrap();
                info.network_id = peer.network_id.clone();
                info.fleet_id = peer.fleet_id.clone().unwrap();
                response
            };
            response.version = 21;
            write_frame(&mut stream, &response).await.unwrap();
            if stop {
                return;
            }
            if request.version != 21 {
                break;
            }
        }
    }
}

#[tokio::test]
async fn first_launch_updates_an_older_peer_and_deleting_it_leaves_nothing_saved() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path();
    let owc = crate::bundled_owc().unwrap();
    let state = Connections::load(data.join("book"), data.into()).unwrap();
    crate::run_owc(&owc, data, &["network", "create", "--yes", "--no-start"])
        .await
        .unwrap();
    let peer = crate::reads::local_peer(data).await.unwrap().unwrap();
    let listener = ControlListener::bind(&peer_dir(data)).unwrap();
    let older = tokio::spawn(answer_as_older(listener, peer.clone()));

    let found = state
        .quick_start(state.snapshot().generation)
        .await
        .unwrap();
    assert_eq!(found.selected, Some(Target::local()));
    assert_eq!(found.saved[0].peer_id, peer.peer_id);
    let mismatch = state.active().unwrap().status().await.err().unwrap();
    assert!(mismatch.contains("update owc"), "{mismatch}");
    let another = Connection {
        peer_id: "another".into(),
        ..found.saved[0].clone()
    };
    for (saved, refused) in [(another, true), (found.saved[0].clone(), false)] {
        state
            .replace(Some(Target::local()), Some(saved), None, None, true)
            .unwrap();
        if refused {
            let error = state
                .perform(state.snapshot().generation, PeerAction::Update)
                .await
                .err();
            assert_eq!(error.as_deref(), Some(MISMATCH));
            assert!(!older.is_finished());
        }
    }
    let updated = state
        .perform(state.snapshot().generation, PeerAction::Update)
        .await
        .unwrap();
    timeout(Duration::from_secs(2), older)
        .await
        .unwrap()
        .unwrap();
    let running = state
        .active()
        .unwrap()
        .inspect(true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(running.1.peer_id, peer.peer_id);
    assert_eq!(running.1.network_id, peer.network_id);

    let remote = Connection {
        target: Target {
            ssh: Some("vps".into()),
            data: None,
        },
        peer_id: "remote".into(),
        pending: None,
        name: None,
    };
    assert_eq!(updated.selected, Some(Target::local()));
    state
        .replace(
            Some(remote.target.clone()),
            Some(remote.clone()),
            None,
            None,
            true,
        )
        .unwrap();
    assert!(
        state
            .review_delete(state.snapshot().generation)
            .await
            .is_err()
    );
    state
        .select(state.snapshot().generation, Some(Target::local()))
        .unwrap();
    let generation = state.snapshot().generation;
    let review = state.review_delete(generation).await.unwrap();
    assert_eq!(review["peerId"], peer.peer_id);
    let fingerprint = review["fingerprint"].as_str().unwrap();
    assert!(
        state
            .delete_peer(generation - 1, fingerprint, false, None)
            .await
            .is_err()
    );
    assert!(
        state
            .delete_peer(generation, "another", true, None)
            .await
            .is_err()
    );
    assert!(peer_dir(data).exists());
    let left = state
        .delete_peer(generation, fingerprint, false, None)
        .await
        .unwrap();
    assert!(!peer_dir(data).exists());
    assert!(left.saved.is_empty());
    assert_eq!(left.selected, None);
}

#[tokio::test]
async fn saved_menu_selection_rechecks_identity_and_cannot_undo_a_later_disconnect() {
    let fixture = Fixture::confirmed().await;
    let state = &fixture.state;
    let choices = state.snapshot();
    let target = choices.saved[0].target.clone();
    state.select(choices.generation, None).unwrap();
    assert_eq!(
        state
            .select(choices.generation, Some(target.clone()))
            .unwrap_err(),
        CHANGED
    );
    let reopened = Connections::load(state.path.clone(), state.local_data.clone()).unwrap();
    assert!(reopened.active().is_err());
    assert_eq!(reopened.snapshot().saved, choices.saved);
    state
        .select(state.snapshot().generation, Some(target))
        .unwrap();
    let session = state.active().unwrap();
    let (reply, _) = tokio::join!(session.status(), fixture.reply(status("replacement")));
    let reply = reply.unwrap();
    assert!(reply.peer.is_none());
    assert_eq!(reply.confirm.unwrap().peer_id, "replacement");
    assert_eq!(state.snapshot().saved, choices.saved);
}

#[tokio::test]
async fn a_different_network_does_not_receive_the_selected_query() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let (result, ()) = tokio::join!(
        crate::answer(
            session,
            "SELECT * FROM captures".into(),
            Some("other".into())
        ),
        fixture.expect_no_command(status("peer"))
    );
    assert_eq!(result.err().unwrap(), CHANGED);
}

#[tokio::test]
async fn only_unreachable_members_allow_recovery_and_a_lost_edit_never_changes_the_session() {
    use owc_control::fleet::{Operation, Profile, Reply};
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let member = fleet::Member {
        network_id: "abcd".repeat(16),
        fleet_id: "ef01".repeat(16),
        peer_id: "helsinki".into(),
    };
    let mut valid = status("peer");
    valid
        .status
        .as_mut()
        .unwrap()
        .fleet_ids
        .insert(member.peer_id.clone(), member.fleet_id.clone());
    let mut removed = valid.clone();
    removed
        .status
        .as_mut()
        .unwrap()
        .removed
        .push(member.peer_id.clone());
    for response in [status("peer"), removed] {
        let (result, ()) = tokio::join!(
            session.check_recovery(&member),
            fixture.expect_no_command(response)
        );
        assert!(result.unwrap_err().contains("current member"));
    }
    for reply in [
        Reply::Rejected,
        Reply::UnsupportedProtocol,
        Reply::Failed("busy".into()),
        Reply::Unreachable,
    ] {
        let (result, ()) = tokio::join!(session.check_recovery(&member), async {
            let mut socket = fixture.reply(valid.clone()).await;
            assert_eq!(
                read_frame::<_, Request>(&mut socket).await.unwrap(),
                Some(Request::fleet(member.peer_id.clone(), Operation::Inspect))
            );
            write_frame(&mut socket, &Response::fleet(reply.clone()))
                .await
                .unwrap();
        });
        assert_eq!(result.is_ok(), reply == Reply::Unreachable);
    }
    let change = Operation::Rename(Profile::default());
    for operation in [Operation::Inspect, change.clone()] {
        let (result, ()) = tokio::join!(session.fleet(&member, operation.clone()), async {
            let mut socket = fixture.reply(valid.clone()).await;
            assert_eq!(
                read_frame::<_, Request>(&mut socket).await.unwrap(),
                Some(Request::fleet(member.peer_id.clone(), operation.clone()))
            );
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(9)).await;
            use tokio::io::AsyncReadExt;
            assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            tokio::time::resume();
        });
        if operation == Operation::Inspect {
            assert!(result.unwrap_err().contains("didn’t reply in time"));
        } else {
            assert_eq!(result.unwrap_err(), UNKNOWN);
        }
    }
    let (result, ()) = tokio::join!(session.fleet(&member, change.clone()), async {
        let mut socket = fixture.reply(valid.clone()).await;
        assert_eq!(
            read_frame::<_, Request>(&mut socket).await.unwrap(),
            Some(Request::fleet(member.peer_id.clone(), change))
        );
    });
    assert_eq!(result.unwrap_err(), UNKNOWN);
    assert_eq!(fixture.state.snapshot().generation, session.generation());
    assert_eq!(fixture.state.snapshot().selected, Some(Target::local()));
    assert!(
        timeout(Duration::from_millis(100), fixture.listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn browser_sandbox_setting_and_status_use_the_verified_control_connection() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let blocked = owc_control::BrowserCheck {
        version: "145.0.0.0".into(),
        page: None,
        browser: None,
        problem: None,
        checked_at: Some(1_700_000_000),
        sandbox_blocked: true,
        allow_no_sandbox: false,
        clock_problem: None,
        clock_difference: None,
        lock: Some(owc_control::PeerLock::sandbox_blocked()),
    };
    let mut with_browser = status("peer");
    with_browser.status.as_mut().unwrap().browser = Some(blocked.clone());
    with_browser.status.as_mut().unwrap().lock = blocked.lock.clone();
    let (seen, _) = tokio::join!(session.status(), fixture.reply(with_browser));
    let peer = seen.unwrap().peer.unwrap();
    assert_eq!(peer.browser, Some(blocked.clone()));
    assert_eq!(peer.lock, Some(owc_control::PeerLock::sandbox_blocked()));

    let updated = owc_control::BrowserCheck {
        allow_no_sandbox: true,
        ..blocked
    };
    let (result, ()) = tokio::join!(crate::update_browser_sandbox(&session, true), async {
        let mut stream = fixture.reply(status("peer")).await;
        assert_eq!(
            read_frame::<_, Request>(&mut stream).await.unwrap(),
            Some(Request::browser_sandbox(true))
        );
        write_frame(&mut stream, &Response::browser_sandbox(updated.clone()))
            .await
            .unwrap();
    });
    assert_eq!(result.unwrap(), updated);

    let (reinstalled, ()) = tokio::join!(crate::run_reinstall_browser(&session), async {
        let mut stream = fixture.reply(status("peer")).await;
        assert_eq!(
            read_frame::<_, Request>(&mut stream).await.unwrap(),
            Some(Request::browser_reinstall())
        );
        write_frame(&mut stream, &Response::browser_reinstall(updated.clone()))
            .await
            .unwrap();
    });
    assert_eq!(reinstalled.unwrap(), updated);

    let (rejected, ()) = tokio::join!(
        crate::update_browser_sandbox(&session, false),
        fixture.expect_no_command(status("other"))
    );
    assert_eq!(rejected.unwrap_err(), MISMATCH);
}
