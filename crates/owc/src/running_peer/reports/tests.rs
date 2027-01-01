mod contacts;
mod scale;

const FRESH: u64 = 3 * 86400;
const PERIOD: u64 = 6 * 3600;

use super::*;
use crate::network::Network;
use iroh::{Endpoint, endpoint::presets};
use owc_keys::FleetSecret;
use tokio::time::timeout;

impl From<u64> for ReportTime {
    fn from(seconds: u64) -> Self {
        Self {
            seconds,
            confirmed: true,
        }
    }
}

impl RunningPeer {
    pub(in crate::running_peer) fn note_other_version(&self, peer: &RunningPeer) {
        let id = peer.endpoint.id();
        let mut report = Signed::new(
            peer.endpoint.secret_key(),
            peer.fleets.own,
            1,
            now(),
            Contribution::default(),
            Usage::default(),
            fields(true, None, None),
        );
        report
            .fields
            .insert("software_version".into(), "other".into());
        self.peer_reports.lock().unwrap().latest.insert(id, report);
    }

    pub(in crate::running_peer) fn post_for_test(&self) {
        self.post_with_storage(self.settings.storage_baseline());
    }

    pub(in crate::running_peer) fn post_facts(&self, contribution: Contribution) -> bool {
        let holds = self.holds_data().map(|holds| holds.map(Some));
        let copying = self.keep.copying();
        let own = self.endpoint.id();
        let same = self
            .peer_reports
            .lock()
            .unwrap()
            .latest
            .get(&own)
            .is_some_and(|report| {
                let jobs = report.not_ready();
                report.contribution.disk_bytes == contribution.disk_bytes
                    && Some(HOLDS.map(|held| report.flag(held))) == holds
                    && [jobs.contains(&Job::Archive), jobs.contains(&Job::Index)] == copying
            });
        if !same {
            self.publish(self.report_time(), contribution, Usage::default());
        }
        !same
    }

    pub(in crate::running_peer) fn post_with_storage(&self, disk_bytes: Option<u64>) {
        self.publish(
            self.report_time(),
            Contribution {
                cpu_millicores: Some(1000),
                memory_bytes: Some(2 << 30),
                disk_bytes,
                ..Default::default()
            },
            Usage::default(),
        );
    }
}

async fn peer(dir: &std::path::Path, network: Network) -> Arc<Discovery> {
    let peer = unchecked_peer(dir, network).await;
    peer.running_peer.clock.lock().unwrap().checked(0);
    peer.running_peer.expire_reports();
    peer
}

async fn unchecked_peer(dir: &std::path::Path, network: Network) -> Arc<Discovery> {
    let builder = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap();
    Arc::new(
        Discovery::with_builder(dir, network, builder)
            .await
            .unwrap(),
    )
}

fn make(key: &SecretKey, fleet: &FleetSecret, time: u64, contribution: Contribution) -> Signed {
    Signed::new(
        key,
        SignedFleetBinding::new(key, fleet),
        time,
        time,
        contribution,
        Usage::default(),
        fields(true, None, None),
    )
}

#[test]
fn peer_report_keeps_unknown_signed_fields_and_signs_the_counter() -> Result<()> {
    let key = SecretKey::generate();
    let network = [1; 32];
    let at = now();
    let mut report = make(
        &key,
        &FleetSecret::generate(network),
        at,
        Contribution::default(),
    );
    report.counter += 1;
    assert!(report.verify(network, at, FRESH).is_err());
    report.fields.insert("future".into(), "kept".into());
    report.signature = key.sign(&message(
        &report.author,
        report.counter,
        at,
        &report.contribution,
        &report.usage,
        &report.fields,
    ));
    let bytes = serde_json::to_vec(&Reply::PeerReports(vec![report], false))?;
    let Reply::PeerReports(mut batch, false) = serde_json::from_slice(&bytes)? else {
        unreachable!()
    };
    let mut forwarded = batch.pop().unwrap();
    forwarded.verify(network, at, FRESH)?;
    assert_eq!(forwarded.flag(HOLDS_ARCHIVE), None);
    assert_eq!(forwarded.flag(HOLDS_INDEX), None);
    assert!(forwarded.not_ready().is_empty());
    assert!(!forwarded.data_centre());
    forwarded
        .fields
        .insert("not_ready".into(), "Index,Fetch,Future,Index".into());
    assert_eq!(
        forwarded.not_ready(),
        [owc_ranking::Job::Index, owc_ranking::Job::Fetch]
    );
    assert_eq!(forwarded.fields["future"], "kept");
    forwarded.fields.insert("future".into(), "changed".into());
    assert!(forwarded.verify(network, at, FRESH).is_err());

    let locked = Signed::new(
        &key,
        forwarded.author,
        forwarded.counter + 1,
        at,
        Contribution::default(),
        Usage::default(),
        fields(false, Some(owc_control::LockReason::WrongClock), None),
    );
    let bytes = serde_json::to_vec(&Reply::PeerReports(vec![locked], false))?;
    let Reply::PeerReports(mut batch, false) = serde_json::from_slice(&bytes)? else {
        unreachable!()
    };
    let mut received = batch.pop().unwrap();
    received.verify(network, at, FRESH)?;
    assert!(!received.renders_pages());
    assert_eq!(
        received.lock_reason(),
        Some(owc_control::LockReason::WrongClock)
    );
    received
        .fields
        .insert(LOCK_REASON.into(), "future_lock".into());
    received.signature = key.sign(&message(
        &received.author,
        received.counter,
        at,
        &received.contribution,
        &received.usage,
        &received.fields,
    ));
    received.verify(network, at, FRESH)?;
    assert!(!received.renders_pages());
    assert_eq!(received.lock_reason(), None);
    Ok(())
}

#[tokio::test]
async fn only_the_latest_valid_report_can_be_passed_on_and_it_never_admits_an_author() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let middle = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &middle.running_peer;
    let fleet = FleetSecret::load(dir.path())?;
    let key = SecretKey::generate();
    let id = key.public();
    let at = now();
    let neighbour = SecretKey::generate();
    let other = neighbour.public();
    let signed = |when| make(&key, &fleet, when, Contribution::default());
    let good = signed(at - 100);
    let receive = |report| service.receive_reports(other, vec![report], false, at);
    assert!(receive(good.clone()).is_err());
    assert!(service.report_reply(other, vec![]).is_err());
    service
        .fleets
        .admit(other, SignedFleetBinding::new(&neighbour, &fleet))?;
    service.neighbours.lock().unwrap().connected(other);
    let mut forged = signed(at);
    forged.signature = neighbour.sign(&message(
        &forged.author,
        forged.counter,
        at,
        &forged.contribution,
        &forged.usage,
        &forged.fields,
    ));
    let mut mismatched = good.author;
    mismatched.binding = fleet.bind(other);
    let forged_binding = Signed::new(
        &key,
        mismatched,
        at,
        at,
        Contribution::default(),
        Usage::default(),
        fields(true, None, None),
    );
    let cross = make(
        &key,
        &FleetSecret::generate([31; 32]),
        at,
        Contribution::default(),
    );
    let oversized = make(
        &key,
        &fleet,
        at,
        Contribution {
            ip_country: Some("X".repeat(MAX_REPORT)),
            ..Default::default()
        },
    );
    let invalid = make(
        &key,
        &fleet,
        at,
        Contribution {
            memory_bytes: Some(u64::MAX),
            ..Default::default()
        },
    );
    let bad_usage = Signed::new(
        &key,
        good.author,
        at,
        at,
        Contribution::default(),
        Usage {
            cpu: Some(owc_control::reports::CpuUsage {
                elapsed_ms: 0,
                cpu_ms: 10,
                contributed_millicore_ms: 0,
            }),
            ..Default::default()
        },
        fields(true, None, None),
    );
    for report in [&cross, &forged_binding, &oversized, &bad_usage] {
        receive(report.clone())?;
        assert!(service.network_view().reports.is_empty());
    }
    receive(good.clone())?;
    assert!(service.fleets.fleet_id(id).is_none());
    assert!(service.network_view().reports.is_empty());
    assert!(
        matches!(service.report_reply(other, vec![])?, Reply::PeerReports(sent, _) if sent.is_empty())
    );
    service.fleets.admit(id, good.author)?;
    receive(good.clone())?;
    for report in [
        good.clone(),
        signed(at - 101),
        signed(at - FRESH),
        forged,
        forged_binding,
        cross,
        oversized,
        invalid,
        make(
            &key,
            &fleet,
            at,
            Contribution {
                ip_country: Some("ZZ".into()),
                ..Default::default()
            },
        ),
        make(
            &key,
            &fleet,
            at,
            Contribution {
                cpu_millicores: Some(MAX_CORES * 1000 + 1),
                ..Default::default()
            },
        ),
        bad_usage,
        signed(at + 301),
    ] {
        receive(report)?;
        let Reply::PeerReports(sent, more) = service.report_reply(other, vec![])? else {
            unreachable!()
        };
        assert!(!more);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].published, good.published);
        assert_eq!(sent[0].author.peer, id);
        assert_eq!(service.network_view().reports.len(), 1);
    }
    assert_eq!(
        service
            .current_reports(good.published + FRESH - 1)
            .latest
            .len(),
        1
    );
    assert!(
        service
            .current_reports(good.published + FRESH)
            .latest
            .is_empty()
    );
    receive(good)?;
    receive(signed(at + 1))?;
    assert_eq!(service.network_view().reports[0].published, at + 1);
    receive(signed(at + 300))?;
    assert_eq!(service.network_view().reports[0].published, at + 300);
    assert!(
        service
            .current_reports(at + 300 + FRESH - 1)
            .latest
            .contains_key(&id)
    );
    assert!(service.current_reports(at + 300 + FRESH).latest.is_empty());
    receive(signed(at))?;
    service.fleets.remove(id)?;
    assert!(service.network_view().reports.is_empty());
    receive(signed(at))?;
    assert!(
        matches!(service.report_reply(other, vec![])?,Reply::PeerReports(sent, _) if sent.is_empty())
    );
    service.fleets.remove(other)?;
    assert!(service.report_reply(other, vec![]).is_err());
    assert!(receive(signed(at)).is_err());
    assert!(service.ask_reports(other).await.is_err());
    Ok(())
}

#[tokio::test]
async fn catch_up_continues_after_a_full_reply_but_does_not_displace_the_local_peer() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let middle = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &middle.running_peer;
    let fleet = FleetSecret::generate(FleetSecret::load(dir.path())?.network_id);
    let key = SecretKey::generate();
    let other = key.public();
    service
        .fleets
        .admit(other, SignedFleetBinding::new(&key, &fleet))?;
    service.neighbours.lock().unwrap().connected(other);
    let at = now();
    let fresh = || make(&SecretKey::generate(), &fleet, at, Contribution::default());
    assert!(
        service
            .report_reply(other, vec![(other, at); LIMIT + 1])
            .is_err()
    );
    assert!(
        service
            .receive_reports(other, vec![fresh(); BATCH + 1], false, at)
            .is_err()
    );
    let known = || {
        let report = fresh();
        service
            .fleets
            .admit(report.author.peer, report.author)
            .unwrap();
        report
    };
    let batch = || (0..BATCH).map(|_| known()).collect();
    service.receive_reports(other, batch(), true, at)?;
    assert!(service.network_view().catching_up);
    service.receive_reports(other, vec![known()], false, at)?;
    assert!(service.network_view().catching_up);
    let Reply::PeerReports(first, true) = service.report_reply(other, vec![])? else {
        panic!()
    };
    assert_eq!(first.len(), BATCH);
    let inventory = first
        .into_iter()
        .map(|r| (r.author.peer, r.counter))
        .collect();
    assert!(
        matches!(service.report_reply(other,inventory)?,Reply::PeerReports(sent,false) if sent.len()==1)
    );
    for _ in 0..LIMIT / BATCH {
        service.receive_reports(other, batch(), false, at)?;
    }
    assert_eq!(service.network_view().reports.len(), LIMIT - 1);
    service.publish(
        at,
        Contribution {
            inbound_bytes_per_second: Some(1000),
            outbound_bytes_per_second: Some(2000),
            ..Default::default()
        },
        Usage::default(),
    );
    service.receive_reports(
        other,
        vec![make(&key, &fleet, at, Contribution::default())],
        false,
        at,
    )?;
    let view = service.network_view();
    assert!(view.catching_up);
    let local = view
        .reports
        .iter()
        .find(|r| r.peer_id == view.connected_peer)
        .unwrap();
    assert_eq!(local.contribution, Contribution::default());
    assert!(view.reports.iter().any(|r| r.peer_id == other.to_string()));
    assert_eq!(view.reports.len(), LIMIT);
    assert!(service.current_reports(at + FRESH).latest.is_empty());
    Ok(())
}

