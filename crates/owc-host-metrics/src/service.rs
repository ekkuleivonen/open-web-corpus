use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::aggregator::{LocalObservation, MetricsAggregator};
use crate::config::HostMetricsConfig;
use crate::hardware::HardwareCollector;
use crate::network::NetworkCollector;
use crate::power::PowerCollector;
use crate::probes::{DefaultInternetProber, InternetProbeContext, InternetProber};
use crate::storage::StorageCollector;
use crate::types::{
    HostEvent, HostHeadroom, HostHealth, HostMetricsError, HostProfile, PowerSource, Topic,
};

const EVENT_CHANNEL_CAPACITY: usize = 64;
const BATTERY_MAX_SAMPLE_INTERVAL_SECONDS: u64 = 60;

pub(crate) trait LocalSampler: Send {
    fn sample(&mut self, observed_at_unix_s: u64) -> LocalObservation;
}

pub(crate) struct SystemLocalSampler {
    hardware: HardwareCollector,
    power: PowerCollector,
    network: NetworkCollector,
    storage: StorageCollector,
}

impl SystemLocalSampler {
    pub(crate) fn new(config: &HostMetricsConfig) -> Self {
        Self {
            hardware: HardwareCollector::new(),
            power: PowerCollector::new(),
            network: NetworkCollector::new(),
            storage: StorageCollector::new(
                config.storage_paths.clone(),
                config.storage_benchmark_enabled,
            ),
        }
    }
}

impl LocalSampler for SystemLocalSampler {
    fn sample(&mut self, observed_at_unix_s: u64) -> LocalObservation {
        let (platform, hardware, os_limits, capabilities) = self.hardware.detect_profile();
        let hardware_headroom = self.hardware.sample_headroom();
        let power = self.power.sample();
        let network = self.network.sample();
        let storage = self.storage.sample_all();

        LocalObservation {
            observed_at_unix_s,
            platform,
            hardware,
            os_limits,
            capabilities,
            network,
            power,
            hardware_headroom,
            storage,
        }
    }
}

struct SnapshotState {
    profile: HostProfile,
    health: HostHealth,
    headroom: HostHeadroom,
}

pub struct EventSubscription {
    rx: broadcast::Receiver<HostEvent>,
    topics: HashSet<Topic>,
}

