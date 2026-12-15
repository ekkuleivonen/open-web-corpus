use std::os::unix::fs::PermissionsExt;

use super::*;
use owc_parse::{PARSER_VERSION, ParseProgram};
use owc_store::build_missing_rows;

fn counting(peer: &Peer) -> Result<ParseProgram> {
    let path = peer.dir.path().join("count");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nprintf x >> '{}'/calls\nexec '{}'\n",
            peer.dir.path().display(),
            parse_program::parse_program_path().display()
        ),
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(ParseProgram::new(path, Default::default()))
}

fn calls(peer: &Peer) -> u64 {
    peer.dir
        .path()
        .join("calls")
        .metadata()
        .map_or(0, |m| m.len())
}

fn route(holder: &Peer, index: &Peer) -> Result<()> {
    settings(&holder.service, r#"{"roles":["storage:archive"]}"#);
    holder
        .service
        .routes([(index.id(), index.service.endpoint.addr())].into())?;
    set_contribution(&holder.service, index.id(), INDEX, 1 << 30);
    Ok(())
}

fn open(peer: &Peer) -> Result<Store> {
    Ok(Store::open(peer.dir.path())?)
}

async fn publish(peer: &Peer) -> Result<()> {
    peer.service
        .publish_parsed(&mut parsed::Publications::default())
        .await
}

async fn check(peer: &Peer, segment: Segment) -> Result<catchup::Batch> {
    peer.service.check_segment(segment, &Logs::default()).await
}

#[tokio::test]
#[ignore]
async fn only_three_of_a_thousand_signed_captures_need_the_writer_after_the_fetcher_stops()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let archive = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    let reference = Peer::new(&net, &lookup).await;
    let part = Part::whole_site("offline.invalid");
    let program = counting(&index)?;
    let mut expected = Vec::new();
    let mut missing = Vec::new();
    let path = {
        let signing = open(&fetcher)?;
        let mut warc = open(&archive)?;
        let mut rows = open(&index)?;
        let mut clean = open(&reference)?;
        for at in 0..1000 {
            let url = format!("https://offline.invalid/terms/{}", at % 7);
            let mut record = CaptureRecord::new(&url, at, "terms");
            record.http_status = Some(200);
            record.format = Some("html".into());
            let body = format!("<h2>Version {at}</h2>");
            let signed = signing.prepare(record, Some(body.as_bytes()), Some(body.as_bytes()))?;
            expected.push(vec![
                Value::Text(hex(&signed.id())),
                Value::Text(fetcher.id().to_string()),
                Value::Text(format!("Version {at}")),
            ]);
            warc.receive("offline.invalid", &signed)?;
            clean.keep_rows(&part, &signed)?;
            if [10, 517, 998].contains(&at) {
                missing.push(signed.id());
            } else {
                rows.keep_rows(&part, &signed)?;
            }
        }
        warc.seal()?.unwrap()
    };
    archive
        .service
        .routes([(fetcher.id(), fetcher.service.endpoint.addr())].into())?;
    fetcher.router.shutdown().await?;
    drop(fetcher);
    let segment = Segment::parse(&path).unwrap();
    let original = fs::read(&path)?;
    let archive = archive.restart(&net, &lookup).await;
    route(&archive, &index)?;
    let rows = index.attach()?;
    let clean = reference.attach()?;
    let build = |peer: &Peer, parser: &ParseProgram| {
        build_missing_rows(peer.dir.path(), parser, &AtomicBool::new(false))
    };
    build(&index, &program)?;
    build(
        &reference,
        &parse_program::parse_program(Default::default()),
    )?;
    assert_eq!(calls(&index), 997);
    assert_eq!(
        headings(&reference.service, &clean, "terms").await,
        expected
    );
    assert_eq!(headings(&index.service, &rows, "terms").await.len(), 997);
    publish(&index).await?;
    assert!(check(&archive, segment).await.is_err());
    assert!(archive.service.payloads.lock().unwrap().is_empty());
    let mut batches = Vec::new();
    let mut delivered = 0;
    let mut checked = 0;
    for _ in 0..1000usize.div_ceil(parsed::BATCH) {
        let batch = check(&archive, segment).await?;
        assert!(!batch.complete);
        batches.push(batch.captures);
        delivered += batch.accepted;
        checked += batch.confirmed;
        if batch.accepted > 0 {
            publish(&index).await?;
        }
    }
    assert_eq!((checked, delivered), (997, 3));
    assert_eq!(calls(&index), 997);
    let pending = check(&archive, segment).await?;
    assert!(!pending.complete && pending.accepted == 0);
    batches.push(pending.captures);
    assert_eq!(archive.service.payloads.lock().unwrap().len(), 3);
    build(&index, &program)?;
    publish(&index).await?;
    let mut complete = false;
    for _ in 0..batches.len() {
        let batch = check(&archive, segment).await?;
        assert_eq!(batch.accepted, 0);
        batches.push(batch.captures);
        if batch.complete {
            complete = true;
            break;
        }
    }
    assert!(complete);
    assert_eq!(calls(&index), 1000);
    assert_eq!(headings(&index.service, &rows, "terms").await, expected);
    let kept = rows.with_store(|s| s.records(&part))?;
    assert_eq!(
        kept[997..].iter().map(|s| s.capture_id).collect::<Vec<_>>(),
        missing
    );
    let payloads = archive.service.payloads.lock().unwrap().clone();
    assert_eq!(payloads.len(), 3);
    let signed = payloads.iter().map(|(_, n)| n).sum::<usize>();
    let traffic = archive.service.traffic.lock().unwrap().clone();
    assert_eq!(
        traffic.iter().map(|(id, _)| *id).collect::<BTreeSet<_>>(),
        [index.id()].into()
    );
    let metadata = traffic.iter().map(|(_, n)| n).sum::<usize>();
    let archive = archive.restart(&net, &lookup).await;
    let repeat = check(&archive, segment).await?;
    assert!(repeat.complete && repeat.captures == 0);
    assert_eq!(build(&index, &program)?, 0);
    assert_eq!(calls(&index), 1000);
    assert!(archive.service.traffic.lock().unwrap().is_empty());
    assert_eq!(original, fs::read(path)?);
    println!(
        "1,000 archived, 997 committed, batches {batches:?}, one peer, {metadata} metadata bytes, {signed} signed bytes; 3 parses, 0 on restart"
    );
    Ok(())
}

