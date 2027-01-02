use super::ends::wait_for;
use super::*;
use crate::running_peer::{
    SealedChunk, chunks::Chunks, keep::chunk, proofs::check_pieces, protocol::Session,
};
use owc_ranking::Offer;
use std::path::PathBuf;

const SITE: &str = "example.com";

struct Copies {
    peers: Vec<Peer>,
    stores: Vec<Arc<CrawlStore>>,
    board: Vec<Offer<String>>,
    files: Vec<SealedChunk>,
    good: Vec<Vec<u8>>,
}

impl Copies {
    async fn new(pages: i64) -> Result<Self> {
        let network = Network::new(None).unwrap();
        let (peers, board) = index::ranked_peers(&network, &MemoryLookup::new(), SITE).await?;
        let stores = peers.iter().map(Peer::attach).collect::<Result<Vec<_>>>()?;
        for n in 1..=pages {
            let page = prepare_capture(&stores[0], &format!("https://example.com/{n}"), n);
            stores[0].with_store(|s| s.archive_group(&[page]))?;
            stores[0].with_store(|s| s.seal_site(SITE))?;
        }
        for peer in &peers {
            for other in &peers {
                let fleets = &peer.service.fleets;
                fleets.admit(other.id(), other.service.fleets.own)?;
            }
            peer.service.keep.refresh(board.clone());
        }
        for peer in &peers[1..3] {
            peer.service.follow(SITE, peers[0].id(), false).await?;
        }
        let files = stores[0].with_store(|s| s.sealed_chunks(SITE))?;
        let mut files: Vec<_> = files.into_iter().map(chunk).collect();
        files.sort();
        let read = |file: &SealedChunk| fs::read(file.path(peers[0].dir.path()));
        let good = files.iter().map(read).collect::<std::io::Result<_>>()?;
        Ok(Self {
            peers,
            stores,
            board,
            files,
            good,
        })
    }

    fn path(&self, at: usize) -> PathBuf {
        self.files[0].path(self.peers[at].dir.path())
    }

    fn damage(&self, at: usize) -> Result<Vec<u8>> {
        let mut bytes = self.good[0].clone();
        bytes[20..60].iter_mut().for_each(|byte| *byte ^= 0xff);
        fs::write(self.path(at), &bytes)?;
        Ok(bytes)
    }

    async fn check(&self, at: usize) -> Result<()> {
        for _ in &self.files {
            self.peers[at].service.check_next().await?;
        }
        Ok(())
    }

    fn health(&self, at: usize) -> [u64; 3] {
        let health = self.peers[at].service.chunk_health();
        [health.found, health.repaired, health.unavailable]
    }

    fn note(&self, quiet: &[usize]) {
        let mut board = self.board.clone();
        for &at in quiet {
            let id = self.peers[at].id().to_string();
            board.iter_mut().find(|p| p.id == id).unwrap().no_answer = true;
        }
        for peer in &self.peers {
            peer.service.keep.refresh(board.clone());
        }
    }
}

