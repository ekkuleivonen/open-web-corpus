use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use owc_browser::{AddressPolicy, BrowserRunner, Browsers, RenderPolicy, pin};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

struct TestServer {
    addr: SocketAddr,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    user_agents: Arc<Mutex<Vec<String>>>,
}

type RouteHandler =
    Arc<dyn Fn(&str) -> (&'static str, &'static str, Vec<(String, String)>, String) + Send + Sync>;

impl TestServer {
    async fn start(handler: RouteHandler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(HashMap::new()));
        let user_agents = Arc::new(Mutex::new(Vec::new()));
        let hits_loop = Arc::clone(&hits);
        let ua_loop = Arc::clone(&user_agents);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                let hits = Arc::clone(&hits_loop);
                let user_agents = Arc::clone(&ua_loop);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let text = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = text.split("\r\n");
                    let first = lines.next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':')
                            && name.eq_ignore_ascii_case("user-agent")
                        {
                            user_agents.lock().await.push(value.trim().to_owned());
                        }
                    }
                    *hits.lock().await.entry(path.clone()).or_insert(0) += 1;
                    let (status, content_type, extra_headers, body) = handler(&path);
                    if let Some((_, wait)) =
                        extra_headers.iter().find(|(name, _)| name == "X-Test-Wait")
                    {
                        tokio::time::sleep(Duration::from_millis(wait.parse().unwrap())).await;
                    }
                    let mut response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (name, value) in extra_headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str("\r\n");
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self {
            addr,
            hits,
            user_agents,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn hit_count(&self, path: &str) -> usize {
        self.hits.lock().await.get(path).copied().unwrap_or(0)
    }

    async fn total_hits(&self) -> usize {
        self.hits.lock().await.values().sum()
    }

    async fn user_agents(&self) -> Vec<String> {
        self.user_agents.lock().await.clone()
    }
}

fn installed_browsers(pages: Vec<String>) -> Browsers {
    let home = std::env::var_os("OWC_BROWSER_HOME")
        .map(PathBuf::from)
        .expect("set OWC_BROWSER_HOME to a folder holding the pinned browser");
    let browsers = Browsers {
        home,
        archives: String::new(),
        pages,
        allow_no_sandbox: false,
    };
    assert!(
        browsers.installed(),
        "browser {} is not installed in OWC_BROWSER_HOME",
        pin().version
    );
    browsers
}

fn fast_loopback_policy(address_policy: AddressPolicy) -> RenderPolicy {
    RenderPolicy {
        settle_quiet: Duration::from_millis(300),
        settle_cap: Duration::from_secs(4),
        boot_cap: Duration::from_secs(5),
        address_policy,
        ..RenderPolicy::default()
    }
}

#[tokio::test]
async fn sandboxed_check_succeeds_without_no_sandbox() {
    assert!(
        std::env::var("OWC_TEST_NO_SANDBOX").is_err(),
        "this test verifies sandboxed launch without OWC_TEST_NO_SANDBOX"
    );
    let server = TestServer::start(Arc::new(|path| match path {
        "/ok" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            "<!doctype html><html><body><h1>Sandboxed OWC Check</h1></body></html>".to_owned(),
        ),
        _ => (
            "404 Not Found",
            "text/plain",
            Vec::new(),
            "missing".to_owned(),
        ),
    }))
    .await;
    let browsers = installed_browsers(vec![server.url("/ok")]);
    let checked = Arc::new(AtomicUsize::new(0));
    let seen = checked.clone();
    let allowed = server.addr;
    let proof = browsers
        .check_with_policy(AddressPolicy::custom(move |addr| {
            if addr == allowed {
                seen.fetch_add(1, Ordering::Relaxed);
            }
            addr == allowed
        }))
        .await
        .unwrap();
    assert!(checked.load(Ordering::Relaxed) > 0);
    assert_eq!(proof.page, server.url("/ok"));
    assert!(
        proof.browser.starts_with("HeadlessChrome/"),
        "{}",
        proof.browser
    );
    assert!(proof.browser.contains(pin().version), "{}", proof.browser);
}

