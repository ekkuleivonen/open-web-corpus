use super::*;
use crate::network::Membership;
use iroh::{RelayMode, test_utils, tls::CaTlsConfig};
use iroh_tickets::{ParseError, Ticket, endpoint::EndpointTicket};

struct Raw(Vec<u8>);

impl Ticket for Raw {
    const KIND: &'static str = "owc3";

    fn encode_bytes(&self) -> Vec<u8> {
        self.0.clone()
    }

    fn decode_bytes(bytes: &[u8]) -> Result<Self, ParseError> {
        Ok(Self(bytes.to_vec()))
    }
}

fn contents(invitation: &str) -> serde_json::Value {
    let Raw(bytes) = Raw::decode_string(invitation).unwrap();
    let message = bytes.strip_prefix(b"owc:invitation:v3:").unwrap();
    serde_json::from_slice(&message[..message.len() - 64]).unwrap()
}

#[tokio::test]
async fn an_invitation_names_other_peers_by_id_only_and_never_a_removed_one() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let inviter = peer(dir.path(), Network::new(Some("News".into())).unwrap()).await;
    inviter.running_peer.post_for_test();
    let alone = inviter.invite();
    assert!(contents(&alone)["network"].get("contacts").is_none());
    let mine = FleetSecret::load(dir.path())?;
    let mate = SecretKey::generate();
    let ids = [(); 4].map(|()| {
        let key = SecretKey::generate();
        let fleet = FleetSecret::generate(mine.network_id);
        (key, fleet)
    });
    let post = |key: &SecretKey, fleet: &FleetSecret, step: &str| {
        let offer = Contribution {
            disk_bytes: Some(1 << 30),
            ..Default::default()
        };
        let mut report = make(key, fleet, now(), offer);
        let fleets = &inviter.running_peer.fleets;
        fleets.admit(key.public(), report.author).unwrap();
        report.fields.insert(RELIABILITY_STEP.into(), step.into());
        let mut reports = inviter.running_peer.peer_reports.lock().unwrap();
        reports.latest.insert(key.public(), report);
        inviter.running_peer.refresh_holders(&reports);
    };
    post(&mate, &mine, "3");
    for (key, fleet) in &ids {
        post(key, fleet, "1");
    }
    let invitation = inviter.invite();
    let named = |invitation: &str| {
        let network = Network::join(invitation).unwrap().network;
        let contacts = network.contacts.into_iter();
        contacts
            .map(|ticket| ticket.endpoint_addr().id)
            .collect::<Vec<_>>()
    };
    let contacts = named(&invitation);
    assert_eq!((contacts.len(), contacts[0]), (3, mate.public()));
    let id_only = |id: &EndpointId| EndpointTicket::new((*id).into()).to_string();
    let expected = serde_json::json!({
        "network": {
            "topic": contents(&alone)["network"]["topic"],
            "name": "News",
            "bootstrap": EndpointTicket::new(inviter.running_peer.endpoint.addr()).to_string(),
            "contacts": contacts.iter().map(id_only).collect::<Vec<_>>(),
        },
        "fleet": null,
    });
    assert_eq!(contents(&invitation), expected);
    println!(
        "{} characters alone, {} with three contacts",
        alone.len(),
        invitation.len()
    );
    let saved = Membership {
        peer: inviter.running_peer.endpoint.id(),
        fleet_id: mine.key.public(),
        network: Network::join(&alone).unwrap().network,
        solo: false,
    };
    let own_key = inviter.running_peer.endpoint.secret_key();
    let private = Network::fleet_invitation(dir.path(), &saved, own_key, &invitation).unwrap();
    assert_eq!(named(&private), contacts);
    inviter.running_peer.fleets.remove(mate.public())?;
    let after = named(&inviter.invite());
    assert_eq!(after.len(), 3);
    assert!(!after.contains(&mate.public()));
    Ok(())
}

#[tokio::test]
async fn status_counts_only_contacts_that_are_still_in_the_network() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut network = Network::new(None).unwrap();
    let inviter = SecretKey::generate();
    network.bootstrap = Some(EndpointTicket::new(inviter.public().into()));
    let peer = peer(dir.path(), network).await;
    assert_eq!(peer.status(0).contacts, Some(1));
    let mine = FleetSecret::load(dir.path())?;
    let fleets = &peer.running_peer.fleets;
    fleets.admit(inviter.public(), SignedFleetBinding::new(&inviter, &mine))?;
    fleets.remove(inviter.public())?;
    let status = peer.status(0);
    assert_eq!(status.contacts, Some(0));
    assert!(status.waiting().unwrap().contains("still in the network"));
    Ok(())
}

#[tokio::test]
async fn a_new_peer_reaches_a_contact_by_id_through_a_relay_while_the_inviter_is_off() -> Result<()>
{
    let (relays, _, _relay) = test_utils::run_relay_server().await.unwrap();
    let lookup = test_utils::DnsPkarrServer::run().await?;
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let start = async |dir: &tempfile::TempDir, network| {
        let builder = Endpoint::builder(presets::Minimal)
            .preset(lookup.preset())
            .relay_mode(RelayMode::Custom(relays.clone()))
            .ca_tls_config(CaTlsConfig::insecure_skip_verify())
            .clear_ip_transports();
        let peer = Discovery::with_builder(dir.path(), network, builder)
            .await
            .unwrap();
        peer.running_peer.clock.lock().unwrap().checked(0);
        let peer = Arc::new(peer);
        let running = peer.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                result = running.exchange(running.running_peer.dir()) => result.unwrap(),
                _ = running.reporting() => unreachable!(),
            }
        });
        (peer, task)
    };
    let (steady, _running) = start(&dirs[0], Network::new(None).unwrap()).await;
    let id = steady.running_peer.endpoint.id();
    lookup.on_endpoint(&id, Duration::from_secs(20)).await?;
    let first = Network::join(&steady.invite()).unwrap().network;
    let (inviter, task) = start(&dirs[1], first).await;
    wait(|| inviter.running_peer.contacts() == [id]).await;
    let invitation = inviter.invite();
    task.abort();
    inviter.shutdown().await;
    drop(inviter);
    let network = Network::join(&invitation).unwrap().network;
    let (newcomer, _joining) = start(&dirs[2], network).await;
    wait(|| newcomer.running_peer.report_neighbour(id)).await;
    Ok(())
}