#[test]
fn process_deltas_and_contributions_cover_only_matching_intervals() {
    let mut totals = usage::Totals::default();
    let start = Instant::now();
    let at = |n| start + Duration::from_secs(n);
    let contribution = |cpu, memory| Contribution {
        cpu_millicores: cpu,
        memory_bytes: memory,
        ..Default::default()
    };
    totals.observe(start, Some((30, 70)), &Contribution::default());
    assert_eq!(totals.take(0), Usage::default());
    totals.observe(
        at(60),
        Some((30_030, 100)),
        &contribution(Some(1000), Some(700)),
    );
    totals.observe(at(90), Some((32_030, 400)), &contribution(None, Some(100)));
    totals.observe(at(150), Some((32_030, 400)), &contribution(Some(0), None));
    totals.observe(
        at(400),
        Some((65_030, 400)),
        &contribution(Some(1000), Some(400)),
    );
    let usage = totals.take(800);
    let cpu = usage.cpu.unwrap();
    assert_eq!(
        (cpu.cpu_ms, cpu.contributed_millicore_ms, cpu.elapsed_ms),
        (30_000, 60_000_000, 120_000)
    );
    let memory = usage.memory.unwrap();
    assert_eq!(
        (
            memory.resident_bytes,
            memory.contributed_bytes,
            memory.elapsed_ms
        ),
        (200, 500, 90_000)
    );
    assert_eq!(usage.stored_bytes, 800);
    totals.observe(at(410), None, &Contribution::default());
    totals.observe(at(420), Some((1, 2)), &contribution(Some(2000), Some(100)));
    assert_eq!(totals.take(0), Usage::default());
}

async fn wait(mut ready: impl FnMut() -> bool) {
    timeout(Duration::from_secs(20), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_contribution_too_small_for_one_page_only_delays_fetch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    for (memory, expected) in [(512 << 20, vec!["Fetch"]), (1 << 30, vec![])] {
        let contribution = Contribution {
            cpu_millicores: Some(1000),
            memory_bytes: Some(memory),
            disk_bytes: Some(1 << 30),
            ..Default::default()
        };
        service.publish(service.report_time(), contribution, Usage::default());
        assert_eq!(service.network_view().reports[0].not_ready, expected);
    }
    Ok(())
}

#[tokio::test]
async fn a_late_joiner_gets_the_stopped_authors_report_and_rechecks_after_waking() -> Result<()> {
    let dirs = [
        tempfile::tempdir()?,
        tempfile::tempdir()?,
        tempfile::tempdir()?,
    ];
    let middle = peer(dirs[0].path(), Network::new(None).unwrap()).await;
    let join = || Network::join(&middle.invite()).unwrap().network;
    let start = |peer: Arc<Discovery>| {
        tokio::spawn(async move {
            tokio::select! { result = peer.exchange(peer.running_peer.dir()) => result.unwrap(), _ = peer.reporting()=> unreachable!() }
        })
    };
    let a = peer(dirs[1].path(), join()).await;
    let author = a.running_peer.endpoint.id();
    let middle_task = start(middle.clone());
    let task = start(a.clone());
    wait(|| {
        middle.running_peer.report_neighbour(author)
            && a.running_peer
                .report_neighbour(middle.running_peer.endpoint.id())
            && !a.running_peer.network_view().reports.is_empty()
    })
    .await;
    middle.running_peer.ask_reports(author).await?;
    assert_eq!(middle.running_peer.network_view().reports.len(), 2);
    task.abort();
    a.shutdown().await;
    wait(|| !middle.running_peer.report_neighbour(author)).await;
    let c = peer(dirs[2].path(), join()).await;
    let late = start(c.clone());
    let service = &c.running_peer;
    wait(|| service.network_view().reports.len() == 3).await;
    assert!(!service.report_neighbour(author));
    let before = service.traffic.lock().unwrap().len();
    for _ in 0..10 {
        assert_eq!(service.network_view().reports.len(), 3);
    }
    assert_eq!(service.traffic.lock().unwrap().len(), before);
    let time = now() + FRESH;
    for p in [&c, &middle] {
        p.running_peer.peer_reports.lock().unwrap().time = Some(time);
    }
    wait(|| {
        service
            .network_view()
            .reports
            .iter()
            .any(|r| r.published == time && r.peer_id == service.endpoint.id().to_string())
    })
    .await;
    wait(|| service.traffic.lock().unwrap().len() > before).await;
    assert!(
        service
            .network_view()
            .reports
            .iter()
            .all(|r| r.peer_id != author.to_string())
    );
    late.abort();
    c.shutdown().await;
    let restarted = peer(dirs[2].path(), join()).await;
    assert_eq!(service.endpoint.id(), restarted.running_peer.endpoint.id());
    assert!(restarted.running_peer.network_view().reports.is_empty());
    middle_task.abort();
    Ok(())
}

#[tokio::test]
async fn a_blocked_report_request_cannot_block_a_removal_on_the_same_pool() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let server = &b.running_peer;
    let client = &a.running_peer;
    let id = server.endpoint.id();
    wait(|| client.report_neighbour(id) && server.report_neighbour(client.endpoint.id())).await;
    let fleet = FleetSecret::load(second.path())?;
    let target = SecretKey::generate();
    let signed = make(&target, &fleet, now(), Contribution::default());
    server.fleets.admit(target.public(), signed.author)?;
    wait(|| client.fleets.fleet_id(target.public()).is_some()).await;
    client.receive_reports(id, vec![signed], false, now())?;
    assert_eq!(client.network_view().reports.len(), 1);
    let gate = server.reply_gate.lock().await;
    let mut request = std::pin::pin!(client.ask_reports(id));
    timeout(Duration::from_secs(4), async {
        tokio::select! {
            _ = &mut request => panic!("not blocked"),
            _ = server.reached_gate.notified() => (),
        }
        server.fleets.remove(target.public()).unwrap();
        wait(|| client.fleets.removed(target.public())).await;
    })
    .await?;
    assert!(client.network_view().reports.is_empty());
    drop(gate);
    request.await?;
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn short_stay_up_time_sets_both_the_repeat_and_expiry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut network = Network::new(None).unwrap();
    network.test_settings.report_stay_up_seconds = 20.try_into()?;
    let local = peer(dir.path(), network).await;
    let service = &local.running_peer;
    assert_eq!(service.report_period(), 5);
    service.publish(100, Contribution::default(), Usage::default());
    assert_eq!(service.current_reports(119).latest.len(), 1);
    assert!(service.current_reports(120).latest.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unchanged_peer_renews_on_schedule_and_after_its_clock_steps_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    assert_eq!(service.report_period(), PERIOD);
    let offset = service.report_offset() % PERIOD;
    let start = PERIOD + offset + 60;
    let advance = |at| {
        service.peer_reports.lock().unwrap().time = Some(at);
        service.report_changed.notify_one();
    };
    advance(start);
    let peer = local.clone();
    let task = tokio::spawn(async move { peer.reporting().await });
    wait(|| !service.network_view().reports.is_empty()).await;
    let first = service.network_view().reports.remove(0);
    assert_eq!(first.published, start);
    assert_eq!(first.contribution.ip_country, None);
    assert_eq!(first.usage.cpu, None);
    assert_eq!(first.usage.memory, None);
    for at in [2 * PERIOD + offset, 3 * PERIOD + offset, start - 1] {
        advance(at);
        wait(|| {
            service
                .peer_reports
                .lock()
                .unwrap()
                .latest
                .get(&service.endpoint.id())
                .is_some_and(|r| r.published == at)
        })
        .await;
        assert_eq!(
            service.network_view().reports[0].contribution,
            first.contribution
        );
        assert!(service.traffic.lock().unwrap().is_empty());
    }
    service.peer_reports.lock().unwrap().time = Some(start - 600);
    timeout(
        Duration::from_secs(3),
        wait(|| {
            service
                .peer_reports
                .lock()
                .unwrap()
                .latest
                .get(&service.endpoint.id())
                .is_some_and(|r| r.published == start - 600)
        }),
    )
    .await?;
    task.abort();
    Ok(())
}

#[tokio::test]
async fn edits_and_a_late_ip_country_replace_the_startup_report_before_the_next_slot() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let start = PERIOD + service.report_offset() % PERIOD + 60;
    service.peer_reports.lock().unwrap().time = Some(start);
    let running = local.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            result = running.exchange(running.running_peer.dir()) => result.unwrap(),
            _ = running.reporting() => unreachable!(),
        }
    });
    wait(|| !service.network_view().reports.is_empty()).await;
    std::fs::write(
        dir.path().join("contribution.json"),
        br#"{"cpu_millicores":1}"#,
    )?;
    service.limits_changed.notify_one();
    wait(|| local.contribution().cpu_millicores == Some(1)).await;
    wait(|| {
        service.network_view().reports[0]
            .contribution
            .cpu_millicores
            == Some(1)
    })
    .await;
    assert_eq!(service.network_view().reports[0].published, start);
    assert!(local.country().is_none());
    service
        .endpoint
        .add_external_addr("8.8.8.8:1234".parse()?)
        .await;
    wait(|| local.country().is_some()).await;
    wait(|| service.network_view().reports[0].contribution.ip_country == local.country()).await;
    assert_eq!(service.network_view().reports[0].published, start);
    assert!(service.traffic.lock().unwrap().is_empty());
    task.abort();
    Ok(())
}

