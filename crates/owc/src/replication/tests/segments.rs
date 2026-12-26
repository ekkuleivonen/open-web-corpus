use super::super::segments::{Action, SegmentRecord};
use super::*;

const SITE: &str = "example.com";

async fn ranked<const N: usize>(network: &Network, lookup: &MemoryLookup) -> [Peer; N] {
    let mut peers = Vec::new();
    for _ in 0..N {
        peers.push(Peer::new(network, lookup).await);
    }
    let mut peers: [Peer; N] = peers.try_into().ok().unwrap();
    let board = offers(&peers.each_ref().map(Peer::id));
    for peer in &peers {
        for other in &peers {
            peer.service
                .fleets
                .admit(other.id(), other.service.fleets.own)
                .unwrap();
        }
        peer.service.keep.refresh(board.clone());
    }
    let holders = peers[0].service.keep.archivers(SITE);
    peers.sort_by_key(|peer| holders.iter().position(|id| *id == peer.id()).unwrap_or(3));
    peers
}

fn page(store: &CrawlStore, site: &str) -> Result<()> {
    let capture = delivery::prepare_capture(store, &format!("https://{site}/"), 1);
    store.with_store(|s| s.archive_group(&[capture]))?;
    Ok(())
}

async fn local(peer: &Peer) -> Result<u32> {
    peer.service
        .receive_segments(peer.id(), SITE, Action::Read)
        .await
        .map(|record| record.count)
}

#[tokio::test]
async fn only_holders_can_raise_and_only_higher_ranks_can_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    assert_eq!(other.service.segment_count(SITE).await?, 1);
    assert!(other.service.raise_segment_count(SITE, 4).await.is_err());
    for (sender, action) in [
        (&third, Action::Copy(signed(&third, 4))),
        (&first, Action::Raise(3)),
        (&first, Action::Copy(signed(&first, 0))),
    ] {
        assert!(
            sender
                .service
                .ask(second.id().into(), Request::Segments(SITE.into(), action))
                .await
                .is_err()
        );
    }
    for peer in [&first, &second, &third] {
        assert_eq!(local(peer).await?, 1);
    }
    for count in [2, 4] {
        for peer in [&first, &second, &third] {
            peer.service.traffic.lock().unwrap().clear();
        }
        assert_eq!(third.service.raise_segment_count(SITE, count).await?, count);
        for (peer, next) in [(&third, &first), (&first, &second), (&second, &third)] {
            assert_eq!(local(peer).await?, count);
            let traffic = peer.service.traffic.lock().unwrap();
            assert_eq!(traffic.len(), 1);
            assert_eq!(traffic[0].0, next.id());
        }
    }
    for bad in [0, 3] {
        assert!(first.service.raise_segment_count(SITE, bad).await.is_err());
    }
    assert_eq!(second.service.raise_segment_count(SITE, 2).await?, 4);
    first.router.shutdown().await?;
    assert_eq!(other.service.segment_count("example.com/3").await?, 4);
    assert_eq!(third.service.raise_segment_count(SITE, 8).await?, 8);
    assert_eq!(local(&second).await?, 8);
    assert_eq!(local(&third).await?, 8);
    Ok(())
}

#[tokio::test]
async fn a_lone_copy_is_not_durable_and_a_restarted_holder_catches_up() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, _] = ranked(&net, &lookup).await;
    let board = [first.id(), second.id(), third.id()];
    first.service.raise_segment_count(SITE, 2).await?;
    second.router.shutdown().await?;
    assert_eq!(first.service.raise_segment_count(SITE, 4).await?, 4);
    assert_eq!(local(&third).await?, 4);
    let second = with_board(second, &board, &net, &lookup).await?;
    assert_eq!(local(&second).await?, 2);
    tokio::select! {
        _ = first.service.keep.run(&first.service) => panic!(),
        result = timeout(Duration::from_secs(15), async {
            while local(&second).await.unwrap() != 4 {
                tokio::task::yield_now().await;
            }
        }) => result?,
    }
    first.service.keep.refresh(offers(&[first.id()]));
    assert!(first.service.raise_segment_count(SITE, 8).await.is_err());
    assert_eq!(first.service.segment_count(SITE).await?, 8);
    Ok(())
}

