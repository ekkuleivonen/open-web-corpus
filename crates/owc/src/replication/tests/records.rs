use super::*;
use owc_crawl::{
    file::{CrawlFile, State},
    index::{Index, Phase},
};

fn start(peer: &Peer) -> Result<Index> {
    let mut db = Index::open(peer.dir.path())?;
    db.start(
        &CrawlFile {
            id: "1p1".into(),
            pattern: "https://example.org/*".into(),
            from: None,
            limit: 3000,
            state: State::Running,
        },
        peer.id(),
    )?;
    Ok(db)
}

#[tokio::test]
async fn an_interrupted_or_old_revision_cannot_replace_a_confirmed_crawl() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    let offers = [b.offer(&[INDEX])].into();
    let old = a.service.signed_record("1p1")?.unwrap();
    let keep = |s: &crate::replication::records::Signed| {
        Request::KeepRecord(
            Box::new(s.clone()),
            [(a.id(), a.service.statement(s, true))].into(),
        )
    };
    fs::write(b.dir.path().join("offer.json"), r#"{"disk_bytes":1}"#)?;
    a.service.maintain_records(&offers, 0, true).await?;
    assert!(b.service.signed_record("1p1")?.is_none());
    fs::remove_file(b.dir.path().join("offer.json"))?;
    a.service.maintain_records(&offers, 1, true).await?;
    assert_eq!(
        old.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    db.append(
        "1p1",
        (0..2500_u32).map(|n| Ok(*blake3::hash(&n.to_le_bytes()).as_bytes())),
    )?;
    let new = a.service.signed_record("1p1")?.unwrap();
    let (conn, mut reply) = a.service.begin(b.id().into(), &keep(&new)).await?;
    let (mut send, mut offset) = timeout(Duration::from_secs(5), conn.accept_bi()).await??;
    assert_eq!(offset.read_to_end(8).await?, 0u64.to_be_bytes());
    send.write_all(&[1; 320]).await?;
    send.finish()?;
    assert!(matches!(
        serde_json::from_slice(&reply.read_to_end(256).await?)?,
        Reply::Refused
    ));
    let b = b.restart(&net, &lookup).await;
    assert_eq!(
        old.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    a.service
        .maintain_records(&[b.offer(&[INDEX])].into(), 2, true)
        .await?;
    assert_eq!(
        new.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    assert!(matches!(
        a.service.ask(b.id().into(), keep(&old)).await?,
        Reply::Stale
    ));
    let mut forged = new.clone();
    forged.summary.phase = Phase::Capped;
    assert!(matches!(
        a.service.ask(b.id().into(), keep(&forged)).await?,
        Reply::Refused
    ));
    assert_eq!(
        new.summary,
        b.service.signed_record("1p1")?.unwrap().summary
    );
    Index::read(b.dir.path())?.unwrap().verify(&new.summary)?;
    Ok(())
}

#[tokio::test]
async fn a_surviving_record_waits_for_a_confirmed_holder_not_a_missing_first_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let mut db = start(&a)?;
    db.append("1p1", [Ok([123; 32])])?;
    let running = db.summaries()?.pop().unwrap();
    a.service
        .maintain_records(&[b.offer(&[INDEX])].into(), 0, true)
        .await?;
    let spare = [c.offer(&[INDEX])].into();
    a.router.shutdown().await?;
    b.service.maintain_records(&spare, 1, true).await?;
    assert!(c.service.signed_record("1p1")?.is_none());
    drop(db);
    let a = a.restart(&net, &lookup).await;
    let offers = [a.offer(&[INDEX]), c.offer(&[INDEX])].into();
    b.service.refresh(&offers).await?;
    b.service.maintain_records(&offers, 86400, true).await?;
    assert!(c.service.signed_record("1p1")?.is_none());
    a.router.shutdown().await?;
    b.service.maintain_records(&spare, 86401, true).await?;
    let b = b.restart(&net, &lookup).await;
    b.service.maintain_records(&spare, 172800, true).await?;
    assert!(c.service.signed_record("1p1")?.is_none());
    b.service.maintain_records(&spare, 172801, true).await?;
    assert_eq!(c.service.signed_record("1p1")?.unwrap().summary, running);
    assert!(owc_crawl::file::CrawlFile::all(c.dir.path())?.is_empty());
    assert!(!c.dir.path().join("crawls").exists());
    Ok(())
}