#[tokio::test]
async fn a_peer_reports_a_data_centre_once_while_its_address_comes_and_goes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let network = Network::join(&local.invite()).unwrap().network;
    let run = |peer: &Arc<Discovery>| {
        let peer = peer.clone();
        tokio::spawn(async move {
            tokio::select! {
                result = peer.exchange(peer.running_peer.dir()) => result.unwrap(),
                _ = peer.reporting() => unreachable!(),
            }
        })
    };
    let service = &local.running_peer;
    let task = run(&local);
    let reported = || {
        let reports = service.network_view().reports;
        reports.first().and_then(|report| report.data_centre)
    };
    let count = || service.peer_reports.lock().unwrap().posts;
    let posts = async || {
        loop {
            let before = count();
            tokio::time::sleep(Duration::from_millis(300)).await;
            if count() == before {
                return before;
            }
        }
    };
    let holds = |ip| service.endpoint.addr().ip_addrs().any(|addr| *addr == ip);
    wait(|| !service.network_view().reports.is_empty()).await;
    assert_eq!(reported(), None);
    let google = "8.8.8.8:1234".parse()?;
    let comcast = "73.0.0.1:1234".parse()?;
    service.endpoint.add_external_addr(google).await;
    wait(|| reported() == Some(true)).await;
    wait(|| local.country().as_deref() == Some("US")).await;
    let bytes = serde_json::to_string(&service.peer_reports.lock().unwrap().latest)?;
    assert!(!bytes.contains("8.8.8"));
    let before = posts().await;
    for _ in 0..3 {
        service.endpoint.add_external_addr(comcast).await;
        wait(|| holds(comcast)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        service.endpoint.remove_external_addr(&comcast).await;
        wait(|| !holds(comcast)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!((posts().await, reported()), (before, Some(true)));
    service.endpoint.add_external_addr(comcast).await;
    wait(|| reported().is_none()).await;
    assert_eq!(posts().await, before + 1);
    service.endpoint.remove_external_addr(&comcast).await;
    wait(|| reported() == Some(true)).await;
    assert_eq!(posts().await, before + 2);
    assert_eq!(local.country().as_deref(), Some("US"));
    task.abort();
    let _ = task.await;
    local.shutdown().await;
    drop(local);

    let again = peer(dir.path(), network).await;
    again.running_peer.post_for_test();
    let own = again.running_peer.network_view().reports.remove(0);
    assert_eq!(own.data_centre, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_exchange_fills_several_batches_from_the_same_neighbour() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let server = &b.running_peer;
    let client = &a.running_peer;
    let id = server.endpoint.id();
    wait(|| client.report_neighbour(id) && server.report_neighbour(client.endpoint.id())).await;
    let fleet = FleetSecret::generate(FleetSecret::load(second.path())?.network_id);
    let at = now();
    let add = async |count| -> Result<()> {
        for _ in 0..count {
            let report = make(&SecretKey::generate(), &fleet, at, Contribution::default());
            let author = report.author;
            client.fleets.admit(author.peer, author)?;
            server.fleets.admit(author.peer, author)?;
            server.receive_reports(client.endpoint.id(), vec![report], false, at)?;
            tokio::task::yield_now().await;
        }
        Ok(())
    };
    add(101).await?;
    client.compare_board(id).await?;
    assert_eq!(client.network_view().reports.len(), 101);
    assert!(!client.network_view().catching_up);
    let limit = MAX_BATCHES * BATCH;
    add(limit + 1).await?;
    client.compare_board(id).await?;
    assert_eq!(client.network_view().reports.len(), 101 + limit);
    assert!(client.network_view().catching_up);
    client.compare_board(id).await?;
    assert_eq!(client.network_view().reports.len(), 102 + limit);
    assert!(!client.network_view().catching_up);
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn a_peer_report_reaches_a_neighbour_without_an_exchange_or_a_claim_of_agreement()
-> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let sender = &a.running_peer;
    let reader = &b.running_peer;
    let first_task = run(a.clone());
    sender.publish(now(), Contribution::default(), Usage::default());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let tasks = [first_task, run(b.clone())];
    wait(|| reader.network_view().reports.len() == 1).await;
    assert!(reader.network_view().catching_up);
    assert_eq!(
        reader
            .requests
            .report_bytes
            .load(super::super::Ordering::Relaxed),
        0
    );
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn a_missed_broadcast_is_repaired_and_matching_boards_exchange_only_digests() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let sender = &a.running_peer;
    let reader = &b.running_peer;
    let id = sender.endpoint.id();
    wait(|| sender.report_neighbour(reader.endpoint.id()) && reader.report_neighbour(id)).await;
    let comparison = async {
        tokio::join!(sender.compare_boards(), reader.compare_boards());
    };
    let check = async {
        wait(|| reader.network_view().last_board_match.is_some()).await;
        let at = now();
        let report = make(
            sender.endpoint.secret_key(),
            &FleetSecret::load(first.path())?,
            at,
            Contribution::default(),
        );
        sender.current_reports(at).latest.insert(id, report);
        assert!(reader.network_view().reports.is_empty());
        timeout(COMPARISON + Duration::from_secs(2), async {
            while reader.network_view().reports.is_empty() || reader.network_view().catching_up {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = comparison => unreachable!(), result = check => result? }
    reader.traffic.lock().unwrap().clear();
    reader.compare_board(id).await?;
    let local = reader.current_reports(reader.report_time()).digest();
    let reply = sender.board_digest(reader.endpoint.id(), Some(local))?;
    let bytes = serde_json::to_vec(&Request::CompareBoard(*local.as_bytes()))?.len()
        + serde_json::to_vec(&reply)?.len();
    assert_eq!(*reader.traffic.lock().unwrap(), [(id, bytes)]);
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn a_one_way_board_digest_refreshes_the_responder_and_wakes_it_on_mismatch() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let (lower, higher, lower_dir) = if a.running_peer.endpoint.id() < b.running_peer.endpoint.id()
    {
        (&a.running_peer, &b.running_peer, first.path())
    } else {
        (&b.running_peer, &a.running_peer, second.path())
    };
    let lower_id = lower.endpoint.id();
    let higher_id = higher.endpoint.id();
    wait(|| lower.report_neighbour(higher_id) && higher.report_neighbour(lower_id)).await;
    higher
        .requests
        .report_bytes
        .store(0, super::super::Ordering::Relaxed);
    lower.compare_board(higher_id).await?;
    assert!(higher.network_view().last_board_match.is_some());
    assert_eq!(
        higher
            .requests
            .report_bytes
            .load(super::super::Ordering::Relaxed),
        0
    );
    let one_check = lower
        .requests
        .report_bytes
        .load(super::super::Ordering::Relaxed);
    assert!(one_check > 0);
    let comparison = async {
        tokio::join!(lower.compare_boards(), higher.compare_boards());
    };
    let check = async {
        timeout(
            Duration::from_secs(4),
            wait(|| {
                lower.network_view().last_board_match.is_some()
                    && higher.network_view().last_board_match.is_some()
                    && higher
                        .requests
                        .report_bytes
                        .load(super::super::Ordering::Relaxed)
                        >= one_check
            }),
        )
        .await?;
        lower
            .requests
            .report_bytes
            .store(0, super::super::Ordering::Relaxed);
        higher
            .requests
            .report_bytes
            .store(0, super::super::Ordering::Relaxed);
        timeout(
            COMPARISON * 3 + Duration::from_secs(2),
            wait(|| {
                lower
                    .requests
                    .report_bytes
                    .load(super::super::Ordering::Relaxed)
                    >= one_check * 2
            }),
        )
        .await?;
        assert_eq!(
            higher
                .requests
                .report_bytes
                .load(super::super::Ordering::Relaxed),
            0
        );
        assert_eq!(
            higher.requests.sessions.available_permits(),
            super::super::routes::MAX_ROOTS - 1
        );
        let at = now();
        let report = make(
            lower.endpoint.secret_key(),
            &FleetSecret::load(lower_dir)?,
            at,
            Contribution::default(),
        );
        lower.current_reports(at).latest.insert(lower_id, report);
        assert!(higher.network_view().reports.is_empty());
        timeout(
            COMPARISON + Duration::from_secs(2),
            wait(|| {
                let view = higher.network_view();
                !view.reports.is_empty() && !view.catching_up
            }),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = comparison => unreachable!(), result = check => result? }
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn an_unresolvable_board_mismatch_stays_bounded_and_converges_on_binding() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let left = &a.running_peer;
    let right = &b.running_peer;
    wait(|| {
        left.report_neighbour(right.endpoint.id()) && right.report_neighbour(left.endpoint.id())
    })
    .await;
    for task in tasks {
        task.abort();
    }
    let fleet = FleetSecret::generate(FleetSecret::load(first.path())?.network_id);
    let at = now();
    let report = make(&SecretKey::generate(), &fleet, at, Contribution::default());
    let author = report.author;
    left.fleets.admit(author.peer, author)?;
    left.current_reports(at).latest.insert(author.peer, report);
    let comparison = async {
        tokio::join!(left.compare_boards(), right.compare_boards());
    };
    let check = async {
        left.traffic.lock().unwrap().clear();
        right.traffic.lock().unwrap().clear();
        left.compare_board_now.notify_one();
        timeout(
            Duration::from_secs(2),
            wait(|| {
                left.traffic.lock().unwrap().len() >= 2 && !right.traffic.lock().unwrap().is_empty()
            }),
        )
        .await?;
        let left_before = left.traffic.lock().unwrap().len();
        let right_before = right.traffic.lock().unwrap().len();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(left.traffic.lock().unwrap().len() <= left_before + 2);
        assert!(right.traffic.lock().unwrap().len() <= right_before + 1);
        assert!(right.network_view().reports.is_empty());
        right.fleets.admit(author.peer, author)?;
        timeout(
            Duration::from_secs(4),
            wait(|| right.network_view().reports.len() == 1 && !right.network_view().catching_up),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = comparison => unreachable!(), result = check => result? }
    Ok(())
}

#[tokio::test]
async fn board_comparison_works_across_old_and_new_digest_requests() -> Result<()> {
    assert_eq!(
        serde_json::to_string(&Request::BoardDigest)?,
        "\"BoardDigest\""
    );
    assert!(serde_json::from_str::<Request>("{\"CompareBoard\":[1,2,3]}").is_err());
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let (older, current, older_dir) = if a.running_peer.endpoint.id() < b.running_peer.endpoint.id()
    {
        (&a.running_peer, &b.running_peer, first.path())
    } else {
        (&b.running_peer, &a.running_peer, second.path())
    };
    let older_id = older.endpoint.id();
    let current_id = current.endpoint.id();
    wait(|| older.report_neighbour(current_id) && current.report_neighbour(older_id)).await;
    older
        .requests
        .board_digest_only
        .store(true, super::super::Ordering::Relaxed);
    let at = now();
    let older_fleet = FleetSecret::load(older_dir)?;
    let first_report = make(
        older.endpoint.secret_key(),
        &older_fleet,
        at,
        Contribution::default(),
    );
    older
        .current_reports(at)
        .latest
        .insert(older_id, first_report);
    let check = async {
        current.compare_board_now.notify_one();
        timeout(
            Duration::from_secs(4),
            wait(|| {
                current.network_view().reports.len() == 1 && !current.network_view().catching_up
            }),
        )
        .await?;
        let reply = older.ask(current_id.into(), Request::BoardDigest).await?;
        assert!(matches!(reply, Reply::BoardDigest(_)));
        let updated = Signed::new(
            older.endpoint.secret_key(),
            older.fleets.own,
            older.current_reports(at).latest[&older_id].counter + 1,
            at,
            Contribution {
                disk_bytes: Some(4096),
                ..Default::default()
            },
            Usage::default(),
            fields(true, None, None),
        );
        older.current_reports(at).latest.insert(older_id, updated);
        timeout(
            COMPARISON + Duration::from_secs(2),
            wait(|| {
                current
                    .network_view()
                    .reports
                    .first()
                    .is_some_and(|r| r.contribution.disk_bytes == Some(4096))
                    && !current.network_view().catching_up
            }),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = current.compare_boards() => unreachable!(), result = check => result? }
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn a_transient_reset_recovers_to_one_way_board_comparisons() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let (lower, higher) = if a.running_peer.endpoint.id() < b.running_peer.endpoint.id() {
        (&a.running_peer, &b.running_peer)
    } else {
        (&b.running_peer, &a.running_peer)
    };
    let lower_id = lower.endpoint.id();
    let higher_id = higher.endpoint.id();
    wait(|| lower.report_neighbour(higher_id) && higher.report_neighbour(lower_id)).await;
    lower
        .requests
        .board_digest_only
        .store(true, super::super::Ordering::Relaxed);
    higher.compare_board(lower_id).await?;
    assert!(
        higher
            .peer_reports
            .lock()
            .unwrap()
            .board_digest_only
            .contains_key(&lower_id)
    );
    assert!(
        lower
            .peer_reports
            .lock()
            .unwrap()
            .board_digest_only
            .contains_key(&higher_id)
    );
    lower
        .requests
        .board_digest_only
        .store(false, super::super::Ordering::Relaxed);
    let comparison = async {
        tokio::join!(lower.compare_boards(), higher.compare_boards());
    };
    let check = async {
        timeout(
            OLDER_BOARD_RECHECK + COMPARISON * 2 + Duration::from_secs(2),
            wait(|| {
                !lower
                    .peer_reports
                    .lock()
                    .unwrap()
                    .board_digest_only
                    .contains_key(&higher_id)
                    && !higher
                        .peer_reports
                        .lock()
                        .unwrap()
                        .board_digest_only
                        .contains_key(&lower_id)
            }),
        )
        .await?;
        let one_check = serde_json::to_vec(&Request::CompareBoard(
            *lower.current_reports(now()).digest().as_bytes(),
        ))?
        .len() as u64;
        let bytes = |peer: &Arc<RunningPeer>| {
            peer.requests
                .report_bytes
                .load(super::super::Ordering::Relaxed)
        };
        let one_way = async {
            loop {
                let before = (bytes(lower), bytes(higher));
                wait(|| bytes(lower) >= before.0 + one_check * 2).await;
                if bytes(higher) == before.1 {
                    break;
                }
            }
        };
        timeout(COMPARISON * 6 + Duration::from_secs(2), one_way).await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = comparison => unreachable!(), result = check => result? }
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn a_higher_signed_counter_wins_even_if_the_clock_steps_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let reader = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &reader.running_peer;
    let key = SecretKey::generate();
    let id = key.public();
    let author = SignedFleetBinding::new(&key, &FleetSecret::load(dir.path())?);
    service.fleets.admit(id, author)?;
    service.neighbours.lock().unwrap().connected(id);
    let at = now();
    for (counter, posted) in [(1, at), (3, at - 10), (2, at + 1)] {
        let report = Signed::new(
            &key,
            author,
            counter,
            posted,
            Contribution::default(),
            Usage::default(),
            fields(true, None, None),
        );
        service.receive_reports(id, vec![report], false, at + 1)?;
    }
    assert_eq!(service.current_reports(at + 1).latest[&id].counter, 3);
    let Reply::PeerReports(batch, false) = service.report_reply(id, vec![(id, 2)])? else {
        panic!()
    };
    assert_eq!(batch[0].published, at - 10);
    Ok(())
}

#[tokio::test]
async fn confirming_the_clock_does_not_make_an_earlier_reading_safe_for_expiry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let peer = unchecked_peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &peer.running_peer;
    let key = SecretKey::generate();
    let fleet = FleetSecret::load(dir.path())?;
    let report = make(&key, &fleet, now(), Contribution::default());
    service.fleets.admit(key.public(), report.author)?;
    service.peer_reports.lock().unwrap().accept(report);
    service.peer_reports.lock().unwrap().time = Some(now() + FRESH);
    let early = service.report_time();
    service.peer_reports.lock().unwrap().time = None;
    service.clock.lock().unwrap().checked(0);
    assert!(
        service
            .current_reports(early)
            .latest
            .contains_key(&key.public())
    );
    Ok(())
}

#[tokio::test]
async fn an_unchecked_clock_keeps_others_on_the_saved_board_while_posting() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = peer(dir.path(), Network::new(None).unwrap()).await;
    let invite = first.invite();
    let fleet = FleetSecret::load(dir.path())?;
    let key = SecretKey::generate();
    let saved = make(&key, &fleet, now() - FRESH, Contribution::default());
    first
        .running_peer
        .fleets
        .admit(key.public(), saved.author)?;
    first.shutdown().await;
    let path = dir.path().join(BOARD);
    disk::save(&path, &[saved])?;
    let second = unchecked_peer(dir.path(), Network::join(&invite).unwrap().network).await;
    assert_eq!(second.running_peer.board_peers(), 1);
    let service = &second.running_peer;
    let id = key.public();
    service.post_for_test();
    service.no_answer(id, service.renewal_number(id));
    service.post_with_storage(Some(0));
    service.save_board(false);
    let reports: Vec<Signed> = disk::read(&path)?;
    assert_eq!(reports.len(), 2);
    let own = reports
        .iter()
        .find(|r| r.author.peer == service.endpoint.id())
        .unwrap();
    assert!(own.leaving());
    let note = no_answer_note(id, service.renewal_number(id).unwrap());
    assert!(own.no_answer_notes().any(|n| n == note));
    second.running_peer.clock.lock().unwrap().checked(0);
    second.running_peer.expire_reports();
    assert_eq!(second.running_peer.board_peers(), 1);
    service.post_for_test();
    let own: Signed = serde_json::from_slice(&service.own_peer_report().unwrap())?;
    assert!(own.no_answer_notes().next().is_none());
    Ok(())
}

#[tokio::test]
async fn a_saved_board_is_checked_again_and_a_damaged_file_is_set_aside() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = peer(dir.path(), Network::new(None).unwrap()).await;
    let invite = first.invite();
    let network = || Network::join(&invite).unwrap().network;
    let fleet = FleetSecret::load(dir.path())?;
    let path = dir.path().join(BOARD);
    let at = now();
    let mut saved = Vec::new();
    for when in [at + 300, at - FRESH, at + 600, at] {
        let key = SecretKey::generate();
        let report = make(&key, &fleet, when, Contribution::default());
        first
            .running_peer
            .fleets
            .admit(key.public(), report.author)?;
        saved.push(report);
    }
    let expected = saved[0].author.peer;
    saved[3].counter += 1;
    saved.push(make(
        &SecretKey::generate(),
        &fleet,
        at,
        Contribution::default(),
    ));
    first.shutdown().await;
    disk::save(&path, &saved)?;
    let second = peer(dir.path(), network()).await;
    let view = second.running_peer.network_view();
    assert_eq!(view.reports.len(), 1);
    assert_eq!(view.reports[0].peer_id, expected.to_string());
    second.shutdown().await;
    std::fs::write(&path, b"[{")?;
    let third = peer(dir.path(), network()).await;
    assert_eq!(third.running_peer.board_peers(), 0);
    third.running_peer.post_for_test();
    assert_eq!(third.running_peer.board_peers(), 1);
    assert!(std::fs::read_dir(dir.path())?.flatten().any(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"board.damaged-")
            && std::fs::read(entry.path()).unwrap() == b"[{"
    }));
    Ok(())
}

#[tokio::test]
async fn an_unchecked_clock_cannot_push_the_saved_counter_into_the_future() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let peer = unchecked_peer(dir.path(), Network::new(None).unwrap()).await;
    let path = dir.path().join(COUNTER);
    disk::save(&path, &123_u64)?;
    peer.running_peer.post_for_test();
    assert_eq!(disk::read::<u64>(&path)?, 124);
    peer.running_peer.clock.lock().unwrap().checked(0);
    peer.running_peer.post_for_test();
    assert!(disk::read::<u64>(&path)? >= now().saturating_sub(1) * 1_000_000);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_peer_that_cannot_save_its_counter_posts_once_its_clock_is_checked() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let peer = unchecked_peer(dir.path(), Network::new(None).unwrap()).await;
    let allow = |mode| std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(mode));
    allow(0o500)?;
    if std::fs::write(dir.path().join("root"), b"").is_ok() {
        return Ok(());
    }
    peer.running_peer.post_for_test();
    assert_eq!(peer.running_peer.board_peers(), 0);
    peer.running_peer.clock.lock().unwrap().checked(0);
    peer.running_peer.post_for_test();
    assert_eq!(peer.running_peer.board_peers(), 1);
    allow(0o700)?;
    Ok(())
}

#[tokio::test]
async fn the_peer_report_counter_survives_restart_and_recovers_after_file_loss() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = peer(dir.path(), Network::new(None).unwrap()).await;
    let invite = first.invite();
    let network = || Network::join(&invite).unwrap().network;
    let path = dir.path().join(COUNTER);
    let post = |peer: &Discovery, at| -> Result<Signed> {
        let service = &peer.running_peer;
        service.publish(at, Contribution::default(), Usage::default());
        let report = service.current_reports(at).latest[&service.endpoint.id()].clone();
        assert_eq!(disk::read::<u64>(&path)?, report.counter);
        Ok(report)
    };
    let at = now();
    let original = post(&first, at)?;
    first.shutdown().await;
    std::fs::remove_file(&path)?;
    let second = peer(dir.path(), network()).await;
    let recovered = post(&second, at)?;
    assert!(recovered.counter > original.counter);
    disk::save(&path, &(u64::MAX - 5))?;
    let ahead = post(&second, at - 30)?;
    assert_eq!(ahead.counter, u64::MAX - 4);
    second.shutdown().await;
    let third = peer(dir.path(), network()).await;
    assert_eq!(post(&third, at - 60)?.counter, ahead.counter + 1);
    third.shutdown().await;
    std::fs::remove_file(&path)?;
    std::fs::remove_file(dir.path().join(BOARD))?;
    let fourth = peer(dir.path(), network()).await;
    let service = &fourth.running_peer;
    let neighbour = SecretKey::generate().public();
    service.neighbours.lock().unwrap().connected(neighbour);
    let local = post(&fourth, at - 90)?;
    service.receive_reports(neighbour, vec![ahead.clone()], false, at - 90)?;
    assert_eq!(
        service.current_reports(at - 90).latest[&service.endpoint.id()].counter,
        local.counter
    );
    assert_eq!(post(&fourth, at - 90)?.counter, ahead.counter + 1);
    std::fs::remove_file(&path)?;
    std::fs::create_dir(&path)?;
    service.publish(at, Contribution::default(), Usage::default());
    assert_eq!(
        service.current_reports(at).latest[&service.endpoint.id()].published,
        at - 90
    );
    Ok(())
}

#[tokio::test]
async fn learning_a_binding_recovers_a_report_refused_before_the_binding_arrived() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let run = |peer: Arc<Discovery>| {
        tokio::spawn(async move { peer.exchange(peer.running_peer.dir()).await.unwrap() })
    };
    let tasks = [run(a.clone()), run(b.clone())];
    let sender = &a.running_peer;
    let reader = &b.running_peer;
    let id = sender.endpoint.id();
    wait(|| sender.report_neighbour(reader.endpoint.id()) && reader.report_neighbour(id)).await;
    let check = async {
        wait(|| reader.network_view().last_board_match.is_some()).await;
        let at = now();
        let report = make(
            &SecretKey::generate(),
            &FleetSecret::load(first.path())?,
            at,
            Contribution::default(),
        );
        reader.receive_peer_report(id, &serde_json::to_vec(&report)?)?;
        assert!(reader.network_view().reports.is_empty());
        sender.fleets.admit(report.author.peer, report.author)?;
        sender.receive_reports(reader.endpoint.id(), vec![report], false, at)?;
        timeout(
            Duration::from_secs(4),
            wait(|| reader.network_view().reports.len() == 1),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { _ = reader.compare_boards() => unreachable!(), result = check => result? }
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::test]
async fn broadcasting_peer_reports_keeps_contributions_reaching_every_neighbour() -> Result<()> {
    let dirs = [
        tempfile::tempdir()?,
        tempfile::tempdir()?,
        tempfile::tempdir()?,
    ];
    let first = peer(dirs[0].path(), Network::new(None).unwrap()).await;
    let join = || Network::join(&first.invite()).unwrap().network;
    let peers = [
        first.clone(),
        peer(dirs[1].path(), join()).await,
        peer(dirs[2].path(), join()).await,
    ];
    let mut tasks = tokio::task::JoinSet::new();
    for peer in peers.iter().cloned() {
        tasks.spawn(async move { peer.exchange(peer.running_peer.dir()).await });
    }
    wait(|| peers.iter().all(|p| p.status(0).neighbours.len() == 2)).await;
    for p in &peers {
        assert!(p.status(0).neighbours.values().all(Option::is_none));
    }
    for p in &peers {
        p.running_peer
            .publish(now(), p.contribution(), Usage::default());
    }
    wait(|| {
        peers
            .iter()
            .all(|p| p.running_peer.network_view().reports.len() == 3)
    })
    .await;
    for p in &peers {
        let peer = p.clone();
        tasks.spawn(async move {
            peer.renew_reports().await;
            Ok(())
        });
        std::fs::write(
            p.running_peer.dir().join("contribution.json"),
            r#"{"cpu_millicores":13}"#,
        )?;
        p.running_peer.limits_changed.notify_one();
    }
    timeout(
        Duration::from_secs(4),
        wait(|| {
            peers.iter().all(|p| {
                let current = p.status(0).neighbours;
                current.len() == 2
                    && current
                        .values()
                        .flatten()
                        .filter(|c| c.cpu_millicores == Some(13))
                        .count()
                        == 2
            })
        }),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_failed_read_when_posting_stops_the_peer_even_if_repaired_before_the_next_poll()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    service.post_for_test();
    let first = service.own_peer_report().unwrap();
    let path = dir.path().join("contribution.json");
    std::fs::write(&path, r#"{"cpu_millicores":0}"#)?;
    service.post_for_test();
    assert_eq!(service.own_peer_report().unwrap(), first);
    std::fs::write(path, "{}")?;
    let error = timeout(Duration::from_secs(5), local.exchange(dir.path()))
        .await?
        .unwrap_err();
    assert!(error.to_string().contains("cpu_millicores"));
    Ok(())
}

#[tokio::test]
async fn status_and_board_agree_on_storage_offered_and_ignore_stored_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let at = now() - 10;
    service.publish(at, local.contribution(), Usage::default());
    let initial_status = local.status(0).contribution.disk_bytes.unwrap();
    let initial_board = service.network_view().reports[0]
        .contribution
        .disk_bytes
        .unwrap();
    assert_eq!(initial_status, initial_board);
    let ranks_before: Vec<_> = (0..10)
        .map(|n| service.keep.archivers(&format!("site-{n}.test")))
        .collect();

    service
        .used
        .store(400_000, std::sync::atomic::Ordering::Relaxed);
    let limits = service.settings.read()?;
    let refreshed = service.local_contribution(&limits, None);
    *service.own_contribution.lock().unwrap() = refreshed.clone();
    service.publish(
        at + 1,
        refreshed,
        Usage {
            stored_bytes: service.used(),
            ..Default::default()
        },
    );
    assert_eq!(
        local.status(0).contribution.disk_bytes,
        Some(initial_status)
    );
    let report = service.network_view().reports.pop().unwrap();
    assert_eq!(report.contribution.disk_bytes, Some(initial_status));
    assert_eq!(report.usage.stored_bytes, 400_000);
    let ranks_after: Vec<_> = (0..10)
        .map(|n| service.keep.archivers(&format!("site-{n}.test")))
        .collect();
    assert_eq!(ranks_before, ranks_after);

    std::fs::write(
        dir.path().join("contribution.json"),
        r#"{"disk_bytes":1000000}"#,
    )?;
    let limits = service.settings.read()?;
    let persisted = service.local_contribution(&limits, None);
    *service.own_contribution.lock().unwrap() = persisted.clone();
    service.publish(
        at + 2,
        persisted,
        Usage {
            stored_bytes: service.used(),
            ..Default::default()
        },
    );
    assert_eq!(local.status(0).contribution.disk_bytes, Some(1_000_000));
    assert_eq!(
        service.network_view().reports[0].contribution.disk_bytes,
        Some(1_000_000)
    );
    Ok(())
}

#[tokio::test]
async fn the_ranking_changes_on_arrival_expiry_and_return_but_not_before_expiry() -> Result<()> {
    let dir = tempfile::tempdir()?;

    let mut network = Network::new(None).unwrap();
    network.test_settings.report_stay_up_seconds = 20.try_into()?;
    let local = peer(dir.path(), network).await;
    let service = &local.running_peer;
    let fleet = FleetSecret::load(dir.path())?;
    let keep = &service.keep;
    let report = |n, when, at| -> Result<()> {
        let key = SecretKey::from_bytes(&[n; 32]);
        let id = key.public();
        service
            .fleets
            .admit(id, SignedFleetBinding::new(&key, &fleet))?;
        service.neighbours.lock().unwrap().connected(id);
        let offer = Contribution {
            disk_bytes: Some(1),
            ..Default::default()
        };
        service.receive_reports(id, vec![make(&key, &fleet, when, offer)], false, at)?;
        Ok(())
    };
    for n in 1..=3 {
        report(n, 105, 105)?;
    }
    let sites = || {
        (0..20)
            .map(|n| keep.archivers(&format!("site-{n}.test")))
            .collect::<Vec<_>>()
    };
    let before = sites();
    report(4, 100, 105)?;
    let after = sites();
    assert!(before.iter().zip(&after).any(|(a, b)| a == b));
    assert!(before.iter().zip(&after).any(|(a, b)| a != b));
    let key = SecretKey::from_bytes(&[4; 32]);
    let mut other = make(
        &key,
        &fleet,
        106,
        Contribution {
            disk_bytes: Some(1),
            ..Default::default()
        },
    );
    other
        .fields
        .insert("software_version".into(), "other".into());
    other.signature = key.sign(&message(
        &other.author,
        other.counter,
        other.published,
        &other.contribution,
        &other.usage,
        &other.fields,
    ));
    service.receive_reports(key.public(), vec![other], false, 106)?;
    assert_eq!(sites(), after);
    assert!(!service.peer_reports.lock().unwrap().latest[&key.public()].same_version());
    report(4, 107, 107)?;
    assert!(service.peer_reports.lock().unwrap().latest[&key.public()].same_version());
    assert_eq!(sites(), after);
    for n in 1..=3 {
        report(n, 110, 110)?;
    }
    drop(service.current_reports(126));
    assert_eq!(sites(), after);
    drop(service.current_reports(127));
    assert_eq!(sites(), before);
    report(4, 128, 128)?;
    assert_eq!(sites(), after);
    Ok(())
}

#[tokio::test]
async fn all_four_rankings_use_the_hardware_and_fleets_in_signed_reports() -> Result<()> {
    use owc_ranking::{Job, Offer, ranking_for};

    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let fleet = FleetSecret::load(dir.path())?;
    let other_fleet = FleetSecret::generate(fleet.network_id);
    let mut board = Vec::new();
    for (n, disk, cpu, ram) in [
        (1, 8192, 1, 8),
        (2, 128, 16, 32),
        (3, 4096, 32, 64),
        (4, 1024, 32, 1),
        (5, 0, 8, 16),
    ] {
        let key = SecretKey::from_bytes(&[n; 32]);
        let id = key.public();
        let fleet = if n == 2 { &other_fleet } else { &fleet };
        let binding = SignedFleetBinding::new(&key, fleet);
        service.fleets.admit(id, binding)?;
        service.neighbours.lock().unwrap().connected(id);
        let offer = Offer {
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
            fleet: binding.binding.fleet_id.to_string(),
            storage: disk << 30,
            cpu_millicores: cpu * 1000,
            memory_bytes: ram << 30,
            renders_pages: true,
        };
        let contribution = Contribution {
            disk_bytes: (disk > 0).then_some(offer.storage),
            cpu_millicores: Some(offer.cpu_millicores),
            memory_bytes: Some(offer.memory_bytes),
            ..Default::default()
        };
        service.receive_reports(id, vec![make(&key, fleet, 105, contribution)], false, 105)?;
        board.push(offer);
    }
    let board = owc_ranking::Board::from(board);
    let keep = &service.keep;
    assert_eq!(keep.board().peers_for_everything().0.len(), 4);
    let laptop = SecretKey::from_bytes(&[2; 32]).public();
    for n in 0..16 {
        let site = format!("site-{n}.test");
        let expected = |job, count| {
            ranking_for(&board, job, site.as_bytes())
                .into_iter()
                .take(count)
                .map(|id| id.parse::<EndpointId>().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(keep.archivers(&site), expected(Job::Archive, 3));
        assert!(keep.archivers(&site)[..2].contains(&laptop));
        assert_eq!(keep.indexers(&site), expected(Job::Index, 3));
        assert_eq!(keep.dispatchers(&site), expected(Job::Dispatch, 3));
        assert_eq!(
            keep.fetch_ranking(site.as_bytes()),
            expected(Job::Fetch, board.len())
        );
    }
    Ok(())
}

#[tokio::test]
async fn newer_fleet_version_only_follows_active_peers_in_own_fleet() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let own_fleet = FleetSecret::load(dir.path())?;
    let other_fleet = FleetSecret::generate(own_fleet.network_id);
    let now = service.report_time().seconds;

    let post = |key: &SecretKey, fleet: &FleetSecret, version: &str, counter: u64| -> Result<()> {
        let id = key.public();
        service
            .fleets
            .admit(id, SignedFleetBinding::new(key, fleet))?;
        service.neighbours.lock().unwrap().connected(id);
        let mut report = make(key, fleet, counter, Contribution::default());
        report.published = now;
        report
            .fields
            .insert("software_version".into(), version.into());
        report.signature = key.sign(&message(
            &report.author,
            report.counter,
            report.published,
            &report.contribution,
            &report.usage,
            &report.fields,
        ));
        service.receive_reports(id, vec![report], false, now)?;
        Ok(())
    };

    let outsider = SecretKey::from_bytes(&[91; 32]);
    post(&outsider, &other_fleet, "9.9.9", 1)?;
    assert_eq!(service.newer_fleet_version("0.1.20"), None);

    let mate_a = SecretKey::from_bytes(&[92; 32]);
    post(&mate_a, &own_fleet, "0.1.20", 1)?;
    assert_eq!(service.newer_fleet_version("0.1.20"), None);

    post(&mate_a, &own_fleet, "0.2.0", 2)?;
    assert_eq!(
        service.newer_fleet_version("0.1.20"),
        Some("0.2.0".to_owned())
    );

    let mate_b = SecretKey::from_bytes(&[93; 32]);
    post(&mate_b, &own_fleet, "0.3.0", 1)?;
    assert_eq!(
        service.newer_fleet_version("0.1.20"),
        Some("0.3.0".to_owned())
    );

    service.fleets.remove(mate_b.public())?;
    assert_eq!(
        service.newer_fleet_version("0.1.20"),
        Some("0.2.0".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn a_report_gives_the_disk_level_only_at_a_renewal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let posted = || {
        let ranked = service.keep.board().board[0].slow_disk;
        (service.network_view().reports[0].slow_disk, ranked)
    };
    let level = |slow| {
        let saved =
            serde_json::json!({"file_system": 1, "slow": slow, "tested": 1, "disagreed": 0});
        *service.disk_level.lock().unwrap() = serde_json::from_value(saved).unwrap();
    };
    service.post_for_test();
    assert_eq!(posted(), (None, false));
    for (slow, before) in [(true, (None, false)), (false, (Some(true), true))] {
        level(slow);
        let (at, usage) = (service.report_time().seconds, Usage::default());
        let mut reports = service.peer_reports.lock().unwrap();
        let contribution = reports.latest[&service.endpoint.id()].contribution.clone();
        service.post(&mut reports, at, contribution, usage, Post::Update, None);
        drop(reports);
        assert_eq!(posted(), before);
        service.post_for_test();
        assert_eq!(posted(), (Some(slow), slow));
    }
    Ok(())
}

#[tokio::test]
async fn a_report_gives_the_steady_connection_only_at_a_renewal_and_only_from_the_record()
-> Result<()> {
    use crate::running_peer::uptime::Uptime;
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let own = service.endpoint.id();
    let posted = || service.network_view().reports[0].connection;
    let ranked = || service.keep.board().board[0].connection;
    let update = || {
        let (at, usage) = (service.report_time().seconds, Usage::default());
        let mut reports = service.peer_reports.lock().unwrap();
        let contribution = reports.latest[&own].contribution.clone();
        service.post(&mut reports, at, contribution, usage, Post::Update, None);
    };
    service.post_for_test();
    assert_eq!((posted(), ranked()), (None, None));
    *service.uptime.lock().unwrap() = Uptime::with_connection(dir.path(), Connection::Direct);
    update();
    assert_eq!(posted(), None);
    service.post_for_test();
    assert_eq!((posted(), ranked()), (Some(Connection::Direct), Some(2)));
    *service.uptime.lock().unwrap() = Uptime::with_connection(dir.path(), Connection::Relayed);
    update();
    assert_eq!(posted(), Some(Connection::Direct));
    service.post_for_test();
    assert_eq!((posted(), ranked()), (Some(Connection::Relayed), Some(0)));
    let clock = crate::browser::Clock::default();
    *service.uptime.lock().unwrap() = Uptime::open(&dir.path().join("lost"), &clock, None);
    service.post_for_test();
    assert_eq!((posted(), ranked()), (None, None));
    Ok(())
}

#[tokio::test]
async fn at_most_four_of_a_hundred_known_peers_are_asked_and_none_before_their_reports_are_overdue()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut network = Network::new(None).unwrap();
    network.test_settings.report_stay_up_seconds = 20.try_into()?;
    let local = peer(dir.path(), network).await;
    let service = &local.running_peer;
    let fleet = FleetSecret::load(dir.path())?;
    let keys: Vec<_> = (0..100).map(|_| SecretKey::generate()).collect();
    let bindings: Vec<_> = keys
        .iter()
        .map(|key| SignedFleetBinding::new(key, &fleet).into())
        .collect();
    for batch in bindings.chunks(BATCH) {
        service.fleets.learn(batch, true)?;
    }
    let asked_at = |time| {
        service.peer_reports.lock().unwrap().time = Some(time);
        service.overdue_peers().len()
    };
    for key in &keys {
        let report = make(key, &fleet, 100, Contribution::default());
        let latest = &mut service.peer_reports.lock().unwrap().latest;
        latest.insert(key.public(), report);
    }
    assert_eq!(asked_at(110), 0);
    assert_eq!(asked_at(111), 4);
    assert_eq!(asked_at(120), 4);
    for key in &keys {
        service.neighbours.lock().unwrap().connected(key.public());
    }
    assert_eq!(asked_at(120), 0);
    Ok(())
}

#[test]
fn clearing_a_no_answer_note_waits_longer_each_time_until_an_hour_passes() {
    let mut clear = None;
    let mut at = 100;
    for (counter, delay) in [0, 60, 120, 240, 300, 300].into_iter().enumerate() {
        let counter = counter as u64;
        let next = Clearing::next(clear.as_ref(), counter, at, 300);
        assert!(!next.due(counter, at + delay - 1));
        assert!(next.due(counter, at + delay));
        assert!(!next.due(counter + 1, at + delay));
        clear = Some(next);
        at += delay;
    }
    assert!(Clearing::next(clear.as_ref(), 9, at + 3600, 300).due(9, at + 3600));
}

#[test]
fn a_full_report_with_no_answer_notes_still_fits_in_a_broadcast() -> Result<()> {
    use owc_control::reports::{CpuUsage, MemoryUsage};
    let key = SecretKey::from_bytes(&[4; 32]);
    let fleet_key = SecretKey::from_bytes(&[5; 32]);
    let network = [255; 32];
    let proof = fleet_key.sign(&[b"owc:fleet-secret:".as_slice(), &network].concat());
    let secret = [network, fleet_key.to_bytes()].concat();
    let fleet = FleetSecret::decode(&[secret.as_slice(), &proof.to_bytes()].concat())?;
    let author = SignedFleetBinding::new(&key, &fleet);
    let mut fields = fields(true, None, Some(Connection::Relayed));
    fields.insert("not_ready".into(), "Archive,Index,Dispatch,Fetch".into());
    fields.insert(HOLDS_INDEX.into(), "yes".into());
    fields.insert(HOLDS_ARCHIVE.into(), "yes".into());
    fields.insert(DATA_CENTRE.into(), "yes".into());
    fields.insert(SLOW_DISK.into(), "yes".into());
    fields.insert(RENEWAL.into(), u64::MAX.to_string());
    fields.insert(RELIABILITY_STEP.into(), "3".into());
    fields.insert(TOTAL_STEP.into(), "447".into());
    let sketch = STANDARD_NO_PAD.encode([u8::MAX; owc_ranking::PLACES]);
    fields.insert(SKETCH.into(), sketch);
    let notes = (1..=40)
        .map(|n| {
            let peer = SecretKey::from_bytes(&[n; 32]).public();
            STANDARD_NO_PAD.encode(no_answer_note(peer, u64::MAX))
        })
        .collect::<Vec<_>>();
    fields.insert(NO_ANSWER.into(), notes.join(","));
    let elapsed_ms = (MAX_PERIOD + 120) * 1000;
    let report = Signed::new(
        &key,
        author,
        u64::MAX,
        u64::MAX,
        Contribution {
            cpu_millicores: Some(MAX_CORES * 1000),
            memory_bytes: Some(MAX_BYTES),
            disk_bytes: Some(MAX_BYTES),
            ip_country: Some("FI".into()),
            ..Default::default()
        },
        Usage {
            stored_bytes: MAX_BYTES,
            cpu: Some(CpuUsage {
                elapsed_ms,
                cpu_ms: elapsed_ms * MAX_CORES,
                contributed_millicore_ms: elapsed_ms * MAX_CORES * 1000,
            }),
            memory: Some(MemoryUsage {
                elapsed_ms,
                resident_bytes: MAX_BYTES,
                contributed_bytes: MAX_BYTES,
            }),
        },
        fields,
    );
    let count = report.no_answer_notes().count();
    assert!(count >= 11);
    assert!(serde_json::to_vec(&report)?.len() <= MAX_REPORT);
    assert_eq!(report.fields[NO_ANSWER], notes[..count].join(","));
    report.verify(network, u64::MAX, FRESH)?;
    let mut more = report;
    more.fields
        .insert(NO_ANSWER.into(), notes[..=count].join(","));
    more.signature = key.sign(&message(
        &more.author,
        more.counter,
        more.published,
        &more.contribution,
        &more.usage,
        &more.fields,
    ));
    assert!(serde_json::to_vec(&more)?.len() > MAX_REPORT);
    Ok(())
}

#[tokio::test]
async fn one_note_is_enough_until_the_peer_renews() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = peer(dir.path(), Network::new(None).unwrap()).await;
    let join = || Network::join(&first.invite()).unwrap().network;
    let b = tempfile::tempdir()?;
    let c = tempfile::tempdir()?;
    let second = peer(b.path(), join()).await;
    let third = peer(c.path(), join()).await;
    let [a, b, c] = [
        &first.running_peer,
        &second.running_peer,
        &third.running_peer,
    ];
    let share = |from: &RunningPeer, to: &RunningPeer| -> Result<()> {
        let id = from.endpoint.id();
        to.fleets.admit(id, from.fleets.own)?;
        to.neighbours.lock().unwrap().connected(id);
        to.receive_peer_report(id, &from.own_peer_report().unwrap())
    };
    for p in [a, b, c] {
        p.post_for_test();
    }
    share(c, a)?;
    share(c, b)?;
    let id = c.endpoint.id();
    let counter = c.renewal_number(id);
    a.no_answer(id, counter);
    a.post_for_test();
    share(a, b)?;
    let before = b.own_peer_report();
    b.no_answer(id, counter);
    assert_eq!(b.own_peer_report(), before);
    assert!(b.current_reports(now()).noted(id, counter.unwrap()));
    share(a, c)?;
    assert!(
        c.current_reports(now())
            .clearing
            .as_ref()
            .unwrap()
            .due(counter.unwrap(), now())
    );
    c.post_for_test();
    share(c, b)?;
    b.no_answer(id, counter);
    assert_eq!(b.own_peer_report(), before);
    b.no_answer(id, c.renewal_number(id));
    assert_ne!(b.own_peer_report(), before);
    Ok(())
}

#[tokio::test]
async fn a_leaving_peer_posts_again_when_it_gains_or_hands_over_its_last_site() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let store = Arc::new(owc_crawl::CrawlStore::new(
        owc_store::Store::open(dir.path())?,
        owc_store::Readers::new(),
    ));
    service.writer.set(Arc::downgrade(&store)).unwrap();
    service.own_contribution.lock().unwrap().disk_bytes = Some(0);
    let reporting = local.reporting();
    assert_eq!(service.handing_over(), 0);
    let changes = async {
        let site = "example.com";
        store.with_store(|s| {
            s.select_storage(site, true)?;
            let record = owc_store::CaptureRecord::new("https://example.com/", 1, "terms");
            let capture = s.prepare(record, None, None)?;
            s.archive_group(&[capture])?;
            s.seal()
        })?;
        service.report_changed.notify_one();
        wait(|| service.handing_over() == 1).await;
        store.with_store(|s| s.let_go(site, &s.sealed_chunks(site)?))?;
        service.report_changed.notify_one();
        wait(|| service.handing_over() == 0).await;
        assert_eq!(service.board_peers(), 1);
        Ok(())
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = changes => result,
    }
}

#[tokio::test]
async fn posting_another_note_does_not_clear_one_about_this_peer_early() -> Result<()> {
    let dirs = [
        tempfile::tempdir()?,
        tempfile::tempdir()?,
        tempfile::tempdir()?,
    ];
    let author = peer(dirs[0].path(), Network::new(None).unwrap()).await;
    let join = || Network::join(&author.invite()).unwrap().network;
    let target = peer(dirs[1].path(), join()).await;
    let other = peer(dirs[2].path(), join()).await;
    let [a, b, c] = [
        &author.running_peer,
        &target.running_peer,
        &other.running_peer,
    ];
    let time = PERIOD + b.report_offset() % PERIOD + 60;
    let advance = |at| {
        for p in [a, b, c] {
            p.peer_reports.lock().unwrap().time = Some(at);
        }
        b.report_changed.notify_one();
    };
    advance(time);
    for p in [a, b, c] {
        p.publish(time, Contribution::default(), Usage::default());
    }
    let share = |from: &RunningPeer, to: &RunningPeer| -> Result<()> {
        let id = from.endpoint.id();
        to.fleets.admit(id, from.fleets.own)?;
        to.neighbours.lock().unwrap().connected(id);
        to.receive_peer_report(id, &from.own_peer_report().unwrap())
    };
    let id = b.endpoint.id();
    let changes = async {
        share(c, b)?;
        let mut at = time;
        for delay in [0, 60, 120] {
            share(b, a)?;
            let number = b.renewal_number(id).unwrap();
            a.no_answer(id, Some(number));
            share(a, b)?;
            if delay == 60 {
                let previous = b.own_peer_report();
                let other_id = c.endpoint.id();
                b.no_answer(other_id, b.renewal_number(other_id));
                assert_ne!(b.own_peer_report(), previous);
                share(b, a)?;
                let seen = a.renewal_number(id).unwrap();
                assert!(a.current_reports(at).noted(id, seen));
            }
            if delay > 0 {
                advance(at + delay - 1);
                assert!(
                    !b.current_reports(at)
                        .clearing
                        .as_ref()
                        .unwrap()
                        .due(number, at + delay - 1)
                );
                assert_eq!(b.renewal_number(id), Some(number));
            }
            at += delay;
            advance(at);
            wait(|| b.renewal_number(id) != Some(number)).await;
        }
        anyhow::Ok(())
    };
    tokio::select! {
        _ = target.renew_reports() => unreachable!(),
        result = changes => result,
    }
}

#[tokio::test]
async fn board_saves_are_grouped_and_a_failed_save_is_retried() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let discovery = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &discovery.running_peer;
    let path = dir.path().join(BOARD);
    let saved = || disk::read::<Vec<Signed>>(&path);
    tokio::time::pause();
    let mut comparing = Box::pin(service.compare_boards());
    let mut compare = async || {
        tokio::select! {
            biased;
            _ = &mut comparing => unreachable!(),
            _ = tokio::time::sleep(COMPARISON + Duration::from_millis(1)) => (),
        }
    };
    service.post_for_test();
    assert!(!path.exists());
    std::fs::create_dir(&path)?;
    compare().await;
    std::fs::remove_dir(&path)?;
    compare().await;
    assert_eq!(saved()?.len(), 1);

    let key = SecretKey::generate();
    let fleet = FleetSecret::load(dir.path())?;
    let id = key.public();
    service
        .fleets
        .admit(id, SignedFleetBinding::new(&key, &fleet))?;
    service.neighbours.lock().unwrap().connected(id);
    let at = now();
    let receive = |when, disk_bytes| {
        let report = make(
            &key,
            &fleet,
            when,
            Contribution {
                disk_bytes: Some(disk_bytes),
                ..Default::default()
            },
        );
        service.receive_reports(id, vec![report], false, at)
    };
    receive(at - 4, 10)?;
    assert_eq!(saved()?.len(), 1);
    compare().await;
    assert_eq!(saved()?.len(), 2);
    let previous = std::fs::read(&path)?;
    receive(at - 3, 20)?;
    service.no_answer(id, service.renewal_number(id));
    compare().await;
    assert_eq!(std::fs::read(&path)?, previous);
    service.post_for_test();
    compare().await;
    assert_ne!(std::fs::read(&path)?, previous);
    receive(at - 2, 0)?;
    compare().await;
    assert!(saved()?.iter().any(Signed::leaving));
    receive(at - 1, 10)?;
    compare().await;
    assert!(!saved()?.iter().any(Signed::leaving));
    receive(at, 30)?;
    drop(comparing);
    tokio::time::resume();
    discovery.shutdown().await;
    assert!(
        saved()?
            .iter()
            .any(|r| r.author.peer == id && r.counter == at)
    );
    Ok(())
}

#[tokio::test]
async fn the_first_and_last_archive_and_tables_change_the_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let store = Arc::new(owc_crawl::CrawlStore::new(
        owc_store::Store::open(dir.path())?,
        owc_store::Readers::new(),
    ));
    service.writer.set(Arc::downgrade(&store)).unwrap();
    let reporting = local.reporting();
    let holds = |archive: &str, index: &str| {
        let reports = service.peer_reports.lock().unwrap();
        let fields = &reports.latest[&service.endpoint.id()].fields;
        fields.get("holds_archive").map(String::as_str) == Some(archive)
            && fields.get("holds_index").map(String::as_str) == Some(index)
    };
    assert!(holds("no", "no"));
    let changes = async {
        let site = "example.com";
        store.with_store(|s| {
            s.select_storage(site, true)?;
            let record = owc_store::CaptureRecord::new("https://example.com/", 1, "terms");
            let capture = s.prepare(record, None, None)?;
            s.archive_group(&[capture])?;
            s.seal()
        })?;
        wait(|| holds("yes", "no")).await;
        service.save_board(false);
        let board: Vec<Signed> = disk::read(&dir.path().join(BOARD))?;
        assert_eq!(board[0].flag(HOLDS_ARCHIVE), Some(true));
        let last = service.own_peer_report();
        store.with_store(|s| {
            for n in 2..12 {
                let record = owc_store::CaptureRecord::new("https://example.com/", n, "terms");
                let capture = s.prepare(record, None, None)?;
                s.archive_group(&[capture])?;
            }
            s.seal()
        })?;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert_eq!(last, service.own_peer_report());
        let _builder = owc_store::RowsBuilder::start_with(
            dir.path().into(),
            store.readers().clone(),
            Default::default(),
            |error| panic!("{error}"),
        );
        wait(|| holds("yes", "yes")).await;
        let posted = Instant::now();
        store.with_store(|s| s.retain_index(site, &s.sealed_chunks(site)?))?;
        service.report_changed.notify_one();
        wait(|| holds("no", "yes")).await;
        assert!(posted.elapsed() >= Duration::from_millis(500));
        store.with_store(|s| s.let_go(site, &s.sealed_chunks(site)?))?;
        wait(|| holds("no", "no")).await;
        Ok(())
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(9), changes) => result?,
    }
}

