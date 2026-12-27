use super::*;
use crate::running_peer::dispatch::{Checkpoint, Crawl, Kept, Pending};
use owc_store::{EndNote, SavedCrawl};

const SITE: &str = "example.com";
const NAME: &str = "terms";

fn crawl() -> SavedCrawl {
    SavedCrawl {
        name: NAME.into(),
        pattern: "https://example.com/*".into(),
        from: "https://example.com/".into(),
        limit: 2,
        began: 1,
    }
}

fn progress() -> Checkpoint {
    Checkpoint {
        visited: [(crawl().from, Some(Kept::First([1; 32].into())))].into(),
        matched: 1,
        pending: vec![Pending {
            linked: "https://example.com/next".parse().unwrap(),
            jump: true,
            keep: true,
            follows: Some(Hash::from([1; 32])),
            redirects: 0,
            start: false,
        }],
        clock: 2,
        next_at: 3,
        interval_micros: 1000,
        ..Default::default()
    }
}

fn end() -> EndNote {
    EndNote {
        site: SITE.into(),
        name: NAME.into(),
        began: 1,
        ended: 5,
        capped: true,
    }
}

async fn ranked() -> Result<(Network, MemoryLookup, [Peer; 3])> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = [
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
    ];
    let board = offers(&peers.each_ref().map(Peer::id));
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let order = peers[0].service.keep.dispatchers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    Ok((net, lookup, peers))
}

async fn resume(p: &Peer) -> Result<Option<Crawl>> {
    Ok(p.service
        .resume_dispatch(SITE, NAME)
        .await?
        .map(|(state, _)| state))
}

async fn here(p: &Peer) -> Result<Option<Crawl>> {
    p.service.local_dispatch(SITE, NAME).await
}

#[tokio::test]
async fn each_dispatcher_passes_its_saved_copy_to_the_next_rank() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    let work = async {
        let mut state = a.service.new_dispatch(crawl());
        for step in 0..3 {
            match step {
                1 => state.checkpoint = progress(),
                2 => state.end = Some(end()),
                _ => (),
            }
            let saved = a.service.save_dispatch(&state).await?;
            b.service.reached_gate.notified().await;
            assert_eq!(here(&a).await?.as_ref(), Some(&saved));
            while here(&b).await?.as_ref() != Some(&saved) {
                tokio::task::yield_now().await;
            }
            assert_ne!(here(&c).await?.as_ref(), Some(&saved));
            b.service.repair_dispatch(SITE, NAME, false).await?;
            assert_eq!(here(&c).await?.as_ref(), Some(&saved));
            assert!(
                a.service
                    .traffic
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|(id, _)| *id == b.id())
            );
            state = saved;
        }
        Ok(())
    };
    tokio::select! {
        _ = a.service.run_dispatch() => unreachable!(),
        result = timeout(Duration::from_secs(15), work) => result?,
    }
}

#[tokio::test]
async fn full_or_incompatible_second_dispatcher_is_skipped() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(b.dir.path())?;
    a.service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    let mut state = here(&a).await?.unwrap();
    assert_eq!(here(&c).await?, Some(state.clone()));
    fs::remove_file(b.dir.path().join("contribution.json"))?;
    b.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?, None);
    assert_eq!(here(&c).await?, Some(saved.clone()));
    b.service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?, Some(saved));
    Ok(())
}

#[tokio::test]
async fn takeover_uses_the_last_copy_and_hands_back_without_an_archive() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    for p in [&b, &c] {
        p.service.keep.refresh(offers(&[b.id(), c.id()]));
    }
    a.router.shutdown().await?;
    let order = [a.id(), b.id(), c.id()];
    let b = with_board(b, &order[1..], &net, &lookup).await?;
    let mut resumed = resume(&b).await?.unwrap();
    assert_eq!(resumed, saved);
    resumed.checkpoint.clock = 4;
    let advanced = b.service.save_dispatch(&resumed).await?;
    let a = with_board(a, &order, &net, &lookup).await?;
    for p in [&b, &c] {
        p.service.keep.refresh(offers(&order));
    }
    let catch_up = async {
        while here(&a).await?.as_ref() != Some(&advanced) {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    };
    tokio::select! {_=b.service.run_dispatch()=>unreachable!(),result=timeout(Duration::from_secs(10),catch_up)=>result??}
    assert_eq!(here(&a).await?, Some(advanced.clone()));
    assert!(resume(&b).await.is_err());
    assert_eq!(resume(&a).await?, Some(advanced.clone()));
    assert_eq!(c.service.dispatch_status(SITE, NAME).await?, Some(advanced));
    for p in [&a, &b, &c] {
        assert!(!p.dir.path().join("archive").exists());
    }
    Ok(())
}

#[tokio::test]
async fn lone_dispatcher_recovers_only_committed_state_and_accounts_for_disk() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let id = a.id();
    a.service.keep.refresh(offers(&[id]));
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    let used = a.service.used();
    assert!(used > 0);
    fs::write(a.dir.path().join("dispatch/.tmpbroken"), b"{")?;
    let a = with_board(a, &[id], &net, &lookup).await?;
    assert_eq!(a.service.used(), used);
    assert_eq!(resume(&a).await?, Some(saved));
    assert!(!a.dir.path().join("dispatch/.tmpbroken").exists());
    Ok(())
}

async fn four_peers_in_dispatch_order() -> [Peer; 4] {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let mut peers = [
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
        Peer::new(&net, &lookup).await,
    ];
    let board = offers(&peers.each_ref().map(Peer::id));
    let order = owc_ranking::ranking_for(
        &board.clone().into(),
        owc_ranking::Job::Dispatch,
        SITE.as_bytes(),
    );
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id().to_string()));
    peers
}