#[tokio::test]
async fn public_only_proxy_refuses_direct_navigation_to_loopback() {
    let secret_server = TestServer::start(Arc::new(|_| {
        (
            "200 OK",
            "text/html",
            Vec::new(),
            "<!doctype html><body>TOP_SECRET_LOCAL_DATA</body>".to_owned(),
        )
    }))
    .await;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::PublicOnly),
    );
    let rendered = runner.render(&secret_server.url("/secret")).await.unwrap();
    runner.shutdown().await;

    assert_eq!(secret_server.total_hits().await, 0);
    assert!(rendered.proxy_blocked_requests >= 1);
    assert!(!rendered.visible_text.contains("TOP_SECRET_LOCAL_DATA"));
    assert!(
        rendered.http_status == Some(403) || rendered.navigation_error.is_some(),
        "expected 403 or navigation error, got status={:?}, error={:?}",
        rendered.http_status,
        rendered.navigation_error
    );
}

#[tokio::test]
async fn custom_policy_blocks_redirect_and_js_fetch_to_denied_loopback_port() {
    let blocked_server = TestServer::start(Arc::new(|_| {
        (
            "200 OK",
            "application/json",
            vec![("Access-Control-Allow-Origin".to_owned(), "*".to_owned())],
            r#"{"secret":"DENIED_PORT_SECRET"}"#.to_owned(),
        )
    }))
    .await;
    let blocked_url = blocked_server.url("/secret");
    let blocked_for_handler = blocked_url.clone();
    let allowed_server = TestServer::start(Arc::new(move |path| match path {
        "/redirect" => (
            "302 Found",
            "text/plain",
            vec![("Location".to_owned(), blocked_for_handler.clone())],
            String::new(),
        ),
        "/fetch-page" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            format!(
                "<!doctype html><html><body>\
                 <h1>Allowed Page</h1>\
                 <div id=\"out\">pending</div>\
                 <script>\
                   fetch({blocked_for_handler:?})\
                     .then(async r => {{ document.getElementById('out').textContent = 'status:' + r.status + ':' + (await r.text()); }})\
                     .catch(e => {{ document.getElementById('out').textContent = 'error:' + e; }});\
                 </script>\
                 </body></html>"
            ),
        ),
        _ => ("404 Not Found", "text/plain", Vec::new(), "missing".to_owned()),
    }))
    .await;

    let allowed_addr = allowed_server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == allowed_addr)),
    );

    let redirected = runner
        .render(&allowed_server.url("/redirect"))
        .await
        .unwrap();
    assert_eq!(blocked_server.total_hits().await, 0);
    assert!(!redirected.visible_text.contains("DENIED_PORT_SECRET"));
    assert!(
        redirected.http_status == Some(403) || redirected.navigation_error.is_some(),
        "status={:?}, err={:?}",
        redirected.http_status,
        redirected.navigation_error
    );

    let fetched = runner
        .render(&allowed_server.url("/fetch-page"))
        .await
        .unwrap();
    runner.shutdown().await;

    assert_eq!(blocked_server.total_hits().await, 0);
    assert!(fetched.visible_text.contains("Allowed Page"));
    assert!(!fetched.visible_text.contains("DENIED_PORT_SECRET"));
    assert!(
        fetched.visible_text.contains("status:403:") || fetched.visible_text.contains("error:"),
        "unexpected fetch result: {}",
        fetched.visible_text
    );
}