#[tokio::test]
async fn only_a_renewal_changes_the_step_the_total_and_the_sketch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let own = service.endpoint.id();
    let numbers = || {
        let reports = service.peer_reports.lock().unwrap();
        let report = &reports.latest[&own];
        (
            report.number::<u8>(RELIABILITY_STEP),
            report
                .number::<u16>(TOTAL_STEP)
                .map(owc_ranking::total_bytes),
            report.sketch(),
        )
    };
    let post = |post, stored_bytes| {
        let contribution = Contribution {
            cpu_millicores: Some(1000),
            memory_bytes: Some(2 << 30),
            disk_bytes: Some(1 << 30),
            ..Default::default()
        };
        let usage = Usage {
            stored_bytes,
            ..Default::default()
        };
        service.publish_report(service.report_time(), contribution, usage, post, None);
    };
    let sketch = |sizes: &[(&str, u64)]| {
        let mut sketch = [0; owc_ranking::PLACES];
        for (key, bytes) in sizes {
            owc_ranking::add_segment(&mut sketch, key, *bytes);
        }
        sketch
    };
    let renewal = |sizes: &[(&str, u64)]| Post::Renewal {
        sketch: Some(Box::new(sketch(sizes))),
    };
    let (a, b, c) = (
        ("a.com", 1_000_000),
        ("b.com", 3_000_000),
        ("c.com", 9_000_000),
    );
    let near = |total: Option<u64>, bytes: u64| {
        assert!(
            (bytes * 3 / 4..=bytes * 5 / 4).contains(&total.unwrap()),
            "{total:?}"
        );
    };
    service.post_for_test();
    assert_eq!(numbers(), (Some(1), None, None));
    post(renewal(&[a]), 500);
    assert_eq!(
        numbers(),
        (Some(1), None, Some(sketch(&[a]))),
        "nothing to compare"
    );

    let key = SecretKey::generate();
    let fleet = FleetSecret::load(dir.path())?;
    let binding = SignedFleetBinding::new(&key, &fleet);
    service.fleets.admit(key.public(), binding)?;
    let mut other = make(&key, &fleet, now(), Contribution::default());
    other.contribution.disk_bytes = Some(1 << 30);
    other.usage.stored_bytes = 100_000;
    let held = STANDARD_NO_PAD.encode(sketch(&[a, b]));
    other.fields.insert(SKETCH.into(), held);
    {
        let mut reports = service.peer_reports.lock().unwrap();
        reports.last_match = Some((key.public(), now(), blake3::hash(b"board")));
        reports.latest.insert(key.public(), other.clone());
    }
    let clock = crate::browser::Clock::default();
    let steady = crate::running_peer::uptime::Uptime::open(dir.path(), &clock, Some([24; 30]));
    *service.uptime.lock().unwrap() = steady;
    post(Post::Update, 900_000);
    post(
        Post::NoAnswer(no_answer_note(key.public(), other.counter)),
        1,
    );
    assert_eq!(numbers(), (Some(1), None, Some(sketch(&[a]))));
    post(renewal(&[c]), 1);
    let (step, total, held) = numbers();
    assert_eq!((step, held), (Some(3), Some(sketch(&[c]))));
    near(total, 5 * 13_000_000);

    let latest = |change: fn(&mut BTreeMap<EndpointId, Signed>, EndpointId)| {
        change(
            &mut service.peer_reports.lock().unwrap().latest,
            key.public(),
        );
    };
    latest(|latest, id| latest.get_mut(&id).unwrap().contribution.disk_bytes = Some(0));
    post(renewal(&[c]), 1);
    near(numbers().1, 5 * 13_000_000);
    latest(|latest, id| drop(latest.remove(&id)));
    post(renewal(&[c]), 1);
    let left = numbers().1;
    near(left, 5 * 9_000_000);

    service.save_board(true);
    *service.peer_reports.lock().unwrap() = Reports::default();
    service.load_board();
    service.post_for_test();
    assert_eq!(numbers(), (Some(3), left, Some(sketch(&[c]))));
    post(renewal(&[a, b, c]), 1);
    near(numbers().1, 5 * 13_000_000);
    assert!(numbers().1 > left, "a start votes from the saved board");
    Ok(())
}

