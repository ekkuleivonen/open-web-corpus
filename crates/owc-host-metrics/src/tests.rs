use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::aggregator::{LocalObservation, MetricsAggregator, quantise_gb, quantise_mb_256};
use crate::config::{HostMetricsConfig, InternetProbeConfig};
use crate::hardware::HardwareSample;
use crate::network::LocalNetworkSample;
use crate::power::PowerSample;
use crate::probes::{
    DefaultInternetProber, InternetProbeContext, InternetProbeObservation, InternetProber,
    MAX_BANDWIDTH_PROBE_BYTES, ProbeFuture, classify_org_network_type, parse_echo_ip,
    should_run_bandwidth_probe,
};
use crate::service::{HostMetricsService, LocalSampler};
use crate::storage::StorageVolumeSample;
use crate::types::{
    ClockSyncState, DnsMode, DriveHealth, HardwareProfile, HeadroomBand, HostCapabilities,
    HostEvent, HostMetricsError, IopsTier, IpStability, LinkSpeedTier, LinkType, NetworkType,
    OptionalBinaryPressure, OptionalPressureLevel, OsLimits, Platform, PowerSource, PressureLevel,
    ProtocolReachability, RamPressure, SeqWriteTier, StorageLocality, StorageMedium,
    StorageProfile, StorageSemantics, ThermalState, Topic, WearBand,
};

fn base_observation(observed_at_unix_s: u64, cpu_busy_pct: f64) -> LocalObservation {
    let mut storage = BTreeMap::new();
    storage.insert(
        "data".to_owned(),
        StorageVolumeSample {
            profile: StorageProfile {
                medium: StorageMedium::Nvme,
                locality: StorageLocality::Local,
                fs_family: "ext4".to_owned(),
                semantics: StorageSemantics {
                    cow: Some(false),
                    posix_locks: Some(true),
                    mmap: Some(true),
                    reliable_fsync: Some(true),
                },
                effective_capacity_gb: 500,
                seq_write_mb_s_tier: SeqWriteTier::Over1000,
                rand_4k_iops_tier: IopsTier::Iops1000To10000,
            },
            writable: true,
            drive_health: DriveHealth::Healthy,
            ssd_wear_band: WearBand::Low,
            thermal: ThermalState::Nominal,
            io_errors_recent: Some(false),
            space_pressure: PressureLevel::Normal,
            inode_pressure: OptionalPressureLevel::Normal,
            available_gb: 210,
            io_busy_pct: Some(15.0),
            read_ms_sample: Some(1.2),
            write_ms_sample: Some(2.4),
            fsync_ms_samples: vec![1.5, 2.5, 3.5],
        },
    );

    LocalObservation {
        observed_at_unix_s,
        platform: Platform::Linux,
        hardware: HardwareProfile {
            logical_cores: 8,
            effective_ram_mb: 16_384,
            aes_ni: true,
            simd: true,
            gpu: false,
        },
        os_limits: OsLimits {
            max_open_fds: Some(65_536),
            ephemeral_ports: Some(28_232),
        },
        capabilities: HostCapabilities {
            js_render: false,
            browser_family: None,
        },
        network: LocalNetworkSample {
            link_type: LinkType::Ethernet,
            link_speed_tier: LinkSpeedTier::Gbps1To10,
            has_private_ipv4: true,
            has_local_ipv6: false,
            dns_mode: DnsMode::LocalStub,
            metered_network: Some(false),
            tcp_out_segs_delta: Some(1000),
            tcp_retrans_segs_delta: Some(5),
            network_busy_pct: Some(10.0),
            local_ipv4_addrs: vec![Ipv4Addr::new(192, 168, 1, 10)],
        },
        power: PowerSample {
            power: PowerSource::Ac,
            battery_band: None,
            has_battery: false,
            low_power_mode: Some(false),
            thermal: ThermalState::Nominal,
            clock_sync: ClockSyncState::Synced,
        },
        hardware_headroom: HardwareSample {
            cpu_busy_pct,
            total_ram_mb: 16_384,
            available_ram_mb: 8_300,
            page_cache_mb: Some(2_700),
            dirty_writeback_mb: Some(32),
            swap_in_pages_delta: Some(0),
            swap_out_pages_delta: Some(0),
            available_socket_slots: Some(28_000),
            elapsed_seconds: 5.0,
        },
        storage,
    }
}

