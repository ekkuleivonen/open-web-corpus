use std::future::Future;
use std::path::Path;
use std::time::Duration;

use owc_control::Client;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

pub const LONGEST_WAIT: Duration = Duration::from_secs(300);
const STEP: Duration = Duration::from_millis(10);

pub async fn until<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    finished(what, async {
        loop {
            if let Some(found) = check().await {
                return found;
            }
            sleep(STEP).await;
        }
    })
    .await
}

pub async fn finished<F: Future>(what: &str, future: F) -> F::Output {
    timeout(LONGEST_WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("gave up waiting for {what}"))
}

pub async fn peer_answers<T>(data: &Path, peer: &JoinHandle<T>) {
    until("the peer to answer", || async {
        assert!(!peer.is_finished(), "the peer stopped before it answered");
        Client::connect(data).await.ok()?.status().await.ok()?;
        Some(())
    })
    .await
}

pub async fn complete(data: &Path) {
    let mut last: Option<owc_control::BrowserCheck> = None;
    let waited = timeout(LONGEST_WAIT, async {
        loop {
            if let Ok(client) = Client::connect(data).await
                && let Ok(status) = client.status().await
                && let Some(browser) = status.browser
            {
                if browser.complete() {
                    return;
                }
                last = Some(browser);
            }
            sleep(STEP).await;
        }
    })
    .await;
    if waited.is_err() {
        let detail = match last {
            Some(browser) => browser
                .problem
                .clone()
                .unwrap_or_else(|| format!("incomplete browser check: {browser:?}")),
            None => "no status response".to_owned(),
        };
        panic!("gave up waiting for the peer to prove its browser: {detail}");
    }
}