#[tokio::test]
async fn a_damaged_chunk_is_found_and_fetched_from_the_next_archiver_that_has_it() -> Result<()> {
    for away in [false, true] {
        let copies = Copies::new(2).await?;
        let [first, second, third] = [0, 1, 2].map(|at| &copies.peers[at]);
        copies.damage(1)?;
        if away {
            first.router.shutdown().await?;
        } else {
            copies.damage(0)?;
        }
        copies.check(1).await?;
        let hashes: Vec<_> = copies.files.iter().map(|file| file.hash).collect();
        let held = third.service.confirmed_hashes(second.id(), SITE, &hashes);
        assert_eq!(held.await, [hashes[1]].into());
        second.service.mend_damaged().await;
        assert_eq!(fs::read(copies.path(1))?, copies.good[0]);
        assert_eq!(copies.health(1), [1, 1, 0]);
        assert_eq!(copies.stores[1].with_store(|s| s.verify())?, 2);
        let held = third.service.confirmed_hashes(second.id(), SITE, &hashes);
        assert_eq!(held.await.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn without_a_good_copy_the_damaged_file_stays_until_an_archiver_brings_one() -> Result<()> {
    let copies = Copies::new(1).await?;
    let damaged = copies.damage(1)?;
    copies.damage(0)?;
    copies.note(&[2]);
    copies.check(1).await?;
    let report = copies.peers[1].doctor().await?;
    assert_eq!(fs::read(copies.path(1))?, damaged);
    assert_eq!(copies.health(1), [1, 0, 1]);
    assert_eq!(report.chunks.unavailable, 1);
    let keeps = |p: &owc_control::Problem| p.next == crate::running_peer::health::KEEP;
    assert!(report.problems.iter().all(keeps), "{:?}", report.problems);
    copies.note(&[]);
    let report = copies.peers[1].doctor().await?;
    assert_eq!(fs::read(copies.path(1))?, copies.good[0]);
    assert_eq!(copies.health(1), [1, 1, 0]);
    assert!(!report.problems.iter().any(keeps), "{:?}", report.problems);
    Ok(())
}

#[tokio::test]
async fn a_displaced_archiver_waits_until_every_archiver_has_read_a_good_copy() -> Result<()> {
    let copies = Copies::new(1).await?;
    let good = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?[0];
    let displaced = &copies.peers[6].service;
    let store = &copies.stores[6];
    store.with_store(|s| s.receive_sealed(SITE, good, &copies.good[0]))?;
    copies.damage(1)?;
    super::ends::room(&copies.peers[1], 1)?;
    let offer = async || {
        for peer in &copies.peers[..3] {
            let _ = displaced
                .keep
                .offer_sealed(displaced, peer.id(), SITE)
                .await;
        }
    };
    offer().await;
    offer().await;
    assert!(store.with_store(|s| s.has_site(SITE)));
    assert_eq!(copies.stores[1].with_store(|s| s.sealed_chunks(SITE))?, []);
    super::ends::room(&copies.peers[1], 1 << 30)?;
    offer().await;
    offer().await;
    assert_eq!(fs::read(copies.path(1))?, copies.good[0]);
    wait_for(store, |s| !s.has_site(SITE)).await
}

#[tokio::test]
async fn a_leaving_peer_counts_only_copies_that_were_read() -> Result<()> {
    let copies = Copies::new(1).await?;
    let good = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?[0];
    let peer = &copies.peers[6].service;
    copies.stores[6].with_store(|s| s.receive_sealed(SITE, good, &copies.good[0]))?;
    for at in 0..3 {
        copies.damage(at)?;
        super::ends::room(&copies.peers[at], 1)?;
    }
    let mut leaving = peer.leave(peer.endpoint.id()).await.unwrap();
    let mut waiting = async || {
        for other in &copies.peers[..3] {
            let _ = peer.keep.offer_sealed(peer, other.id(), SITE).await;
        }
        let owc_control::fleet::Reply::Details(details) = leaving.progress().await else {
            panic!()
        };
        details.handover.unwrap().without_copy
    };
    assert_eq!(waiting().await, 1);
    let copy = copies.peers[2].dir.path().join("copy");
    fs::write(&copy, &copies.good[0])?;
    copies.stores[2].with_store(|s| s.mend(&copies.path(2), &copy))?;
    waiting().await;
    assert_eq!(waiting().await, 0);
    Ok(())
}

#[tokio::test]
async fn a_check_carries_on_after_a_restart_and_a_peer_alone_reports_what_it_finds() -> Result<()> {
    let copies = Copies::new(3).await?;
    let service = &copies.peers[1].service;
    let alone = offers(&[copies.peers[1].id()]);
    service.keep.refresh(alone);
    let last = copies.files[2].path(copies.peers[1].dir.path());
    let pause = service.check_next().await?;
    assert!(pause > Duration::from_secs(5 * 86400), "{pause:?}");
    service.check_next().await?;
    fs::write(&last, b"damaged")?;
    assert_eq!(copies.health(1), [0; 3]);
    service
        .chunks
        .replace(Chunks::open(copies.peers[1].dir.path()));
    service.check_next().await?;
    service.mend_damaged().await;
    assert_eq!(copies.health(1), [1, 0, 1]);
    assert_eq!(fs::read(last)?, b"damaged");
    Ok(())
}

#[tokio::test]
async fn a_comparison_brings_a_good_file_back_and_then_the_next_chunk() -> Result<()> {
    let copies = Copies::new(1).await?;
    copies.damage(1)?;
    copies.check(1).await?;
    let first = &copies.stores[0];
    let page = prepare_capture(first, "https://example.com/next", 0);
    first.with_store(|s| s.archive_group(&[page]))?;
    first.with_store(|s| s.seal_site(SITE))?;
    let second = &copies.peers[1].service;
    let store = &copies.stores[1];
    second.follow(SITE, copies.peers[0].id(), false).await?;
    let rows = store.with_store(|s| s.captures(&Segment::from_key(SITE)))?;
    assert_eq!(rows.len(), 2);
    assert_eq!(store.with_store(|s| s.verify())?, 2);
    Ok(())
}

#[tokio::test]
async fn an_indexer_fetches_a_damaged_input_again() -> Result<()> {
    let copies = Copies::new(2).await?;
    let indexer = &copies.peers[3].service;
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    copies.damage(3)?;
    copies.check(3).await?;
    indexer.mend_damaged().await;
    assert_eq!(copies.health(3), [1, 1, 0]);
    assert_eq!(fs::read(copies.path(3))?, copies.good[0]);
    assert!(copies.stores[3].with_store(|s| s.transient(SITE)));
    Ok(())
}

#[tokio::test]
async fn a_site_split_by_an_older_version_is_copied_read_and_repaired() -> Result<()> {
    let copies = Copies::new(1).await?;
    let key = "example.com/1";
    let writer = &copies.stores[8];
    let page = prepare_capture(writer, "https://example.com/moved", 0);
    assert_eq!(page.record().segment, None);
    let (file, bytes) = writer.with_store(|s| {
        s.archive_group_in(key, &[page])?;
        s.seal_site(key)?;
        let bytes = fs::read(&s.sealed_files(key)?[0])?;
        Ok::<_, std::io::Error>((s.sealed_chunks(key)?[0], bytes))
    })?;
    let archivers = copies.peers[0].service.keep.archivers(key);
    let place = |id| copies.peers.iter().position(|p| p.id() == id).unwrap();
    let [first, second, third] = archivers.iter().copied().map(place).collect::<Vec<_>>()[..]
    else {
        panic!("{archivers:?}")
    };
    copies.stores[first].with_store(|s| s.receive_sealed(key, file, &bytes))?;
    for at in [second, third] {
        let service = &copies.peers[at].service;
        service.follow(key, archivers[0], false).await?;
        let rows = copies.stores[at].with_store(|s| s.captures(&Segment::from_key(key)))?;
        assert_eq!(rows.len(), 1);
    }
    let path = chunk(file).path(copies.peers[second].dir.path());
    fs::write(&path, b"damaged")?;
    while copies.health(second)[0] == 0 {
        copies.peers[second].service.check_next().await?;
        copies.peers[second].service.mend_damaged().await;
    }
    assert_eq!(copies.health(second), [1, 1, 0]);
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[tokio::test]
async fn an_indexer_drops_an_input_only_when_two_archivers_have_read_it() -> Result<()> {
    let copies = Copies::new(1).await?;
    let (indexer, store) = (&copies.peers[5].service, &copies.stores[5]);
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    owc_store::build_missing_rows(copies.peers[5].dir.path(), &Default::default())?;
    let inputs = async || {
        indexer.keep.cleanup_index(indexer, SITE.into()).await?;
        store
            .with_store(|s| s.sealed_chunks(SITE))
            .map_err(anyhow::Error::from)
    };
    for at in 0..3 {
        copies.damage(at)?;
    }
    assert_eq!(inputs().await?.len(), 1);
    let mend = |at: usize| {
        let copy = copies.peers[at].dir.path().join("copy");
        fs::write(&copy, &copies.good[0])?;
        copies.stores[at].with_store(|s| s.mend(&copies.path(at), &copy))
    };
    mend(2)?;
    assert_eq!(inputs().await?.len(), 1);
    mend(1)?;
    assert_eq!(inputs().await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn an_archiver_asks_again_before_it_lets_go_whatever_was_confirmed_earlier() -> Result<()> {
    let copies = Copies::new(1).await?;
    let files = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
    let displaced = &copies.peers[6].service;
    let store = &copies.stores[6];
    store.with_store(|s| s.receive_sealed(SITE, files[0], &copies.good[0]))?;
    copies.damage(1)?;
    let confirm = async || {
        for peer in &copies.peers[..3] {
            let confirmed = displaced
                .keep
                .confirm(displaced, SITE, peer.id(), files.clone());
            confirmed.await?;
        }
        Ok::<_, anyhow::Error>(store.with_store(|s| s.has_site(SITE)))
    };
    assert!(confirm().await?);
    copies.peers[1].service.mend_damaged().await;
    assert!(!confirm().await?);
    Ok(())
}

#[tokio::test]
async fn an_indexer_remembers_a_missing_chunk_until_its_source_is_off_the_board() -> Result<()> {
    let copies = Copies::new(1).await?;
    let (first, indexer) = (&copies.peers[0], &copies.peers[5].service);
    let page = prepare_capture(&copies.stores[0], "https://example.com/next", 0);
    copies.stores[0].with_store(|s| s.archive_group(&[page]))?;
    copies.stores[0].with_store(|s| s.seal_site(SITE))?;
    super::ends::room(&copies.peers[5], 1)?;
    let lacks = || indexer.keep.lacking().contains(SITE);
    indexer.keep.catch_up(indexer, SITE, None).await;
    assert!(lacks());
    super::ends::room(&copies.peers[5], 1 << 30)?;
    first.router.shutdown().await?;
    indexer.keep.catch_up(indexer, SITE, None).await;
    assert_eq!(
        copies.stores[5].with_store(|s| s.known_inputs(SITE))?.len(),
        1
    );
    assert!(lacks());
    let restarted = crate::running_peer::keep::Keep::new();
    restarted.resume_copying(copies.peers[5].dir.path());
    assert!(restarted.lacking().contains(SITE));

    let mut board = copies.board.clone();
    board.retain(|offer| offer.id != first.id().to_string());
    for peer in &copies.peers {
        peer.service.keep.refresh(board.clone());
    }
    assert!(
        indexer
            .keep
            .archivers(SITE)
            .contains(&indexer.endpoint.id())
    );
    indexer.keep.repair(indexer, SITE).await;
    assert!(!lacks());
    Ok(())
}

#[tokio::test]
async fn an_indexer_goes_on_to_the_next_one_when_an_earlier_one_has_nothing() -> Result<()> {
    let copies = Copies::new(1).await?;
    let from = copies.peers[0].id();
    copies.peers[5].service.follow(SITE, from, false).await?;
    for archiver in &copies.peers[..3] {
        archiver.router.shutdown().await?;
    }
    let indexer = &copies.peers[4].service;
    indexer.keep.catch_up(indexer, SITE, None).await;
    assert_eq!(
        copies.stores[4].with_store(|s| s.known_inputs(SITE))?.len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_indexer_says_it_is_not_ready_while_no_archiver_it_reaches_has_its_input() -> Result<()>
{
    let copies = Copies::new(1).await?;
    let stand_in = copies.peers[0].service.keep.all_archivers(SITE)[3];
    let at = (3..6).find(|&i| copies.peers[i].id() != stand_in).unwrap();
    let (indexer, store) = (&copies.peers[at].service, &copies.stores[at]);
    let page = prepare_capture(&copies.stores[0], "https://example.com/next", 0);
    copies.stores[0].with_store(|s| s.archive_group(&[page]))?;
    copies.stores[0].with_store(|s| s.seal_site(SITE))?;
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?.len(), 2);
    copies.note(&[0]);
    copies.peers[0].router.shutdown().await?;
    for (bytes, unheld) in [(1, true), (1 << 30, false)] {
        for peer in &copies.peers[1..3] {
            super::ends::room(peer, bytes)?;
        }
        for _ in 0..2 {
            indexer.keep.catch_up(indexer, SITE, None).await;
        }
        assert_eq!(indexer.keep.lacking().contains(SITE), unheld);
        if unheld {
            let mut board = copies.board.clone();
            let own = indexer.endpoint.id().to_string();
            board.retain(|offer| offer.id == own);
            indexer.keep.refresh(board);
            indexer.keep.repair(indexer, SITE).await;
            assert!(!indexer.keep.lacking().contains(SITE));
            copies.note(&[0]);
        }
    }
    assert_eq!(copies.stores[1].with_store(|s| s.verify())?, 2);
    Ok(())
}

#[tokio::test]
async fn a_good_file_is_welcome_whoever_brings_it() -> Result<()> {
    let copies = Copies::new(1).await?;
    let indexer = &copies.peers[5].service;
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    let used = [0, 1, 2].map(|at| copies.peers[at].service.used());
    for at in 0..3 {
        fs::write(copies.path(at), b"damaged")?;
    }
    for at in 0..3 {
        copies.check(at).await?;
        copies.peers[at].service.mend_damaged().await;
        assert_eq!(copies.health(at), [1, 0, 1]);
    }
    indexer.keep.catch_up(indexer, SITE, None).await;
    for at in [0, 1, 2] {
        let service = &copies.peers[at].service;
        service.keep.repair(service, SITE).await;
        service.mend_damaged().await;
        assert_eq!(fs::read(copies.path(at))?, copies.good[0], "{at}");
        assert_eq!(copies.health(at), [1, 1, 0], "{at}");
        assert_eq!(
            service.used(),
            used[at] + copies.good[0].len() as u64 - 7,
            "{at}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_full_read_decides_whether_a_chunk_is_damaged() -> Result<()> {
    let copies = Copies::new(1).await?;
    let service = &copies.peers[1].service;
    service.keep.refresh(offers(&[service.endpoint.id()]));
    let path = copies.path(1);
    let away = path.with_extension("away");
    fs::rename(&path, &away)?;
    service.chunks.replace(Chunks::default());
    service.note_damage(copies.files[0], None);
    service.mend_damaged().await;
    assert_eq!(copies.health(1), [1, 0, 1]);
    fs::rename(&away, &path)?;
    let read_again = async || {
        for _ in 0..2 {
            service.check_next().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    read_again().await?;
    service.mend_damaged().await;
    assert_eq!(copies.health(1), [1, 1, 0]);
    service.note_damage(
        copies.files[0],
        crate::running_peer::disk::Stamp::read(&path).ok(),
    );
    assert!(copies.stores[1].with_store(|s| s.damaged(SITE)));
    read_again().await?;
    assert!(!copies.stores[1].with_store(|s| s.damaged(SITE)));
    fs::remove_file(&path)?;
    assert_eq!(copies.stores[1].with_store(|s| s.sealed_chunks(SITE))?, []);
    assert!(copies.stores[1].with_store(|s| s.damaged(SITE)));
    fs::write(&path, [])?;
    service.check_next().await?;
    assert!(service.check_next().await? >= Duration::from_millis(100));
    assert!(copies.stores[1].with_store(|s| s.damaged(SITE)));
    Ok(())
}

#[tokio::test]
async fn a_missing_chunk_is_forgotten_when_its_source_no_longer_keeps_it() -> Result<()> {
    let copies = Copies::new(1).await?;
    let (first, indexer) = (&copies.peers[0], &copies.peers[5].service);
    let lacks = || indexer.keep.lacking().contains(SITE);
    super::ends::room(&copies.peers[5], 1)?;
    assert!(indexer.follow(SITE, first.id(), false).await.is_err());
    assert!(lacks());
    super::ends::room(&copies.peers[5], 1 << 30)?;
    for at in 0..3 {
        copies.damage(at)?;
        copies.check(at).await?;
        let _ = indexer.follow(SITE, copies.peers[at].id(), false).await;
    }
    assert!(lacks());
    for at in 0..3 {
        assert!(lacks());
        let good = first.dir.path().join("good");
        fs::write(&good, &copies.good[0])?;
        copies.stores[at].with_store(|s| {
            s.mend(&copies.path(at), &good)?;
            let files = s.sealed_chunks(SITE)?;
            s.let_go(SITE, &files)
        })?;
        indexer.follow(SITE, copies.peers[at].id(), false).await?;
    }
    assert!(!lacks());
    Ok(())
}

#[tokio::test]
async fn a_missing_chunk_is_forgotten_when_its_source_has_nothing_left_for_others() -> Result<()> {
    let copies = Copies::new(1).await?;
    let (first, indexer) = (&copies.peers[0], &copies.peers[5].service);
    super::ends::room(&copies.peers[5], 1)?;
    assert!(indexer.follow(SITE, first.id(), false).await.is_err());
    for store in &copies.stores[1..3] {
        let files = store.with_store(|s| s.sealed_chunks(SITE))?;
        store.with_store(|s| s.let_go(SITE, &files))?;
    }
    first.router.shutdown().await?;
    for displaced in [true, false] {
        let mut board = copies.board.clone();
        let source = board.iter_mut().find(|p| p.id == first.id().to_string());
        let source = source.unwrap();
        (source.storage, source.displaced) = (0, displaced);
        indexer.keep.refresh(board);
        assert!(!indexer.keep.archivers(SITE).contains(&first.id()));
        if indexer
            .keep
            .archivers(SITE)
            .contains(&indexer.endpoint.id())
        {
            indexer.keep.repair(indexer, SITE).await;
        } else {
            indexer.keep.catch_up(indexer, SITE, None).await;
        }
        assert_eq!(indexer.keep.lacking().contains(SITE), displaced);
    }
    Ok(())
}

#[tokio::test]
async fn copies_are_asked_about_only_after_the_last_reader_has_finished() -> Result<()> {
    let copies = Copies::new(1).await?;
    let files = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
    let (displaced, archive) = (&copies.peers[6].service, &copies.stores[6]);
    archive.with_store(|s| s.receive_sealed(SITE, files[0], &copies.good[0]))?;
    let (indexer, input) = (&copies.peers[5].service, &copies.stores[5]);
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    owc_store::build_missing_rows(copies.peers[5].dir.path(), &Default::default())?;
    let readers = [archive, input].map(|store| store.readers().enter());
    let confirmed = async {
        for peer in &copies.peers[..3] {
            let confirmed = displaced
                .keep
                .confirm(displaced, SITE, peer.id(), files.clone());
            confirmed.await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let damaged = async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        for at in 0..3 {
            copies.damage(at)?;
        }
        drop(readers);
        Ok::<_, anyhow::Error>(())
    };
    let dropped = indexer.keep.cleanup_index(indexer, SITE.into());
    tokio::try_join!(confirmed, dropped, damaged)?;
    for store in [archive, input] {
        assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn an_archiver_lets_go_when_the_one_failed_copy_is_confirmed_again() -> Result<()> {
    let copies = Copies::new(1).await?;
    let files = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
    let (displaced, store) = (&copies.peers[6].service, &copies.stores[6]);
    store.with_store(|s| s.receive_sealed(SITE, files[0], &copies.good[0]))?;
    copies.damage(1)?;
    let confirm = async |at: usize| {
        let id = copies.peers[at].id();
        displaced
            .keep
            .confirm(displaced, SITE, id, files.clone())
            .await
    };
    for at in 0..3 {
        confirm(at).await?;
    }
    assert!(store.with_store(|s| s.has_site(SITE)));
    copies.peers[1].service.mend_damaged().await;
    confirm(1).await?;
    assert!(!store.with_store(|s| s.has_site(SITE)));
    Ok(())
}

#[tokio::test]
async fn an_indexer_that_misses_a_chunk_asks_a_later_indexer_too() -> Result<()> {
    let copies = Copies::new(1).await?;
    let from = copies.peers[0].id();
    copies.peers[3].service.follow(SITE, from, false).await?;
    let page = prepare_capture(&copies.stores[0], "https://example.com/next", 0);
    copies.stores[0].with_store(|s| s.archive_group(&[page]))?;
    copies.stores[0].with_store(|s| s.seal_site(SITE))?;
    copies.peers[5].service.follow(SITE, from, false).await?;
    let indexer = &copies.peers[4].service;
    super::ends::room(&copies.peers[4], 1)?;
    assert!(indexer.follow(SITE, from, false).await.is_err());
    super::ends::room(&copies.peers[4], 1 << 30)?;
    for archiver in &copies.peers[..3] {
        archiver.router.shutdown().await?;
    }
    indexer.keep.catch_up(indexer, SITE, None).await;
    let known = copies.stores[4].with_store(|s| s.known_inputs(SITE))?;
    assert_eq!(known.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_segment_with_very_many_chunks_is_still_copied() -> Result<()> {
    for many in [0, 1] {
        let copies = Copies::new(1).await?;
        let page = prepare_capture(&copies.stores[0], "https://example.com/next", 0);
        copies.stores[0].with_store(|s| s.archive_group(&[page]))?;
        copies.stores[0].with_store(|s| s.seal_site(SITE))?;
        let dir = copies.peers[many].dir.path();
        let mut sites = fs::read_dir(dir.join("locations/pieces"))?;
        let site = sites.next().unwrap()?.path();
        assert!(sites.next().is_none());
        let day = copies.path(many).parent().unwrap().to_owned();
        let id = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?[0].id;
        for n in 1..=11_000 {
            let hash = Hash::new(n.to_string());
            fs::write(site.join(format!("{}-{hash}", id + 1000 + n)), [])?;
            if many == 1 {
                fs::write(day.join(format!("{hash}.warc.gz")), "x")?;
            }
        }
        let (service, store) = (&copies.peers[1].service, &copies.stores[1]);
        let _ = service.follow(SITE, copies.peers[0].id(), false).await;
        let wanted = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
        let held = store.with_store(|s| s.archived_hashes(SITE))?;
        assert!(
            wanted.iter().all(|file| held.contains(&file.hash)),
            "{many}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_peer_that_answers_questions_all_the_time_still_lets_go() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let copies = Copies::new(1).await?;
    let files = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
    let (displaced, archive) = (&copies.peers[6].service, &copies.stores[6]);
    archive.with_store(|s| s.receive_sealed(SITE, files[0], &copies.good[0]))?;
    let (indexer, input) = (&copies.peers[5].service, &copies.stores[5]);
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    owc_store::build_missing_rows(copies.peers[5].dir.path(), &Default::default())?;
    for service in [displaced, indexer] {
        service.requests.delay_ms.store(150, Ordering::Relaxed);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let questions = [archive, input].map(|store| {
        let (readers, stop) = (store.readers().clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let question = readers.enter();
                std::thread::sleep(Duration::from_millis(100));
                drop(question);
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    });
    let work = async {
        for peer in &copies.peers[..3] {
            let confirmed = displaced
                .keep
                .confirm(displaced, SITE, peer.id(), files.clone());
            confirmed.await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let dropped = indexer.keep.cleanup_index(indexer, SITE.into());
    let done = timeout(Duration::from_secs(5), async {
        tokio::join!(work, dropped)
    })
    .await;
    stop.store(true, Ordering::Relaxed);
    questions
        .into_iter()
        .for_each(|thread| thread.join().unwrap());
    let (confirmed, dropped) = done?;
    confirmed?;
    dropped?;
    for store in [archive, input] {
        assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?, []);
    }
    Ok(())
}

fn claim(peer: &Peer, everything: bool) {
    let claims = &peer.service.claims_everything;
    claims.store(everything, std::sync::atomic::Ordering::Relaxed);
}

#[tokio::test]
async fn an_archiver_keeps_its_copy_until_every_claimed_copy_is_proven() -> Result<()> {
    let copies = Copies::new(1).await?;
    let files = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?;
    let displaced = &copies.peers[6].service;
    let store = &copies.stores[6];
    store.with_store(|s| s.receive_sealed(SITE, files[0], &copies.good[0]))?;
    let confirm = async || {
        for peer in &copies.peers[..3] {
            let confirmed = displaced
                .keep
                .confirm(displaced, SITE, peer.id(), files.clone());
            confirmed.await?;
        }
        Ok::<_, anyhow::Error>(store.with_store(|s| s.has_site(SITE)))
    };
    claim(&copies.peers[1], true);
    copies.damage(1)?;
    assert!(confirm().await?);
    fs::remove_file(copies.path(1))?;
    assert!(confirm().await?);
    fs::write(copies.path(1), &copies.good[0])?;
    claim(&copies.peers[1], false);
    assert!(!confirm().await?);
    Ok(())
}

#[tokio::test]
async fn an_indexer_keeps_its_input_when_a_second_copy_is_only_claimed() -> Result<()> {
    let copies = Copies::new(1).await?;
    let (indexer, store) = (&copies.peers[5].service, &copies.stores[5]);
    indexer.follow(SITE, copies.peers[0].id(), false).await?;
    owc_store::build_missing_rows(copies.peers[5].dir.path(), &Default::default())?;
    for at in 1..3 {
        claim(&copies.peers[at], true);
        fs::remove_file(copies.path(at))?;
    }
    indexer.keep.cleanup_index(indexer, SITE.into()).await?;
    assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?.len(), 1);
    fs::write(copies.path(2), &copies.good[0])?;
    indexer.keep.cleanup_index(indexer, SITE.into()).await?;
    assert_eq!(store.with_store(|s| s.sealed_chunks(SITE))?, []);
    Ok(())
}

#[tokio::test]
async fn a_peer_is_not_deleted_while_its_pages_are_only_claimed_elsewhere() -> Result<()> {
    use owc_control::fleet::{HandoverRequest::Delete, Reply as Decision};
    let copies = Copies::new(1).await?;
    let good = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?[0];
    let peer = &copies.peers[6].service;
    copies.stores[6].with_store(|s| s.receive_sealed(SITE, good, &copies.good[0]))?;
    for at in 0..3 {
        claim(&copies.peers[at], true);
        copies.damage(at)?;
    }
    let mut leaving = peer.leave(peer.endpoint.id()).await.unwrap();
    let mut board = copies.board.clone();
    board.retain(|offer| offer.id != peer.endpoint.id().to_string());
    for other in &copies.peers {
        other.service.keep.refresh(board.clone());
    }
    let decision = leaving.request(Delete).await;
    assert!(matches!(decision, Decision::Unconfirmed(h) if h.without_copy == 1));
    let marker = copies.peers[6].dir.path().join(crate::network::DELETING);
    assert!(!marker.exists());
    copies.damage(6)?;
    fs::write(copies.path(2), &copies.good[0])?;
    let decision = leaving.request(Delete).await;
    assert!(matches!(decision, Decision::Deleting(h, _) if h.one_copy == 1));
    assert!(marker.exists());
    Ok(())
}

#[tokio::test]
async fn nobody_gets_a_chunk_from_a_peer_that_is_asking_for_its_proof() -> Result<()> {
    let copies = Copies::new(1).await?;
    let [asking, other] = [0, 6].map(|at| &copies.peers[at]);
    let file = copies.stores[0].with_store(|s| s.sealed_chunks(SITE))?[0];
    let chunk = chunk(file);
    let fetched = tempfile::NamedTempFile::new()?;
    let proving = asking.service.pauses.pause(file.id);
    let mut fetch = std::pin::pin!(
        other
            .service
            .fetch_chunk(asking.id(), SITE, chunk, &fetched)
    );
    let early = timeout(Duration::from_millis(500), &mut fetch).await;
    assert!(early.is_err() && fs::read(fetched.path())?.is_empty());
    let wanted = vec![(SITE.to_owned(), vec![chunk.hash])];
    let mut relayed = std::pin::pin!(other.service.proven(asking.id(), wanted.clone()));
    let early = timeout(Duration::from_millis(500), &mut relayed).await;
    assert!(early.is_err());
    drop(proving);
    fetch.await?;
    assert_eq!(fs::read(fetched.path())?, copies.good[0]);
    assert_eq!(relayed.await?, wanted);
    Ok(())
}

#[tokio::test]
async fn a_proof_checks_more_than_the_end_of_a_chunk() -> Result<()> {
    for (size, end) in [
        (8 << 10, 1 << 10),
        (100 << 10, 1 << 10),
        (1 << 20, 32 << 10),
    ] {
        let copies = Copies::new(1).await?;
        let file = long_chunk(&copies.stores[0], size)?;
        assert!(file.end > size as u64 / 2 && (size > 100 << 10 || file.end <= 80 << 10));
        let long = chunk(file);
        let [holder, asking] = [0, 6].map(|at| &copies.peers[at]);
        let wanted = vec![(SITE.to_owned(), vec![long.hash])];
        let prove = || asking.service.proven(holder.id(), wanted.clone());
        assert_eq!(prove().await?, wanted);
        let session = Session::Prove(wanted.clone());
        let address = asking.service.address(holder.id()).await;
        let (conn, _rx) = asking.service.begin(address, &session).await?;
        let checked = check_pieces(&conn, long.hash).await?;
        assert!(
            checked > 64 << 10 || checked == file.end,
            "{checked} of {}",
            file.end
        );
        let path = long.path(holder.dir.path());
        let mut bytes = fs::read(&path)?;
        let kept = bytes.len() - end;
        bytes[..kept].fill(0);
        fs::write(&path, bytes)?;
        holder
            .service
            .note_read(long, crate::running_peer::disk::Stamp::read(&path)?);
        assert_eq!(prove().await?, [(SITE.to_owned(), vec![])]);
    }
    Ok(())
}

#[tokio::test]
async fn a_proof_pauses_a_transfer_and_does_not_wait_for_it() -> Result<()> {
    use futures::StreamExt;
    use iroh_blobs::get::request::{GetBlobItem, get_blob};
    let copies = Copies::new(1).await?;
    let file = long_chunk(&copies.stores[0], 8 << 20)?;
    assert!(file.end > 4 << 20);
    let [asking, holder, slow] = [0, 1, 6].map(|at| &copies.peers[at]);
    holder.service.follow(SITE, asking.id(), false).await?;
    let hash = chunk(file).hash;
    let session = Session::Chunk(SITE.to_owned(), hash);
    let address = slow.service.address(asking.id()).await;
    let (conn, _rx) = slow.service.begin(address, &session).await?;
    let mut transfer = get_blob(conn, hash);
    transfer.next().await;
    let wanted = vec![(SITE.to_owned(), vec![hash])];
    let proof = asking.service.proven(holder.id(), wanted.clone());
    assert_eq!(timeout(Duration::from_secs(5), proof).await??, wanted);
    let pause = asking.service.pauses.pause(file.id);
    let mut rest = std::pin::pin!(async {
        loop {
            match transfer.next().await {
                Some(GetBlobItem::Item(_)) => (),
                Some(GetBlobItem::Done(stats)) => break Some(stats.payload_bytes_read),
                _ => break None,
            }
        }
    });
    let early = timeout(Duration::from_secs(1), &mut rest).await;
    assert!(early.is_err());
    drop(pause);
    assert_eq!(rest.await, Some(file.end));
    Ok(())
}

fn long_chunk(store: &CrawlStore, size: usize) -> Result<owc_store::ArchiveChunk> {
    let body: String = (0..size)
        .map(|_| char::from(rand::random_range(b'a'..=b'z')))
        .collect();
    let mut record = CaptureRecord::new("https://example.com/long", 9, "terms");
    record.http_status = Some(200);
    record.format = Some("html".into());
    let page = store.with_store(|s| s.prepare(record, Some(body.as_bytes()), None))?;
    store.with_store(|s| s.archive_group(&[page]))?;
    store.with_store(|s| s.seal_site(SITE))?;
    let files = store.with_store(|s| s.sealed_chunks(SITE))?;
    Ok(files.into_iter().max_by_key(|file| file.end).unwrap())
}
