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
    })
}

impl Fixture {
    async fn confirmed() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let data = dir.path().join("data");
        let path = dir.path().join("book");
        let state = Connections::load(path.clone(), data.clone()).unwrap();
        state
            .select(
                state.snapshot().generation,
                Some(Target::local("lab".into())),
            )
            .unwrap();
        fs::create_dir_all(network_dir(&data, "lab")).unwrap();
        let listener = ControlListener::bind(&network_dir(&data, "lab")).unwrap();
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
    async fn reply(&self, response: Response) -> UnixStream {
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
async fn a_reinstalled_peer_does_not_receive_a_change() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    {
        let (result, ()) = tokio::join!(
            session.call(true, Client::stop),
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
            crate::answer(session.clone(), "select 1".into()),
            fixture.expect_no_command(response)
        );
        assert!(result.err().unwrap().contains(side));
    }
}

#[tokio::test]
async fn switching_closes_the_query_and_rejects_late_answers_and_errors() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let task = tokio::spawn(crate::answer(session.clone(), "select 1".into()));
    let mut stream = fixture.reply(status("peer")).await;
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::sql("select 1".into()))
    );
    fixture
        .state
        .select(
            fixture.state.snapshot().generation,
            Some(Target::local("other".into())),
        )
        .unwrap();
    let _ = write_frame(&mut stream, &Response::answer_done()).await;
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
    assert!(!network_dir(&fixture.state.local_data, "other").exists());
}

#[tokio::test]
async fn disconnect_after_sending_a_change_reports_unknown_and_leaves_the_peer_alone() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    let task = tokio::spawn(async move { session.call(true, Client::stop).await });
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
async fn diary_must_match_the_saved_peer_even_after_a_successful_status_check() {
    let fixture = Fixture::confirmed().await;
    let session = fixture.state.active().unwrap();
    for (peer, version, valid) in [("peer", 1, true), ("other", 1, false), ("peer", 2, false)] {
        let reply = serde_json::json!({"version":version,"peerId":peer,"entries":[]}).to_string();
        assert_eq!(
            crate::reads::entries(&session, reply.as_bytes()).is_ok(),
            valid
        );
    }
    let task = tokio::spawn(async move { crate::reads::verified_diary(&session).await });
    let mut stream = fixture.listener.accept().await.unwrap();
    assert_eq!(
        read_frame::<_, Request>(&mut stream).await.unwrap(),
        Some(Request::check_target())
    );
    fixture
        .state
        .select(fixture.state.snapshot().generation, None)
        .unwrap();
    let _ = write_frame(&mut stream, &status("peer")).await;
    assert_eq!(task.await.unwrap().err().unwrap(), CHANGED);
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
    assert_eq!(reopened.active().unwrap().target(), &next.target);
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
    let target = Target::local("lab".into());
    for name in ["lab", "other"] {
        assert!(
            std::process::Command::new(&owc)
                .arg("--data")
                .arg(data)
                .args(["network", "create", name, "--no-start"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let entry = crate::reads::local_networks(data)
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.name == "lab")
        .unwrap();
    let saved = Connection {
        target: target.clone(),
        peer_id: entry.peer_id,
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

    assert!(stopped.selected.is_none());
    assert!(
        Connections::load(data.join("book"), data.into())
            .unwrap()
            .active()
            .is_err()
    );
    assert!(
        crate::reads::local_networks(data)
            .await
            .unwrap()
            .iter()
            .all(|n| matches!(n.state, crate::reads::PeerState::Stopped))
    );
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