#[tokio::test]
async fn an_existing_segment_can_raise_the_count_and_a_new_first_holder_learns_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    let segment = (1..128)
        .map(|n| owc_ranking::segment_key(SITE, n))
        .find(|key| first.service.keep.archivers(key).contains(&other.id()))
        .unwrap();
    assert!(
        other
            .service
            .raise_segment_count(&segment, 256)
            .await
            .is_err()
    );
    first.service.raise_segment_count(SITE, 128).await?;
    assert_eq!(other.service.raise_segment_count(&segment, 256).await?, 256);
    first.service.raise_segment_count("small.org", 4).await?;
    let board = offers(&[other.id(), first.id(), second.id()]);
    for peer in [&first, &second, &third, &other] {
        peer.service.keep.refresh(board.clone());
    }
    assert_eq!(other.service.keep.archivers(SITE)[0], other.id());
    assert_eq!(local(&other).await?, 1);
    first.service.reconcile_segments(None).await;
    assert_eq!(local(&other).await?, 256);
    assert_eq!(other.service.segment_count("small.org").await?, 4);
    Ok(())
}

fn signed(peer: &Peer, count: u32) -> SegmentRecord {
    let mut record = SegmentRecord::new(count);
    record.sign(
        &peer.service.fleets,
        SITE,
        peer.service.endpoint.secret_key(),
        &[peer.id()],
    );
    record
}

fn file(peer: &Peer) -> PathBuf {
    peer.dir.path().join("pieces").join(format!("-{SITE}"))
}

fn used(peer: &Peer) -> u64 {
    peer.service.used.load(Ordering::Relaxed)
}

