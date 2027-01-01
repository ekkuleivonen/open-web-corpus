#[cfg(unix)]
use std::fs;
use std::io::Cursor;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener as StdUnixListener;

use minicbor::Encoder;
use owc_control::{
    COMMAND_CRAWL, CaptureEvent, Client, ClientError, ControlListener, ControlStream, CrawlArgs,
    ErrorCode, FrameError, MAX_FRAME_BYTES, MAX_REQUEST_FRAME_BYTES, PROTOCOL_VERSION, QueryAnswer,
    RESPONSE_ANSWER, RESPONSE_ERROR, RESPONSE_STATUS, Request, Response, StatusInfo, Value,
    read_frame, read_frame_with_limit, write_frame,
};
#[cfg(unix)]
use owc_control::{COMMAND_STATUS, ControlError, MAX_SOCKET_PATH_BYTES, socket_path};
#[cfg(unix)]
use tokio::net::UnixStream;

#[cfg(unix)]
fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap()
}

#[cfg(unix)]
async fn stream_pair() -> (ControlStream, ControlStream) {
    let (client, server) = UnixStream::pair().unwrap();
    (client.into(), server.into())
}

#[cfg(windows)]
async fn stream_pair() -> (ControlStream, ControlStream) {
    let dir = tempfile::tempdir().unwrap();
    let listener = ControlListener::bind(dir.path()).unwrap();
    let path = listener.path().to_path_buf();
    let (client, server) = tokio::join!(owc_control::connect_path(&path), listener.accept());
    (client.unwrap(), server.unwrap())
}