#[tokio::test]
async fn a_total_that_leaves_the_plan_alone_wakes_nobody() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let keep = &local.running_peer.keep;
    let board = |totals: [u16; 3], step| {
        let offers = totals.into_iter().zip(1..).map(|(total, n)| {
            let key = SecretKey::from_bytes(&[n; 32]);
            owc_ranking::Offer {
                id: key.public().to_string(),
                fleet: "fleet".into(),
                storage: 100 << 30,
                cpu_millicores: 1000,
                memory_bytes: 2 << 30,
                renders_pages: true,
                reliability_step: Some(step),
                total_step: Some(total),
                holds_archive: None,
                holds_index: None,
                not_ready: Vec::new(),
                no_answer: false,
                data_centre: false,
                displaced: false,
                connection: None,
                slow_disk: false,
            }
        });
        keep.refresh(offers.collect());
    };
    let mut changes = keep.board_view();
    board([268, 268, 268], 1);
    changes.borrow_and_update();
    board([268, 268, 400], 1);
    board([0, 268, 400], 1);
    assert!(!changes.has_changed()?);
    board([0, 0, 400], 1);
    assert!(changes.has_changed()?);
    changes.borrow_and_update();
    board([0, 0, 400], 2);
    assert!(!changes.has_changed()?, "the order is the same");
    board([0, 0, 400], 3);
    assert!(changes.has_changed()?);
    Ok(())
}