#[tokio::test]
async fn a_displaced_dispatcher_backfills_after_another_board_change() -> Result<()> {
    let [b, c, d, a] = four_peers_in_dispatch_order().await;
    let peers = [&a, &b, &c, &d];
    for peer in peers {
        peer.service.keep.refresh(offers(&[a.id()]));
    }
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    state.end = Some(end());
    let saved = a.service.save_dispatch(&state).await?;
    let mut board = offers(&[b.id(), c.id(), d.id(), a.id()]);
    for peer in peers {
        peer.service.keep.refresh(board.clone());
        assert!(!peer.service.keep.dispatchers(SITE).contains(&a.id()));
    }
    for peer in [&b, &c, &d] {
        peer.service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
    }
    assert!(a.service.repair_dispatch(SITE, NAME, false).await.is_err());
    assert_eq!(here(&a).await?.as_ref(), Some(&saved));
    board[3].cpu_millicores /= 2;
    for peer in peers {
        peer.service.keep.refresh(board.clone());
        assert!(!peer.service.keep.dispatchers(SITE).contains(&a.id()));
    }
    for peer in [&b, &c, &d] {
        assert_eq!(here(peer).await?, None);
        peer.service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
    }
    a.service.repair_dispatch(SITE, NAME, false).await?;
    for peer in [&b, &c, &d] {
        assert_eq!(here(peer).await?.as_ref(), Some(&saved));
    }
    assert_eq!(here(&a).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_displaced_dispatcher_passes_the_only_copy_of_an_ended_crawl_to_a_newcomer() -> Result<()>
{
    let [b, c, d, a] = four_peers_in_dispatch_order().await;
    let board = offers(&[b.id(), c.id(), d.id(), a.id()]);
    for peer in [&a, &b, &c] {
        peer.service.keep.refresh(offers(&[a.id(), b.id(), c.id()]));
    }
    for peer in [&b, &c] {
        peer.service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
    }
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    state.end = Some(end());
    let saved = a.service.save_dispatch(&state).await?;
    assert!(a.service.repair_dispatch(SITE, NAME, false).await.is_err());
    for peer in [&a, &b, &c, &d] {
        peer.service.keep.refresh(board.clone());
        assert_eq!(
            peer.service.keep.dispatchers(SITE),
            [b.id(), c.id(), d.id()]
        );
    }
    assert!(a.service.repair_dispatch(SITE, NAME, false).await.is_err());
    assert_eq!(here(&d).await?.as_ref(), Some(&saved));
    assert_eq!(here(&a).await?.as_ref(), Some(&saved));
    for peer in [&b, &c] {
        assert_eq!(here(peer).await?, None);
        peer.service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
    }
    a.service.repair_dispatch(SITE, NAME, false).await?;
    for peer in [&b, &c, &d] {
        assert_eq!(here(peer).await?.as_ref(), Some(&saved));
    }
    assert_eq!(here(&a).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_displaced_dispatcher_passes_on_the_initial_save_before_any_checkpoint() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let old = Peer::new(&net, &lookup).await;
    let mut board = offers(&[a.id(), b.id(), c.id(), old.id()]);
    board[3].cpu_millicores = 0;
    for peer in [&a, &b, &c, &old] {
        peer.service.keep.refresh(offers(&[old.id()]));
    }
    let saved = old
        .service
        .save_dispatch(&old.service.new_dispatch(crawl()))
        .await?;
    for peer in [&a, &b, &c, &old] {
        peer.service.keep.refresh(board.clone());
    }
    old.service.repair_dispatch(SITE, NAME, false).await?;
    let sent = old
        .service
        .traffic
        .lock()
        .unwrap()
        .iter()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    assert_eq!(sent, [a.id(), b.id(), c.id()]);
    for peer in [&a, &b, &c] {
        assert_eq!(here(peer).await?.as_ref(), Some(&saved));
    }
    assert_eq!(here(&old).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_displaced_replica_passes_on_the_checkpoint_when_the_author_cannot_answer() -> Result<()>
{
    let (_, _, [a, b, c]) = ranked().await?;
    let _running = a.service.claim(SITE, NAME).unwrap();
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    for peer in [&a, &b, &c] {
        peer.service.keep.refresh(offers(&[c.id()]));
    }
    b.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&c).await?, None);
    assert_eq!(here(&b).await?.as_ref(), Some(&saved));
    a.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    b.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&c).await?, Some(saved));
    assert_eq!(here(&b).await?, None);
    Ok(())
}

#[tokio::test]
async fn displaced_dispatcher_keeps_its_copy_until_all_current_holders_have_it() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    let used = a.service.used();
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?.as_ref(), Some(&state));
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    for p in [&a, &b, &c] {
        p.service.keep.refresh(offers(&[b.id(), c.id()]));
    }
    c.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    assert!(a.service.repair_dispatch(SITE, NAME, false).await.is_err());
    assert_eq!(here(&a).await?, Some(saved.clone()));
    assert_eq!(here(&b).await?, Some(saved.clone()));
    c.service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    b.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&c).await?, Some(saved));
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&a).await?, None);
    assert_eq!(a.service.used(), used);
    Ok(())
}

#[tokio::test]
async fn a_full_first_dispatcher_gives_way_and_accepts_a_missing_copy_from_another_member()
-> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let sender = Peer::new(&net, &lookup).await;
    sender
        .service
        .keep
        .refresh(offers(&[a.id(), b.id(), c.id()]));
    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(a.dir.path())?;
    assert!(
        a.service
            .save_dispatch(&a.service.new_dispatch(crawl()))
            .await
            .is_err()
    );
    b.service
        .save_dispatch(&b.service.new_dispatch(crawl()))
        .await?;
    assert!(b.service.repair_dispatch(SITE, NAME, false).await.is_err());
    let saved = here(&b).await?.unwrap();
    assert_eq!(here(&c).await?, Some(saved.clone()));
    assert_eq!(here(&a).await?, None);
    fs::remove_file(a.dir.path().join("contribution.json"))?;
    let file = fs::read_dir(b.dir.path().join("dispatch"))?
        .next()
        .unwrap()?
        .path();
    assert!(matches!(
        sender.service.pass_dispatch(SITE, &file, a.id()).await?,
        Reply::Saved
    ));
    assert_eq!(here(&a).await?, Some(saved.clone()));
    let mut later = saved.clone();
    later.checkpoint = progress();
    let ranks = b.service.keep.dispatchers(SITE);
    let other = c.service.commit_dispatch(&later, &ranks).await?;
    let copy = sender.dir.path().join("copy.json");
    fs::write(&copy, serde_json::to_vec(&other)?)?;
    assert!(matches!(
        sender.service.pass_dispatch(SITE, &copy, a.id()).await?,
        Reply::Stale
    ));
    assert_eq!(here(&a).await?.as_ref(), Some(&saved));
    let advanced = b.service.commit_dispatch(&later, &ranks).await?;
    for _ in 0..2 {
        assert!(matches!(
            sender.service.pass_dispatch(SITE, &file, a.id()).await?,
            Reply::Saved
        ));
    }
    fs::write(&copy, serde_json::to_vec(&saved)?)?;
    assert!(matches!(
        sender.service.pass_dispatch(SITE, &copy, a.id()).await?,
        Reply::Stale
    ));
    assert_eq!(here(&a).await?, Some(advanced));
    Ok(())
}

#[test]
fn a_checkpoint_saved_before_redirects_were_counted_keeps_the_bytes_that_were_signed() {
    let saved = format!(
        r#"{{"visited":{{"https://example.com/":"{0}","https://other.test/":null}},"matched":2,"pending":[{{"linked":"https://example.com/next","jump":true,"keep":true,"follows":"{0}"}}],"clock":2,"next_at":3,"interval_micros":1000,"recent":[],"releases":[],"capped":false}}"#,
        Hash::from([1; 32])
    );
    let checkpoint: Checkpoint = serde_json::from_str(&saved).unwrap();
    assert_eq!(serde_json::to_string(&checkpoint).unwrap(), saved);
    let tally = checkpoint.tally();
    assert_eq!((tally.matched, tally.captured, tally.redirects), (2, 1, 0));
}

#[test]
fn an_old_signed_checkpoint_with_recent_and_releases_keeps_its_bytes() {
    let saved = format!(
        r#"{{"visited":{{"https://example.com/":"{0}"}},"matched":1,"pending":[],"clock":2,"next_at":3,"interval_micros":10000,"recent":[{{"secs":0,"nanos":50000000}}],"releases":[999999],"capped":false}}"#,
        Hash::from([1; 32])
    );
    let checkpoint: Checkpoint = serde_json::from_str(&saved).unwrap();
    assert_eq!(serde_json::to_string(&checkpoint).unwrap(), saved);
    assert_eq!(checkpoint.recent.len(), 1);
    assert_eq!(checkpoint.releases, vec![999999]);
    let key = iroh::SecretKey::from_bytes(&[7; 32]);
    let payload = serde_json::to_vec(&(
        "owc:dispatch:1",
        [9u8; 32],
        key.public(),
        crawl(),
        1u64,
        &checkpoint,
        Option::<EndNote>::None,
    ))
    .unwrap();
    let sig = key.sign(&payload);
    let round_tripped: Checkpoint = serde_json::from_str(&saved).unwrap();
    let verified_payload = serde_json::to_vec(&(
        "owc:dispatch:1",
        [9u8; 32],
        key.public(),
        crawl(),
        1u64,
        &round_tripped,
        Option::<EndNote>::None,
    ))
    .unwrap();
    assert!(key.public().verify(&verified_payload, &sig).is_ok());
}

