#[allow(dead_code)]
mod check_page;
#[allow(dead_code)]
mod wait;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use owc::daemon::{DaemonOptions, serve_with_options};
use owc::network::{Network, Protection};
use owc_control::{Client, CrawlArgs, Value};
use owc_fetcher::{AddressCheck, Fetcher, Limits, Pace, SystemLookup};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

struct AllowLoopback;

impl AddressCheck for AllowLoopback {
    fn allows(&self, address: SocketAddr) -> bool {
        address.ip().is_loopback()
    }
}

struct Reply {
    status: &'static str,
    content_type: &'static str,
    headers: Vec<(String, String)>,
    body: String,
}

type Handler = Arc<dyn Fn(&str, usize) -> Reply + Send + Sync>;

struct LocalServer {
    addr: SocketAddr,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

impl LocalServer {
    async fn start(handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(HashMap::new()));
        let hits_loop = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                let hits = Arc::clone(&hits_loop);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let text = String::from_utf8_lossy(&buf[..n]);
                    let first = text.split("\r\n").next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let count = {
                        let mut guard = hits.lock().await;
                        let entry = guard.entry(path.clone()).or_insert(0);
                        *entry += 1;
                        *entry
                    };
                    let reply = handler(&path, count);
                    let mut response = format!(
                        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        reply.status,
                        reply.content_type,
                        reply.body.len()
                    );
                    for (name, value) in reply.headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.write_all(reply.body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { addr, hits }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn pattern(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn hit_count(&self, path: &str) -> usize {
        self.hits.lock().await.get(path).copied().unwrap_or(0)
    }
}

fn fast_fetcher() -> Fetcher<SystemLookup, AllowLoopback> {
    Fetcher::with(
        SystemLookup,
        AllowLoopback,
        Limits::default(),
        Pace {
            interval: Duration::ZERO,
            longest_wait: Duration::from_secs(2),
        },
    )
}

fn checked_options() -> DaemonOptions {
    DaemonOptions {
        browsers: Some(check_page::browsers()),
        ..DaemonOptions::default()
    }
}

fn temp_peer_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("owcb")
        .tempdir_in("/tmp")
        .unwrap()
}

struct RunningPeer {
    dir: tempfile::TempDir,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<(), String>>,
}

impl RunningPeer {
    async fn start_new(protection: Protection) -> Self {
        let dir = temp_peer_dir();
        Network::create(None, protection)
            .unwrap()
            .initialise(dir.path())
            .unwrap();
        Self::spawn(dir).await
    }

    async fn join(invitation: &str) -> Self {
        let dir = temp_peer_dir();
        Network::join(invitation)
            .unwrap()
            .network
            .initialise(dir.path())
            .unwrap();
        Self::spawn(dir).await
    }