#[tokio::test]
async fn spa_with_api_fetch_and_open_shadow_dom_renders_complete_snapshot() {
    let server = TestServer::start(Arc::new(|path| match path {
        "/spa" => (
            "200 OK",
            "text/html; charset=utf-8",
            vec![("X-Test-Header".to_owned(), "owc-render".to_owned())],
            r#"<!doctype html>
<html lang="en">
<head><title>OWC SPA</title></head>
<body>
  <div id="app"></div>
  <script>
    class ShadowCard extends HTMLElement {
      connectedCallback() {
        const root = this.attachShadow({ mode: 'open' });
        root.innerHTML = '<section><h2>Shadow Widget Heading</h2><p>Visible inside open shadow DOM.</p></section>';
      }
    }
    customElements.define('shadow-card', ShadowCard);
    setTimeout(() => {
      fetch('/api/items.json')
        .then(r => r.json())
        .then(data => {
          const app = document.getElementById('app');
          app.innerHTML = '<h1>Catalog Items</h1><ul>' +
            data.items.map(i => '<li><a href="' + i.href + '">' + i.title + '</a></li>').join('') +
            '</ul><shadow-card></shadow-card>';
        });
    }, 150);
  </script>
</body>
</html>"#
                .to_owned(),
        ),
        "/api/items.json" => (
            "200 OK",
            "application/json",
            Vec::new(),
            r#"{"items":[{"title":"Alpha Corpus Guide","href":"/items/alpha"},{"title":"Beta Archive Spec","href":"/items/beta"}]}"#.to_owned(),
        ),
        _ => ("404 Not Found", "text/plain", Vec::new(), "not found".to_owned()),
    }))
    .await;

    let mut policy = fast_loopback_policy(AddressPolicy::AllowLoopback);
    policy.user_agent = "OWC-Test-Agent/1.0".to_owned();
    let runner = BrowserRunner::new(installed_browsers(Vec::new()), policy);
    let rendered = runner.render(&server.url("/spa")).await.unwrap();
    runner.shutdown().await;

    assert!(
        rendered.browser.starts_with("HeadlessChrome/"),
        "{}",
        rendered.browser
    );
    assert!(
        rendered.browser.contains(pin().version),
        "{}",
        rendered.browser
    );
    assert_eq!(rendered.http_status, Some(200));
    assert_eq!(rendered.final_url, server.url("/spa"));
    assert!(
        rendered.navigation_error.is_none(),
        "{:?}",
        rendered.navigation_error
    );
    assert!(!rendered.has_empty_mount);
    assert!(!rendered.has_loading_placeholders);
    assert!(!rendered.transfer_capped);
    assert!(rendered.bytes_transferred > 0);
    assert!(
        rendered.visible_text.contains("Alpha Corpus Guide"),
        "{}",
        rendered.visible_text
    );
    assert!(
        rendered.visible_text.contains("Beta Archive Spec"),
        "{}",
        rendered.visible_text
    );
    assert!(
        rendered
            .visible_text
            .contains("Visible inside open shadow DOM."),
        "{}",
        rendered.visible_text
    );
    assert!(
        rendered
            .html
            .contains(r#"<template shadowrootmode="open">"#),
        "{}",
        rendered.html
    );
    assert!(
        rendered.html.contains("Visible inside open shadow DOM."),
        "{}",
        rendered.html
    );
    assert!(
        rendered.html.contains(r#"href="/items/alpha""#),
        "{}",
        rendered.html
    );
    assert!(
        rendered
            .data_requests
            .iter()
            .any(|(u, status)| u.ends_with("/api/items.json") && *status == 200),
        "{:?}",
        rendered.data_requests
    );
    assert!(
        rendered
            .response_headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-test-header") && v == "owc-render"),
        "{:?}",
        rendered.response_headers
    );
    assert!(
        server
            .user_agents()
            .await
            .iter()
            .any(|ua| ua == "OWC-Test-Agent/1.0")
    );
}

fn waiting_page(path: &str) -> (&'static str, &'static str, Vec<(String, String)>, String) {
    let after_load = |script: &str| {
        format!(
            "<!doctype html><html><body><p>First words</p><p id=\"late\"></p><script>const add = src => document.head.append(Object.assign(document.createElement('script'), {{ src }})); addEventListener('load', () => setTimeout(() => {{ {script} }}, 0));</script></body></html>"
        )
    };
    let script = |wait: &str, body: &str| {
        (
            "200 OK",
            "text/javascript",
            vec![("X-Test-Wait".to_owned(), wait.to_owned())],
            body.to_owned(),
        )
    };
    let html = |body| ("200 OK", "text/html; charset=utf-8", Vec::new(), body);
    match path.split('?').next().unwrap() {
        "/reviews" => html(after_load("add('/slow.js')")),
        "/slow.js" => script(
            "2500",
            "document.getElementById('late').textContent = 'Late reviews';",
        ),
        "/worker" => html(after_load("new Worker('/worker.js')")),
        "/worker.js" => script("0", "setInterval(() => {}, 1000);"),
        "/endless" => html(after_load("add('/more.js?0')")),
        "/more.js" => script("400", "add('/more.js?' + Math.random());"),
        _ => ("404 Not Found", "text/plain", Vec::new(), String::new()),
    }
}

#[tokio::test]
async fn a_page_is_read_after_its_own_scripts_have_arrived() {
    let server = TestServer::start(Arc::new(waiting_page)).await;
    let policy = RenderPolicy {
        settle_cap: Duration::from_secs(1),
        boot_cap: Duration::from_secs(1),
        ..fast_loopback_policy(AddressPolicy::AllowLoopback)
    };
    let runner = BrowserRunner::new(installed_browsers(vec![]), policy.clone());
    let reviews = runner.render(&server.url("/reviews")).await.unwrap();
    assert!(
        reviews.visible_text.contains("Late reviews"),
        "{}",
        reviews.visible_text
    );

    let worker = runner.render(&server.url("/worker")).await.unwrap();
    runner.shutdown().await;
    assert_eq!(server.hit_count("/worker.js").await, 1);
    assert!(worker.took < Duration::from_secs(8), "{:?}", worker.took);

    let runner = BrowserRunner::new(
        installed_browsers(vec![]),
        RenderPolicy {
            render_cap: Duration::from_secs(10),
            ..policy
        },
    );
    let endless = runner.render(&server.url("/endless")).await.unwrap();
    runner.shutdown().await;
    assert!(endless.visible_text.contains("First words"));
    assert_eq!(endless.navigation_error, None);
}

#[tokio::test]
async fn a_page_that_draws_only_for_a_known_browser_draws_and_still_learns_it_is_owc() {
    let server = TestServer::start(Arc::new(|_| {
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            "<!doctype html><html><body><p id=\"chart\"></p><script>document.getElementById('chart').textContent = /Chrome\\/[1-9]\\d+\\./.test(navigator.userAgent) ? 'Population 1951 2,543,130,380' : 'Your browser does not support charts';</script></body></html>".to_owned(),
        )
    }))
    .await;
    let runner = BrowserRunner::new(
        installed_browsers(vec![]),
        fast_loopback_policy(AddressPolicy::AllowLoopback),
    );
    let rendered = runner.render(&server.url("/charts")).await.unwrap();
    runner.shutdown().await;

    assert_eq!(
        rendered.visible_text.trim(),
        "Population 1951 2,543,130,380"
    );
    let seen = server.user_agents().await;
    let running = pin().version.split('.').next().unwrap();
    assert!(!seen.is_empty());
    for name in seen {
        assert!(name.contains("OWCBot/"), "{name}");
        assert!(
            name.contains("+https://github.com/ekkuleivonen/open-web-corpus"),
            "{name}"
        );
        assert!(name.contains(&format!("Chrome/{running}.")), "{name}");
    }
}

#[tokio::test]
async fn clutter_stripping_removes_banners_and_ads_while_preserving_edge_case_content() {
    let server = TestServer::start(Arc::new(|path| match path {
        "/page" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html>
<html>
<body class="didomi-popup-open">
  <div id="onetrust-banner-sdk">We use cookies to track you. Accept all cookies.</div>
  <div role="dialog" aria-modal="true">Sign in to continue reading this site.</div>
  <div class="ad-slot" data-ad-slot="header-1">Sponsored Banner Buy Now</div>
  <ins class="adsbygoogle">Google Adsense Promo</ins>
  <main>
    <article class="cmp-article">
      <h1>Adobe AEM Component Article</h1>
      <p>Genuine editorial reporting that must remain intact.</p>
    </article>
    <div class="ad-listing">
      <h2>Vintage Road Bicycle</h2>
      <p>Classifieds listing price 250 EUR in Helsinki.</p>
    </div>
  </main>
  <iframe src="/embed-content" width="600" height="300"></iframe>
  <iframe src="http://ads.doubleclick.net.invalid/slot" width="300" height="250"></iframe>
  <iframe src="/tiny-pixel" width="1" height="1"></iframe>
</body>
</html>"#
                .to_owned(),
        ),
        "/embed-content" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            "<!doctype html><body><p>Embedded article widget</p></body>".to_owned(),
        ),
        _ => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            "<!doctype html><body></body>".to_owned(),
        ),
    }))
    .await;

    let server_addr = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == server_addr)),
    );
    let rendered = runner.render(&server.url("/page")).await.unwrap();
    runner.shutdown().await;

    assert!(rendered.visible_text.contains("We use cookies"));
    assert!(rendered.visible_text.contains("Sponsored Banner Buy Now"));

    assert!(!rendered.clutter_stripped_text.contains("We use cookies"));
    assert!(
        !rendered
            .clutter_stripped_text
            .contains("Sign in to continue")
    );
    assert!(
        !rendered
            .clutter_stripped_text
            .contains("Sponsored Banner Buy Now")
    );
    assert!(
        !rendered
            .clutter_stripped_text
            .contains("Google Adsense Promo")
    );

    assert!(
        rendered
            .clutter_stripped_text
            .contains("Adobe AEM Component Article"),
        "{}",
        rendered.clutter_stripped_text
    );
    assert!(
        rendered
            .clutter_stripped_text
            .contains("Genuine editorial reporting that must remain intact."),
        "{}",
        rendered.clutter_stripped_text
    );
    assert!(
        rendered
            .clutter_stripped_text
            .contains("Vintage Road Bicycle"),
        "{}",
        rendered.clutter_stripped_text
    );
    assert!(
        rendered
            .clutter_stripped_text
            .contains("Classifieds listing price 250 EUR in Helsinki."),
        "{}",
        rendered.clutter_stripped_text
    );

    assert!(rendered.html.contains("onetrust-banner-sdk"));
    assert!(rendered.iframes_inspected);
    assert_eq!(rendered.content_iframes, vec![server.url("/embed-content")]);
}

