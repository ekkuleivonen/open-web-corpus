mod common;

use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use common::{OnlyThis, TestLookup, TestServer, fast_pace, short_limits};
use owc_fetcher::{Fetcher, Flag, Format, Limits, Lookup, Pace, USER_AGENT};

#[tokio::test]
async fn each_format_is_kept_and_read_as_decision_29_says() {
    let server = TestServer::start().await;
    for (path, format, media_type) in [
        ("/page.html", Format::Html, "text/html"),
        ("/data.xml", Format::Xml, "application/xml"),
        ("/data.json", Format::Json, "application/json"),
        ("/data.csv", Format::Csv, "text/csv"),
        ("/data.tsv", Format::Tsv, "text/tab-separated-values"),
        ("/drawing.svg", Format::Xml, "image/svg+xml"),
        ("/notes.txt", Format::Unparsed, "text/plain"),
        ("/robots.txt", Format::Unparsed, "text/plain"),
        (
            "/mislabelled/text-as-binary",
            Format::Unparsed,
            "application/octet-stream",
        ),
        ("/mislabelled/csv-as-text.csv", Format::Csv, "text/plain"),
    ] {
        let capture = server.fetch("formats.test", path).await;
        assert!(!capture.is_flagged(), "{path}: {capture:?}");
        assert_eq!(capture.http_status, Some(200), "{path}");
        assert_eq!(capture.format, Some(format), "{path}");
        assert_eq!(capture.media_type.as_deref(), Some(media_type), "{path}");
        let document = capture.document.as_ref().unwrap();
        assert!(!document.is_empty(), "{path}");
        assert_eq!(capture.byte_length, Some(document.len() as u64), "{path}");
    }
}

#[tokio::test]
async fn a_binary_answer_is_flagged_and_stopped_without_keeping_its_body() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for (host, path, media_type) in [
        ("formats.test", "/paper.pdf", "application/pdf"),
        ("formats.test", "/mislabelled/binary-as-html", "text/html"),
        ("size.test", "/unfinished/image", "image/png"),
        ("size.test", "/unfinished/mislabelled", "text/html"),
        ("size.test", "/unfinished/gzip", "text/html"),
    ] {
        let capture = fetcher.fetch(&server.url(host, path)).await;
        assert_eq!(capture.flag, Some(Flag::NotText), "{path}");
        assert_eq!(capture.http_status, Some(200), "{path}");
        assert_eq!(capture.media_type.as_deref(), Some(media_type), "{path}");
        assert!(capture.body.is_none(), "{path}");
        assert!(capture.document.is_none(), "{path}");
        assert!(capture.byte_length.is_none(), "{path}");
        assert!(capture.format.is_none(), "{path}");
    }
}

#[tokio::test]
async fn a_redirect_that_claims_to_be_an_image_is_still_a_redirect() {
    let server = TestServer::start().await;
    let capture = server.fetch("size.test", "/redirect-as-image").await;
    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.redirect_url.unwrap().path(), "/terms");
}

#[tokio::test]
async fn error_statuses_keep_their_text() {
    let server = TestServer::start().await;
    for code in [403, 404, 410, 429, 500, 503] {
        let capture = server.fetch("status.test", &format!("/code/{code}")).await;
        assert_eq!(capture.flag, Some(Flag::HttpError), "{code}");
        assert_eq!(capture.http_status, Some(code), "{code}");
        assert!(capture.document.is_some(), "{code}");
    }
}

#[tokio::test]
async fn a_redirect_is_an_unflagged_capture_that_says_where_it_points() {
    let server = TestServer::start().await;
    for code in [301, 302, 303, 307, 308] {
        let capture = server
            .fetch("status.test", &format!("/redirect/chain/2?code={code}"))
            .await;
        assert!(!capture.is_flagged(), "{code}: {capture:?}");
        assert_eq!(capture.http_status, Some(code), "{code}");
        let target = capture.redirect_url.unwrap();
        assert_eq!(target.host_str(), Some("status.test"));
        assert!(target.path().starts_with("/redirect/chain/1"), "{target}");
    }
    let relative = server.fetch("status.test", "/redirect/relative").await;
    assert_eq!(
        relative.redirect_url.unwrap().host_str(),
        Some("status.test")
    );
    let other = server.fetch("status.test", "/redirect/other-site").await;
    assert_eq!(other.redirect_url.unwrap().host_str(), Some("other.test"));
    let missing = server.fetch("status.test", "/redirect/no-location").await;
    assert!(!missing.is_flagged());
    assert!(missing.redirect_url.is_none());
}

#[tokio::test]
async fn one_fetch_makes_one_request_and_says_who_it_is() {
    let server = TestServer::start().await;
    server.fetch("status.test", "/redirect/chain/5").await;
    let log = server.log().await;
    assert_eq!(log.len(), 1, "{log:#?}");
    let headers: Vec<(String, String)> = log[0]["headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            (
                pair[0].as_str().unwrap().to_ascii_lowercase(),
                pair[1].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(header("user-agent"), Some(USER_AGENT));
    assert_eq!(header("accept-encoding"), Some("gzip"));
    assert_eq!(header("referer"), None);
    assert_eq!(header("cookie"), None);
    assert_eq!(header("authorization"), None);
}

#[tokio::test]
async fn gzip_is_undone_and_the_headers_are_kept_as_sent() {
    let server = TestServer::start().await;
    let capture = server.fetch("size.test", "/gzip").await;
    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.format, Some(Format::Html));
    assert_eq!(
        capture.response_headers.get("content-encoding").unwrap(),
        "gzip"
    );
    assert!(capture.body.unwrap().starts_with(b"\x1f\x8b"));
    assert!(capture.document.unwrap().starts_with(b"<"));
}