    async fn spawn(dir: tempfile::TempDir) -> Self {
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let data = dir.path().to_path_buf();
        let task = tokio::spawn(async move {
            serve_with_options(data, fast_fetcher(), checked_options(), async {
                let _ = shutdown_rx.await;
            })
            .await
        });
        wait::peer_answers(dir.path(), &task).await;
        wait::complete(dir.path()).await;
        Self {
            dir,
            shutdown: Some(shutdown_tx),
            task,
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.task.await.unwrap().unwrap();
    }
}

async fn sql_rows(data: &Path, query: &str) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    Client::connect(data)
        .await
        .unwrap()
        .sql(query.to_owned(), |batch| rows.extend(batch.rows))
        .await
        .unwrap();
    rows
}

async fn wait_for_sql_count(data: &Path, query: &str, expected: i64) {
    wait::until("SQL rows to be indexed", || async {
        let rows = sql_rows(data, query).await;
        match rows.first().and_then(|row| row.first()) {
            Some(Value::Integer(count)) if *count >= expected => Some(()),
            _ => None,
        }
    })
    .await;
}

fn spa_server_handler() -> Handler {
    Arc::new(|path, _| {
        match path {
        "/" => Reply {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: r#"<!doctype html>
<html>
<head><title>OWC SPA Home</title></head>
<body>
  <div id="app"></div>
  <script>
    class ShadowCard extends HTMLElement {
      connectedCallback() {
        const root = this.attachShadow({ mode: 'open' });
        root.innerHTML = '<section><h2>Shadow Component Heading</h2><p>Visible text rendered inside open shadow DOM.</p></section>';
      }
    }
    customElements.define('shadow-card', ShadowCard);
    fetch('/api/home.json')
      .then(r => r.json())
      .then(data => {
        document.getElementById('app').innerHTML =
          '<h1>Rendered SPA Home</h1><p>' + data.summary + '</p><a href="/detail">Read detail page</a><shadow-card></shadow-card>';
      });
  </script>
</body>
</html>"#
                .to_owned(),
        },
        "/api/home.json" => Reply {
            status: "200 OK",
            content_type: "application/json",
            headers: Vec::new(),
            body: r#"{"summary":"Client fetched archive catalogue loaded dynamically."}"#.to_owned(),
        },
        "/detail" => Reply {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: r#"<!doctype html>
<html>
<head><title>OWC SPA Detail</title></head>
<body>
  <div id="app"></div>
  <script>
    fetch('/api/detail.json')
      .then(r => r.json())
      .then(data => {
        document.getElementById('app').innerHTML =
          '<h1>Rendered Detail Article</h1><p>' + data.body + '</p>';
      });
  </script>
</body>
</html>"#
                .to_owned(),
        },
        "/api/detail.json" => Reply {
            status: "200 OK",
            content_type: "application/json",
            headers: Vec::new(),
            body: r#"{"body":"Subpage reached by following a link rendered in JavaScript."}"#
                .to_owned(),
        },
        _ => Reply {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "not found".to_owned(),
        },
    }
    })
}

#[tokio::test]
async fn spa_crawl_archives_rendered_html_follows_links_and_serves_sql() {
    let server = LocalServer::start(spa_server_handler()).await;
    let peer = RunningPeer::start_new(Protection::default()).await;

    let report = Client::connect(peer.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: server.pattern("/*"),
                from: Some(server.url("/")),
                limit: Some(5),
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(report.captured, 2);

    wait_for_sql_count(peer.path(), "SELECT count(*) FROM captures", 2).await;

    let captures = sql_rows(
        peer.path(),
        "SELECT url, fetch_method, fetch_browser, flagged FROM captures ORDER BY url",
    )
    .await;
    assert_eq!(captures.len(), 2, "{captures:?}");
    for row in &captures {
        assert_eq!(row[1], Value::Text("browser".to_owned()), "{row:?}");
        assert!(
            matches!(&row[2], Value::Text(browser) if browser.starts_with("HeadlessChrome/")),
            "{row:?}"
        );
        assert_eq!(row[3], Value::Boolean(false), "{row:?}");
    }

    let page_methods = sql_rows(
        peer.path(),
        "SELECT url, fetch_method, fetch_browser FROM pages ORDER BY url",
    )
    .await;
    assert_eq!(page_methods.len(), 2, "{page_methods:?}");
    for row in &page_methods {
        assert_eq!(row[1], Value::Text("browser".to_owned()), "{row:?}");
        assert!(
            matches!(&row[2], Value::Text(browser) if browser.starts_with("HeadlessChrome/")),
            "{row:?}"
        );
    }

    let pages = sql_rows(
        peer.path(),
        "SELECT p.url, d.text FROM pages p JOIN documents d USING (capture_id) ORDER BY p.url",
    )
    .await;
    assert_eq!(pages.len(), 2, "{pages:?}");
    let home_doc = match &pages[0][1] {
        Value::Text(text) => text.as_str(),
        other => panic!("unexpected document value: {other:?}"),
    };
    assert!(home_doc.contains("Rendered SPA Home"), "{home_doc}");
    assert!(
        home_doc.contains("Client fetched archive catalogue loaded dynamically."),
        "{home_doc}"
    );
    assert!(
        home_doc.contains("Visible text rendered inside open shadow DOM."),
        "{home_doc}"
    );
    let detail_doc = match &pages[1][1] {
        Value::Text(text) => text.as_str(),
        other => panic!("unexpected document value: {other:?}"),
    };
    assert!(
        detail_doc.contains("Rendered Detail Article"),
        "{detail_doc}"
    );
    assert!(
        detail_doc.contains("Subpage reached by following a link rendered in JavaScript."),
        "{detail_doc}"
    );

    let headings = sql_rows(
        peer.path(),
        "SELECT d.name, d.text FROM pages p JOIN dom d USING (capture_id) WHERE d.name IN ('h1', 'h2') ORDER BY d.name, d.text",
    )
    .await;
    let heading_texts: Vec<&str> = headings
        .iter()
        .filter_map(|row| match &row[1] {
            Value::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        heading_texts.contains(&"Rendered SPA Home"),
        "{heading_texts:?}"
    );
    assert!(
        heading_texts.contains(&"Rendered Detail Article"),
        "{heading_texts:?}"
    );

    peer.stop().await;
}

#[tokio::test]
async fn two_peer_spa_crawl_renders_and_queries_across_peers() {
    let server = LocalServer::start(spa_server_handler()).await;
    let alpha = RunningPeer::start_new(Protection::default()).await;
    let invite = Client::connect(alpha.path())
        .await
        .unwrap()
        .invite()
        .await
        .unwrap();
    let beta = RunningPeer::join(&invite).await;

    wait::until(
        "both peers to see two complete peers on the board",
        || async {
            let a_reports = Client::connect(alpha.path())
                .await
                .ok()?
                .reports()
                .await
                .ok()?;
            let b_reports = Client::connect(beta.path())
                .await
                .ok()?
                .reports()
                .await
                .ok()?;
            let ready = |reports: &owc_control::reports::NetworkView| {
                reports.reports.iter().filter(|r| r.renders_pages).count() == 2
            };
            (ready(&a_reports) && ready(&b_reports)).then_some(())
        },
    )
    .await;

    let report = Client::connect(alpha.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: server.pattern("/*"),
                from: Some(server.url("/")),
                limit: Some(5),
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(report.captured, 2);

    wait_for_sql_count(beta.path(), "SELECT count(*) FROM captures", 2).await;

    let rows = sql_rows(
        beta.path(),
        "SELECT c.url, c.fetch_method, c.fetch_browser, d.text FROM pages p JOIN captures c USING (capture_id) JOIN dom d USING (capture_id) WHERE d.name = 'h1' ORDER BY c.url",
    )
    .await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0][1], Value::Text("browser".to_owned()));
    assert!(matches!(&rows[0][2], Value::Text(b) if b.starts_with("HeadlessChrome/")));
    assert_eq!(rows[0][3], Value::Text("Rendered SPA Home".to_owned()));
    assert_eq!(rows[1][1], Value::Text("browser".to_owned()));
    assert_eq!(
        rows[1][3],
        Value::Text("Rendered Detail Article".to_owned())
    );

    beta.stop().await;
    alpha.stop().await;
}

#[tokio::test]
async fn server_rendered_site_with_cookie_banner_caches_http_method() {
    let total_posts: usize = 16;
    let server = LocalServer::start(Arc::new(move |path, _| {
        if path == "/cookie-banner.js" {
            return Reply {
                status: "200 OK",
                content_type: "application/javascript; charset=utf-8",
                headers: Vec::new(),
                body: r#"(() => {
  const banner = document.createElement('div');
  banner.id = 'cookie-banner';
  banner.textContent = 'We use cookies to improve your browsing experience. Accept all or reject all cookies.';
  document.body.appendChild(banner);
})();"#
                    .to_owned(),
            };
        }
        if path == "/" {
            return Reply {
                status: "200 OK",
                content_type: "text/html; charset=utf-8",
                headers: Vec::new(),
                body: r#"<!doctype html>
<html>
<head><title>Server Rendered Journal</title></head>
<body>
  <main>
    <h1>Server Rendered Journal</h1>
    <p>Every article on this site is rendered completely on the server with only a client side cookie banner script.</p>
    <a href="/posts/1">First article</a>
  </main>
  <script src="/cookie-banner.js"></script>
</body>
</html>"#
                    .to_owned(),
            };
        }
        if let Some(rest) = path.strip_prefix("/posts/")
            && let Ok(num) = rest.parse::<usize>()
            && (1..=total_posts).contains(&num)
        {
            let links = if num < 3 {
                format!(r#"<a href="/posts/{}">Next article</a>"#, num + 1)
            } else if num == 3 {
                (4..=total_posts)
                    .map(|n| format!(r#"<a href="/posts/{n}">Article {n}</a>"#))
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                String::new()
            };
            return Reply {
                status: "200 OK",
                content_type: "text/html; charset=utf-8",
                headers: Vec::new(),
                body: format!(
                    r#"<!doctype html>
<html>
<head><title>Article {num}</title></head>
<body>
  <main>
    <h1>Server Rendered Article {num}</h1>
    <p>This full server rendered article number {num} contains plenty of static editorial text about distributed web archiving and verifiable storage.</p>
    <nav>{links}</nav>
  </main>
  <script src="/cookie-banner.js"></script>
</body>
</html>"#
                ),
            };
        }
        Reply {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "not found".to_owned(),
        }
    }))
    .await;

    let peer = RunningPeer::start_new(Protection::default()).await;
    let expected_pages = (1 + total_posts) as u64;
    let report = Client::connect(peer.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: server.pattern("/*"),
                from: Some(server.url("/")),
                limit: Some(expected_pages + 5),
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(report.captured, expected_pages);

    wait_for_sql_count(
        peer.path(),
        "SELECT count(*) FROM captures",
        expected_pages as i64,
    )
    .await;

    let captures = sql_rows(
        peer.path(),
        "SELECT url, fetch_method, fetch_browser, flagged FROM captures ORDER BY url",
    )
    .await;
    assert_eq!(captures.len(), expected_pages as usize);
    for row in &captures {
        assert_eq!(row[1], Value::Text("http".to_owned()), "{row:?}");
        assert_eq!(row[2], Value::Null, "{row:?}");
        assert_eq!(row[3], Value::Boolean(false), "{row:?}");
    }

    let page_methods = sql_rows(
        peer.path(),
        "SELECT url, fetch_method, fetch_browser FROM pages ORDER BY url",
    )
    .await;
    assert_eq!(page_methods.len(), expected_pages as usize);
    for row in &page_methods {
        assert_eq!(row[1], Value::Text("http".to_owned()), "{row:?}");
        assert_eq!(row[2], Value::Null, "{row:?}");
    }

    assert_eq!(server.hit_count("/cookie-banner.js").await, 4);
    for n in 1..=3 {
        assert_eq!(server.hit_count(&format!("/posts/{n}")).await, 2);
    }
    for n in 4..=total_posts {
        assert_eq!(
            server.hit_count(&format!("/posts/{n}")).await,
            1,
            "/posts/{n} should have skipped Chrome"
        );
    }

    peer.stop().await;
}

#[tokio::test]
async fn browser_challenge_on_unverified_js_page_flags_blocked_without_http_fallback() {
    let server = LocalServer::start(Arc::new(|path, count| match path {
        "/guarded" if count == 1 => Reply {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: r#"<!doctype html>
<html>
<head><title>Guarded App</title></head>
<body>
  <div id="app"></div>
  <p>Unverified plain HTTP teaser text that must never appear in pages.</p>
  <script src="/app.js"></script>
</body>
</html>"#
                .to_owned(),
        },
        "/guarded" => Reply {
            status: "403 Forbidden",
            content_type: "text/html; charset=utf-8",
            headers: vec![("cf-mitigated".to_owned(), "challenge".to_owned())],
            body: "<!doctype html><html><head><title>Just a moment...</title></head><body><p>Checking your browser before accessing the site.</p></body></html>".to_owned(),
        },
        _ => Reply {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "not found".to_owned(),
        },
    }))
    .await;

    let peer = RunningPeer::start_new(Protection::default()).await;
    let report = Client::connect(peer.path())
        .await
        .unwrap()
        .crawl(
            CrawlArgs {
                pattern: server.pattern("/guarded"),
                from: None,
                limit: Some(1),
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(report.captured, 1);

    wait_for_sql_count(peer.path(), "SELECT count(*) FROM captures", 1).await;

    let captures = sql_rows(
        peer.path(),
        "SELECT flagged, flags, http_status FROM captures",
    )
    .await;
    assert_eq!(captures.len(), 1, "{captures:?}");
    assert_eq!(captures[0][0], Value::Boolean(true), "{captures:?}");
    let flags_text = format!("{:?}", captures[0][1]);
    assert!(flags_text.contains("blocked"), "{captures:?}");

    let pages = sql_rows(peer.path(), "SELECT count(*) FROM pages").await;
    assert_eq!(pages, vec![vec![Value::Integer(0)]]);

    let docs = sql_rows(peer.path(), "SELECT text FROM documents").await;
    for row in &docs {
        if let Value::Text(text) = &row[0] {
            assert!(
                !text.contains("Unverified plain HTTP teaser text"),
                "fell back to unverified HTTP body: {text}"
            );
        }
    }

    peer.stop().await;
}
