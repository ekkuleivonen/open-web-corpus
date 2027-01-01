#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;

fn owc_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_owc"))
}

fn compile_fake_exe(dir: &Path, name: &str, source: &str) -> PathBuf {
    let src = dir.join(format!("{name}.rs"));
    let out = dir.join(format!("{name}.exe"));
    fs::write(&src, source).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = std::process::Command::new(rustc)
        .args(["--edition", "2024", "-o"])
        .arg(&out)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}

fn build_zip_and_sums(
    dir: &Path,
    archive_name: &str,
    files: &[(&str, &Path)],
) -> (Vec<u8>, Vec<u8>) {
    let archive_path = dir.join(archive_name);
    let sums_path = dir.join("SHA256SUMS.txt");
    let mut args = vec![
        "-c".to_owned(),
        r#"import hashlib, sys, zipfile
archive_path, sums_path, archive_name = sys.argv[1:4]
pairs = sys.argv[4:]
with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    for i in range(0, len(pairs), 2):
        zf.write(pairs[i + 1], arcname=pairs[i])
with open(archive_path, "rb") as f:
    raw = f.read()
digest = hashlib.sha256(raw).hexdigest()
with open(sums_path, "w", encoding="utf-8") as f:
    f.write(f"{digest}  {archive_name}\n")
"#
        .to_owned(),
        archive_path.to_str().unwrap().to_owned(),
        sums_path.to_str().unwrap().to_owned(),
        archive_name.to_owned(),
    ];
    for (name, path) in files {
        args.push((*name).to_owned());
        args.push(path.to_str().unwrap().to_owned());
    }
    let output = std::process::Command::new("python")
        .args(&args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "python zip builder failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        fs::read(&archive_path).unwrap(),
        fs::read(&sums_path).unwrap(),
    )
}

async fn start_release_server(
    version: &str,
    archive_name: String,
    archive_bytes: Vec<u8>,
    sums_bytes: Vec<u8>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tag_location = format!("/releases/tag/v{version}");
    let sums_route = format!("/releases/download/v{version}/SHA256SUMS.txt");
    let download_route = format!("/releases/download/v{version}/{archive_name}");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let tag_location = tag_location.clone();
            let sums_route = sums_route.clone();
            let download_route = download_route.clone();
            let archive_bytes = archive_bytes.clone();
            let sums_bytes = sums_bytes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/releases/latest" {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: {tag_location}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                } else if path == sums_route {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        sums_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&sums_bytes).await;
                } else if path == download_route {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        archive_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&archive_bytes).await;
                } else {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/releases"), handle)
}

#[tokio::test]
async fn windows_owc_update_replaces_running_locked_exe_from_zip_and_restarts_peer() {
    let root = tempfile::tempdir().unwrap();
    let install_dir = root.path().join("install");
    let build_dir = root.path().join("build");
    let data_dir = root.path().join("data");
    fs::create_dir_all(&install_dir).unwrap();
    fs::create_dir_all(&build_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let installed_owc = install_dir.join("owc.exe");
    fs::copy(owc_bin(), &installed_owc).unwrap();

    let fake_new_owc = compile_fake_exe(
        &build_dir,
        "owc_v9",
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("owc 9.9.9");
        return;
    }
    if let Ok(marker) = std::env::var("OWC_TEST_NEW_MARKER") {
        let _ = std::fs::write(marker, "9.9.9");
    }
    let real = std::env::var("OWC_TEST_REAL_OWC").unwrap();
    let status = std::process::Command::new(real)
        .args(&args)
        .status()
        .unwrap();
    std::process::exit(status.code().unwrap_or(1));
}
"#,
    );

    let target = owc_update::current_target().unwrap();
    assert_eq!(target, "x86_64-pc-windows-msvc");
    let archive_name = owc_update::cli_archive_name(target);
    assert_eq!(archive_name, "owc-x86_64-pc-windows-msvc.zip");
    let (archive_bytes, sums_bytes) =
        build_zip_and_sums(&build_dir, &archive_name, &[("owc.exe", &fake_new_owc)]);
    let (releases_url, server) =
        start_release_server("9.9.9", archive_name, archive_bytes, sums_bytes).await;

    let marker = root.path().join("new-version-started");
    let started = Command::new(&installed_owc)
        .arg("--data")
        .arg(&data_dir)
        .args(["network", "create", "--solo", "--yes"])
        .env("OWC_NO_BROWSER", "1")
        .env("OWC_DIRECT_ONLY", "1")
        .output()
        .await
        .unwrap();
    assert!(
        started.status.success(),
        "network create --solo failed: stdout={} stderr={}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr)
    );

    let updated = Command::new(&installed_owc)
        .arg("--data")
        .arg(&data_dir)
        .arg("update")
        .env("OWC_RELEASES_URL", &releases_url)
        .env("OWC_NO_BROWSER", "1")
        .env("OWC_DIRECT_ONLY", "1")
        .env("OWC_TEST_REAL_OWC", owc_bin())
        .env("OWC_TEST_NEW_MARKER", &marker)
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&updated.stdout);
    let stderr = String::from_utf8_lossy(&updated.stderr);
    assert!(
        updated.status.success(),
        "owc update failed: stdout={stdout} stderr={stderr}"
    );
    assert!(stdout.contains("to 9.9.9"), "stdout={stdout}");
    assert!(stdout.contains("Restarted the peer."), "stdout={stdout}");
    assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "9.9.9");

    let version_out = Command::new(&installed_owc)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(version_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version_out.stdout).trim(),
        "owc 9.9.9"
    );

    let status_out = Command::new(owc_bin())
        .arg("--data")
        .arg(&data_dir)
        .arg("status")
        .output()
        .await
        .unwrap();
    assert!(
        status_out.status.success(),
        "peer not running after update: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );

    let _ = Command::new(owc_bin())
        .arg("--data")
        .arg(&data_dir)
        .args(["peer", "stop"])
        .output()
        .await;
    server.abort();
}

