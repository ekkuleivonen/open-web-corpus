use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use owc_browser::{Browsers, pin};

fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let (status, body) = match path.as_str() {
                "/page" => ("200 OK", "<!doctype html><h1>Open Web Corpus</h1>"),
                "/blank" => ("200 OK", "<!doctype html><title>blank</title>"),
                _ => ("404 Not Found", "<!doctype html><h1>Not found</h1>"),
            };
            let mut stream = &stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://{address}")
}

fn installed(pages: Vec<String>) -> Browsers {
    let home = std::env::var_os("OWC_BROWSER_HOME")
        .map(PathBuf::from)
        .expect("set OWC_BROWSER_HOME to a folder holding the pinned browser, as `make test` does");
    let browsers = Browsers {
        home,
        archives: String::new(),
        pages,
    };
    assert!(
        browsers.installed(),
        "browser {} is not installed in OWC_BROWSER_HOME; run `make browser`",
        pin().version
    );
    browsers
}

#[tokio::test]
async fn a_peer_proves_its_browser_with_the_first_page_that_renders() {
    let base = serve();
    let browsers = installed(vec![
        format!("{base}/missing"),
        format!("{base}/blank"),
        format!("{base}/page"),
    ]);
    let proof = browsers.check().await.unwrap();
    assert_eq!(proof.page, format!("{base}/page"));
    assert!(proof.browser.contains(pin().version), "{}", proof.browser);
}

#[tokio::test]
async fn a_missing_or_blank_page_proves_nothing() {
    let base = serve();
    let browsers = installed(vec![format!("{base}/missing"), format!("{base}/blank")]);
    let error = format!("{:#}", browsers.check().await.unwrap_err());
    assert!(error.contains("status 404"), "{error}");
    assert!(error.contains("blank page"), "{error}");
}

#[tokio::test]
async fn an_archive_that_does_not_match_the_pin_is_not_installed() {
    let (name, _) = pin().archive().unwrap();
    let archives = tempfile::tempdir().unwrap();
    std::fs::write(archives.path().join(&name), b"not the pinned browser").unwrap();
    let home = tempfile::tempdir().unwrap();
    let browsers = Browsers {
        home: home.path().join("browser"),
        archives: archives.path().to_string_lossy().into_owned(),
        pages: Vec::new(),
    };
    let error = format!("{:#}", browsers.install().await.unwrap_err());
    assert!(error.contains("does not match its pin"), "{error}");
    assert!(!browsers.folder().exists());
    assert!(!browsers.installed());
}