#[tokio::test]
async fn surviving_witnesses_restore_the_count_after_total_offline_turnover() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    for retire_b in [false, true] {
        let [a, b, c, _] = ranked(&net, &lookup).await;
        a.service.raise_segment_count(SITE, 8).await?;
        let mut all_retired = signed(&a, 8);
        all_retired.sign(
            &b.service.fleets,
            SITE,
            b.service.endpoint.secret_key(),
            &[a.id(), b.id()],
        );
        assert_eq!(
            serde_json::to_value(&all_retired)?["witnesses"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        a.service.fleets.remove(a.id())?;
        let mut removals = a.service.fleets.removals();
        if retire_b {
            b.service.fleets.remove(b.id())?;
            removals.extend(b.service.fleets.removals());
        }
        for peer in [&b, &c] {
            peer.service.fleets.learn(&removals, false)?;
        }
        if !retire_b {
            assert_eq!(local(&b).await?, 8);
        }
        assert_eq!(local(&c).await?, 8);
        for peer in [&b, &c] {
            peer.router.shutdown().await?;
        }
        a.router.shutdown().await?;
        let [d, e, f, _] = ranked(&net, &lookup).await;
        for peer in [&d, &e, &f] {
            for old in [&a, &b, &c] {
                peer.service
                    .fleets
                    .admit(old.id(), old.service.fleets.own)?;
            }
            peer.service.fleets.learn(&removals, false)?;
            assert_eq!(local(peer).await?, 1);
        }
        let historical: SegmentRecord = serde_json::from_slice(&fs::read(file(&c))?)?;
        assert!(
            d.service
                .receive_segments(a.id(), SITE, Action::Handover(historical))
                .await
                .is_err()
        );
        if retire_b {
            assert_eq!(
                serde_json::to_value(&all_retired)?["witnesses"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert!(
                d.service
                    .receive_segments(c.id(), SITE, Action::Handover(all_retired))
                    .await
                    .is_err()
            );
        }
        let b_id = b.id();
        let survivor = if retire_b { c } else { b };
        let survivor = with_board(survivor, &[d.id(), e.id(), f.id()], &net, &lookup).await?;
        for peer in [&d, &e, &f] {
            survivor
                .service
                .fleets
                .admit(peer.id(), peer.service.fleets.own)?;
        }
        let bytes = file(&survivor).metadata()?.len();
        let before = used(&survivor);
        survivor.service.reconcile_segments(None).await;
        for peer in [&d, &e, &f] {
            assert_eq!(local(peer).await?, 8);
            let saved: serde_json::Value = serde_json::from_slice(&fs::read(file(peer))?)?;
            let witnesses = saved["witnesses"].as_array().unwrap();
            assert!(!witnesses.iter().any(|w| w["peer"] == a.id().to_string()));
            if retire_b {
                assert!(!witnesses.iter().any(|w| w["peer"] == b_id.to_string()));
                assert!(witnesses.iter().any(|w| w["peer"] == peer.id().to_string()));
            }
        }
        assert!(!file(&survivor).exists());
        assert_eq!(used(&survivor), before - bytes);
    }
    Ok(())
}

#[tokio::test]
async fn a_displaced_singleton_waits_for_every_new_holder_before_deleting() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [d, e, f, a] = ranked(&net, &lookup).await;
    for peer in [&a, &d, &e, &f] {
        peer.service.keep.refresh(offers(&[a.id()]));
    }
    let before = used(&a);
    assert!(a.service.raise_segment_count(SITE, 8).await.is_err());
    let bytes = file(&a).metadata()?.len();
    let board = [d.id(), e.id(), f.id()];
    for peer in [&a, &d, &e, &f] {
        peer.service.keep.refresh(offers(&board));
    }
    f.router.shutdown().await?;
    a.service.repair_segments(SITE, None).await;
    assert_eq!(local(&d).await?, 8);
    assert_eq!(local(&e).await?, 8);
    assert!(file(&a).exists());
    assert_eq!(used(&a), before + bytes);
    let f = with_board(f, &board, &net, &lookup).await?;
    a.service.repair_segments(SITE, Some(f.id())).await;
    assert_eq!(local(&f).await?, 8);
    assert!(!file(&a).exists());
    assert_eq!(used(&a), before);
    Ok(())
}

#[tokio::test]
async fn a_handover_cannot_replace_an_unrelated_count_or_reuse_a_signature() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    first.service.raise_segment_count(SITE, 4).await?;
    let record = signed(&other, 8);
    let mut duplicate = serde_json::to_value(&record)?;
    let witnesses = duplicate["witnesses"].as_array_mut().unwrap();
    witnesses.push(witnesses[0].clone());
    let mut forged = signed(&first, 4);
    forged.sign(
        &second.service.fleets,
        SITE,
        second.service.endpoint.secret_key(),
        &[first.id(), second.id()],
    );
    forged.count = 8;
    let witness = Peer::new(&net, &lookup).await;
    first
        .service
        .fleets
        .admit(witness.id(), witness.service.fleets.own)?;
    let mut unrelated = record.clone();
    unrelated.sign(
        &witness.service.fleets,
        SITE,
        witness.service.endpoint.secret_key(),
        &[other.id(), witness.id()],
    );
    for record in [
        record,
        serde_json::from_value(duplicate)?,
        forged,
        unrelated,
    ] {
        assert!(
            first
                .service
                .receive_segments(other.id(), SITE, Action::Handover(record))
                .await
                .is_err()
        );
    }
    for peer in [&first, &second, &third] {
        assert_eq!(local(peer).await?, 4);
    }
    Ok(())
}

#[tokio::test]
async fn corrupt_counts_fail_reads_and_heal_by_copy_or_ranked_pull() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [a, b, c, reader] = ranked(&net, &lookup).await;
    let before = used(&b);
    a.service.raise_segment_count(SITE, 8).await?;
    reader
        .service
        .keep
        .refresh(offers(&[b.id(), a.id(), c.id()]));
    assert_eq!(reader.service.keep.archivers(SITE)[0], b.id());
    fs::write(file(&b), b"")?;
    assert!(local(&b).await.is_err());
    assert_eq!(reader.service.segment_count(SITE).await?, 8);
    a.service.repair_segments(SITE, None).await;
    assert_eq!(local(&b).await?, 8);
    assert_eq!(used(&b), before + file(&b).metadata()?.len());
    let mut invalid: SegmentRecord = serde_json::from_slice(&fs::read(file(&b))?)?;
    invalid.count = 16;
    fs::write(file(&b), serde_json::to_vec(&invalid)?)?;
    assert!(local(&b).await.is_err());
    b.service.repair_segments(SITE, None).await;
    assert_eq!(local(&b).await?, 8);
    assert_eq!(used(&b), before + file(&b).metadata()?.len());
    for peer in [&a, &b, &c] {
        fs::write(file(peer), b"{")?;
    }
    b.service.repair_segments(SITE, None).await;
    assert!(reader.service.segment_count(SITE).await.is_err());
    Ok(())
}

