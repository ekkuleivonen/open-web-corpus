use super::*;

mod ends;
mod pace;
mod repair;
use crate::discovery::Discovery;
use crate::{parse_program, test_server};
use capture::Live;
use live::Choices;
use owc_control::parsed::Selection;
use owc_crawl::{CrawlOutcome, CrawlRequest, Pattern, archival::WriteResult, crawl_shared};
use owc_logs::Logs;
use owc_query::{QueryLimits, Value, ask};
use owc_store::{CaptureRecord, Part, Readers, RowsBuilder, SignedCapture, Store, hex};
use test_server::TestServer;

fn settings(peer: &Replication, limits: &str) {
    fs::write(peer.dir.join("contribution.json"), limits).unwrap();
}

fn set_contribution(peer: &Replication, id: EndpointId, role: &str, bytes: u64) {
    peer.neighbours.lock().unwrap().set_contribution(
        id,
        Contribution {
            roles: vec![role.into()],
            disk_bytes: Some(bytes),
            ..Default::default()
        },
    );
}

fn writer(
    peer: &Replication,
    network: Option<Arc<Discovery>>,
) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    writer_with_policy(peer, network, Default::default())
}

fn writer_with_policy(
    peer: &Replication,
    network: Option<Arc<Discovery>>,
    policy: owc_store::ArchivePolicy,
) -> Result<(Arc<CrawlStore>, RowsBuilder)> {
    let mut store = Store::open_with(&peer.dir, policy)?;
    let program = parse_program::parse_program(Default::default());
    let readers = Readers::new();
    let builder = RowsBuilder::start(peer.dir.clone(), program.clone(), readers.clone(), |e| {
        panic!("{e}")
    });
    store.tell_when_changed(builder.waker());
    let mut store = CrawlStore::new(store, program, readers);
    if let Some(network) = network {
        store = store.with_network(network);
    }
    let store = Arc::new(store);
    peer.writer.set(Arc::downgrade(&store)).unwrap();
    Ok((store, builder))
}

