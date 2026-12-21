use std::path::{Path, PathBuf};
use std::time::Instant;

use owc_control::{
    Client, ClientError, CrawlArgs, CrawlStatus, MAX_LOG_ENTRIES, QueryStatus, StartedCrawl, Value,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{Map, json};

use crate::format::{crawl_summary, parse_crawl_request, start_command_hint};

pub const SCHEMA_MD: &str = include_str!("../../../docs/schema.md");
pub const DEFAULT_MAX_ROWS: usize = 200;
pub const MAX_ROWS_LIMIT: usize = 1_000;
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const DEFAULT_LOG_LIMIT: u16 = 50;
const RECENT_EVENTS_LIMIT: usize = 15;

pub fn schema_tables() -> &'static str {
    SCHEMA_MD
        .find("## Reading the tables")
        .map(|index| &SCHEMA_MD[index..])
        .unwrap_or(SCHEMA_MD)
}

pub fn instructions() -> String {
    let schema = schema_tables();
    format!(
        "You are connected to Open Web Corpus (OWC) through its MCP tools (`sql`, `status`, and when enabled `crawl`).\n\
        Rules:\n\
        - Limit SQL queries by `site` (for example `WHERE site = 'wikipedia.org'`) whenever the question is about specific sites so the query stays fast and narrow.\n\
        - Report completeness from `sql` coverage (how many peers answered out of expected, ready vs archived captures, missing sites, and any awaiting indexing). Never present incomplete coverage or an uncollected site as 'no matches'.\n\
        - Never mention internal holder peer IDs or who holds data; users care about the data, its freshness and completeness.\n\
        - Use `pages` for the latest unflagged capture of each URL and `captures` for full history including failed or flagged fetches.\n\
        - `crawl` starts collection in the background and returns once saved; use `status` to inspect ongoing crawls and recent errors.\n\n\
        {schema}"
    )
}

fn client_error(error: ClientError, data_flag: Option<&Path>) -> String {
    match error {
        ClientError::NotRunning(path) => {
            let hint = start_command_hint(data_flag);
            format!(
                "peer is not running ({}); start it with `{hint}`",
                path.display()
            )
        }
        other => other.to_string(),
    }
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

fn tool_json(value: serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

fn value_to_json(value: Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Integer(number) => json!(number),
        Value::Float(number) => json!(number),
        Value::Boolean(truth) => json!(truth),
        Value::Text(text) => json!(text),
    }
}

fn coverage_summary(status: &QueryStatus) -> String {
    match status {
        QueryStatus::Local => "No collection data read.".to_owned(),
        QueryStatus::Holders {
            answered,
            missing,
            captures,
            expected,
            ..
        } => {
            let mut text = format!("{answered} of {expected} peers answered. ");
            if !missing.is_empty() {
                text.push_str(&format!("Missing sites: {}. ", missing.join(", ")));
            }
            if captures.archived == 0 {
                text.push_str("No archived captures covered.");
            } else {
                text.push_str(&captures.to_string());
            }
            text
        }
    }
}

fn coverage_to_json(status: &QueryStatus) -> serde_json::Value {
    match status {
        QueryStatus::Local => json!({
            "kind": "local",
            "summary": coverage_summary(status),
        }),
        QueryStatus::Holders {
            answered,
            missing,
            captures,
            expected,
            ..
        } => json!({
            "kind": "holders",
            "summary": coverage_summary(status),
            "answered": answered,
            "expected": expected,
            "missing_sites": missing,
            "ready_captures": captures.ready,
            "archived_captures": captures.archived,
            "awaiting_indexing": captures.archived.saturating_sub(captures.ready),
        }),
    }
}

fn crawl_status_to_json(status: &CrawlStatus) -> serde_json::Value {
    json!({
        "site": status.site,
        "name": status.name,
        "key": format!("{}/{}", status.site, status.name),
        "pattern": status.pattern,
        "from": status.from,
        "limit": status.limit,
        "began": status.began,
        "ended": status.ended,
        "updated": status.updated,
        "state": status.state,
        "partial": status.partial,
        "captures": status.captures,
        "over_limit": status.over_limit,
        "ready_captures": status.ready_captures,
        "awaiting_indexing": status.awaiting_indexing,
    })
}

fn is_error_event(fields: &Map<String, serde_json::Value>) -> bool {
    if fields.contains_key("error") || fields.contains_key("problem") {
        return true;
    }
    if let Some(what) = fields.get("what").and_then(serde_json::Value::as_str)
        && (what.contains("fail") || what.contains("error") || what.contains("refus"))
    {
        return true;
    }
    matches!(
        fields.get("outcome").and_then(serde_json::Value::as_str),
        Some("failed" | "error" | "refused" | "cancelled")
    )
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SqlParams {
    #[schemars(description = "Read-only SQL query to run over the OWC corpus tables.")]
    query: String,
    #[schemars(
        description = "Maximum number of rows to return (default 200, max 1000). Output is also capped at 256 KiB."
    )]
    max_rows: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CrawlParams {
    #[schemars(
        description = "Address pattern to crawl, such as 'example.com/docs/*' or 'https://example.com/'."
    )]
    pattern: String,
    #[schemars(description = "Optional name for this crawl.")]
    name: Option<String>,
    #[schemars(
        description = "Optional starting page URL if different from the pattern's own start."
    )]
    from: Option<String>,
    #[schemars(description = "Maximum number of pages to capture (1 to 1,000,000).")]
    limit: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct StatusParams {
    #[schemars(
        description = "Optional saved crawl key in 'site/name' form to inspect one specific crawl in detail."
    )]
    crawl: Option<String>,
    #[schemars(
        description = "How many recent peer log entries to scan for errors (default 50, max 250)."
    )]
    log_limit: Option<u16>,
}

