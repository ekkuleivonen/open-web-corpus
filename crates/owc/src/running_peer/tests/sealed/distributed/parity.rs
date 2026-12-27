use super::*;
use crate::query_cases::{FETCHES, QUESTIONS, UNSEALED, record};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_questions_match_local_answers_with_site_holders() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let _reader = attach(&reader)?;
    for p in [&first, &second, &reader] {
        for other in [&first, &second] {
            post_to(other, p)?;
        }
    }
    let stores = [attach(&first)?, attach(&second)?];
    for fetch in FETCHES.iter().chain([&UNSEALED]) {
        let site = owc_fetcher::site(&fetch.url.parse().unwrap()).unwrap();
        let holder = reader.service.keep.indexers(&site)[0];
        stores[usize::from(holder == second.id())].with_store(|store| record(store, fetch));
    }
    for (peer, store) in [&first, &second].into_iter().zip(&stores) {
        build(peer, store, RowsPolicy::default()).await?;
    }
    let mut browse = include_str!("browse.sql").to_owned();
    for page in ["product", "table.csv", "links"] {
        let sql = format!("SELECT capture_id FROM pages WHERE url = 'https://example.com/{page}'");
        let ids = reference(&[&first, &second], &sql).await?;
        let Some(Value::Text(id)) = ids.first().and_then(|row| row.first()) else {
            panic!("missing capture ID for {page}")
        };
        browse = browse.replace(&format!("'{page}'"), &format!("'{id}'"));
    }
    let extra = [
        "SELECT url, capture_id FROM captures ORDER BY observed_at DESC, capture_id LIMIT 7 OFFSET 9",
        "SELECT a.url FROM captures a JOIN captures b ON a.url=b.url ORDER BY a.url",
        "SELECT url FROM captures WHERE observed_at = (SELECT max(observed_at) FROM captures)",
        "SELECT url FROM captures UNION ALL SELECT url FROM captures",
        "SELECT a.url, b.url FROM captures a JOIN captures b ON a.crawl=b.crawl WHERE a.site='example.com' AND b.site='example.org'",
        "SELECT count(*) FROM datafusion.public.captures",
        "SELECT (SELECT count(*) FROM captures) AS captures, (SELECT count(*) FROM documents) AS documents",
        "SELECT sum(n) FROM (SELECT count(*) AS n FROM captures) counts",
        "WITH history AS (SELECT url AS capture_id, observed_at FROM captures) SELECT a.observed_at, b.observed_at FROM history a JOIN history b USING (capture_id)",
        "SELECT count(*) FROM captures WHERE byte_length > (SELECT avg(byte_length) FROM captures)",
        "SELECT site, host, count(*), sum(byte_length), min(http_status), max(http_status), avg(byte_length) FROM captures GROUP BY ROLLUP(site, host) ORDER BY site, host",
        "SELECT http_status, count(*) FILTER (WHERE has_body) AS with_body, min(observed_at), max(observed_at), avg(byte_length) FROM captures GROUP BY http_status ORDER BY http_status",
        "SELECT count(*), sum(byte_length), min(http_status), max(http_status), avg(byte_length) FROM captures WHERE http_status = 999",
        "SELECT http_status, count(*) FROM captures WHERE http_status = 999 GROUP BY http_status",
    ];
    let saved = QUESTIONS.iter().chain(&extra).copied();
    let reads = browse.trim().split_terminator(';').map(str::trim);
    for (i, sql) in saved.chain(reads).enumerate() {
        if i == QUESTIONS.len() {
            println!(
                "saved suite: {}",
                serde_json::to_string(&reader.service.sql_status())?
            );
        }
        println!("{sql}");
        let run = start(&reader, sql).await?;
        let answer = local_answer(&[&first, &second], sql).await?;
        assert_eq!(run.answer.columns, answer.columns, "{sql}");
        let (found, _) = collect(run).await?;
        let local = rows(answer).await;
        if i >= QUESTIONS.len() + extra.len() {
            assert!(!local.is_empty(), "{sql}");
        }
        if sql.contains("ORDER BY") {
            assert_eq!(found, local, "{sql}");
        } else {
            assert_eq!(sorted(found), sorted(local), "{sql}");
        }
    }
    let repeated = ["SELECT url FROM captures"; 33].join(" UNION ALL ");
    let before = first.service.sql.plans.lock().unwrap().len();
    fails(&reader, &repeated, "SQL input stream limit").await;
    assert_eq!(first.service.sql.plans.lock().unwrap().len(), before);
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    Ok(())
}
