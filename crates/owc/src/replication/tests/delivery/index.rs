use super::super::sealed::distributed::{collect, start};
use super::*;
use owc_ranking::Offer;
use std::sync::atomic::Ordering;

const SITE: &str = "example.com";
const SQL: &str = "SELECT d.text,t.text FROM captures c JOIN dom d USING(capture_id) JOIN documents t USING(capture_id) WHERE c.site='example.com' AND d.name='h2'";

struct Node {
    task: Task,
    _rows: RowsBuilder,
    store: Arc<CrawlStore>,
    peer: Peer,
}

struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Node {
    fn new(peer: Peer, board: &[Offer<String>]) -> Result<Self> {
        let service = peer.service.clone();
        service.keep.refresh(board.to_vec());
        let store = peer.attach()?;
        let rows = RowsBuilder::start_with(
            peer.dir.path().into(),
            parse_program::parse_program(Default::default()),
            store.readers().clone(),
            service.rows_policy(),
            |e| panic!("{e}"),
        );
        store.with_store(|s| s.tell_when_changed(rows.waker()));
        let task = tokio::spawn(async move { service.run().await });
        Ok(Self {
            task: Task(task),
            _rows: rows,
            store,
            peer,
        })
    }

    fn id(&self) -> EndpointId {
        self.peer.id()
    }

    fn seal(&self) -> Result<()> {
        self.store.with_store(|s| s.seal_site(SITE))?;
        self.peer.service.archive_sealed(Some(SITE));
        Ok(())
    }

    async fn indexed(&self, count: u64) -> Result<()> {
        ready(&self.peer.service, count).await?;
        ends::wait_for(&self.store, |s| {
            s.open_archive(SITE).is_none()
                && s.sealed_archives(SITE).unwrap().is_empty()
                && s.known_inputs(SITE).unwrap().len() == count as usize
        })
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "{}: {e}, open {:?}, sealed {:?}",
                self.id(),
                self.store.with_store(|s| s.open_archive(SITE)),
                self.store.with_store(|s| s.sealed_archives(SITE))
            )
        })
    }

    async fn report(&self) -> Result<owc_control::DoctorReport> {
        crate::doctor::examine(
            self.id().to_string(),
            self.store.clone(),
            self.peer.service.clone(),
            self.store.readers().clone(),
            Arc::new(tokio::sync::Mutex::new(())).lock_owned().await,
        )
        .await
        .map_err(anyhow::Error::msg)
    }

    async fn doctor(&self, archive: bool, index: bool) -> Result<()> {
        let report = self.report().await?;
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.sealed.len(), usize::from(archive));
        assert_eq!(report.sql_parts, u64::from(index));
        assert_eq!(self.peer.dir.path().join("index/parsed").exists(), index);
        Ok(())
    }

    async fn query(&self, holder: EndpointId, n: usize) -> Result<()> {
        let run = start(&self.peer, SQL).await?;
        assert!(
            run.status.to_string().contains(&holder.to_string()),
            "{}",
            run.status
        );
        let (rows, _) = collect(run).await?;
        assert_eq!(
            rows,
            vec![
                vec![
                    Value::Text("Cancellation".into()),
                    Value::Text("<h2>Cancellation</h2>".into())
                ];
                n
            ]
        );
        let run = start(&self.peer, "SELECT count(*) FROM captures").await?;
        assert_eq!(collect(run).await?.0, [vec![Value::Integer(n as i64)]]);
        Ok(())
    }
}

async fn separate(
    network: &Network,
    lookup: &MemoryLookup,
) -> Result<(Vec<Node>, Vec<Offer<String>>)> {
    let (peers, board) = ranked_peers(network, lookup).await?;
    Ok((
        peers
            .into_iter()
            .map(|p| Node::new(p, &board))
            .collect::<Result<_>>()?,
        board,
    ))
}

