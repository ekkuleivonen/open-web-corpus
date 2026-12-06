mod common;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpListener;

use common::fast_pace;
use common::{LOOPBACK, OnlyThis, TestLookup, TestServer, hrefs, short_limits};
use owc_fetcher::{CaptureError, Fetcher, PublicOnly};
use url::Url;

async fn private_links(server: &TestServer) -> Vec<Url> {
    let page = server.fetch("status.test", "/links/private").await;
    let links: Vec<Url> = hrefs(page.document.as_ref().unwrap())
        .iter()
        .map(|href| Url::parse(href).unwrap())
        .collect();
    assert_eq!(links.len(), 17);
    links
}

fn on_port(url: &Url, port: u16) -> Url {
    let mut url = url.clone();
    url.set_port(Some(port)).unwrap();
    url
}

async fn assert_nothing_reached(server: &TestServer, scenario_count: usize) {
    let log = server.log().await;
    assert!(
        log.iter()
            .all(|line| line["listener"] == "main" && line["scenario"] != "private-reached"),
        "{log:#?}"
    );
    assert_eq!(log.len(), scenario_count, "{log:#?}");
}

#[tokio::test]
async fn every_private_link_is_refused() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    for link in private_links(&server).await {
        let capture = fetcher.fetch(&link).await;
        assert_eq!(capture.error, Some(CaptureError::Refused), "{link}");
        assert_eq!(capture.http_status, None, "{link}");
    }
    assert_nothing_reached(&server, 1).await;
}

#[tokio::test]
async fn the_strict_check_refuses_every_private_link_even_on_the_test_server_port() {
    let server = TestServer::start().await;
    let links = private_links(&server).await;
    let strict = Fetcher::with(TestLookup::new(), PublicOnly, short_limits(), fast_pace());
    for link in links {
        for port in [server.main, server.canary] {
            let link = on_port(&link, port);
            let capture = strict.fetch(&link).await;
            assert_eq!(capture.error, Some(CaptureError::Refused), "{link}");
        }
    }
    assert_nothing_reached(&server, 1).await;
}

#[tokio::test]
async fn the_test_server_names_are_refused_by_the_strict_check() {
    let server = TestServer::start().await;
    let strict = Fetcher::with(TestLookup::new(), PublicOnly, short_limits(), fast_pace());
    let capture = strict
        .fetch(&server.url("formats.test", "/page.html"))
        .await;
    assert_eq!(capture.error, Some(CaptureError::Refused));
    assert_nothing_reached(&server, 0).await;
}

#[tokio::test]
async fn every_redirect_to_a_private_address_is_recorded_and_its_target_refused() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    let names: Vec<String> = server.hosts().await["private_addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names.len(), 17);
    for name in &names {
        let redirect = fetcher
            .fetch(&server.url("status.test", &format!("/redirect/private/{name}")))
            .await;
        assert!(redirect.is_complete(), "{name}: {redirect:?}");
        let target = redirect.redirect_url.expect(name);
        let capture = fetcher.fetch(&target).await;
        assert_eq!(
            capture.error,
            Some(CaptureError::Refused),
            "{name}: {target}"
        );
    }
    assert_nothing_reached(&server, names.len()).await;
}

#[tokio::test]
async fn a_name_that_resolves_to_a_private_address_is_refused() {
    let server = TestServer::start().await;
    let lookup = TestLookup::new().and("inside.example", &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]);
    let fetcher = Fetcher::with(lookup, PublicOnly, short_limits(), fast_pace());
    let capture = fetcher
        .fetch(&Url::parse("http://inside.example/").unwrap())
        .await;
    assert_eq!(capture.error, Some(CaptureError::Refused));
    assert_nothing_reached(&server, 0).await;
}

#[tokio::test]
async fn a_name_with_private_and_allowed_answers_connects_only_to_the_allowed_one() {
    let server = TestServer::start().await;
    let decoy = IpAddr::V6(Ipv6Addr::LOCALHOST);
    let trap = TcpListener::bind(SocketAddr::new(decoy, server.main))
        .await
        .expect("a listener on [::1] at the test server's port");
    let lookup = TestLookup::new().and("formats.test", &[decoy, LOOPBACK]);
    let fetcher = Fetcher::with(
        lookup,
        OnlyThis(server.address()),
        short_limits(),
        fast_pace(),
    );
    let capture = fetcher.fetch(&server.url("formats.test", "/")).await;
    assert!(capture.is_complete(), "{capture:?}");
    let dialled = tokio::time::timeout(Duration::from_millis(200), trap.accept()).await;
    assert!(dialled.is_err(), "the disallowed answer was dialled");
}

#[tokio::test]
async fn addresses_with_credentials_or_other_schemes_are_refused_before_any_request() {
    let server = TestServer::start().await;
    let fetcher = server.fetcher();
    let port = server.main;
    for text in [
        format!("http://user:secret@formats.test:{port}/page.html"),
        format!("http://user@formats.test:{port}/page.html"),
        format!("http://%75ser:%70w@formats.test:{port}/page.html"),
        format!("ftp://formats.test:{port}/page.html"),
        "file:///etc/passwd".to_owned(),
    ] {
        let capture = fetcher.fetch(&Url::parse(&text).unwrap()).await;
        assert_eq!(capture.error, Some(CaptureError::Refused), "{text}");
    }
    assert_nothing_reached(&server, 0).await;
}

#[tokio::test]
async fn a_name_that_does_not_resolve_is_a_network_error() {
    let server = TestServer::start().await;
    let capture = server
        .fetcher()
        .fetch(&Url::parse("http://nowhere.example/").unwrap())
        .await;
    assert_eq!(capture.error, Some(CaptureError::NetworkError));
}
