#[allow(dead_code)]
#[path = "../../test_server.rs"]
mod test_server;
#[allow(dead_code)]
mod wait;

use std::path::Path;
use std::time::Duration;

use owc::daemon::serve;
use owc::network::{Network, Protection};
use owc_control::peer_dir;
use owc_fetcher::{Fetcher, Limits, Pace};
use owc_parse::{ParseLimits, ParseProgram};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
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
    assert!(instructions.contains("### `pages`"), "{instructions}");
    assert!(instructions.contains("### `captures`"), "{instructions}");
    assert!(!instructions.contains("Client::sql"), "{instructions}");

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(names.contains(&"sql"), "{names:?}");
    assert!(names.contains(&"crawl"), "{names:?}");
    assert!(names.contains(&"status"), "{names:?}");

    let crawl_res = client
        .call_tool(
            CallToolRequestParams::new("crawl").with_arguments(args_map(json!({
                "pattern": pattern_for(&server, "*.small.co.uk/*"),
                "name": "smoke",
                "limit": 5,
            }))),
        )
        .await
        .unwrap();
    assert_eq!(crawl_res.is_error, Some(false), "{crawl_res:?}");
    let crawl_json: Value = serde_json::from_str(&result_text(&crawl_res)).unwrap();
    assert!(
        matches!(crawl_json["state"].as_str(), Some("started" | "finished")),
        "{crawl_json}"
    );

    wait::until("mcp crawl to finish and index", || async {
        let res = client
            .call_tool(
                CallToolRequestParams::new("status")
                    .with_arguments(args_map(json!({ "crawl": "small.co.uk/smoke" }))),
            )
            .await
            .unwrap();
        if res.is_error == Some(true) {
            return None;
        }
        let body: Value = serde_json::from_str(&result_text(&res)).unwrap();
        let crawl = &body["crawls"][0];
        let done = matches!(crawl["state"].as_str(), Some("Finished" | "LimitReached"));
        let ready = crawl["ready_captures"].as_u64().unwrap_or(0);
        let awaiting = crawl["awaiting_indexing"].as_u64().unwrap_or(1);
        (done && ready > 0 && awaiting == 0).then_some(())
    })
    .await;

    let overview = client
        .call_tool(CallToolRequestParams::new("status").with_arguments(Map::new()))
        .await
        .unwrap();
    assert_eq!(overview.is_error, Some(false), "{overview:?}");
    let overview_json: Value = serde_json::from_str(&result_text(&overview)).unwrap();
    assert!(
        overview_json["network"]["active_crawls"].is_u64(),
        "{overview_json}"
    );
    assert!(overview_json.get("peer").is_none(), "{overview_json}");
    assert!(
        overview_json["crawls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["key"] == "small.co.uk/smoke"),
        "{overview_json}"
    );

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
    assert_eq!(sql_json["coverage"]["kind"], "holders");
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

    let bad = client
        .call_tool(
            CallToolRequestParams::new("sql").with_arguments(args_map(json!({
                "query": "SELECT * FROM no_such_table",
            }))),
        )
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true), "{bad:?}");

    let _ = client.cancel().await;
    let _ = shutdown_tx.send(());
    let _ = daemon.await;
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
