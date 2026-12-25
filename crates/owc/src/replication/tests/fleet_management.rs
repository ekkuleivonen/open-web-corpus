use super::*;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use owc_control::fleet::{Details, Icon, Limit, Operation, Profile, Reply};

async fn open(from: &Peer, to: &Peer) -> Result<(Connection, SendStream, RecvStream)> {
    let client = &from.service;
    let conn = client.endpoint.connect(to.id(), management::ALPN).await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    client
        .fleets
        .authenticate(&conn, &mut tx, &mut rx, &client.secret)
        .await?;
    Ok((conn, tx, rx))
}

async fn unchecked(from: &Peer, to: &Peer, operation: &Operation) -> Result<Vec<u8>> {
    let (_conn, mut tx, mut rx) = open(from, to).await?;
    protocol::send(&mut tx, operation).await?;
    Ok(rx.read_to_end(protocol::MAX_METADATA).await?)
}

fn edit(memory_bytes: Limit) -> Operation {
    Operation::Edit {
        cpu_millicores: Limit::Keep,
        memory_bytes,
        disk_bytes: Limit::Keep,
    }
}

async fn details(from: &Peer, to: &Peer, op: Operation) -> Box<Details> {
    match from.service.manage(to.id(), op).await {
        Reply::Details(details) => details,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn leaving_ends_with_the_connection_and_preserves_the_owners_storage_limit() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(server.id(), server.service.fleets.own)?;
    let settings = server.dir.path().join("contribution.json");
    let limits = r#"{"cpu_millicores":1,"disk_bytes":123456}"#;
    fs::write(&settings, limits)?;
    for from in [&laptop, &server] {
        let mut leaving = from.service.leave(server.id()).await.unwrap();
        let reply = leaving.progress().await;
        let Reply::Details(current) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(current.contribution.disk_bytes, Some(0));
        assert_eq!(current.limits.unwrap().disk_bytes, Some(123456));
        assert_eq!(fs::read_to_string(&settings)?, limits);
        server.service.post_for_test();
        assert!(server.service.keep.archivers("example.com").is_empty());
        drop(leaving);
        timeout(Duration::from_secs(2), async {
            while server.service.leaving.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        server.service.post_for_test();
        assert_eq!(server.service.keep.archivers("example.com"), [server.id()]);
        assert_eq!(fs::read_to_string(&settings)?, limits);
        assert_eq!(
            details(from, &server, Operation::Inspect)
                .await
                .contribution
                .disk_bytes,
            Some(123456)
        );
    }
    Ok(())
}

#[tokio::test]
async fn restarting_after_an_old_removal_restores_storage_and_keeps_the_other_limits() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    fs::write(
        peer.dir.path().join("contribution.json"),
        r#"{"cpu_millicores":17,"memory_bytes":42,"disk_bytes":0}"#,
    )?;
    let peer = peer.restart(&net, &lookup).await;
    let limits = peer.service.settings.read()?;
    assert_eq!(
        (
            limits.cpu_millicores,
            limits.memory_bytes,
            limits.disk_bytes
        ),
        (Some(17), Some(42), None)
    );
    assert!(
        peer.service
            .settings
            .write_limits()?
            .disk_bytes
            .is_some_and(|n| n > 0)
    );
    Ok(())
}

#[tokio::test]
async fn non_neighbours_read_and_edit_the_selected_peer_only() -> Result<()> {
    let net = Network::new(Some("Nordic news".into())).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    let desktop = laptop.in_fleet(&net, &lookup).await?;
    for client in [&laptop, &desktop] {
        client
            .service
            .fleets
            .admit(server.id(), server.service.fleets.own)?;
    }
    let folder = server.dir.path();
    let settings = folder.join("contribution.json");
    fs::write(&settings, r#"{"cpu_millicores":1,"disk_bytes":17}"#)?;
    fs::create_dir(folder.join("logs"))?;
    fs::write(
        folder.join("logs/logs.2026-12-23.jsonl"),
        "{\"timestamp\":\"now\",\"level\":\"INFO\",\"message\":\"private\"}\n".repeat(25),
    )?;
    server
        .service
        .active_crawls
        .lock()
        .unwrap()
        .push("https://example.org/*".into());
    let info = details(&laptop, &server, Operation::Inspect).await;
    assert_eq!(info.logs.unwrap().len(), 20);
    assert_eq!(info.patterns, ["https://example.org/*"]);
    assert_eq!(info.active_crawls, 1);
    assert!(info.capacity.disk_bytes >= info.available.disk_bytes);
    assert!(
        !laptop
            .service
            .neighbours
            .lock()
            .unwrap()
            .contains(&server.id())
    );
    let profile = Profile {
        name: "Helsinki".into(),
        icon: Icon::CloudVm,
    };
    assert_eq!(
        details(&laptop, &server, Operation::Rename(profile.clone()))
            .await
            .profile,
        profile
    );
    let info = details(&laptop, &server, edit(Limit::At(1))).await;
    timeout(
        Duration::from_secs(1),
        server.service.limits_changed.notified(),
    )
    .await?;
    assert_eq!(info.stored_bytes, server.service.used());
    assert_eq!(info.contribution.memory_bytes, Some(1));
    assert_eq!(info.limits.unwrap().disk_bytes, Some(17));
    let before = fs::read(&settings)?;
    for (name, cpu_millicores, memory_bytes, disk_bytes) in [
        ("CPU", Limit::At(0), Limit::Keep, Limit::Keep),
        ("Memory", Limit::Keep, Limit::At(0), Limit::Keep),
        ("Storage", Limit::Keep, Limit::Keep, Limit::At(0)),
    ] {
        let op = Operation::Edit {
            cpu_millicores,
            memory_bytes,
            disk_bytes,
        };
        assert!(
            matches!(laptop.service.manage(server.id(), op).await, Reply::Failed(error) if error.contains(name) && error.contains("greater than zero"))
        );
        assert_eq!(fs::read(&settings)?, before);
    }
    assert!(matches!(
        desktop
            .service
            .manage(server.id(), edit(Limit::At(u64::MAX)))
            .await,
        Reply::Failed(_)
    ));
    assert_eq!(fs::read(settings)?, before);
    let server = server.restart(&net, &lookup).await;
    let info = details(&desktop, &server, Operation::Inspect).await;
    assert_eq!(info.profile, profile);
    assert_eq!(info.limits.unwrap().memory_bytes, Some(1));
    let info = details(&desktop, &server, edit(Limit::Recommended)).await;
    assert_eq!(info.limits.unwrap().memory_bytes, None);
    assert_eq!(info.limits.unwrap().cpu_millicores, Some(1));
    let unnamed = details(&laptop, &laptop, Operation::Inspect).await.profile;
    assert_eq!(unnamed.icon, Profile::default().icon);
    assert!(!unnamed.name.is_empty());
    Ok(())
}

#[tokio::test]
async fn storage_contribution_stays_total_and_restore_saves_fresh_recommendation() -> Result<()> {
    let net = Network::new(Some("Nordic news".into())).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(server.id(), server.service.fleets.own)?;
    fs::write(
        server.dir.path().join("contribution.json"),
        r#"{"disk_bytes":1000000}"#,
    )?;
    server.service.used.store(400_000, Ordering::Relaxed);
    let info = details(&laptop, &server, Operation::Inspect).await;
    assert_eq!(info.stored_bytes, 400_000);
    assert_eq!(info.contribution.disk_bytes, Some(1_000_000));
    let restored = details(
        &laptop,
        &server,
        Operation::Edit {
            cpu_millicores: Limit::Keep,
            memory_bytes: Limit::Keep,
            disk_bytes: Limit::Recommended,
        },
    )
    .await;
    let saved = restored.limits.unwrap().disk_bytes;
    assert!(saved.is_some());
    assert_eq!(saved, restored.recommended.disk_bytes);
    assert_eq!(restored.contribution.disk_bytes, saved);
    Ok(())
}

#[tokio::test]
async fn network_membership_never_grants_private_reads_or_writes_and_removal_closes_an_open_request()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    let alice = Peer::new(&net, &lookup).await;
    let stranger = Peer::new(&Network::new(None).unwrap(), &lookup).await;
    let change = edit(Limit::At(1));
    for other in [&alice, &stranger] {
        for op in [&Operation::Inspect, &change] {
            assert!(unchecked(other, &server, op).await.is_err());
            assert_eq!(
                server.service.manage(other.id(), op.clone()).await,
                Reply::Rejected
            );
        }
    }
    assert!(!server.dir.path().join("contribution.json").exists());
    let (conn, mut tx, mut rx) = open(&laptop, &server).await?;
    rx.read_exact(&mut [0]).await?;
    server.service.fleets.remove(laptop.id())?;
    timeout(Duration::from_secs(2), conn.closed()).await?;
    assert!(protocol::send(&mut tx, &change).await.is_err());
    assert!(rx.read_to_end(protocol::MAX_METADATA).await.is_err());
    assert_eq!(
        laptop.service.manage(server.id(), Operation::Inspect).await,
        Reply::Rejected
    );
    let server = server.restart(&net, &lookup).await;
    assert!(unchecked(&laptop, &server, &change).await.is_err());
    assert_eq!(
        server.service.manage(laptop.id(), Operation::Inspect).await,
        Reply::Rejected
    );
    assert!(!server.dir.path().join("contribution.json").exists());
    Ok(())
}

#[tokio::test]
async fn an_interrupted_change_is_not_replayed_and_a_removed_server_cannot_answer() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(server.id(), server.service.fleets.own)?;
    let rename = |name: &str| {
        Operation::Rename(Profile {
            name: name.into(),
            icon: Icon::Server,
        })
    };
    for name in ["box\u{202e}poof", &"a".repeat(129)] {
        assert!(matches!(
            laptop.service.manage(server.id(), rename(name)).await,
            Reply::Failed(_)
        ));
    }
    let mut oversized = serde_json::to_vec(&rename("Should not be saved"))?;
    oversized.resize(1025, b' ');
    for bytes in [br#"{"File":"peer.key"}"#.to_vec(), oversized] {
        let (_conn, mut tx, mut rx) = open(&laptop, &server).await?;
        rx.read_exact(&mut [0]).await?;
        tx.write_all(&bytes).await?;
        tx.finish()?;
        assert!(rx.read_to_end(protocol::MAX_METADATA).await.is_err());
    }
    assert!(!server.dir.path().join("peer-profile.json").exists());
    server
        .service
        .lose_acceptance
        .store(true, Ordering::Relaxed);
    assert!(
        matches!(laptop.service.manage(server.id(), rename("Helsinki")).await, Reply::Failed(message) if message.contains("reply was lost"))
    );
    assert_eq!(
        details(&laptop, &server, Operation::Inspect)
            .await
            .profile
            .name,
        "Helsinki"
    );
    let (conn, _tx, mut rx) = open(&laptop, &server).await?;
    rx.read_exact(&mut [0]).await?;
    server.service.fleets.remove(server.id())?;
    timeout(Duration::from_secs(2), conn.closed()).await?;
    assert_eq!(
        laptop.service.manage(server.id(), Operation::Inspect).await,
        Reply::Rejected
    );
    assert_eq!(
        server.service.manage(laptop.id(), Operation::Inspect).await,
        Reply::Rejected
    );
    let server = server.restart(&net, &lookup).await;
    assert_eq!(
        server.service.manage(laptop.id(), rename("Removed")).await,
        Reply::Rejected
    );
    assert!(!laptop.dir.path().join("peer-profile.json").exists());
    Ok(())
}

#[tokio::test]
async fn a_missing_fleet_protocol_is_not_a_rejected_identity() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let laptop = Peer::new(&net, &lookup).await;
    let server = laptop.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(server.id(), server.service.fleets.own)?;
    server.service.endpoint.set_alpns(vec![ALPN.to_vec()]);
    let reply = laptop.service.manage(server.id(), Operation::Inspect).await;
    assert_eq!(reply, Reply::UnsupportedProtocol);
    Ok(())
}