#[test]
fn the_size_of_a_checkpoint_is_never_measured_too_small() {
    let mut checkpoint = progress();
    let address = format!("https://example.com/?{}\"", "\\".repeat(500));
    for i in 0..100 {
        let id = Some(Hash::from([255; 32]));
        let kept = id.map(|id| Kept::Later(id, u32::MAX));
        checkpoint.visited.insert(format!("{address}{i}"), kept);
        checkpoint.pending.push(Pending {
            linked: format!("{address}{i}").parse().unwrap(),
            jump: false,
            keep: false,
            follows: id,
            redirects: 10,
            start: true,
        });
    }
    let written = serde_json::to_vec(&checkpoint).unwrap().len();
    assert!(written > 200_000);
    assert!(checkpoint.size() >= written, "{written}");
    checkpoint.pending.clear();
    let first = |kept: &mut Option<Kept>| *kept = Some(Kept::First(Hash::from([255; 32])));
    checkpoint.visited.values_mut().for_each(first);
    let written = serde_json::to_vec(&checkpoint).unwrap().len();
    assert!(checkpoint.size() < written + 300, "{written}");
}

#[tokio::test]
async fn ten_thousand_pages_replicate_and_resume_after_restart() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let order = [a.id(), b.id(), c.id()];
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(SavedCrawl {
            limit: 20_000,
            ..crawl()
        }))
        .await?;
    for i in 0..10_000 {
        let url = format!("https://example.com/terms/{i}");
        let id = Some(Hash::new(&url));
        state.checkpoint.visited.insert(url, id.map(Kept::First));
        if i % 2 == 0 {
            state.checkpoint.pending.push(Pending {
                linked: format!("https://example.com/archive/{i}").parse()?,
                jump: false,
                keep: true,
                follows: id,
                redirects: 0,
                start: false,
            });
        }
    }
    state.checkpoint.matched = 10_000;
    assert!(serde_json::to_vec(&state)?.len() > 512 << 10);
    let saved = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert!(here(&b).await?.as_ref() == Some(&saved));
    assert!(here(&c).await?.is_none());
    b.service.repair_dispatch(SITE, NAME, false).await?;
    let a = with_board(a, &order, &net, &lookup).await?;
    let b = with_board(b, &order, &net, &lookup).await?;
    let c = with_board(c, &order, &net, &lookup).await?;
    for peer in [&a, &b, &c] {
        assert!(here(peer).await?.as_ref() == Some(&saved));
    }
    let reader = Peer::new(&net, &lookup).await;
    reader.service.keep.refresh(offers(&order));
    let used = reader.service.used();
    Limits {
        disk_bytes: Some(used + (512 << 10)),
        ..Default::default()
    }
    .save(reader.dir.path())?;
    assert!(reader.service.dispatch_status(SITE, NAME).await?.as_ref() == Some(&saved));
    assert_eq!(reader.service.used(), used);
    assert!(resume(&a).await?.as_ref() == Some(&saved));
    Ok(())
}

#[tokio::test]
async fn recovered_second_dispatcher_gets_the_very_next_checkpoint() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let order = [a.id(), b.id(), c.id()];
    b.router.shutdown().await?;
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&c).await?, Some(state.clone()));
    let b = with_board(b, &order, &net, &lookup).await?;
    a.service.traffic.lock().unwrap().clear();
    state.checkpoint = progress();
    let saved = a.service.save_dispatch(&state).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(a.service.traffic.lock().unwrap()[0].0, b.id());
    assert_eq!(here(&b).await?, Some(saved));
    assert_eq!(here(&c).await?.unwrap().checkpoint.matched, 0);
    Ok(())
}

#[tokio::test]
async fn a_missing_crawl_keeps_the_signed_copy_if_the_higher_dispatcher_disconnects_after_its_head()
-> Result<()> {
    let (net, lookup, [first, second, third]) = ranked().await?;
    let old = Peer::new(&net, &lookup).await;
    old.service.keep.refresh(offers(&[old.id()]));
    let saved = old
        .service
        .save_dispatch(&old.service.new_dispatch(crawl()))
        .await?;
    let current = first
        .service
        .save_dispatch(&first.service.new_dispatch(crawl()))
        .await?;
    let ranks = [first.id(), second.id(), third.id()];
    old.service.keep.refresh(offers(&ranks));
    let file = old.dir.path().join("copy.json");
    fs::write(&file, serde_json::to_vec(&saved)?)?;
    {
        let _held = first.service.reply_gate.lock().await;
        let copy = old.service.pass_dispatch(SITE, &file, second.id());
        tokio::pin!(copy);
        tokio::select! {
            _ = &mut copy => panic!("no request for the higher checkpoint"),
            ready = timeout(protocol::HANDSHAKE, first.service.reached_gate.notified()) => ready?,
        }
        first.router.shutdown().await?;
        assert!(matches!(copy.await?, Reply::Saved));
    }
    assert_eq!(here(&second).await?, Some(saved));
    let first = with_board(first, &ranks, &net, &lookup).await?;
    first.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&second).await?.as_ref(), Some(&current));
    assert!(matches!(
        old.service.pass_dispatch(SITE, &file, second.id()).await?,
        Reply::Stale
    ));
    assert_eq!(here(&second).await?, Some(current));
    Ok(())
}

