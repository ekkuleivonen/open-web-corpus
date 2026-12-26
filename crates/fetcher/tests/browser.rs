use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use owc_browser::{AddressPolicy, BrowserRunner, Browsers, RenderPolicy, pin};
use owc_fetcher::{
    AddressCheck, Fetcher, Flag, Format, Limits, Pace, PublicOnly, RenderHint, RenderObservation,
    SystemLookup,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use url::Url;

struct AllowLoopback;

impl AddressCheck for AllowLoopback {
    fn allows(&self, address: SocketAddr) -> bool {
        address.ip().is_loopback()
    }
}

enum Reply {
    Response {
        status: &'static str,
        content_type: &'static str,
        headers: Vec<(String, String)>,
        body: String,
    },
    DropConnection,
}

type RouteHandler = Arc<dyn Fn(&str, usize) -> Reply + Send + Sync>;

struct LocalServer {
    addr: SocketAddr,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

impl LocalServer {
    async fn start(handler: RouteHandler) -> Self {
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
                    match handler(&path, count) {
                        Reply::DropConnection => {
                            drop(stream);
                        }
                        Reply::Response {
                            status,
                            content_type,
                            headers,
                            body,
                        } => {
                            let mut response = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                body.len()
                            );
                            for (name, value) in headers {
                                response.push_str(&format!("{name}: {value}\r\n"));
                            }
                            response.push_str("\r\n");
                            let _ = stream.write_all(response.as_bytes()).await;
                            let _ = stream.write_all(body.as_bytes()).await;
                            let _ = stream.shutdown().await;
                        }
                    }
                });
            }
        });
        Self { addr, hits }
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.addr)).unwrap()
    }

    async fn hit_count(&self, path: &str) -> usize {
        self.hits.lock().await.get(path).copied().unwrap_or(0)
    }
}

fn installed_browsers() -> Browsers {
    let home = std::env::var_os("OWC_BROWSER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/browser"));
    let browsers = Browsers {
        home,
        archives: String::new(),
        pages: Vec::new(),
        allow_no_sandbox: false,
    };
    assert!(
        browsers.installed(),
        "browser {} is not installed in {}",
        pin().version,
        browsers.home.display()
    );
    browsers
}

fn fast_policy(address_policy: AddressPolicy) -> RenderPolicy {
    RenderPolicy {
        settle_quiet: Duration::from_millis(300),
        settle_cap: Duration::from_secs(4),
        boot_cap: Duration::from_secs(5),
        address_policy,
        ..RenderPolicy::default()
    }
}

fn fast_pace() -> Pace {
    Pace {
        interval: Duration::ZERO,
        longest_wait: Duration::from_secs(1),
    }
}

