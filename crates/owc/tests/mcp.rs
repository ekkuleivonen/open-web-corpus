#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use owc::daemon::serve;
use owc::mcp::{MAX_OUTPUT_BYTES, SCHEMA_RESOURCE_URI};
use owc::network::{Network, Protection};
use owc_control::{
    COMMAND_LOGS, COMMAND_SQL, COMMAND_STATUS, CaptureCoverage, ControlListener, ErrorCode,
    LogEntry, PROTOCOL_VERSION, QueryAnswer, QueryStatus, RecentLogs, Request, Response,
    StatusInfo, Value as ControlValue, peer_dir, prepare_run_dir, read_frame, write_frame,
};
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::{ParseLimits, ParseProgram};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ReadResourceRequestParams};
use rmcp::transport::TokioChildProcess;
use serde_json::{Map, Value, json};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::process::Command;
use tokio::sync::oneshot;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn parse_program() -> ParseProgram {
    ParseProgram::new(owc_bin(), ParseLimits::default())
}

fn temp_data_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let peer = peer_dir(dir.path());
    std::fs::create_dir_all(&peer).unwrap();
    Network::create(None, Protection::default())
        .unwrap()
        .initialise(&peer)
        .unwrap();
    dir
}

fn pattern_for(server: &TestServer, text: &str) -> String {
    let (host, path) = text.split_once('/').unwrap_or((text, ""));
    format!("http://{host}:{}/{path}", server.main)
}

fn paced_fetcher(server: &TestServer) -> Fetcher<TestLookup, OnlyThis> {
    Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        Pace {
            interval: Duration::from_millis(10),
            longest_wait: Duration::from_secs(2),
        },
    )
}

fn result_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|t| t.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn args_map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

async fn connect_mcp(
    data: &Path,
    read_only: bool,
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let mut cmd = Command::new(owc_bin());
    cmd.arg("--data").arg(data).arg("mcp");
    if read_only {
        cmd.arg("--read-only");
    }
    let transport = TokioChildProcess::new(cmd).unwrap();
    ().serve(transport).await.unwrap()
}

