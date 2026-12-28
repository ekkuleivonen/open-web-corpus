#[allow(dead_code)]
mod check_page;
#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use owc::daemon::{DaemonOptions, serve_with_options};
use owc::mcp::{MAX_OUTPUT_BYTES, SCHEMA_RESOURCE_URI};
use owc::network::Network;
use owc_control::{
    COMMAND_LOGS, COMMAND_SQL, COMMAND_STATUS, CaptureCoverage, ControlListener, ErrorCode,
    LogEntry, PROTOCOL_VERSION, QueryAnswer, QueryStatus, RecentLogs, Request, Response,
    StatusInfo, Value as ControlValue, peer_dir, prepare_run_dir, read_frame, socket_path,
    write_frame,
};
use owc_fetcher::{Fetcher, Limits, Pace};
use rmcp::model::{CallToolRequestParams, CallToolResult, ReadResourceRequestParams};
use rmcp::transport::TokioChildProcess;
use rmcp::{ServiceError, ServiceExt};
use serde_json::{Map, Value, json};
use test_server::{OnlyThis, TestLookup, TestServer};
use tokio::process::Command;
use tokio::sync::oneshot;

fn owc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_owc")
}

fn temp_data_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let peer = peer_dir(dir.path());
    std::fs::create_dir_all(&peer).unwrap();
    Network::new(None).unwrap().initialise(&peer).unwrap();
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

