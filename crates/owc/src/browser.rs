use std::sync::Arc;
use std::time::{Duration, SystemTime};

use owc_browser::{Browsers, DidNotStart, SandboxUnavailable, pin};
use owc_control::BrowserCheck;
use tokio::sync::Notify;

use crate::replication::Replication;

const FIRST_WAIT: Duration = Duration::from_secs(5);
const SANDBOX_LONGEST_WAIT: Duration = Duration::from_secs(15);
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

pub(crate) async fn keep_checking(
    browsers: Browsers,
    replication: Arc<Replication>,
    recheck: Arc<Notify>,
) {
    let mut initial = replication.browser_check();
    initial.allow_no_sandbox = browsers.allows_no_sandbox();
    replication.set_browser_check(initial);
    let mut wait = FIRST_WAIT;
    let mut reinstalled = false;
    let mut held = None;
    loop {
        let result = async {
            if held.is_none() {
                held = Some(browsers.hold().await?);
            }
            browsers.install().await?;
            browsers.check().await
        }
        .await;
        if let Err(error) = &result
            && error.is::<DidNotStart>()
            && !error.is::<SandboxUnavailable>()
            && !reinstalled
            && damaged(&browsers).await
        {
            match browsers.reinstall().await {
                Ok(_) => {
                    reinstalled = true;
                    tracing::warn!(problem = format!("{error:#}"), "browser reinstalled");
                    continue;
                }
                Err(failure) => {
                    tracing::error!(error = format!("{failure:#}"), "browser reinstall failed");
                }
            }
        }
        let checked_at = SystemTime::UNIX_EPOCH
            .elapsed()
            .map(|elapsed| elapsed.as_secs())
            .ok();
        let mut check = BrowserCheck {
            version: pin().version.into(),
            checked_at,
            ..Default::default()
        };
        match result {
            Ok(proof) => {
                tracing::info!(page = %proof.page, browser = %proof.browser, "browser checked");
                check.page = Some(proof.page);
                check.browser = Some(proof.browser);
                check.sandbox_blocked = false;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                replication.set_browser_check(check);
                match browsers.remove_unused().await {
                    Ok(removed) => {
                        for version in removed {
                            tracing::info!(%version, "browser removed");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "browser cleanup failed");
                    }
                }
                wait = FIRST_WAIT;
                recheck.notified().await;
            }
            Err(error) => {
                let is_sandbox = error.is::<SandboxUnavailable>();
                let problem = if is_sandbox {
                    format!(
                        "{error}. To let this peer render pages without the browser sandbox, run `owc browser allow-without-sandbox`"
                    )
                } else {
                    format!("{error:#}")
                };
                let cap = if is_sandbox {
                    SANDBOX_LONGEST_WAIT
                } else {
                    LONGEST_WAIT
                };
                let delay = wait.min(cap);
                tracing::warn!(
                    problem = %problem,
                    retry_in_seconds = delay.as_secs(),
                    "browser check failed"
                );
                check.problem = Some(problem);
                check.sandbox_blocked = is_sandbox;
                check.allow_no_sandbox = browsers.allows_no_sandbox();
                replication.set_browser_check(check);
                tokio::select! {
                    _ = recheck.notified() => {
                        wait = FIRST_WAIT;
                    }
                    _ = tokio::time::sleep(delay) => {
                        wait = (delay * 2).min(cap);
                    }
                }
            }
        }
    }
}

async fn damaged(browsers: &Browsers) -> bool {
    let browsers = browsers.clone();
    tokio::task::spawn_blocking(move || !browsers.intact())
        .await
        .unwrap_or(false)
}