#[tokio::test]
async fn a_refused_handback_continues_to_dispatchers_missing_the_crawl() -> Result<()> {
    let [first, second, third, old] = four_peers_in_dispatch_order().await;
    old.service.keep.refresh(offers(&[old.id()]));
    let mut state = old
        .service
        .save_dispatch(&old.service.new_dispatch(crawl()))
        .await?;
    let board = offers(&[first.id(), second.id(), third.id(), old.id()]);
    for peer in [&first, &second, &third, &old] {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = old.service.keep.all_dispatchers(SITE);
    let current = first
        .service
        .save_dispatch(&first.service.new_dispatch(crawl()))
        .await?;
    state.checkpoint = progress();
    old.service.hand_back_dispatch(&state, &ranks).await?;
    for peer in [&first, &second, &third] {
        assert_eq!(here(peer).await?.as_ref(), Some(&current));
    }
    Ok(())
}

async fn reject_overwrite(sender: &Peer, first: &Peer, live: Crawl) -> Result<()> {
    let read = sender.service.dispatch_status(SITE, NAME).await?.unwrap();
    assert_eq!(read, live);
    let ranks = sender.service.keep.all_dispatchers(SITE);
    let mut copy = here(sender).await?.unwrap();
    copy.checkpoint.clock += 1;
    let mut copy = sender.service.commit_dispatch(&copy, &ranks).await?;
    copy.checkpoint.clock += 1;
    let copy = sender.service.commit_dispatch(&copy, &ranks).await?;
    let file = sender.dir.path().join("copy.json");
    fs::write(&file, serde_json::to_vec(&copy)?)?;
    let result = sender.service.pass_dispatch(SITE, &file, first.id()).await;
    assert_eq!(here(first).await?, Some(live));
    assert!(!matches!(result, Ok(Reply::Saved)));
    Ok(())
}

#[tokio::test]
async fn a_displaced_dispatcher_cannot_replace_the_new_dispatchers_checkpoint() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let old = Peer::new(&net, &lookup).await;
    let mut board = offers(&[a.id(), b.id(), c.id(), old.id()]);
    for peer in [&a, &b, &c, &old] {
        peer.service.keep.refresh(offers(&[old.id()]));
    }
    let mut live = old
        .service
        .save_dispatch(&old.service.new_dispatch(crawl()))
        .await?;
    live.checkpoint = progress();
    board[3].cpu_millicores = 0;
    for peer in [&a, &b, &c, &old] {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = old.service.keep.all_dispatchers(SITE);
    let (mut handed, _) = old.service.hand_back_dispatch(&live, &ranks).await?;
    assert_eq!(here(&a).await?, Some(handed.clone()));
    handed.checkpoint.clock += 1;
    let advanced = a.service.save_dispatch(&handed).await?;
    reject_overwrite(&old, &a, advanced.clone()).await?;
    reject_overwrite(&old, &b, advanced).await
}

#[tokio::test]
async fn a_returning_third_dispatcher_cannot_relay_a_displaced_writers_fork() -> Result<()> {
    let (holders, _, advanced) = displaced_fork(false, None).await?;
    repair_fork(holders.each_ref(), &advanced).await
}

#[tokio::test]
async fn repair_replaces_a_displaced_writers_end_note_after_a_partition() -> Result<()> {
    let (holders, _, advanced) = displaced_fork(true, Some(end())).await?;
    repair_fork(holders.each_ref(), &advanced).await
}

#[tokio::test]
async fn resume_replaces_a_displaced_writers_end_note_after_a_partition() -> Result<()> {
    let ([a, b, c], _, advanced) = displaced_fork(true, Some(end())).await?;
    for peer in [&a, &b] {
        Limits {
            disk_bytes: Some(1),
            ..Default::default()
        }
        .save(peer.dir.path())?;
    }
    assert_eq!(resume(&c).await?.as_ref(), Some(&advanced));
    for peer in [&a, &b, &c] {
        assert_eq!(here(peer).await?.as_ref(), Some(&advanced));
    }
    Ok(())
}

#[tokio::test]
async fn a_displaced_writer_removes_its_higher_revision_only_after_all_holders_confirm()
-> Result<()> {
    let ([a, b, c], old, advanced) = displaced_fork(true, None).await?;
    let fork = here(&old).await?.unwrap();
    c.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    assert!(
        old.service
            .repair_dispatch(SITE, NAME, false)
            .await
            .is_err()
    );
    assert_eq!(here(&old).await?, Some(fork));
    c.service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    repair_fork([&a, &b, &c], &advanced).await?;
    old.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&old).await?, None);
    Ok(())
}

async fn displaced_fork(
    partition: bool,
    note: Option<EndNote>,
) -> Result<([Peer; 3], Peer, Crawl)> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let old = Peer::new(&net, &lookup).await;
    let mut board = offers(&[a.id(), b.id(), c.id(), old.id()]);
    board[3].cpu_millicores = 0;
    for peer in [&a, &b, &old] {
        peer.service.keep.refresh(offers(&[old.id()]));
    }
    c.router.shutdown().await?;
    let mut live = old
        .service
        .save_dispatch(&old.service.new_dispatch(crawl()))
        .await?;
    live.checkpoint = progress();
    for peer in [&a, &b, &old] {
        peer.service.keep.refresh(board.clone());
    }
    let ranks = old.service.keep.dispatchers(SITE);
    assert_eq!(ranks, [a.id(), b.id(), c.id()]);
    let all = old.service.keep.all_dispatchers(SITE);
    let (mut fork, _) = old.service.hand_back_dispatch(&live, &all).await?;
    let mut handed = here(&a).await?.unwrap();
    handed.checkpoint.clock = 4;
    let advanced = a.service.save_dispatch(&handed).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?.as_ref(), Some(&advanced));
    for (clock, note) in [(90, None), (91, note)] {
        fork.checkpoint.clock = clock;
        fork.end = note;
        fork = old.service.commit_dispatch(&fork, &all).await?;
    }
    let c = with_board(c, &[old.id()], &net, &lookup).await?;
    c.service.keep.refresh(board);
    let file = old.dir.path().join("fork.json");
    fs::write(&file, serde_json::to_vec(&fork)?)?;
    for peer in [&a, &b] {
        peer.service
            .requests
            .other_version
            .store(partition, Ordering::Relaxed);
    }
    let result = old.service.pass_dispatch(SITE, &file, c.id()).await;
    assert_eq!(matches!(result, Ok(Reply::Saved)), partition);
    assert_eq!(
        here(&c).await?.as_ref(),
        Some(if partition { &fork } else { &advanced })
    );
    for peer in [&a, &b] {
        peer.service
            .requests
            .other_version
            .store(false, Ordering::Relaxed);
    }
    assert_eq!(
        c.service.dispatch_status(SITE, NAME).await?.as_ref(),
        Some(&advanced)
    );
    assert!(!matches!(
        c.service.pass_dispatch(SITE, &file, a.id()).await,
        Ok(Reply::Saved)
    ));
    Ok(([a, b, c], old, advanced))
}

async fn repair_fork([a, b, c]: [&Peer; 3], advanced: &Crawl) -> Result<()> {
    for peer in [c, a, b] {
        peer.service.repair_dispatch(SITE, NAME, false).await?;
    }
    for peer in [a, b, c] {
        assert_eq!(here(peer).await?.as_ref(), Some(advanced));
    }
    Ok(())
}

#[tokio::test]
async fn a_changed_checkpoint_is_invalid_on_disk_and_on_both_transfers() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    let file = b
        .dir
        .path()
        .join("dispatch")
        .read_dir()?
        .next()
        .unwrap()?
        .path();
    state.checkpoint.clock += 1;
    fs::write(&file, serde_json::to_vec(&state)?)?;
    assert_eq!(here(&b).await?, None);
    assert!(b.service.pass_dispatch(SITE, &file, c.id()).await.is_err());
    assert_eq!(here(&c).await?, None);
    for peer in [&b, &c] {
        assert_eq!(
            peer.service.dispatch_status(SITE, NAME).await?,
            here(&a).await?
        );
    }
    let readable = c
        .service
        .first_dispatch(SITE, NAME, |_| true)
        .await?
        .unwrap()
        .0;
    assert_eq!(Some(readable), here(&a).await?);
    Ok(())
}

#[tokio::test]
async fn a_returning_dispatcher_sees_the_takeover_before_the_first_fetch() -> Result<()> {
    let (_, _, [a, b, _c]) = ranked().await?;
    let saved = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    b.service.reached_gate.notified().await;
    a.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    let gate = b.service.reply_gate.lock().await;
    let takeover = b.service.recover_dispatch(SITE, NAME);
    tokio::pin!(takeover);
    tokio::select! {
        r = &mut takeover => panic!("early recovery: {r:?}"),
        r = timeout(Duration::from_secs(5),b.service.reached_gate.notified()) => r?,
    }
    a.service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    assert_eq!(resume(&a).await?, None);
    drop(gate);
    assert_eq!(
        takeover.await.unwrap_err().to_string(),
        "higher dispatcher available"
    );
    assert_eq!(here(&b).await?, Some(saved.clone()));
    assert_eq!(resume(&a).await?, Some(saved));
    Ok(())
}