async fn ranked_peers(
    network: &Network,
    lookup: &MemoryLookup,
) -> Result<(Vec<Peer>, Vec<Offer<String>>)> {
    let mut peers = vec![];
    for i in 1..=9 {
        peers.push(
            Peer::open(
                network,
                lookup,
                tempfile::tempdir()?,
                SecretKey::from_bytes(&[i; 32]),
            )
            .await,
        );
    }
    let mut board = offers(&peers.iter().map(Peer::id).collect::<Vec<_>>());
    for (i, p) in board.iter_mut().enumerate() {
        match i {
            0..3 => {
                p.storage = 1 << 55;
                p.cpu_millicores = 0;
            }
            3..6 => p.storage = 1 << 35,
            _ => {
                p.storage = 0;
                p.cpu_millicores = 1 << 30;
                p.memory_bytes = 1 << 55;
            }
        }
    }
    let keep = &peers[0].service.keep;
    keep.refresh(board.clone());
    let mut order = keep.archive_holders(SITE);
    order.extend(keep.index_holders(SITE));
    order.extend(keep.dispatch_holders(SITE));
    assert_eq!(
        order
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        9
    );
    assert!(order[6..].contains(&keep.fetch_ranking(TERMS.as_bytes())[0]));
    peers.sort_by_key(|p| order.iter().position(|&id| id == p.id()).unwrap());
    Ok((peers, board))
}