#[tokio::test]
async fn a_start_posts_a_sketch_of_what_the_peer_holds_or_held_in_the_last_three_days() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let store = Arc::new(owc_crawl::CrawlStore::new(
        owc_store::Store::open(dir.path())?,
        owc_store::Readers::new(),
    ));
    service.writer.set(Arc::downgrade(&store)).unwrap();
    service.post_with_storage(Some(1 << 30));
    let sites: Vec<_> = (0..20).map(|n| format!("site-{n}.com")).collect();
    for site in &sites {
        store.with_store(|s| {
            s.select_storage(site, true)?;
            let record = owc_store::CaptureRecord::new(&format!("https://{site}/"), 1, "terms");
            let capture = s.prepare(record, None, None)?;
            s.archive_group(&[capture])
        })?;
    }
    let sketch = |sites: &[(String, u64)]| {
        let mut sketch = Box::new([0; owc_ranking::PLACES]);
        for (site, bytes) in sites {
            owc_ranking::add_segment(&mut sketch, site, *bytes);
        }
        Some(sketch)
    };
    store.with_store(|s| s.seal())?;
    let held: Vec<_> = sites
        .iter()
        .map(|site| Ok((site.clone(), store.with_store(|s| s.archive_bytes(site))?)))
        .collect::<Result<_>>()?;
    let at = now();
    let set_time = |time| service.peer_reports.lock().unwrap().time = Some(time);
    set_time(at);
    service.post_for_test();
    let posted = || service.peer_reports.lock().unwrap().latest[&service.endpoint.id()].sketch();
    assert_eq!(posted(), sketch(&held).map(|sketch| *sketch));
    let site = &sites[0];
    store.with_store(|s| s.let_go(site, &s.sealed_chunks(site)?))?;
    set_time(at + 100);
    let file = dir.path().join(HELD);
    std::fs::remove_file(&file)?;
    std::fs::create_dir_all(file.join("blocked"))?;
    assert_eq!(service.archive_sketch(), sketch(&held));
    assert_eq!(service.archive_sketch(), sketch(&held), "nothing was saved");
    std::fs::remove_dir_all(&file)?;
    assert_eq!(service.archive_sketch(), sketch(&held));
    assert!(std::fs::read_to_string(&file)?.contains(site));
    set_time(at + 99 + FRESH);
    assert_eq!(service.archive_sketch(), sketch(&held));
    set_time(at + 100 + FRESH);
    assert_eq!(service.archive_sketch(), sketch(&held[1..]));
    Ok(())
}

