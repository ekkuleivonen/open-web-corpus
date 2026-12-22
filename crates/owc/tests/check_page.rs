use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

pub fn switchable_page() -> (String, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let answering = Arc::new(AtomicBool::new(false));
    let on = Arc::clone(&answering);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let (status, body) = if on.load(Ordering::SeqCst) {
                ("200 OK", "<!doctype html><h1>OWC test check page</h1>")
            } else {
                ("503 Service Unavailable", "<!doctype html><h1>Not yet</h1>")
            };
            let _ = write!(
                &stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (format!("http://{address}/"), answering)
}

pub fn check_page() -> &'static str {
    static PAGE: OnceLock<String> = OnceLock::new();
    PAGE.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                let body = "<!doctype html><h1>OWC test check page</h1>";
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{address}/")
    })
}

pub fn browsers() -> owc_browser::Browsers {
    owc_browser::Browsers {
        home: browser_home(),
        archives: String::new(),
        pages: vec![check_page().to_owned()],
        allow_no_sandbox: false,
    }
}

pub fn browser_home() -> PathBuf {
    std::env::var_os("OWC_BROWSER_HOME")
        .map(PathBuf::from)
        .expect("set OWC_BROWSER_HOME to a folder holding the pinned browser, as `make test` does")
}
