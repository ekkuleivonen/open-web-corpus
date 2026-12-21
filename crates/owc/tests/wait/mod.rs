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
    until("the peer to prove its browser", || async {
        let status = Client::connect(data).await.ok()?.status().await.ok()?;
        status.browser?.complete().then_some(())
    })
    .await
}
