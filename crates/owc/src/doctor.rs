use std::sync::Arc;

use owc_control::{DoctorReport, Problem};
use owc_crawl::CrawlStore;
use owc_store::Readers;

use crate::running_peer::{RunningPeer, health::damaged};

pub(crate) async fn examine(
    peer_id: String,
    store: Arc<CrawlStore>,
    running_peer: Arc<RunningPeer>,
    readers: Arc<Readers>,
    one: tokio::sync::OwnedMutexGuard<()>,
) -> Result<DoctorReport, String> {
    let mut report = DoctorReport {
        peer_id,
        ..Default::default()
    };
    let checkpoints = running_peer.dispatch_keys().await;
    let files = Arc::clone(&running_peer);
    let dir = running_peer.dir().to_owned();
    let damaged_store = store.clone();
    let (captures, sql_segments, sealed, mut problems) = tokio::task::spawn_blocking(move || {
        let _one = one;
        let mut problems = Vec::new();
        if store.is_broken() {
            problems.push(Problem {
                what: "local store".into(),
                detail: "an earlier write failed; the store must be opened again".into(),
                next: crate::running_peer::health::KEEP.into(),
            });
        }
        for (site, file) in store.with_store(|s| s.damaged_files()) {
            problems.push(Problem {
                what: format!("damaged file for {site}"),
                detail: file,
                next: crate::running_peer::health::KEEP.into(),
            });
        }
        for detail in files.damaged_lists() {
            problems.push(Problem {
                what: "damaged list".into(),
                detail,
                next: crate::running_peer::health::KEEP.into(),
            });
        }
        if let Err(error) = checkpoints {
            problems.push(damaged(&dir.join("dispatch"), error));
        }
        for (key, file) in files.damaged_checkpoints() {
            problems.push(Problem {
                what: if key.is_empty() {
                    "damaged crawl checkpoint".into()
                } else {
                    format!("damaged crawl checkpoint for {key}")
                },
                detail: file,
                next: crate::running_peer::health::KEEP.into(),
            });
        }
        files.check_segment_files(&mut problems);
        let captures = captures(&store, &mut problems);
        let sql_segments = {
            let _reading = readers.enter();
            match owc_store::snapshot(&dir) {
                Ok(segments) => segments
                    .iter()
                    .filter(|p| p.archives.iter().any(|a| a.count() > 0))
                    .count() as u64,
                Err(error) => {
                    problems.push(damaged(&dir.join("parts"), error));
                    0
                }
            }
        };
        if let Err(detail) = readers.check_text() {
            problems.push(Problem {
                what: "text index".into(),
                detail,
                next: "nothing: the peer is building it again from the saved inputs".into(),
            });
        }
        let sealed = files
            .sealed_chunks(&mut problems)
            .map_err(|error| format!("listing sealed chunks: {error:#}"))?;
        Ok::<_, String>((captures, sql_segments, sealed, problems))
    })
    .await
    .map_err(|error| error.to_string())??;
    running_peer.mend_damaged().await;
    let still = damaged_store.with_store(|s| s.damaged_chunks());
    for file in sealed.iter().filter(|file| !file.intact) {
        if still
            .iter()
            .all(|(_, path)| path.display().to_string() != file.path)
        {
            for problem in &mut problems {
                if problem.what == file.path || problem.detail.contains(&file.path) {
                    problem.next = crate::running_peer::health::MENDED.into();
                }
            }
        }
    }
    report.chunks = running_peer.chunk_health();
    report.captures = captures;
    report.sql_segments = sql_segments;
    report.sealed = sealed;
    report.problems = problems;
    Ok(report)
}

fn captures(store: &CrawlStore, problems: &mut Vec<Problem>) -> u64 {
    let mut count = 0;
    for segment in store.with_store(|s| s.segments()) {
        let check = store.with_store(|s| {
            if s.paused(&segment.site).is_some() {
                return Ok(None);
            }
            s.segment_check(&segment)
        });
        let check = match check {
            Ok(Some(check)) => check,
            Ok(None) => continue,
            Err(error) => {
                problems.push(Problem {
                    what: format!("captures of {segment}"),
                    detail: error.to_string(),
                    next: crate::running_peer::health::KEEP.into(),
                });
                continue;
            }
        };
        let result = check.run().or_else(|_| {
            match store.with_store(|store| store.segment_check(check.segment()))? {
                Some(again) => again.run(),
                None => Ok(0),
            }
        });
        match result {
            Ok(n) => count += n,
            Err(error) => problems.push(Problem {
                what: format!("captures of {}", check.segment()),
                detail: error.to_string(),
                next: crate::running_peer::health::KEEP.into(),
            }),
        }
    }
    count
}