async fn ready(peer: &Replication, count: u64) -> Result<()> {
    timeout(Duration::from_secs(10), async {
        loop {
            if owc_store::snapshot(&peer.dir).is_ok_and(|parts| {
                parts
                    .iter()
                    .flat_map(|p| &p.archives)
                    .map(|a| a.count())
                    .sum::<u64>()
                    == count
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

pub(super) fn prepare_capture(store: &CrawlStore, url: &str, at: i64) -> SignedCapture {
    let mut record = CaptureRecord::new(url, at, "terms");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let body = b"<h2>Cancellation</h2>";
    store
        .with_store(|s| s.prepare(record, Some(body), Some(body)))
        .unwrap()
}

async fn headings(peer: &Replication, writer: &CrawlStore, crawl: &str) -> Vec<Vec<Value>> {
    let sql = format!(
        "SELECT c.capture_id, c.peer, d.text FROM captures c JOIN dom d USING (capture_id) WHERE c.crawl = '{crawl}' AND d.name = 'h2' ORDER BY c.observed_at"
    );
    query(peer, writer, &sql).await
}

async fn query(peer: &Replication, writer: &CrawlStore, sql: &str) -> Vec<Vec<Value>> {
    let mut answer = ask(
        &peer.dir,
        sql,
        QueryLimits::of_this_machine().unwrap(),
        writer.readers(),
    )
    .await
    .unwrap();
    let mut rows = Vec::new();
    while let Some(batch) = answer.next_rows().await {
        rows.extend(batch.unwrap());
    }
    rows
}

#[tokio::test]
async fn the_gzip_heading_is_live_before_sealing_here_or_at_the_history_writer() -> Result<()> {
    terms(false, Stall::None).await?;
    terms(true, Stall::None).await?;
    terms(true, Stall::Lookup).await?;
    terms(true, Stall::Writer).await
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stall {
    None,
    Lookup,
    Writer,
}

async fn terms(remote: bool, stall: Stall) -> Result<()> {
    let server = TestServer::start().await;
    let url = format!("http://size.test:{}/terms", server.main);
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let dir = tempfile::tempdir()?;
    let endpoint = Endpoint::builder(presets::Minimal).address_lookup(lookup.clone());
    let b = Peer::new(&network, &lookup).await;
    let c = Peer::new(&network, &lookup).await;
    let discovery = Arc::new(
        Discovery::with_builder(dir.path(), network, endpoint)
            .await
            .unwrap(),
    );
    let a = &discovery.replication;
    let (fetcher, _a) = writer(a, Some(discovery.clone()))?;
    let (history, _b) = writer(&b.service, None)?;
    let archive = c.attach()?;
    let part = Part::whole_site("size.test");
    let (index, rows, originals) = if remote {
        settings(a, r#"{"roles":["storage:index"]}"#);
        settings(&c.service, r#"{"roles":["storage:archive"]}"#);
        set_contribution(a, b.id(), INDEX, 1 << 30);
        set_contribution(a, c.id(), ARCHIVE, 1 << 30);
        let prior = prepare_capture(&history, &url, 1);
        history.with_store(|s| s.keep_rows(&part, &prior))?;
        ready(&b.service, 1).await?;
        b.service
            .publish_parsed(&mut parsed::Publications::default())
            .await?;
        (&b.service, &history, &archive)
    } else {
        (a, &fetcher, &fetcher)
    };
    let held = match stall {
        Stall::Lookup => Some(index.reply_gate.lock().await),
        Stall::Writer => Some(index.live_write.lock().await),
        Stall::None => None,
    };
    let logs = Logs::open(dir.path());
    let (_send, cancel) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
    let started = chrono::Utc::now();
    let result = timeout(
        Duration::from_secs(3),
        crawl_shared(
            &server.fetcher(),
            &fetcher,
            dir.path(),
            &CrawlRequest {
                pattern: Pattern::parse(&url)?,
                from: None,
                limit: 1,
            },
            cancel,
            &logs,
            |_| {},
        ),
    )
    .await??;
    let CrawlOutcome::Finished(report) = result else {
        panic!("cancelled")
    };
    assert_eq!(report.captured, 1);

    let original = originals
        .with_store(|store| {
            let part = store
                .parts()
                .into_iter()
                .find(|p| p.prefix == "received")
                .unwrap();
            store.captures(&part)
        })?
        .remove(0);
    let id = hex(&original.capture_id);
    let log = || written(dir.path());
    if stall != Stall::None {
        timeout(Duration::from_secs(2), async {
            if stall == Stall::Lookup {
                index.reached_gate.notified().await;
                assert!(a.attempts.lock().unwrap().is_empty());
            } else {
                while a.attempts.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            }
            while !log().contains("\"confirmed\"") {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!log().contains("\"accepted\""));
        assert!(headings(index, rows, &report.crawl).await.is_empty());
    }
    drop(held);
    ready(index, if remote { 2 } else { 1 }).await?;
    assert_eq!(
        headings(index, rows, &report.crawl).await,
        [vec![
            Value::Text(id.clone()),
            Value::Text(a.endpoint.id().to_string()),
            Value::Text("Cancellation".into())
        ]]
    );
    let queried = chrono::Utc::now() - started;
    let mut jobs = std::mem::take(&mut *discovery.indexing.lock().unwrap());
    jobs.join_next().await.unwrap()?;
    logs.close();
    assert!(log().contains("\"accepted\""));
    assert_eq!(
        originals.with_store(|s| s.pending(original.capture_id)),
        Some(true)
    );
    let parsed = rows.with_store(|s| s.captures(&part))?.pop().unwrap();
    assert_eq!(parsed.record, original.record);
    assert_eq!(parsed.signature, original.signature);
    assert_eq!(parsed.capture_id, original.capture_id);
    assert_eq!(
        original.document.as_deref(),
        Some(b"<h2>Cancellation</h2>".as_slice())
    );
    assert_eq!(server.log().await.len(), 1);
    if remote {
        assert!(fetcher.with_store(|s| s.parts()).is_empty());
        assert!(!dir.path().join("archive").exists());
        assert!(!b.dir.path().join("archive").exists());
        assert!(owc_store::snapshot(c.dir.path())?.is_empty());
        assert!(!dir.path().join("index/parsed").exists());
        assert_eq!(a.attempts.lock().unwrap().as_slice(), [b.id()]);
    } else {
        assert_eq!(
            owc_store::index_input_bytes(dir.path())?,
            40 + owc_store::fingerprint::INPUT_BYTES
        );
        assert_eq!(fetcher.with_store(|s| s.verify())?, 1);
    }
    let log = log();
    let line = log
        .lines()
        .find(|line| line.contains("\"confirmed\""))
        .unwrap();
    let event: serde_json::Value = serde_json::from_str(line)?;
    let confirmed =
        chrono::DateTime::parse_from_rfc3339(event["time"].as_str().unwrap())?.to_utc() - started;
    let (confirmed, queried) = (confirmed.to_std()?, queried.to_std()?);
    let payloads = a.payloads.lock().unwrap();
    let bytes = if remote {
        let size = original.record.encode().len() + 64 + 40;
        assert_eq!(payloads.as_slice(), [(c.id(), size), (b.id(), size)]);
        size
    } else {
        assert!(payloads.is_empty());
        0
    };
    let metadata: usize = a.traffic.lock().unwrap().iter().map(|(_, n)| n).sum();
    println!(
        "/terms remote={remote}, stalled={stall:?}: {bytes} signed bytes per destination, {metadata} discovery bytes, archive confirmed by {confirmed:?}, SQL answered by {queried:?}"
    );
    Ok(())
}

const TERMS: &str = "https://example.com/terms";

pub(super) async fn submit(
    a: &Peer,
    choices: &Choices,
    capture: &SignedCapture,
) -> (Option<EndpointId>, WriteResult) {
    let live = Live::new(capture);
    let space = live
        .space(capture.encoded().len(), capture.body().len())
        .unwrap();
    a.service
        .index_capture(choices, capture, live, space, &Logs::default())
        .await
}

fn attempts(peer: &Peer) -> Vec<EndpointId> {
    std::mem::take(&mut *peer.service.attempts.lock().unwrap())
}

#[tokio::test]
async fn a_second_crawl_can_look_up_a_writer_while_the_first_creates_the_directory() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let (store, _rows) = writer(&peer.service, None)?;
    let first = prepare_capture(&store, TERMS, 1);
    let second = prepare_capture(&store, "https://example.org/news", 2);
    let path = peer.dir.path().join(parsed::DATABASE);
    fs::create_dir_all(path.parent().unwrap())?;
    let opening = peer.service.database.lock().await;
    let _db = rusqlite::Connection::open(path)?;
    let assign = peer.service.parsed_request(
        peer.id(),
        parsed::Operation::Assign(owc_parse::PARSER_VERSION, Hash::new(first.encoded())),
    );
    let choices = Choices::default();
    let (assigned, delivered, ()) = tokio::join!(
        biased;
        assign,
        submit(&peer, &choices, &second),
        async { drop(opening) },
    );
    assert!(matches!(assigned?, Reply::Published));
    assert_eq!(delivered, (Some(peer.id()), WriteResult::Confirmed));
    Ok(())
}

#[tokio::test]
async fn at_most_three_writers_and_no_fallback_on_an_uncertain_reply() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let index = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let c = Peer::new(&network, &lookup).await;
    let d = Peer::new(&network, &lookup).await;
    let offline = SecretKey::generate().public();
    let (fetcher, _a) = writer(&a.service, None)?;
    let _b = b.attach()?;
    let (rows, _c) = writer(&c.service, None)?;
    let spare = d.attach()?;
    settings(&a.service, r#"{"roles":["storage:archive"]}"#);
    a.service
        .routes([(index.id(), index.service.endpoint.addr())].into())?;
    for (i, id) in [offline, b.id(), c.id(), d.id()].into_iter().enumerate() {
        set_contribution(&a.service, id, INDEX, (4 - i as u64) << 20);
    }
    settings(&b.service, r#"{"disk_bytes":0}"#);
    let first = prepare_capture(&fetcher, TERMS, 1);
    let public_id = parsed::Operation::Assign(owc_parse::PARSER_VERSION, first.id().into());
    index.service.parsed_request(d.id(), public_id).await?;
    let choices = Choices::default();
    let confirmed = (Some(c.id()), WriteResult::Confirmed);
    assert_eq!(submit(&a, &choices, &first).await, confirmed);
    assert_eq!(attempts(&a), [offline, b.id(), c.id()]);
    let next = prepare_capture(&fetcher, TERMS, 2);
    c.service.lose_acceptance.store(true, Ordering::Relaxed);
    assert_eq!(
        submit(&a, &choices, &next).await,
        (Some(c.id()), WriteResult::Unconfirmed)
    );
    assert_eq!(attempts(&a), [c.id()]);
    let used = c.service.used();
    drop(_c);
    drop(rows);
    let c = c.restart(&network, &lookup).await;
    assert!(used > 0);
    assert_eq!(c.service.used(), used);
    let (rows, _c) = writer(&c.service, None)?;
    assert_eq!(submit(&a, &choices, &next).await, confirmed);
    assert_eq!(attempts(&a), [c.id()]);
    assert_eq!(c.service.used(), used);
    let third = prepare_capture(&fetcher, TERMS, 3);
    assert_eq!(submit(&a, &choices, &third).await, confirmed);
    assert_eq!(attempts(&a), [c.id()]);
    ready(&c.service, 3).await?;
    let answer = headings(&c.service, &rows, "terms").await;
    assert_eq!(answer.len(), 3);
    assert_eq!(answer[0][0], Value::Text(hex(&first.id())));
    assert_eq!(answer[1][0], Value::Text(hex(&next.id())));
    assert_eq!(answer[2][0], Value::Text(hex(&third.id())));
    let full = Peer::new(&network, &lookup).await;
    let _full = full.attach()?;
    set_contribution(&a.service, offline, INDEX, 0);
    set_contribution(&a.service, full.id(), INDEX, 4 << 20);
    settings(&full.service, r#"{"memory_bytes":0}"#);
    settings(&c.service, r#"{"roles":[]}"#);
    let result = submit(&a, &choices, &prepare_capture(&fetcher, TERMS, 4)).await;
    assert!(matches!(result.1, WriteResult::Failed(_)));
    assert_eq!(attempts(&a), [c.id(), full.id(), b.id()]);
    assert!(spare.with_store(|s| s.parts()).is_empty());
    assert_eq!(headings(&c.service, &rows, "terms").await, answer);
    Ok(())
}

#[tokio::test]
async fn live_input_needs_membership_verified_bytes_the_right_version_and_current_capacity()
-> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let other = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let (fetcher, _builder) = writer(&a.service, None)?;
    let rows = b.attach()?;
    let capture = prepare_capture(&fetcher, TERMS, 1);
    let job = Live::new(&capture).with_indexes(&[b.service.endpoint.addr()]);
    let space = job.space(capture.encoded().len(), capture.body().len())?;
    let (_permit, local, reservation) = a.service.admit(INDEX, space).await.unwrap();
    settings(&a.service, r#"{"roles":[]}"#);
    assert!(matches!(
        live::accept(
            &a.service.dir,
            &local,
            "example.com",
            &capture,
            reservation,
            None
        )?,
        Reply::Refused
    ));
    assert!(local.with_store(|s| s.parts()).is_empty());
    assert_eq!(a.service.used(), 0);
    let request = |job| Session::LiveV2(capture.encoded().len(), capture.body().len(), job);
    assert!(
        other
            .service
            .exchange(b.id().into(), request(job))
            .await
            .is_err()
    );
    assert!(matches!(
        a.service
            .exchange(
                b.id().into(),
                request(Live {
                    parser: job.parser + 1,
                    ..job
                })
            )
            .await?,
        Reply::Refused
    ));
    let forwarder = Peer::new(&network, &lookup).await;
    let forward =
        |signer| Session::ForwardV1(capture.encoded().len(), capture.body().len(), job, signer);
    assert!(
        other
            .service
            .exchange(b.id().into(), forward(a.id()))
            .await
            .is_err()
    );
    for change in [
        "id",
        "length",
        "body",
        "wrong fetcher",
        "wrong signer",
        "forwarded body",
        "space",
    ] {
        let mut declared = job;
        if change == "id" {
            declared.id[0] ^= 1;
        } else if change == "length" {
            declared.document -= 1;
        }
        let (sender, header) = match change {
            "wrong fetcher" => (&forwarder, request(declared)),
            "wrong signer" => (&forwarder, forward(b.id())),
            "forwarded body" => (&forwarder, forward(a.id())),
            _ => (&a, request(declared)),
        };
        let (conn, mut ready) = sender.service.begin(b.id().into(), &header).await?;
        assert!(matches!(
            serde_json::from_slice(&ready.read_to_end(256).await?)?,
            Reply::Ready
        ));
        let mut body = capture.body().to_vec();
        if change.ends_with("body") {
            body[0] ^= 1;
        }
        if change == "space" {
            settings(&b.service, r#"{"disk_bytes":0}"#);
        }
        let (mut tx, mut rx) = conn.open_bi().await?;
        tx.write_all(capture.signature()).await?;
        tx.write_all(capture.encoded()).await?;
        tx.write_all(&body).await?;
        tx.finish()?;
        assert!(matches!(
            serde_json::from_slice(&rx.read_to_end(256).await?)?,
            Reply::Refused
        ));
        assert!(rows.with_store(|s| s.parts()).is_empty());
        assert_eq!(b.service.used(), 0);
    }
    settings(&b.service, "{}");
    let (_stalled, mut ready) = forwarder
        .service
        .begin(b.id().into(), &forward(a.id()))
        .await?;
    assert!(matches!(
        serde_json::from_slice(&ready.read_to_end(256).await?)?,
        Reply::Ready
    ));
    assert!(b.service.live_write.try_lock().is_ok());
    assert_eq!(
        a.service
            .deliver(
                b.id().into(),
                &capture,
                Some(live::Delivery {
                    job,
                    source: live::Source::Fetcher(&Logs::default())
                })
            )
            .await,
        WriteResult::Confirmed
    );
    let plan = b.service.parsed(Selection::Url(TERMS.into()), true).await?;
    assert!(plan.incomplete);
    assert_eq!((plan.views[0].committed, plan.views[0].parsed), (1, 0));
    assert!(plan.views[0].parts.is_empty());
    Ok(())
}

#[tokio::test]
async fn twenty_first_arrivals_share_a_writer_but_independent_histories_survive_a_split()
-> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let other = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let c = Peer::new(&network, &lookup).await;
    let index = Peer::new(&network, &lookup).await;
    let (fetcher, _a) = writer(&a.service, None)?;
    let (second, _other) = writer(&other.service, None)?;
    let (rows, builder) = writer(&b.service, None)?;
    let (other_rows, _c) = writer(&c.service, None)?;
    for peer in [&a, &other, &b, &c] {
        peer.service
            .routes([(index.id(), index.service.endpoint.addr())].into())?;
    }
    for peer in [&a, &other] {
        settings(&peer.service, r#"{"roles":[]}"#);
    }
    set_contribution(&a.service, b.id(), INDEX, 2 << 20);
    set_contribution(&a.service, c.id(), INDEX, 1 << 20);
    set_contribution(&other.service, c.id(), INDEX, 1 << 20);
    let choices = Choices::default();
    let arrivals = (1..=20)
        .map(|i| prepare_capture(&fetcher, &format!("{TERMS}/{i:02}"), i))
        .collect::<Vec<_>>();
    let results =
        futures::future::join_all(arrivals.iter().map(|capture| submit(&a, &choices, capture)))
            .await;
    assert!(
        results
            .iter()
            .all(|r| *r == (Some(b.id()), WriteResult::Confirmed)),
        "{results:?}"
    );
    assert_eq!(a.service.traffic.lock().unwrap().len(), 2);
    assert_eq!(b.service.traffic.lock().unwrap().len(), arrivals.len());
    set_contribution(&a.service, c.id(), INDEX, 10 << 20);
    let overlap = format!("{TERMS}/01");
    assert_eq!(
        submit(&a, &choices, &prepare_capture(&fetcher, &overlap, 21)).await,
        (Some(b.id()), WriteResult::Confirmed)
    );
    assert_eq!(
        submit(
            &other,
            &Choices::default(),
            &prepare_capture(&second, &overlap, 22)
        )
        .await,
        (Some(c.id()), WriteResult::Confirmed)
    );
    ready(&b.service, 21).await?;
    ready(&c.service, 1).await?;
    let publish = async |peer: &Peer| {
        peer.service
            .publish_parsed(&mut parsed::Publications::default())
            .await
    };
    publish(&b).await?;
    let heads = async || {
        a.service
            .writer_heads("example.com", a.service.roots(), true)
            .await
    };
    let parent = heads().await?.writers(&a.service, &overlap).await?;
    assert_eq!(parent.len(), 1);
    drop(builder);
    let split = RowsBuilder::start_with(
        b.dir.path().into(),
        parse_program::parse_program(Default::default()),
        rows.readers().clone(),
        owc_store::RowsPolicy {
            split_bytes: 1,
            ..Default::default()
        },
        |e| panic!("{e}"),
    );
    timeout(Duration::from_secs(15), async {
        while !split.is_waiting() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    rows.with_store(|store| store.tell_when_changed(split.waker()));
    publish(&b).await?;
    let children = heads().await?;
    let left = children.writers(&a.service, &overlap).await?;
    let right = children.writers(&a.service, &format!("{TERMS}/20")).await?;
    assert_ne!(left[0].0, parent[0].0);
    assert_ne!(left[0].0, right[0].0);
    publish(&c).await?;
    let plan = a
        .service
        .parsed(Selection::Url(overlap.clone()), false)
        .await?;
    assert!(!plan.incomplete, "{plan:?}");
    assert_eq!(plan.views.len(), 2);
    assert_eq!(
        plan.views
            .iter()
            .flat_map(|v| &v.parts)
            .map(|p| p.captures)
            .sum::<u64>(),
        3
    );
    a.service.reliable.lock().unwrap().insert(c.id());
    let left = prepare_capture(&fetcher, &overlap, 23);
    let right = prepare_capture(&fetcher, &format!("{TERMS}/20"), 24);
    let (one, two) = tokio::join!(submit(&a, &choices, &left), submit(&a, &choices, &right));
    assert_eq!(one, (Some(c.id()), WriteResult::Confirmed));
    assert_eq!(two, (Some(b.id()), WriteResult::Confirmed));
    ready(&b.service, 22).await?;
    ready(&c.service, 2).await?;
    for (peer, store, expected) in [(&b, &rows, right.id()), (&c, &other_rows, left.id())] {
        assert_eq!(
            headings(&peer.service, store, "terms")
                .await
                .last()
                .unwrap()[0],
            Value::Text(hex(&expected))
        );
    }
    Ok(())
}

#[tokio::test]
async fn no_writer_a_full_queue_and_a_failed_lookup_leave_an_archived_capture_pending() -> Result<()>
{
    let server = TestServer::start().await;
    let network = Network::new(None).unwrap();
    let dir = tempfile::tempdir()?;
    let endpoint = Endpoint::builder(presets::Minimal);
    let discovery = Arc::new(
        Discovery::with_builder(dir.path(), network, endpoint)
            .await
            .unwrap(),
    );
    let a = &discovery.replication;
    let (fetcher, _builder) = writer(a, Some(discovery.clone()))?;
    let logs = Logs::open(dir.path());
    let (_send, cancel) = tokio::sync::watch::channel(owc_crawl::Signal::Running);
    let request = CrawlRequest {
        pattern: Pattern::parse(&format!("http://size.test:{}/terms", server.main))?,
        from: None,
        limit: 1,
    };
    let crawl = async || {
        let outcome = crawl_shared(
            &server.fetcher(),
            &fetcher,
            dir.path(),
            &request,
            cancel.clone(),
            &logs,
            |_| {},
        )
        .await?;
        let CrawlOutcome::Finished(report) = outcome else {
            panic!("cancelled")
        };
        assert_eq!(report.captured, 1);
        let mut jobs = std::mem::take(&mut *discovery.indexing.lock().unwrap());
        while let Some(job) = jobs.join_next().await {
            job?;
        }
        Ok::<_, anyhow::Error>(report.crawl)
    };
    settings(a, r#"{"roles":["storage:archive"]}"#);
    let no_writer = crawl().await?;
    settings(a, "{}");
    let space = a
        .live_bytes
        .try_acquire_many(a.live_bytes.available_permits() as u32)?;
    let full = crawl().await?;
    drop(space);
    let missing = SecretKey::generate().public();
    a.routes([(missing, missing.into())].into())?;
    a.unreachable.lock().unwrap().insert(missing);
    let unavailable = crawl().await?;
    logs.close();
    let log = written(dir.path());
    for (id, reason) in [
        (no_writer, "no willing index writer"),
        (full, "live queue full"),
        (unavailable, "incomplete or unverified parsed directory"),
    ] {
        assert!(
            log.lines()
                .any(|line| line.contains(&id) && line.contains("\"confirmed\""))
        );
        assert!(
            log.lines().any(|line| line.contains(&id)
                && line.contains("\"pending\"")
                && line.contains(reason)),
            "{log}"
        );
    }
    assert!(a.attempts.lock().unwrap().is_empty());
    assert!(owc_store::snapshot(dir.path())?.is_empty());
    assert_eq!(fetcher.with_store(|store| store.verify())?, 3);
    assert_eq!(server.log().await.len(), 3);
    Ok(())
}

#[tokio::test]
async fn one_refusal_does_not_displace_the_history_writer_for_the_rest_of_the_crawl() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (fetcher, _a) = writer(&a.service, None)?;
    let (history, _b) = writer(&b.service, None)?;
    let prior = prepare_capture(&history, TERMS, 1);
    history.with_store(|s| s.keep_rows(&Part::whole_site("example.com"), &prior))?;
    ready(&b.service, 1).await?;
    b.service
        .publish_parsed(&mut parsed::Publications::default())
        .await?;
    set_contribution(&a.service, b.id(), INDEX, 1 << 30);
    let choices = Choices::default();
    settings(&b.service, r#"{"disk_bytes":0}"#);
    assert_eq!(
        submit(&a, &choices, &prepare_capture(&fetcher, TERMS, 2)).await,
        (Some(a.id()), WriteResult::Confirmed)
    );
    assert_eq!(attempts(&a), [b.id(), a.id()]);
    settings(&b.service, "{}");
    assert_eq!(
        submit(&a, &choices, &prepare_capture(&fetcher, TERMS, 3)).await,
        (Some(b.id()), WriteResult::Confirmed)
    );
    assert_eq!(attempts(&a), [b.id()]);
    Ok(())
}

#[tokio::test]
async fn a_new_member_waiting_for_contributions_does_not_assume_a_missing_inviter_has_no_history()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let b = Peer::new(&net, &lookup).await;
    let joining = Network::join(&net.invite(&b.service.endpoint))
        .unwrap()
        .network;
    let a = Peer::new(&joining, &lookup).await;
    let (fetcher, _a) = writer(&a.service, None)?;
    a.service.unreachable.lock().unwrap().insert(b.id());
    let result = submit(
        &a,
        &Choices::default(),
        &prepare_capture(&fetcher, TERMS, 1),
    )
    .await;
    assert_eq!(
        result,
        (
            None,
            WriteResult::Failed("incomplete or unverified parsed directory")
        )
    );
    assert!(attempts(&a).is_empty());
    Ok(())
}

#[tokio::test]
async fn stopping_after_the_writer_commits_reports_an_uncertain_receipt() -> Result<()> {
    use owc_crawl::archival::Archival;
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let b = Peer::new(&net, &lookup).await;
    let rows = b.attach()?;
    let endpoint = Endpoint::builder(presets::Minimal).address_lookup(lookup);
    let dir = tempfile::tempdir()?;
    let peer = Arc::new(
        Discovery::with_builder(dir.path(), net, endpoint)
            .await
            .unwrap(),
    );
    let a = &peer.replication;
    let (fetcher, _a) = writer(a, Some(peer.clone()))?;
    settings(a, r#"{"roles":[]}"#);
    set_contribution(a, b.id(), INDEX, 1 << 30);
    let capture = prepare_capture(&fetcher, TERMS, 1);
    let id = hex(&capture.id());
    let logs = Logs::open(dir.path());
    let _held = b.service.reply_gate.lock().await;
    peer.clone().indexing().submit(capture, &logs);
    timeout(Duration::from_secs(3), b.service.reached_gate.notified()).await?;
    assert_eq!(
        rows.with_store(|store| store.records(&Part::whole_site("example.com")))?
            .len(),
        1
    );
    peer.shutdown().await;
    logs.close();
    let log = written(dir.path());
    assert!(
        log.lines().any(|line| line.contains(&id)
            && line.contains(&b.id().to_string())
            && line.contains("unconfirmed")),
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn overlapping_publications_during_discovery_still_lead_to_one_verified_delivery()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let fetch = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let directory = Peer::new(&net, &lookup).await;
    let (fetcher, _a) = writer(&fetch.service, None)?;
    let (rows, _b) = writer(&holder.service, None)?;
    for peer in [&fetch, &holder] {
        peer.service
            .routes([(directory.id(), directory.service.endpoint.addr())].into())?;
    }
    settings(&fetch.service, r#"{"roles":[]}"#);
    set_contribution(&fetch.service, holder.id(), INDEX, 1 << 30);
    let part = Part::whole_site("example.com");
    let publish = async |n| {
        let capture = prepare_capture(&fetcher, TERMS, n);
        rows.with_store(|s| s.keep_rows(&part, &capture))?;
        ready(&holder.service, n as u64).await?;
        holder
            .service
            .publish_parsed(&mut parsed::Publications::default())
            .await
    };
    publish(1).await?;
    let db = rusqlite::Connection::open(directory.dir.path().join(parsed::DATABASE))?;
    let old: Vec<u8> = db.query_row("SELECT data FROM entries WHERE level=0", [], |r| r.get(0))?;
    let head = || {
        db.query_row("SELECT data FROM entries WHERE level=-1", [], |r| {
            r.get::<_, Vec<u8>>(0)
        })
    };
    let previous = head()?;
    let gate = directory.service.reply_gate.lock().await;
    let choices = Choices::default();
    let capture = prepare_capture(&fetcher, TERMS, 4);
    let delivery = submit(&fetch, &choices, &capture);
    tokio::pin!(delivery);
    tokio::select! {
        reached = timeout(Duration::from_secs(3), directory.service.reached_gate.notified()) => reached?,
        result = &mut delivery => panic!("did not look up the head: {result:?}"),
    }
    publish(2).await?;
    let current = head()?;
    assert_eq!(
        db.execute("UPDATE entries SET data=? WHERE level=-1", [previous])?,
        1
    );
    drop(gate);
    tokio::select! {
        reached = timeout(Duration::from_secs(3), directory.service.reached_gate.notified()) => reached?,
        result = &mut delivery => panic!("did not refresh the head: {result:?}"),
    }
    assert!(attempts(&fetch).is_empty());
    assert_eq!(
        db.execute("UPDATE entries SET data=? WHERE level=-1", [current])?,
        1
    );
    tokio::select! {
        reached = timeout(Duration::from_secs(3), directory.service.reached_gate.notified()) => reached?,
        result = &mut delivery => panic!("did not wait for the new head: {result:?}"),
    }
    publish(3).await?;
    assert!(attempts(&fetch).is_empty());
    assert_eq!(
        timeout(Duration::from_secs(5), delivery).await?,
        (Some(holder.id()), WriteResult::Confirmed)
    );
    assert_eq!(attempts(&fetch), [holder.id()]);
    let stored = rows.with_store(|s| s.records(&part))?;
    assert_eq!(stored.len(), 4);
    assert_eq!(stored[3].capture_id, capture.id());
    assert_eq!(
        db.execute("UPDATE entries SET data=? WHERE level=0", [old])?,
        1
    );
    let failed = prepare_capture(&fetcher, TERMS, 5);
    assert_eq!(
        timeout(Duration::from_secs(5), submit(&fetch, &choices, &failed)).await?,
        (
            None,
            WriteResult::Failed("parsed branch digest mismatch after fresh lookup")
        )
    );
    assert!(attempts(&fetch).is_empty());
    assert_eq!(rows.with_store(|s| s.records(&part))?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_named_holder_catches_up_then_answers_before_the_next_seal() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = [a.id(), b.id()];
    let a = with_board(a, &board, &network, &lookup).await?;
    let b = with_board(b, &board, &network, &lookup).await?;
    let (source, _a_rows) = writer(&a.service, None)?;
    let (copy, _b_rows) = writer(&b.service, None)?;
    let keep = a.service.keep.as_ref().unwrap();
    let write = |at| {
        let capture = prepare_capture(&source, "https://example.com/terms", at);
        let peer = &a.service;
        async move {
            keep.write(
                peer,
                &capture,
                SignedCapture::space_for(capture.encoded().len(), capture.body().len())?,
            )
            .await
        }
    };
    let check = async {
        write(1).await?;
        source.with_store(|s| s.seal())?;
        write(2).await?;
        tokio::select! {
            _ = b.service.run(Default::default) => unreachable!(),
            result = async {
                ready(&b.service, 2).await?;
                write(3).await?;
                ready(&b.service, 3).await?;
                ready(&a.service, 3).await?;
                assert_eq!(headings(&a.service,&source,"terms").await, headings(&b.service,&copy,"terms").await);
                assert_eq!(source.with_store(|s|s.open_archive("example.com")),copy.with_store(|s|s.open_archive("example.com")));
                let path = source.with_store(|s|s.seal())?.unwrap();
                keep.changed("example.com");
                timeout(Duration::from_secs(5),async {
                    while copy.with_store(|s|s.open_archive("example.com")).is_some(){ tokio::task::yield_now().await; }
                }).await?;
                assert_eq!(fs::read(&path)?,fs::read(b.dir.path().join(path.strip_prefix(a.dir.path())?))?);
                Ok::<(),anyhow::Error>(())
            } => result
        }
    };
    tokio::select! { _ = a.service.run(Default::default) => unreachable!(), result=check => result }
}

#[tokio::test]
async fn a_named_holder_must_confirm_every_file_before_the_writer_lets_go() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let a = with_board(a, &[b.id(), c.id()], &net, &lookup).await?;
    let c = with_board(c, &[b.id()], &net, &lookup).await?;
    let store = a.attach()?;
    let _other = c.attach()?;
    let site = "example.com";
    let keep = a.service.keep.as_ref().unwrap();
    for n in 1..=2 {
        let capture = prepare_capture(&store, "https://example.com/terms", n);
        store.with_store(|s| s.archive_group(&[capture]))?;
        store.with_store(|s| s.seal())?;
    }
    let files = store.with_store(|s| s.sealed_archives(site))?;
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            c.id().into(),
            protocol::FrontierRequest::Offer(site.into(), Some(files[0].id)),
        )
        .await?;
    assert_eq!(rx.read_to_end(1).await?, [0]);
    keep.confirm(&a.service, site, b.id(), files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.sealed_archives(site))?, files);
    keep.confirm(&a.service, site, c.id(), files[..1].to_vec())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    let newcomer = SecretKey::generate().public();
    keep.refresh(offers(&[newcomer, b.id(), c.id()]));
    keep.confirm(&a.service, site, c.id(), files.clone())
        .await?;
    keep.confirm(&a.service, site, newcomer, files.clone())
        .await?;
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    keep.confirm(&a.service, site, b.id(), files).await?;
    assert_eq!(store.with_store(|s| s.verify())?, 0);
    assert!(store.with_store(|s| s.sealed_archives(site))?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_first_holder_alone_may_write_even_when_it_sorts_last() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let (a, b) = if a.id() > b.id() { (a, b) } else { (b, a) };
    let holders = [a.id(), b.id()];
    let b = with_board(b, &holders, &net, &lookup).await?;
    let store = b.attach()?;
    let keep = b.service.keep.as_ref().unwrap();
    assert_eq!(keep.keeper("example.com")?, a.id());
    let capture = prepare_capture(&store, TERMS, 1);
    assert!(keep.write(&b.service, &capture, 4096).await.is_err());
    assert_eq!(store.with_store(|s| s.verify())?, 0);
    Ok(())
}

#[tokio::test]
async fn two_named_holders_start_together_stop_and_share_both_sealed_files() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id(), c.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &[holders[1], holders[0], holders[2]], &net, &lookup).await?;
    let c = with_board(c, &holders, &net, &lookup).await?;
    let first = a.attach()?;
    let second = b.attach()?;
    let third = c.attach()?;
    let site = "example.com";
    let check = async {
        let ka = a.service.keep.as_ref().unwrap();
        let kb = b.service.keep.as_ref().unwrap();
        let pa = ka.may_write(&a.service, site, a.id(), None)?;
        let pb = kb.may_write(&b.service, site, b.id(), None)?;
        let one = prepare_capture(&first, "https://example.com/one", 1);
        let two = prepare_capture(&second, "https://example.com/two", 2);
        let (left, right) = tokio::join!(
            ka.write(&a.service, &one, 4096),
            kb.write(&b.service, &two, 4096)
        );
        for result in [left, right] {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("another peer is collecting")
            );
        }
        drop((pa, pb));
        for (store, keep) in [(&first, ka), (&second, kb)] {
            assert_eq!(store.with_store(|s| s.verify())?, 1);
            store.with_store(|s| s.seal())?;
            keep.changed("example.com");
        }
        timeout(Duration::from_secs(10), async {
            loop {
                if [&first, &second, &third]
                    .iter()
                    .all(|store| store.with_store(|s| s.sealed_archives(site)).unwrap().len() == 2)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let expected = first.with_store(|s| s.sealed_archives(site))?;
        for store in [&first, &second, &third] {
            assert_eq!(store.with_store(|s| s.sealed_archives(site))?, expected);
            assert_eq!(store.with_store(|s| s.verify())?, 2);
            let ids: std::collections::BTreeSet<_> = store
                .with_store(|s| s.captures(&Part::whole_site(site)))?
                .into_iter()
                .map(|r| r.capture_id)
                .collect();
            assert_eq!(ids, [one.id(), two.id()].into());
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _=a.service.run(Default::default)=>unreachable!(),_=b.service.run(Default::default)=>unreachable!(), result=check=>result }
}

#[tokio::test]
async fn a_named_holder_recovers_from_a_fellow_holder_after_the_writer_is_gone() -> Result<()> {
    recover_from_holder(false).await
}

#[tokio::test]
async fn a_running_holder_tells_the_others_about_a_newly_received_sealed_file() -> Result<()> {
    recover_from_holder(true).await
}

async fn recover_from_holder(running: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let holders = [b.id(), c.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let c = with_board(c, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let first = b.attach()?;
    let late = c.attach()?;
    let site = "example.com";
    let capture = prepare_capture(&source, "https://example.com/terms", 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let expected = source.with_store(|s| s.sealed_archives(site))?;
    assert_eq!(expected.len(), 1);
    let caught_up = |store: Arc<CrawlStore>| {
        let files = expected.clone();
        async move {
            timeout(Duration::from_secs(10), async {
                while store.with_store(|s| s.sealed_archives(site)).unwrap() != files {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await?;
            assert_eq!(store.with_store(|s| s.verify())?, 1);
            Ok::<_, anyhow::Error>(())
        }
    };
    let offer = async {
        let (conn, mut rx) = a
            .service
            .frontier_request(
                b.id().into(),
                protocol::FrontierRequest::Offer(site.into(), None),
            )
            .await?;
        assert_eq!(rx.read_to_end(1).await?, [1]);
        caught_up(first.clone()).await?;
        Ok::<_, anyhow::Error>(conn)
    };
    if running {
        let check = async {
            let _conn = offer.await?;
            caught_up(late.clone()).await
        };
        tokio::select! {
            biased;
            _ = b.service.keep.as_ref().unwrap().run(&b.service) => unreachable!(),
            result = check => return result,
        }
    }
    let conn = offer.await?;
    drop(conn);
    a.router.shutdown().await?;
    drop((a, source));
    assert!(late.with_store(|s| s.sealed_archives(site))?.is_empty());
    tokio::select! { _=b.service.run(Default::default)=>unreachable!(), _=c.service.run(Default::default)=>unreachable!(), result=caught_up(late.clone())=>result }
}

#[tokio::test]
async fn a_named_holder_returns_after_the_writer_has_started_the_next_file() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id()];
    let a = with_board(a, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let copy = b.attach()?;
    let site = "example.com";
    let write = |n| {
        let capture = prepare_capture(&source, "https://example.com/terms", n);
        source.with_store(|s| s.archive_group(&[capture]))
    };
    write(1)?;
    let (file, mut input) = source.with_store(|s| s.open_bytes(site))?.unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut input, &mut bytes)?;
    copy.with_store(|s| s.follow(site, file, 0, &bytes))?;
    drop(copy);
    write(2)?;
    source.with_store(|s| s.seal())?;
    write(3)?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let copy = b.attach()?;
    let open = source.with_store(|s| s.open_archive(site)).unwrap();
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            b.id().into(),
            protocol::FrontierRequest::Offer(site.into(), Some(open.id)),
        )
        .await?;
    assert_eq!(rx.read_to_end(1).await?, [1]);
    timeout(Duration::from_secs(5), async {
        while copy.with_store(|s| s.open_archive(site)) != Some(open) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(copy.with_store(|s| s.verify())?, 3);
    Ok(())
}

#[tokio::test]
async fn frontier_shares_a_site_between_wants_and_spaces_ten_fetchers() -> Result<()> {
    let mut net = Network::new(None).unwrap();
    net.protection.site_requests_per_second = 1.try_into()?;
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    let mut stores = Vec::new();
    for _ in 0..10 {
        let peer = Peer::new(&net, &lookup).await;
        let keeper = peers.first().map(Peer::id).unwrap_or(peer.id());
        let peer = with_board(peer, &[keeper], &net, &lookup).await?;
        let (store, rows) = writer(&peer.service, None)?;
        stores.push((store, rows));
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
        if let Some(first) = peers.first() {
            set_contribution(&first.service, peer.id(), "compute:crawl", 1 << 30);
        }
        peers.push(peer);
    }
    tokio::time::pause();
    tokio::time::advance(owc_crawl::work::SILENCE).await;
    tokio::time::resume();
    let keeper = &peers[0].service;
    let url = format!("http://big.test:{}/", server.main);
    let refused = protocol::FrontierRequest::Borrow(Box::new(owc_crawl::work::Job {
        address: url.parse()?,
        linked: url.parse()?,
        pattern: String::new(),
        crawl: String::new(),
        follows: None,
        attempt: 1,
    }));
    let (_conn, mut rx) = peers[1]
        .service
        .frontier_request(peers[2].id().into(), refused)
        .await?;
    assert_eq!(rx.read_to_end(4).await?, [0; 4]);
    assert!(server.log().await.is_empty());
    let request = CrawlRequest {
        pattern: Pattern::parse(&format!("{url}*"))?,
        from: None,
        limit: 4,
    };
    let short = CrawlRequest {
        limit: 2,
        ..request.clone()
    };
    let (one, _first) = tokio::sync::mpsc::channel(8);
    let (two, _second) = tokio::sync::mpsc::channel(8);
    let work = async {
        let (a, b) = tokio::try_join!(
            peers[1].service.register(&request, one),
            peers[2].service.register(&short, two)
        )?;
        assert_eq!((a.captured, b.captured), (4, 2));
        let log = server.log().await;
        assert_eq!(log.len(), 4);
        for pair in log.windows(2) {
            let time = |i: usize| {
                chrono::DateTime::parse_from_rfc3339(pair[i]["time"].as_str().unwrap()).unwrap()
            };
            let gap = (time(1) - time(0)).num_milliseconds();
            assert!(
                gap >= 1000 && gap as f64 >= pair[0]["duration_ms"].as_f64().unwrap(),
                "site gap {gap} ms"
            );
        }
        let originals = stores[0]
            .0
            .with_store(|s| s.captures(&Part::whole_site("big.test")))?;
        assert_eq!(originals.len(), 4);
        assert!(
            originals
                .iter()
                .any(|r| *r.record.peer != *peers[0].id().as_bytes())
        );
        for (store, _) in &stores[1..] {
            assert_eq!(store.with_store(|s| s.verify())?, 0);
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=keeper.run(Default::default)=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result?}
}

#[tokio::test(start_paused = true)]
async fn a_frontier_change_waits_out_the_previous_loan_without_delaying_unchanged_sites()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = SecretKey::from_bytes(&[1; 32]).public();
    let new = SecretKey::from_bytes(&[2; 32]).public();
    fs::write(dir.path().join("ranking"), [])?;
    let keep = keep::Keep::read(dir.path())?.unwrap();
    let mut board = offers(&[old, new]);
    board[0].weight = 1;
    keep.refresh(board.clone());
    let moving = "status.test";
    let stable = "other.test";
    assert_eq!(keep.keeper(moving)?, old);
    assert_eq!(keep.keeper(stable)?, new);
    let loan = owc_crawl::work::SILENCE;
    assert_eq!(keep.pause(moving), Some(tokio::time::Instant::now() + loan));
    tokio::time::advance(loan).await;
    assert!(keep.pause(moving).is_none());
    keep.refresh(offers(&[new]));
    let deadline = tokio::time::Instant::now() + owc_crawl::work::SILENCE;
    assert_eq!(keep.keeper(moving)?, new);
    assert_eq!(keep.pause(moving), Some(deadline));
    tokio::time::advance(Duration::from_secs(1)).await;
    keep.refresh(offers(&[new]));
    assert_eq!(keep.pause(moving), Some(deadline));
    assert!(keep.pause(stable).is_none());
    keep.refresh(board);
    let last = tokio::time::Instant::now() + loan;
    assert_eq!(keep.pause(moving), Some(last));
    assert!(keep.pause(stable).is_none());
    tokio::time::advance(loan).await;
    assert!(keep.pause(moving).is_none());
    Ok(())
}

#[tokio::test]
async fn frontier_hands_a_redirect_to_the_other_keeper_and_reports_an_unreachable_keeper()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    for i in [1, 2] {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("ranking"), [])?;
        peers.push(Peer::open(&net, &lookup, dir, SecretKey::from_bytes(&[i; 32])).await);
    }
    let [a, b] = peers.as_slice() else {
        unreachable!()
    };
    let mut board = offers(&[a.id(), b.id()]);
    board[0].weight = 1;
    for peer in [a, b] {
        peer.service.keep.as_ref().unwrap().refresh(board.clone());
    }
    tokio::time::pause();
    tokio::time::advance(owc_crawl::work::SILENCE).await;
    tokio::time::resume();
    let (sa, _ra) = writer(&a.service, None)?;
    let (sb, _rb) = writer(&b.service, None)?;
    for peer in [&a, &b] {
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let mut request = CrawlRequest {
        pattern: Pattern::parse("http://*.test/*")?,
        from: Some(format!("http://status.test:{}/redirect/other-site", server.main).parse()?),
        limit: 1,
    };
    let work = async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(a.service.register(&request, tx.clone()).await?.captured, 1);
        assert!(!sb.with_store(|s| s.has_site("other.test")));
        request.limit = 2;
        assert_eq!(a.service.register(&request, tx.clone()).await?.captured, 2);
        assert_eq!(
            sa.with_store(|s| s.captures(&Part::whole_site("status.test")))?
                .len(),
            2
        );
        let landing = sb.with_store(|s| s.captures(&Part::whole_site("other.test")))?;
        assert_eq!(landing.len(), 1);
        assert_eq!(rx.try_recv()?.status, Some(302));
        let parent = rx.try_recv()?.id.unwrap();
        assert_eq!(landing[0].record.follows.as_deref(), Some(&parent));
        assert_eq!(rx.try_recv()?.address.path(), "/landing");
        b.router.shutdown().await?;
        let error = a
            .service
            .register(&request, tx)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("partial want") && error.contains("other.test"),
            "{error}"
        );
        assert_eq!(server.log().await.len(), 4);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run(Default::default)=>unreachable!(),_=b.service.run(Default::default)=>unreachable!(),result=timeout(Duration::from_secs(20),work)=>result?}
}

#[tokio::test]
async fn a_recommendation_reaches_only_the_ranked_holder_missing_from_address_lookup() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let neighbour = Peer::new(&net, &lookup).await;
    let newcomer = Peer::new(&net, &lookup).await;
    let displaced = Peer::new(&net, &lookup).await;
    let holders = [newcomer.id()];
    let neighbour = with_board(neighbour, &holders, &net, &lookup).await?;
    let newcomer = with_board(newcomer, &holders, &net, &lookup).await?;
    let displaced = with_board(displaced, &holders, &net, &lookup).await?;
    let source = displaced.attach()?;
    let target = newcomer.attach()?;
    let site = "example.com";
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let offer = || protocol::FrontierRequest::Offer(site.into(), None);
    let service = &displaced.service;
    set_contribution(service, neighbour.id(), ARCHIVE, 1 << 30);
    lookup.remove_endpoint_info(newcomer.id());
    assert!(
        service
            .frontier_request(newcomer.id().into(), offer())
            .await
            .is_err()
    );
    assert_eq!(source.with_store(|s| s.verify())?, 1);
    service.lookups.lock().unwrap().clear();
    neighbour
        .service
        .ask(newcomer.service.endpoint.addr(), Request::Routes)
        .await?;
    set_contribution(&neighbour.service, newcomer.id(), ARCHIVE, 1 << 30);
    let (conn, mut rx) = service
        .frontier_request(newcomer.id().into(), offer())
        .await?;
    assert_eq!(conn.remote_id(), newcomer.id());
    assert_eq!(rx.read_to_end(1).await?, [1]);
    let lookups = service.lookups.lock().unwrap().clone();
    assert_eq!(lookups.len(), 1);
    println!(
        "one missing holder address: {} application bytes",
        lookups[0].1
    );
    timeout(Duration::from_secs(5), async {
        while source.with_store(|s| s.has_site(site)) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(target.with_store(|s| s.verify())?, 1);
    Ok(())
}

#[tokio::test]
async fn the_slow_round_repairs_a_missed_seal_without_a_neighbour_change() -> Result<()> {
    missed_seal(true).await
}

#[tokio::test]
async fn the_slow_round_skips_a_displaced_peer() -> Result<()> {
    missed_seal(false).await
}

async fn missed_seal(held: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let neighbour = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let sender = Peer::new(&net, &lookup).await;
    let mut holders = vec![holder.id()];
    if held {
        holders.push(sender.id());
    }
    let holder = with_board(holder, &holders, &net, &lookup).await?;
    let sender = with_board(sender, &holders, &net, &lookup).await?;
    let source = sender.attach()?;
    let target = holder.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let service = &sender.service;
    set_contribution(service, neighbour.id(), ARCHIVE, 1 << 30);
    lookup.remove_endpoint_info(holder.id());
    let check = async {
        timeout(Duration::from_secs(10), async {
            while service.lookups.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        lookup.add_endpoint_info(holder.service.endpoint.addr());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::time::resume();
        if held {
            timeout(Duration::from_secs(5), async {
                while !target.with_store(|s| s.has_site("example.com")) {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            assert_eq!(source.with_store(|s| s.verify())?, 1);
            assert_eq!(target.with_store(|s| s.verify())?, 1);
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(source.with_store(|s| s.verify())?, 1);
        assert_eq!(target.with_store(|s| s.verify())?, 0);
        set_contribution(service, holder.id(), ARCHIVE, 1 << 30);
        service.changed.notify_one();
        timeout(Duration::from_secs(10), async {
            while source.with_store(|s| s.has_site("example.com")) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(target.with_store(|s| s.verify())?, 1);
        Ok(())
    };
    tokio::select! { _ = service.run(Default::default) => unreachable!(), result = check => result }
}

#[tokio::test]
async fn the_slow_round_spaces_open_files_even_after_a_long_pause() -> Result<()> {
    quiet_open_files(true).await
}

#[tokio::test]
async fn without_the_ranking_the_slow_round_never_offers_open_files() -> Result<()> {
    quiet_open_files(false).await
}

async fn quiet_open_files(ranking: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [a.id(), b.id()];
    let a = if ranking {
        with_board(a, &holders, &net, &lookup).await?
    } else {
        a
    };
    let b = with_board(b, &holders, &net, &lookup).await?;
    let source = a.attach()?;
    let copy = b.attach()?;
    let run = a.service.run(Default::default);
    tokio::pin!(run);
    assert!(futures::poll!(&mut run).is_pending());
    for i in 0..12 {
        let capture = prepare_capture(&source, &format!("https://site{i:02}.com/"), i);
        source.with_store(|s| s.archive_group(&[capture]))?;
    }
    let check = async {
        for (count, seconds) in [(1, 3600), (2, 10)] {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds)).await;
            tokio::time::resume();
            if !ranking {
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert!(copy.with_store(|s| s.parts().is_empty()));
                return Ok(());
            }
            timeout(Duration::from_secs(5), async {
                while copy.with_store(|s| s.parts().len()) < count {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(copy.with_store(|s| s.parts().len()), count);
            let site = format!("site{:02}.com", count - 1);
            assert!(copy.with_store(|s| s.following(&site)));
            assert_eq!(
                copy.with_store(|s| s.open_archive(&site)),
                source.with_store(|s| s.open_archive(&site))
            );
        }
        Ok(())
    };
    tokio::select! { _ = run => unreachable!(), result = check => result }
}

#[tokio::test]
async fn frontier_wants_share_one_session_while_another_keeper_is_silent() -> Result<()> {
    use futures::{StreamExt, stream::FuturesUnordered};
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let b = with_board(b, &holders, &net, &lookup).await?;
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let (_store, _rows) = writer(&b.service, None)?;
    b.service
        .enable_crawling(Arc::new(server.fetcher()), Default::default());
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let mut board = offers(&[b.id(), silent]);
    board[0].weight = 1;
    let keep = a.service.keep.as_ref().unwrap();
    keep.refresh(board);
    tokio::time::pause();
    tokio::time::advance(owc_crawl::work::SILENCE).await;
    tokio::time::resume();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let submit = |id, count| {
        let names = (0..)
            .map(|i| format!("site-{i}.test"))
            .filter(move |name| keep.keeper(name).unwrap() == id)
            .take(count);
        names
            .map(|site| {
                let service = &a.service;
                let tx = tx.clone();
                let pattern = Pattern::parse(&format!("http://{site}:{}/", server.main)).unwrap();
                async move {
                    service
                        .register(
                            &CrawlRequest {
                                pattern,
                                from: None,
                                limit: 1,
                            },
                            tx,
                        )
                        .await
                }
            })
            .collect::<FuturesUnordered<_>>()
    };
    let work = async {
        let start = tokio::time::Instant::now();
        let mut silent = submit(silent, 16);
        let reports = tokio::select! {
            biased;
            _ = silent.next() => panic!("silent keeper finished first"),
            reports = timeout(protocol::HANDSHAKE, submit(b.id(), 24).collect::<Vec<_>>()) => reports?,
        };
        for report in reports {
            assert_eq!(report?.captured, 1);
        }
        assert_eq!(rx.len(), 24);
        assert_eq!(server.log().await.len(), 24);
        assert_eq!(
            b.service.requests.sessions.available_permits(),
            routes::MAX_ROOTS - 1
        );
        assert_eq!(
            a.service.requests.openings.available_permits(),
            routes::FANOUT - 1
        );
        let result = timeout(Duration::from_secs(7), silent.next())
            .await?
            .unwrap();
        assert!(result.is_err());
        assert!((5..=7).contains(&start.elapsed().as_secs()));
        rx.close();
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=b.service.run(Default::default)=>unreachable!(),result=work=>result}
}

#[tokio::test]
async fn a_warm_connection_does_not_hide_an_unanswered_want_or_offer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let b = Peer::new(&net, &lookup).await;
    let holders = [b.id()];
    let a = with_board(Peer::new(&net, &lookup).await, &holders, &net, &lookup).await?;
    let b = with_board(b, &holders, &net, &lookup).await?;
    let logs = Logs::open(a.dir.path());
    a.service
        .enable_crawling(Arc::new(server.fetcher()), logs.clone());
    let store = a.attach()?;
    let capture = prepare_capture(&store, TERMS, 1);
    store.with_store(|s| s.archive_group(&[capture]))?;
    store.with_store(|s| s.seal())?;
    let conn = a.service.requests.pool.get_or_connect(b.id()).await?;
    let slots = &b.service.requests.streams;
    let _held = slots.acquire_many(slots.available_permits() as u32).await?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let request = CrawlRequest {
        pattern: Pattern::parse("http://other.test/")?,
        from: None,
        limit: 1,
    };
    let check = async {
        let started = tokio::time::Instant::now();
        let error = a.service.register(&request, tx).await.unwrap_err();
        assert!(error.is::<tokio::time::error::Elapsed>(), "{error}");
        assert!(started.elapsed() >= protocol::HANDSHAKE);
        assert!(conn.close_reason().is_none());
        loop {
            if owc_logs::recent(a.dir.path(), 10)?.iter().any(|entry| {
                entry.line.contains("keeping site until holder confirms")
                    && entry.line.contains(&b.id().to_string())
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(store.with_store(|s| s.verify())?, 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {_=a.service.run(Default::default)=>unreachable!(),result=timeout(Duration::from_secs(9),check)=>result?}
}

#[tokio::test]
async fn a_sealed_offer_can_arrive_before_the_replacement_holders_board() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let a = with_board(a, &[b.id()], &net, &lookup).await?;
    let b = with_board(b, &[a.id()], &net, &lookup).await?;
    let source = a.attach()?;
    let replacement = b.attach()?;
    let capture = prepare_capture(&source, TERMS, 1);
    source.with_store(|s| s.archive_group(&[capture]))?;
    source.with_store(|s| s.seal())?;
    let (_conn, mut rx) = a
        .service
        .frontier_request(
            b.id().into(),
            protocol::FrontierRequest::Offer("example.com".into(), None),
        )
        .await?;
    let reply = rx.read_to_end(1);
    tokio::pin!(reply);
    assert!(
        timeout(Duration::from_millis(150), &mut reply)
            .await
            .is_err()
    );
    assert_eq!(replacement.with_store(|s| s.verify())?, 0);
    b.service.keep.as_ref().unwrap().refresh(offers(&[b.id()]));
    assert_eq!(timeout(protocol::HANDSHAKE, reply).await??, [1]);
    timeout(protocol::HANDSHAKE, async {
        while source.with_store(|s| s.has_site("example.com")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(replacement.with_store(|s| s.verify())?, 1);
    Ok(())
}