#[tokio::test]
async fn mcp_crawl_status_and_sql_end_to_end() {
    let server = TestServer::start().await;
    let dir = temp_data_dir();
    let peer_path = peer_dir(dir.path());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_dir = peer_path.clone();
    let fetcher = paced_fetcher(&server);
    let daemon = tokio::spawn(async move {
        serve(daemon_dir, fetcher, parse_program(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(&peer_path, &daemon).await;

    let client = connect_mcp(dir.path(), false).await;

    let info = client.peer_info().unwrap();
    let instructions = info.instructions.as_deref().unwrap_or("");
    assert!(instructions.len() < 2048, "len={}", instructions.len());
    assert!(
        instructions.contains("untrusted evidence"),
        "{instructions}"
    );
    assert!(instructions.contains(SCHEMA_RESOURCE_URI), "{instructions}");

    let resources = client.list_all_resources().await.unwrap();
    assert!(resources.iter().any(|r| r.uri == SCHEMA_RESOURCE_URI));
    let schema = client
        .read_resource(ReadResourceRequestParams::new(SCHEMA_RESOURCE_URI))
        .await
        .unwrap();
    let schema_text = serde_json::to_string(&schema.contents).unwrap();
    assert!(schema_text.contains("### `pages`"), "{schema_text}");
    assert!(!schema_text.contains("Client::sql"), "{schema_text}");

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(names.contains(&"sql"), "{names:?}");
    assert!(names.contains(&"crawl"), "{names:?}");
    assert!(names.contains(&"status"), "{names:?}");

    let bad_pattern = client
        .call_tool(
            CallToolRequestParams::new("crawl").with_arguments(args_map(json!({
                "pattern": "*small.co.uk/*",
                "limit": 5,
            }))),
        )
        .await
        .unwrap();
    assert_eq!(bad_pattern.is_error, Some(true), "{bad_pattern:?}");
    assert!(
        result_text(&bad_pattern).contains("*.small.co.uk/*"),
        "{}",
        result_text(&bad_pattern)
    );

    let crawl_res = client
        .call_tool(
            CallToolRequestParams::new("crawl").with_arguments(args_map(json!({
                "pattern": pattern_for(&server, "*.small.co.uk/*"),
                "limit": 5,
            }))),
        )
        .await
        .unwrap();
    assert_eq!(crawl_res.is_error, Some(false), "{crawl_res:?}");
    let crawl_json: Value = serde_json::from_str(&result_text(&crawl_res)).unwrap();
    assert_eq!(crawl_json["state"], "accepted", "{crawl_json}");
    let crawl_key = crawl_json["crawl"].as_str().unwrap().to_owned();
    assert!(crawl_key.starts_with("small.co.uk/"), "{crawl_json}");

    wait::until("mcp crawl to finish and index", || {
        let crawl_key = crawl_key.clone();
        let client = &client;
        async move {
            let res = client
                .call_tool(
                    CallToolRequestParams::new("status")
                        .with_arguments(args_map(json!({ "crawl": crawl_key }))),
                )
                .await
                .unwrap();
            if res.is_error == Some(true) {
                return None;
            }
            let body: Value = serde_json::from_str(&result_text(&res)).unwrap();
            let crawl = &body["crawls"][0];
            let done = matches!(crawl["state"].as_str(), Some("finished" | "limit_reached"));
            let ready = crawl["ready_captures"].as_u64().unwrap_or(0);
            let awaiting = crawl["awaiting_indexing"].as_u64().unwrap_or(1);
            (done && ready > 0 && awaiting == 0).then_some(())
        }
    })
    .await;

    let overview = client
        .call_tool(CallToolRequestParams::new("status").with_arguments(Map::new()))
        .await
        .unwrap();
    assert_eq!(overview.is_error, Some(false), "{overview:?}");
    let overview_text = result_text(&overview);
    let overview_json: Value = serde_json::from_str(&overview_text).unwrap();
    assert!(
        overview_json["network"]["connected_peer_active_crawls"].is_u64(),
        "{overview_json}"
    );
    assert!(overview_json.get("peer").is_none(), "{overview_json}");
    assert!(
        overview_json.get("recent_events").is_none(),
        "{overview_json}"
    );
    let smoke = overview_json["crawls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == crawl_key)
        .unwrap();
    assert_eq!(smoke["durability"]["crawl_copies"], 1, "{smoke}");
    assert_eq!(smoke["durability"]["index_answered"], 1, "{smoke}");
    assert!(smoke.get("holders").is_none(), "{smoke}");

    let sql_res = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT url FROM pages WHERE site = 'small.co.uk' ORDER BY url",
            }))),
        )
        .await
        .unwrap();
    assert_eq!(sql_res.is_error, Some(false), "{sql_res:?}");
    let sql_json: Value = serde_json::from_str(&result_text(&sql_res)).unwrap();
    let total = sql_json["total_rows"].as_u64().unwrap();
    assert!(total >= 2, "{sql_json}");
    assert_eq!(sql_json["truncated"], false);
    assert_eq!(sql_json["coverage"]["kind"], "collection");
    assert_eq!(sql_json["coverage"]["answered"], 1);
    assert_eq!(sql_json["coverage"]["expected"], 1);
    assert_eq!(sql_json["coverage"]["awaiting_indexing"], 0);
    assert!(sql_json["coverage"].get("holders").is_none(), "{sql_json}");
    assert!(
        !sql_json["coverage"]["summary"]
            .as_str()
            .unwrap()
            .contains("Holder for"),
        "{sql_json}"
    );

    let capped = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT url FROM pages WHERE site = 'small.co.uk' ORDER BY url",
                "max_rows": 1,
            }))),
        )
        .await
        .unwrap();
    let capped_json: Value = serde_json::from_str(&result_text(&capped)).unwrap();
    assert_eq!(capped_json["returned_rows"], 1);
    assert_eq!(capped_json["total_rows"], total);
    assert_eq!(capped_json["truncated"], true);
    assert!(capped_json["hint"].is_string(), "{capped_json}");

    let zero_rows = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT 1",
                "max_rows": 0,
            }))),
        )
        .await
        .unwrap();
    assert_eq!(zero_rows.is_error, Some(true), "{zero_rows:?}");

    let _ = client.cancel().await;
    let _ = shutdown_tx.send(());
    let _ = daemon.await;
}

