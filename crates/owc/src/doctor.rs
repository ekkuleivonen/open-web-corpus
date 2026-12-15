use std::sync::Arc;

use owc_control::{DoctorReport, Problem};
use owc_crawl::CrawlStore;
use owc_store::Readers;

use crate::replication::{Replication, health::damaged};

pub(crate) async fn examine(
    peer_id: String,
    store: Arc<CrawlStore>,
    replication: Arc<Replication>,
    readers: Arc<Readers>,
    one: tokio::sync::OwnedMutexGuard<()>,
) -> Result<DoctorReport, String> {
    let mut report = DoctorReport {
        peer_id,
        copies_goal: replication.copies_goal(),
        ..Default::default()
    };
    let files = Arc::clone(&replication);
    let dir = replication.dir().to_owned();
    let (captures, sql_parts, sealed, databases, problems) =
        tokio::task::spawn_blocking(move || {
            let _one = one;
            let mut problems = Vec::new();
            let captures = captures(&store, &mut problems);
            let sql_parts = {
                let _reading = readers.enter();
                match owc_store::snapshot(&dir) {
                    Ok(parts) => parts.len() as u64,
                    Err(error) => {
                        problems.push(damaged(&dir.join("parts"), error));
                        0
                    }
                }
            };
            let mut sealed = files
                .sealed_archives(&mut problems)
                .map_err(|error| format!("listing sealed archives: {error:#}"))?;
            sealed.extend(
                files
                    .sealed_parts(&mut problems)
                    .map_err(|error| format!("listing sealed parsed files: {error:#}"))?,
            );
            let databases = files
                .check_databases(&mut problems)
                .map_err(|error| format!("checking SQLite files: {error:#}"))?;
            Ok::<_, String>((captures, sql_parts, sealed, databases, problems))
        })
        .await
        .map_err(|error| error.to_string())??;
    report.databases = databases;
    report.captures = captures;
    report.sql_parts = sql_parts;
    report.sealed = sealed;
    report.problems = problems;
    Ok(report)
}

fn captures(store: &CrawlStore, problems: &mut Vec<Problem>) -> u64 {
    let checks = match store.with_store(|store| store.part_checks()) {
        Ok(checks) => checks,
        Err(error) => {
            problems.push(Problem {
                what: "signed captures".into(),
                detail: error.to_string(),
                next: crate::replication::health::KEEP.into(),
            });
            return 0;
        }
    };
    let mut count = 0;
    for check in checks {
        let result = check.run().or_else(|_| {
            match store.with_store(|store| store.part_check(check.part()))? {
                Some(again) => again.run(),
                None => Ok(0),
            }
        });
        match result {
            Ok(n) => count += n,
            Err(error) => problems.push(Problem {
                what: format!("captures of {}", check.part()),
                detail: error.to_string(),
                next: crate::replication::health::KEEP.into(),
            }),
        }
    }
    count
}