#[tokio::test]
async fn incognito_contexts_isolate_cookies_and_local_storage_on_warm_browser() {
    let server = TestServer::start(Arc::new(|path| match path {
        "/set" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html><body><div id="state"></div><script>
              document.cookie = "owc_session=leaked_value; path=/";
              localStorage.setItem("owc_token", "leaked_storage");
              document.getElementById("state").textContent =
                "cookie=" + document.cookie + "|storage=" + localStorage.getItem("owc_token");
            </script></body>"#
                .to_owned(),
        ),
        "/check" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html><body><div id="state"></div><script>
              document.getElementById("state").textContent =
                "cookie=" + document.cookie + "|storage=" + String(localStorage.getItem("owc_token"));
            </script></body>"#
                .to_owned(),
        ),
        _ => ("404 Not Found", "text/plain", Vec::new(), "missing".to_owned()),
    }))
    .await;

    let server_addr = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == server_addr)),
    );
    let first = runner.render(&server.url("/set")).await.unwrap();
    let pid_after_first = runner.child_pid().await;
    let second = runner.render(&server.url("/check")).await.unwrap();
    let pid_after_second = runner.child_pid().await;
    runner.shutdown().await;

    assert!(first.visible_text.contains("owc_session=leaked_value"));
    assert!(first.visible_text.contains("storage=leaked_storage"));
    assert_eq!(second.visible_text, "cookie=|storage=null");
    assert!(pid_after_first.is_some());
    assert_eq!(pid_after_first, pid_after_second);
}