#[tokio::test]
async fn surviving_holders_refresh_retired_witnesses_even_when_only_one_survives() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    for retire_b in [false, true] {
        let [a, b, c, d] = ranked(&net, &lookup).await;
        a.service.raise_segment_count(SITE, 8).await?;
        a.service.fleets.remove(a.id())?;
        for peer in [&b, &c, &d] {
            peer.service
                .fleets
                .learn(&a.service.fleets.removals(), false)?;
        }
        assert_eq!(local(&b).await?, 8);
        assert_eq!(local(&c).await?, 8);
        let e = Peer::new(&net, &lookup).await;
        let third = if retire_b {
            b.service.fleets.remove(b.id())?;
            for peer in [&c, &d, &e] {
                peer.service
                    .fleets
                    .learn(&b.service.fleets.removals(), false)?;
            }
            &e
        } else {
            &b
        };
        let holders = [&c, &d, third];
        let board = offers(&holders.map(Peer::id));
        for peer in holders {
            for other in holders {
                peer.service
                    .fleets
                    .admit(other.id(), other.service.fleets.own)?;
            }
            peer.service.keep.refresh(board.clone());
        }
        assert_eq!(local(&c).await?, 8);
        c.service.repair_segments(SITE, None).await;
        for peer in holders {
            assert_eq!(local(peer).await?, 8);
            let saved: serde_json::Value = serde_json::from_slice(&fs::read(file(peer))?)?;
            let witnesses = saved["witnesses"].as_array().unwrap();
            assert_eq!(witnesses.len(), 3);
            for holder in holders {
                assert!(
                    witnesses
                        .iter()
                        .any(|w| w["peer"] == holder.id().to_string())
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_displaced_archiver_keeps_the_only_signed_count_until_every_rank_has_it_after_board_changes()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [d, e, f, a] = ranked(&net, &lookup).await;
    for peer in [&a, &d, &e, &f] {
        peer.service.keep.refresh(offers(&[a.id()]));
    }
    assert!(a.service.raise_segment_count(SITE, 8).await.is_err());
    a.router.shutdown().await?;
    let board = [d.id(), e.id(), f.id()];
    for peer in [&d, &e, &f] {
        peer.service.keep.refresh(offers(&[e.id(), d.id(), f.id()]));
        peer.service.keep.refresh(offers(&board));
    }
    f.router.shutdown().await?;
    let a = with_board(a, &board, &net, &lookup).await?;
    let before = used(&a);
    let bytes = file(&a).metadata()?.len();
    a.service.repair_segments(SITE, None).await;
    assert!(file(&a).exists());
    assert_eq!(used(&a), before);
    let f = with_board(f, &board, &net, &lookup).await?;
    a.service.repair_segments(SITE, Some(f.id())).await;
    for peer in [&d, &e, &f] {
        assert_eq!(local(peer).await?, 8);
    }
    assert!(!file(&a).exists());
    assert_eq!(used(&a), before - bytes);
    Ok(())
}

#[tokio::test]
async fn a_new_first_archiver_that_holds_nothing_yet_does_not_hide_the_other_segments() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    let _stores = [first.attach()?, second.attach()?, other.attach()?];
    first.service.raise_segment_count(SITE, 4).await?;
    let board = offers(&[other.id(), first.id(), second.id()]);
    for peer in [&first, &second, &third, &other] {
        peer.service.keep.refresh(board.clone());
    }
    assert_eq!(third.service.keep.archivers(SITE)[0], other.id());
    assert_eq!(local(&other).await?, 1);
    for asker in [&third, &other] {
        assert_eq!(asker.service.segment_count_to_read(SITE).await?, 4);
        assert_eq!(asker.service.segment_count_to_read("new.org").await?, 1);
    }
    let last = third.service.keep.archivers(SITE)[2];
    let (middle, last) = if last == second.id() {
        (first, second)
    } else {
        (second, first)
    };
    middle.router.shutdown().await?;
    last.service.repair_segments(SITE, None).await;
    assert_eq!(local(&other).await?, 4);
    Ok(())
}

#[tokio::test]
async fn a_question_never_takes_a_site_as_whole_when_nobody_who_answers_knows_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    let stores = [first.attach()?, second.attach()?, other.attach()?];
    first.service.raise_segment_count(SITE, 4).await?;
    let board = offers(&[other.id(), first.id(), second.id()]);
    for peer in [&first, &second, &third, &other] {
        peer.service.keep.refresh(board.clone());
    }
    third.service.post_with_storage(Some(0));
    for peer in [&first, &second, &other] {
        post_to(peer, &third)?;
    }
    page(&stores[2], SITE)?;
    assert_eq!(third.service.segment_count_to_read(SITE).await?, 4);
    for store in &stores[1..] {
        page(store, "whole.org")?;
    }
    first.router.shutdown().await?;
    assert_eq!(third.service.segment_count_to_read("whole.org").await?, 1);
    assert_eq!(third.service.segment_count_to_read(SITE).await?, 4);
    second.router.shutdown().await?;
    let error = third.service.segment_count_to_read("new.org").await;
    assert!(
        error
            .unwrap_err()
            .to_string()
            .contains("no holder could be read")
    );
    let started = std::time::Instant::now();
    assert_eq!(third.service.segment_count_to_read("whole.org").await?, 1);
    assert!(
        started.elapsed().as_secs() < 1,
        "asked silent archivers again"
    );
    Ok(())
}

#[tokio::test]
async fn two_archivers_back_from_before_a_split_do_not_hide_the_count_the_third_saved() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers: [Peer; 4] = ranked(&net, &lookup).await;
    let [first, second, third, other] = &peers;
    let returning = [first.attach()?, second.attach()?];
    let _stores = [third.attach()?, other.attach()?];
    for store in &returning {
        page(store, SITE)?;
    }
    let board = offers(&peers.each_ref().map(Peer::id));
    let stayed = offers(&[third.id(), other.id()]);
    for peer in [third, other] {
        peer.service.keep.refresh(stayed.clone());
    }
    third.service.raise_segment_count(SITE, 4).await?;
    for peer in [third, other] {
        peer.service.keep.refresh(board.clone());
    }
    for asker in &peers {
        assert_eq!(asker.service.segment_count_to_read(SITE).await?, 4);
    }
    let mut board = board;
    board
        .iter_mut()
        .find(|p| p.id == third.id().to_string())
        .unwrap()
        .no_answer = true;
    first.service.keep.refresh(board);
    assert_eq!(first.service.segment_count_to_read(SITE).await?, 4);
    Ok(())
}