#[tokio::test]
async fn sealed_index_chain_uses_archives_only_after_earlier_indexes_fail() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (peers, board) = ranked_peers(&network, &lookup).await?;
    let mut stores = Vec::new();
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
        stores.push(peer.attach()?);
        peer.service.select_archive(SITE)?;
    }
    let [a, _, _, i, j, k, ..] = peers.as_slice() else {
        unreachable!()
    };
    let seal = |at| -> Result<()> {
        let capture = prepare_capture(&stores[0], TERMS, at);
        stores[0].with_store(|s| s.archive_group(&[capture]))?;
        stores[0].with_store(|s| s.seal_site(SITE))?;
        Ok(())
    };
    let sources = |p: &Peer| std::mem::take(&mut *p.service.keep.followed.lock().unwrap());
    seal(1)?;
    for only in [None, Some(j.id()), Some(k.id())] {
        a.service
            .keep
            .index_reconcile(&a.service, SITE, only, false)
            .await;
    }
    assert_eq!(sources(i), [a.id()]);
    assert!(sources(j).is_empty() && sources(k).is_empty());
    for p in [i, j] {
        p.service
            .keep
            .tell_index(&p.service, SITE, false, None)
            .await;
    }
    assert_eq!(sources(j), [i.id()]);
    assert_eq!(sources(k), [j.id()]);
    for p in [i, j, k] {
        p.service
            .keep
            .index_reconcile(&p.service, SITE, None, false)
            .await;
    }
    assert_eq!(sources(i), [a.id()]);
    assert_eq!(sources(j), [i.id()]);
    assert_eq!(sources(k), [i.id()]);
    i.service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    seal(2)?;
    a.service
        .keep
        .index_reconcile(&a.service, SITE, None, false)
        .await;
    assert_eq!(sources(j), [a.id()]);
    assert!(sources(k).is_empty());
    k.service
        .keep
        .index_reconcile(&k.service, SITE, None, false)
        .await;
    assert_eq!(sources(k), [i.id(), j.id()]);
    assert_eq!(stores[5].with_store(|s| s.known_inputs(SITE))?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doctor_reports_an_index_promoted_before_its_archive_is_restored() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, _) = separate(&network, &lookup).await?;
    let [a, _, _, i, ..] = nodes.as_slice() else {
        unreachable!()
    };
    let capture = prepare_capture(&a.store, TERMS, 1);
    a.peer.service.deliver_capture(&capture).await?;
    a.seal()?;
    i.indexed(1).await?;
    i.doctor(false, true).await?;
    i.peer.service.keep.refresh(offers(&[i.id()]));
    i.store.with_store(|s| s.select_storage(SITE, true))?;
    let report = i.report().await?;
    assert_eq!(report.sql_parts, 1);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.what.starts_with("captures of") && p.detail.contains("missing archive")),
        "{:?}",
        report.problems
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_indexes_build_tables_and_keep_query_inputs_after_forwarding() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let [a, _, _, i, j, k, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    let gate = j
        .peer
        .service
        .live_bytes
        .clone()
        .acquire_many_owned(LIVE_BYTES as u32)
        .await?;
    d.peer.service.route_dispatch(unfinished_want()).await?;
    let capture = prepare_capture(&d.store, TERMS, 11);
    assert_eq!(d.peer.service.deliver_capture(&capture).await?, a.id());
    let file = a.store.with_store(|s| s.open_archive(SITE)).unwrap();
    ends::wait_for(&i.store, |s| s.open_archive(SITE) == Some(file)).await?;
    ready(&i.peer.service, 1).await?;
    assert!(!k.store.with_store(|s| s.has_site(SITE)));
    a.seal()?;
    ends::wait_for(&i.store, |s| s.sealed_archives(SITE).unwrap() == [file]).await?;
    assert!(!j.store.with_store(|s| s.has_site(SITE)));
    drop(gate);
    for node in &nodes[3..6] {
        node.indexed(1).await?;
    }
    for (rank, node) in nodes.iter().enumerate() {
        node.doctor(rank < 3, (3..6).contains(&rank)).await?;
    }
    d.query(i.id(), 1).await?;
    let status = d.peer.service.want_status("example.com/news").await?;
    assert!(
        status.contains("0 awaiting indexing")
            && status.contains("captures on 3 of 3 holders")
            && status.contains("3 of 3 index holders answered"),
        "{status}"
    );
    let reader = i.store.readers().enter();
    let mut changed = board.clone();
    changed
        .iter_mut()
        .find(|o| o.id == i.id().to_string())
        .unwrap()
        .storage = 0;
    i.peer.service.keep.refresh(changed);
    assert!(!i.peer.service.keep.index_holders(SITE).contains(&i.id()));
    assert!(i.store.with_store(|s| s.indexed(SITE)));
    drop(reader);
    ends::wait_for(&i.store, |s| !s.has_site(SITE) && !s.indexed(SITE)).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_archive_and_index_take_over_and_a_returning_index_catches_up() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let mut nodes = nodes;
    let i = nodes.remove(3);
    let [a, b, _, j, k, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    for node in [a, j] {
        node.peer
            .service
            .requests
            .other_version
            .store(true, Ordering::Relaxed);
    }
    let capture = prepare_capture(&d.store, TERMS, 1);
    assert_eq!(d.peer.service.deliver_capture(&capture).await?, b.id());
    for node in [&i, k] {
        ready(&node.peer.service, 1).await?;
    }
    b.seal()?;
    for node in [&i, k] {
        node.indexed(1).await?;
    }
    j.peer
        .service
        .requests
        .other_version
        .store(false, Ordering::Relaxed);
    b.peer.service.keep.reconnected();
    j.indexed(1).await?;
    let Node {
        task,
        _rows,
        store,
        peer,
    } = i;
    task.0.abort();
    peer.router.shutdown().await?;
    drop((task, _rows, store));
    d.query(j.id(), 1).await?;
    let next = prepare_capture(&d.store, TERMS, 2);
    assert_eq!(d.peer.service.deliver_capture(&next).await?, b.id());
    b.seal()?;
    j.indexed(2).await?;
    let returning = Peer::open(
        &network,
        &lookup,
        peer.dir,
        peer.service.endpoint.secret_key().clone(),
    )
    .await;
    let i = Node::new(returning, &board)?;
    i.indexed(2).await?;
    d.query(i.id(), 2).await?;
    Ok(())
}

#[tokio::test]
async fn a_lone_holder_keeps_both_copies_and_answers_from_its_tables() -> Result<()> {
    let peer = Peer::new(&Network::new(None).unwrap(), &MemoryLookup::new()).await;
    let board = offers(&[peer.id()]);
    let node = Node::new(peer, &board)?;
    let capture = prepare_capture(&node.store, TERMS, 1);
    node.peer.service.deliver_capture(&capture).await?;
    node.seal()?;
    ready(&node.peer.service, 1).await?;
    node.query(node.id(), 1).await?;
    node.doctor(true, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_capture_on_overlapping_holders_is_indexed_once() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&network, &lookup).await;
    let b = Peer::new(&network, &lookup).await;
    let board = offers(&[a.id(), b.id()]);
    let a = Node::new(a, &board)?;
    let b = Node::new(b, &board)?;
    let capture = prepare_capture(&b.store, TERMS, 1);
    for _ in 0..2 {
        assert_eq!(b.peer.service.deliver_capture(&capture).await?, a.id());
    }
    a.seal()?;
    for node in [&a, &b] {
        ends::wait_for(&node.store, |s| s.sealed_archives(SITE).unwrap().len() == 1).await?;
        assert_eq!(node.store.with_store(|s| s.verify())?, 1);
        ready(&node.peer.service, 1).await?;
        node.doctor(true, true).await?;
    }
    b.query(a.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn losing_archive_rank_preserves_the_index_after_all_archives_confirm() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, board) = separate(&network, &lookup).await?;
    let i = &nodes[3];
    i.peer.service.keep.refresh(offers(&[i.id()]));
    let capture = prepare_capture(&i.store, TERMS, 1);
    i.peer.service.deliver_capture(&capture).await?;
    i.seal()?;
    ready(&i.peer.service, 1).await?;
    let files = i.store.with_store(|s| s.sealed_archives(SITE))?;
    assert_eq!(files.len(), 1);
    let reader = i.store.readers().enter();
    i.peer.service.keep.refresh(board);
    for archive in &nodes[..3] {
        ends::wait_for(&archive.store, |s| {
            s.sealed_archives(SITE).unwrap() == files
        })
        .await?;
    }
    assert_eq!(i.store.with_store(|s| s.sealed_archives(SITE))?, files);
    drop(reader);
    i.indexed(1).await?;
    i.doctor(false, true).await?;
    nodes[6].query(i.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_archive_feeds_the_next_index_when_both_first_ranks_are_down() -> Result<()> {
    missing_overlap(0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_middle_archive_forwards_when_the_last_archive_is_the_missing_first_index() -> Result<()>
{
    missing_overlap(2).await
}

async fn missing_overlap(rank: usize) -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, mut board) = separate(&network, &lookup).await?;
    let a = &nodes[rank];
    let offer = board
        .iter_mut()
        .find(|o| o.id == a.id().to_string())
        .unwrap();
    offer.cpu_millicores = 1 << 20;
    offer.memory_bytes = 1 << 50;
    for node in &nodes {
        node.peer.service.keep.refresh(board.clone());
    }
    let keep = &a.peer.service.keep;
    assert_eq!(keep.archive_holders(SITE)[rank], a.id());
    let indexes = keep.index_holders(SITE);
    assert_eq!(indexes[0], a.id());
    let second = nodes.iter().find(|n| n.id() == indexes[1]).unwrap();
    assert!(!keep.archive_holders(SITE).contains(&second.id()));
    a.peer
        .service
        .requests
        .other_version
        .store(true, Ordering::Relaxed);
    let d = &nodes[6];
    let capture = prepare_capture(&d.store, TERMS, 1);
    let writer = &nodes[usize::from(rank == 0)];
    assert_eq!(d.peer.service.deliver_capture(&capture).await?, writer.id());
    ready(&second.peer.service, 1).await?;
    writer.seal()?;
    second.indexed(1).await?;
    d.query(second.id(), 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_index_promoted_mid_file_recovers_the_earlier_archives() -> Result<()> {
    let network = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let (nodes, mut board) = separate(&network, &lookup).await?;
    let [a, _, _, i, _, _, d, _, _] = nodes.as_slice() else {
        unreachable!()
    };
    for n in 1..=2 {
        let capture = prepare_capture(&d.store, TERMS, n);
        d.peer.service.deliver_capture(&capture).await?;
        a.seal()?;
        i.indexed(n as u64).await?;
    }
    let capture = prepare_capture(&d.store, TERMS, 3);
    d.peer.service.deliver_capture(&capture).await?;
    ready(&i.peer.service, 3).await?;
    board.retain(|p| p.id != nodes[1].id().to_string());
    board
        .iter_mut()
        .find(|p| p.id == i.id().to_string())
        .unwrap()
        .storage = 1 << 47;
    for n in &nodes {
        n.peer.service.keep.refresh(board.clone());
    }
    assert_eq!(i.peer.service.keep.archive_holders(SITE)[2], i.id());
    a.seal()?;
    let capture = prepare_capture(&d.store, TERMS, 4);
    d.peer.service.deliver_capture(&capture).await?;
    a.seal()?;
    let files = a.store.with_store(|s| s.sealed_archives(SITE))?;
    ends::wait_for(&i.store, |s| s.sealed_archives(SITE).unwrap() == files).await?;
    ready(&i.peer.service, 4).await?;
    assert_eq!(i.store.with_store(|s| s.verify())?, 4);
    Ok(())
}