#[tokio::test]
async fn spa_with_js_fetch_and_shadow_dom_archives_rendered_browser_html() {
    const SPA: &str = r#"<!doctype html>
<html>
<head><title>OWC SPA</title></head>
<body>
  <div id="app"></div>
  <script>
    class ShadowCard extends HTMLElement {
      connectedCallback() {
        const root = this.attachShadow({ mode: 'open' });
        root.innerHTML = '<section><h2>Shadow Details</h2><p>Visible text inside shadow DOM.</p></section>';
      }
    }
    customElements.define('shadow-card', ShadowCard);
    fetch('/api/catalog.json')
      .then(r => r.json())
      .then(data => {
        document.getElementById('app').innerHTML =
          '<h1>Rendered Catalog</h1><p>' + data.summary + '</p><shadow-card></shadow-card>';
      });
  </script>
</body>
</html>"#;
    let server = LocalServer::start(Arc::new(|path, _| match path {
        "/spa" => Reply::Response {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: SPA.to_owned(),
        },
        "/api/catalog.json" => Reply::Response {
            status: "200 OK",
            content_type: "application/json",
            headers: Vec::new(),
            body: r#"{"summary":"Client fetched archive items loaded dynamically."}"#.to_owned(),
        },
        _ => Reply::Response {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "missing".to_owned(),
        },
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, obs) = fetcher
        .fetch_with_hint(&server.url("/spa"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.fetch_method, "browser");
    assert!(
        capture
            .fetch_browser
            .as_deref()
            .is_some_and(|b| b.starts_with("HeadlessChrome/")),
        "{:?}",
        capture.fetch_browser
    );
    assert_eq!(capture.format, Some(Format::Html));
    assert_eq!(capture.body, capture.document);
    let html = String::from_utf8(capture.document.unwrap().to_vec()).unwrap();
    assert!(html.contains("Rendered Catalog"), "{html}");
    assert!(html.contains("Client fetched archive items"), "{html}");
    assert!(html.contains("Visible text inside shadow DOM."), "{html}");
    assert_eq!(
        obs,
        Some(RenderObservation {
            rendered: true,
            http_sufficient: false,
            http_bytes: SPA.len() as u64,
            exact_only: false,
        })
    );
}

#[tokio::test]
async fn zero_script_static_html_skips_chrome_completely() {
    let server = LocalServer::start(Arc::new(|_, _| Reply::Response {
        status: "200 OK",
        content_type: "text/html; charset=utf-8",
        headers: Vec::new(),
        body: "<!doctype html><html><head><title>Static</title></head><body><h1>Pure Static Page</h1><p>No scripts or embeds anywhere on this document.</p></body></html>".to_owned(),
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, obs) = fetcher
        .fetch_with_hint(&server.url("/static"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.fetch_method, "http");
    assert_eq!(capture.fetch_browser, None);
    assert_eq!(obs, None);
    assert_eq!(server.hit_count("/static").await, 1);
}

#[tokio::test]
async fn ssr_page_with_js_cookie_banner_archives_http_and_emits_sufficient() {
    let server = LocalServer::start(Arc::new(|_, _| Reply::Response {
        status: "200 OK",
        content_type: "text/html; charset=utf-8",
        headers: Vec::new(),
        body: r#"<!doctype html>
<html>
<head><title>SSR Article</title></head>
<body>
  <main>
    <article>
      <h1>Server Rendered Editorial Report</h1>
      <p>The open web corpus captures public pages faithfully so researchers can study the web at scale.</p>
      <p>All meaningful editorial paragraphs are already present in the initial plain HTTP HTML response.</p>
    </article>
  </main>
  <script>
    const banner = document.createElement('div');
    banner.id = 'onetrust-banner-sdk';
    banner.textContent = 'We use cookies to personalize ads and analyze traffic. Accept all cookies or manage preferences.';
    document.body.prepend(banner);
  </script>
</body>
</html>"#
            .to_owned(),
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, obs) = fetcher
        .fetch_with_hint(&server.url("/ssr"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.fetch_method, "http");
    assert_eq!(capture.fetch_browser, None);
    assert_eq!(server.hit_count("/ssr").await, 2);
    let obs = obs.expect("expected render observation");
    assert!(obs.rendered);
    assert!(obs.http_sufficient);
    assert!(!obs.exact_only);
    assert!(obs.http_bytes > 0);
}

#[tokio::test]
async fn skip_if_usual_skips_chrome_when_bytes_match_and_renders_on_drift() {
    let body = "<!doctype html><html><body><article><h1>Cached SSR</h1><p>This page already renders completely in plain HTTP even with a harmless analytics script tag.</p></article><script>window.__seen = true;</script></body></html>";
    let body_len = body.len() as u64;
    let body_owned = body.to_owned();
    let server = LocalServer::start(Arc::new(move |_, _| Reply::Response {
        status: "200 OK",
        content_type: "text/html; charset=utf-8",
        headers: Vec::new(),
        body: body_owned.clone(),
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (skipped, skip_obs) = fetcher
        .fetch_with_hint(
            &server.url("/cached"),
            RenderHint::SkipIfUsual {
                typical_bytes: body_len,
                canary: false,
            },
        )
        .await;
    assert!(!skipped.is_flagged(), "{skipped:?}");
    assert_eq!(skipped.fetch_method, "http");
    assert_eq!(skip_obs, None);
    assert_eq!(server.hit_count("/cached").await, 1);

    let (drifted, drift_obs) = fetcher
        .fetch_with_hint(
            &server.url("/cached"),
            RenderHint::SkipIfUsual {
                typical_bytes: body_len * 4,
                canary: false,
            },
        )
        .await;
    runner.shutdown().await;

    assert!(!drifted.is_flagged(), "{drifted:?}");
    assert_eq!(drifted.fetch_method, "http");
    assert!(drift_obs.is_some_and(|o| o.rendered && o.http_sufficient));
    assert_eq!(server.hit_count("/cached").await, 3);
}

#[tokio::test]
async fn a_page_that_says_it_is_loading_is_rendered_even_when_the_cache_would_skip_it() {
    let article = "Every sentence of this long article already arrived over plain HTTP. ".repeat(3);
    let words = (0..200)
        .map(|n| format!("fact{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(
        "<!doctype html><html><body><main><h1>Population</h1><p>{article}{words}</p><div><span id=\"now\">retrieving data...</span></div></main><script>document.getElementById('now').textContent = '8,336,254,512';</script></body></html>"
    );
    let body_len = body.len() as u64;
    let server = LocalServer::start(Arc::new(move |_path, _hit| Reply::Response {
        status: "200 OK",
        content_type: "text/html; charset=utf-8",
        headers: vec![],
        body: body.clone(),
    }))
    .await;
    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, observation) = fetcher
        .fetch_with_hint(
            &server.url("/population"),
            RenderHint::SkipIfUsual {
                typical_bytes: body_len,
                canary: false,
            },
        )
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.fetch_method, "browser");
    let saved = String::from_utf8(capture.document.unwrap().to_vec()).unwrap();
    assert!(saved.contains(">8,336,254,512<"), "{saved}");
    assert!(observation.is_some_and(|seen| seen.rendered && !seen.http_sufficient));
}

#[tokio::test]
async fn strict_no_fallback_on_browser_challenge_and_failure_while_canary_keeps_http() {
    let normal_body = "<!doctype html><html><body><main><h1>Article</h1><p>Full article body already sent in plain HTTP alongside an inline script.</p></main><script>window.__ok = 1;</script></body></html>";
    let normal_len = normal_body.len() as u64;
    let normal_for_handler = normal_body.to_owned();

    let server = LocalServer::start(Arc::new(move |path, hit| match path {
        "/challenge-on-browser" => {
            if hit == 1 {
                Reply::Response {
                    status: "200 OK",
                    content_type: "text/html; charset=utf-8",
                    headers: Vec::new(),
                    body: normal_for_handler.clone(),
                }
            } else {
                Reply::Response {
                    status: "403 Forbidden",
                    content_type: "text/html; charset=utf-8",
                    headers: vec![("cf-mitigated".to_owned(), "challenge".to_owned())],
                    body: "<html><head><title>Just a moment...</title></head><body>Verify you are human</body></html>".to_owned(),
                }
            }
        }
        "/drop-on-browser" => {
            if hit % 2 == 1 {
                Reply::Response {
                    status: "200 OK",
                    content_type: "text/html; charset=utf-8",
                    headers: Vec::new(),
                    body: normal_for_handler.clone(),
                }
            } else {
                Reply::DropConnection
            }
        }
        _ => Reply::Response {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "missing".to_owned(),
        },
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (blocked, blocked_obs) = fetcher
        .fetch_with_hint(&server.url("/challenge-on-browser"), RenderHint::MustRender)
        .await;
    assert_eq!(blocked.flag, Some(Flag::Blocked));
    assert_eq!(blocked_obs, None);
    assert_eq!(blocked.fetch_method, "browser");

    let (failed, failed_obs) = fetcher
        .fetch_with_hint(&server.url("/drop-on-browser"), RenderHint::MustRender)
        .await;
    assert_eq!(failed.flag, Some(Flag::NetworkError));
    assert_eq!(failed_obs, None);
    assert!(failed.body.is_none());
    assert!(failed.document.is_none());

    let (canary, canary_obs) = fetcher
        .fetch_with_hint(
            &server.url("/drop-on-browser"),
            RenderHint::SkipIfUsual {
                typical_bytes: normal_len,
                canary: true,
            },
        )
        .await;
    runner.shutdown().await;

    assert!(!canary.is_flagged(), "{canary:?}");
    assert_eq!(canary.fetch_method, "http");
    assert_eq!(canary.fetch_browser, None);
    assert_eq!(canary_obs, None);
    let body = String::from_utf8(canary.document.unwrap().to_vec()).unwrap();
    assert!(body.contains("Full article body already sent in plain HTTP"));
}

#[tokio::test]
async fn public_only_refuses_loopback_in_both_fetcher_and_browser_proxy() {
    let server = LocalServer::start(Arc::new(|_, _| Reply::Response {
        status: "200 OK",
        content_type: "text/html; charset=utf-8",
        headers: Vec::new(),
        body: "<!doctype html><html><body><p>Local secret</p><script>1</script></body></html>"
            .to_owned(),
    }))
    .await;

    let runner = BrowserRunner::new(installed_browsers(), fast_policy(AddressPolicy::PublicOnly));
    let public_fetcher = Fetcher::with(SystemLookup, PublicOnly, Limits::default(), fast_pace())
        .with_browser(runner.clone());
    let direct = public_fetcher.fetch(&server.url("/secret")).await;
    assert_eq!(direct.flag, Some(Flag::Refused));
    assert_eq!(server.hit_count("/secret").await, 0);

    let proxy_only_fetcher =
        Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
            .with_browser(runner.clone());
    let (via_proxy, obs) = proxy_only_fetcher
        .fetch_with_hint(&server.url("/secret"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert_eq!(via_proxy.flag, Some(Flag::Refused));
    assert_eq!(obs, None);
    assert!(via_proxy.body.is_none());
    assert!(via_proxy.document.is_none());
    assert_eq!(server.hit_count("/secret").await, 1);
}

#[tokio::test]
async fn js_redirect_during_render_records_redirect_capture_without_archiving_other_dom() {
    let server = LocalServer::start(Arc::new(|path, _| match path {
        "/start" => Reply::Response {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: "<!doctype html><html><body><p>Redirecting...</p><script>window.location.replace('/other');</script></body></html>"
                .to_owned(),
        },
        "/other" => Reply::Response {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: "<!doctype html><html><body><h1>Destination Page</h1><p>This DOM belongs exclusively to /other.</p></body></html>"
                .to_owned(),
        },
        _ => Reply::Response {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "missing".to_owned(),
        },
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, obs) = fetcher
        .fetch_with_hint(&server.url("/start"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.redirect_url, Some(server.url("/other")));
    assert_eq!(capture.http_status, Some(200));
    assert_eq!(capture.fetch_method, "http");
    assert_eq!(capture.fetch_browser, None);
    assert!(capture.body.is_none());
    assert!(capture.document.is_none());
    assert_eq!(obs, None);
}

#[tokio::test]
async fn spa_history_push_state_keeps_rendered_dom_without_false_redirect() {
    const APP: &str = concat!(
        "<!doctype html><html><body><div id=\"app\"></div><script>",
        "history.pushState({}, '', '/app/home?lang=en');",
        "document.getElementById('app').innerHTML = ",
        "'<h1>Single Page App</h1><p>Rendered content stays attached to the requested document even after pushState rewrites location.</p>';",
        "</script></body></html>"
    );
    let server = LocalServer::start(Arc::new(|path, _| match path {
        "/app" => Reply::Response {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: APP.to_owned(),
        },
        _ => Reply::Response {
            status: "404 Not Found",
            content_type: "text/plain",
            headers: Vec::new(),
            body: "missing".to_owned(),
        },
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(),
        fast_policy(AddressPolicy::AllowLoopback),
    );
    let fetcher = Fetcher::with(SystemLookup, AllowLoopback, Limits::default(), fast_pace())
        .with_browser(runner.clone());

    let (capture, obs) = fetcher
        .fetch_with_hint(&server.url("/app"), RenderHint::MustRender)
        .await;
    runner.shutdown().await;

    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.redirect_url, None);
    assert_eq!(capture.fetch_method, "browser");
    assert!(capture.fetch_browser.is_some());
    let html = String::from_utf8_lossy(capture.document.as_deref().unwrap());
    assert!(html.contains("Single Page App"));
    assert_eq!(
        obs,
        Some(RenderObservation {
            rendered: true,
            http_sufficient: false,
            http_bytes: APP.len() as u64,
            exact_only: false,
        })
    );
}