#[tokio::test]
async fn concurrent_renders_succeed_cleanly_on_one_warm_runner() {
    let server = TestServer::start(Arc::new(|path| {
        let label = path.trim_start_matches('/');
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            format!(
                "<!doctype html><html><body><h1>Page {label}</h1><p>Unique payload for {label}.</p></body></html>"
            ),
        )
    }))
    .await;

    let server_addr = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == server_addr)),
    );
    let u1 = server.url("/alpha");
    let u2 = server.url("/beta");
    let u3 = server.url("/gamma");
    let (r1, r2, r3) = tokio::join!(runner.render(&u1), runner.render(&u2), runner.render(&u3),);
    runner.shutdown().await;

    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let r3 = r3.unwrap();
    assert!(r1.visible_text.contains("Unique payload for alpha."));
    assert!(!r1.visible_text.contains("beta"));
    assert!(r2.visible_text.contains("Unique payload for beta."));
    assert!(!r2.visible_text.contains("gamma"));
    assert!(r3.visible_text.contains("Unique payload for gamma."));
    assert!(!r3.visible_text.contains("alpha"));
}

#[tokio::test]
async fn image_and_font_resources_are_blocked_before_reaching_origin() {
    let server = TestServer::start(Arc::new(|path| match path {
        "/page" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html>
<html>
<head>
  <style>
    @font-face {
      font-family: 'BlockedFont';
      src: url('/blocked.woff2') format('woff2');
    }
    body { font-family: 'BlockedFont', sans-serif; }
  </style>
</head>
<body>
  <h1 id="title">Before Script</h1>
  <img src="/blocked.png" alt="blocked">
  <script src="/app.js"></script>
</body>
</html>"#
                .to_owned(),
        ),
        "/app.js" => (
            "200 OK",
            "application/javascript",
            Vec::new(),
            "document.getElementById('title').textContent = 'Script Executed';".to_owned(),
        ),
        "/blocked.png" => ("200 OK", "image/png", Vec::new(), "PNG".to_owned()),
        "/blocked.woff2" => ("200 OK", "font/woff2", Vec::new(), "WOFF2".to_owned()),
        _ => (
            "404 Not Found",
            "text/plain",
            Vec::new(),
            "missing".to_owned(),
        ),
    }))
    .await;

    let server_addr = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == server_addr)),
    );
    let rendered = runner.render(&server.url("/page")).await.unwrap();
    runner.shutdown().await;

    assert!(
        rendered.visible_text.contains("Script Executed"),
        "{}",
        rendered.visible_text
    );
    assert_eq!(server.hit_count("/app.js").await, 1);
    assert_eq!(server.hit_count("/blocked.png").await, 0);
    assert_eq!(server.hit_count("/blocked.woff2").await, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn warm_browser_recovers_after_child_process_is_killed() {
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_handler = Arc::clone(&counter);
    let server = TestServer::start(Arc::new(move |_| {
        let n = counter_handler.fetch_add(1, Ordering::Relaxed) + 1;
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            format!("<!doctype html><body><h1>Render number {n}</h1></body>"),
        )
    }))
    .await;

    let server_addr = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == server_addr)),
    );
    let first = runner.render(&server.url("/one")).await.unwrap();
    assert!(first.visible_text.contains("Render number 1"));
    let pid1 = runner.child_pid().await.expect("warm browser PID missing");

    let pid = rustix::process::Pid::from_raw(pid1 as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    tokio::time::timeout(Duration::from_secs(5), runner.wait_current_exit())
        .await
        .expect("warm browser exit was not observed");

    let second = runner.render(&server.url("/two")).await.unwrap();
    let pid2 = runner
        .child_pid()
        .await
        .expect("relaunched browser PID missing");
    runner.shutdown().await;

    assert!(second.visible_text.contains("Render number 2"));
    assert_ne!(pid1, pid2);
}

