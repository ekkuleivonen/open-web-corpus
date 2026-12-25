use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use owc_browser::{AddressPolicy, Browsers, pin};

fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            if path == "/redirect" {
                let _ = write!(
                    &stream,
                    "HTTP/1.1 302 Found\r\nLocation: http://{address}/also-odd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            let (status, body) = match path.as_str() {
                "/cached" | "/odd" | "/bad-age" | "/also-odd" | "/page" => {
                    ("200 OK", "<!doctype html><h1>Open Web Corpus</h1>")
                }
                "/blank" => ("200 OK", "<!doctype html><title>blank</title>"),
                _ => ("404 Not Found", "<!doctype html><h1>Not found</h1>"),
            };
            let date = match path.as_str() {
                "/cached" => format!(
                    "dAtE: {}\r\naGe: 129600\r\n",
                    httpdate::fmt_http_date(
                        std::time::SystemTime::now() - std::time::Duration::from_secs(129600)
                    )
                ),
                "/odd" | "/also-odd" => "Date: Fri, 01 Jan 2021 00:00:00 GMT\r\n".to_owned(),
                "/bad-age" => "Date: Fri, 01 Jan 2021 00:00:00 GMT\r\nAge: broken\r\n".to_owned(),
                _ => String::new(),
            };
            let mut stream = &stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\n{date}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
        allow_no_sandbox: false,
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
    assert_eq!(proof.clock_difference, None);
    assert!(proof.browser.contains(pin().version), "{}", proof.browser);
}

#[tokio::test]
async fn a_lone_date_counts_unless_another_page_shows_the_clock_is_right() {
    let base = serve();
    let check =
        |paths: &[&str]| installed(paths.iter().map(|path| format!("{base}/{path}")).collect());
    let proof = check(&["page", "odd", "cached"]).check().await.unwrap();
    assert!(proof.clock_difference.unwrap().abs() < 5);
    let proof = check(&["page", "bad-age"]).check().await.unwrap();
    assert_eq!(proof.clock_difference, None);
    let proof = check(&["odd", "missing"]).check().await.unwrap();
    assert!(proof.clock_difference.unwrap() > 300);
    let localhost = base.replace("127.0.0.1", "localhost");
    let check_hosts = |path| installed(vec![format!("{base}/odd"), format!("{localhost}/{path}")]);
    let proof = installed(vec![
        format!("{base}/odd"),
        format!("{localhost}/redirect"),
        format!("{localhost}/cached"),
    ])
    .check_with_policy(AddressPolicy::AllowLoopback)
    .await
    .unwrap();
    assert!(proof.clock_difference.unwrap().abs() < 5);
    let proof = check_hosts("also-odd")
        .check_with_policy(AddressPolicy::AllowLoopback)
        .await
        .unwrap();
    assert_eq!(proof.page, format!("{localhost}/also-odd"));
    assert!(proof.clock_difference.unwrap() > 300);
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
        allow_no_sandbox: false,
    };
    let error = format!("{:#}", browsers.install().await.unwrap_err());
    assert!(error.contains("does not match its pin"), "{error}");
    assert!(!browsers.folder().exists());
    assert!(!browsers.installed());
}

const STARTS_NOT: &str = "275239824e00e61b0a220e61a41791c7e9b4bd726f8b0c27077a338f8131c9dc";
const FONT: &str = "795ea3efa43d0872b63bf0067be97553b46983e4f075097669391e9d15388ecc";