#[tokio::test]
async fn fleet_startup_unites_offline_watches_and_refuses_an_outsiders_direct_request() -> Result<()>
{
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    a.service.watch_crawl("one.test/a").await?;
    let b = a.in_fleet(&net, &lookup).await?;
    b.service.fleets.admit(a.id(), a.service.fleets.own)?;
    b.service.watch_crawl("two.test/b").await?;
    let b = b.restart(&net, &lookup).await;
    let synced = async {
        while b.service.list_crawls().unwrap().len() != 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! { _=b.service.share_crawls()=>unreachable!(),result=timeout(Duration::from_secs(5),synced)=>result? }
    let b = b.restart(&net, &lookup).await;
    assert_eq!(b.service.list_crawls()?, a.service.list_crawls()?);
    let c = Peer::new(&net, &lookup).await;
    let request = async {
        let (_conn, mut tx, mut rx) = open(&c, &a).await?;
        tx.write_all(b"C").await?;
        protocol::send(&mut tx, &Vec::<owc_control::FleetCrawl>::new()).await?;
        anyhow::Ok(rx.read_to_end(protocol::MAX_METADATA).await?)
    };
    assert!(request.await.is_err());
    assert!(c.service.list_crawls()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn invalid_or_full_fleet_crawl_merges_preserve_the_previous_file() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let service = &a.service;
    service.watch_crawl("one.test/first").await?;
    let file = a.dir.path().join("fleet-crawls.json");
    let before = fs::read(&file)?;
    let first = service.list_crawls()?.remove(0);
    let mut wrong = first.clone();
    wrong.fleet_id = "another fleet".into();
    assert!(service.merge_crawls(a.id(), vec![wrong]).await.is_err());
    let full = (0..1024)
        .map(|i| owc_control::FleetCrawl {
            name: i.to_string(),
            ..first.clone()
        })
        .collect();
    assert!(service.merge_crawls(a.id(), full).await.is_err());
    assert_eq!(fs::read(&file)?, before);
    assert_eq!(service.list_crawls()?, [first]);
    fs::write(&file, b"[")?;
    assert!(
        fleet_crawls::FleetCrawls::open(a.dir.path(), service.fleets.own.binding.fleet_id).is_err()
    );
    assert_eq!(fs::read(&file)?, b"[");
    Ok(())
}

#[tokio::test]
async fn fleet_crawl_exchange_retries_a_lost_reply_without_another_change() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let starter = Peer::new(&net, &lookup).await;
    starter.service.watch_crawl("one.test/a").await?;
    let laptop = starter.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(starter.id(), starter.service.fleets.own)?;
    starter
        .service
        .lose_acceptance
        .store(true, Ordering::Relaxed);
    let synced = async {
        while laptop.service.list_crawls()?.is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(!starter.service.lose_acceptance.load(Ordering::Relaxed));
        assert_eq!(
            laptop.service.list_crawls()?,
            starter.service.list_crawls()?
        );
        anyhow::Ok(())
    };
    tokio::select! {
        _ = laptop.service.share_crawls() => unreachable!(),
        result = timeout(Duration::from_secs(6), synced) => result?,
    }
}

fn save_view_request(name: &str, sql: &str) -> owc_control::SaveViewRequest {
    owc_control::SaveViewRequest {
        name: name.into(),
        sql: sql.into(),
        description: String::new(),
        column_descriptions: BTreeMap::new(),
        dry_run: false,
        create_only: false,
    }
}

#[tokio::test]
async fn fleet_views_sync_converges_edits_and_deletes_and_refuses_outsiders_and_removed_peers()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    a.service.fleets.admit(b.id(), b.service.fleets.own)?;
    b.service.fleets.admit(a.id(), a.service.fleets.own)?;

    let mut preview = save_view_request("preview_only", "SELECT url, site FROM captures");
    preview.dry_run = true;
    let info = b.service.save_view(preview).await?;
    assert_eq!(info.name, "preview_only");
    assert_eq!(info.columns.len(), 2);
    assert!(b.service.list_views().await?.is_empty());
    assert!(!b.dir.path().join("fleet-views.json").exists());

    a.service
        .save_view(save_view_request(
            "shared",
            "SELECT url, site FROM captures",
        ))
        .await?;
    b.service
        .save_view(save_view_request("only_b", "SELECT url FROM pages"))
        .await?;

    let b = b.restart(&net, &lookup).await;
    let initial_sync = async {
        while b.service.list_views().await.unwrap().len() != 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = b.service.share_views() => unreachable!(),
        result = timeout(Duration::from_secs(5), initial_sync) => result?,
    }
    let b = b.restart(&net, &lookup).await;
    assert_eq!(b.service.list_views().await?, a.service.list_views().await?);

    let updated_sql = "SELECT url, site, http_status FROM captures";
    a.service
        .save_view(save_view_request("shared", updated_sql))
        .await?;
    let deleted = b
        .service
        .delete_view(owc_control::DeleteViewRequest {
            name: "only_b".into(),
            cascade: false,
        })
        .await?;
    assert_eq!(deleted, vec!["only_b"]);

    let fleet_id = a.service.fleets.own.binding.fleet_id.to_string();
    let tie_ts = 1_900_000_000_000;
    let tie_entry = |peer: &Peer, sql: &str| fleet_views::StoredView {
        fleet_id: fleet_id.clone(),
        name: "tie_view".into(),
        updated_at: tie_ts,
        author: peer.id().to_string(),
        deleted: false,
        sql: sql.into(),
        description: String::new(),
        column_descriptions: BTreeMap::new(),
    };
    a.service
        .merge_views(a.id(), vec![tie_entry(&a, "SELECT 1 AS winner")])
        .await?;
    b.service
        .merge_views(b.id(), vec![tie_entry(&b, "SELECT 2 AS winner")])
        .await?;

    let converged = async {
        loop {
            if a.service.raw_views().unwrap() == b.service.raw_views().unwrap()
                && a.service
                    .list_views()
                    .await
                    .unwrap()
                    .iter()
                    .any(|v| v.name == "shared" && v.sql == updated_sql)
                && !a
                    .service
                    .list_views()
                    .await
                    .unwrap()
                    .iter()
                    .any(|v| v.name == "only_b")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = b.service.share_views() => unreachable!(),
        result = timeout(Duration::from_secs(5), converged) => result?,
    }
    let views_a = a.service.list_views().await?;
    let views_b = b.service.list_views().await?;
    assert_eq!(views_a, views_b);
    assert_eq!(
        views_a.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
        vec!["shared", "tie_view"]
    );
    let expected_author = a.id().to_string().max(b.id().to_string());
    let tie = views_a.iter().find(|v| v.name == "tie_view").unwrap();
    assert_eq!(tie.author, expected_author);

    let c = Peer::new(&net, &lookup).await;
    let outsider_request = async {
        let (_conn, mut tx, mut rx) = open(&c, &a).await?;
        tx.write_all(b"V").await?;
        protocol::send(&mut tx, &Vec::<fleet_views::StoredView>::new()).await?;
        anyhow::Ok(rx.read_to_end(protocol::MAX_METADATA).await?)
    };
    assert!(outsider_request.await.is_err());
    assert!(c.service.list_views().await?.is_empty());

    a.service.fleets.remove(b.id())?;
    let removed_request = async {
        let (_conn, mut tx, mut rx) = open(&b, &a).await?;
        tx.write_all(b"V").await?;
        protocol::send(&mut tx, &Vec::<fleet_views::StoredView>::new()).await?;
        anyhow::Ok(rx.read_to_end(protocol::MAX_METADATA).await?)
    };
    assert!(removed_request.await.is_err());
    Ok(())
}

#[tokio::test]
async fn fleet_view_exchange_retries_a_lost_reply_without_another_change() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let starter = Peer::new(&net, &lookup).await;
    starter
        .service
        .save_view(save_view_request(
            "starter_view",
            "SELECT url FROM captures",
        ))
        .await?;
    let laptop = starter.in_fleet(&net, &lookup).await?;
    laptop
        .service
        .fleets
        .admit(starter.id(), starter.service.fleets.own)?;
    starter
        .service
        .lose_acceptance
        .store(true, Ordering::Relaxed);
    let synced = async {
        while laptop.service.list_views().await?.is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(!starter.service.lose_acceptance.load(Ordering::Relaxed));
        assert_eq!(
            laptop.service.list_views().await?,
            starter.service.list_views().await?
        );
        anyhow::Ok(())
    };
    tokio::select! {
        _ = laptop.service.share_views() => unreachable!(),
        result = timeout(Duration::from_secs(6), synced) => result?,
    }
}