fn checked() -> DaemonOptions {
    DaemonOptions {
        browsers: Some(check_page::browsers()),
        ..DaemonOptions::default()
    }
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

async fn connect_mcp_flags(
    data: &Path,
    flags: &[&str],
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let mut cmd = Command::new(owc_bin());
    cmd.arg("--data").arg(data).arg("mcp").args(flags);
    let transport = TokioChildProcess::new(cmd).unwrap();
    ().serve(transport).await.unwrap()
}

async fn connect_mcp(
    data: &Path,
    read_only: bool,
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    if read_only {
        connect_mcp_flags(data, &["--read-only"]).await
    } else {
        connect_mcp_flags(data, &[]).await
    }
}

async fn connect_mcp_socket(
    socket: &Path,
    read_only: bool,
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let mut cmd = Command::new(owc_bin());
    cmd.arg("mcp").arg("--socket").arg(socket);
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
        serve_with_options(daemon_dir, fetcher, checked(), async {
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
    assert!(instructions.contains("visualize"), "{instructions}");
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
    assert!(names.contains(&"visualize"), "{names:?}");
    assert!(names.contains(&"save_view"), "{names:?}");
    assert!(names.contains(&"delete_view"), "{names:?}");

    let ask_crawls = async |crawls: Value| {
        let arguments = args_map(json!({ "crawls": crawls }));
        client
            .call_tool(CallToolRequestParams::new("crawl").with_arguments(arguments))
            .await
            .unwrap()
    };
    let refused = json!({ "pattern": "*small.co.uk/*", "limit": 5 });
    let good = json!({ "pattern": pattern_for(&server, "*.small.co.uk/*"), "limit": 5 });

    for count in [0, 21] {
        let wrong_count = ask_crawls(json!(vec![&good; count])).await;
        assert_eq!(wrong_count.is_error, Some(true), "{wrong_count:?}");
        let text = result_text(&wrong_count);
        assert!(
            text.contains(&format!("not {count}. No crawl was started.")),
            "{text}"
        );
    }

    let all_refused = ask_crawls(json!([refused])).await;
    assert_eq!(all_refused.is_error, Some(true), "{all_refused:?}");
    assert!(
        result_text(&all_refused).contains("*.small.co.uk/*"),
        "{}",
        result_text(&all_refused)
    );

    let crawl_res = ask_crawls(json!([refused, good])).await;
    assert_eq!(crawl_res.is_error, Some(false), "{crawl_res:?}");
    let crawl_json: Value = serde_json::from_str(&result_text(&crawl_res)).unwrap();
    assert_eq!(crawl_json["crawls"][0]["state"], "failed", "{crawl_json}");
    assert_eq!(crawl_json["crawls"][0]["pattern"], refused["pattern"]);
    assert_eq!(crawl_json["crawls"][1]["state"], "accepted", "{crawl_json}");
    assert_eq!(crawl_json["crawls"][1]["pattern"], good["pattern"]);
    let crawl_key = crawl_json["crawls"][1]["crawl"]
        .as_str()
        .unwrap()
        .to_owned();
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
            (done && ready > 0 && crawl["captures"] == ready && crawl["ready_last_known"] == false)
                .then_some(())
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
    assert_eq!(overview_json["total_crawls"], 1, "{overview_json}");
    assert!(
        overview_json["network"]["connected_peer_active_crawls"].is_u64(),
        "{overview_json}"
    );
    assert_eq!(overview_json["network"]["complete"], true);
    assert_eq!(
        overview_json["network"]["browser"]["problem"],
        "This computer's clock could not be checked."
    );
    assert!(overview_json.get("peer").is_none(), "{overview_json}");
    let smoke = overview_json["crawls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == crawl_key)
        .unwrap();
    assert_eq!(smoke["captures"], smoke["ready_captures"]);
    assert!(smoke.get("durability").is_none());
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
    assert!(capped_json["total_rows"].is_null(), "{capped_json}");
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

    let chart_res = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Pages by site",
                "sql": "SELECT site, count(*) AS pages FROM pages WHERE site = 'small.co.uk' GROUP BY site",
                "kind": "bars",
                "spec": {"label_column": "site", "value_column": "pages"}
            }))),
        )
        .await
        .unwrap();
    assert_eq!(chart_res.is_error, Some(false), "{chart_res:?}");
    let chart_json: Value = serde_json::from_str(&result_text(&chart_res)).unwrap();
    assert_eq!(chart_json["title"], "Pages by site");
    assert_eq!(chart_json["kind"], "bars");
    assert_eq!(
        chart_json["spec"],
        json!({"label_column": "site", "value_column": "pages"})
    );
    assert_eq!(chart_json["columns"], json!(["site", "pages"]));
    assert_eq!(chart_json["total_rows"], 1);
    assert_eq!(chart_json["sample_rows"], json!([["small.co.uk", total]]));
    assert_eq!(chart_json["coverage"]["kind"], "collection");
    assert_eq!(chart_json["coverage"]["answered"], 1);

    let url_field_chart = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "URLs captured",
                "sql": "SELECT url, count(*) AS captures FROM pages WHERE site = 'small.co.uk' GROUP BY url ORDER BY url",
                "kind": "bars",
                "spec": {"label_column": "url", "value_column": "captures"}
            }))),
        )
        .await
        .unwrap();
    assert_eq!(url_field_chart.is_error, Some(false), "{url_field_chart:?}");

    let map_res = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Captured pages by country",
                "sql": "SELECT 'GB' AS country, count(*) AS pages FROM pages WHERE site = 'small.co.uk'",
                "kind": "map",
                "spec": {
                    "country_column": "country",
                    "value_column": "pages",
                    "unit": "pages"
                }
            }))),
        )
        .await
        .unwrap();
    assert_eq!(map_res.is_error, Some(false), "{map_res:?}");
    let map_json: Value = serde_json::from_str(&result_text(&map_res)).unwrap();
    assert_eq!(map_json["kind"], "map");
    assert_eq!(map_json["columns"], json!(["country", "pages"]));
    assert_eq!(map_json["total_rows"], 1);
    assert_eq!(map_json["sample_rows"], json!([["GB", total]]));
    assert_eq!(map_json["coverage"]["kind"], "collection");

    let table_res = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Captured pages",
                "sql": "SELECT url, site FROM pages WHERE site = 'small.co.uk' ORDER BY url",
                "kind": "table"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(table_res.is_error, Some(false), "{table_res:?}");
    let table_json: Value = serde_json::from_str(&result_text(&table_res)).unwrap();
    assert_eq!(table_json["kind"], "table");
    assert_eq!(table_json["spec"], json!({}));
    assert_eq!(table_json["columns"], json!(["url", "site"]));
    assert_eq!(table_json["total_rows"], total);
    let sample_len = table_json["sample_rows"].as_array().unwrap().len();
    assert!((2..=5).contains(&sample_len), "{table_json}");
    assert_eq!(table_json["coverage"]["kind"], "collection");

    let broken_sql = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Broken query",
                "sql": "SELECT * FROM no_such_table_xyz",
                "kind": "table"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(broken_sql.is_error, Some(true), "{broken_sql:?}");

    let mismatched_map = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Bad map columns",
                "sql": "SELECT url, site FROM pages WHERE site = 'small.co.uk'",
                "kind": "map",
                "spec": {
                    "country_column": "country",
                    "value_column": "pages"
                }
            }))),
        )
        .await
        .unwrap();
    assert_eq!(mismatched_map.is_error, Some(true), "{mismatched_map:?}");
    let mismatched_text = result_text(&mismatched_map);
    assert!(mismatched_text.contains("country"), "{mismatched_text}");
    assert!(mismatched_text.contains("url"), "{mismatched_text}");
    assert!(mismatched_text.contains("site"), "{mismatched_text}");

    let socket_client = connect_mcp_socket(&socket_path(&peer_path), true).await;
    let socket_tools = socket_client.list_all_tools().await.unwrap();
    let socket_names: Vec<&str> = socket_tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(socket_names.contains(&"sql"), "{socket_names:?}");
    assert!(socket_names.contains(&"status"), "{socket_names:?}");
    assert!(socket_names.contains(&"visualize"), "{socket_names:?}");
    assert!(!socket_names.contains(&"crawl"), "{socket_names:?}");
    assert!(!socket_names.contains(&"save_view"), "{socket_names:?}");
    assert!(!socket_names.contains(&"delete_view"), "{socket_names:?}");

    let socket_viz = socket_client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Via socket",
                "sql": "SELECT url FROM pages WHERE site = 'small.co.uk' ORDER BY url",
                "kind": "table",
                "spec": {"url_column": "url"}
            }))),
        )
        .await
        .unwrap();
    assert_eq!(socket_viz.is_error, Some(false), "{socket_viz:?}");
    let socket_viz_json: Value = serde_json::from_str(&result_text(&socket_viz)).unwrap();
    assert_eq!(socket_viz_json["total_rows"], total);
    assert_eq!(socket_viz_json["spec"], json!({"url_column": "url"}));

    let _ = socket_client.cancel().await;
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
                                handing_over: 1,
                                unconfirmed_segments: false,
                                different_indexers: false,
                                moving: false,
                                unchecked_versions: false,
                                damaged: None,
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
                    Some("SELECT url FROM pages ORDER BY url LIMIT 4") => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["url".into()],
                                rows: (0..4)
                                    .map(|i| {
                                        vec![ControlValue::Text(format!("https://example.com/{i}"))]
                                    })
                                    .collect(),
                            }),
                        )
                        .await;
                        let _ =
                            write_frame(&mut stream, &Response::answer_done(QueryStatus::Local))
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
                            contacts: None,
                            chunks: Default::default(),
                            fetch_memory: None,
                            browser: Default::default(),
                            software_version: None,
                            solo: None,
                            moving: None,
                            damaged_files: vec![],
                            connections: Default::default(),
                            uptime: None,
                            lock: None,
                            can_rename: false,
                            disk_full: false,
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
                            pattern: "example.com/news/*".into(),
                            from: "https://example.com/news/".into(),
                            limit: 10,
                            began: 1,
                            ended: Some(2),
                            updated: 2,
                            state: owc_control::CrawlState::Finished,
                            last_known: false,
                            ready_last_known: false,
                            reason: None,
                            captures: 1,
                            places: 0,
                            redirects: 0,
                            flagged: 0,
                            moved: None,
                            lost: false,
                            ready_captures: 1,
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
                                "timestamp": "2026-12-21T01:00:00Z",
                                "level": "WARN",
                                "message": "keeping site until holder confirms",
                                "site": "example.com",
                                "holder": "secret-holder-peer-id",
                                "reason": "connection timed out"
                            })
                            .to_string(),
                        },
                        LogEntry {
                            id: "2".into(),
                            line: json!({
                                "timestamp": "2026-12-21T01:00:01Z",
                                "level": "WARN",
                                "message": "fetch",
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
                                "timestamp": "2026-12-21T01:00:02Z",
                                "level": "WARN",
                                "message": "fetch",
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
                                "timestamp": "2026-12-21T01:00:03Z",
                                "level": "WARN",
                                "message": "fetch",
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
    assert_eq!(big_json["coverage"]["complete"], false);
    assert_eq!(big_json["coverage"]["handing_over"], 1);
    assert!(
        big_json["coverage"]["summary"]
            .as_str()
            .unwrap()
            .contains("still handing over")
    );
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

    let capped_limit = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT url FROM pages ORDER BY url",
                "max_rows": 3,
            }))),
        )
        .await
        .unwrap();
    assert_eq!(capped_limit.is_error, Some(false), "{capped_limit:?}");
    let capped_limit_json: Value = serde_json::from_str(&result_text(&capped_limit)).unwrap();
    assert_eq!(capped_limit_json["returned_rows"], 3);
    assert!(capped_limit_json["total_rows"].is_null());
    assert_eq!(capped_limit_json["truncated"], true);

    let _ = client.cancel().await;
    server_task.abort();
}

