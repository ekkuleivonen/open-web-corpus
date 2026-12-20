use super::super::sealed::distributed::{collect, start};
use super::*;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn a_stale_version_note_does_not_block_an_upgraded_peer() -> Result<()> {
    let [a, b, _c] = chain().await?;
    let _store = a.attach()?;
    b.service.note_other_version(&a.service);
    assert!(matches!(
        b.service
            .ask(a.id().into(), Request::CanAnswer(vec![]))
            .await?,
        Reply::Available(_)
    ));
    Ok(())
}

#[tokio::test]
async fn a_misdirected_want_cannot_split_a_healthy_site() -> Result<()> {
    let [a, b, c] = chain().await?;
    let server = TestServer::start().await;
    let _first = a.attach()?;
    let second = b.attach()?;
    for peer in [&a, &b] {
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
    }
    let mut board = offers(&[a.id(), b.id()]);
    board[1].cpu_millicores = 0;
    a.service.keep.refresh(board.clone());
    b.service.keep.refresh(board.clone());
    c.service.keep.refresh(offers(&[b.id()]));
    let request = CrawlRequest {
        name: None,
        pattern: Pattern::parse(&server.pattern("other.test/*"))?,
        from: None,
        limit: 1,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let work = async {
        let error = c.service.register(&request, tx.clone()).await.unwrap_err();
        assert!(
            error.to_string().contains("higher dispatcher available"),
            "{error}"
        );
        assert!(!second.with_store(|s| s.has_site("other.test")));
        assert!(server.log().await.is_empty());
        Limits {
            disk_bytes: Some(1),
            ..Default::default()
        }
        .save(a.dir.path())?;
        c.service.keep.refresh(board);
        assert_eq!(c.service.register(&request, tx).await?.captured, 1);
        assert!(second.with_store(|s| s.has_site("other.test")));
        assert_eq!(server.log().await.len(), 1);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),result=timeout(Duration::from_secs(10),work)=>result? }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_version_change_preserves_holders_for_wants_links_and_queries() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    for i in 1..=4 {
        peers.push(
            Peer::open(
                &net,
                &lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    board[0].storage = 1;
    let site = "other.test";
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
        peer.service
            .enable_crawling(Arc::new(server.fetcher()), Default::default());
        assert!(
            peer.service
                .capacity
                .set(Capacity::controlled(8000, 4 << 30))
                .is_ok()
        );
    }
    let ranks = peers[0].service.keep.holders(site);
    peers.sort_by_key(|p| ranks.iter().position(|id| *id == p.id()).unwrap_or(3));
    let [a, b, c, d] = peers.as_slice() else {
        unreachable!()
    };
    let (first, _ar) = writer(&a.service, None)?;
    let (second, _br) = writer(&b.service, None)?;
    let (third, _cr) = writer(&c.service, None)?;
    let (outside, _dr) = writer(&d.service, None)?;
    a.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    set_contribution(&b.service, d.id(), 1 << 30);
    b.service.note_other_version(&d.service);
    d.service.note_other_version(&b.service);
    let work = async {
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let mut request = CrawlRequest {
            name: Some("news".into()),
            pattern: Pattern::parse("http://*.test/*")?,
            from: Some(server.url("other.test/first")),
            limit: 1,
        };
        assert_eq!(d.service.register(&request, tx.clone()).await?.captured, 1);
        assert!(second.with_store(|s| s.has_site(site)));
        assert!(!first.with_store(|s| s.has_site(site)));
        ends::wait_for(&third, |s| s.has_site(site)).await?;
        let indexes = d.service.keep.index_holders(site);
        for peer in [b, c, d] {
            if indexes.contains(&peer.id()) {
                ready(&peer.service, 1).await?;
            }
        }
        for sql in [
            "SELECT count(*) FROM captures WHERE site='other.test'",
            "SELECT count(*) FROM captures",
        ] {
            let run = start(d, sql).await?;
            if sql.contains("WHERE") {
                let holder = indexes.iter().find(|&&id| id != a.id()).unwrap();
                assert!(run.status.to_string().contains(&holder.to_string()));
            }
            assert_eq!(collect(run).await?.0, [vec![Value::Integer(1)]]);
        }
        assert!(
            d.service
                .want_status("other.test/news")
                .await?
                .contains("1 capture")
        );
        request.from = Some(server.url("status.test/redirect/other-site"));
        request.limit = 2;
        assert_eq!(d.service.register(&request, tx).await?.captured, 2);
        let part = Part::whole_site(site);
        let pages = second.with_store(|s| s.captures(&part))?;
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|p| *p.record.peer != *a.id().as_bytes()));
        assert!(b.service.keep.may_write(site, b.id()).is_err());
        ends::wait_for(&third, |s| s.captures(&part).is_ok_and(|p| p.len() == 2)).await?;
        assert!(!first.with_store(|s| s.has_site(site)));
        a.service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
        b.service.keep.reconnected();
        ends::wait_for(&first, |s| s.captures(&part).is_ok_and(|p| p.len() == 2)).await?;
        assert_eq!(d.service.keep.holders(site), ranks);
        assert_eq!(
            outside.with_store(|s| s.has_site(site)),
            indexes.contains(&d.id())
        );
        assert_eq!(server.log().await.len(), 3);
        Ok(())
    };
    tokio::select! { _=a.service.run()=>unreachable!(),_=b.service.run()=>unreachable!(),_=c.service.run()=>unreachable!(),_=d.service.run()=>unreachable!(),result=timeout(Duration::from_secs(30),work)=>result? }
}