#[tokio::test]
async fn wire_fixtures_decode_as_specified() {
    let status_request_cbor: &[u8] = &[0xa2, 0x00, 0x18, 0x20, 0x01, 0x01];
    let mut framed = (status_request_cbor.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(status_request_cbor);
    let mut reader = Cursor::new(framed);
    let decoded: Request = read_frame(&mut reader).await.unwrap().unwrap();
    assert_eq!(decoded, Request::status());

    let mut buffer = Vec::new();
    let mut encoder = Encoder::new(&mut buffer);
    encoder.map(3).unwrap();
    encoder.u32(0).unwrap().u32(PROTOCOL_VERSION).unwrap();
    encoder.u32(1).unwrap().u32(COMMAND_CRAWL).unwrap();
    encoder.u32(2).unwrap().array(1).unwrap().map(3).unwrap();
    encoder
        .u32(0)
        .unwrap()
        .str("https://example.com/*")
        .unwrap();
    encoder
        .u32(1)
        .unwrap()
        .str("https://example.com/start")
        .unwrap();
    encoder.u32(2).unwrap().u64(25).unwrap();
    let mut framed = (buffer.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&buffer);
    let mut reader = Cursor::new(framed);
    let decoded: Request = read_frame(&mut reader).await.unwrap().unwrap();
    assert_eq!(
        decoded,
        Request::crawl(CrawlArgs {
            pattern: "https://example.com/*".to_owned(),
            from: Some("https://example.com/start".to_owned()),
            limit: Some(25),
        })
    );

    let mut buffer = Vec::new();
    let mut encoder = Encoder::new(&mut buffer);
    encoder.map(3).unwrap();
    encoder.u32(0).unwrap().u32(PROTOCOL_VERSION).unwrap();
    encoder.u32(1).unwrap().u32(RESPONSE_ANSWER).unwrap();
    encoder.u32(6).unwrap().map(2).unwrap();
    encoder.u32(0).unwrap().array(5).unwrap();
    for name in ["n", "x", "ok", "url", "gone"] {
        encoder.str(name).unwrap();
    }
    encoder.u32(1).unwrap().array(1).unwrap().array(5).unwrap();
    encoder.i64(-7).unwrap();
    encoder.f64(0.5).unwrap();
    encoder.bool(true).unwrap();
    encoder.str("https://example.com/").unwrap();
    encoder.null().unwrap();
    let decoded: Response = minicbor::decode(&buffer).unwrap();
    let answer = Response::answer(QueryAnswer {
        columns: ["n", "x", "ok", "url", "gone"].map(str::to_owned).to_vec(),
        rows: vec![vec![
            Value::Integer(-7),
            Value::Float(0.5),
            Value::Boolean(true),
            Value::Text("https://example.com/".to_owned()),
            Value::Null,
        ]],
    });
    assert_eq!(decoded, answer);
    assert_eq!(minicbor::to_vec(&answer).unwrap(), buffer);
}

#[tokio::test]
async fn unknown_additive_fields_and_error_codes_are_tolerated() {
    let mut buffer = Vec::new();
    let mut encoder = Encoder::new(&mut buffer);
    encoder.map(4).unwrap();
    encoder.u32(0).unwrap().u32(PROTOCOL_VERSION).unwrap();
    encoder.u32(1).unwrap().u32(RESPONSE_STATUS).unwrap();
    encoder.u32(2).unwrap().map(11).unwrap();
    encoder.u32(0).unwrap().str("abcd").unwrap();
    encoder.u32(1).unwrap().u32(PROTOCOL_VERSION).unwrap();
    encoder.u32(2).unwrap().u32(3).unwrap();
    encoder.u32(4).unwrap().str("network").unwrap();
    encoder
        .u32(6)
        .unwrap()
        .encode(owc_control::Contribution::default())
        .unwrap();
    encoder.u32(7).unwrap().map(0).unwrap();
    encoder.u32(11).unwrap().str("fleet").unwrap();
    encoder.u32(12).unwrap().map(0).unwrap();
    encoder.u32(13).unwrap().array(0).unwrap();
    encoder.u32(14).unwrap().u32(0).unwrap();
    encoder.u32(99).unwrap().str("future-field").unwrap();
    encoder.u32(88).unwrap().u64(12345).unwrap();
    let mut framed = (buffer.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&buffer);
    let mut reader = Cursor::new(framed);
    let decoded: Response = read_frame(&mut reader).await.unwrap().unwrap();
    assert_eq!(
        decoded,
        Response::status(StatusInfo {
            peer_id: "abcd".to_owned(),
            protocol_version: PROTOCOL_VERSION,
            active_crawls: 3,
            pid: None,
            network_id: "network".into(),
            fleet_id: "fleet".into(),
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
    );

    let mut buffer = Vec::new();
    let mut encoder = Encoder::new(&mut buffer);
    encoder.map(3).unwrap();
    encoder.u32(0).unwrap().u32(PROTOCOL_VERSION).unwrap();
    encoder.u32(1).unwrap().u32(RESPONSE_ERROR).unwrap();
    encoder.u32(5).unwrap().map(3).unwrap();
    encoder.u32(0).unwrap().u32(999).unwrap();
    encoder.u32(1).unwrap().str("future error").unwrap();
    encoder.u32(77).unwrap().bool(true).unwrap();
    let mut framed = (buffer.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&buffer);
    let mut reader = Cursor::new(framed);
    let decoded: Response = read_frame(&mut reader).await.unwrap().unwrap();
    let error = decoded.error.unwrap();
    assert_eq!(error.error_code(), ErrorCode::Unknown(999));
    assert_eq!(error.message, "future error");
}

#[tokio::test]
async fn malformed_empty_and_oversized_frames_are_refused() {
    let mut empty_header = Cursor::new(0u32.to_be_bytes().to_vec());
    assert!(matches!(
        read_frame::<_, Request>(&mut empty_header).await,
        Err(FrameError::Empty)
    ));

    let mut huge_header = Cursor::new(((MAX_FRAME_BYTES + 1) as u32).to_be_bytes().to_vec());
    assert!(matches!(
        read_frame::<_, Request>(&mut huge_header).await,
        Err(FrameError::TooLarge { length, max }) if length == MAX_FRAME_BYTES + 1 && max == MAX_FRAME_BYTES
    ));

    let mut huge_request = Cursor::new(
        ((MAX_REQUEST_FRAME_BYTES + 1) as u32)
            .to_be_bytes()
            .to_vec(),
    );
    assert!(matches!(
        read_frame_with_limit::<_, Request>(&mut huge_request, MAX_REQUEST_FRAME_BYTES).await,
        Err(FrameError::TooLarge { length, max })
            if length == MAX_REQUEST_FRAME_BYTES + 1 && max == MAX_REQUEST_FRAME_BYTES
    ));

    let mut u32_max_header = Cursor::new(u32::MAX.to_be_bytes().to_vec());
    assert!(matches!(
        read_frame::<_, Request>(&mut u32_max_header).await,
        Err(FrameError::TooLarge { .. })
    ));

    let mut truncated_header = Cursor::new(vec![0u8, 1u8]);
    assert!(matches!(
        read_frame::<_, Request>(&mut truncated_header).await,
        Err(FrameError::Io(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof
    ));

    let mut garbage = 3u32.to_be_bytes().to_vec();
    garbage.extend_from_slice(&[0xff, 0xff, 0xff]);
    let mut garbage_reader = Cursor::new(garbage);
    assert!(matches!(
        read_frame::<_, Request>(&mut garbage_reader).await,
        Err(FrameError::Decode(_))
    ));

    let trailing_payload: &[u8] = &[0xa2, 0x00, 0x01, 0x01, 0x01, 0xff];
    let mut trailing = (trailing_payload.len() as u32).to_be_bytes().to_vec();
    trailing.extend_from_slice(trailing_payload);
    let mut trailing_reader = Cursor::new(trailing);
    assert!(matches!(
        read_frame::<_, Request>(&mut trailing_reader).await,
        Err(FrameError::Decode(_))
    ));
}

#[tokio::test]
async fn requesting_one_crawl_returns_when_saved_without_waiting_for_a_report() {
    let args = CrawlArgs {
        pattern: "books.toscrape.com/*".into(),
        from: Some("https://books.toscrape.com/catalogue/page-2.html".into()),
        limit: Some(100),
    };
    let (client, mut peer) = stream_pair().await;
    let request = Client::from_stream(client).request_crawl(args.clone());
    let saved = async {
        let sent: Request = read_frame(&mut peer).await.unwrap().unwrap();
        assert_eq!(sent, Request::crawl(args));
        write_frame(&mut peer, &Response::crawl("saved".into()))
            .await
            .unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(request, saved)
    })
    .await
    .unwrap();
    result.unwrap();
}

#[tokio::test]
async fn client_treats_premature_eof_before_crawl_done_as_error() {
    let (client_stream, mut server_stream) = stream_pair().await;
    let server = tokio::spawn(async move {
        let _: Request = read_frame(&mut server_stream).await.unwrap().unwrap();
        let event = CaptureEvent {
            observed_at_millis: 1_000,
            http_status: Some(200),
            flag: None,
            url: "https://example.com/".to_owned(),
        };
        write_frame(&mut server_stream, &Response::capture(event))
            .await
            .unwrap();
    });

    let mut seen = Vec::new();
    let result = Client::from_stream(client_stream)
        .crawl(
            CrawlArgs {
                pattern: "https://example.com/*".to_owned(),
                from: None,
                limit: Some(5),
            },
            |event| seen.push(event),
        )
        .await;
    server.await.unwrap();
    assert_eq!(seen.len(), 1);
    assert!(matches!(result, Err(ClientError::Protocol(_))));
}

#[tokio::test]
async fn client_treats_premature_eof_before_answer_done_as_error() {
    let (client_stream, mut server_stream) = stream_pair().await;
    let server = tokio::spawn(async move {
        let _: Request = read_frame(&mut server_stream).await.unwrap().unwrap();
        let part = QueryAnswer {
            columns: vec!["n".to_owned()],
            rows: vec![vec![Value::Integer(1)]],
        };
        write_frame(&mut server_stream, &Response::answer(part))
            .await
            .unwrap();
    });

    let mut seen = Vec::new();
    let result = Client::from_stream(client_stream)
        .sql("SELECT 1 AS n".to_owned(), |part| seen.push(part))
        .await;
    server.await.unwrap();
    assert_eq!(seen.len(), 1);
    assert!(matches!(result, Err(ClientError::Protocol(_))));
}

#[cfg(unix)]
#[tokio::test]
async fn socket_permissions_non_socket_refusal_and_path_length_limit() {
    let dir = short_dir();
    let listener = ControlListener::bind(dir.path()).unwrap();
    let run_mode = fs::metadata(dir.path().join("run"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(run_mode, 0o700);
    let sock_mode = fs::metadata(socket_path(dir.path()))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(sock_mode, 0o600);
    listener.remove().unwrap();
    assert!(!socket_path(dir.path()).exists());

    fs::write(socket_path(dir.path()), b"keep me").unwrap();
    let error = ControlListener::bind(dir.path()).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(fs::read(socket_path(dir.path())).unwrap(), b"keep me");

    let symlink_dir = short_dir();
    let target = short_dir();
    std::os::unix::fs::symlink(target.path(), symlink_dir.path().join("run")).unwrap();
    assert_eq!(
        ControlListener::bind(symlink_dir.path())
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );

    let deep = dir.path().join("a".repeat(MAX_SOCKET_PATH_BYTES + 10));
    let bind_err = ControlListener::bind(&deep).err().unwrap();
    assert_eq!(bind_err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(bind_err.to_string().contains("--data"));
    let connect_err = Client::connect(&deep).await.err().unwrap();
    assert!(connect_err.to_string().contains("--data"));
}

#[cfg(unix)]
#[tokio::test]
async fn stale_socket_is_replaced_when_unbound() {
    let dir = short_dir();
    let run_dir = dir.path().join("run");
    fs::create_dir(&run_dir).unwrap();
    let path = socket_path(dir.path());
    let stale = StdUnixListener::bind(&path).unwrap();
    drop(stale);
    assert!(path.exists());

    let listener = ControlListener::bind(dir.path()).unwrap();
    let accept = tokio::spawn(async move {
        let mut stream = listener.accept().await.unwrap();
        let request: Request = read_frame(&mut stream).await.unwrap().unwrap();
        assert_eq!(request.command, COMMAND_STATUS);
        write_frame(&mut stream, &Response::error(ErrorCode::Internal, "ok"))
            .await
            .unwrap();
        listener.remove().unwrap();
    });
    let result = Client::connect(dir.path()).await.unwrap().status().await;
    accept.await.unwrap();
    assert!(matches!(
        result,
        Err(ClientError::Remote(ControlError { code, .. })) if code == ErrorCode::Internal.as_u32()
    ));
}

#[tokio::test]
async fn an_empty_answer_only_succeeds_with_its_coverage() {
    use owc_control::{CaptureCoverage, QueryStatus};
    let status = QueryStatus::Holders {
        handing_over: 0,
        unconfirmed_segments: false,
        different_indexers: false,
        moving: false,
        unchecked_versions: false,
        damaged: None,
        answered: 1,
        expected: 1,
        missing: vec![],
        holders: Default::default(),
        captures: CaptureCoverage {
            ready: 1089,
            archived: 1100,
        },
    };
    for missing in [true, false] {
        let (client, mut server) = stream_pair().await;
        let coverage = status.clone();
        let reply = tokio::spawn(async move {
            let _: Request = read_frame(&mut server).await.unwrap().unwrap();
            let mut done = Response::answer_done(coverage);
            if missing {
                done.query_status = None;
            }
            write_frame(&mut server, &done).await.unwrap();
        });
        let result = Client::from_stream(client)
            .sql("SELECT * FROM captures WHERE false".into(), |_| panic!())
            .await;
        reply.await.unwrap();
        if missing {
            assert!(matches!(result, Err(ClientError::Protocol(_))));
        } else {
            let received = result.unwrap();
            assert_eq!(received, status);
            assert_eq!(
                received.to_string(),
                "1 of 1 peers answered. Coverage: 1,089 of 1,100 archived captures. 11 awaiting indexing."
            );
        }
    }
}

#[tokio::test]
async fn browser_sandbox_request_and_reply_round_trip_over_the_wire() {
    use owc_control::BrowserCheck;
    let check = BrowserCheck {
        version: "145.0.7632.117".into(),
        page: None,
        browser: None,
        problem: None,
        checked_at: Some(1_800_000_000),
        sandbox_blocked: true,
        allow_no_sandbox: true,
        clock_problem: None,
        clock_difference: None,
        lock: Some(owc_control::PeerLock::sandbox_blocked()),
    };
    let encoded_json = serde_json::to_string(&check).unwrap();
    assert!(encoded_json.contains("\"sandboxBlocked\":true"));
    assert!(encoded_json.contains("\"allowNoSandbox\":true"));
    assert!(encoded_json.contains("\"reason\":\"sandboxBlocked\""));
    let decoded_json: BrowserCheck = serde_json::from_str(&encoded_json).unwrap();
    assert_eq!(decoded_json, check);
    let legacy_json: BrowserCheck = serde_json::from_str(r#"{"version":"145.0"}"#).unwrap();
    assert!(!legacy_json.sandbox_blocked);
    assert!(!legacy_json.allow_no_sandbox);
    assert_eq!(legacy_json.lock, None);

    for allow in [true, false] {
        let mut expected = check.clone();
        expected.allow_no_sandbox = allow;
        let (client, mut server) = stream_pair().await;
        let reply = expected.clone();
        let handle = tokio::spawn(async move {
            let req: Request = read_frame(&mut server).await.unwrap().unwrap();
            assert_eq!(req, Request::browser_sandbox(allow));
            write_frame(&mut server, &Response::browser_sandbox(reply))
                .await
                .unwrap();
        });
        let received = Client::from_stream(client)
            .set_browser_sandbox(allow)
            .await
            .unwrap();
        handle.await.unwrap();
        assert_eq!(received, expected);
    }

    let (client, mut server) = stream_pair().await;
    let reply = BrowserCheck {
        lock: Some(owc_control::PeerLock::browser_broken()),
        ..check.clone()
    };
    let expected_reinstall = reply.clone();
    let handle = tokio::spawn(async move {
        let req: Request = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(req, Request::browser_reinstall());
        write_frame(&mut server, &Response::browser_reinstall(reply))
            .await
            .unwrap();
    });
    let received = Client::from_stream(client)
        .reinstall_browser()
        .await
        .unwrap();
    handle.await.unwrap();
    assert_eq!(received, expected_reinstall);
}

#[tokio::test]
async fn view_requests_and_responses_round_trip_over_cbor_and_the_wire() {
    use std::collections::BTreeMap;

    use owc_control::{DeleteViewRequest, SaveViewRequest, ViewColumn, ViewInfo};

    let info = ViewInfo {
        name: "recent_pages".into(),
        sql: "SELECT url, observed_at FROM captures".into(),
        description: "Most recently observed pages".into(),
        updated_at: 1_800_000_000,
        columns: vec![
            ViewColumn {
                name: "url".into(),
                data_type: "Utf8".into(),
                description: Some("Captured page address".into()),
            },
            ViewColumn {
                name: "observed_at".into(),
                data_type: "Timestamp".into(),
                description: None,
            },
        ],
        uses: vec!["captures".into()],
        used_by: vec!["top_hosts".into()],
        error: None,
    };
    let save_req = SaveViewRequest {
        name: info.name.clone(),
        sql: info.sql.clone(),
        description: info.description.clone(),
        column_descriptions: BTreeMap::from([("url".into(), "Captured page address".into())]),
        dry_run: true,
        create_only: true,
    };
    let delete_req = DeleteViewRequest {
        name: info.name.clone(),
        cascade: true,
    };

    let encoded_json = serde_json::to_string(&info).unwrap();
    assert!(encoded_json.contains("\"updated_at\":1800000000"));
    assert!(encoded_json.contains("\"data_type\":\"Utf8\""));
    assert!(encoded_json.contains("\"used_by\":[\"top_hosts\"]"));
    let decoded_json: ViewInfo = serde_json::from_str(&encoded_json).unwrap();
    assert_eq!(decoded_json, info);

    let legacy_save: SaveViewRequest = serde_json::from_str(
        r#"{"name":"v","sql":"SELECT 1","description":"","column_descriptions":{},"dry_run":false}"#,
    )
    .unwrap();
    assert!(!legacy_save.create_only);

    let (client, mut server) = stream_pair().await;
    let expected = vec![info.clone()];
    let handle = tokio::spawn(async move {
        let req: Request = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(req, Request::list_views());
        write_frame(&mut server, &Response::views(expected))
            .await
            .unwrap();
    });
    let received = Client::from_stream(client).list_views().await.unwrap();
    handle.await.unwrap();
    assert_eq!(received, vec![info.clone()]);

    let (client, mut server) = stream_pair().await;
    let expected_req = save_req.clone();
    let expected_view = info.clone();
    let handle = tokio::spawn(async move {
        let req: Request = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(req, Request::save_view(expected_req));
        write_frame(&mut server, &Response::view(expected_view))
            .await
            .unwrap();
    });
    let received = Client::from_stream(client)
        .save_view(save_req)
        .await
        .unwrap();
    handle.await.unwrap();
    assert_eq!(received, info);

    let (client, mut server) = stream_pair().await;
    let expected_req = delete_req.clone();
    let deleted = vec!["top_hosts".into(), "recent_pages".into()];
    let expected_deleted = deleted.clone();
    let handle = tokio::spawn(async move {
        let req: Request = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(req, Request::delete_view(expected_req));
        write_frame(&mut server, &Response::views_deleted(expected_deleted))
            .await
            .unwrap();
    });
    let received = Client::from_stream(client)
        .delete_view(delete_req)
        .await
        .unwrap();
    handle.await.unwrap();
    assert_eq!(received, deleted);
}

#[test]
fn all_three_warnings_apply_once_to_an_otherwise_complete_answer() {
    use owc_control::{CaptureCoverage, QueryStatus};
    let status = QueryStatus::Holders {
        answered: 1,
        expected: 1,
        holders: Default::default(),
        missing: vec![],
        captures: CaptureCoverage {
            ready: 1,
            archived: 1,
        },
        handing_over: 1,
        unconfirmed_segments: true,
        different_indexers: false,
        moving: false,
        unchecked_versions: false,
        damaged: Some("example.com".into()),
    };
    assert!(!status.is_complete());
    let text = status.to_string();
    for warning in [
        "still handing over",
        "didn’t answer",
        "A file for example.com is damaged",
    ] {
        assert_eq!(text.matches(warning).count(), 1, "{text}");
    }
}

#[test]
fn the_published_0_1_29_sql_reply_keeps_its_coverage_after_an_update() {
    let bytes = [
        0xa3, 0, 0x18, 0x1e, 1, 7, 10, 0x82, 1, 0x85, 1, 0x80, 0xa2, 0, 1, 1, 1, 0xa0, 1,
    ];
    let reply: Response = minicbor::decode(&bytes).unwrap();
    let status = reply.query_status.unwrap();
    assert!(status.is_complete());
    assert_eq!(
        status.to_string(),
        "1 of 1 peers answered. Coverage: 1 of 1 archived capture."
    );
}

#[tokio::test]
async fn unsupported_crawl_reads_and_handover_ask_for_a_peer_restart() {
    for request in 0..3 {
        let (client, mut peer) = stream_pair().await;
        let mut client = Client::from_stream(client);
        let answer = async {
            let _: Request = read_frame(&mut peer).await.unwrap().unwrap();
            write_frame(
                &mut peer,
                &Response::error(ErrorCode::UnknownCommand, "unknown command"),
            )
            .await
            .unwrap();
        };
        let ask = async {
            match request {
                0 => client.list_crawls().await.unwrap_err(),
                1 => client
                    .crawl_status("example.com/a".into())
                    .await
                    .unwrap_err(),
                _ => client.leave("peer".into()).await.unwrap_err(),
            }
        };
        let (error, ()) = tokio::join!(ask, answer);
        assert!(error.to_string().contains("restart the peer"), "{error}");
    }
}

#[test]
fn peer_report_lock_reason_round_trips_and_decodes_older_reports_without_it() {
    use owc_control::{
        Contribution, LockReason,
        reports::{PeerReport, Usage},
    };

    let report = PeerReport {
        peer_id: "peer-1".into(),
        fleet_id: "fleet-1".into(),
        published: 1_800_000_000,
        contribution: Contribution::default(),
        usage: Usage::default(),
        software_version: Some("0.1.32".into()),
        renders_pages: false,
        connection: None,
        holds_archive: Some(true),
        holds_index: Some(false),
        not_ready: vec![],
        reliability_step: Some(2),
        total_step: None,
        data_centre: None,
        slow_disk: None,
        displaced: None,
        lock_reason: Some(LockReason::WrongClock),
    };
    let encoded = minicbor::to_vec(&report).unwrap();
    let decoded: PeerReport = minicbor::decode(&encoded).unwrap();
    assert_eq!(decoded, report);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["renders_pages"], false);
    assert_eq!(json["lock_reason"], "wrongClock");

    let mut legacy = Vec::new();
    let mut encoder = Encoder::new(&mut legacy);
    encoder.array(16).unwrap();
    encoder.str("peer-1").unwrap();
    encoder.str("fleet-1").unwrap();
    encoder.u64(1_800_000_000).unwrap();
    encoder.encode(Contribution::default()).unwrap();
    encoder.encode(Usage::default()).unwrap();
    encoder.null().unwrap();
    encoder.bool(false).unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    encoder.array(0).unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    encoder.null().unwrap();
    let legacy_decoded: PeerReport = minicbor::decode(&legacy).unwrap();
    assert!(!legacy_decoded.renders_pages);
    assert_eq!(legacy_decoded.lock_reason, None);
}

#[tokio::test]
async fn forward_closes_both_ends_when_either_side_disconnects() {
    use tokio::io::AsyncReadExt;
    use tokio::time::{Duration, timeout};

    let (client, mut proxy_client) = stream_pair().await;
    let (mut proxy_upstream, mut upstream) = stream_pair().await;
    let proxy = tokio::spawn(async move {
        let _ = owc_control::forward(&mut proxy_client, &mut proxy_upstream).await;
    });
    let server = tokio::spawn(async move {
        let req: Request = read_frame(&mut upstream).await.unwrap().unwrap();
        assert_eq!(req, Request::status());
        drop(upstream);
    });
    let result = timeout(Duration::from_secs(2), Client::from_stream(client).status())
        .await
        .expect("client hung after upstream disconnected mid-request");
    assert!(matches!(result, Err(ClientError::Protocol(_))));
    server.await.unwrap();
    proxy.await.unwrap();

    let (mut client, mut proxy_client) = stream_pair().await;
    let (mut proxy_upstream, mut upstream) = stream_pair().await;
    let proxy = tokio::spawn(async move {
        let _ = owc_control::forward(&mut proxy_client, &mut proxy_upstream).await;
    });
    write_frame(&mut client, &Request::status()).await.unwrap();
    let req: Request = read_frame(&mut upstream).await.unwrap().unwrap();
    assert_eq!(req, Request::status());
    drop(client);
    let mut byte = [0u8; 1];
    let eof = timeout(Duration::from_secs(2), upstream.read(&mut byte))
        .await
        .expect("upstream hung after client disconnected mid-request")
        .unwrap();
    assert_eq!(eof, 0);
    proxy.await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_named_pipe_isolates_peers_enforces_exclusivity_and_closes_on_drop() {
    use owc_control::{connect, socket_path};

    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    let path_a = socket_path(dir_a.path());
    let path_b = socket_path(dir_b.path());
    assert!(path_a.to_string_lossy().starts_with(r"\\.\pipe\owc-"));
    assert_ne!(path_a, path_b);

    let upper = std::path::PathBuf::from(dir_a.path().to_string_lossy().to_ascii_uppercase());
    assert_eq!(socket_path(&upper), path_a);

    let listener_a = ControlListener::bind(dir_a.path()).unwrap();
    let listener_b = ControlListener::bind(dir_b.path()).unwrap();

    let duplicate = ControlListener::bind(dir_a.path());
    assert!(duplicate.is_err());

    let (client_a, server_a) = tokio::join!(Client::connect(dir_a.path()), listener_a.accept());
    let mut server_a = server_a.unwrap();
    let client_a = client_a.unwrap();
    let (status_a, ()) = tokio::join!(client_a.status(), async {
        let req: Request = read_frame(&mut server_a).await.unwrap().unwrap();
        assert_eq!(req, Request::status());
        write_frame(
            &mut server_a,
            &Response::status(StatusInfo {
                peer_id: "peer-a".into(),
                protocol_version: PROTOCOL_VERSION,
                active_crawls: 0,
                pid: None,
                network_id: "net-a".into(),
                fleet_id: "fleet-a".into(),
                fleet_ids: Default::default(),
                removed: Vec::new(),
                board_peers: 1,
                contacts: None,
                chunks: Default::default(),
                fetch_memory: None,
                browser: None,
                software_version: None,
                name: None,
                contribution: Default::default(),
                sql: None,
                neighbours: Default::default(),
                solo: Some(true),
                moving: None,
                damaged_files: vec![],
                connections: Default::default(),
                uptime: None,
                lock: None,
                can_rename: false,
                disk_full: false,
            }),
        )
        .await
        .unwrap();
    });
    assert_eq!(status_a.unwrap().peer_id, "peer-a");

    let (client_b, server_b) = tokio::join!(connect(dir_b.path()), listener_b.accept());
    assert!(client_b.is_ok());
    assert!(server_b.is_ok());

    drop(server_a);
    drop(listener_a);
    match Client::connect(dir_a.path()).await {
        Err(ClientError::NotRunning(_)) => {}
        Err(error) => panic!("expected NotRunning after dropping listener, got {error}"),
        Ok(_) => panic!("expected NotRunning after dropping listener, got connected client"),
    }
}