fn fake_install(home: &std::path::Path) -> Browsers {
    let (_, sum) = pin().archive().unwrap();
    let browsers = Browsers {
        home: home.to_owned(),
        archives: String::new(),
        pages: vec!["http://127.0.0.1:9/".into()],
        allow_no_sandbox: false,
    };
    let folder = browsers.folder();
    std::fs::create_dir_all(folder.join("fonts")).unwrap();
    let executable = folder.join("chrome-headless-shell");
    std::fs::write(&executable, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(folder.join("fonts/Sans.ttf"), "font").unwrap();
    std::fs::write(
        folder.join(".installed"),
        format!("{sum}\n17 {STARTS_NOT} chrome-headless-shell\n4 {FONT} fonts/Sans.ttf\n"),
    )
    .unwrap();
    browsers
}

#[tokio::test]
async fn a_damaged_browser_is_replaced_only_by_a_good_download() {
    let home = tempfile::tempdir().unwrap();
    let browsers = fake_install(home.path());
    assert!(browsers.intact());
    let error = browsers.check().await.unwrap_err();
    assert!(error.is::<owc_browser::DidNotStart>(), "{error:#}");
    std::fs::write(browsers.folder().join("fonts/Sans.ttf"), "fonx").unwrap();
    assert!(browsers.installed());
    assert!(!browsers.intact());
    let browsers = Browsers {
        archives: home.path().join("nowhere").to_string_lossy().into_owned(),
        ..browsers
    };
    browsers.reinstall().await.unwrap_err();
    assert!(browsers.installed());
}

#[tokio::test]
async fn only_older_browser_versions_no_peer_uses_are_removed() {
    let home = tempfile::tempdir().unwrap();
    let browsers = fake_install(home.path());
    for folder in ["1.0.0.1", "1.0.0.2", "999.0.0.1", "photos"] {
        std::fs::create_dir_all(home.path().join(folder)).unwrap();
    }
    std::os::unix::fs::symlink(home.path().join("photos"), home.path().join("1.0.0.3")).unwrap();
    let using = std::fs::File::create(home.path().join(".using-1.0.0.2")).unwrap();
    using.lock_shared().unwrap();
    let _held = browsers.hold().await.unwrap();
    assert_eq!(browsers.remove_unused().await.unwrap(), vec!["1.0.0.1"]);
    assert!(home.path().join("1.0.0.2").exists());
    assert!(home.path().join("999.0.0.1").exists());
    assert!(home.path().join("1.0.0.3").exists());
    assert!(home.path().join("photos").exists());
    assert!(browsers.installed());
    using.unlock().unwrap();
    assert_eq!(browsers.remove_unused().await.unwrap(), vec!["1.0.0.2"]);
}

#[tokio::test]
async fn a_peer_holds_its_browser_before_the_home_exists() {
    let home = tempfile::tempdir().unwrap();
    let browsers = Browsers {
        home: home.path().join("browser"),
        archives: String::new(),
        pages: Vec::new(),
        allow_no_sandbox: false,
    };
    let _held = browsers.hold().await.unwrap();
    assert!(!browsers.installed());
}

#[tokio::test]
async fn a_peer_holds_its_browser_in_a_home_it_cannot_write() {
    let home = tempfile::tempdir().unwrap();
    let browsers = fake_install(home.path());
    browsers.install().await.unwrap();
    let mode = |mode| {
        std::fs::set_permissions(
            home.path(),
            std::os::unix::fs::PermissionsExt::from_mode(mode),
        )
        .unwrap()
    };
    mode(0o555);
    let held = browsers.hold().await;
    mode(0o755);
    held.unwrap();
}

#[tokio::test]
async fn a_page_with_a_certificate_the_browser_does_not_trust_proves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (key, cert) = (dir.path().join("key.pem"), dir.path().join("cert.pem"));
    let made = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let script = format!(
        "import http.server, ssl\n\
         class H(http.server.BaseHTTPRequestHandler):\n\
         \x20   def do_GET(self):\n\
         \x20       body = b'<!doctype html><h1>self-signed</h1>'\n\
         \x20       self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)\n\
         \x20   def log_message(self, *a): pass\n\
         s = http.server.HTTPServer(('127.0.0.1', {port}), H)\n\
         c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain({cert:?}, {key:?})\n\
         s.socket = c.wrap_socket(s.socket, server_side=True)\n\
         print('ready', flush=True)\n\
         s.serve_forever()\n",
        cert = cert.to_string_lossy(),
        key = key.to_string_lossy(),
    );
    let mut server = std::process::Command::new("python3")
        .args(["-I", "-c", &script])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let browsers = installed(vec![format!("https://127.0.0.1:{port}/")]);
    let error = format!("{:#}", browsers.check().await.unwrap_err());
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(error.contains("CERT"), "{error}");
}

struct Orphan(std::process::Child);

impl Drop for Orphan {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn a_browser_left_by_a_peer_that_died_is_stopped_and_its_profile_removed() {
    let browsers = installed(Vec::new());
    let home = tempfile::Builder::new()
        .prefix("owc test with spaces")
        .tempdir()
        .unwrap();
    let mut gone = std::process::Command::new("true").spawn().unwrap();
    let dead = gone.id();
    gone.wait().unwrap();
    let profile = home.path().join(format!("owc-browser-{dead}-left"));
    std::fs::create_dir_all(&profile).unwrap();
    let folder = browsers.folder();
    let mut orphan = Orphan(
        std::process::Command::new(folder.join("chrome-headless-shell"))
            .env("LD_LIBRARY_PATH", folder.join("lib"))
            .env("FONTCONFIG_FILE", "/dev/null")
            .arg("--no-sandbox")
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--remote-debugging-port=0")
            .arg("about:blank")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = orphan.0.stderr.take().unwrap();
    let (listening, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("DevTools listening on") {
                let _ = listening.send(());
            }
        }
    });
    heard
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the browser did not start listening");
    let mine = home
        .path()
        .join(format!("owc-browser-{}-mine", std::process::id()));
    std::fs::create_dir_all(&mine).unwrap();
    owc_browser::sweep_profiles(home.path());
    let stopped = (0..600).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        orphan.0.try_wait().unwrap().is_some()
    });
    assert!(stopped, "the orphaned browser is still running");
    assert!(!profile.exists());
    assert!(mine.exists());
}

