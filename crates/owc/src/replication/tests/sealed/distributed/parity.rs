use super::*;
use crate::query_cases::{FETCHES, QUESTIONS, UNSEALED, record};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_questions_match_local_answers_with_split_url_histories() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let first = Peer::new(&net, &lookup).await;
    let second = Peer::new(&net, &lookup).await;
    let reader = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let stores = [attach(&first)?, attach(&second)?];
    for (n, fetch) in FETCHES.iter().chain([&UNSEALED]).enumerate() {
        stores[n % 2].with_store(|store| record(store, fetch));
    }
    for peer in [&first, &second, &reader] {
        settings(peer, r#"{"offered_roles":["compute:sql"]}"#)?;
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    for (peer, store) in [&first, &second].into_iter().zip(&stores) {
        build(peer, store, RowsPolicy::default()).await?;
        publish(peer).await?;
    }
    let extra = [
        "SELECT a.url FROM captures a JOIN captures b ON a.url=b.url ORDER BY a.url",
        "SELECT url FROM captures WHERE observed_at = (SELECT max(observed_at) FROM captures)",
        "SELECT url FROM captures UNION ALL SELECT url FROM captures",
        "SELECT a.url, b.url FROM captures a JOIN captures b ON a.crawl=b.crawl WHERE a.site='example.com' AND b.site='example.org'",
        "SELECT count(*) FROM datafusion.public.captures",
        "SELECT count(*) FROM captures WHERE byte_length > (SELECT avg(byte_length) FROM captures)",
    ];
    for &sql in QUESTIONS.iter().chain(&extra) {
        println!("{sql}");
        let run = start(&reader, sql).await?;
        let (found, _) = collect(run).await?;
        let local = reference(&[&first, &second], sql).await?;
        if sql.contains("ORDER BY") {
            assert_eq!(found, local, "{sql}");
        } else {
            assert_eq!(sorted(found), sorted(local), "{sql}");
        }
    }
    assert!(owc_store::snapshot(reader.dir.path())?.is_empty());
    println!("{:?}", reader.service.sql_status());
    Ok(())
}