#[derive(Clone)]
pub struct OwcMcp {
    peer_dir: PathBuf,
    data_flag: Option<PathBuf>,
    read_only: bool,
    tool_router: ToolRouter<Self>,
}

impl OwcMcp {
    pub fn new(peer_dir: PathBuf, data_flag: Option<PathBuf>, read_only: bool) -> Self {
        let mut tool_router = Self::tool_router();
        if read_only {
            tool_router.disable_route("crawl");
        }
        Self {
            peer_dir,
            data_flag,
            read_only,
            tool_router,
        }
    }

    async fn connect(&self) -> Result<Client, String> {
        Client::connect(&self.peer_dir)
            .await
            .map_err(|error| client_error(error, self.data_flag.as_deref()))
    }
}

#[tool_router]
impl OwcMcp {
    #[tool(
        name = "sql",
        description = "Run a read-only SQL query over OWC tables (hosts, pages, captures, documents, links, dom, json, csv). Returns rows and peer/capture coverage metadata."
    )]
    async fn sql(&self, Parameters(params): Parameters<SqlParams>) -> CallToolResult {
        let row_cap = params
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, MAX_ROWS_LIMIT);
        let client = match self.connect().await {
            Ok(client) => client,
            Err(error) => return tool_error(error),
        };
        let started = Instant::now();
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut buffered_bytes = 0usize;
        let mut total_rows = 0usize;
        let mut truncated = false;

        let status = match client
            .sql(params.query, |part| {
                columns = part.columns;
                for row in part.rows {
                    total_rows += 1;
                    if truncated {
                        continue;
                    }
                    if rows.len() >= row_cap {
                        truncated = true;
                        continue;
                    }
                    let json_row: Vec<serde_json::Value> =
                        row.into_iter().map(value_to_json).collect();
                    let row_bytes = serde_json::to_string(&json_row)
                        .map(|text| text.len())
                        .unwrap_or(0);
                    if !rows.is_empty()
                        && buffered_bytes.saturating_add(row_bytes) > MAX_OUTPUT_BYTES
                    {
                        truncated = true;
                        continue;
                    }
                    buffered_bytes = buffered_bytes.saturating_add(row_bytes);
                    rows.push(json_row);
                }
            })
            .await
        {
            Ok(status) => status,
            Err(error) => {
                rows.clear();
                return tool_error(client_error(error, self.data_flag.as_deref()));
            }
        };

        tool_json(json!({
            "columns": columns,
            "rows": rows,
            "returned_rows": rows.len(),
            "total_rows": total_rows,
            "truncated": truncated,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "coverage": coverage_to_json(&status),
        }))
    }

    #[tool(
        name = "crawl",
        description = "Start a crawl of a public URL pattern on the connected peer. Returns once saved and continues collecting in the background; check progress with status."
    )]
    async fn crawl(&self, Parameters(params): Parameters<CrawlParams>) -> CallToolResult {
        if self.read_only {
            return tool_error("crawl is disabled in read-only mode");
        }
        let args = CrawlArgs {
            name: params.name,
            pattern: params.pattern,
            from: params.from,
            limit: params.limit,
        };
        if let Err(error) = parse_crawl_request(&args) {
            return tool_error(error);
        }
        let client = match self.connect().await {
            Ok(client) => client,
            Err(error) => return tool_error(error),
        };
        match client.start_crawl(args).await {
            Ok(StartedCrawl::Saved(message)) => tool_json(json!({
                "state": "started",
                "message": message,
            })),
            Ok(StartedCrawl::Finished(report)) => tool_json(json!({
                "state": if report.existing { "existing" } else { "finished" },
                "pattern": report.pattern,
                "captured": report.captured,
                "capped": report.capped,
                "existing": report.existing,
                "message": crawl_summary(&report),
            })),
            Err(error) => tool_error(client_error(error, self.data_flag.as_deref())),
        }
    }

    #[tool(
        name = "status",
        description = "Inspect the connected peer's status, ongoing and saved crawls, and recent errors from peer logs. Pass crawl ('site/name') to inspect one specific saved crawl."
    )]
    async fn status(&self, Parameters(params): Parameters<StatusParams>) -> CallToolResult {
        let info = match self.connect().await {
            Ok(client) => match client.status().await {
                Ok(info) => info,
                Err(error) => return tool_error(client_error(error, self.data_flag.as_deref())),
            },
            Err(error) => return tool_error(error),
        };

        let mut crawl_rows = Vec::new();
        if let Some(key) = params.crawl {
            let client = match self.connect().await {
                Ok(client) => client,
                Err(error) => return tool_error(error),
            };
            match client.crawl_status(key).await {
                Ok(status) => crawl_rows.push(crawl_status_to_json(&status)),
                Err(error) => return tool_error(client_error(error, self.data_flag.as_deref())),
            }
        } else {
            let client = match self.connect().await {
                Ok(client) => client,
                Err(error) => return tool_error(error),
            };
            let entries = match client.list_crawls().await {
                Ok(entries) => entries,
                Err(error) => return tool_error(client_error(error, self.data_flag.as_deref())),
            };
            for entry in entries {
                let key = format!("{}/{}", entry.site, entry.name);
                let detail = match self.connect().await {
                    Ok(c) => c.crawl_status(key.clone()).await.ok(),
                    Err(_) => None,
                };
                let row = match detail {
                    Some(status) => crawl_status_to_json(&status),
                    None => json!({
                        "site": entry.site,
                        "name": entry.name,
                        "key": key,
                        "pattern": entry.pattern,
                        "from": entry.from,
                        "limit": entry.limit,
                        "began": entry.began,
                    }),
                };
                crawl_rows.push(row);
            }
        }

        let log_limit = params
            .log_limit
            .unwrap_or(DEFAULT_LOG_LIMIT)
            .clamp(1, MAX_LOG_ENTRIES);
        let logs = match self.connect().await {
            Ok(client) => client.logs(log_limit).await.ok(),
            Err(_) => None,
        };
        let mut recent_errors = Vec::new();
        let mut recent_events = Vec::new();
        if let Some(logs) = logs {
            for entry in logs.entries {
                if let Ok(fields) =
                    serde_json::from_str::<Map<String, serde_json::Value>>(&entry.line)
                {
                    let value = serde_json::Value::Object(fields.clone());
                    if is_error_event(&fields) {
                        recent_errors.push(value.clone());
                    }
                    if recent_events.len() < RECENT_EVENTS_LIMIT {
                        recent_events.push(value);
                    }
                }
            }
        }

        tool_json(json!({
            "network": {
                "name": info.name,
                "active_crawls": info.active_crawls,
                "neighbours": info.neighbours.len(),
                "known_peers": info.fleet_ids.len(),
            },
            "crawls": crawl_rows,
            "recent_errors": recent_errors,
            "recent_events": recent_events,
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for OwcMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("owc", env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions())
    }
}

pub async fn serve_stdio(
    peer_dir: PathBuf,
    data_flag: Option<PathBuf>,
    read_only: bool,
) -> Result<(), String> {
    let service = OwcMcp::new(peer_dir, data_flag, read_only)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| format!("starting MCP server: {error}"))?;
    service
        .waiting()
        .await
        .map_err(|error| format!("MCP server stopped with error: {error}"))?;
    Ok(())
}
