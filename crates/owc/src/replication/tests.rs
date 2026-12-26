mod collection;
mod delivery;
mod fleet_management;
mod requests;
mod sealed;
mod segments;
mod split;

use super::*;
use iroh::{
    EndpointAddr, SecretKey, address_lookup::memory::MemoryLookup, endpoint::presets,
    protocol::Router,
};
use std::{fs, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::time::timeout;

struct Peer {
    service: Arc<Replication>,
    router: Router,
    dir: TempDir,
}

fn post_to(peer: &Peer, reader: &Peer) -> Result<()> {
    peer.service.post_for_test();
    share_report(peer, reader)
}

fn share_report(peer: &Peer, reader: &Peer) -> Result<()> {
    reader
        .service
        .fleets
        .admit(peer.id(), peer.service.fleets.own)?;
    reader
        .service
        .neighbours
        .lock()
        .unwrap()
        .connected(peer.id());
    reader
        .service
        .receive_peer_report(peer.id(), &peer.service.own_peer_report().unwrap())
}

async fn with_board(
    peer: Peer,
    board: &[EndpointId],
    network: &Network,
    lookup: &MemoryLookup,
) -> Result<Peer> {
    let peer = peer.restart(network, lookup).await;
    peer.service.keep.refresh(offers(board));
    Ok(peer)
}

fn offers(board: &[EndpointId]) -> Vec<owc_ranking::Offer<String>> {
    board
        .iter()
        .map(|id| owc_ranking::Offer {
            holds_archive: None,
            holds_index: None,
            not_ready: Vec::new(),
            reliability_step: None,
            total_step: None,
            no_answer: false,
            data_centre: false,
            displaced: false,
            connection: None,
            slow_disk: false,
            id: id.to_string(),
            fleet: id.to_string(),
            cpu_millicores: 1000,
            memory_bytes: 2 << 30,
            renders_pages: true,
            storage: if Some(id) == board.first() {
                1 << 55
            } else {
                1
            },
        })
        .collect()
}

#[test]
fn different_weights_of_peers_outside_a_question_are_noticed() {
    let ids = [1, 2, 3, 4].map(|n| iroh::SecretKey::from_bytes(&[n; 32]).public());
    let board = |total| {
        let mut board = offers(&ids);
        for (offer, step) in board.iter_mut().zip([3, 3, 3, 1]) {
            offer.storage = 1 << 40;
            offer.reliability_step = Some(step);
            offer.holds_index = Some(offer.id == ids[3].to_string());
        }
        board[0].total_step = total;
        let keep = keep::Keep::new();
        keep.refresh(board);
        keep.board()
    };
    let (asker, holder) = (board(Some(240)), board(None));
    let (asked, expected) = asker.peers_for_everything();
    assert_eq!((asked.len(), expected), (1, 1));
    let question = asker.question(&asked);
    assert!(asker.same_indexers(&question));
    assert!(!holder.same_indexers(&question));
}

#[test]
fn a_change_to_who_answers_does_not_restart_copying_or_dispatch() {
    let keep = keep::Keep::new();
    let mut board = offers(&[1, 2].map(|n| iroh::SecretKey::from_bytes(&[n; 32]).public()));
    board[0].holds_index = Some(true);
    board[1].holds_index = Some(false);
    keep.refresh(board.clone());
    let changes = keep.board_view();
    assert_eq!(changes.borrow().peers_for_everything().1, 1);
    board[1].holds_index = Some(true);
    board[1].holds_archive = Some(true);
    keep.refresh(board.clone());
    assert_eq!(changes.borrow().peers_for_everything().1, 2);
    assert!(!changes.has_changed().unwrap());
    board[0].not_ready.push(owc_ranking::Job::Index);
    keep.refresh(board.clone());
    assert!(!changes.has_changed().unwrap());
    assert_eq!(
        changes.borrow().read_indexers(b"site")[0].to_string(),
        board[1].id
    );
    let fetchers = keep.fetch_ranking(b"page");
    let first = fetchers[0].to_string();
    board
        .iter_mut()
        .find(|p| p.id == first)
        .unwrap()
        .data_centre = true;
    keep.refresh(board.clone());
    assert!(!changes.has_changed().unwrap());
    assert_eq!(keep.fetch_ranking(b"page"), [fetchers[1], fetchers[0]]);
    board[0].storage += 1;
    keep.refresh(board);
    assert!(changes.has_changed().unwrap());
}

impl Peer {
    async fn new(network: &Network, lookup: &MemoryLookup) -> Self {
        Self::open(
            network,
            lookup,
            tempfile::tempdir().unwrap(),
            SecretKey::generate(),
        )
        .await
    }

    async fn in_fleet(&self, network: &Network, lookup: &MemoryLookup) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let fleet = owc_keys::FleetSecret::load(self.dir.path())?;
        let key = owc_keys::create(dir.path(), &fleet)?;
        Ok(Self::open(network, lookup, dir, key).await)
    }

    async fn open(network: &Network, lookup: &MemoryLookup, dir: TempDir, key: SecretKey) -> Self {
        let fleets = fleet::Fleets::fixture(dir.path(), network, &key);
        let admission = fleet::Admission::default();
        let endpoint = Endpoint::builder(presets::Minimal)
            .hooks(admission.clone())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .secret_key(key)
            .address_lookup(lookup.clone())
            .bind()
            .await
            .unwrap();
        lookup.set_endpoint_info(endpoint.addr());
        let service =
            Arc::new(Replication::open(dir.path(), network, endpoint.clone(), fleets).unwrap());
        service.clock.lock().unwrap().checked(0);
        service.expire_reports();
        service.set_browser_check(owc_control::BrowserCheck {
            page: Some("http://127.0.0.1/".into()),
            ..service.browser_check()
        });
        admission.attach(&service);
        let router = Router::builder(endpoint)
            .accept(ALPN, service.clone())
            .accept(management::ALPN, management::Management(service.clone()))
            .spawn();
        Self {
            service,
            router,
            dir,
        }
    }

    fn id(&self) -> EndpointId {
        self.service.endpoint.id()
    }

    fn attach(&self) -> Result<Arc<CrawlStore>> {
        let store = Arc::new(CrawlStore::new(
            owc_store::Store::open(self.dir.path())?,
            owc_store::Readers::new(),
        ));
        self.service.writer.set(Arc::downgrade(&store)).unwrap();
        Ok(store)
    }

    async fn doctor(&self) -> Result<owc_control::DoctorReport> {
        let store = self.service.archive_writer()?;
        crate::doctor::examine(
            self.id().to_string(),
            store.clone(),
            self.service.clone(),
            store.readers().clone(),
            Arc::new(tokio::sync::Mutex::new(())).lock_owned().await,
        )
        .await
        .map_err(anyhow::Error::msg)
    }

    async fn restart(self, network: &Network, lookup: &MemoryLookup) -> Self {
        let key = self.service.endpoint.secret_key().clone();
        self.router.shutdown().await.unwrap();
        self.service.save_board(true);
        Self::open(network, lookup, self.dir, key).await
    }
}

#[tokio::test]
async fn mutual_removals_survive_replay_and_restart_and_block_both_directions() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    let observer = Peer::new(&net, &lookup).await;
    a.service
        .ask(b.id().into(), Request::CanAnswer(vec![]))
        .await?;
    let a = a.restart(&net, &lookup).await;
    a.service.fleets.remove(b.id())?;
    b.service.fleets.remove(a.id())?;
    for peer in [&a, &b, &a] {
        observer
            .service
            .fleets
            .learn(&peer.service.fleets.removals(), false)?;
    }
    let observer = observer.restart(&net, &lookup).await;
    assert_eq!(observer.service.fleets.removals().len(), 2);
    for peer in [&a, &b] {
        assert!(
            observer
                .service
                .fleets
                .admit(peer.id(), peer.service.fleets.own)
                .is_err()
        );
        assert!(
            observer
                .service
                .ask(peer.id().into(), Request::CanAnswer(vec![]))
                .await
                .is_err()
        );
        assert!(
            peer.service
                .ask(observer.id().into(), Request::CanAnswer(vec![]))
                .await
                .is_err()
        );
    }
    Ok(())
}