#[tokio::test]
async fn peers_that_join_and_take_every_archive_place_do_not_hide_a_saved_count() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers: [Peer; 5] = ranked(&net, &lookup).await;
    let _stores = peers
        .iter()
        .map(Peer::attach)
        .collect::<Result<Vec<_>, _>>()?;
    let old = &peers[3..];
    let board = offers(&peers.each_ref().map(Peer::id));
    let before = offers(&[old[0].id(), old[1].id()]);
    for peer in old {
        peer.service.keep.refresh(before.clone());
    }
    old[0].service.raise_segment_count(SITE, 4).await?;
    for peer in old {
        peer.service.keep.refresh(board.clone());
    }
    for asker in &peers {
        assert_eq!(asker.service.segment_count_to_read(SITE).await?, 4);
        assert_eq!(asker.service.segment_count_to_read("new.org").await?, 1);
    }
    let keep = &peers[0].service.keep;
    let unsaved = (0..)
        .map(|n| format!("new{n}.org"))
        .find(|site| !keep.archivers(site).contains(&old[1].id()))
        .unwrap();
    old[1].router.shutdown().await?;
    assert_eq!(peers[0].service.segment_count_to_read(&unsaved).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_question_asks_a_silent_archiver_again_only_after_it_renews() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [a, b, c, d] = ranked(&net, &lookup).await;
    for peer in [&a, &b] {
        peer.service.keep.refresh(offers(&[a.id(), b.id()]));
    }
    a.service.raise_segment_count(SITE, 4).await?;
    let ids = [a.id(), c.id(), d.id()];
    for peer in [&c, &d] {
        peer.service.keep.refresh(offers(&ids));
    }
    d.service.post_for_test();
    post_to(&a, &d)?;
    post_to(&c, &d)?;
    let _stores = [c.attach()?, d.attach()?];
    a.router.shutdown().await?;
    assert!(d.service.segment_count_to_read(SITE).await.is_err());
    let a = with_board(a, &ids, &net, &lookup).await?;
    let _store = a.attach()?;
    assert!(d.service.segment_count_to_read(SITE).await.is_err());
    post_to(&a, &d)?;
    assert_eq!(d.service.segment_count_to_read(SITE).await?, 4);
    Ok(())
}