#[tokio::test]
async fn mcp_isolates_crawl_and_view_flags_across_all_four_combinations() {
    let dir = temp_data_dir();
    let cases: &[(&[&str], bool, bool)] = &[
        (&["--read-only"], false, false),
        (&["--no-views"], true, false),
        (&["--no-crawl"], false, true),
        (&[], true, true),
    ];

    for &(flags, allow_crawl, allow_views) in cases {
        let client = connect_mcp_flags(dir.path(), flags).await;
        let tools = client.list_all_tools().await.unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        assert!(names.contains(&"sql"), "flags={flags:?}: {names:?}");
        assert!(names.contains(&"status"), "flags={flags:?}: {names:?}");
        assert!(names.contains(&"visualize"), "flags={flags:?}: {names:?}");
        assert_eq!(
            names.contains(&"crawl"),
            allow_crawl,
            "flags={flags:?}: {names:?}"
        );
        assert_eq!(
            names.contains(&"save_view"),
            allow_views,
            "flags={flags:?}: {names:?}"
        );
        assert_eq!(
            names.contains(&"delete_view"),
            allow_views,
            "flags={flags:?}: {names:?}"
        );

        if allow_views {
            let save_tool = tools.iter().find(|t| t.name == "save_view").unwrap();
            assert_eq!(
                save_tool
                    .annotations
                    .as_ref()
                    .and_then(|a| a.destructive_hint),
                Some(true),
                "save_view must advertise destructive_hint = true"
            );
        }

        for (tool, arguments, allowed) in [
            (
                "crawl",
                json!({ "crawls": [{ "pattern": "example.com/*", "limit": 5 }] }),
                allow_crawl,
            ),
            (
                "save_view",
                json!({ "name": "ok_pages", "sql": "SELECT site FROM pages" }),
                allow_views,
            ),
            ("delete_view", json!({ "name": "ok_pages" }), allow_views),
        ] {
            let outcome = client
                .call_tool(CallToolRequestParams::new(tool).with_arguments(args_map(arguments)))
                .await;
            match outcome {
                Ok(result) => {
                    assert!(allowed, "flags={flags:?} {tool}: {result:?}");
                    assert!(
                        !result_text(&result).contains("disabled"),
                        "flags={flags:?} {tool}: {result:?}"
                    );
                }
                Err(ServiceError::McpError(error)) => {
                    assert!(!allowed, "flags={flags:?} {tool}: {error:?}");
                    assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
                }
                Err(error) => panic!("flags={flags:?} {tool}: {error:?}"),
            }
        }

        let _ = client.cancel().await;
    }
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

    let schema = client
        .read_resource(ReadResourceRequestParams::new(SCHEMA_RESOURCE_URI))
        .await
        .unwrap();
    let schema_text = serde_json::to_string(&schema.contents).unwrap();
    assert!(schema_text.contains("### `pages`"), "{schema_text}");

    let _ = client.cancel().await;
}

