use std::time::Duration;

use owc_query::{QueryLimits, ask};
use tokio::time::timeout;

async fn answer(sql: &str, limits: QueryLimits) -> Result<usize, String> {
    let dir = tempfile::tempdir().unwrap();
    let mut answer = ask(dir.path(), sql, limits, &owc_store::Readers::new()).await?;
    let mut rows = 0;
    while let Some(batch) = answer.next_rows().await {
        rows += batch?.len();
    }
    Ok(rows)
}

const SORT: &str = "SELECT value FROM generate_series(1, 3000000) ORDER BY value DESC";

#[tokio::test]
async fn a_sort_that_outgrows_memory_must_fit_in_scratch_space() {
    let limits = QueryLimits {
        memory: 16 << 20,
        scratch: 0,
        ..QueryLimits::of_this_machine().unwrap()
    };
    let refusal = answer(SORT, limits).await.unwrap_err();
    assert!(refusal.contains("more than 16 MiB of memory"), "{refusal}");
    let refusal = answer(
        SORT,
        QueryLimits {
            scratch: 512 << 10,
            ..limits
        },
    )
    .await
    .unwrap_err();
    assert!(
        refusal.contains("512 KiB of temporary disk space"),
        "{refusal}"
    );
    assert_eq!(
        answer(
            SORT,
            QueryLimits {
                scratch: 128 << 20,
                ..limits
            }
        )
        .await,
        Ok(3_000_000)
    );
}

#[tokio::test]
async fn a_query_that_runs_longer_than_its_limit_stops_and_says_so() {
    let limits = QueryLimits {
        time: Duration::from_millis(200),
        ..QueryLimits::of_this_machine().unwrap()
    };
    let refusal = timeout(
        Duration::from_secs(10),
        answer(
            "SELECT count(*) FROM generate_series(1, 1000000000000)",
            limits,
        ),
    )
    .await
    .expect("the query was still running long after its time limit")
    .unwrap_err();
    assert!(refusal.contains("more than 0.2 seconds"), "{refusal}");
}
