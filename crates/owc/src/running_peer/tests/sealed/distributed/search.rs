use super::*;
use std::sync::atomic::AtomicBool;

fn add(store: &CrawlStore, url: &str, at: i64, html: &str) -> Result<()> {
    let segment = Segment::of(&url.parse().unwrap())?;
    add_to(store, &segment, url, at, html)
}

fn add_to(store: &CrawlStore, segment: &Segment, url: &str, at: i64, html: &str) -> Result<()> {
    let mut record = CaptureRecord::new(url, at, "search");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = Some(html.as_bytes());
    store.with_store(|s| s.record_response(segment, record, body, body))?;
    Ok(())
}

pub(in crate::running_peer::tests) fn build_text(peer: &Peer, store: &CrawlStore) -> Result<()> {
    let running = AtomicBool::new(false);
    Ok(owc_store::build_missing_text(
        peer.dir.path(),
        store.readers(),
        &running,
    )?)
}

fn share(peers: &[&Peer], holders: &[&Peer]) {
    let ids: Vec<_> = holders.iter().map(|peer| peer.id()).collect();
    for peer in peers {
        let mut offers = offers(&ids);
        for offer in &mut offers {
            offer.storage = 1 << 40;
        }
        peer.service.keep.refresh(offers);
    }
}

async fn peers<const N: usize>() -> Result<([Peer; N], Vec<Arc<CrawlStore>>)> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = Vec::new();
    for _ in 0..N {
        let peer = Peer::new(&net, &lookup).await;
        peers.push(with_board(peer, &[], &net, &lookup).await?);
    }
    let stores = peers.iter().map(attach).collect::<Result<_>>()?;
    let Ok(peers) = peers.try_into() else {
        unreachable!()
    };
    Ok((peers, stores))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_gives_the_same_answer_however_many_indexers_share_it() -> Result<()> {
    let ([a, b, c, reader], stores) = peers().await?;
    let holders = [&a, &b, &c];
    for (peer, store) in holders.into_iter().zip(&stores) {
        for n in 0..48 {
            let html = format!(
                "<title>Page {n}</title><p>{} {}</p>",
                "rare ".repeat(n % 3),
                "common other ".repeat(1 + n % 5)
            );
            add(store, &format!("https://site{}.test/{n}", n % 12), 1, &html)?;
        }
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
    }
    let best = "SELECT url, title, score, snippet FROM search('common rare') \
                ORDER BY score DESC LIMIT 7";
    let sites = "SELECT url, score FROM search('common') \
                 WHERE site IN ('site1.test', 'site2.test', 'site3.test') ORDER BY score DESC LIMIT 5";
    let every = "SELECT count(*) FROM search('rare')";
    let joined = "SELECT s.url, d.text FROM search('\"rare common\"') s \
                  JOIN dom d USING (capture_id) WHERE d.name = 'title' ORDER BY s.url";
    let mut answers = Vec::new();
    for count in 1..=3 {
        share(&[&a, &b, &c, &reader], &holders[..count]);
        for (at, (sql, rows)) in [(best, 7), (sites, 5), (every, 1), (joined, 32)]
            .into_iter()
            .enumerate()
        {
            let run = start(&reader, sql).await?;
            let workers = run.workers().len();
            assert!(workers == count || at == 1, "{workers} of {count}: {sql}");
            let status = run.status.to_string();
            let captures = if at == 1 { "12 of 12" } else { "48 of 48" };
            assert!(status.contains(captures), "{status}");
            let found = collect(run).await?.0;
            assert_eq!(found.len(), rows, "{sql}");
            match answers.get(at) {
                Some(first) => assert_eq!(&found, first, "{count}: {sql}"),
                None => answers.push(found),
            }
        }
    }
    assert_eq!(answers[2], [[Value::Integer(32)]]);
    let plans: String = holders
        .iter()
        .map(|peer| peer.service.sql.plans.lock().unwrap().join("\n"))
        .collect();
    assert!(plans.contains("most=7"), "{plans}");
    assert!(plans.contains("most=5"), "{plans}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_says_how_far_the_text_index_has_got() -> Result<()> {
    let ([a, reader], stores) = peers().await?;
    share(&[&a, &reader], &[&a]);
    add(&stores[0], "https://site.test/1", 1, "some words")?;
    build(&a, &stores[0], RowsPolicy::default()).await?;
    build_text(&a, &stores[0])?;
    add(&stores[0], "https://site.test/2", 1, "some words")?;
    build(&a, &stores[0], RowsPolicy::default()).await?;
    for site in ["", " WHERE site = 'site.test'"] {
        for (sql, ready, rows) in [
            (format!("SELECT url FROM search('words'){site}"), 1, 1),
            (format!("SELECT url FROM captures{site}"), 2, 2),
        ] {
            for peer in [&a, &reader] {
                let run = start(peer, &sql).await?;
                let status = run.status.to_string();
                assert!(status.contains(&format!("{ready} of 2")), "{sql}: {status}");
                assert_eq!(collect(run).await?.0.len(), rows, "{sql}");
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_indexer_that_cannot_search_is_passed_over_and_never_counts_as_no_matches() -> Result<()>
{
    let ([a, b, reader], stores) = peers().await?;
    let holders = [&a, &b];
    share(&[&a, &b, &reader], &holders);
    for (peer, store) in holders.into_iter().zip(&stores) {
        for n in 0..8 {
            add(store, &format!("https://site{n}.test/"), 1, "some words")?;
        }
        build(peer, store, RowsPolicy::default()).await?;
    }
    build_text(&a, &stores[0])?;
    let everywhere = "SELECT count(*) FROM search('words')";
    for peer in [&reader, &a, &b] {
        let run = start(peer, everywhere).await?;
        let status = run.status.to_string();
        assert!(status.starts_with("1 of 2 peers answered"), "{status}");
        assert_eq!(collect(run).await?.0, [[Value::Integer(8)]]);
    }
    for n in 0..8 {
        let sql = format!("{everywhere} WHERE site = 'site{n}.test'");
        let run = start(&b, &sql).await?;
        assert_eq!(collect(run).await?.0, [[Value::Integer(1)]]);
    }
    share(&[&b, &reader], &[&b]);
    fails(&b, everywhere, "text index is not open").await;
    fails(&reader, everywhere, "0 of 1 peers answered").await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_never_finds_a_page_by_an_older_version_in_an_earlier_segment() -> Result<()> {
    let ([a, b, reader], stores) = peers().await?;
    let holders = [&a, &b];
    share(&[&a, &b, &reader], &holders);
    for peer in [&a, &b, &reader] {
        for other in [&a, &b, &reader] {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    let page = "https://site.test/page";
    for (peer, store) in holders.into_iter().zip(&stores) {
        for (key, at, words) in [
            ("site.test", 1, "words before"),
            ("site.test/1", 2, "words after"),
        ] {
            add_to(store, &Segment::from_key(key), page, at, words)?;
        }
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
    }
    a.service.raise_segment_count("site.test", 2).await?;
    let everywhere = "SELECT url, score FROM search('words')";
    let without_a_count = collect(start(&reader, everywhere).await?).await?.0;
    assert_eq!(without_a_count.len(), 1);
    for (word, expected) in [("after", 1), ("before", 0)] {
        let sql = format!("SELECT url FROM search('{word}')");
        let found = collect(start(&reader, &sql).await?).await?.0;
        assert_eq!(found.len(), expected, "{word}");
    }
    for site in ["", " WHERE site = 'site.test'"] {
        for (words, expected) in [("words", 1), ("after", 1), ("before", 0)] {
            for peer in [&a, &b, &reader] {
                let sql = format!("SELECT url FROM search('{words}'){site}");
                let found = collect(start(peer, &sql).await?).await?.0;
                assert_eq!(found.len(), expected, "{sql}");
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_that_matches_too_many_pages_answers_and_says_it_may_show_older_ones() -> Result<()>
{
    let ([a, b, reader], stores) = peers().await?;
    let holders = [&a, &b];
    share(&[&a, &b, &reader], &holders);
    for peer in [&a, &b, &reader] {
        for other in [&a, &b, &reader] {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    for (peer, store) in holders.into_iter().zip(&stores) {
        for n in 0..101 {
            let page = format!("https://site.test/{n}");
            let words = if n == 0 { "rare common" } else { "common" };
            add_to(store, &Segment::from_key("site.test"), &page, 1, words)?;
        }
        let page = "https://site.test/0";
        add_to(store, &Segment::from_key("site.test/1"), page, 2, "newer")?;
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
    }
    a.service.raise_segment_count("site.test", 2).await?;
    for site in ["", " WHERE site = 'site.test'"] {
        for (word, expected, checked) in [("common", 100..=101, false), ("rare", 0..=0, true)] {
            let sql = format!("SELECT url FROM search('{word}'){site}");
            let run = start(&reader, &sql).await?;
            let status = run.status.clone();
            let found = collect(run).await?.0.len();
            assert!(expected.contains(&found), "{sql}: {found}");
            assert_eq!(status.version_warning().is_none(), checked, "{status}");
            assert_eq!(status.is_complete(), checked, "{status}");
        }
    }
    Ok(())
}

async fn grown_pair() -> Result<([Peer; 3], Vec<Arc<CrawlStore>>)> {
    let (peers, stores) = peers().await?;
    let [a, b, reader] = &peers;
    share(&[a, b, reader], &[a, b]);
    for peer in &peers {
        for other in &peers {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
    }
    add_version(&peers, &stores, "site.test", "site.test", 1)?;
    a.service.raise_segment_count("site.test", 2).await?;
    add_version(&peers, &stores, "site.test/1", "site.test", 2)?;
    Ok((peers, stores))
}

fn add_version(
    peers: &[Peer],
    stores: &[Arc<CrawlStore>],
    key: &str,
    page: &str,
    at: i64,
) -> Result<()> {
    for (peer, store) in peers.iter().zip(stores).take(2) {
        let page = format!("https://{page}/");
        add_to(store, &Segment::from_key(key), &page, at, "words")?;
        owc_store::build_missing_rows(peer.dir.path(), &Default::default())?;
        build_text(peer, store)?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_site_that_begins_its_second_segment_during_a_search_gets_the_warning() -> Result<()> {
    let (peers, stores) = grown_pair().await?;
    let [a, _, reader] = &peers;
    add_version(&peers, &stores, "other.test", "other.test", 1)?;
    a.service.raise_segment_count("other.test", 2).await?;
    let gate = reader.service.reply_gate.lock().await;
    let searching = start(reader, "SELECT url FROM search('words')");
    tokio::pin!(searching);
    let early = timeout(Duration::from_secs(1), &mut searching).await;
    assert!(early.is_err());
    add_version(&peers, &stores, "other.test/1", "other.test", 2)?;
    drop(gate);
    let run = searching.await?;
    let status = run.status.clone();
    let found = collect(run).await?.0.len();
    assert!(found == 2 || !status.is_complete(), "{found}: {status}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_indexer_answers_when_one_fails_during_the_version_check() -> Result<()> {
    for site in ["", " WHERE site = 'site.test'"] {
        let (peers, _stores) = grown_pair().await?;
        let reader = &peers[2];
        let sql = format!("SELECT url FROM search('words'){site}");
        let gate = reader.service.reply_gate.lock().await;
        let searching = start(reader, &sql);
        tokio::pin!(searching);
        let early = timeout(Duration::from_secs(1), &mut searching).await;
        assert!(early.is_err());
        let first = reader.service.keep.indexers("site.test/1")[0];
        let failing = peers.iter().find(|peer| peer.id() == first).unwrap();
        failing.router.shutdown().await?;
        drop(gate);
        assert_eq!(collect(searching.await?).await?.0.len(), 1, "{sql}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_version_that_arrives_during_a_search_is_never_shown_twice_as_complete() -> Result<()> {
    let (peers, stores) = grown_pair().await?;
    let reader = &peers[2];
    let named = " WHERE site IN ('site.test', 'page-1.test')";
    for (n, site) in ["", named].into_iter().enumerate() {
        let page = format!("page-{n}.test");
        let later = format!("{page}/1");
        add_version(&peers, &stores, &page, &page, 1)?;
        peers[0].service.raise_segment_count(&page, 2).await?;
        add_version(&peers, &stores, &later, &format!("{page}/other"), 1)?;
        let sql = format!("SELECT url FROM search('words'){site}");
        let gate = reader.service.reply_gate.lock().await;
        let searching = start(reader, &sql);
        tokio::pin!(searching);
        let early = timeout(Duration::from_secs(1), &mut searching).await;
        assert!(early.is_err());
        let next = reader.service.reply_gate.lock();
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        drop(gate);
        let gate = tokio::select! {
            gate = next => gate,
            _ = &mut searching => unreachable!(),
        };
        let early = timeout(Duration::from_secs(2), &mut searching).await;
        assert!(early.is_err());
        add_version(&peers, &stores, &later, &page, 2)?;
        drop(gate);
        let run = searching.await?;
        assert!(run.status.version_warning().is_some(), "{}", run.status);
        assert_eq!(collect(run).await?.0.len(), 4);
        let run = start(reader, &sql).await?;
        assert!(run.status.is_complete(), "{}", run.status);
        assert_eq!(collect(run).await?.0.len(), 3);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_doctor_finds_a_damaged_text_index_and_has_it_rebuilt() -> Result<()> {
    let ([a], stores) = peers().await?;
    share(&[&a], &[&a]);
    add(&stores[0], "https://site.test/", 1, "some words")?;
    build(&a, &stores[0], RowsPolicy::default()).await?;
    build_text(&a, &stores[0])?;
    assert!(a.doctor().await?.problems.is_empty());
    let versions = a.dir.path().join("index/search");
    let folder = std::fs::read_dir(versions)?.next().unwrap()?.path();
    for file in std::fs::read_dir(folder)? {
        let path = file?.path();
        if path.extension().is_some_and(|ends| ends == "store") {
            use std::io::{Seek, SeekFrom, Write};
            let first = std::fs::read(&path)?[0];
            let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&[first ^ 1])?;
        }
    }
    let problems = a.doctor().await?.problems;
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].what, "text index");
    assert!(build_text(&a, &stores[0]).is_err());
    assert!(a.doctor().await?.problems.is_empty());
    let run = start(&a, "SELECT url FROM search('words')").await?;
    assert_eq!(collect(run).await?.0.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_indexer_answers_when_one_cannot_read_a_page_it_found() -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let ([a, b, reader], stores) = peers().await?;
    let holders = [&a, &b];
    share(&[&a, &b, &reader], &holders);
    for (peer, store) in holders.into_iter().zip(&stores) {
        add(store, "https://site.test/", 1, "some words")?;
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
    }
    let first = reader.service.keep.indexers("site.test")[0];
    let first = if first == a.id() { &a } else { &b };
    let limits = QueryLimits::of_this_machine().unwrap();
    for sql in [
        "SELECT snippet FROM search('words') WHERE site = 'site.test'",
        "SELECT snippet FROM search('words')",
    ] {
        for asker in [&reader, first] {
            let readers = asker.service.readers().unwrap();
            let pause = first.service.readers().unwrap().pause();
            let mut run = start(asker, sql).await?;
            let entered = readers.last_entered();
            let folder = std::fs::read_dir(first.dir.path().join("index/search"))?;
            let folder = folder.map(|entry| entry.unwrap().path()).next().unwrap();
            let store = std::fs::read_dir(folder)?
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ends| ends == "store"))
                .unwrap();
            let whole = std::fs::read(&store)?;
            let mut file = std::fs::OpenOptions::new().write(true).open(&store)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&vec![0xff; whole.len()])?;
            drop(pause);
            let error = run.next_rows().await.unwrap_err();
            let run = run
                .restart(&asker.service, sql, &readers, limits, error)
                .await
                .map_err(anyhow::Error::msg)?;
            let mut run = run;
            let rows = run.next_rows().await.map_err(anyhow::Error::msg)?;
            let expected = vec![vec![Value::Text("some words".into())]];
            assert_eq!(rows, Some(expected), "{sql}");
            assert!(
                readers.clear_of(entered),
                "the failed attempt is still open"
            );
            drop(run);
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&whole)?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn page_text_that_looks_like_a_read_failure_does_not_blame_an_indexer() -> Result<()> {
    let ([a, b], stores) = peers().await?;
    share(&[&a, &b], &[&a]);
    let html = format!(
        "<title>indexer {} could not read its saved data</title>words",
        a.id()
    );
    add(&stores[0], "https://a.test/", 1, &html)?;
    build(&a, &stores[0], RowsPolicy::default()).await?;
    build_text(&a, &stores[0])?;
    let limits = QueryLimits::of_this_machine().unwrap();
    for (asker, store) in [(&a, &stores[0]), (&b, &stores[1])] {
        for change in [
            "CAST(title AS INT)",
            "to_timestamp(title)",
            "to_timestamp(title, '%Y-%m-%d')",
            "to_date(title, '%Y-%m-%d')",
        ] {
            let sql = format!("SELECT {change} FROM search('words')");
            let mut run = start(asker, &sql).await?;
            let error = run.next_rows().await.unwrap_err();
            let again = run
                .restart(&asker.service, &sql, store.readers(), limits, error.clone())
                .await;
            assert_eq!(again.err(), Some(error), "{change}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_sides_of_a_comparison_between_subqueries_ask_their_own_site() -> Result<()> {
    let ([a, reader], stores) = peers().await?;
    share(&[&a, &reader], &[&a]);
    for site in ["a", "b"] {
        add(&stores[0], &format!("https://{site}.test/"), 1, "words")?;
    }
    build(&a, &stores[0], RowsPolicy::default()).await?;
    let sql = "SELECT (SELECT count(*) FROM captures WHERE site = 'a.test') \
               IN (SELECT count(*) FROM captures WHERE site = 'b.test')";
    let rows = collect(start(&reader, sql).await?).await?.0;
    assert_eq!(rows, [[Value::Boolean(true)]]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_first_archiver_hides_no_page_and_reports_no_empty_segment_as_missing() -> Result<()>
{
    let ([a, b, c, reader], stores) = peers().await?;
    let all = [&a, &b, &c, &reader];
    for peer in all {
        for other in all {
            let fleets = &peer.service.fleets;
            fleets.admit(other.id(), other.service.fleets.own)?;
        }
        peer.service.keep.refresh(offers(&[a.id(), b.id()]));
    }
    a.service.raise_segment_count(SITE, 4).await?;
    for segment in 0..2 {
        let key = owc_ranking::segment_key(SITE, segment);
        let url = format!("https://example.com/{segment}");
        for store in &stores[..2] {
            add_to(store, &Segment::from_key(&key), &url, 1, "words")?;
        }
    }
    for (peer, store) in all.into_iter().zip(&stores) {
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
        let board = offers(&[c.id(), a.id(), b.id()]);
        peer.service.keep.refresh(board);
    }
    assert_eq!(reader.service.keep.archivers(SITE)[0], c.id());
    let sql = "SELECT count(*) FROM search('words') WHERE site = 'example.com'";
    for holds_a_capture in [false, true] {
        if holds_a_capture {
            add(&stores[2], "https://example.com/other", 1, "other")?;
        }
        let run = start(&reader, sql).await?;
        let QueryStatus::Holders { missing, .. } = run.status.clone() else {
            panic!("the question read no site")
        };
        assert_eq!(missing, Vec::<String>::new());
        assert_eq!(collect(run).await?.0, [[Value::Integer(2)]]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_and_css_agree_when_a_subquery_names_another_site() -> Result<()> {
    let ([a, b, reader], stores) = peers().await?;
    let holders = [&a, &b];
    share(&[&a, &b, &reader], &holders);
    for (peer, store) in holders.into_iter().zip(&stores) {
        for n in 0..4 {
            let html = format!("<h2>Plan {n}</h2><p>refund terms</p><h2 class='old'>Past</h2>");
            for site in ["one.test", "two.test", "three.test"] {
                add(store, &format!("https://{site}/{n}"), 1, &html)?;
            }
        }
        build(peer, store, RowsPolicy::default()).await?;
        build_text(peer, store)?;
    }
    let heading = |text: &str| vec![Value::Text(text.into())];
    let plans: Vec<_> = (0..4).map(|n| heading(&format!("Plan {n}"))).collect();
    let current = "SELECT d.text FROM search('refund') s JOIN dom d USING (capture_id) \
                   WHERE s.site = 'one.test' AND css(d.node_index, 'h2:not(.old)') ORDER BY 1";
    let also_two = "SELECT DISTINCT d.text FROM captures c JOIN dom d USING (capture_id) \
                    WHERE c.site = 'one.test' AND d.text IN (\
                        SELECT e.text FROM search('refund') s JOIN dom e USING (capture_id) \
                        WHERE s.site = 'two.test' AND css(e.node_index, 'h2:not(.old)')) \
                    ORDER BY 1";
    for (sql, sites) in [(current, 1), (also_two, 2)] {
        let run = start(&reader, sql).await?;
        let QueryStatus::Holders { holders, .. } = run.status.clone() else {
            panic!("the question read no site")
        };
        assert_eq!(holders.len(), sites, "{sql}");
        assert_eq!(collect(run).await?.0, plans, "{sql}");
    }
    Ok(())
}