#[tokio::test]
async fn a_restarting_replica_checks_the_board_before_resuming_an_old_checkpoint() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let saved = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    let board = [a.id(), b.id(), c.id()];
    let b = with_board(b, &board[1..2], &net, &lookup).await?;
    let mut finished = saved.clone();
    finished.end = Some(end());
    b.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    let latest = a.service.save_dispatch(&finished).await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    b.service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    assert_eq!(here(&b).await?, Some(saved));
    let recovery = resume(&b);
    tokio::pin!(recovery);
    assert!(
        timeout(Duration::from_millis(150), &mut recovery)
            .await
            .is_err()
    );
    b.service.keep.refresh(offers(&board));
    assert_eq!(timeout(Duration::from_secs(1), recovery).await??, None);
    b.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?, Some(latest));
    Ok(())
}

#[tokio::test]
async fn the_last_replica_can_resume_when_no_other_report_arrives() -> Result<()> {
    let (net, lookup, [a, b, c]) = ranked().await?;
    let saved = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    a.router.shutdown().await?;
    c.router.shutdown().await?;
    let id = b.id();
    let b = with_board(b, &[id], &net, &lookup).await?;
    let recovered = timeout(protocol::HANDSHAKE + Duration::from_secs(2), resume(&b)).await??;
    assert_eq!(recovered, Some(saved));
    Ok(())
}

#[tokio::test]
async fn a_first_dispatcher_that_missed_the_handover_gets_it_without_waiting_for_the_next_round()
-> Result<()> {
    let (_, _, [first, old, _third]) = ranked().await?;
    let refuses = &first.service.requests.other_version;
    refuses.store(true, Ordering::Relaxed);
    let mut state = old.service.new_dispatch(crawl());
    state = old.service.save_dispatch(&state).await?;
    state.checkpoint = progress();
    let saved = old.service.save_dispatch(&state).await?;
    let returns = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(here(&first).await?, None);
        refuses.store(false, Ordering::Relaxed);
        while here(&first).await?.as_ref() != Some(&saved) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::Ok(())
    };
    tokio::select! {
        _ = old.service.run_dispatch() => unreachable!(),
        result = timeout(Duration::from_secs(12), returns) => result?,
    }
}

#[tokio::test]
async fn a_note_cannot_make_the_first_dispatcher_defer_or_hide_its_checkpoint() -> Result<()> {
    let (_, _, mut peers) = ranked().await?;
    for p in &peers {
        p.service.post_for_test();
    }
    for p in &peers {
        for other in &peers {
            if p.id() != other.id() {
                share_report(p, other)?;
            }
        }
    }
    let order = peers[0].service.keep.dispatchers(SITE);
    peers.sort_by_key(|p| order.iter().position(|id| *id == p.id()));
    let [first, second, third] = &peers;
    let mut state = first
        .service
        .save_dispatch(&first.service.new_dispatch(crawl()))
        .await?;
    first.service.repair_dispatch(SITE, NAME, false).await?;
    second.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(third).await?, Some(state.clone()));
    state.checkpoint = progress();
    let newer = first.service.save_dispatch(&state).await?;
    for p in [first, second] {
        third
            .service
            .no_answer(p.id(), third.service.renewal_number(p.id()));
    }
    share_report(third, first)?;
    first.service.dispatch_job(SITE, 1).await?;
    first.service.post_for_test();
    share_report(first, third)?;
    assert_eq!(
        resume(third).await.unwrap_err().to_string(),
        "higher dispatcher available"
    );
    assert_eq!(
        third.service.dispatch_status(SITE, NAME).await?,
        Some(newer)
    );
    Ok(())
}

fn page(url: &str, id: [u8; 32]) -> owc_crawl::work::CaptureReport {
    serde_json::from_value(serde_json::json!({
        "crawl": NAME, "attempt": 0, "address": url, "observed_at_millis": 1,
        "id": id, "archive": "NotKept", "count": 0, "truncated": false
    }))
    .unwrap()
}

#[tokio::test]
async fn a_crawl_asks_for_a_page_only_in_the_segment_that_keeps_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    a.service.keep.refresh(offers(&[a.id()]));
    let (store, _rows) = writer(&a.service, None)?;
    let capture = prepare_in(&store, TERMS, 11, 2);
    store.with_store(|s| s.archive_group_in("example.com/2", std::slice::from_ref(&capture)))?;
    let mut state = a.service.new_dispatch(crawl());
    let kept = Kept::new(capture.id().into(), 2);
    state.checkpoint.visited.insert(TERMS.into(), Some(kept));
    state.end = Some(end());
    a.service.save_dispatch(&state).await?;
    let mut page = page(TERMS, capture.id());
    page.archive = owc_crawl::work::Archive::Saved {
        holder: a.id(),
        segment: 2,
        copies: 1,
    };
    let key = "example.com/terms";
    for live in [true, false] {
        a.service.start_following(key, &crawl()).await?;
        if live {
            a.service.crawls.page(key, &page);
        } else {
            a.service.crawls.disconnected(key);
        }
        timeout(Duration::from_secs(20), async {
            while a.service.saved_status(key).unwrap().ready_captures == 0 {
                a.service.follow_crawl(key).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_page_on_another_site_arriving_during_a_check_is_still_unchecked() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    a.service.keep.refresh(offers(&[a.id()]));
    let (store, _rows) = writer(&a.service, None)?;
    let capture = prepare_capture(&store, TERMS, 11);
    store.with_store(|s| s.archive_group(std::slice::from_ref(&capture)))?;
    ready(&a.service, 1).await?;
    let key = "example.com/terms";
    a.service.start_following(key, &crawl()).await?;
    a.service.crawls.page(key, &page(TERMS, capture.id()));
    let gate = a.service.reply_gate.lock().await;
    let check = a.service.follow_crawl(key);
    tokio::pin!(check);
    assert!(futures::poll!(&mut check).is_pending());
    a.service
        .crawls
        .page(key, &page("https://other.test/", [2; 32]));
    drop(gate);
    check.await;
    let status = a.service.saved_status(key)?;
    assert_eq!((status.captures, status.ready_captures), (2, 1));
    assert!(status.ready_last_known);
    Ok(())
}

#[tokio::test]
async fn takeover_reads_every_checkpoint_before_reserving_space_for_the_newest() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    let mut state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    b.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&c).await?, Some(state.clone()));
    state.checkpoint = progress();
    let newest = c
        .service
        .commit_dispatch(&state, &c.service.keep.dispatchers(SITE))
        .await?;
    let used = a.service.used.load(Ordering::Relaxed);
    let space = newest.footprint()?.0;
    let limit = |bytes| {
        Limits {
            disk_bytes: Some(used + bytes),
            ..Default::default()
        }
        .replace(a.dir.path())
    };
    limit(space - 1)?;
    assert_eq!(
        a.service.dispatch_status(SITE, NAME).await?,
        Some(newest.clone())
    );
    assert!(resume(&a).await.is_err());
    assert_eq!(a.service.used.load(Ordering::Relaxed), used);
    limit(space)?;
    assert_eq!(resume(&a).await?, Some(newest.clone()));
    assert_eq!(here(&a).await?, Some(newest));
    Ok(())
}

#[tokio::test]
async fn reading_progress_needs_no_space_for_a_copy() -> Result<()> {
    let (_, _, [a, _b, c]) = ranked().await?;
    let mut state = a.service.new_dispatch(crawl());
    state.end = Some(end());
    let saved = a.service.save_dispatch(&state).await?;
    Limits {
        disk_bytes: Some(1),
        ..Default::default()
    }
    .save(c.dir.path())?;
    assert!(c.service.reserve(2).is_err());
    let (answer, _) = c
        .service
        .first_dispatch(SITE, NAME, |_| true)
        .await?
        .unwrap();
    assert_eq!(answer, saved);
    Ok(())
}

