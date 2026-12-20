use super::super::pieces::Action;
use super::*;

const SITE: &str = "example.com";

async fn ranked(network: &Network, lookup: &MemoryLookup) -> [Peer; 4] {
    let mut peers = [
        Peer::new(network, lookup).await,
        Peer::new(network, lookup).await,
        Peer::new(network, lookup).await,
        Peer::new(network, lookup).await,
    ];
    let board = offers(&peers.each_ref().map(Peer::id));
    for peer in &peers {
        peer.service.keep.refresh(board.clone());
    }
    let holders = peers[0].service.keep.archive_holders(SITE);
    peers.sort_by_key(|peer| holders.iter().position(|id| *id == peer.id()).unwrap_or(3));
    peers
}

async fn local(peer: &Peer) -> Result<u32> {
    peer.service
        .receive_pieces(peer.id(), SITE, Action::Read)
        .await
}

#[tokio::test]
async fn only_holders_can_raise_and_only_higher_ranks_can_copy() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    assert_eq!(other.service.piece_count(SITE).await?, 1);
    assert!(other.service.raise_piece_count(SITE, 4).await.is_err());
    for (sender, action) in [
        (&third, Action::Copy(4)),
        (&first, Action::Raise(3)),
        (&first, Action::Copy(0)),
    ] {
        assert!(
            sender
                .service
                .ask(second.id().into(), Request::Pieces(SITE.into(), action))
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
        assert_eq!(third.service.raise_piece_count(SITE, count).await?, count);
        for (peer, next) in [(&third, &first), (&first, &second), (&second, &third)] {
            assert_eq!(local(peer).await?, count);
            let traffic = peer.service.traffic.lock().unwrap();
            assert_eq!(traffic.len(), 1);
            assert_eq!(traffic[0].0, next.id());
        }
    }
    for bad in [0, 3] {
        assert!(first.service.raise_piece_count(SITE, bad).await.is_err());
    }
    assert_eq!(second.service.raise_piece_count(SITE, 2).await?, 4);
    first.router.shutdown().await?;
    assert_eq!(other.service.piece_count("example.com/3").await?, 4);
    assert_eq!(third.service.raise_piece_count(SITE, 8).await?, 8);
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
    first.service.raise_piece_count(SITE, 2).await?;
    second.router.shutdown().await?;
    assert_eq!(first.service.raise_piece_count(SITE, 4).await?, 4);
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
    assert!(first.service.raise_piece_count(SITE, 8).await.is_err());
    assert_eq!(first.service.piece_count(SITE).await?, 8);
    Ok(())
}

#[tokio::test]
async fn an_existing_piece_can_raise_the_count_and_a_new_first_holder_learns_it() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let [first, second, third, other] = ranked(&net, &lookup).await;
    let piece = (1..128)
        .map(|n| owc_ranking::piece_key(SITE, n))
        .find(|key| {
            first
                .service
                .keep
                .archive_holders(key)
                .contains(&other.id())
        })
        .unwrap();
    assert!(other.service.raise_piece_count(&piece, 256).await.is_err());
    first.service.raise_piece_count(SITE, 128).await?;
    assert_eq!(other.service.raise_piece_count(&piece, 256).await?, 256);
    first.service.raise_piece_count("small.org", 4).await?;
    let board = offers(&[other.id(), first.id(), second.id()]);
    for peer in [&first, &second, &third, &other] {
        peer.service.keep.refresh(board.clone());
    }
    assert_eq!(other.service.keep.archive_holders(SITE)[0], other.id());
    assert_eq!(local(&other).await?, 1);
    first.service.reconcile_pieces(None).await;
    assert_eq!(local(&other).await?, 256);
    assert_eq!(other.service.piece_count("small.org").await?, 4);
    Ok(())
}