#[tokio::test]
async fn a_new_root_archiver_needs_the_displaced_archivers_to_confirm_one_segment() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers: [Peer; 5] = ranked(&net, &lookup).await;
    let [first, second, third, fourth, fifth] = &peers;
    let stores = [
        first.attach()?,
        second.attach()?,
        third.attach()?,
        fourth.attach()?,
        fifth.attach()?,
    ];
    page(&stores[0], SITE)?;
    page(&stores[1], SITE)?;
    let mut board = offers(&peers.each_ref().map(Peer::id));
    for (i, peer) in board.iter_mut().enumerate() {
        peer.holds_archive = Some(i < 2);
    }
    first.service.keep.refresh(board.clone());
    let check = async |expected| {
        let view = first.service.keep.board();
        let (record, confirmed) = first.service.read_segments(SITE, &view).await?;
        assert_eq!(record.count, 1);
        assert_eq!(confirmed, expected);
        anyhow::Ok(())
    };
    check(true).await?;
    board[3].no_answer = true;
    first.service.keep.refresh(board.clone());
    check(false).await?;
    board[3].no_answer = false;
    first.service.keep.refresh(board.clone());
    fourth
        .service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    check(false).await?;
    page(&stores[2], SITE)?;
    board[2].no_answer = true;
    first.service.keep.refresh(board);
    check(true).await?;
    Ok(())
}