fn contains_ipv4_literal(text: &str) -> bool {
    for token in text.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
        if token.matches('.').count() == 3 && token.parse::<Ipv4Addr>().is_ok() {
            return true;
        }
    }
    false
}

fn contains_ipv6_literal(text: &str) -> bool {
    for token in text.split(|c: char| !(c.is_ascii_hexdigit() || c == ':')) {
        if (token.contains("::") || token.matches(':').count() >= 4)
            && token.parse::<std::net::Ipv6Addr>().is_ok()
        {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn local_host_smoke_populates_metrics_without_leaking_paths_or_ips() {
    let dir = TempDir::new().expect("create temp dir");
    let raw_path = dir.path().to_string_lossy().into_owned();

    let mut config = HostMetricsConfig::default();
    config
        .storage_paths
        .insert("data".to_owned(), dir.path().to_path_buf());
    config.internet_probes.enabled = false;
    config.storage_benchmark_enabled = true;

    let service = HostMetricsService::start(config).expect("start host metrics service");
    let profile = service.profile();
    let health = service.health();
    let headroom = service.headroom();

    assert_eq!(profile.revision, 1);
    assert!(profile.hardware.logical_cores >= 1);
    assert!(profile.hardware.effective_ram_mb > 0);
    assert_eq!(profile.storage.keys().collect::<Vec<_>>(), vec!["data"]);
    assert_eq!(health.profile_revision, 1);
    assert_eq!(headroom.profile_revision, 1);
    assert_eq!(headroom.available_ram_mb_bucket % 256, 0);
    if let Some(cache) = headroom.page_cache_mb_bucket {
        assert_eq!(cache % 256, 0);
    }

    let storage_profile = &profile.storage["data"];
    assert_ne!(
        storage_profile.seq_write_mb_s_tier,
        SeqWriteTier::Unavailable
    );
    assert_ne!(storage_profile.rand_4k_iops_tier, IopsTier::Unavailable);

    let storage_health = &health.storage["data"];
    assert!(storage_health.writable);
    assert!(storage_health.fsync_ms_p50.is_some());
    assert!(storage_health.fsync_ms_p95.is_some());
    assert!(headroom.storage.contains_key("data"));

    let combined_json = format!(
        "{}\n{}\n{}",
        serde_json::to_string(&profile).expect("serialise profile"),
        serde_json::to_string(&health).expect("serialise health"),
        serde_json::to_string(&headroom).expect("serialise headroom"),
    );

    assert!(
        !combined_json.contains(&raw_path),
        "serialised output must not contain raw filesystem path"
    );
    assert!(
        !contains_ipv4_literal(&combined_json),
        "serialised output must not contain IPv4 addresses"
    );
    assert!(
        !contains_ipv6_literal(&combined_json),
        "serialised output must not contain IPv6 addresses"
    );

    service.stop().await;
}

#[tokio::test]
async fn graceful_degradation_for_missing_and_read_only_storage_and_invalid_config() {
    let bad_cfg = HostMetricsConfig {
        sample_interval_seconds: 0,
        ..HostMetricsConfig::default()
    };
    assert!(matches!(
        bad_cfg.validate(),
        Err(HostMetricsError::InvalidConfig(_))
    ));

    let temp = TempDir::new().expect("temp dir");
    let missing_path = temp.path().join("does-not-exist");
    let ro_dir = temp.path().join("readonly");
    std::fs::create_dir(&ro_dir).expect("create readonly dir");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod readonly dir");
    }

    let mut config = HostMetricsConfig::default();
    config
        .storage_paths
        .insert("missing".to_owned(), missing_path.clone());
    config
        .storage_paths
        .insert("readonly".to_owned(), ro_dir.clone());
    config.internet_probes.enabled = false;
    config.storage_benchmark_enabled = true;

    let service = HostMetricsService::start(config).expect("start service with degraded paths");
    let profile = service.profile();
    let health = service.health();
    let headroom = service.headroom();

    let missing_health = &health.storage["missing"];
    assert!(!missing_health.writable);
    assert_eq!(missing_health.space_pressure, PressureLevel::Unavailable);
    assert_eq!(
        missing_health.inode_pressure,
        OptionalPressureLevel::Unavailable
    );
    assert_eq!(missing_health.drive_health, DriveHealth::Unavailable);
    assert_eq!(
        profile.storage["missing"].seq_write_mb_s_tier,
        SeqWriteTier::Unavailable
    );
    assert_eq!(
        profile.storage["missing"].rand_4k_iops_tier,
        IopsTier::Unavailable
    );
    assert_eq!(headroom.storage["missing"].available_gb_bucket, 0);

    let ro_health = &health.storage["readonly"];
    assert!(!ro_health.writable);
    assert_eq!(
        profile.storage["readonly"].seq_write_mb_s_tier,
        SeqWriteTier::Unavailable
    );
    assert_eq!(
        profile.storage["readonly"].rand_4k_iops_tier,
        IopsTier::Unavailable
    );
    assert_eq!(std::fs::read_dir(&ro_dir).expect("read ro_dir").count(), 0);

    assert_eq!(health.network.downlink_mbps_est, None);
    assert_eq!(profile.network.ip_country, None);
    assert_eq!(profile.network.network_type, NetworkType::Unknown);

    service.stop().await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn revision_bumps_only_on_rate_1_2_profile_changes() {
    let config = HostMetricsConfig::default();
    let mut agg = MetricsAggregator::new(&config);

    let events0 = agg.apply_local(base_observation(1000, 20.0));
    assert!(events0.is_empty());
    let (p0, h0, r0) = agg.snapshot().expect("initial snapshot");
    assert_eq!(p0.revision, 1);
    assert_eq!(h0.profile_revision, 1);
    assert_eq!(r0.profile_revision, 1);

    let mut obs1 = base_observation(1005, 45.0);
    obs1.hardware_headroom.available_ram_mb = 6_000;
    let events1 = agg.apply_local(obs1);
    assert!(
        !events1
            .iter()
            .any(|e| matches!(e, HostEvent::ProfileChanged { .. }))
    );
    assert_eq!(agg.snapshot().expect("snap1").0.revision, 1);

    let mut obs2 = base_observation(1010, 20.0);
    obs2.network.link_type = LinkType::Wifi;
    let events2 = agg.apply_local(obs2);
    assert!(events2.contains(&HostEvent::ProfileChanged {
        profile_revision: 2
    }));
    let (p2, h2, r2) = agg.snapshot().expect("snap2");
    assert_eq!(p2.revision, 2);
    assert_eq!(h2.profile_revision, 2);
    assert_eq!(r2.profile_revision, 2);

    let events3 = agg.apply_internet_probe(
        1015,
        InternetProbeObservation {
            ip_country: Some("FI".to_owned()),
            network_type: NetworkType::Residential,
            ip_stability: IpStability::Stable,
            behind_nat: Some(true),
            egress_ip_count: Some(1),
            protocols: ProtocolReachability {
                ipv6: Some(true),
                http2: Some(true),
                http3_quic: Some(true),
            },
            baseline_rtt_ms: Some(18.5),
            dns_ms: Some(9.2),
            dns_failed: false,
            downlink_mbps_est: None,
            uplink_mbps_est: None,
            bandwidth_probe_attempted: false,
        },
    );
    assert!(events3.contains(&HostEvent::ProfileChanged {
        profile_revision: 3
    }));
    let (p3, h3, _) = agg.snapshot().expect("snap3");
    assert_eq!(p3.revision, 3);
    assert_eq!(p3.network.ip_country.as_deref(), Some("FI"));
    assert_eq!(p3.network.network_type, NetworkType::Residential);
    assert_eq!(h3.network.baseline_rtt_ms_p50, Some(18.5));
    assert_eq!(h3.network.dns_ms_p50, Some(9.2));
    assert_eq!(h3.network.dns_err_rate, Some(0.0));

    let events4 = agg.apply_internet_probe(
        1020,
        InternetProbeObservation {
            ip_country: Some("FI".to_owned()),
            network_type: NetworkType::Residential,
            ip_stability: IpStability::Stable,
            behind_nat: Some(true),
            egress_ip_count: Some(1),
            protocols: ProtocolReachability {
                ipv6: Some(true),
                http2: Some(true),
                http3_quic: Some(true),
            },
            baseline_rtt_ms: Some(22.5),
            dns_ms: Some(11.0),
            dns_failed: false,
            downlink_mbps_est: None,
            uplink_mbps_est: None,
            bandwidth_probe_attempted: false,
        },
    );
    assert!(events4.is_empty());
    assert_eq!(agg.snapshot().expect("snap4").0.revision, 3);

    let mut obs_later = base_observation(2000, 20.0);
    obs_later.network.link_type = LinkType::Wifi;
    obs_later
        .storage
        .get_mut("data")
        .expect("data vol")
        .fsync_ms_samples
        .clear();
    let _ = agg.apply_local(obs_later);
    let (_, h_later, _) = agg.snapshot().expect("snap after window");
    assert!(h_later.storage["data"].fsync_ms_p50.is_some());
    assert!(h_later.storage["data"].fsync_ms_p95.is_some());
}

#[test]
fn hysteresis_blocks_single_spike_and_flips_on_sustained_load_with_quantisation() {
    assert_eq!(quantise_mb_256(0), 0);
    assert_eq!(quantise_mb_256(255), 0);
    assert_eq!(quantise_mb_256(256), 256);
    assert_eq!(quantise_mb_256(8_300), 8_192);
    assert_eq!(quantise_gb(15), 15);
    assert_eq!(quantise_gb(19), 16);
    assert_eq!(quantise_gb(67), 64);
    assert_eq!(quantise_gb(210), 208);
    assert_eq!(quantise_gb(300), 256);

    let config = HostMetricsConfig::default();
    let mut agg = MetricsAggregator::new(&config);

    let _ = agg.apply_local(base_observation(1000, 15.0));
    let (_, _, r0) = agg.snapshot().expect("initial");
    assert_eq!(r0.cpu, HeadroomBand::High);
    assert_eq!(r0.available_ram_mb_bucket, 8_192);
    assert_eq!(r0.page_cache_mb_bucket, Some(2_560));
    assert_eq!(r0.storage["data"].available_gb_bucket, 208);
    assert_eq!(r0.ram_pressure, RamPressure::Normal);
    assert_eq!(
        r0.storage["data"].writeback_pressure,
        OptionalBinaryPressure::Normal
    );

    let spike_events = agg.apply_local(base_observation(1005, 96.0));
    assert!(spike_events.is_empty());
    assert_eq!(
        agg.snapshot().expect("after spike").2.cpu,
        HeadroomBand::High
    );

    let recover_events = agg.apply_local(base_observation(1010, 18.0));
    assert!(recover_events.is_empty());
    assert_eq!(
        agg.snapshot().expect("after recover").2.cpu,
        HeadroomBand::High
    );

    assert!(agg.apply_local(base_observation(1015, 90.0)).is_empty());
    assert!(agg.apply_local(base_observation(1020, 91.0)).is_empty());
    let flip_events = agg.apply_local(base_observation(1025, 92.0));
    assert!(flip_events.iter().any(|e| matches!(
        e,
        HostEvent::HeadroomBandChanged { headroom, .. } if headroom.cpu == HeadroomBand::Busy
    )));
    assert_eq!(agg.snapshot().expect("flipped").2.cpu, HeadroomBand::Busy);

    for ts in [1030, 1035, 1040, 1045] {
        let ev = agg.apply_local(base_observation(ts, 82.0));
        assert!(ev.is_empty());
        assert_eq!(
            agg.snapshot().expect("deadband holds Busy").2.cpu,
            HeadroomBand::Busy
        );
    }

    let mut health_change_obs = base_observation(1050, 90.0);
    health_change_obs.power.power = PowerSource::Battery;
    health_change_obs
        .storage
        .get_mut("data")
        .expect("data vol")
        .space_pressure = PressureLevel::Critical;
    let health_events = agg.apply_local(health_change_obs);
    let state_event = health_events.iter().find_map(|e| match e {
        HostEvent::HealthStateChanged {
            changed_fields,
            state,
            storage_alerts,
            ..
        } => Some((changed_fields, state, storage_alerts)),
        _ => None,
    });
    let (changed_fields, state, storage_alerts) = state_event.expect("health state event");
    assert!(changed_fields.contains(&"state.power".to_owned()));
    assert!(changed_fields.contains(&"storage.data.space_pressure".to_owned()));
    assert_eq!(state.power, PowerSource::Battery);
    assert_eq!(
        storage_alerts["data"].space_pressure,
        PressureLevel::Critical
    );
}

#[tokio::test]
async fn bandwidth_probe_guard_skips_metered_and_cellular_and_caps_bytes_when_allowed() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::clone(&hits);

    let server_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            server_hits.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let body_size = MAX_BANDWIDTH_PROBE_BYTES + 1024 * 1024;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {body_size}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(header.as_bytes()).await.is_err() {
                continue;
            }
            let chunk = vec![0x41u8; 64 * 1024];
            let mut sent = 0usize;
            while sent < body_size {
                let to_send = chunk.len().min(body_size - sent);
                if stream.write_all(&chunk[..to_send]).await.is_err() {
                    break;
                }
                sent += to_send;
            }
        }
    });

    let probe_url = format!("http://{addr}/payload");
    let cfg = InternetProbeConfig {
        enabled: true,
        refresh_interval_seconds: 60,
        bandwidth_probe_enabled: true,
        geoip_db_path: None,
        asn_db_path: None,
        echo_urls: Vec::new(),
        dns_probe_host: String::new(),
        bandwidth_probe_url: Some(probe_url),
    };

    assert!(!should_run_bandwidth_probe(
        &cfg,
        LinkType::Ethernet,
        Some(true)
    ));
    assert!(!should_run_bandwidth_probe(
        &cfg,
        LinkType::Cellular,
        Some(false)
    ));
    assert!(should_run_bandwidth_probe(
        &cfg,
        LinkType::Ethernet,
        Some(false)
    ));

    let mut prober = DefaultInternetProber::new(&cfg);

    let metered_ctx = InternetProbeContext {
        link_type: LinkType::Wifi,
        metered_network: Some(true),
        local_ipv4_addrs: Vec::new(),
    };
    let metered_obs = prober.probe(&cfg, &metered_ctx).await;
    assert!(!metered_obs.bandwidth_probe_attempted);
    assert_eq!(metered_obs.downlink_mbps_est, None);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let cellular_ctx = InternetProbeContext {
        link_type: LinkType::Cellular,
        metered_network: None,
        local_ipv4_addrs: Vec::new(),
    };
    let cellular_obs = prober.probe(&cfg, &cellular_ctx).await;
    assert!(!cellular_obs.bandwidth_probe_attempted);
    assert_eq!(cellular_obs.downlink_mbps_est, None);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let allowed_ctx = InternetProbeContext {
        link_type: LinkType::Ethernet,
        metered_network: Some(false),
        local_ipv4_addrs: Vec::new(),
    };
    let allowed_obs = prober.probe(&cfg, &allowed_ctx).await;
    assert!(allowed_obs.bandwidth_probe_attempted);
    assert!(allowed_obs.downlink_mbps_est.is_some_and(|v| v > 0.0));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    server_task.abort();
}