#[tokio::test]
async fn a_dispatchers_end_note_can_reduce_the_count_after_takeover() -> Result<()> {
    let (_, _, [a, _b, c]) = ranked().await?;
    let mut final_state = a.service.new_dispatch(crawl());
    final_state.end = Some(end());
    a.service.save_dispatch(&final_state).await?;
    let key = "example.com/terms";
    c.service.start_following(key, &crawl()).await?;
    c.service.crawls.page(key, &page(TERMS, [1; 32]));
    c.service.crawls.disconnected(key);
    let status = c.service.crawl_status(key).await?;
    assert_eq!(status.ended, Some(5));
    assert_eq!((status.captures, status.ready_captures), (0, 0));
    assert!(!status.last_known && !status.ready_last_known);
    Ok(())
}

#[tokio::test]
async fn an_idle_first_dispatcher_cannot_hide_the_next_dispatchers_end_note() -> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    a.service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    let mut final_state = b.service.new_dispatch(crawl());
    final_state.end = Some(end());
    b.service
        .commit_dispatch(&final_state, &b.service.keep.dispatchers(SITE))
        .await?;
    let key = "example.com/terms";
    c.service.start_following(key, &crawl()).await?;
    c.service.crawls.disconnected(key);
    let status = c.service.crawl_status(key).await?;
    assert_eq!(status.ended, Some(5));
    assert!(!status.last_known);
    Ok(())
}

#[tokio::test]
async fn a_list_waiting_for_one_dispatcher_does_not_delay_another_crawl() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let starter = Peer::new(&net, &lookup).await;
    let silent = SecretKey::generate().public();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    let mut board = offers(&[silent, starter.id()]);
    board[0].storage = 1;
    let service = &starter.service;
    service.keep.refresh(board);
    let site_for = |prefix, first| {
        (0..)
            .map(|i| format!("{prefix}{i}.test"))
            .find(|site| service.keep.dispatchers(site)[0] == first)
            .unwrap()
    };
    let slow = site_for("a", silent);
    let fast = site_for("z", starter.id());
    let request = |site: &str, name| SavedCrawl {
        name,
        pattern: format!("https://{site}/*"),
        from: format!("https://{site}/"),
        ..crawl()
    };
    for i in 0..crate::running_peer::routes::FANOUT {
        let crawl = request(&slow, format!("slow{i}"));
        let key = format!("{slow}/{}", crawl.name);
        service.start_following(&key, &crawl).await?;
        service.crawls.disconnected(&key);
    }
    let fast_crawl = request(&fast, NAME.into());
    let key = format!("{fast}/{NAME}");
    service.start_following(&key, &fast_crawl).await?;
    service.crawls.disconnected(&key);
    let mut state = service.new_dispatch(fast_crawl);
    state.end = Some(EndNote {
        site: fast,
        ..end()
    });
    service.save_dispatch(&state).await?;
    let list = service.list_crawls().await?;
    assert!(list.iter().any(|status| status.last_known));
    let status = service.crawl_status(&key).await?;
    assert_eq!(status.ended, Some(5));
    assert!(!status.last_known);
    Ok(())
}

#[tokio::test]
async fn only_readers_check_progress_and_share_a_slow_answer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let c = Peer::new(&net, &lookup).await;
    for peer in [&a, &c] {
        peer.service.keep.refresh(offers(&[a.id()]));
    }
    let (store, _rows) = writer(&a.service, None)?;
    let capture = prepare_capture(&store, TERMS, 11);
    store.with_store(|s| s.archive_group(std::slice::from_ref(&capture)))?;
    ready(&a.service, 1).await?;
    let mut state = a.service.new_dispatch(crawl());
    state.end = Some(end());
    a.service.save_dispatch(&state).await?;
    let starter = &c.service;
    let key = "example.com/terms";
    starter.start_following(key, &crawl()).await?;
    starter.crawls.disconnected(key);
    let live = "example.com/news";
    starter.start_following(live, &unfinished_crawl()).await?;
    starter.crawls.page(live, &page(TERMS, capture.id()));
    let checks = || starter.crawls.checks.load(Ordering::Relaxed);
    tokio::select! {
        _ = starter.follow_crawls() => unreachable!(),
        _ = tokio::time::sleep(Duration::from_millis(1200)) => {},
    }
    assert_eq!(checks(), 0);
    let gate = a.service.reply_gate.lock().await;
    let (list, slow) = timeout(Duration::from_secs(2), async {
        tokio::join!(starter.list_crawls(), starter.crawl_status(key))
    })
    .await?;
    let list = list?;
    let slow = slow?;
    assert!(slow.last_known && slow.ready_last_known);
    assert!(list.contains(&slow));
    assert_eq!(list[0].ready_captures, 1);
    assert!(!list[0].ready_last_known);
    assert_eq!(checks(), 2);
    drop(gate);
    let status = starter.crawl_status(key).await?;
    assert_eq!(status.ended, Some(5));
    assert_eq!(starter.crawl_status(live).await?, list[0]);
    assert_eq!(checks(), 2);
    tokio::time::sleep(Duration::from_secs(2)).await;
    starter.list_crawls().await?;
    assert_eq!(checks(), 3);
    Ok(())
}