#[tokio::test]
async fn all_six_root_archivers_keep_the_signed_count_and_three_take_it_over() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peers: [Peer; 6] = ranked(&net, &lookup).await;
    let board = |steps: [u8; 6]| {
        let mut board = offers(&peers.each_ref().map(Peer::id));
        for (offer, step) in board.iter_mut().zip(steps) {
            offer.storage = 1 << 40;
            offer.reliability_step = Some(step);
            offer.total_step = Some(200);
        }
        board
    };
    let refresh = |steps| {
        for peer in &peers {
            peer.service.keep.refresh(board(steps));
        }
        peers[0].service.keep.archivers(SITE)
    };
    let holders = refresh([1; 6]);
    assert_eq!(holders.len(), 6);
    peers[0].service.raise_segment_count(SITE, 8).await?;
    for peer in &peers {
        assert_eq!(local(peer).await?, 8);
        assert_eq!(peer.service.segment_count_to_read(SITE).await?, 8);
    }
    let holders = refresh([3, 3, 3, 1, 1, 1]);
    assert_eq!(holders.len(), 3);
    for peer in &peers[3..] {
        assert!(!holders.contains(&peer.id()));
        peer.service.repair_segments(SITE, None).await;
        assert!(!file(peer).exists());
    }
    for peer in &peers[..3] {
        assert_eq!(local(peer).await?, 8);
    }
    Ok(())
}

#[tokio::test]
async fn a_split_only_displaced_archivers_know_is_found_when_copies_fall_from_six_to_three()
-> Result<()> {
    let site = "site-817.test";
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let ids: Vec<_> = (1..=9)
        .map(|n| SecretKey::from_bytes(&[n; 32]).public())
        .collect();
    let board = |peers: usize, displaced: &[usize]| {
        let mut board = offers(&ids[..peers]);
        for (n, offer) in board.iter_mut().enumerate() {
            offer.fleet = "xxxyyyzzz"[n..=n].into();
            offer.storage = (n as u64 + 1) * (100 << 30);
            offer.cpu_millicores = 4000;
            offer.memory_bytes = 8 << 30;
            offer.reliability_step = Some(if n == 8 { 3 } else { 1 });
            offer.total_step = Some(200);
            offer.displaced = displaced.contains(&(n + 1));
        }
        board
    };
    let named = |peer: &Peer| -> Vec<_> {
        let named = peer.service.keep.archivers(site).into_iter();
        named
            .map(|id| ids.iter().position(|other| *other == id).unwrap() + 1)
            .collect()
    };
    let open = async |n: u8| {
        let key = SecretKey::from_bytes(&[n; 32]);
        let peer = Peer::open(&net, &lookup, tempfile::tempdir()?, key).await;
        anyhow::Ok((peer.attach()?, peer))
    };
    let mut peers = BTreeMap::new();
    for n in [6, 7] {
        peers.insert(n, open(n).await?);
    }
    let admit_all = |peers: &BTreeMap<u8, (Arc<CrawlStore>, Peer)>, offers: &[_]| {
        for (_, peer) in peers.values() {
            for (_, other) in peers.values() {
                let fleets = &peer.service.fleets;
                fleets.admit(other.id(), other.service.fleets.own).unwrap();
            }
            peer.service.keep.refresh(offers.to_vec());
        }
    };
    admit_all(&peers, &board(8, &[]));
    assert_eq!(named(&peers[&6].1), [6, 7, 8, 4, 3, 2]);
    assert_eq!(peers[&6].1.service.raise_segment_count(site, 2).await?, 2);

    for n in [1, 2, 3, 4, 5, 8, 9] {
        let (store, peer) = open(n).await?;
        if [3, 4].contains(&n) {
            page(&store, site)?;
        }
        peers.insert(n, (store, peer));
    }
    admit_all(&peers, &board(9, &[]));
    assert_eq!(named(&peers[&1].1), [9, 4, 3]);
    let read = async || {
        let service = &peers[&1].1.service;
        let (record, confirmed) = service.read_segments(site, &service.keep.board()).await?;
        anyhow::Ok((record.count, confirmed))
    };
    assert_eq!(read().await?, (1, true));
    admit_all(&peers, &board(9, &[6, 7]));
    assert_eq!(read().await?, (2, true));
    peers[&6].1.router.shutdown().await?;
    peers[&7].1.router.shutdown().await?;
    assert_eq!(read().await?, (1, false));
    assert_eq!(peers[&9].1.service.raise_segment_count(site, 2).await?, 2);
    assert_eq!(read().await?, (2, true));
    Ok(())
}
