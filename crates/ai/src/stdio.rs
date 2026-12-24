use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const MAX_STDERR_BYTES: usize = 8 * 1024;
const EXIT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn spawn_stderr_tail(
    stderr: Option<ChildStderr>,
) -> (Arc<Mutex<String>>, Option<JoinHandle<()>>) {
    let tail = Arc::new(Mutex::new(String::new()));
    let buf_ref = Arc::clone(&tail);
    let task = tokio::spawn(async move {
        let Some(mut stderr) = stderr else {
            return;
        };
        let mut buf = [0u8; 2048];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&buf[..n]);
            if let Ok(mut guard) = buf_ref.lock() {
                guard.push_str(&text);
                if guard.len() > MAX_STDERR_BYTES {
                    let keep_from = guard.len() - MAX_STDERR_BYTES;
                    let mut idx = keep_from;
                    while !guard.is_char_boundary(idx) && idx < guard.len() {
                        idx += 1;
                    }
                    guard.drain(..idx);
                }
            }
        }
    });
    (tail, Some(task))
}

pub(crate) fn spawn_stdin_writer(
    mut stdin: ChildStdin,
) -> (mpsc::UnboundedSender<String>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let task = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err()
                || stdin.write_all(b"\n").await.is_err()
                || stdin.flush().await.is_err()
            {
                break;
            }
        }
    });
    (tx, task)
}

pub(crate) async fn collect_exit_error(
    child: &mut Child,
    stderr_task: &mut Option<JoinHandle<()>>,
    stderr_tail: &Arc<Mutex<String>>,
    shutdown_rx: &mut oneshot::Receiver<()>,
    fallback: &str,
) -> String {
    let status = tokio::select! {
        biased;
        _ = &mut *shutdown_rx => {
            let _ = child.kill().await;
            None
        }
        res = tokio::time::timeout(EXIT_WAIT_TIMEOUT, child.wait()) => {
            match res {
                Ok(Ok(st)) => Some(st),
                _ => {
                    let _ = child.kill().await;
                    None
                }
            }
        }
    };
    if let Some(task) = stderr_task.take() {
        let mut task = task;
        tokio::select! {
            biased;
            _ = &mut *shutdown_rx => {
                task.abort();
            }
            res = tokio::time::timeout(EXIT_WAIT_TIMEOUT, &mut task) => {
                if res.is_err() {
                    task.abort();
                }
            }
        }
    }
    let stderr_text = stderr_tail
        .lock()
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if !stderr_text.is_empty() {
        return stderr_text;
    }
    match status {
        Some(st) => format!("{fallback} ({st})"),
        None => fallback.to_owned(),
    }
}