struct ScriptedSampler {
    step: usize,
}

impl LocalSampler for ScriptedSampler {
    fn sample(&mut self, observed_at_unix_s: u64) -> LocalObservation {
        let mut obs = base_observation(observed_at_unix_s, 15.0);
        if self.step >= 1 {
            obs.os_limits.max_open_fds = Some(131_072);
        }
        self.step += 1;
        obs
    }
}

struct NoopProber;

impl InternetProber for NoopProber {
    fn probe<'a>(
        &'a mut self,
        _config: &'a InternetProbeConfig,
        _context: &'a InternetProbeContext,
    ) -> ProbeFuture<'a> {
        Box::pin(async { InternetProbeObservation::default() })
    }
}

#[tokio::test]
async fn event_subscription_filters_topics_and_delivers_profile_change() {
    let config = HostMetricsConfig {
        storage_paths: BTreeMap::from([("data".to_owned(), PathBuf::from("/unused"))]),
        internet_probes: InternetProbeConfig {
            enabled: false,
            ..InternetProbeConfig::default()
        },
        ..HostMetricsConfig::default()
    };

    let service = HostMetricsService::start_with_providers(
        config,
        Box::new(ScriptedSampler { step: 0 }),
        Box::new(NoopProber),
        Duration::from_millis(15),
        Duration::from_secs(60),
    )
    .expect("start scripted service");

    let mut sub = service.subscribe(&[Topic::Profile]);
    let event = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
        .await
        .expect("timed out waiting for ProfileChanged")
        .expect("subscription closed unexpectedly");

    assert_eq!(
        event,
        HostEvent::ProfileChanged {
            profile_revision: 2
        }
    );
    assert_eq!(service.profile().revision, 2);

    service.stop().await;
}