#[tokio::test]
async fn a_peer_posts_its_first_total_once_as_soon_as_its_board_matches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let own = service.endpoint.id();
    let state = || {
        let reports = service.peer_reports.lock().unwrap();
        let total = reports.latest[&own].number::<u16>(TOTAL_STEP);
        (reports.posts, total)
    };
    let reporting = local.reporting();
    let changes = async {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let (posts, total) = state();
        assert_eq!(total, None);
        let key = SecretKey::generate();
        let fleet = FleetSecret::load(dir.path())?;
        let binding = SignedFleetBinding::new(&key, &fleet);
        service.fleets.admit(key.public(), binding)?;
        let mut holder = make(&key, &fleet, now(), Contribution::default());
        holder.contribution.disk_bytes = Some(1 << 30);
        holder.fields.insert(HOLDS_ARCHIVE.into(), "yes".into());
        let put = |holder: &Signed| {
            let mut reports = service.peer_reports.lock().unwrap();
            reports.last_match = Some((key.public(), now(), blake3::hash(b"board")));
            reports.latest.insert(key.public(), holder.clone());
        };
        let mut sketch = [0; owc_ranking::PLACES];
        owc_ranking::add_segment(&mut sketch, "example.com", 1 << 20);
        let sketch = STANDARD_NO_PAD.encode(sketch);
        holder.fields.insert(SKETCH.into(), sketch);
        put(&holder);
        wait(|| state().1.is_some()).await;
        assert_eq!(state().0, posts + 1);
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(state().0, posts + 1);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(15), changes) => result?,
    }
}

