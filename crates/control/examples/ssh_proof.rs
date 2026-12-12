#[cfg(not(unix))]
fn main() {
    panic!("the SSH proof needs Unix sockets");
}

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use owc_control::{Client, Value};
    use std::io::{self, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use tokio::sync::Notify;

    fn barrier(message: &str, expected: &str) -> io::Result<()> {
        println!("{message}");
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        assert_eq!(line.trim(), expected);
        Ok(())
    }

    let mut args = std::env::args().skip(1);
    let action = args.next().unwrap();
    let path = args.next().unwrap();
    if action == "relay" {
        let mut socket = UnixStream::connect(path)?;
        let mut input = socket.try_clone()?;
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut input);
            let _ = input.shutdown(Shutdown::Both);
        });
        io::copy(&mut socket, &mut io::stdout().lock())?;
        return Ok(());
    }

    let client = Client::from_stream(tokio::net::UnixStream::connect(path).await?);
    match action.as_str() {
        "status" => {
            let status = client.status().await?;
            assert_eq!(status.network_id.as_deref().unwrap(), args.next().unwrap());
            assert_eq!(status.peer_id, args.next().unwrap());
            println!("verified peer {}", status.peer_id);
        }
        "admin" => {
            let member = args.next().unwrap();
            let record = client.member_make_admin(member.clone()).await?;
            assert!(record.admins.contains(&member));
        }
        "stream" => {
            let mut frames = 0;
            let mut rows = 0;
            let text = Value::Text("x".repeat(4096));
            client
                .sql(
                    "SELECT value, repeat('x', 4096) FROM generate_series(1, 1024) ORDER BY value"
                        .into(),
                    |part| {
                        frames += 1;
                        for row in part.rows {
                            rows += 1;
                            assert_eq!(row.len(), 2);
                            assert_eq!(row[0], Value::Integer(rows));
                            assert_eq!(row[1], text);
                        }
                    },
                )
                .await?;
            assert_eq!(rows, 1024);
            assert!(frames > 1);
            println!("{rows} rows, {frames} frames, complete");
        }
        "cancel" | "break" => {
            let first = Notify::new();
            let mut started = false;
            let query = client.sql(
                "SELECT repeat('x', 8192) FROM generate_series(1, 8000)".into(),
                |part| {
                    if !started && !part.rows.is_empty() {
                        started = true;
                        first.notify_one();
                    }
                },
            );
            tokio::pin!(query);
            tokio::select! {
                biased;
                () = first.notified() => (),
                result = &mut query => panic!("query ended before interruption: {result:?}"),
            }
            barrier("streaming", &action)?;
            if action == "break" {
                let error = query.await.unwrap_err();
                assert!(!matches!(error, owc_control::ClientError::Remote(_)));
                println!("interrupted: {error}");
            }
        }
        _ => panic!("unknown action"),
    }
    if action == "cancel" {
        barrier("cancelled", "released")?;
    }
    Ok(())
}