fn sealed(peer: &Peer, captures: &[SignedCapture]) -> Result<Segment> {
    let mut store = open(peer)?;
    for capture in captures {
        store.receive("example.com", capture)?;
    }
    Ok(Segment::parse(&store.seal()?.unwrap()).unwrap())
}

#[tokio::test]
async fn a_lost_receipt_an_expired_claim_and_a_late_fetcher_cannot_publish_twice() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let archive = Peer::new(&net, &lookup).await;
    let replica = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let (fetcher, _a) = writer(&a.service, None)?;
    let captures = (1..=3)
        .map(|at| prepare_capture(&fetcher, TERMS, at))
        .collect::<Vec<_>>();
    let segment = sealed(&archive, &captures)?;
    let path = segment.path(replica.dir.path(), "replicas");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::copy(segment.path(archive.dir.path(), "archive"), &path)?;
    for peer in [&a, &archive, &replica] {
        route(peer, &index)?;
    }
    set_contribution(&a.service, other.id(), INDEX, 2 << 30);
    let rows = index.attach()?;
    let spare = other.attach()?;
    let held = index.service.reply_gate.lock().await;
    {
        let mut started = std::pin::pin!(check(&archive, segment));
        tokio::select! {
            result = &mut started => panic!("stopped too soon: {result:?}"),
            result = timeout(Duration::from_secs(5),index.service.reached_gate.notified()) => result?,
        }
        let waiting = check(&replica, segment).await?;
        assert!(
            matches!(waiting.pending, Some(catchup::Reason::Claimed(wait)) if wait > Duration::ZERO && wait <= Duration::from_secs(30))
        );
        assert!(replica.service.payloads.lock().unwrap().is_empty());
    }
    drop(held);
    assert_eq!(index.service.builds.lock().unwrap().len(), 1);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    let choices = Choices::default();
    let held = index.service.repair_write.lock().await;
    let resumed = check(&replica, segment);
    tokio::pin!(resumed);
    tokio::select! {
        result = &mut resumed => panic!("repair never tried the unassigned capture: {result:?}"),
        result = timeout(Duration::from_secs(5), async {
            while replica.service.attempts.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    assert_eq!(
        submit(&a, &choices, &captures[1]).await,
        (Some(other.id()), WriteResult::Confirmed)
    );
    drop(held);
    let resumed = timeout(Duration::from_secs(5), resumed).await??;
    assert!(!resumed.complete && resumed.confirmed == 0);
    assert_eq!(replica.service.payloads.lock().unwrap().len(), 2);
    assert_eq!(resumed.accepted, 1);
    let stored = |writer: &CrawlStore| -> Result<Vec<_>> {
        Ok(writer
            .with_store(|s| s.records(&Part::whole_site("example.com")))?
            .into_iter()
            .map(|row| row.capture_id)
            .collect())
    };
    assert_eq!(stored(&rows)?, [captures[0].id(), captures[2].id()]);
    assert_eq!(stored(&spare)?, [captures[1].id()]);
    assert_eq!(
        index.service.builds.lock().unwrap()[&(PARSER_VERSION, segment.hash)].0,
        replica.id()
    );
    index.service.builds.lock().unwrap().clear();
    let (duplicate, _) = tokio::join!(check(&archive, segment), submit(&a, &choices, &captures[0]));
    assert_eq!(duplicate?.accepted, 0);
    for peer in [&index, &other] {
        build_missing_rows(
            peer.dir.path(),
            &parse_program::parse_program(Default::default()),
            &AtomicBool::new(false),
        )?;
    }
    let mut answer = headings(&index.service, &rows, "terms").await;
    answer.extend(headings(&other.service, &spare, "terms").await);
    assert_eq!(answer.len(), 3);
    for capture in &captures {
        assert!(answer.contains(&vec![
            Value::Text(hex(&capture.id())),
            Value::Text(a.id().to_string()),
            Value::Text("Cancellation".into())
        ]));
    }
    assert!(check(&archive, segment).await?.complete);
    Ok(())
}

#[tokio::test]
async fn losing_a_directory_after_acceptance_cannot_send_the_capture_to_a_second_writer()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let archive = Peer::new(&net, &lookup).await;
    let first = Peer::new(&net, &lookup).await;
    let replacement = Peer::new(&net, &lookup).await;
    let writer = first.attach()?;
    let capture = prepare_capture(&writer, TERMS, 1);
    let segment = sealed(&archive, &[capture])?;
    route(&archive, &first)?;
    set_contribution(&archive.service, replacement.id(), INDEX, 1 << 29);
    let live = first.service.live_write.lock().await;
    let busy = check(&archive, segment).await?;
    assert!(matches!(
        busy.pending,
        Some(catchup::Reason::Temporary("index writer busy"))
    ));
    assert_eq!(busy.accepted, 0);
    assert_eq!(attempts(&archive), [first.id()]);
    drop(live);
    set_contribution(&archive.service, replacement.id(), INDEX, 2 << 30);
    assert_eq!(check(&archive, segment).await?.accepted, 1);
    assert_eq!(attempts(&archive), [first.id()]);
    let archive = archive.restart(&net, &lookup).await;
    archive.service.forget(first.id());
    archive
        .service
        .unreachable
        .lock()
        .unwrap()
        .insert(first.id());
    route(&archive, &replacement)?;
    let other = replacement.attach()?;
    let pending = check(&archive, segment).await?;
    assert!(!pending.complete && pending.accepted == 0);
    assert!(archive.service.payloads.lock().unwrap().is_empty());
    assert!(other.with_store(|store| store.parts()).is_empty());
    archive
        .service
        .unreachable
        .lock()
        .unwrap()
        .remove(&first.id());
    build_missing_rows(
        first.dir.path(),
        &parse_program::parse_program(Default::default()),
        &AtomicBool::new(false),
    )?;
    assert!(check(&archive, segment).await?.complete);
    Ok(())
}

#[tokio::test]
async fn an_unreachable_or_stale_history_leaves_only_its_own_ids_unresolved() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let archive = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let holder = Peer::new(&net, &lookup).await;
    let (rows, _builder) = writer(&holder.service, None)?;
    let (new, _index) = writer(&index.service, None)?;
    let mut captures = Vec::new();
    for (at, format, text) in [(1, "html", "<p>No heading</p>"), (2, "json", "{")] {
        let mut record = CaptureRecord::new(TERMS, at, "terms");
        record.http_status = Some(200);
        record.format = Some(format.into());
        let capture =
            rows.with_store(|s| s.prepare(record, Some(text.as_bytes()), Some(text.as_bytes())))?;
        rows.with_store(|s| s.keep_rows(&Part::whole_site("example.com"), &capture))?;
        captures.push(capture);
    }
    captures.push(prepare_capture(&rows, "https://example.com/z", 3));
    let segment = sealed(&archive, &captures)?;
    route(&archive, &index)?;
    holder
        .service
        .routes([(index.id(), index.service.endpoint.addr())].into())?;
    ready(&holder.service, 2).await?;
    publish(&holder).await?;
    archive
        .service
        .unreachable
        .lock()
        .unwrap()
        .insert(holder.id());
    let db = rusqlite::Connection::open(index.dir.path().join(parsed::DATABASE))?;
    db.execute("UPDATE entries SET issued = 0", [])?;
    index.service.expire_parsed().await?;
    settings(&index.service, r#"{"cpu_millicores":0}"#);
    let first = check(&archive, segment).await?;
    assert_eq!(
        (first.confirmed, first.accepted, first.complete),
        (0, 0, false)
    );
    assert_eq!(attempts(&archive), [index.id()]);
    db.execute("DELETE FROM entries", [])?;
    settings(&index.service, "{}");
    let gap = check(&archive, segment).await?;
    assert_eq!((gap.confirmed, gap.accepted, gap.complete), (0, 1, false));
    ready(&index.service, 1).await?;
    assert_eq!(
        headings(&index.service, &new, "terms").await[0][0],
        Value::Text(hex(&captures[2].id()))
    );
    publish(&holder).await?;
    let offline = check(&archive, segment).await?;
    assert_eq!(
        (offline.confirmed, offline.accepted, offline.complete),
        (1, 0, false)
    );
    archive
        .service
        .unreachable
        .lock()
        .unwrap()
        .remove(&holder.id());
    holder.service.short_reply.store(true, Ordering::Relaxed);
    let truncated = check(&archive, segment).await?;
    assert_eq!(
        (truncated.confirmed, truncated.accepted, truncated.complete),
        (1, 0, false)
    );
    rows.with_store(|s| {
        s.keep_rows(
            &Part::whole_site("example.com"),
            &prepare_capture(&new, TERMS, 4),
        )
    })?;
    ready(&holder.service, 3).await?;
    archive.service.traffic.lock().unwrap().clear();
    let stale = check(&archive, segment).await?;
    assert!(matches!(
        stale.pending,
        Some(catchup::Reason::Temporary("parsed version changed"))
    ));
    assert!(archive.service.traffic.lock().unwrap().len() <= 32);
    assert_eq!(
        (stale.confirmed, stale.accepted, stale.complete),
        (1, 0, false)
    );
    let previous: Vec<u8> =
        db.query_row("SELECT data FROM entries WHERE level=-1", [], |r| r.get(0))?;
    for replacement in [None, Some(previous)] {
        publish(&holder).await?;
        let _ = futures::FutureExt::now_or_never(index.service.reached_gate.notified());
        let gate = index.service.reply_gate.lock().await;
        let mut checking = std::pin::pin!(check(&archive, segment));
        tokio::select! {
            reached = timeout(Duration::from_secs(5), index.service.reached_gate.notified()) => reached?,
            result = &mut checking => panic!("missed discovery: {result:?}"),
        }
        rows.with_store(|s| {
            s.keep_rows(
                &Part::whole_site("example.com"),
                &prepare_capture(&new, TERMS, if replacement.is_none() { 5 } else { 6 }),
            )
        })?;
        if let Some(head) = &replacement {
            db.execute("UPDATE entries SET data=? WHERE level=-1", [head])?;
        } else {
            db.execute("DELETE FROM entries WHERE level=-1", [])?;
        }
        drop(gate);
        let failed = checking.await?;
        let expected = if replacement.is_none() {
            "missing parsed source after refresh"
        } else {
            "inconsistent parsed source after refresh"
        };
        assert!(
            matches!(failed.pending, Some(catchup::Reason::Temporary(reason)) if reason == expected),
            "{failed:?}"
        );
        assert_eq!(
            (failed.confirmed, failed.accepted, failed.complete),
            (1, 0, false)
        );
        assert_eq!(archive.service.payloads.lock().unwrap().len(), 1);
    }
    ready(&holder.service, 5).await?;
    publish(&holder).await?;
    let recovered = check(&archive, segment).await?;
    assert_eq!(
        (recovered.confirmed, recovered.accepted, recovered.complete),
        (3, 0, true)
    );
    let errors = query(
        &holder.service,
        &rows,
        "SELECT parse_error FROM documents JOIN captures USING (capture_id) ORDER BY observed_at",
    )
    .await;
    assert_eq!(
        errors[..2],
        [
            vec![Value::Null],
            vec![Value::Text("document_malformed".into())]
        ]
    );
    assert_eq!(archive.service.payloads.lock().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_new_parser_restarts_at_the_next_batch_without_rewriting_the_archive_or_its_lookup()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let signer = Peer::new(&net, &lookup).await;
    let (fetcher, _builder) = writer(&signer.service, None)?;
    let captures = (0..=parsed::BATCH)
        .map(|i| prepare_capture(&fetcher, TERMS, i as i64))
        .collect::<Vec<_>>();
    let segment = sealed(&peer, &captures)?;
    let path = segment.path(peer.dir.path(), "archive");
    let original = fs::read(&path)?;
    let old = PARSER_VERSION - 1;
    let previous = segment.checkpoint(peer.dir.path(), old);
    let old_input = Part::for_parser("example.com", old);
    let reference = Peer::new(&net, &lookup).await;
    {
        let mut store = open(&peer)?;
        let mut clean = open(&reference)?;
        for capture in &captures {
            store.keep_rows(&old_input, capture)?;
            clean.keep_rows(&Part::whole_site("example.com"), capture)?;
        }
    }
    let clean = reference.attach()?;
    build_missing_rows(
        reference.dir.path(),
        &parse_program::parse_program(Default::default()),
        &AtomicBool::new(false),
    )?;
    let replica = segment.path(reference.dir.path(), "replicas");
    fs::create_dir_all(replica.parent().unwrap())?;
    fs::copy(&path, &replica)?;
    assert_eq!(check(&reference, segment).await?.confirmed, parsed::BATCH);
    assert!(check(&reference, segment).await?.complete);
    fs::create_dir_all(previous.parent().unwrap())?;
    fs::copy(
        segment.checkpoint(reference.dir.path(), PARSER_VERSION),
        &previous,
    )?;
    let before = fs::read(&previous)?;
    peer.service.local(segment).await?;
    let program = counting(&peer)?;
    let rows = peer.attach()?;
    let site = Selection::Site("example.com".into());
    let plan = peer.service.parsed(site.clone(), true).await?;
    assert!(plan.incomplete && plan.views.is_empty());
    assert_eq!(
        build_missing_rows(peer.dir.path(), &program, &AtomicBool::new(false))?,
        0
    );
    assert_eq!(check(&peer, segment).await?.accepted, parsed::BATCH);
    assert_eq!(calls(&peer), 0);
    drop(rows);
    let peer = peer.restart(&net, &lookup).await;
    let rows = peer.attach()?;
    let last = check(&peer, segment).await?;
    assert_eq!((last.captures, last.accepted, last.complete), (1, 1, false));
    build_missing_rows(peer.dir.path(), &program, &AtomicBool::new(false))?;
    assert_eq!(calls(&peer), captures.len() as u64);
    assert!(!check(&peer, segment).await?.complete);
    assert!(check(&peer, segment).await?.complete);
    let plan = peer.service.parsed(site, true).await?;
    assert!(!plan.incomplete);
    assert_eq!(plan.views.len(), 1);
    assert_eq!(plan.views[0].parsed, captures.len() as u64);
    let expected = captures
        .iter()
        .map(|capture| {
            vec![
                Value::Text(hex(&capture.id())),
                Value::Text(signer.id().to_string()),
                Value::Text("Cancellation".into()),
            ]
        })
        .collect::<Vec<_>>();
    assert_eq!(
        headings(&reference.service, &clean, "terms").await,
        expected
    );
    assert_eq!(headings(&peer.service, &rows, "terms").await, expected);
    assert_eq!(
        rows.with_store(|s| s.records(&old_input))?.len(),
        captures.len()
    );
    assert_eq!(fs::read(previous)?, before);
    assert_eq!(fs::read(path)?, original);
    assert!(peer.service.traffic.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn background_checks_start_without_a_notification_and_reject_changed_evidence() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let signer = Peer::new(&net, &lookup).await;
    let (fetcher, _builder) = writer(&signer.service, None)?;
    let capture = prepare_capture(&fetcher, TERMS, 1);
    let segment = sealed(&peer, std::slice::from_ref(&capture))?;
    let path = segment.path(peer.dir.path(), "archive");
    let (rows, _builder) = writer(&peer.service, None)?;
    peer.service.local(segment).await?;
    let original = fs::read(&path)?;
    let mut broken = original.clone();
    broken[0] ^= 1;
    fs::write(&path, broken)?;
    assert!(check(&peer, segment).await.is_err());
    assert!(attempts(&peer).is_empty());
    fs::write(&path, original)?;
    for restricted in [
        r#"{"roles":["storage:index"]}"#,
        r#"{"cpu_millicores":0}"#,
        r#"{"memory_bytes":1}"#,
        r#"{"disk_bytes":0}"#,
    ] {
        settings(&peer.service, restricted);
        assert!(check(&peer, segment).await.is_err());
    }
    assert!(attempts(&peer).is_empty());
    settings(&peer.service, "{}");
    peer.service
        .routes([(signer.id(), signer.service.endpoint.addr())].into())?;
    peer.service.unreachable.lock().unwrap().insert(signer.id());
    assert!(check(&peer, segment).await.is_err());
    assert!(!peer.service.book.lock().unwrap().contains_key(&signer.id()));
    assert!(attempts(&peer).is_empty());
    signer.router.shutdown().await?;
    let logs = Logs::open(peer.dir.path());
    tokio::select! {
        _ = peer.service.check_sealed_warcs(logs.clone()) => unreachable!(),
        result = ready(&peer.service,1) => result?,
    }
    logs.close();
    assert!(written(peer.dir.path()).contains("index_repair"));
    assert_eq!(attempts(&peer), [peer.id()]);
    assert_eq!(
        headings(&peer.service, &rows, "terms").await[0][0],
        Value::Text(hex(&capture.id()))
    );
    assert!(check(&peer, segment).await?.complete);
    Ok(())
}

#[tokio::test]
async fn one_capture_over_the_memory_limit_does_not_hold_up_a_smaller_gap() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let fetcher = Peer::new(&net, &lookup).await;
    let (source, _builder) = writer(&fetcher.service, None)?;
    let mut record = CaptureRecord::new(TERMS, 1, "terms");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let text = vec![b'x'; 16 << 10];
    let large = source.with_store(|s| s.prepare(record, Some(&text), Some(&text)))?;
    let small = prepare_capture(&source, TERMS, 2);
    let id = small.id();
    let segment = sealed(&peer, &[large, small])?;
    let rows = peer.attach()?;
    settings(
        &peer.service,
        &format!(r#"{{"memory_bytes":{}}}"#, owc_store::MAX_CAPTURE + 4096),
    );
    let live = peer.service.live_write.lock().await;
    let deferred = timeout(Duration::from_secs(2), check(&peer, segment)).await??;
    assert!(!deferred.complete && deferred.accepted == 0);
    assert!(matches!(
        deferred.pending,
        Some(catchup::Reason::Temporary("index writer busy"))
    ));
    assert!(
        !rows
            .with_store(|store| store.parts())
            .contains(&Part::whole_site("example.com"))
    );
    drop(live);
    let first = check(&peer, segment).await?;
    assert_eq!(
        (first.captures, first.accepted, first.complete),
        (2, 1, false)
    );
    let kept = rows.with_store(|s| s.records(&Part::whole_site("example.com")))?;
    assert_eq!(kept[0].capture_id, id);
    settings(&peer.service, "{}");
    assert_eq!(check(&peer, segment).await?.accepted, 1);
    Ok(())
}

#[tokio::test]
async fn a_repair_rechecks_the_version_and_branch_changed_by_another_repair() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let archive = Peer::new(&net, &lookup).await;
    let index = Peer::new(&net, &lookup).await;
    let fetcher = archive.attach()?;
    let captures = (1..=4)
        .map(|n| prepare_capture(&fetcher, TERMS, n))
        .collect::<Vec<_>>();
    drop(fetcher);
    let earlier = sealed(&index, &captures[1..2])?;
    let later = sealed(&archive, &captures[..3])?;
    route(&archive, &index)?;
    let rows = index.attach()?;
    for capture in [&captures[0], &captures[3]] {
        rows.with_store(|s| s.keep_rows(&Part::whole_site("example.com"), capture))?;
    }
    let build = || {
        build_missing_rows(
            index.dir.path(),
            &parse_program::parse_program(Default::default()),
            &AtomicBool::new(false),
        )
    };
    assert_eq!(build()?, 2);
    publish(&index).await?;
    for pass in 0..2 {
        let _ = futures::FutureExt::now_or_never(index.service.reached_gate.notified());
        let gate = index.service.reply_gate.lock().await;
        let mut checking = std::pin::pin!(check(&archive, later));
        tokio::select! {
            reached = timeout(Duration::from_secs(5), index.service.reached_gate.notified()) => reached?,
            result = &mut checking => panic!("missed discovery: {result:?}"),
        }
        if pass == 0 {
            assert_eq!(check(&index, earlier).await?.accepted, 1);
        } else {
            assert_eq!(build()?, 2);
        }
        publish(&index).await?;
        drop(gate);
        let batch = checking.await?;
        if pass == 0 {
            assert_eq!(
                (batch.confirmed, batch.accepted, batch.complete),
                (1, 1, false)
            );
        } else {
            assert_eq!(
                (batch.confirmed, batch.accepted, batch.complete),
                (3, 0, true)
            );
        }
        assert_eq!(archive.service.payloads.lock().unwrap().len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_claimed_file_waits_while_another_is_repaired_then_resumes_without_a_reader() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let holder = Peer::new(&net, &lookup).await;
    let other = Peer::new(&net, &lookup).await;
    let signer = other.attach()?;
    let mut files = [
        sealed(&holder, &[prepare_capture(&signer, TERMS, 1)])?,
        sealed(&holder, &[prepare_capture(&signer, TERMS, 2)])?,
    ];
    files.sort();
    let _writer = holder.attach()?;
    let logs = Logs::open(holder.dir.path());
    tokio::time::pause();
    holder
        .service
        .claim_build(other.id(), PARSER_VERSION, files[0].hash)?;
    tokio::time::advance(Duration::from_secs(23)).await;
    holder.service.sealed.notify_one();
    let checks = holder.service.check_sealed_warcs(logs.clone());
    tokio::pin!(checks);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    for (elapsed, count) in [(0, 2), (6000, 3), (1001, 4)] {
        tokio::time::advance(Duration::from_millis(elapsed)).await;
        tokio::select! {
            _ = &mut checks => unreachable!(),
            _ = async {
                while written(holder.dir.path()).matches("index_check").count() < count
                    || (count == 4 && !files[0].checkpoint(holder.dir.path(), PARSER_VERSION).exists()) {
                    assert!(std::time::Instant::now() < deadline, "{count}: {}", written(holder.dir.path()));
                    tokio::task::yield_now().await;
                }
            } => (),
        }
        assert!(
            files[1]
                .checkpoint(holder.dir.path(), PARSER_VERSION)
                .exists()
        );
        assert_eq!(
            files[0]
                .checkpoint(holder.dir.path(), PARSER_VERSION)
                .exists(),
            count == 4
        );
    }
    logs.close();
    let lines = written(holder.dir.path());
    assert_eq!(lines.matches("another builder").count(), 1);
    assert!(lines.contains("\"retry_after_ms\":7000"));
    assert_eq!(attempts(&holder), [holder.id(); 2]);
    Ok(())
}