#[tokio::test]
async fn transfer_cap_is_enforced_per_render() {
    let server = TestServer::start(Arc::new(|_| {
        let big = "X".repeat(64 * 1024);
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            format!("<!doctype html><body><p>{big}</p></body>"),
        )
    }))
    .await;

    let mut policy = fast_loopback_policy(AddressPolicy::AllowLoopback);
    policy.max_transfer_bytes = 2048;
    let runner = BrowserRunner::new(installed_browsers(Vec::new()), policy);
    let rendered = runner.render(&server.url("/huge")).await.unwrap();
    runner.shutdown().await;

    assert!(rendered.transfer_capped);
    assert!(rendered.bytes_transferred > 2048);
}

#[tokio::test]
async fn a_capped_render_keeps_its_text_and_names_the_largest_downloads() {
    let server = TestServer::start(Arc::new(|path| match path.split('?').next().unwrap() {
        "/terms" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html>
<body>
  <h1>Terms of use</h1>
  <iframe></iframe>
  <script>
    document.querySelector('iframe').src = location.href.replace('127.0.0.1', 'localhost').replace('/terms', '/player');
    fetch('/small.json');
  </script>
</body>"#
                .to_owned(),
        ),
        "/player" => (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html><body><script>
    fetch('/video?key=secret').then(r => r.arrayBuffer());
  </script></body>"#
                .to_owned(),
        ),
        "/video" => (
            "200 OK",
            "video/mp2t",
            Vec::new(),
            "S".repeat(64 * 1024 * 1024),
        ),
        _ => ("200 OK", "application/json", Vec::new(), "{}".to_owned()),
    }))
    .await;

    let mut policy = fast_loopback_policy(AddressPolicy::AllowLoopback);
    policy.max_transfer_bytes = 20 * 1024 * 1024;
    let runner = BrowserRunner::new(installed_browsers(Vec::new()), policy);
    let rendered = runner.render(&server.url("/terms")).await.unwrap();
    runner.shutdown().await;

    assert!(rendered.transfer_capped);
    assert!(rendered.visible_text.contains("Terms of use"));
    let downloads = &rendered.largest_downloads;
    assert!((1..=5).contains(&downloads.len()), "{downloads:?}");
    assert!(
        downloads[0].0.starts_with("http://localhost:") && downloads[0].0.ends_with("/video"),
        "{downloads:?}"
    );
    assert!(downloads[0].1 >= 10 * 1024 * 1024, "{downloads:?}");
}

