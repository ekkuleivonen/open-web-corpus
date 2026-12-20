use std::sync::Arc;
use std::time::{Duration, SystemTime};

use owc_browser::{Browsers, DidNotStart, pin};
use owc_control::BrowserCheck;
use owc_logs::{Line, Logs};

use crate::replication::Replication;

const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

pub(crate) async fn keep_checking(browsers: Browsers, replication: Arc<Replication>, logs: Logs) {
    let mut wait = FIRST_WAIT;
    let mut reinstalled = false;
    loop {
        let result = match browsers.install().await {
            Ok(_) => browsers.check().await,
            Err(error) => Err(error),
        };
        if let Err(error) = &result
            && error.is::<DidNotStart>()
            && !reinstalled
        {
            reinstalled = true;
            if browsers.uninstall().await.is_ok() {
                logs.write(
                    Line::new("browser_removed_to_reinstall").text("problem", format!("{error:#}")),
                );
                continue;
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
                logs.write(
                    Line::new("browser_checked")
                        .text("page", &proof.page)
                        .text("browser", &proof.browser),
                );
                check.page = Some(proof.page);
                check.browser = Some(proof.browser);
                replication.set_browser_check(check);
                if let Err(error) = browsers.remove_others() {
                    logs.write(
                        Line::new("browser_cleanup_failed").text("error", format!("{error:#}")),
                    );
                }
                return;
            }
            Err(error) => {
                let problem = format!("{error:#}");
                logs.write(
                    Line::new("browser_check_failed")
                        .text("problem", &problem)
                        .number("retry_in_seconds", wait.as_secs()),
                );
                check.problem = Some(problem);
                replication.set_browser_check(check);
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(LONGEST_WAIT);
            }
        }
    }
}