impl EventSubscription {
    pub async fn next_event(&mut self) -> Option<HostEvent> {
        loop {
            match self.rx.recv().await {
                Ok(event) => {
                    if self.topics.contains(&event.topic()) {
                        return Some(event);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

pub struct HostMetricsService {
    state: Arc<RwLock<SnapshotState>>,
    events_tx: broadcast::Sender<HostEvent>,
    shutdown_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl HostMetricsService {
    pub fn start(config: HostMetricsConfig) -> Result<Self, HostMetricsError> {
        config.validate()?;
        let sampler = SystemLocalSampler::new(&config);
        let prober = DefaultInternetProber::new(&config.internet_probes);
        let sample_interval = Duration::from_secs(config.sample_interval_seconds);
        let probe_interval = Duration::from_secs(config.internet_probes.refresh_interval_seconds);
        Self::start_with_providers(
            config,
            Box::new(sampler),
            Box::new(prober),
            sample_interval,
            probe_interval,
        )
    }

    pub(crate) fn start_with_providers(
        config: HostMetricsConfig,
        mut sampler: Box<dyn LocalSampler>,
        mut prober: Box<dyn InternetProber>,
        base_sample_interval: Duration,
        probe_interval: Duration,
    ) -> Result<Self, HostMetricsError> {
        config.validate()?;
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            HostMetricsError::StartupFailed(
                "HostMetricsService::start requires an active Tokio runtime".to_owned(),
            )
        })?;

        let mut aggregator = MetricsAggregator::new(&config);
        let initial_obs = sampler.sample(now_unix_s());
        let mut last_probe_ctx = InternetProbeContext {
            link_type: initial_obs.network.link_type,
            metered_network: initial_obs.network.metered_network,
            local_ipv4_addrs: initial_obs.network.local_ipv4_addrs.clone(),
        };
        let _ = aggregator.apply_local(initial_obs);
        let (profile, health, headroom) = aggregator.snapshot().ok_or_else(|| {
            HostMetricsError::StartupFailed("initial host snapshot could not be built".to_owned())
        })?;

        let state = Arc::new(RwLock::new(SnapshotState {
            profile,
            health,
            headroom,
        }));
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let bg_state = Arc::clone(&state);
        let bg_events = events_tx.clone();
        let internet_cfg = config.internet_probes.clone();

        let task = handle.spawn(async move {
            let mut next_probe_due = if internet_cfg.enabled {
                Some(tokio::time::Instant::now())
            } else {
                None
            };

            loop {
                let adaptive_interval = compute_sample_interval(base_sample_interval, &bg_state);
                let next_local_due = tokio::time::Instant::now() + adaptive_interval;

                if let Some(probe_due) = next_probe_due
                    && probe_due <= tokio::time::Instant::now()
                {
                    let probe_obs = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_rx) => break,
                        res = prober.probe(&internet_cfg, &last_probe_ctx) => res,
                    };
                    let emitted = aggregator.apply_internet_probe(now_unix_s(), probe_obs);
                    publish_snapshot(&bg_state, &aggregator);
                    emit_events(&bg_events, emitted);
                    next_probe_due = Some(tokio::time::Instant::now() + probe_interval);
                    continue;
                }

                let wake_at = match next_probe_due {
                    Some(probe_due) => next_local_due.min(probe_due),
                    None => next_local_due,
                };

                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut shutdown_rx) => break,
                    _ = tokio::time::sleep_until(wake_at) => {}
                }

                if *shutdown_rx.borrow() {
                    break;
                }

                if tokio::time::Instant::now() >= next_local_due {
                    let obs = sampler.sample(now_unix_s());
                    let new_probe_ctx = InternetProbeContext {
                        link_type: obs.network.link_type,
                        metered_network: obs.network.metered_network,
                        local_ipv4_addrs: obs.network.local_ipv4_addrs.clone(),
                    };
                    if internet_cfg.enabled
                        && (new_probe_ctx.link_type != last_probe_ctx.link_type
                            || new_probe_ctx.local_ipv4_addrs != last_probe_ctx.local_ipv4_addrs)
                    {
                        next_probe_due = Some(tokio::time::Instant::now());
                    }
                    last_probe_ctx = new_probe_ctx;
                    let emitted = aggregator.apply_local(obs);
                    publish_snapshot(&bg_state, &aggregator);
                    emit_events(&bg_events, emitted);
                }
            }
        });

        Ok(Self {
            state,
            events_tx,
            shutdown_tx,
            task: Some(task),
        })
    }

    pub fn profile(&self) -> HostProfile {
        self.state
            .read()
            .expect("host metrics snapshot lock poisoned")
            .profile
            .clone()
    }

    pub fn health(&self) -> HostHealth {
        self.state
            .read()
            .expect("host metrics snapshot lock poisoned")
            .health
            .clone()
    }

    pub fn headroom(&self) -> HostHeadroom {
        self.state
            .read()
            .expect("host metrics snapshot lock poisoned")
            .headroom
            .clone()
    }

    pub fn subscribe(&self, topics: &[Topic]) -> EventSubscription {
        EventSubscription {
            rx: self.events_tx.subscribe(),
            topics: topics.iter().copied().collect(),
        }
    }

    pub async fn stop(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for HostMetricsService {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

fn compute_sample_interval(base: Duration, state: &Arc<RwLock<SnapshotState>>) -> Duration {
    let on_battery_or_low_power = state
        .read()
        .map(|s| {
            s.health.state.power == PowerSource::Battery
                || s.health.state.low_power_mode == Some(true)
        })
        .unwrap_or(false);
    if on_battery_or_low_power {
        let doubled = base.saturating_mul(2);
        let cap = Duration::from_secs(BATTERY_MAX_SAMPLE_INTERVAL_SECONDS);
        if base <= cap {
            doubled.min(cap)
        } else {
            doubled
        }
    } else {
        base
    }
}

fn publish_snapshot(state: &Arc<RwLock<SnapshotState>>, aggregator: &MetricsAggregator) {
    if let Some((profile, health, headroom)) = aggregator.snapshot()
        && let Ok(mut guard) = state.write()
    {
        guard.profile = profile;
        guard.health = health;
        guard.headroom = headroom;
    }
}

fn emit_events(tx: &broadcast::Sender<HostEvent>, events: Vec<HostEvent>) {
    for event in events {
        let _ = tx.send(event);
    }
}

pub(crate) fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