#[tokio::test]
async fn in_page_dom_size_cap_rejects_oversized_document_before_cdp_transfer() {
    let server = TestServer::start(Arc::new(|_| {
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html>
<html>
<body>
  <div id="giant"></div>
  <script>
    document.getElementById('giant').textContent = 'Z'.repeat(128 * 1024);
  </script>
</body>
</html>"#
                .to_owned(),
        )
    }))
    .await;

    let mut policy = fast_loopback_policy(AddressPolicy::AllowLoopback);
    policy.max_document_bytes = 64 * 1024;
    let runner = BrowserRunner::new(installed_browsers(Vec::new()), policy);
    let rendered = runner.render(&server.url("/giant")).await.unwrap();
    runner.shutdown().await;

    assert!(rendered.document_too_large);
    assert!(rendered.html.is_empty());
    assert!(rendered.visible_text.is_empty());
    assert!(rendered.clutter_stripped_text.is_empty());
    assert!(!rendered.iframes_inspected);
}

#[tokio::test]
async fn js_dialogs_are_dismissed_automatically_without_hanging() {
    let server = TestServer::start(Arc::new(|_| {
        (
            "200 OK",
            "text/html; charset=utf-8",
            Vec::new(),
            r#"<!doctype html>
<html>
<body>
  <h1 id="status">before</h1>
  <script>
    alert("hello");
    const confirmed = confirm("proceed?");
    const entered = prompt("name?");
    document.getElementById('status').textContent =
      'after:' + String(confirmed) + ':' + String(entered);
  </script>
</body>
</html>"#
                .to_owned(),
        )
    }))
    .await;

    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::AllowLoopback),
    );
    let rendered = tokio::time::timeout(Duration::from_secs(15), runner.render(&server.url("/")))
        .await
        .expect("render hung on JS dialog")
        .unwrap();
    runner.shutdown().await;

    assert!(
        rendered.visible_text.contains("after:false:null"),
        "{}",
        rendered.visible_text
    );
}

#[test]
fn render_policy_defaults_keep_the_sandbox_and_the_port_limits() {
    let policy = RenderPolicy::default();
    assert!(policy.restrict_connect_ports);
    assert!(!policy.allow_no_sandbox);
}

#[tokio::test]
async fn a_page_cannot_send_udp_past_the_proxy_with_webrtc() {
    let own = tokio::net::UdpSocket::bind("0.0.0.0:0").await.unwrap();
    let address = match own.connect("192.0.2.1:9").await {
        Ok(()) => own.local_addr().unwrap().ip(),
        Err(_) => std::net::Ipv4Addr::LOCALHOST.into(),
    };
    let listener = tokio::net::UdpSocket::bind((address, 0)).await.unwrap();
    let target = listener.local_addr().unwrap();
    let server = TestServer::start(Arc::new(move |_| {
        (
            "200 OK",
            "text/html",
            Vec::new(),
            format!(
                r#"<!doctype html><body><p id="state">starting</p><script>
const peer = new RTCPeerConnection({{iceServers: [
  {{urls: "stun:{target}"}},
  {{urls: "turn:{target}?transport=udp", username: "a", credential: "b"}}
]}});
peer.createDataChannel("a");
peer.createOffer().then(offer => peer.setLocalDescription(offer)).then(() => {{
  let ticks = 0;
  const timer = setInterval(() => {{
    ticks += 1;
    document.getElementById("state").textContent = ticks < 20 ? `waiting ${{ticks}}` : "asked and waited";
    if (ticks === 20) clearInterval(timer);
  }}, 100);
}});
</script></body>"#
            ),
        )
    }))
    .await;
    let allowed = server.addr;
    let runner = BrowserRunner::new(
        installed_browsers(Vec::new()),
        fast_loopback_policy(AddressPolicy::custom(move |addr| addr == allowed)),
    );
    let rendered = runner.render(&server.url("/")).await.unwrap();
    runner.shutdown().await;

    assert!(
        rendered.visible_text.contains("asked and waited"),
        "{}",
        rendered.visible_text
    );
    let mut packet = [0; 2048];
    assert!(
        listener.try_recv_from(&mut packet).is_err(),
        "a page reached {target} without the proxy"
    );
}