#[tokio::test]
async fn an_empty_body_labelled_gzip_is_empty() {
    let server = TestServer::start().await;
    let capture = server.fetch("size.test", "/gzip-empty").await;
    assert!(!capture.is_flagged(), "{capture:?}");
    assert_eq!(capture.byte_length, Some(0));
    assert_eq!(capture.redirect_url.unwrap().path(), "/gzip");
}

#[tokio::test]
async fn a_body_that_claims_gzip_and_is_not_is_a_network_error() {
    let server = TestServer::start().await;
    let capture = server.fetch("size.test", "/gzip-lie").await;
    assert_eq!(capture.flag, Some(Flag::NetworkError));
    assert!(capture.body.is_none());
}

#[tokio::test]
async fn documents_far_over_the_limit_are_refused_soon_however_they_arrive() {
    let server = TestServer::start().await;
    for path in ["/over-limit/stated", "/over-limit/unstated", "/bomb"] {
        let started = Instant::now();
        let capture = server.fetch("size.test", path).await;
        assert_eq!(capture.flag, Some(Flag::DocumentTooLarge), "{path}");
        assert!(capture.document.is_none(), "{path}");
        assert!(capture.body.is_none());
        assert!(started.elapsed() < Duration::from_secs(10), "{path}");
    }
}

#[tokio::test]
async fn a_document_of_exactly_24_mebibytes_is_kept_and_one_a_byte_larger_is_not() {
    let server = TestServer::start().await;
    let limit = 24 << 20;
    for path in ["/over-limit/stated", "/over-limit/unstated", "/bomb"] {
        for bytes in [limit, limit + 1] {
            let capture = server
                .fetch("size.test", &format!("{path}?bytes={bytes}"))
                .await;
            let kept = capture.document.as_ref().map(|document| document.len());
            if bytes == limit {
                assert_eq!((capture.flag, kept), (None, Some(limit)), "{path}");
            } else {
                assert_eq!(
                    (capture.flag, kept),
                    (Some(Flag::DocumentTooLarge), None),
                    "{path}"
                );
            }
        }
    }
}

#[tokio::test]
async fn compressed_bytes_are_bounded_even_without_a_stated_length() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fetcher = Fetcher::with(
        TestLookup::new(),
        OnlyThis(address),
        Limits {
            max_document_bytes: 16,
            ..Limits::default()
        },
        fast_pace(),
    );
    let url = format!("http://size.test:{}/terms", address.port())
        .parse()
        .unwrap();
    let reply = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = BufReader::new(&mut socket).lines();
        while !request.next_line().await.unwrap().unwrap().is_empty() {}
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        socket
            .write_all(&[
                31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ])
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    };
    let (_, capture) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(reply, fetcher.fetch(&url))
    })
    .await
    .unwrap();
    assert_eq!(capture.flag, Some(Flag::DocumentTooLarge));
    assert!(capture.body.is_none());
    assert!(capture.document.is_none());
}

#[tokio::test]
async fn a_smaller_limit_is_kept_too() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher_with(Limits {
        max_document_bytes: 100,
        ..Limits::default()
    });
    let capture = fetcher.fetch(&server.url("size.test", "/gzip")).await;
    assert_eq!(capture.flag, Some(Flag::DocumentTooLarge));
}

#[tokio::test]
async fn a_body_shorter_than_its_stated_length_is_a_network_error() {
    let server = TestServer::start().await;
    let capture = server.fetch("size.test", "/wrong-length/more").await;
    assert_eq!(capture.flag, Some(Flag::NetworkError));
    assert!(capture.body.is_none());
}

#[tokio::test]
async fn slow_and_broken_answers_end_within_the_time_limit() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher_with(short_limits());
    for path in [
        "/no-answer",
        "/trickle",
        "/cut-off",
        "/reset",
        "/reset-at-once",
        "/endless",
        "/endless-chunked",
    ] {
        let started = Instant::now();
        let capture = fetcher.fetch(&server.url("slow.test", path)).await;
        assert!(capture.is_flagged(), "{path}: {capture:?}");
        assert!(
            matches!(
                capture.flag,
                Some(Flag::NetworkError | Flag::DocumentTooLarge)
            ),
            "{path}: {capture:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(4), "{path}");
    }
    let late = fetcher
        .fetch(&server.url("slow.test", "/delay?ms=500"))
        .await;
    assert!(!late.is_flagged(), "{late:?}");
}

struct SlowLookup(TestLookup);

impl Lookup for SlowLookup {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        self.0.lookup(name, port).await
    }
}

#[tokio::test]
async fn how_long_an_answer_took_counts_its_slow_body_and_not_the_name_lookup() {
    let server = TestServer::start().await;
    let fetcher = Fetcher::with(
        SlowLookup(TestLookup::new()),
        OnlyThis(server.address()),
        Limits::default(),
        fast_pace(),
    );
    let capture = fetcher
        .fetch(&server.url("slow.test", "/trickle?bytes=5&interval=0.1"))
        .await;
    assert_eq!(capture.byte_length, Some(5));
    let took = capture.took;
    assert!(
        (Duration::from_millis(400)..Duration::from_millis(1_400)).contains(&took),
        "{took:?}"
    );
}

#[tokio::test]
async fn how_long_an_answer_took_leaves_out_the_wait_for_its_turn() {
    let server = TestServer::start().await;
    let fetcher = Fetcher::with(
        TestLookup::new(),
        OnlyThis(server.address()),
        Limits::default(),
        Pace::default(),
    );
    let url = server.url("big.test", "/");
    fetcher.fetch(&url).await;
    let second = fetcher.fetch(&url).await;
    assert!(second.waited > Duration::from_millis(500), "{second:?}");
    assert!(second.took < Duration::from_millis(400), "{second:?}");
}