#[tokio::test]
async fn invalid_or_full_fleet_view_merges_preserve_the_previous_file_and_disk_accounting()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let service = &a.service;
    service
        .save_view(save_view_request("first", "SELECT url FROM captures"))
        .await?;
    let file = a.dir.path().join("fleet-views.json");
    let before = fs::read(&file)?;
    let used_before = service.used();
    let first = service.raw_views()?.remove(0);

    let mut wrong_fleet = first.clone();
    wrong_fleet.fleet_id = "another fleet".into();
    assert!(
        service
            .merge_views(a.id(), vec![wrong_fleet])
            .await
            .is_err()
    );

    let mut wrong_author = first.clone();
    wrong_author.author = "not-an-id".into();
    assert!(
        service
            .merge_views(a.id(), vec![wrong_author])
            .await
            .is_err()
    );

    let mut non_empty_tombstone = first.clone();
    non_empty_tombstone.deleted = true;
    assert!(
        service
            .merge_views(a.id(), vec![non_empty_tombstone])
            .await
            .is_err()
    );

    let too_many = (0..256)
        .map(|i| fleet_views::StoredView {
            name: format!("v_{i}"),
            ..first.clone()
        })
        .collect();
    assert!(service.merge_views(a.id(), too_many).await.is_err());

    let big_sql = format!("SELECT '{}'", "x".repeat(30 * 1024));
    let too_large = (0..20)
        .map(|i| fleet_views::StoredView {
            name: format!("big_{i}"),
            sql: big_sql.clone(),
            ..first.clone()
        })
        .collect();
    assert!(service.merge_views(a.id(), too_large).await.is_err());

    assert_eq!(fs::read(&file)?, before);
    assert_eq!(service.used(), used_before);
    assert_eq!(service.raw_views()?, [first]);

    fs::write(&file, b"[")?;
    assert!(
        fleet_views::FleetViews::open(a.dir.path(), service.fleets.own.binding.fleet_id).is_err()
    );
    assert_eq!(fs::read(&file)?, b"[");
    Ok(())
}