#[tokio::test]
async fn a_full_list_only_replaces_the_oldest_finished_crawl_ready_to_query() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    for (count, replace) in [(1024, true), (1024, false), (4, true), (4, false)] {
        let peer = Peer::new(&net, &lookup).await;
        peer.service
            .start_following("example.com/terms", &crawl())
            .await?;
        let file = peer.dir.path().join("crawls.json");
        let sample: Vec<serde_json::Value> = disk::read(&file)?;
        let mut list = Vec::new();
        for i in 0..count {
            let mut entry = sample[0].clone();
            entry["crawl"]["name"] = format!("old{i}").into();
            entry["crawl"]["began"] = (count - i).into();
            if i < 2 && replace || i == 2 {
                entry["ended"] = (count + 1).into();
            }
            if i == 2 {
                entry["tally"]["captured"] = 1.into();
            }
            list.push(entry);
        }
        if count == 4 {
            let space = protocol::MAX_METADATA - serde_json::to_vec(&list)?.len();
            list[1]["crawl"]["pattern"] =
                format!("https://example.com/{}*", "x".repeat(space)).into();
        }
        disk::save(&file, &list)?;
        let peer = peer.restart(&net, &lookup).await;
        let service = &peer.service;
        if replace {
            service
                .crawls
                .reserve_place("example.com/news", &unfinished_crawl())?;
            service
                .start_following("example.com/news", &unfinished_crawl())
                .await?;
            let saved: Vec<serde_json::Value> = disk::read(&file)?;
            assert_eq!(saved.len(), count);
            for name in ["news", "old0", "old2", "old3"] {
                assert!(saved.iter().any(|s| s["crawl"]["name"] == name));
            }
            assert!(service.saved_status("example.com/old1").is_err());
        } else {
            let request = CrawlRequest {
                pattern: Pattern::parse(&crawl().pattern)?,
                from: None,
                limit: 1,
            };
            let error = service
                .register(&request, tokio::sync::mpsc::channel(1).0)
                .await
                .unwrap_err();
            assert!(error.to_string().starts_with("Crawl list full"), "{error}");
            assert_eq!(disk::read::<Vec<serde_json::Value>>(&file)?, list);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_late_indexer_reply_can_arrive_after_a_finished_crawl_leaves_the_list() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let service = &a.service;
    service.keep.refresh(offers(&[a.id()]));
    let (store, _rows) = writer(service, None)?;
    let capture = prepare_capture(&store, TERMS, 11);
    store.with_store(|s| s.archive_group(std::slice::from_ref(&capture)))?;
    ready(service, 1).await?;
    let key = "example.com/terms";
    service.start_following(key, &crawl()).await?;
    service.crawls.page(key, &page(TERMS, capture.id()));
    service.follow_crawl(key).await;
    assert_eq!(service.saved_status(key)?.ready_captures, 1);
    let gate = service.reply_gate.lock().await;
    let late = service.follow_crawl(key);
    tokio::pin!(late);
    assert!(futures::poll!(&mut late).is_pending());
    let mut report = owc_crawl::Report::from(owc_crawl::frontier::Tally {
        captured: 1,
        matched: 1,
        ..Default::default()
    });
    report.ended = Some(5);
    service.crawls.finish(key, &report);
    let mut next = unfinished_crawl();
    let size = fs::metadata(a.dir.path().join("crawls.json"))?.len() as usize;
    next.pattern = format!(
        "https://example.com/{}*",
        "x".repeat(protocol::MAX_METADATA - size - 100)
    );
    service.start_following("example.com/news", &next).await?;
    assert!(service.saved_status(key).is_err());
    drop(gate);
    late.await;
    assert!(service.saved_status("example.com/news").is_ok());
    Ok(())
}

#[tokio::test]
async fn equal_copies_prefer_a_waiting_dispatcher_and_losing_contact_clears_its_reason()
-> Result<()> {
    let (_, _, [a, b, c]) = ranked().await?;
    let state = a
        .service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&b).await?, Some(state));
    b.service.dispatch.activity.lock().unwrap().insert(
        (SITE.into(), NAME.into()),
        crate::running_peer::dispatch::Activity::Waiting(owc_crawl::Waiting::Memory {
            needed: 768 << 20,
            available: 512 << 20,
        }),
    );
    let key = "example.com/terms";
    c.service.start_following(key, &crawl()).await?;
    c.service.crawls.disconnected(key);
    c.service.follow_crawl(key).await;
    let status = c.service.saved_status(key)?;
    assert_eq!(
        status.reason.as_deref(),
        Some("waiting for memory (768 MiB needed, 512 MiB available to fetch)")
    );
    c.service.keep.refresh(Vec::new());
    c.service.follow_crawl(key).await;
    let status = c.service.saved_status(key)?;
    assert_eq!(status.reason.as_deref(), Some("waiting for a dispatcher"));
    assert!(status.last_known && status.ready_last_known);
    Ok(())
}

#[tokio::test]
async fn the_same_checkpoint_reports_a_clock_lock_then_damage_before_a_memory_shortage()
-> Result<()> {
    use crate::running_peer::dispatch::Activity;
    use owc_crawl::Waiting;
    let (_, _, [a, b, c]) = ranked().await?;
    a.service
        .save_dispatch(&a.service.new_dispatch(crawl()))
        .await?;
    a.service.repair_dispatch(SITE, NAME, false).await?;
    let key = "example.com/terms";
    c.service.start_following(key, &crawl()).await?;
    c.service.crawls.disconnected(key);
    let memory = Waiting::Memory {
        needed: 768 << 20,
        available: 512 << 20,
    };
    for (first, second, expected) in [
        (Waiting::Fetcher, memory, memory),
        (memory, Waiting::DamagedFile, Waiting::DamagedFile),
        (Waiting::DamagedFile, memory, Waiting::DamagedFile),
    ] {
        for (peer, reason) in [(&a, first), (&b, second)] {
            peer.service
                .dispatch
                .activity
                .lock()
                .unwrap()
                .insert((SITE.into(), NAME.into()), Activity::Waiting(reason));
        }
        c.service.follow_crawl(key).await;
        assert_eq!(
            c.service.saved_status(key)?.reason,
            Some(expected.to_string())
        );
    }
    let lock =
        owc_control::PeerLock::wrong_clock(Some("This computer's clock is 26 hours ahead.".into()));
    let problem = lock.refusal();
    c.service.set_browser_check(owc_control::BrowserCheck {
        clock_problem: Some(problem.clone()),
        lock: Some(lock),
        ..c.service.browser_check()
    });
    c.service.keep.refresh(Vec::new());
    assert_eq!(
        c.service.saved_status(key)?.reason.as_deref(),
        Some(problem.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_crawl_list_reservation_allows_another_count_to_grow_a_digit() -> Result<()> {
    let net = Network::new(None).unwrap();
    let a = Peer::new(&net, &MemoryLookup::new()).await;
    let current = SavedCrawl {
        began: 1_000_000,
        limit: 10,
        ..crawl()
    };
    let key = "example.com/terms";
    let service = &a.service;
    service.start_following(key, &current).await?;
    for i in 0..9 {
        service.crawls.page(key, &page(TERMS, [i; 32]));
    }
    let mut next = SavedCrawl {
        name: "books".into(),
        ..current
    };
    let size = fs::metadata(a.dir.path().join("crawls.json"))?.len() as usize;
    let room = protocol::MAX_METADATA - (size * 2 - 1);
    next.pattern.push_str(&"x".repeat(room));
    let new_key = "example.com/books";
    assert!(service.crawls.reserve_place(new_key, &next).is_err());
    next.pattern.truncate(next.pattern.len() - 256);
    service.crawls.reserve_place(new_key, &next)?;
    service.crawls.page(key, &page(TERMS, [9; 32]));
    service.start_following(new_key, &next).await?;
    let saved: Vec<serde_json::Value> = disk::read(&a.dir.path().join("crawls.json"))?;
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().any(|s| s["tally"]["captured"] == 10));
    Ok(())
}

#[tokio::test]
async fn a_failed_read_must_not_hide_a_newer_checkpoint_at_takeover() -> Result<()> {
    let (_, _, [first, second, _third]) = ranked().await?;
    let mut state = first
        .service
        .save_dispatch(&first.service.new_dispatch(crawl()))
        .await?;
    first.service.repair_dispatch(SITE, NAME, false).await?;
    state.checkpoint = progress();
    let latest = second
        .service
        .commit_dispatch(&state, &second.service.keep.dispatchers(SITE))
        .await?;
    let path = second
        .dir
        .path()
        .join("dispatch")
        .read_dir()?
        .next()
        .unwrap()?
        .path();
    let saved = second.dir.path().join("readable");
    fs::rename(&path, &saved)?;
    fs::write(&path, b"{")?;
    assert_eq!(
        first.service.dispatch_status(SITE, NAME).await?,
        here(&first).await?
    );
    second.service.reached_gate.notified().await;
    let gate = second.service.reply_gate.lock().await;
    let takeover = resume(&first);
    tokio::pin!(takeover);
    tokio::select! {
        result = &mut takeover => panic!("early takeover: {result:?}"),
        ready = timeout(protocol::HANDSHAKE, second.service.reached_gate.notified()) => ready?,
    }
    fs::remove_file(&path)?;
    fs::rename(saved, path)?;
    drop(gate);
    assert_eq!(takeover.await?, Some(latest));
    Ok(())
}

#[tokio::test]
async fn a_silent_dispatcher_does_not_stop_takeover() -> Result<()> {
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let silent = loop {
        let id = SecretKey::generate().public();
        peer.service.keep.refresh(offers(&[peer.id(), id]));
        if peer.service.keep.dispatchers(SITE)[0] == peer.id() {
            break id;
        }
    };
    let saved = peer
        .service
        .save_dispatch(&peer.service.new_dispatch(crawl()))
        .await?;
    assert_eq!(resume(&peer).await?, Some(saved.clone()));
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    lookup.add_endpoint_info(EndpointAddr::new(silent).with_ip_addr(socket.local_addr()?));
    assert_eq!(
        timeout(protocol::HANDSHAKE * 2, resume(&peer)).await??,
        Some(saved)
    );
    Ok(())
}

#[tokio::test]
async fn a_restart_limits_how_many_checkpoints_are_read_together() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let service = &peer.service;
    service.keep.refresh(offers(&[peer.id()]));
    let server = TestServer::start().await;
    service.enable_crawling(Arc::new(server.fetcher()));
    for i in 0..12 {
        let mut request = crawl();
        request.name = format!("waiting-{i}");
        service
            .save_dispatch(&service.new_dispatch(request))
            .await?;
    }
    let _held = service.reply_gate.lock().await;
    let active = || service.dispatch.active.lock().unwrap().len();
    let check = async {
        while active() < 4 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(active(), 4);
        anyhow::Ok(())
    };
    tokio::select! {
        _ = service.run_dispatch() => unreachable!(),
        result = timeout(Duration::from_secs(5), check) => result?,
    }
}

#[tokio::test]
async fn a_late_index_reply_cannot_confirm_a_replacement_capture() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let service = &peer.service;
    service.keep.refresh(offers(&[peer.id()]));
    let (store, _rows) = writer(service, None)?;
    let capture = prepare_capture(&store, TERMS, 11);
    store.with_store(|s| s.archive_group(std::slice::from_ref(&capture)))?;
    ready(service, 1).await?;
    let key = "example.com/terms";
    service.start_following(key, &crawl()).await?;
    service.crawls.page(key, &page(TERMS, capture.id()));
    let gate = service.reply_gate.lock().await;
    let check = service.follow_crawl(key);
    tokio::pin!(check);
    assert!(futures::poll!(&mut check).is_pending());
    let mut state = service.new_dispatch(crawl());
    state.checkpoint = progress();
    state.end = Some(end());
    service.record_progress(key, Ok(Some((state, Default::default()))));
    drop(gate);
    check.await;
    let status = service.saved_status(key)?;
    assert!(status.ready_last_known);
    assert_eq!(status.ready_captures, 0);
    service.follow_crawl(key).await;
    let status = service.saved_status(key)?;
    assert!(!status.ready_last_known);
    assert_eq!((status.captures, status.ready_captures), (1, 0));
    Ok(())
}