#[test]
fn a_missing_changed_or_unrunnable_file_means_the_browser_must_be_installed_again() {
    let home = tempfile::tempdir().unwrap();
    let browsers = fake_install(home.path());
    assert!(browsers.installed());
    let executable = browsers.folder().join("chrome-headless-shell");
    let mode = |mode| {
        std::fs::set_permissions(
            &executable,
            std::os::unix::fs::PermissionsExt::from_mode(mode),
        )
        .unwrap()
    };
    mode(0o644);
    assert!(!browsers.installed());
    mode(0o755);
    assert!(browsers.installed());
    std::fs::write(browsers.folder().join("fonts/Sans.ttf"), "changed").unwrap();
    assert!(!browsers.installed());
    std::fs::remove_file(browsers.folder().join("fonts/Sans.ttf")).unwrap();
    assert!(!browsers.installed());
}

#[tokio::test]
async fn an_install_waits_for_another_install_to_finish() {
    let home = tempfile::tempdir().unwrap();
    let browsers = fake_install(home.path());
    std::fs::remove_file(browsers.folder().join(".installed")).unwrap();
    let held = std::fs::File::create(home.path().join(".install.lock")).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let waiting = tokio::spawn({
        let browsers = browsers.clone();
        async move { browsers.install().await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !waiting.is_finished(),
        "the install did not wait for the lock"
    );
    let finished = fake_install(home.path());
    drop(held);
    let folder = waiting.await.unwrap().unwrap();
    assert_eq!(folder, finished.folder());
    assert!(finished.installed());
}

#[test]
fn the_sweep_only_stops_the_browser_that_used_a_dead_peers_profile() {
    let home = tempfile::tempdir().unwrap();
    let mut gone = std::process::Command::new("true").spawn().unwrap();
    let dead = gone.id();
    gone.wait().unwrap();
    let profile = home.path().join(format!("owc-browser-{dead}-decoy"));
    std::fs::create_dir_all(&profile).unwrap();
    let mut decoy = std::process::Command::new("python3")
        .args(["-c", "import time; time.sleep(30)"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .spawn()
        .unwrap();
    owc_browser::sweep_profiles(home.path());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        decoy.try_wait().unwrap().is_none(),
        "the sweep stopped a process that is not a browser"
    );
    decoy.kill().unwrap();
    decoy.wait().unwrap();
    assert!(!profile.exists());
}

#[tokio::test]
async fn sandbox_failure_returns_sandbox_unavailable_and_retries_only_when_opted_in() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("invocations.log");
    let (_, sum) = pin().archive().unwrap();
    let browsers = Browsers {
        home: home.path().to_owned(),
        archives: String::new(),
        pages: vec!["http://127.0.0.1:9/".into()],
        allow_no_sandbox: false,
    };
    let folder = browsers.folder();
    std::fs::create_dir_all(folder.join("fonts")).unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"--no-sandbox\" ]; then\n    echo 'retried with no-sandbox' >&2\n    exit 2\n  fi\ndone\necho 'FATAL:zygote_host_impl_linux.cc(128)] No usable sandbox!' >&2\nexit 1\n",
        log.display()
    );
    let executable = folder.join("chrome-headless-shell");
    std::fs::write(&executable, &script).unwrap();
    std::fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(
        folder.join(".installed"),
        format!("{sum}\n{} deadbeef chrome-headless-shell\n", script.len()),
    )
    .unwrap();
    assert!(browsers.installed());

    let err = browsers.check().await.unwrap_err();
    assert!(err.is::<owc_browser::SandboxUnavailable>(), "{err:#}");
    assert!(!err.is::<owc_browser::DidNotStart>(), "{err:#}");
    let first_log = std::fs::read_to_string(&log).unwrap();
    let first_lines: Vec<&str> = first_log.lines().collect();
    assert!(!first_lines.is_empty(), "{first_log}");
    assert!(
        first_lines
            .iter()
            .all(|line| !line.contains("--no-sandbox")),
        "{first_log}"
    );

    browsers.set_allow_no_sandbox(true).unwrap();
    let retry_err = browsers.check().await.unwrap_err();
    assert!(retry_err.is::<owc_browser::DidNotStart>(), "{retry_err:#}");
    assert!(
        retry_err.to_string().contains("retried with no-sandbox"),
        "{retry_err:#}"
    );
    let second_log = std::fs::read_to_string(&log).unwrap();
    let second_lines: Vec<&str> = second_log.lines().collect();
    let new_lines = &second_lines[first_lines.len()..];
    assert!(new_lines.len() >= 2, "{second_log}");
    assert!(!new_lines[0].contains("--no-sandbox"), "{second_log}");
    assert!(
        new_lines.last().unwrap().contains("--no-sandbox"),
        "{second_log}"
    );
}