#[tokio::test]
async fn offline_delete_of_base_view_flags_dependent_view_without_blocking_healthy_queries()
-> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    a.service.keep.refresh(offers(&[a.id()]));
    let _store = a.attach()?;
    let b = a.in_fleet(&net, &lookup).await?;
    b.service.keep.refresh(offers(&[a.id()]));
    b.service.fleets.admit(a.id(), a.service.fleets.own)?;

    a.service
        .save_view(save_view_request("base_view", "SELECT 1 AS n"))
        .await?;
    a.service
        .save_view(save_view_request("healthy_view", "SELECT 42 AS answer"))
        .await?;

    let initial_sync = async {
        while b.service.list_views().await.unwrap().len() != 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = b.service.share_views() => unreachable!(),
        result = timeout(Duration::from_secs(5), initial_sync) => result?,
    }

    a.service
        .delete_view(owc_control::DeleteViewRequest {
            name: "base_view".into(),
            cascade: false,
        })
        .await?;
    b.service
        .save_view(save_view_request(
            "dep_view",
            "SELECT n * 2 AS twice FROM views.base_view",
        ))
        .await?;

    let converged = async {
        while a.service.raw_views().unwrap() != b.service.raw_views().unwrap()
            || !a
                .service
                .list_views()
                .await
                .unwrap()
                .iter()
                .any(|v| v.name == "dep_view")
        {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = b.service.share_views() => unreachable!(),
        result = timeout(Duration::from_secs(5), converged) => result?,
    }

    let limits = owc_query::QueryLimits::of_this_machine().unwrap();
    let readers = Arc::new(owc_store::Readers::new());
    for peer in [&a, &b] {
        let views = peer.service.list_views().await?;
        assert!(!views.iter().any(|v| v.name == "base_view"));
        let dep = views.iter().find(|v| v.name == "dep_view").unwrap();
        assert!(dep.error.is_some(), "{dep:?}");
        let healthy = views.iter().find(|v| v.name == "healthy_view").unwrap();
        assert_eq!(healthy.error, None);

        let err = peer
            .service
            .sql("SELECT * FROM views.dep_view", &readers, limits)
            .await
            .err()
            .unwrap();
        assert!(err.contains("views.dep_view"), "{err}");

        let mut healthy_run = peer
            .service
            .sql("SELECT answer FROM views.healthy_view", &readers, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        let rows = healthy_run
            .next_rows()
            .await
            .map_err(anyhow::Error::msg)?
            .unwrap();
        assert_eq!(rows, vec![vec![owc_query::Value::Integer(42)]]);
        healthy_run.finish(&Ok(()));

        let mut captures_run = peer
            .service
            .sql("SELECT count(*) FROM captures", &readers, limits)
            .await
            .map_err(anyhow::Error::msg)?;
        let cap_rows = captures_run
            .next_rows()
            .await
            .map_err(anyhow::Error::msg)?
            .unwrap();
        assert_eq!(cap_rows, vec![vec![owc_query::Value::Integer(0)]]);
        captures_run.finish(&Ok(()));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_local_save_and_delete_serialise_cleanly_and_advance_timestamps() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;

    for i in 0..8 {
        let base_name = format!("base_{i}");
        let dep_name = format!("dep_{i}");
        peer.service
            .save_view(save_view_request(&base_name, "SELECT url FROM captures"))
            .await?;

        let (save_res, del_res) = tokio::join!(
            peer.service.save_view(save_view_request(
                &dep_name,
                &format!("SELECT url FROM views.{base_name}"),
            )),
            peer.service.delete_view(owc_control::DeleteViewRequest {
                name: base_name.clone(),
                cascade: false,
            })
        );

        assert!(
            !(save_res.is_ok() && del_res.is_ok()),
            "concurrent save of dependent and delete of base must not both succeed"
        );
        let views = peer.service.list_views().await?;
        for view in &views {
            assert_eq!(
                view.error, None,
                "concurrent local mutations left broken view: {view:?}"
            );
        }
    }

    let first = peer
        .service
        .save_view(save_view_request("rapid", "SELECT 1 AS n"))
        .await?;
    let second = peer
        .service
        .save_view(save_view_request("rapid", "SELECT 2 AS n"))
        .await?;
    assert!(
        second.updated_at > first.updated_at,
        "second={} first={}",
        second.updated_at,
        first.updated_at
    );
    let current = peer
        .service
        .list_views()
        .await?
        .into_iter()
        .find(|v| v.name == "rapid")
        .unwrap();
    assert_eq!(current.sql, "SELECT 2 AS n");
    assert_eq!(current.updated_at, second.updated_at);
    Ok(())
}

#[tokio::test]
async fn out_of_range_view_timestamps_are_rejected_and_ceiling_blocks_updates() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let peer = Peer::new(&net, &lookup).await;
    let fleet_id = peer.service.fleets.own.binding.fleet_id.to_string();

    for bad_ts in [fleet_views::MAX_UPDATED_AT + 1, u64::MAX] {
        let entry = fleet_views::StoredView {
            fleet_id: fleet_id.clone(),
            name: "too_far".into(),
            updated_at: bad_ts,
            author: peer.id().to_string(),
            deleted: false,
            sql: "SELECT 1 AS n".into(),
            description: String::new(),
            column_descriptions: BTreeMap::new(),
        };
        assert!(
            peer.service
                .merge_views(peer.id(), vec![entry])
                .await
                .is_err()
        );
    }

    let ceiling = fleet_views::StoredView {
        fleet_id: fleet_id.clone(),
        name: "at_ceiling".into(),
        updated_at: fleet_views::MAX_UPDATED_AT,
        author: peer.id().to_string(),
        deleted: false,
        sql: "SELECT 1 AS n".into(),
        description: String::new(),
        column_descriptions: BTreeMap::new(),
    };
    peer.service.merge_views(peer.id(), vec![ceiling]).await?;

    let err = peer
        .service
        .save_view(save_view_request("at_ceiling", "SELECT 2 AS n"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("maximum"), "{err}");

    let del_err = peer
        .service
        .delete_view(owc_control::DeleteViewRequest {
            name: "at_ceiling".into(),
            cascade: false,
        })
        .await
        .unwrap_err();
    assert!(del_err.to_string().contains("maximum"), "{del_err}");
    Ok(())
}

#[tokio::test]
async fn learning_a_fleet_member_via_membership_update_wakes_idle_view_sync() -> Result<()> {
    let net = Network::new(None).unwrap();
    let lookup = MemoryLookup::new();
    let a = Peer::new(&net, &lookup).await;
    let b = a.in_fleet(&net, &lookup).await?;
    a.service
        .save_view(save_view_request(
            "membership_wake",
            "SELECT url FROM captures",
        ))
        .await?;
    a.service.fleets.admit(b.id(), b.service.fleets.own)?;

    let sync_task = tokio::spawn({
        let service = b.service.clone();
        async move { service.share_views().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(b.service.list_views().await?.is_empty());

    b.service.fleets.admit(a.id(), a.service.fleets.own)?;

    timeout(Duration::from_secs(5), async {
        loop {
            if b.service
                .list_views()
                .await
                .unwrap()
                .iter()
                .any(|v| v.name == "membership_wake")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;

    sync_task.abort();
    Ok(())
}
