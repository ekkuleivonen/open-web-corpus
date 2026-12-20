#[path = "../../test_peer.rs"]
mod test_peer;

#[path = "../../parse_program.rs"]
mod parse_program;
#[allow(dead_code)]
#[path = "../../saved_responses.rs"]
mod saved_responses;

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use owc_parse::ParseLimits;
use owc_query::{QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Readers, Segment, Store, build_missing_rows};

const HISTORY: &str = "WITH history AS (
    SELECT capture_id AS newer,
           lag(capture_id) OVER (PARTITION BY url ORDER BY observed_at, capture_id) AS older
    FROM captures
)
SELECT count(*) AS compared,
       count(*) FILTER (WHERE prev.name IS DISTINCT FROM curr.name
                            OR prev.text_direct IS DISTINCT FROM curr.text_direct) AS changed
FROM history h JOIN dom prev ON h.older = prev.capture_id
JOIN dom curr ON h.newer = curr.capture_id AND prev.node_index = curr.node_index";

const TRIPLES: &str = "WITH sequences AS (
    SELECT a.name AS first_tag, b.name AS second_tag, c.name AS third_tag, count(*) AS n
    FROM dom a JOIN dom b ON a.capture_id = b.capture_id AND b.node_index = a.node_index + 1
    JOIN dom c ON b.capture_id = c.capture_id AND c.node_index = b.node_index + 1
    WHERE a.name IS NOT NULL AND b.name IS NOT NULL AND c.name IS NOT NULL
    GROUP BY a.name, b.name, c.name
)
SELECT count(*) AS different_sequences, sum(n) AS matched, max(n) AS most_frequent FROM sequences";

async fn answer(dir: &Path, sql: &str, limits: QueryLimits) -> Vec<Vec<Value>> {
    let started = Instant::now();
    let mut answer = ask(dir, sql, limits, &Readers::new()).await.unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    println!(
        "{} MiB query pool, {:?}: {rows:?}",
        limits.memory >> 20,
        started.elapsed()
    );
    rows
}

#[tokio::test]
#[ignore]
async fn comparing_captures_and_counting_tag_sequences_give_the_same_answers_after_spilling() {
    let dir = test_peer::folder().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let segment = Segment::from_key("wikipedia.org");
    let pages: Vec<_> = saved_responses::saved_responses()
        .iter()
        .filter(|page| {
            page.url.contains(".wikipedia.org/")
                && page.actual.as_deref() == Some("html")
                && page.status == Some(200)
        })
        .take(12)
        .collect();
    assert_eq!(pages.len(), 12);
    for capture in 0..148 {
        for page in &pages {
            let mut record =
                CaptureRecord::new(&page.url, 1_780_000_000_000_000_000 + capture, "wiki");
            record.http_status = page.status;
            record.format = Some("html".into());
            record.response_headers = vec![owc_store::header(
                b"content-type",
                b"text/html; charset=utf-8",
            )];
            store
                .record_response(&segment, record, Some(&page.body), Some(&page.body))
                .unwrap();
        }
        if capture % 4 == 3 {
            store.finish_index(&segment).unwrap();
        }
    }
    let program = parse_program::parse_program(ParseLimits::default());
    build_missing_rows(dir.path(), &program, &AtomicBool::new(false)).unwrap();
    assert!(owc_store::snapshot(dir.path()).unwrap()[0].ranges.len() > 1);
    for (sql, counts) in [
        (HISTORY, vec![16_337_139, 0]),
        (TRIPLES, vec![180, 1_899_432, 392_496]),
    ] {
        let limits = QueryLimits::of_this_machine().unwrap();
        let constrained = QueryLimits {
            memory: limits.memory.min(256 << 20),
            ..limits
        };
        let expected = [counts.into_iter().map(Value::Integer).collect::<Vec<_>>()];
        if limits.memory > constrained.memory {
            assert_eq!(answer(dir.path(), sql, limits).await, expected);
        }
        assert_eq!(answer(dir.path(), sql, constrained).await, expected);
    }
}