#[tokio::test]
async fn a_peer_that_returns_with_a_lower_step_posts_it_once_at_once() -> Result<()> {
    use crate::running_peer::uptime::Uptime;
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let own = service.endpoint.id();
    let state = || {
        let reports = service.peer_reports.lock().unwrap();
        let step = reports.latest[&own].number::<u8>(RELIABILITY_STEP);
        (reports.posts, step)
    };
    let uptime = |days| -> Result<()> {
        let dir = tempfile::tempdir()?;
        *service.uptime.lock().unwrap() = Uptime::confirmed_days(dir.path(), days);
        Ok(())
    };
    uptime([24; 30])?;
    let reporting = local.reporting();
    let changes = async {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let posts = state().0;
        assert_eq!(state().1, Some(3));
        uptime([24; 30])?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(state(), (posts, Some(3)));
        uptime([0; 30])?;
        wait(|| state().1 == Some(0)).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(state(), (posts + 1, Some(0)));
        uptime([24; 30])?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(state(), (posts + 1, Some(0)));
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(20), changes) => result?,
    }
}

#[tokio::test]
async fn a_peer_forgets_old_segments_once_its_clock_is_checked_without_a_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = unchecked_peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let store = Arc::new(owc_crawl::CrawlStore::new(
        owc_store::Store::open(dir.path())?,
        owc_store::Readers::new(),
    ));
    service.writer.set(Arc::downgrade(&store)).unwrap();
    let file = dir.path().join(HELD);
    let left = now() - FRESH - 10;
    let held = format!(r#"[{{}},{{"gone.com":[1000,{left}]}}]"#);
    std::fs::write(&file, held)?;
    let remembers = || std::fs::read_to_string(&file).unwrap().contains("gone.com");
    let posts = || service.peer_reports.lock().unwrap().posts;
    let reporting = local.reporting();
    let changes = async {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let before = posts();
        assert!(remembers());
        service.clock.lock().unwrap().checked(0);
        wait(|| !remembers()).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(posts(), before);
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(30), changes) => result?,
    }
}

#[tokio::test]
async fn a_segment_that_cannot_be_read_counts_as_last_known_beside_the_rest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = peer(dir.path(), Network::new(None).unwrap()).await;
    let service = &local.running_peer;
    let store = Arc::new(owc_crawl::CrawlStore::new(
        owc_store::Store::open(dir.path())?,
        owc_store::Readers::new(),
    ));
    service.writer.set(Arc::downgrade(&store)).unwrap();
    let sites = ["missing.com", "damaged.com", "fine.com"];
    for site in sites {
        store.with_store(|s| {
            s.select_storage(site, true)?;
            let record = owc_store::CaptureRecord::new(&format!("https://{site}/"), 1, "terms");
            let capture = s.prepare(record, None, None)?;
            s.archive_group(&[capture])?;
            s.seal_site(site)
        })?;
    }
    let whole = service.archive_sketch().unwrap();
    let file = |site| Ok::<_, anyhow::Error>(store.with_store(|s| s.sealed_files(site))?.remove(0));
    std::fs::remove_file(file("missing.com")?)?;
    let damaged = file("damaged.com")?;
    let bytes = std::fs::read(&damaged)?;
    std::fs::write(&damaged, [&[bytes[0] ^ 1], &bytes[1..]].concat())?;
    let stamp = owc_store::Stamp::read(&damaged)?;
    let kept = owc_store::kept_file(dir.path(), store.with_store(|s| s.segments()), &damaged);
    store.with_store(|s| s.report_damage(&kept.unwrap(), Some(stamp)));
    assert!(store.with_store(|s| s.damaged("damaged.com")));
    assert_eq!(service.archive_sketch().unwrap(), whole);
    service.peer_reports.lock().unwrap().time = Some(now() + 2 * FRESH);
    assert_eq!(service.archive_sketch().unwrap(), whole);

    std::fs::remove_file(dir.path().join(HELD))?;
    *service.held.lock().unwrap() = None;
    let mut fine = Box::new([0; owc_ranking::PLACES]);
    let bytes = store.with_store(|s| s.archive_bytes("fine.com"))?;
    owc_ranking::add_segment(&mut fine, "fine.com", bytes);
    assert_eq!(service.archive_sketch().unwrap(), fine);
    Ok(())
}

#[tokio::test]
async fn locked_peer_publishes_its_lock_reason_on_the_board_while_staying_outside_dispatch_and_fetch()
-> Result<()> {
    use owc_control::{BrowserCheck, LockReason, PeerLock};

    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let a = peer(first.path(), Network::new(None).unwrap()).await;
    let b = peer(second.path(), Network::join(&a.invite()).unwrap().network).await;
    let a_id = a.running_peer.endpoint.id();
    let b_id = b.running_peer.endpoint.id();
    a.running_peer
        .fleets
        .admit(b_id, b.running_peer.fleets.own)?;
    b.running_peer
        .fleets
        .admit(a_id, a.running_peer.fleets.own)?;
    a.running_peer.neighbours.lock().unwrap().connected(b_id);
    b.running_peer.neighbours.lock().unwrap().connected(a_id);
    b.running_peer.set_browser_check(BrowserCheck {
        version: "test".into(),
        page: Some("https://example.test/".into()),
        browser: Some("chrome".into()),
        checked_at: Some(now()),
        ..Default::default()
    });
    b.running_peer.post_for_test();

    let share_from_a = || -> Result<()> {
        let bytes = a.running_peer.own_peer_report().unwrap();
        b.running_peer.receive_peer_report(a_id, &bytes)?;
        Ok(())
    };

    let check_case = |check: BrowserCheck,
                      expected_renders: bool,
                      expected_reason: Option<LockReason>|
     -> Result<()> {
        a.running_peer.set_browser_check(check);
        a.running_peer.post_for_test();
        share_from_a()?;
        let view = b.running_peer.network_view();
        let report = view
            .reports
            .iter()
            .find(|report| report.peer_id == a_id.to_string())
            .unwrap();
        assert_eq!(report.renders_pages, expected_renders);
        assert_eq!(report.lock_reason, expected_reason);
        let board = b.running_peer.keep.board();
        let dispatchers = board.dispatchers("example.test");
        let fetchers = board.ask_first(Job::Fetch, b"https://example.test/");
        let archivers = board.ask_first(Job::Archive, b"example.test");
        let indexers = board.ask_first(Job::Index, b"example.test");
        assert!(archivers.contains(&a_id));
        assert!(indexers.contains(&a_id));
        assert_eq!(dispatchers.contains(&a_id), expected_renders);
        assert_eq!(fetchers.contains(&a_id), expected_renders);
        Ok(())
    };

    check_case(
        BrowserCheck {
            version: "test".into(),
            checked_at: None,
            ..Default::default()
        },
        false,
        None,
    )?;

    check_case(
        BrowserCheck {
            version: "test".into(),
            page: Some("https://example.test/".into()),
            browser: Some("chrome".into()),
            checked_at: Some(now()),
            clock_problem: Some(PeerLock::wrong_clock(None).refusal()),
            clock_difference: Some(7200),
            lock: Some(PeerLock::wrong_clock(None)),
            ..Default::default()
        },
        false,
        Some(LockReason::WrongClock),
    )?;

    check_case(
        BrowserCheck {
            version: "test".into(),
            checked_at: Some(now()),
            lock: Some(PeerLock::browser_broken()),
            ..Default::default()
        },
        false,
        Some(LockReason::BrowserBroken),
    )?;

    check_case(
        BrowserCheck {
            version: "test".into(),
            checked_at: Some(now()),
            sandbox_blocked: true,
            lock: Some(PeerLock::sandbox_blocked()),
            ..Default::default()
        },
        false,
        Some(LockReason::SandboxBlocked),
    )?;

    check_case(
        BrowserCheck {
            version: "test".into(),
            checked_at: Some(now()),
            lock: Some(PeerLock::no_internet()),
            ..Default::default()
        },
        false,
        Some(LockReason::NoInternet),
    )?;

    check_case(
        BrowserCheck {
            version: "test".into(),
            page: Some("https://example.test/".into()),
            browser: Some("chrome".into()),
            checked_at: Some(now()),
            ..Default::default()
        },
        true,
        None,
    )?;

    let reporting = a.reporting();
    let live = async {
        a.running_peer.set_browser_check(BrowserCheck {
            version: "test".into(),
            checked_at: Some(now()),
            lock: Some(PeerLock::no_internet()),
            ..Default::default()
        });
        wait(|| {
            a.running_peer.network_view().reports.iter().any(|r| {
                r.peer_id == a_id.to_string() && r.lock_reason == Some(LockReason::NoInternet)
            })
        })
        .await;
        a.running_peer.set_browser_check(BrowserCheck {
            version: "test".into(),
            checked_at: Some(now()),
            clock_problem: Some(PeerLock::wrong_clock(None).refusal()),
            lock: Some(PeerLock::wrong_clock(None)),
            ..Default::default()
        });
        wait(|| {
            a.running_peer.network_view().reports.iter().any(|r| {
                r.peer_id == a_id.to_string() && r.lock_reason == Some(LockReason::WrongClock)
            })
        })
        .await;
    };
    tokio::select! {
        _ = reporting => unreachable!(),
        result = timeout(Duration::from_secs(10), live) => result?,
    }
    Ok(())
}