struct NetworkSwitchSampler {
    step: usize,
}

impl LocalSampler for NetworkSwitchSampler {
    fn sample(&mut self, observed_at_unix_s: u64) -> LocalObservation {
        let mut obs = base_observation(observed_at_unix_s, 15.0);
        if self.step >= 2 {
            obs.network.link_type = LinkType::Wifi;
        }
        self.step += 1;
        obs
    }
}

struct CountingProber {
    calls: Arc<AtomicUsize>,
}

impl InternetProber for CountingProber {
    fn probe<'a>(
        &'a mut self,
        _config: &'a InternetProbeConfig,
        context: &'a InternetProbeContext,
    ) -> ProbeFuture<'a> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let country = if context.link_type == LinkType::Wifi {
            "SE"
        } else {
            "FI"
        };
        Box::pin(async move {
            InternetProbeObservation {
                ip_country: Some(country.to_owned()),
                network_type: NetworkType::Residential,
                ip_stability: IpStability::Stable,
                behind_nat: Some(true),
                egress_ip_count: Some(count as u32),
                ..InternetProbeObservation::default()
            }
        })
    }
}

#[tokio::test]
async fn network_switch_retriggers_internet_probe_before_refresh_ttl() {
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let config = HostMetricsConfig {
        storage_paths: BTreeMap::from([("data".to_owned(), PathBuf::from("/unused"))]),
        internet_probes: InternetProbeConfig {
            enabled: true,
            refresh_interval_seconds: 3600,
            ..InternetProbeConfig::default()
        },
        ..HostMetricsConfig::default()
    };

    let service = HostMetricsService::start_with_providers(
        config,
        Box::new(NetworkSwitchSampler { step: 0 }),
        Box::new(CountingProber {
            calls: Arc::clone(&probe_calls),
        }),
        Duration::from_millis(15),
        Duration::from_secs(3600),
    )
    .expect("start service");

    let mut sub = service.subscribe(&[Topic::Profile]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if service.profile().network.ip_country.as_deref() == Some("SE") {
            break;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for re-probed country"
        );
        let _ = tokio::time::timeout(remaining, sub.next_event()).await;
    }

    assert!(probe_calls.load(Ordering::SeqCst) >= 2);
    service.stop().await;
}

#[test]
fn echo_ip_and_asn_classification_helpers_handle_formats() {
    assert_eq!(
        parse_echo_ip("203.0.113.42\n"),
        Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)))
    );
    assert_eq!(
        parse_echo_ip("fl=12f\nip=2001:db8::1\nts=123\n"),
        Some("2001:db8::1".parse::<IpAddr>().expect("valid v6"))
    );
    assert_eq!(
        parse_echo_ip(r#"{"ip":"198.51.100.7"}"#),
        Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)))
    );
    assert_eq!(
        classify_org_network_type("Hetzner Online GmbH"),
        NetworkType::Datacentre
    );
    assert_eq!(
        classify_org_network_type("Elisa Oyj Broadband"),
        NetworkType::Residential
    );
    assert_eq!(
        classify_org_network_type("University of Helsinki"),
        NetworkType::Education
    );
    assert_eq!(
        classify_org_network_type("Mullvad VPN AB"),
        NetworkType::VpnOrProxy
    );
}