#[tokio::test]
async fn mcp_visualize_rejects_specs_it_cannot_draw_and_caps_samples() {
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
            if request.command == COMMAND_SQL {
                match request.sql.as_deref() {
                    Some("many_rows") => {
                        let rows = (1..=8)
                            .map(|n| {
                                vec![
                                    ControlValue::Text(format!("site-{n}.example")),
                                    ControlValue::Integer(n),
                                ]
                            })
                            .collect();
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["site".into(), "pages".into()],
                                rows,
                            }),
                        )
                        .await;
                        let _ =
                            write_frame(&mut stream, &Response::answer_done(QueryStatus::Local))
                                .await;
                    }
                    Some("below_zero") => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["at".into(), "change".into()],
                                rows: vec![
                                    vec![
                                        ControlValue::Text("2026-01-31".into()),
                                        ControlValue::Null,
                                    ],
                                    vec![
                                        ControlValue::Text("2026-02-28T10:00:00Z".into()),
                                        ControlValue::Float(-2.5),
                                    ],
                                ],
                            }),
                        )
                        .await;
                        let _ =
                            write_frame(&mut stream, &Response::answer_done(QueryStatus::Local))
                                .await;
                    }
                    Some("map_wrong_value") => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::answer(QueryAnswer {
                                columns: vec!["country".into(), "other".into()],
                                rows: vec![vec![
                                    ControlValue::Text("FI".into()),
                                    ControlValue::Integer(3),
                                ]],
                            }),
                        )
                        .await;
                        let _ =
                            write_frame(&mut stream, &Response::answer_done(QueryStatus::Local))
                                .await;
                    }
                    _ => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::error(ErrorCode::InvalidRequest, "syntax error"),
                        )
                        .await;
                    }
                }
            }
        }
    });

    let client = connect_mcp(dir.path(), true).await;

    for (case, args, expected_substr) in [
        (
            "unknown field",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "bars",
                "spec": {"label_column": "site", "value_column": "pages", "mark": "bar"}
            }),
            "mark",
        ),
        (
            "missing field",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "bars",
                "spec": {"label_column": "site"}
            }),
            "value_column",
        ),
        (
            "bars named by time",
            json!({
                "title": "Chart",
                "sql": "below_zero",
                "kind": "bars",
                "spec": {"label_column": "at", "value_column": "at"}
            }),
            "count_over_time",
        ),
        (
            "unknown period",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "count_over_time",
                "spec": {"time_column": "site", "period": "fortnight"}
            }),
            "fortnight",
        ),
        (
            "blank column",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "bars",
                "spec": {"label_column": " ", "value_column": "pages"}
            }),
            "label_column",
        ),
        (
            "column not in result",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "bars",
                "spec": {"label_column": "site", "value_column": "visits"}
            }),
            "visits",
        ),
        (
            "words where numbers belong",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "dots",
                "spec": {"x_column": "pages", "y_column": "site"}
            }),
            "site",
        ),
        (
            "words where times belong",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "count_over_time",
                "spec": {"time_column": "site"}
            }),
            "site",
        ),
        (
            "years where times belong",
            json!({
                "title": "Chart",
                "sql": "many_rows",
                "kind": "count_over_time",
                "spec": {"time_column": "pages"}
            }),
            "pages",
        ),
        (
            "below zero",
            json!({
                "title": "Chart",
                "sql": "below_zero",
                "kind": "bars",
                "spec": {"label_column": "change", "value_column": "change"}
            }),
            "change",
        ),
        (
            "map missing country_column",
            json!({
                "title": "No country",
                "sql": "many_rows",
                "kind": "map",
                "spec": {"value_column": "pages"}
            }),
            "country_column",
        ),
        (
            "map missing value_column",
            json!({
                "title": "No value",
                "sql": "many_rows",
                "kind": "map",
                "spec": {"country_column": "country"}
            }),
            "value_column",
        ),
        (
            "map mismatched value_column after sql",
            json!({
                "title": "Mismatched value",
                "sql": "map_wrong_value",
                "kind": "map",
                "spec": {"country_column": "country", "value_column": "pages"}
            }),
            "pages",
        ),
        (
            "empty title",
            json!({
                "title": "   ",
                "sql": "many_rows",
                "kind": "table"
            }),
            "title",
        ),
        (
            "overlong title",
            json!({
                "title": "a".repeat(201),
                "sql": "many_rows",
                "kind": "table"
            }),
            "200",
        ),
        (
            "invalid kind",
            json!({
                "title": "Bad kind",
                "sql": "many_rows",
                "kind": "pie"
            }),
            "count_over_time",
        ),
    ] {
        let res = client
            .call_tool(CallToolRequestParams::new("visualize").with_arguments(args_map(args)))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true), "case={case}: {res:?}");
        let text = result_text(&res);
        assert!(text.contains(expected_substr), "case={case}: {text}");
    }

    for (kind, spec) in [
        (
            "value_over_time",
            json!({"time_column": "at", "value_column": "change", "unit": "£"}),
        ),
        (
            "count_over_time",
            json!({"time_column": "at", "period": "month"}),
        ),
        ("table", json!(null)),
    ] {
        let drawn = client
            .call_tool(
                CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                    "title": "Changes",
                    "sql": "below_zero",
                    "kind": kind,
                    "spec": spec
                }))),
            )
            .await
            .unwrap();
        assert_eq!(drawn.is_error, Some(false), "{kind}: {drawn:?}");
        let answer: Value = serde_json::from_str(&result_text(&drawn)).unwrap();
        assert_eq!(answer["kind"], kind);
        assert_eq!(
            answer["spec"],
            if spec.is_null() { json!({}) } else { spec }
        );
    }

    let unused = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Sites",
                "sql": "many_rows",
                "kind": "dots",
                "spec": {
                    "x_column": "pages",
                    "y_column": "pages",
                    "label_column": "",
                    "unit": "pages",
                    "period": "day"
                }
            }))),
        )
        .await
        .unwrap();
    assert_eq!(unused.is_error, Some(false), "{unused:?}");
    let unused_json: Value = serde_json::from_str(&result_text(&unused)).unwrap();
    assert_eq!(
        unused_json["spec"],
        json!({"x_column": "pages", "y_column": "pages"})
    );

    let capped = client
        .call_tool(
            CallToolRequestParams::new("visualize").with_arguments(args_map(json!({
                "title": "Eight rows",
                "sql": "many_rows",
                "kind": "table"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(capped.is_error, Some(false), "{capped:?}");
    let capped_json: Value = serde_json::from_str(&result_text(&capped)).unwrap();
    assert_eq!(capped_json["total_rows"], 8);
    assert_eq!(capped_json["sample_rows"].as_array().unwrap().len(), 5);

    let _ = client.cancel().await;
    server_task.abort();
}

#[tokio::test]
async fn mcp_views_schema_and_save_delete_flow() {
    let server = TestServer::start().await;
    let dir = temp_data_dir();
    let peer_path = peer_dir(dir.path());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let daemon_dir = peer_path.clone();
    let fetcher = paced_fetcher(&server);
    let daemon = tokio::spawn(async move {
        serve_with_options(daemon_dir, fetcher, checked(), async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait::peer_answers(&peer_path, &daemon).await;

    let client = connect_mcp(dir.path(), false).await;

    let initial_schema = client
        .read_resource(ReadResourceRequestParams::new(SCHEMA_RESOURCE_URI))
        .await
        .unwrap();
    let initial_text = serde_json::to_string(&initial_schema.contents).unwrap();
    assert!(
        initial_text.contains("No views are currently saved."),
        "{initial_text}"
    );

    let save_base = client
        .call_tool(
            CallToolRequestParams::new("save_view").with_arguments(args_map(json!({
                "name": "ok_pages",
                "sql": "SELECT site, url FROM pages WHERE last_attempt_http_status = 200",
                "description": "Latest HTTP 200 pages across the fleet.",
                "column_descriptions": {
                    "site": "Registrable site name"
                }
            }))),
        )
        .await
        .unwrap();
    assert_eq!(save_base.is_error, Some(false), "{save_base:?}");
    let base_json: Value = serde_json::from_str(&result_text(&save_base)).unwrap();
    assert_eq!(base_json["name"], "ok_pages");
    assert_eq!(base_json["qualified_name"], "views.ok_pages");
    assert_eq!(base_json["uses"], json!([]));
    assert_eq!(base_json["used_by"], json!([]));
    let base_cols = base_json["columns"].as_array().unwrap();
    assert_eq!(base_cols.len(), 2, "{base_json}");
    assert_eq!(base_cols[0]["name"], "site");
    assert_eq!(base_cols[0]["description"], "Registrable site name");
    assert_eq!(base_cols[1]["name"], "url");

    let refused_overwrite = client
        .call_tool(
            CallToolRequestParams::new("save_view").with_arguments(args_map(json!({
                "name": "ok_pages",
                "sql": "SELECT site, url FROM pages",
                "description": "Accidental overwrite without replace.",
            }))),
        )
        .await
        .unwrap();
    assert_eq!(
        refused_overwrite.is_error,
        Some(true),
        "{refused_overwrite:?}"
    );
    assert!(
        result_text(&refused_overwrite).contains("already exists"),
        "{}",
        result_text(&refused_overwrite)
    );

    let replaced = client
        .call_tool(
            CallToolRequestParams::new("save_view").with_arguments(args_map(json!({
                "name": "ok_pages",
                "sql": "SELECT site, url FROM pages WHERE last_attempt_http_status = 200",
                "description": "Latest HTTP 200 pages across the fleet.",
                "column_descriptions": {
                    "site": "Registrable site name"
                },
                "replace": true
            }))),
        )
        .await
        .unwrap();
    assert_eq!(replaced.is_error, Some(false), "{replaced:?}");

    let save_dep = client
        .call_tool(
            CallToolRequestParams::new("save_view").with_arguments(args_map(json!({
                "name": "site_counts",
                "sql": "SELECT site, count(*) AS total FROM views.ok_pages GROUP BY site",
                "description": "Count of OK pages per site.",
                "column_descriptions": {
                    "total": "Number of HTTP 200 pages"
                }
            }))),
        )
        .await
        .unwrap();
    assert_eq!(save_dep.is_error, Some(false), "{save_dep:?}");
    let dep_json: Value = serde_json::from_str(&result_text(&save_dep)).unwrap();
    assert_eq!(dep_json["uses"], json!(["ok_pages"]));

    let updated_schema = client
        .read_resource(ReadResourceRequestParams::new(SCHEMA_RESOURCE_URI))
        .await
        .unwrap();
    let updated_text = serde_json::to_string(&updated_schema.contents).unwrap();
    assert!(
        updated_text.contains("### views.ok_pages"),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("Latest HTTP 200 pages across the fleet."),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("Registrable site name"),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("Used by: `views.site_counts`"),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("### views.site_counts"),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("Uses: `views.ok_pages`"),
        "{updated_text}"
    );
    assert!(
        updated_text.contains("Number of HTTP 200 pages"),
        "{updated_text}"
    );

    let restricted_delete = client
        .call_tool(
            CallToolRequestParams::new("delete_view").with_arguments(args_map(json!({
                "name": "ok_pages"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(
        restricted_delete.is_error,
        Some(true),
        "{restricted_delete:?}"
    );
    let restricted_text = result_text(&restricted_delete);
    assert!(restricted_text.contains("site_counts"), "{restricted_text}");

    let cascade_delete = client
        .call_tool(
            CallToolRequestParams::new("delete_view").with_arguments(args_map(json!({
                "name": "ok_pages",
                "cascade": true
            }))),
        )
        .await
        .unwrap();
    assert_eq!(cascade_delete.is_error, Some(false), "{cascade_delete:?}");
    let deleted_json: Value = serde_json::from_str(&result_text(&cascade_delete)).unwrap();
    let deleted = deleted_json["deleted"].as_array().unwrap();
    assert!(deleted.contains(&json!("ok_pages")), "{deleted_json}");
    assert!(deleted.contains(&json!("site_counts")), "{deleted_json}");

    let final_schema = client
        .read_resource(ReadResourceRequestParams::new(SCHEMA_RESOURCE_URI))
        .await
        .unwrap();
    let final_text = serde_json::to_string(&final_schema.contents).unwrap();
    assert!(
        final_text.contains("No views are currently saved."),
        "{final_text}"
    );

    let _ = client.cancel().await;
    let _ = shutdown_tx.send(());
    let _ = daemon.await;
}

#[tokio::test]
async fn all_five_lock_reasons_match_across_cli_and_mcp_without_raw_errors() {
    use owc_control::{
        BrowserCheck, COMMAND_CRAWL, COMMAND_LOGS, COMMAND_QUERY, COMMAND_SQL, COMMAND_STATUS,
        ControlListener, ErrorCode, PeerLock, RecentLogs, StatusInfo, peer_dir,
        protocol::COMMAND_LIST_CRAWLS,
    };
    use std::sync::{Arc, Mutex};

    let root = tempfile::tempdir_in("/tmp").unwrap();
    let data = peer_dir(root.path());
    std::fs::create_dir(&data).unwrap();
    Network::new(None).unwrap().initialise(&data).unwrap();
    let listener = ControlListener::bind(&data).unwrap();

    let cases = [
        PeerLock::no_internet(),
        PeerLock::sandbox_blocked(),
        PeerLock::wrong_clock(Some("This computer's clock is 2 hours ahead.".into())),
        PeerLock::removed_from_network(),
        PeerLock::browser_broken(),
    ];

    let active_lock: Arc<Mutex<PeerLock>> = Arc::new(Mutex::new(cases[0].clone()));
    let server_lock = Arc::clone(&active_lock);
    let server = tokio::spawn(async move {
        loop {
            let Ok(mut stream) = listener.accept().await else {
                break;
            };
            let lock = server_lock.lock().unwrap().clone();
            tokio::spawn(async move {
                let Ok(Some(req)) = read_frame::<_, Request>(&mut stream).await else {
                    return;
                };
                match req.command {
                    COMMAND_STATUS => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::status(StatusInfo {
                                peer_id: "peer-1".into(),
                                protocol_version: PROTOCOL_VERSION,
                                active_crawls: 0,
                                pid: None,
                                network_id: "net-1".into(),
                                name: Some("test-net".into()),
                                contribution: Default::default(),
                                neighbours: BTreeMap::new(),
                                sql: None,
                                fleet_id: "fleet-1".into(),
                                fleet_ids: BTreeMap::new(),
                                removed: Vec::new(),
                                board_peers: 1,
                                contacts: None,
                                chunks: Default::default(),
                                fetch_memory: None,
                                browser: Some(BrowserCheck {
                                    version: "145.0".into(),
                                    page: None,
                                    browser: None,
                                    problem: None,
                                    checked_at: Some(1_800_000_000),
                                    sandbox_blocked: lock.reason
                                        == owc_control::LockReason::SandboxBlocked,
                                    allow_no_sandbox: false,
                                    clock_problem: (lock.reason
                                        == owc_control::LockReason::WrongClock)
                                        .then(|| lock.refusal()),
                                    clock_difference: None,
                                    lock: Some(lock.clone()),
                                }),
                                software_version: Some(env!("CARGO_PKG_VERSION").into()),
                                solo: Some(false),
                                moving: None,
                                damaged_files: vec![],
                                connections: Default::default(),
                                uptime: None,
                                lock: Some(lock),
                                can_rename: false,
                                disk_full: false,
                            }),
                        )
                        .await;
                    }
                    COMMAND_SQL | COMMAND_QUERY | COMMAND_CRAWL => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::error(ErrorCode::Incomplete, lock.refusal()),
                        )
                        .await;
                    }
                    COMMAND_LIST_CRAWLS => {
                        let _ = write_frame(&mut stream, &Response::crawls(Vec::new())).await;
                    }
                    COMMAND_LOGS => {
                        let _ = write_frame(
                            &mut stream,
                            &Response::logs(RecentLogs {
                                peer_id: "peer-1".into(),
                                entries: vec![
                                    LogEntry {
                                        id: "1".into(),
                                        line: json!({
                                            "timestamp": "2026-12-27T08:00:00Z",
                                            "level": "WARN",
                                            "message": "browser check failed",
                                            "problem": lock.refusal(),
                                            "detail": "no check page rendered: https://www.wikipedia.org/: net::ERR_TUNNEL_CONNECTION_FAILED; status 503; FATAL:zygote_host_impl_linux",
                                            "reason": format!("{:?}", lock.reason),
                                        })
                                        .to_string(),
                                    },
                                    LogEntry {
                                        id: "2".into(),
                                        line: json!({
                                            "timestamp": "2026-12-27T08:00:05Z",
                                            "level": "WARN",
                                            "message": "internet check failed",
                                            "detail": "https://detectportal.firefox.com/success.txt: net::ERR_NAME_NOT_RESOLVED",
                                        })
                                        .to_string(),
                                    },
                                ],
                            }),
                        )
                        .await;
                    }
                    _ => {}
                }
            });
        }
    });

    let client = connect_mcp(root.path(), false).await;

    for lock in &cases {
        *active_lock.lock().unwrap() = lock.clone();
        let expected = lock.refusal();

        for cli_args in [
            &["sql", "SELECT 1"][..],
            &["query", "example.test"][..],
            &["crawl", "example.test/*", "--limit", "1"][..],
        ] {
            let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_owc"))
                .arg("--data")
                .arg(root.path())
                .args(cli_args)
                .output()
                .await
                .unwrap();
            assert!(!output.status.success(), "{lock:?} {cli_args:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                stderr.trim(),
                format!("owc: {expected}"),
                "{lock:?} {cli_args:?}"
            );
            assert!(stderr.contains(&lock.title), "{stderr}");
            assert!(stderr.contains(&lock.advice), "{stderr}");
            assert!(!stderr.contains("ERR_"), "{stderr}");
        }

        let mcp_sql = client
            .call_tool(
                CallToolRequestParams::new("sql")
                    .with_arguments(args_map(json!({ "query": "SELECT 1" }))),
            )
            .await
            .unwrap();
        assert_eq!(mcp_sql.is_error, Some(true));
        assert_eq!(result_text(&mcp_sql), expected);

        let mcp_crawl = client
            .call_tool(
                CallToolRequestParams::new("crawl").with_arguments(args_map(json!({
                    "crawls": [{ "pattern": "example.test/*", "limit": 1 }]
                }))),
            )
            .await
            .unwrap();
        assert_eq!(mcp_crawl.is_error, Some(true));
        let crawl_json: Value = serde_json::from_str(&result_text(&mcp_crawl)).unwrap();
        assert_eq!(crawl_json["crawls"][0]["error"], expected);

        let mcp_status = client
            .call_tool(CallToolRequestParams::new("status").with_arguments(args_map(json!({}))))
            .await
            .unwrap();
        assert_eq!(mcp_status.is_error, Some(false));
        let status_text = result_text(&mcp_status);
        let status_json: Value = serde_json::from_str(&status_text).unwrap();
        assert_eq!(status_json["network"]["complete"], false);
        assert_eq!(status_json["network"]["lock"]["title"], lock.title);
        assert_eq!(status_json["network"]["lock"]["advice"], lock.advice);
        assert_eq!(status_json["recent_problems"].as_array().unwrap().len(), 2);
        assert_eq!(status_json["recent_problems"][0]["problem"], expected);
        assert!(status_json["recent_problems"][1].get("problem").is_none());
        assert!(!status_text.contains("ERR_"), "{status_text}");
        assert!(!status_text.contains("503"), "{status_text}");
        assert!(!status_text.contains("zygote"), "{status_text}");
        assert!(
            !status_text.contains("no check page rendered"),
            "{status_text}"
        );

        if lock.reason == owc_control::LockReason::WrongClock {
            assert!(expected.contains("time zone"), "{expected}");
        }
    }

    let _ = client.cancel().await;
    server.abort();
}

#[tokio::test]
async fn live_mcp_status_returns_removed_lock_without_not_in_this_fleet_error() {
    let run_cli = async |args: &[&str]| {
        Command::new(owc_bin())
            .env("OWC_DIRECT_ONLY", "1")
            .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
            .args(args)
            .output()
            .await
            .unwrap()
    };
    let host_dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let host_data = host_dir.path().to_str().unwrap();
    let created = run_cli(&[
        "--data",
        host_data,
        "network",
        "create",
        "--name",
        "MCP Removal Lab",
        "--yes",
    ])
    .await;
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let invite_path = host_dir.path().join("fleet.invite");
    assert!(
        run_cli(&[
            "--data",
            host_data,
            "fleet",
            "invite",
            invite_path.to_str().unwrap(),
        ])
        .await
        .status
        .success()
    );
    let ticket = std::fs::read(&invite_path).unwrap();

    let member_dir = tempfile::Builder::new()
        .prefix("owc")
        .tempdir_in("/tmp")
        .unwrap();
    let member_data = member_dir.path().to_str().unwrap();
    let mut join = Command::new(owc_bin())
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_CHECK_PAGES", check_page::check_page())
        .args(["--data", member_data, "join", "--stdin", "--yes"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut join.stdin.take().unwrap(), &ticket)
        .await
        .unwrap();
    let joined = join.wait_with_output().await.unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );

    let host_peer = peer_dir(host_dir.path());
    let member_peer = peer_dir(member_dir.path());
    let member_id = owc_control::Client::connect(&member_peer)
        .await
        .unwrap()
        .status()
        .await
        .unwrap()
        .peer_id;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(client) = owc_control::Client::connect(&host_peer).await
            && let Ok(status) = client.status().await
            && status.neighbours.contains_key(&member_id)
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(
        run_cli(&["--data", host_data, "fleet", "remove", &member_id])
            .await
            .status
            .success()
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(client) = owc_control::Client::connect(&member_peer).await
            && let Ok(status) = client.status().await
            && status
                .effective_lock()
                .is_some_and(|lock| lock.reason == owc_control::LockReason::RemovedFromNetwork)
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let mcp = connect_mcp_flags(member_dir.path(), &[]).await;
    let status = mcp
        .call_tool(CallToolRequestParams::new("status").with_arguments(args_map(json!({}))))
        .await
        .unwrap();
    assert_ne!(
        status.is_error,
        Some(true),
        "MCP status failed: {}",
        result_text(&status)
    );
    let payload: Value = serde_json::from_str(&result_text(&status)).unwrap();
    assert_eq!(payload["network"]["complete"], false);
    assert_eq!(payload["network"]["lock"]["reason"], "removedFromNetwork");
    assert_eq!(
        payload["network"]["lock"]["title"],
        "Removed from the network"
    );
    assert_eq!(
        payload["network"]["lock"]["advice"],
        "Join again or start afresh."
    );
    assert_eq!(payload["crawls"], json!([]));
    assert_eq!(payload["total_crawls"], 0);

    let _ = mcp.cancel().await;
    let _ = run_cli(&["--data", member_data, "peer", "stop"]).await;
    let _ = run_cli(&["--data", host_data, "peer", "stop"]).await;
}