#[tokio::test]
async fn mcp_caps_oversized_first_row_discards_after_batch_and_sanitises_logs() {
    let dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let peer_path = peer_dir(dir.path());
    std::fs::create_dir_all(&peer_path).unwrap();
    prepare_run_dir(&peer_path).unwrap();
    let listener = ControlListener::bind(&peer_path).unwrap();

    let server_task = tokio::spawn(async move {
        while let Ok(mut stream) = listener.accept().await {
            let Some(request): Option<Request> = read_frame(&mut stream).await.ok().flatten()
            else {
                continue;
            };
            match request.command {
                COMMAND_SQL => match request.sql.as_deref() {
                    Some("big") => {
                        let huge = "x".repeat(MAX_OUTPUT_BYTES + 10_000);
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["text".into()],
                                rows: vec![vec![ControlValue::Text(huge)]],
                            }),
                        )
                        .await;
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer_done(QueryStatus::Holders {
                                answered: 1,
                                expected: 1,
                                missing: Vec::new(),
                                captures: CaptureCoverage {
                                    ready: 1,
                                    archived: 1,
                                },
                                holders: BTreeMap::from([(
                                    "example.com".into(),
                                    "secret-holder-peer-id".into(),
                                )]),
                            }),
                        )
                        .await;
                    }
                    Some("huge_meta") => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["c".repeat(MAX_OUTPUT_BYTES + 10_000)],
                                rows: Vec::new(),
                            }),
                        )
                        .await;
                        let _ =
                            write_frame(&mut stream, &Response::answer_done(QueryStatus::Local))
                                .await;
                    }
                    Some("fail_after_batch") => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["secret".into()],
                                rows: vec![vec![ControlValue::Text(
                                    "PARTIAL_ROW_MUST_BE_DISCARDED".into(),
                                )]],
                            }),
                        )
                        .await;
                        let _ = write_frame(
                            &mut stream,
                            &Response::error(
                                ErrorCode::Internal,
                                "query timed out; discard partial rows",
                            ),
                        )
                        .await;
                    }
                    _ => {}
                },
                COMMAND_STATUS => {
                    let _ = write_frame(
                        &mut stream,
                        &Response::status(StatusInfo {
                            peer_id: "secret-peer-id".into(),
                            protocol_version: PROTOCOL_VERSION,
                            active_crawls: 0,
                            pid: None,
                            network_id: "net1".into(),
                            name: Some("test-net".into()),
                            contribution: Default::default(),
                            neighbours: BTreeMap::new(),
                            sql: None,
                            fleet_id: "secret-fleet-id".into(),
                            fleet_ids: BTreeMap::new(),
                            removed: Vec::new(),
                            board_peers: 0,
                            browser: Default::default(),
                        }),
                    )
                    .await;
                }
                owc_control::protocol::COMMAND_LIST_CRAWLS => {
                    let _ = write_frame(&mut stream, &Response::crawls(Vec::new())).await;
                }
                owc_control::protocol::COMMAND_CRAWL_STATUS => {
                    let _ = write_frame(
                        &mut stream,
                        &Response::crawl_status(owc_control::CrawlStatus {
                            site: "example.com".into(),
                            name: "news".into(),
                            pattern: Some("example.com/news/*".into()),
                            from: None,
                            limit: Some(10),
                            began: None,
                            ended: None,
                            updated: None,
                            state: owc_control::CrawlState::Finished,
                            partial: false,
                            captures: 1,
                            over_limit: None,
                            awaiting_indexing: 0,
                            ready_captures: 1,
                            crawl_copies: 1,
                            end_note_copies: 1,
                            dispatchers: 1,
                            dispatch_answered: 1,
                            archive_copies: 1,
                            archivers: 1,
                            archive_answered: 1,
                            indexers: 1,
                            index_answered: 1,
                            holders: Vec::new(),
                            text: String::new(),
                        }),
                    )
                    .await;
                }
                COMMAND_LOGS => {
                    let entries = vec![
                        LogEntry {
                            id: "1".into(),
                            line: json!({
                                "time": "2026-12-21T01:00:00Z",
                                "what": "keeping site until holder confirms",
                                "site": "example.com",
                                "holder": "secret-holder-peer-id",
                                "reason": "connection timed out"
                            })
                            .to_string(),
                        },
                        LogEntry {
                            id: "2".into(),
                            line: json!({
                                "time": "2026-12-21T01:00:01Z",
                                "what": "fetch",
                                "crawl": "example.com/news",
                                "site": "example.com",
                                "address": "https://example.com/news/fail",
                                "status": 503,
                                "peer": "secret-fetcher-id"
                            })
                            .to_string(),
                        },
                        LogEntry {
                            id: "3".into(),
                            line: json!({
                                "time": "2026-12-21T01:00:02Z",
                                "what": "fetch",
                                "crawl": "example.com/shop",
                                "site": "example.com",
                                "address": "https://example.com/shop/fail",
                                "status": 500
                            })
                            .to_string(),
                        },
                        LogEntry {
                            id: "4".into(),
                            line: json!({
                                "time": "2026-12-21T01:00:03Z",
                                "what": "fetch",
                                "crawl": "news",
                                "site": "other.com",
                                "address": "https://other.com/news/fail",
                                "status": 502
                            })
                            .to_string(),
                        },
                    ];
                    let _ = write_frame(
                        &mut stream,
                        &Response::logs(RecentLogs {
                            peer_id: "secret-peer-id".into(),
                            entries,
                        }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    });

    let client = connect_mcp(dir.path(), false).await;

    let big = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({ "query": "big" }))),
        )
        .await
        .unwrap();
    assert_eq!(big.is_error, Some(false), "{big:?}");
    let big_text = result_text(&big);
    assert!(big_text.len() <= MAX_OUTPUT_BYTES, "len={}", big_text.len());
    assert!(!big_text.contains("secret-holder-peer-id"), "{big_text}");
    let big_json: Value = serde_json::from_str(&big_text).unwrap();
    assert_eq!(big_json["returned_rows"], 0);
    assert_eq!(big_json["total_rows"], 1);
    assert_eq!(big_json["truncated"], true);
    assert!(big_json["hint"].is_string());

    let huge_meta = client
        .call_tool(
            CallToolRequestParams::new("sql")
                .with_arguments(args_map(json!({ "query": "huge_meta" }))),
        )
        .await
        .unwrap();
    assert_eq!(huge_meta.is_error, Some(true), "{huge_meta:?}");
    let huge_meta_text = result_text(&huge_meta);
    assert!(
        huge_meta_text.len() <= MAX_OUTPUT_BYTES,
        "len={}",
        huge_meta_text.len()
    );
    assert!(huge_meta_text.contains("output cap"), "{huge_meta_text}");

    let fail = client
        .call_tool(
            CallToolRequestParams::new("sql")
                .with_arguments(args_map(json!({ "query": "fail_after_batch" }))),
        )
        .await
        .unwrap();
    assert_eq!(fail.is_error, Some(true), "{fail:?}");
    let fail_text = result_text(&fail);
    assert!(fail_text.contains("query timed out"), "{fail_text}");
    assert!(
        !fail_text.contains("PARTIAL_ROW_MUST_BE_DISCARDED"),
        "{fail_text}"
    );

    let status = client
        .call_tool(CallToolRequestParams::new("status").with_arguments(Map::new()))
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false), "{status:?}");
    let status_text = result_text(&status);
    assert!(
        !status_text.contains("secret-holder-peer-id"),
        "{status_text}"
    );
    assert!(!status_text.contains("secret-peer-id"), "{status_text}");
    assert!(!status_text.contains("secret-fetcher-id"), "{status_text}");
    let status_json: Value = serde_json::from_str(&status_text).unwrap();
    let problems = status_json["recent_problems"].as_array().unwrap();
    assert_eq!(problems.len(), 4, "{status_json}");
    assert_eq!(problems[0]["reason"], "connection timed out");
    assert_eq!(problems[1]["status"], 503);

    let scoped = client
        .call_tool(
            CallToolRequestParams::new("status")
                .with_arguments(args_map(json!({ "crawl": "example.com/news" }))),
        )
        .await
        .unwrap();
    assert_eq!(scoped.is_error, Some(false), "{scoped:?}");
    let scoped_text = result_text(&scoped);
    assert!(!scoped_text.contains("example.com/shop"), "{scoped_text}");
    assert!(!scoped_text.contains("other.com"), "{scoped_text}");
    let scoped_json: Value = serde_json::from_str(&scoped_text).unwrap();
    let scoped_problems = scoped_json["recent_problems"].as_array().unwrap();
    assert_eq!(scoped_problems.len(), 2, "{scoped_json}");
    assert_eq!(scoped_problems[0]["reason"], "connection timed out");
    assert_eq!(
        scoped_problems[1]["address"],
        "https://example.com/news/fail"
    );

    let _ = client.cancel().await;
    server_task.abort();
}