#[tokio::test]
async fn a_quicker_dispatcher_cannot_take_the_first_dispatchers_turn() -> Result<()> {
    let (_, _, [first, second, third]) = ranked().await?;
    let slots = &first.service.requests.streams;
    let held = slots.try_acquire_many(slots.available_permits() as u32)?;
    let check = third
        .service
        .earlier_dispatcher_available(SITE, 1, vec![first.id(), second.id()]);
    tokio::pin!(check);
    assert!(
        timeout(Duration::from_millis(400), &mut check)
            .await
            .is_err()
    );
    drop(held);
    assert_eq!(check.await, Some(first.id()));
    Ok(())
}

#[tokio::test]
async fn a_list_starts_no_more_checks_after_the_reader_leaves() -> Result<()> {
    let (_, _, [first, _, third]) = ranked().await?;
    let starter = &third.service;
    let count = routes::FANOUT;
    for i in 0..count + 2 {
        let name = format!("crawl-{i}");
        let key = format!("{SITE}/{name}");
        let request = SavedCrawl {
            name: name.clone(),
            ..crawl()
        };
        let mut state = first.service.new_dispatch(request.clone());
        state.end = Some(EndNote { name, ..end() });
        first.service.save_dispatch(&state).await?;
        starter.start_following(&key, &request).await?;
        starter.crawls.disconnected(&key);
    }
    let gate = first.service.reply_gate.lock().await;
    let checks = || starter.crawls.checks.load(Ordering::Relaxed);
    let list = starter.list_crawls().await?;
    assert!(list.iter().all(|s| s.last_known && s.ready_last_known));
    assert_eq!(checks(), count);
    drop(gate);
    timeout(Duration::from_secs(2), async {
        while starter.saved_status("example.com/crawl-3")?.ended.is_none() {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    })
    .await??;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(checks(), count);
    assert_eq!(
        starter.crawl_status("example.com/crawl-4").await?.ended,
        Some(5)
    );
    assert_eq!(checks(), count + 1);
    Ok(())
}

#[tokio::test]
async fn one_damaged_checkpoint_survives_restart_and_a_good_copy_replaces_it() -> Result<()> {
    let (net, lookup, [first, second, third]) = ranked().await?;
    let board = [first.id(), second.id(), third.id()];
    let saved = first
        .service
        .save_dispatch(&first.service.new_dispatch(crawl()))
        .await?;
    first
        .service
        .start_following("example.com/terms", &crawl())
        .await?;
    first.service.repair_dispatch(SITE, NAME, false).await?;
    let dir = first.dir.path().join("dispatch");
    let file = fs::read_dir(&dir)?.next().unwrap()?.path();
    let bytes = fs::metadata(&file)?.len();
    fs::write(&file, vec![b'{'; bytes as usize])?;
    let first = with_board(first, &board, &net, &lookup).await?;
    let _store = first.attach()?;
    let report = first.doctor().await?;
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.what.contains("example.com/terms")
                && p.detail.contains(file.to_str().unwrap()))
    );
    assert!(first.service.dispatch_keys().await?.is_empty());
    assert_eq!(fs::read(&file)?, vec![b'{'; bytes as usize]);
    second.service.repair_dispatch(SITE, NAME, false).await?;
    assert_eq!(here(&first).await?, Some(saved));
    let kept = fs::read_dir(&dir)?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "damaged"))
        .unwrap();
    assert_eq!(fs::read(&kept)?, vec![b'{'; bytes as usize]);
    assert_eq!(
        first.service.dispatch_keys().await?,
        [(SITE.into(), NAME.into())]
    );
    assert!(first.doctor().await?.problems.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unanswered_check_restarts_the_minute_before_a_crawl_is_gone() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let service = &peer.service;
    let key = "example.com/terms";
    service.start_following(key, &crawl()).await?;
    service.crawls.disconnected(key);
    let board = offers(&[peer.id()]);
    service.keep.refresh(board.clone());
    service.follow_crawl(key).await;
    let state = || service.saved_status(key).unwrap().state;
    assert_eq!(state(), owc_control::CrawlState::Waiting);
    let advance = async |seconds| {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
    };
    advance(59).await;
    service.keep.refresh(Vec::new());
    service.follow_crawl(key).await;
    service.keep.refresh(board);
    service.follow_crawl(key).await;
    advance(59).await;
    service.follow_crawl(key).await;
    assert_eq!(state(), owc_control::CrawlState::Waiting);
    advance(2).await;
    assert_eq!(state(), owc_control::CrawlState::Waiting);
    service.follow_crawl(key).await;
    assert_eq!(state(), owc_control::CrawlState::Gone);
    service
        .save_dispatch(&service.new_dispatch(crawl()))
        .await?;
    service.follow_crawl(key).await;
    assert_ne!(state(), owc_control::CrawlState::Gone);
    Ok(())
}