#[tokio::test]
async fn windows_desktop_update_replaces_locked_owc_exe_and_desktop_exe_from_zip() {
    let root = tempfile::tempdir().unwrap();
    let install_dir = root.path().join("Open Web Corpus");
    let build_dir = root.path().join("build");
    fs::create_dir_all(&install_dir).unwrap();
    fs::create_dir_all(&build_dir).unwrap();

    let old_owc = compile_fake_exe(
        &build_dir,
        "old_owc",
        r#"fn main() {
    if std::env::args().nth(1).as_deref() == Some("--hold") {
        println!("holding");
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    println!("owc 0.1.0");
}
"#,
    );
    let new_owc = compile_fake_exe(
        &build_dir,
        "new_owc",
        r#"fn main() {
    println!("owc 9.9.9");
}
"#,
    );
    let new_desktop = compile_fake_exe(
        &build_dir,
        "new_desktop",
        r#"fn main() {
    println!("desktop 9.9.9");
}
"#,
    );
    let license = build_dir.join("LICENSE");
    fs::write(&license, b"MIT License\n").unwrap();

    fs::copy(&old_owc, install_dir.join("owc.exe")).unwrap();
    fs::copy(&old_owc, install_dir.join("owc-desktop.exe")).unwrap();

    let mut owc_holder = Command::new(install_dir.join("owc.exe"))
        .arg("--hold")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut desktop_holder = Command::new(install_dir.join("owc-desktop.exe"))
        .arg("--hold")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    for holder in [&mut owc_holder, &mut desktop_holder] {
        let mut line = [0u8; 7];
        tokio::time::timeout(
            Duration::from_secs(5),
            holder.stdout.as_mut().unwrap().read_exact(&mut line),
        )
        .await
        .unwrap()
        .unwrap();
    }

    let target = owc_update::current_target().unwrap();
    let archive_name = owc_update::desktop_archive_name(target);
    assert_eq!(
        archive_name,
        "open-web-corpus-desktop-x86_64-pc-windows-msvc.zip"
    );
    let (archive_bytes, sums_bytes) = build_zip_and_sums(
        &build_dir,
        &archive_name,
        &[
            ("owc.exe", &new_owc),
            ("owc-desktop.exe", &new_desktop),
            ("LICENSE", &license),
        ],
    );
    let (releases_url, server) =
        start_release_server("9.9.9", archive_name, archive_bytes, sums_bytes).await;

    let staged = owc_update::stage_desktop(
        &owc_update::ReleaseSource::new(&releases_url),
        "0.1.0",
        "9.9.9",
        target,
        None,
        false,
    )
    .await
    .unwrap();
    let install =
        owc_update::check_desktop_install_target(&install_dir.join("owc-desktop.exe")).unwrap();
    assert!(matches!(
        install,
        owc_update::DesktopInstall::WindowsDir { .. }
    ));
    let relaunch = owc_update::install_staged_desktop(&staged, &install).unwrap();
    assert_eq!(
        fs::canonicalize(&relaunch).unwrap(),
        fs::canonicalize(install_dir.join("owc-desktop.exe")).unwrap()
    );

    let owc_out = Command::new(install_dir.join("owc.exe"))
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&owc_out.stdout).trim(), "owc 9.9.9");

    let desktop_out = Command::new(&relaunch).output().await.unwrap();
    assert_eq!(
        String::from_utf8_lossy(&desktop_out.stdout).trim(),
        "desktop 9.9.9"
    );
    assert_eq!(
        fs::read_to_string(install_dir.join("LICENSE")).unwrap(),
        "MIT License\n"
    );

    for holder in [&mut owc_holder, &mut desktop_holder] {
        let _ = holder.kill().await;
        let _ = holder.wait().await;
    }
    owc_update::cleanup_install_dir(&relaunch);
    let leftovers: Vec<_> = fs::read_dir(&install_dir)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(".owc-update-"))
        })
        .collect();
    assert!(leftovers.is_empty(), "leftover update files: {leftovers:?}");
    server.abort();
}
