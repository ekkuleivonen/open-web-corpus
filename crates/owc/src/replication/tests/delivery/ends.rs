use super::*;
use std::io::Read;

#[tokio::test]
async fn the_first_holder_seals_the_longest_reachable_copy() -> Result<()> {
    ends(false).await
}

#[tokio::test]
async fn two_first_holders_keep_both_ends_and_count_each_capture_once() -> Result<()> {
    ends(true).await
}

async fn ends(split: bool) -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let source = Peer::new(&net, &lookup).await;
    let a = Peer::new(&net, &lookup).await;
    let b = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    let late = Peer::new(&net, &lookup).await;
    let all = [a.id(), b.id(), c.id(), late.id()];
    late.router.shutdown().await?;
    let left = [a.id(), c.id()];
    let right = [b.id()];
    let group = if split { &left[..] } else { &all[..3] };
    let a = with_holders(a, group, &net, &lookup).await?;
    let b = with_holders(b, if split { &right } else { group }, &net, &lookup).await?;
    let c = with_holders(c, group, &net, &lookup).await?;
    let source = with_holders(source, &all, &net, &lookup).await?;
    let original = source.attach()?;
    let site = "example.com";
    let mut stores = vec![];
    for p in [&c, &a, &b] {
        let n = stores.len() + 1;
        let page = prepare_capture(&original, &format!("https://example.com/{n}"), n as i64);
        original.with_store(|s| s.archive_group(&[page]))?;
        let (file, mut input) = original.with_store(|s| s.open_bytes(site))?.unwrap();
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let pair = writer_with_policy(
            &p.service,
            None,
            owc_store::ArchivePolicy {
                max_age: Duration::ZERO,
                ..Default::default()
            },
        )?;
        pair.0.with_store(|s| s.follow(site, file, 0, &bytes))?;
        stores.push(pair);
    }
    let extra = prepare_capture(&original, "https://example.com/extra", 4);
    original.with_store(|s| s.archive_group(&[extra]))?;
    drop(original);
    source.router.shutdown().await?;
    c.service.seal_followed_due().await?;
    a.service.seal_followed_due().await?;
    b.service.seal_followed_due().await?;
    let files = |store: &Arc<CrawlStore>| store.with_store(|s| s.sealed_archives(site)).unwrap();
    let short = files(&stores[1].0)[0];
    let long = files(&stores[2].0)[0];
    assert_eq!(files(&stores[0].0), [short]);
    assert_eq!(short == long, !split);
    assert_eq!(
        stores[1].0.with_store(|s| s.verify())?,
        if split { 2 } else { 3 }
    );
    eprintln!("split={split} short={} long={}", short.end, long.end);
    let late = with_holders(late, &all, &net, &lookup).await?;
    stores.push(writer(&late.service, None)?);
    let peers = [&c, &a, &b, &late];
    for p in peers {
        fs::write(
            p.dir.path().join("holders.json"),
            serde_json::json!({"example.com":all}).to_string(),
        )?;
        p.service.refresh_holders();
    }
    for p in [&a, &c] {
        p.service.follow(site, b.id(), None, false).await?;
    }
    for p in [&b, &late] {
        p.service.follow(site, a.id(), None, false).await?;
    }
    for (p, (store, _)) in peers.iter().zip(&stores) {
        assert_eq!(files(store).len(), if split { 2 } else { 1 });
        assert_eq!(store.with_store(|s| s.verify())?, 3);
        ready(&p.service, 3).await?;
        assert_eq!(
            query(
                &p.service,
                store,
                "SELECT count(*) FROM captures WHERE site='example.com'"
            )
            .await,
            [vec![Value::Integer(3)]]
        );
    }
    let source = source.restart(&net, &lookup).await;
    let original = source.attach()?;
    original.with_store(|s| s.seal())?;
    let returned = files(&original)[0];
    for (p, (store, _)) in peers.iter().zip(&stores) {
        p.service.follow(site, source.id(), None, false).await?;
        let hashes: BTreeSet<_> = files(store).iter().map(|f| f.hash).collect();
        assert_eq!(hashes, [short.hash, long.hash, returned.hash].into());
        assert_eq!(store.with_store(|s| s.verify())?, 4);
        ready(&p.service, 4).await?;
        assert_eq!(
            query(
                &p.service,
                store,
                "SELECT count(*) FROM captures WHERE site='example.com'"
            )
            .await,
            [vec![Value::Integer(4)]]
        );
    }
    Ok(())
}