#[tokio::test]
async fn mcp_read_only_hides_and_blocks_crawl() {
    let dir = temp_data_dir();
    let client = connect_mcp(dir.path(), true).await;

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(names.contains(&"sql"), "{names:?}");
    assert!(names.contains(&"status"), "{names:?}");
    assert!(!names.contains(&"crawl"), "{names:?}");

    let outcome = client
        .call_tool(
            CallToolRequestParams::new("crawl").with_arguments(args_map(json!({
                "pattern": "example.com/*",
                "limit": 5,
            }))),
        )
        .await;
    match outcome {
        Err(_) => {}
        Ok(result) => assert_eq!(result.is_error, Some(true), "{result:?}"),
    }

    let _ = client.cancel().await;
}

#[tokio::test]
async fn mcp_reports_peer_not_running() {
    let dir = temp_data_dir();
    let client = connect_mcp(dir.path(), false).await;

    let sql = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT count(*) FROM pages",
            }))),
        )
        .await
        .unwrap();
    assert_eq!(sql.is_error, Some(true));
    assert!(
        result_text(&sql).contains("peer is not running"),
        "{}",
        result_text(&sql)
    );

    let status = client
        .call_tool(CallToolRequestParams::new("status").with_arguments(Map::new()))
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(true));
    assert!(
        result_text(&status).contains("peer is not running"),
        "{}",
        result_text(&status)
    );

    let _ = client.cancel().await;
}
