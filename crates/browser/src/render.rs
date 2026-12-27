use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chromiumoxide::browser::Browser;
use chromiumoxide::cdp::browser_protocol::browser::BrowserContextId;
use chromiumoxide::cdp::browser_protocol::emulation::{
    SetDeviceMetricsOverrideParams, SetUserAgentOverrideParams,
};
use chromiumoxide::cdp::browser_protocol::fetch::{
    self, EventRequestPaused, FailRequestParams, RequestPattern,
};
use chromiumoxide::cdp::browser_protocol::network::{
    ErrorReason, EventDataReceived, EventLoadingFailed, EventLoadingFinished,
    EventRequestWillBeSent, EventResponseReceived, RequestId, ResourceType,
};
use chromiumoxide::cdp::browser_protocol::page::{
    AddScriptToEvaluateOnNewDocumentParams, EventDomContentEventFired, EventFrameNavigated,
    EventJavascriptDialogOpening, FrameId, GetFrameTreeParams, HandleJavaScriptDialogParams,
};
use chromiumoxide::cdp::browser_protocol::target::{
    CreateBrowserContextParams, CreateTargetParams,
};
use chromiumoxide::error::CdpError;
use chromiumoxide::page::Page;
use futures::StreamExt;
use serde::Deserialize;
use tempfile::TempDir;
use tokio::sync::{Mutex, Notify, RwLock};
use tokio::task::JoinHandle;
use url::Url;

use crate::proxy::{AddressPolicy, LoopbackProxy, ProxyLookup, ProxyOptions, SystemLookup};
use crate::{Browsers, CLOSE_TIMEOUT, DidNotStart, launch_browser, pin, scripts};

fn user_agent() -> String {
    let version = pin().version;
    let major = version.split('.').next().unwrap_or(version);
    format!(
        "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; OWCBot/{}; +https://github.com/ekkuleivonen/open-web-corpus) Chrome/{major}.0.0.0 Safari/537.36",
        env!("CARGO_PKG_VERSION")
    )
}

const DEFAULT_MAX_TRANSFER_BYTES: u64 = 20 * 1024 * 1024;
const DEFAULT_MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
const EVAL_TIMEOUT: Duration = Duration::from_secs(8);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DATA_REQUESTS: usize = 100;
const MAX_DOWNLOADS: usize = 10_000;
const LARGEST_DOWNLOADS: usize = 5;
const SHORT_QUIET: Duration = Duration::from_millis(300);
const READING_TIME: Duration = Duration::from_secs(3);
const SETTLE_POLL: Duration = Duration::from_millis(100);
const BOOT_POLL: Duration = Duration::from_millis(200);
const BOOT_TEXT_THRESHOLD: usize = 1500;

#[derive(Clone)]
pub struct RenderPolicy {
    pub user_agent: String,
    pub navigation_timeout: Duration,
    pub settle_quiet: Duration,
    pub settle_cap: Duration,
    pub arriving_cap: Duration,
    pub boot_cap: Duration,
    pub render_cap: Duration,
    pub max_transfer_bytes: u64,
    pub max_document_bytes: u64,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub recycle_after: usize,
    pub idle_shutdown: Duration,
    pub address_policy: AddressPolicy,
    pub restrict_connect_ports: bool,
    pub allow_no_sandbox: bool,
    pub lookup: Arc<dyn ProxyLookup>,
}

impl Default for RenderPolicy {
    fn default() -> Self {
        Self {
            user_agent: user_agent(),
            navigation_timeout: Duration::from_secs(30),
            settle_quiet: Duration::from_millis(1200),
            settle_cap: Duration::from_secs(6),
            arriving_cap: Duration::from_secs(15),
            boot_cap: Duration::from_secs(12),
            render_cap: Duration::from_secs(50),
            max_transfer_bytes: DEFAULT_MAX_TRANSFER_BYTES,
            max_document_bytes: DEFAULT_MAX_DOCUMENT_BYTES,
            viewport_width: 1280,
            viewport_height: 24_000,
            recycle_after: 50,
            idle_shutdown: Duration::from_secs(60),
            address_policy: AddressPolicy::PublicOnly,
            restrict_connect_ports: true,
            allow_no_sandbox: false,
            lookup: Arc::new(SystemLookup),
        }
    }
}

impl fmt::Debug for RenderPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderPolicy")
            .field("user_agent", &self.user_agent)
            .field("navigation_timeout", &self.navigation_timeout)
            .field("settle_quiet", &self.settle_quiet)
            .field("settle_cap", &self.settle_cap)
            .field("arriving_cap", &self.arriving_cap)
            .field("boot_cap", &self.boot_cap)
            .field("render_cap", &self.render_cap)
            .field("max_transfer_bytes", &self.max_transfer_bytes)
            .field("max_document_bytes", &self.max_document_bytes)
            .field("viewport_width", &self.viewport_width)
            .field("viewport_height", &self.viewport_height)
            .field("recycle_after", &self.recycle_after)
            .field("idle_shutdown", &self.idle_shutdown)
            .field("address_policy", &self.address_policy)
            .field("restrict_connect_ports", &self.restrict_connect_ports)
            .field("allow_no_sandbox", &self.allow_no_sandbox)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPage {
    pub browser: String,
    pub final_url: String,
    pub http_status: Option<u16>,
    pub response_headers: Vec<(String, String)>,
    pub html: String,
    pub visible_text: String,
    pub clutter_stripped_text: String,
    pub content_iframes: Vec<String>,
    pub iframes_inspected: bool,
    pub has_empty_mount: bool,
    pub has_loading_placeholders: bool,
    pub document_too_large: bool,
    pub transfer_capped: bool,
    pub bytes_transferred: u64,
    pub largest_downloads: Vec<(String, u64)>,
    pub proxy_blocked_requests: u64,
    pub data_requests: Vec<(String, u16)>,
    pub navigation_error: Option<String>,
    pub took: Duration,
}

#[derive(Clone)]
pub struct BrowserRunner {
    inner: Arc<RunnerInner>,
}

struct RunnerInner {
    browsers: Browsers,
    policy: RenderPolicy,
    state: std::sync::Mutex<RunnerState>,
    launch_lock: Mutex<()>,
}

struct RunnerState {
    current: Option<Arc<WarmInstance>>,
    renders_started: usize,
    last_used: Instant,
    generation: u64,
    shutdown_epoch: u64,
}

struct WarmInstance {
    generation: u64,
    browser: RwLock<Browser>,
    version: String,
    child_pid: Option<u32>,
    events: Mutex<Option<JoinHandle<()>>>,
    proxy: LoopbackProxy,
    _profile: TempDir,
    alive: Arc<AtomicBool>,
    dead_notify: Arc<Notify>,
    active: AtomicUsize,
    drain_notify: Notify,
    drain_timeout: Duration,
}

impl WarmInstance {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn mark_dead(&self) {
        self.alive.store(false, Ordering::Release);
        self.dead_notify.notify_waiters();
    }

    async fn close_after_drain(self: Arc<Self>) {
        let deadline = Instant::now() + self.drain_timeout;
        loop {
            let notified = self.drain_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.active.load(Ordering::Acquire) == 0 {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
        self.close_now().await;
    }

    async fn close_now(&self) {
        self.mark_dead();
        {
            let mut browser = self.browser.write().await;
            let closed = tokio::time::timeout(CLOSE_TIMEOUT, async {
                browser.close().await.ok()?;
                browser.wait().await.ok()
            })
            .await;
            if !matches!(closed, Ok(Some(_))) {
                let _ = browser.kill().await;
            }
        }
        if let Some(handle) = self.events.lock().await.take() {
            handle.abort();
        }
        self.proxy.shutdown();
    }
}

struct InstanceLease {
    instance: Arc<WarmInstance>,
}

impl InstanceLease {
    fn new(instance: Arc<WarmInstance>) -> Self {
        instance.active.fetch_add(1, Ordering::AcqRel);
        Self { instance }
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        if self.instance.active.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.instance.drain_notify.notify_waiters();
        }
    }
}

impl BrowserRunner {
    pub fn new(browsers: Browsers, policy: RenderPolicy) -> Self {
        Self {
            inner: Arc::new(RunnerInner {
                browsers,
                policy,
                state: std::sync::Mutex::new(RunnerState {
                    current: None,
                    renders_started: 0,
                    last_used: Instant::now(),
                    generation: 0,
                    shutdown_epoch: 0,
                }),
                launch_lock: Mutex::new(()),
            }),
        }
    }

    pub fn with_defaults(browsers: Browsers) -> Self {
        Self::new(browsers, RenderPolicy::default())
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, RunnerState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub async fn child_pid(&self) -> Option<u32> {
        let state = self.lock_state();
        state
            .current
            .as_ref()
            .and_then(|instance| instance.child_pid)
    }

    pub async fn wait_current_exit(&self) {
        let current = {
            let state = self.lock_state();
            state.current.clone()
        };
        if let Some(instance) = current {
            let notified = instance.dead_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !instance.is_alive() {
                return;
            }
            notified.await;
        }
    }

    pub async fn shutdown(&self) {
        let current = {
            let mut state = self.lock_state();
            state.shutdown_epoch = state.shutdown_epoch.wrapping_add(1);
            state.renders_started = 0;
            state.current.take()
        };
        if let Some(instance) = current {
            instance.close_now().await;
        }
    }

    pub async fn render(&self, url: &str) -> Result<RenderedPage> {
        let parsed = Url::parse(url).with_context(|| format!("invalid URL: {url}"))?;
        ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "unsupported URL scheme: {}",
            parsed.scheme()
        );
        ensure!(
            parsed.username().is_empty() && parsed.password().is_none(),
            "URLs with credentials are not allowed"
        );
        let mut last_error = None;
        for attempt in 0..2 {
            let lease = self.acquire().await?;
            match self.render_in_instance(&lease.instance, url).await {
                Ok(page) => {
                    let mut state = self.lock_state();
                    state.last_used = Instant::now();
                    return Ok(page);
                }
                Err(RenderAttemptError::BrowserBroken(err)) => {
                    lease.instance.mark_dead();
                    let evict = {
                        let mut state = self.lock_state();
                        if state
                            .current
                            .as_ref()
                            .is_some_and(|cur| cur.generation == lease.instance.generation)
                        {
                            state.renders_started = 0;
                            state.current.take()
                        } else {
                            None
                        }
                    };
                    drop(lease);
                    if let Some(dead) = evict {
                        tokio::spawn(async move {
                            dead.close_now().await;
                        });
                    }
                    if attempt == 0 {
                        last_error = Some(err);
                    } else {
                        return Err(err);
                    }
                }
                Err(RenderAttemptError::Fatal(err)) => {
                    return Err(err);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("render failed")))
    }

    fn try_lease_current(
        state: &mut RunnerState,
        recycle_limit: usize,
    ) -> (Option<InstanceLease>, Option<Arc<WarmInstance>>) {
        if let Some(current) = state.current.as_ref() {
            if current.is_alive() && state.renders_started < recycle_limit {
                let lease = InstanceLease::new(Arc::clone(current));
                state.renders_started += 1;
                state.last_used = Instant::now();
                let retiring = if state.renders_started >= recycle_limit {
                    state.renders_started = 0;
                    state.current.take()
                } else {
                    None
                };
                return (Some(lease), retiring);
            }
            state.renders_started = 0;
            return (None, state.current.take());
        }
        (None, None)
    }

    async fn acquire(&self) -> Result<InstanceLease> {
        let recycle_limit = self.inner.policy.recycle_after.max(1);
        let (fast_lease, fast_retiring) = {
            let mut state = self.lock_state();
            Self::try_lease_current(&mut state, recycle_limit)
        };
        if let Some(old) = fast_retiring {
            tokio::spawn(async move {
                old.close_after_drain().await;
            });
        }
        if let Some(lease) = fast_lease {
            return Ok(lease);
        }

        let _launch_guard = self.inner.launch_lock.lock().await;
        let (generation, shutdown_epoch, stale) = {
            let mut state = self.lock_state();
            let (lease, retiring) = Self::try_lease_current(&mut state, recycle_limit);
            if let Some(lease) = lease {
                drop(state);
                if let Some(old) = retiring {
                    tokio::spawn(async move {
                        old.close_after_drain().await;
                    });
                }
                return Ok(lease);
            }
            state.generation += 1;
            (state.generation, state.shutdown_epoch, retiring)
        };
        if let Some(old) = stale {
            tokio::spawn(async move {
                old.close_after_drain().await;
            });
        }

        let launched = Arc::new(self.launch_instance(generation).await?);
        let (lease, retiring, cancelled, start_watcher) = {
            let mut state = self.lock_state();
            if state.shutdown_epoch != shutdown_epoch {
                (None, None, true, false)
            } else {
                let lease = InstanceLease::new(Arc::clone(&launched));
                state.renders_started = 1;
                state.last_used = Instant::now();
                if state.renders_started >= recycle_limit {
                    state.renders_started = 0;
                    (Some(lease), Some(Arc::clone(&launched)), false, false)
                } else {
                    state.current = Some(Arc::clone(&launched));
                    (Some(lease), None, false, true)
                }
            }
        };
        if cancelled {
            launched.close_now().await;
            bail!("browser runner was shut down during launch");
        }
        if let Some(retiring) = retiring {
            tokio::spawn(async move {
                retiring.close_after_drain().await;
            });
        }
        if start_watcher {
            self.spawn_idle_watcher(generation);
        }
        Ok(lease.expect("lease was created"))
    }

    fn spawn_idle_watcher(&self, generation: u64) {
        let idle_limit = self.inner.policy.idle_shutdown;
        if idle_limit.is_zero() {
            return;
        }
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            loop {
                let (wait_for, to_close) = {
                    let mut state = inner
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let Some(current) = state.current.as_ref() else {
                        return;
                    };
                    if current.generation != generation {
                        return;
                    }
                    if !current.is_alive() {
                        state.renders_started = 0;
                        (None, state.current.take())
                    } else {
                        let elapsed = state.last_used.elapsed();
                        if current.active.load(Ordering::Acquire) == 0 && elapsed >= idle_limit {
                            state.renders_started = 0;
                            (None, state.current.take())
                        } else {
                            (
                                Some(
                                    idle_limit
                                        .saturating_sub(elapsed)
                                        .max(Duration::from_millis(200)),
                                ),
                                None,
                            )
                        }
                    }
                };
                if let Some(instance) = to_close {
                    instance.close_now().await;
                    return;
                }
                let Some(wait_for) = wait_for else {
                    return;
                };
                tokio::time::sleep(wait_for).await;
            }
        });
    }

    async fn launch_instance(&self, generation: u64) -> Result<WarmInstance> {
        ensure!(
            self.inner.browsers.installed(),
            "the browser for this release is not installed"
        );
        let folder = self.inner.browsers.folder();
        let proxy = LoopbackProxy::start_with_options(ProxyOptions {
            policy: self.inner.policy.address_policy.clone(),
            lookup: Arc::clone(&self.inner.policy.lookup),
            max_transfer_bytes: u64::MAX,
            restrict_connect_ports: self.inner.policy.restrict_connect_ports,
        })
        .await?;
        let allow_no_sandbox =
            self.inner.policy.allow_no_sandbox || self.inner.browsers.allows_no_sandbox();
        let (mut browser, mut handler, profile) = launch_browser(
            &folder,
            proxy.addr(),
            (self.inner.policy.viewport_width, 800),
            LAUNCH_TIMEOUT,
            allow_no_sandbox,
        )
        .await?;
        let child_pid = browser
            .get_mut_child()
            .and_then(|child| child.as_mut_inner().id());
        let alive = Arc::new(AtomicBool::new(true));
        let dead_notify = Arc::new(Notify::new());
        let alive_flag = Arc::clone(&alive);
        let dead_signal = Arc::clone(&dead_notify);
        let events = tokio::spawn(async move {
            while let Some(item) = handler.next().await {
                if item.is_err() {
                    break;
                }
            }
            alive_flag.store(false, Ordering::Release);
            dead_signal.notify_waiters();
        });
        let version = match tokio::time::timeout(LAUNCH_TIMEOUT, browser.version()).await {
            Ok(Ok(info)) => info.product,
            Ok(Err(err)) => {
                events.abort();
                let _ = browser.kill().await;
                return Err(DidNotStart(err.to_string()).into());
            }
            Err(_) => {
                events.abort();
                let _ = browser.kill().await;
                return Err(DidNotStart("timed out reading browser version".to_owned()).into());
            }
        };
        if version.rsplit('/').next() != Some(pin().version) {
            events.abort();
            let _ = browser.kill().await;
            bail!(
                "the browser reports {version}, not the pinned {}",
                pin().version
            );
        }
        Ok(WarmInstance {
            generation,
            browser: RwLock::new(browser),
            version,
            child_pid,
            events: Mutex::new(Some(events)),
            proxy,
            _profile: profile,
            alive,
            dead_notify,
            active: AtomicUsize::new(0),
            drain_notify: Notify::new(),
            drain_timeout: self
                .inner
                .policy
                .render_cap
                .saturating_add(Duration::from_secs(5)),
        })
    }

    async fn render_in_instance(
        &self,
        instance: &Arc<WarmInstance>,
        url: &str,
    ) -> std::result::Result<RenderedPage, RenderAttemptError> {
        let started = Instant::now();
        let render_proxy = LoopbackProxy::start_with_options(ProxyOptions {
            policy: self.inner.policy.address_policy.clone(),
            lookup: Arc::clone(&self.inner.policy.lookup),
            max_transfer_bytes: self.inner.policy.max_transfer_bytes,
            restrict_connect_ports: self.inner.policy.restrict_connect_ports,
        })
        .await
        .map_err(RenderAttemptError::Fatal)?;

        let ctx_params = CreateBrowserContextParams::builder()
            .dispose_on_detach(true)
            .proxy_server(render_proxy.proxy_url())
            .proxy_bypass_list("<-loopback>")
            .build();

        let ctx_id = {
            let browser = instance.browser.read().await;
            match tokio::time::timeout(CLEANUP_TIMEOUT, browser.create_browser_context(ctx_params))
                .await
            {
                Ok(Ok(id)) => id,
                Ok(Err(err)) => {
                    return Err(RenderAttemptError::BrowserBroken(anyhow!(
                        "create browser context failed: {err}"
                    )));
                }
                Err(_) => {
                    return Err(RenderAttemptError::BrowserBroken(anyhow!(
                        "create browser context timed out"
                    )));
                }
            }
        };

        let mut cleanup = ContextCleanupGuard::new(Arc::clone(instance), ctx_id.clone());

        let target_params = CreateTargetParams::builder()
            .url("about:blank")
            .browser_context_id(ctx_id)
            .build()
            .map_err(|err| RenderAttemptError::Fatal(anyhow!(err)))?;

        let new_page_result = {
            let browser = instance.browser.read().await;
            tokio::time::timeout(CLEANUP_TIMEOUT, browser.new_page(target_params)).await
        };

        match new_page_result {
            Ok(Ok(page)) => cleanup.set_page(page),
            Ok(Err(err)) => {
                cleanup.cleanup_now().await;
                return Err(RenderAttemptError::BrowserBroken(anyhow!(
                    "create page failed: {err}"
                )));
            }
            Err(_) => {
                cleanup.cleanup_now().await;
                return Err(RenderAttemptError::BrowserBroken(anyhow!(
                    "create page timed out"
                )));
            }
        }

        let outcome = tokio::time::timeout(
            self.inner.policy.render_cap,
            run_page_render(
                cleanup.page().expect("page was just created"),
                &self.inner.policy,
                &render_proxy,
                &instance.version,
                url,
                started,
            ),
        )
        .await;

        cleanup.cleanup_now().await;
        render_proxy.shutdown();

        match outcome {
            Ok(Ok(rendered)) => Ok(rendered),
            Ok(Err(err)) => {
                if !instance.is_alive() {
                    Err(RenderAttemptError::BrowserBroken(err))
                } else {
                    Err(RenderAttemptError::Fatal(err))
                }
            }
            Err(_) => {
                if !instance.is_alive() {
                    Err(RenderAttemptError::BrowserBroken(anyhow!(
                        "browser exited during render"
                    )))
                } else {
                    Err(RenderAttemptError::Fatal(anyhow!(
                        "render timed out after {} s",
                        self.inner.policy.render_cap.as_secs()
                    )))
                }
            }
        }
    }
}

struct ContextCleanupGuard {
    instance: Arc<WarmInstance>,
    ctx_id: Option<BrowserContextId>,
    page: Option<Page>,
}

impl ContextCleanupGuard {
    fn new(instance: Arc<WarmInstance>, ctx_id: BrowserContextId) -> Self {
        Self {
            instance,
            ctx_id: Some(ctx_id),
            page: None,
        }
    }

    fn set_page(&mut self, page: Page) {
        self.page = Some(page);
    }

    fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    async fn cleanup_now(&mut self) {
        if let Some(page) = self.page.take() {
            let _ = tokio::time::timeout(CLEANUP_TIMEOUT, page.close()).await;
        }
        if let Some(ctx_id) = self.ctx_id.take() {
            let browser = self.instance.browser.read().await;
            let _ = tokio::time::timeout(CLEANUP_TIMEOUT, browser.dispose_browser_context(ctx_id))
                .await;
        }
    }
}

impl Drop for ContextCleanupGuard {
    fn drop(&mut self) {
        let page = self.page.take();
        let ctx_id = self.ctx_id.take();
        if page.is_none() && ctx_id.is_none() {
            return;
        }
        let instance = Arc::clone(&self.instance);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Some(page) = page {
                    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, page.close()).await;
                }
                if let Some(ctx_id) = ctx_id {
                    let browser = instance.browser.read().await;
                    let _ = tokio::time::timeout(
                        CLEANUP_TIMEOUT,
                        browser.dispose_browser_context(ctx_id),
                    )
                    .await;
                }
            });
        }
    }
}

struct TaskAbortGuard(Vec<JoinHandle<()>>);

impl TaskAbortGuard {
    fn new() -> Self {
        Self(Vec::with_capacity(7))
    }

    fn push(&mut self, handle: JoinHandle<()>) {
        self.0.push(handle);
    }

    fn abort_all(&mut self) {
        for handle in self.0.drain(..) {
            handle.abort();
        }
    }
}

impl Drop for TaskAbortGuard {
    fn drop(&mut self) {
        self.abort_all();
    }
}

enum RenderAttemptError {
    BrowserBroken(anyhow::Error),
    Fatal(anyhow::Error),
}

struct NetworkTracker {
    main_frame_id: Option<FrameId>,
    target_site: Option<String>,
    main_request_id: Option<RequestId>,
    http_status: Option<u16>,
    response_headers: Vec<(String, String)>,
    final_url: Option<String>,
    navigation_error: Option<String>,
    inflight_same_site_data: HashSet<RequestId>,
    inflight_scripts: HashSet<RequestId>,
    ended_requests: HashSet<RequestId>,
    total_data_requests: usize,
    data_requests: Vec<(String, u16)>,
    cdp_encoded_bytes: u64,
    downloads: HashMap<RequestId, (String, u64)>,
    dom_content_loaded: bool,
}

impl NetworkTracker {
    fn new(url: &str, main_frame_id: Option<FrameId>) -> Self {
        Self {
            main_frame_id,
            target_site: url_site(url),
            main_request_id: None,
            http_status: None,
            response_headers: Vec::new(),
            final_url: None,
            navigation_error: None,
            inflight_same_site_data: HashSet::new(),
            inflight_scripts: HashSet::new(),
            ended_requests: HashSet::new(),
            total_data_requests: 0,
            data_requests: Vec::new(),
            cdp_encoded_bytes: 0,
            downloads: HashMap::new(),
            dom_content_loaded: false,
        }
    }

    fn largest_downloads(&self) -> Vec<(String, u64)> {
        let mut downloads: Vec<_> = self
            .downloads
            .values()
            .filter(|(_, bytes)| *bytes > 0)
            .cloned()
            .collect();
        downloads.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        downloads.truncate(LARGEST_DOWNLOADS);
        downloads
    }

    fn is_same_site(&self, url: &str) -> bool {
        match (&self.target_site, url_site(url)) {
            (Some(left), Some(right)) => left == &right,
            _ => false,
        }
    }

    fn request_started(
        &mut self,
        request_id: RequestId,
        frame_id: Option<&FrameId>,
        resource_type: Option<&ResourceType>,
        url: &str,
        document_url: &str,
    ) {
        let is_main_frame = match (&self.main_frame_id, frame_id) {
            (Some(main), Some(current)) => main == current,
            _ => false,
        };
        if resource_type == Some(&ResourceType::Document)
            && (is_main_frame || self.main_request_id.is_none())
        {
            self.main_request_id = Some(request_id.clone());
            if let Some(site) = url_site(url) {
                self.target_site = Some(site);
            }
        }
        if self.downloads.len() < MAX_DOWNLOADS
            && let Some(clean_url) = without_query(url)
        {
            self.downloads.insert(request_id.clone(), (clean_url, 0));
        }
        let is_worker = document_url == url;
        if resource_type == Some(&ResourceType::Script)
            && is_main_frame
            && !is_worker
            && !self.ended_requests.contains(&request_id)
        {
            self.inflight_scripts.insert(request_id.clone());
        }
        if matches!(resource_type, Some(ResourceType::Fetch | ResourceType::Xhr))
            && self.is_same_site(url)
        {
            if !self.ended_requests.contains(&request_id) {
                self.inflight_same_site_data.insert(request_id);
            }
            self.total_data_requests += 1;
        }
    }

    fn request_finished(&mut self, request_id: RequestId, encoded_data_length: f64) {
        if encoded_data_length > 0.0 {
            self.cdp_encoded_bytes = self
                .cdp_encoded_bytes
                .saturating_add(encoded_data_length as u64);
            if let Some((_, bytes)) = self.downloads.get_mut(&request_id) {
                *bytes = encoded_data_length as u64;
            }
        }
        self.mark_ended(request_id);
    }

    fn request_failed(&mut self, request_id: RequestId, error_text: &str) {
        if self
            .main_request_id
            .as_ref()
            .is_some_and(|id| id == &request_id)
            && self.navigation_error.is_none()
        {
            self.navigation_error = Some(error_text.to_owned());
        }
        self.mark_ended(request_id);
    }

    fn mark_ended(&mut self, request_id: RequestId) {
        self.inflight_same_site_data.remove(&request_id);
        self.inflight_scripts.remove(&request_id);
        self.ended_requests.insert(request_id);
    }
}

fn without_query(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

fn url_site(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?;
    owc_address::site(host)
}

#[derive(Debug, Deserialize)]
struct PageStateEval {
    chars: usize,
    mount: bool,
    placeholders: bool,
}

#[derive(Debug, Deserialize)]
struct ContentIframesEval {
    iframes: Vec<String>,
    inspected: bool,
}

#[derive(Debug, Deserialize)]
struct BoundedHtmlEval {
    #[serde(rename = "tooLarge")]
    too_large: bool,
    html: String,
}

#[derive(Debug, Deserialize)]
struct BoundedTextEval {
    #[serde(rename = "tooLarge")]
    too_large: bool,
    text: String,
}

async fn eval_bounded<T: serde::de::DeserializeOwned>(page: &Page, expression: &str) -> Result<T> {
    let result = tokio::time::timeout(EVAL_TIMEOUT, page.evaluate(expression))
        .await
        .map_err(|_| anyhow!("page evaluation timed out"))??;
    Ok(result.into_value()?)
}

pub(super) fn parse_cdp_headers(
    headers: &chromiumoxide::cdp::browser_protocol::network::Headers,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(map) = headers.inner().as_object() {
        for (name, value) in map {
            if let Some(text) = value.as_str() {
                for part in text.split('\n') {
                    out.push((name.clone(), part.to_owned()));
                }
            }
        }
    }
    out
}

async fn run_page_render(
    page: &Page,
    policy: &RenderPolicy,
    proxy: &LoopbackProxy,
    browser_version: &str,
    url: &str,
    started: Instant,
) -> Result<RenderedPage> {
    page.execute(
        SetDeviceMetricsOverrideParams::builder()
            .width(i64::from(policy.viewport_width))
            .height(i64::from(policy.viewport_height))
            .device_scale_factor(1.0)
            .mobile(false)
            .build()
            .map_err(|err| anyhow!(err))?,
    )
    .await?;

    if !policy.user_agent.is_empty() {
        page.execute(
            SetUserAgentOverrideParams::builder()
                .user_agent(policy.user_agent.clone())
                .build()
                .map_err(|err| anyhow!(err))?,
        )
        .await?;
    }

    page.execute(AddScriptToEvaluateOnNewDocumentParams::new(
        scripts::MUTATION_COUNTER,
    ))
    .await?;

    let main_frame_id = page
        .execute(GetFrameTreeParams::default())
        .await
        .ok()
        .map(|resp| resp.result.frame_tree.frame.id);

    let mut paused_events = page.event_listener::<EventRequestPaused>().await?;
    page.execute(
        fetch::EnableParams::builder()
            .pattern(
                RequestPattern::builder()
                    .resource_type(ResourceType::Image)
                    .build(),
            )
            .pattern(
                RequestPattern::builder()
                    .resource_type(ResourceType::Media)
                    .build(),
            )
            .pattern(
                RequestPattern::builder()
                    .resource_type(ResourceType::Font)
                    .build(),
            )
            .build(),
    )
    .await?;

    let mut listener_tasks = TaskAbortGuard::new();

    let mut dialog_events = page
        .event_listener::<EventJavascriptDialogOpening>()
        .await?;
    let dialog_page = page.clone();
    listener_tasks.push(tokio::spawn(async move {
        while dialog_events.next().await.is_some() {
            let _ = dialog_page
                .execute(HandleJavaScriptDialogParams::new(false))
                .await;
        }
    }));

    let fetch_page = page.clone();
    listener_tasks.push(tokio::spawn(async move {
        while let Some(event) = paused_events.next().await {
            let _ = fetch_page
                .execute(FailRequestParams::new(
                    event.request_id.clone(),
                    ErrorReason::BlockedByClient,
                ))
                .await;
        }
    }));

    let tracker = Arc::new(Mutex::new(NetworkTracker::new(url, main_frame_id)));
    let mut req_events = page.event_listener::<EventRequestWillBeSent>().await?;
    let mut resp_events = page.event_listener::<EventResponseReceived>().await?;
    let mut data_events = page.event_listener::<EventDataReceived>().await?;
    let mut fin_events = page.event_listener::<EventLoadingFinished>().await?;
    let mut fail_events = page.event_listener::<EventLoadingFailed>().await?;
    let mut dcl_events = page.event_listener::<EventDomContentEventFired>().await?;
    let mut nav_events = page.event_listener::<EventFrameNavigated>().await?;

    let tracker_req = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        while let Some(ev) = req_events.next().await {
            tracker_req.lock().await.request_started(
                ev.request_id.clone(),
                ev.frame_id.as_ref(),
                ev.r#type.as_ref(),
                &ev.request.url,
                &ev.document_url,
            );
        }
    }));

    let tracker_resp = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        while let Some(ev) = resp_events.next().await {
            let mut state = tracker_resp.lock().await;
            let is_main = state
                .main_request_id
                .as_ref()
                .is_some_and(|id| id == &ev.request_id)
                || (ev.r#type == ResourceType::Document
                    && state
                        .main_frame_id
                        .as_ref()
                        .zip(ev.frame_id.as_ref())
                        .is_some_and(|(main, cur)| main == cur));
            if is_main {
                state.http_status = u16::try_from(ev.response.status).ok();
                state.response_headers = parse_cdp_headers(&ev.response.headers);
                state.final_url = Some(ev.response.url.clone());
                if let Some(site) = url_site(&ev.response.url) {
                    state.target_site = Some(site);
                }
            }
            if matches!(ev.r#type, ResourceType::Fetch | ResourceType::Xhr)
                && state.is_same_site(&ev.response.url)
                && state.data_requests.len() < MAX_DATA_REQUESTS
                && let Ok(status) = u16::try_from(ev.response.status)
            {
                state.data_requests.push((ev.response.url.clone(), status));
            }
        }
    }));

    let tracker_data = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        while let Some(ev) = data_events.next().await {
            let received = if ev.encoded_data_length > 0 {
                ev.encoded_data_length
            } else {
                ev.data_length
            };
            if let Some((_, bytes)) = tracker_data.lock().await.downloads.get_mut(&ev.request_id) {
                *bytes = bytes.saturating_add(received.max(0) as u64);
            }
        }
    }));

    let tracker_fin = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        while let Some(ev) = fin_events.next().await {
            tracker_fin
                .lock()
                .await
                .request_finished(ev.request_id.clone(), ev.encoded_data_length);
        }
    }));

    let tracker_fail = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        while let Some(ev) = fail_events.next().await {
            tracker_fail
                .lock()
                .await
                .request_failed(ev.request_id.clone(), &ev.error_text);
        }
    }));

    let tracker_lifecycle = Arc::clone(&tracker);
    listener_tasks.push(tokio::spawn(async move {
        loop {
            tokio::select! {
                ev = dcl_events.next() => {
                    if ev.is_none() {
                        break;
                    }
                    tracker_lifecycle.lock().await.dom_content_loaded = true;
                }
                ev = nav_events.next() => {
                    let Some(ev) = ev else {
                        break;
                    };
                    let mut state = tracker_lifecycle.lock().await;
                    if ev.frame.parent_id.is_none() {
                        state.final_url = Some(ev.frame.url.clone());
                    }
                }
            }
        }
    }));

    let loaded = tokio::select! {
        biased;
        _ = proxy.wait_capped() => Ok(()),
        outcome = tokio::time::timeout(policy.navigation_timeout, page.goto(url)) => {
            outcome.unwrap_or(Err(CdpError::Timeout)).map(drop)
        }
    };
    if let Err(error) = loaded {
        let mut state = tracker.lock().await;
        if state.navigation_error.is_none() {
            let arrived = state.dom_content_loaded || state.http_status.is_some();
            state.navigation_error = navigation_failure(error, arrived);
        }
    }

    let current_href = eval_bounded::<String>(page, scripts::LOCATION_HREF)
        .await
        .ok()
        .filter(|href| !href.is_empty());

    let mut nav_error = tracker.lock().await.navigation_error.clone();
    if nav_error.is_none()
        && current_href
            .as_deref()
            .is_some_and(|href| href.starts_with("chrome-error://"))
    {
        nav_error = current_href.clone();
    }

    if nav_error.is_none() && !proxy.transfer_capped() {
        let settle_start = Instant::now();
        let left = policy
            .render_cap
            .saturating_sub(started.elapsed() + policy.boot_cap + READING_TIME);
        let arriving_cap = policy.arriving_cap.min(left).max(policy.settle_cap);
        let mut last_mut = eval_bounded::<f64>(page, scripts::MUTATION_READ)
            .await
            .unwrap_or(0.0) as u64;
        let mut quiet_since = Instant::now();

        while settle_start.elapsed() < arriving_cap && !proxy.transfer_capped() {
            tokio::time::sleep(SETTLE_POLL).await;
            let Ok(cur_mut_val) = eval_bounded::<f64>(page, scripts::MUTATION_READ).await else {
                break;
            };
            let cur_mut = cur_mut_val as u64;
            let (inflight, total_data) = {
                let state = tracker.lock().await;
                (
                    state.inflight_same_site_data.len() + state.inflight_scripts.len(),
                    state.total_data_requests,
                )
            };
            let changed = cur_mut != last_mut && settle_start.elapsed() < policy.settle_cap;
            last_mut = cur_mut;
            if changed || inflight > 0 {
                quiet_since = Instant::now();
            } else {
                let needed = if total_data == 0 {
                    policy.settle_quiet.min(SHORT_QUIET)
                } else {
                    policy.settle_quiet
                };
                if quiet_since.elapsed() >= needed {
                    break;
                }
            }
        }

        let boot_start = Instant::now();
        if let Ok(mut page_state) = eval_bounded::<PageStateEval>(page, scripts::PAGE_STATE).await {
            let mut stalled_since = Instant::now();
            while (page_state.chars < BOOT_TEXT_THRESHOLD
                || page_state.mount
                || page_state.placeholders)
                && boot_start.elapsed() < policy.boot_cap
                && !proxy.transfer_capped()
            {
                let (inflight, total_data) = {
                    let state = tracker.lock().await;
                    (
                        state.inflight_same_site_data.len(),
                        state.total_data_requests,
                    )
                };
                if inflight == 0
                    && !page_state.mount
                    && !page_state.placeholders
                    && total_data == 0
                    && stalled_since.elapsed() >= policy.settle_quiet.min(SHORT_QUIET)
                {
                    break;
                }
                tokio::time::sleep(BOOT_POLL).await;
                let cur_mut = eval_bounded::<f64>(page, scripts::MUTATION_READ)
                    .await
                    .map(|val| val as u64)
                    .unwrap_or(last_mut);
                let Ok(next_state) = eval_bounded::<PageStateEval>(page, scripts::PAGE_STATE).await
                else {
                    break;
                };
                let inflight_after = tracker.lock().await.inflight_same_site_data.len();
                let progressed = next_state.chars > page_state.chars
                    || cur_mut != last_mut
                    || inflight_after > 0
                    || (page_state.mount && !next_state.mount)
                    || (page_state.placeholders && !next_state.placeholders);
                last_mut = cur_mut;
                page_state = next_state;
                if progressed {
                    stalled_since = Instant::now();
                } else if stalled_since.elapsed() >= policy.settle_quiet {
                    break;
                }
            }
        }
    }

    let tracked_url = tracker
        .lock()
        .await
        .final_url
        .clone()
        .filter(|href| !href.is_empty() && href != "about:blank");
    let final_url = tracked_url
        .or_else(|| current_href.filter(|href| href.starts_with("chrome-error://")))
        .unwrap_or_else(|| url.to_owned());

    if nav_error.is_none() && final_url.starts_with("chrome-error://") {
        nav_error = Some(final_url.clone());
    }

    let outer_script = scripts::outer_html_script(policy.max_document_bytes);
    let outer_eval = eval_bounded::<BoundedHtmlEval>(page, &outer_script)
        .await
        .context("failed to evaluate rendered HTML")?;
    let (
        document_too_large,
        html,
        visible_text,
        clutter_stripped_text,
        content_iframes,
        iframes_inspected,
        has_empty_mount,
        has_loading_placeholders,
    ) = if outer_eval.too_large {
        (
            true,
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
            false,
            false,
            false,
        )
    } else {
        let body_script = scripts::body_text_script(policy.max_document_bytes);
        let body_eval = eval_bounded::<BoundedTextEval>(page, &body_script)
            .await
            .context("failed to evaluate rendered visible text")?;
        if body_eval.too_large {
            (
                true,
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
                false,
                false,
                false,
            )
        } else {
            let clutter_script = scripts::clutter_stripped_text_script(policy.max_document_bytes);
            let clutter_eval = eval_bounded::<BoundedTextEval>(page, &clutter_script)
                .await
                .context("failed to evaluate clutter-stripped text")?;
            if clutter_eval.too_large {
                (
                    true,
                    String::new(),
                    String::new(),
                    String::new(),
                    Vec::new(),
                    false,
                    false,
                    false,
                )
            } else {
                let (content_iframes, iframes_inspected) = match eval_bounded::<ContentIframesEval>(
                    page,
                    scripts::CONTENT_IFRAMES,
                )
                .await
                {
                    Ok(val) => (val.iframes, val.inspected),
                    Err(_) => (Vec::new(), false),
                };
                let (has_empty_mount, has_loading_placeholders) =
                    match eval_bounded::<PageStateEval>(page, scripts::PAGE_STATE).await {
                        Ok(val) => (val.mount, val.placeholders),
                        Err(_) => (false, false),
                    };
                (
                    false,
                    outer_eval.html,
                    body_eval.text,
                    clutter_eval.text,
                    content_iframes,
                    iframes_inspected,
                    has_empty_mount,
                    has_loading_placeholders,
                )
            }
        }
    };

    listener_tasks.abort_all();

    let state = tracker.lock().await;
    let bytes_transferred = proxy.bytes_transferred().max(state.cdp_encoded_bytes);
    let transfer_capped = proxy.transfer_capped();
    let proxy_blocked_requests = proxy.blocked_requests();

    Ok(RenderedPage {
        browser: browser_version.to_owned(),
        final_url,
        http_status: state.http_status,
        response_headers: state.response_headers.clone(),
        html,
        visible_text,
        clutter_stripped_text,
        content_iframes,
        iframes_inspected,
        has_empty_mount,
        has_loading_placeholders,
        document_too_large,
        transfer_capped,
        bytes_transferred,
        largest_downloads: state.largest_downloads(),
        proxy_blocked_requests,
        data_requests: state.data_requests.clone(),
        navigation_error: nav_error.or_else(|| state.navigation_error.clone()),
        took: started.elapsed(),
    })
}

fn navigation_failure(error: CdpError, arrived: bool) -> Option<String> {
    match error {
        CdpError::Timeout if arrived => None,
        CdpError::Timeout => Some("ERR_TIMED_OUT".to_owned()),
        error => Some(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_ended_before_its_start_was_seen_is_not_waited_for() {
        let frame = FrameId::new("main".to_owned());
        let page_url = "https://books.toscrape.com/index.html";
        let mut tracker = NetworkTracker::new(page_url, Some(frame.clone()));

        let failed = RequestId::new("script-failed".to_owned());
        tracker.request_failed(failed.clone(), "net::ERR_BLOCKED_BY_CLIENT");
        tracker.request_started(
            failed,
            Some(&frame),
            Some(&ResourceType::Script),
            "http://ajax.googleapis.com/ajax/libs/jquery/1.9.1/jquery.min.js",
            page_url,
        );
        assert!(tracker.inflight_scripts.is_empty());

        let finished = RequestId::new("script-finished".to_owned());
        tracker.request_finished(finished.clone(), 512.0);
        tracker.request_started(
            finished,
            Some(&frame),
            Some(&ResourceType::Script),
            "https://books.toscrape.com/static/oscar/js/oscar/ui.js",
            page_url,
        );
        assert!(tracker.inflight_scripts.is_empty());

        let redirected = RequestId::new("script-redirected".to_owned());
        tracker.request_started(
            redirected.clone(),
            Some(&frame),
            Some(&ResourceType::Script),
            "https://books.toscrape.com/a.js",
            page_url,
        );
        tracker.request_failed(redirected.clone(), "net::ERR_ABORTED");
        tracker.request_started(
            redirected,
            Some(&frame),
            Some(&ResourceType::Script),
            "https://books.toscrape.com/b.js",
            page_url,
        );
        assert!(tracker.inflight_scripts.is_empty());

        let normal = RequestId::new("script-normal".to_owned());
        tracker.request_started(
            normal.clone(),
            Some(&frame),
            Some(&ResourceType::Script),
            "https://books.toscrape.com/app.js",
            page_url,
        );
        assert_eq!(tracker.inflight_scripts.len(), 1);
        tracker.request_finished(normal, 1024.0);
        assert!(tracker.inflight_scripts.is_empty());
    }

    #[test]
    fn a_data_request_that_ended_before_its_start_was_seen_is_not_waited_for() {
        let frame = FrameId::new("main".to_owned());
        let page_url = "https://example.com/catalogue";
        let mut tracker = NetworkTracker::new(page_url, Some(frame.clone()));

        let finished = RequestId::new("fetch-finished".to_owned());
        tracker.request_finished(finished.clone(), 256.0);
        tracker.request_started(
            finished,
            Some(&frame),
            Some(&ResourceType::Fetch),
            "https://example.com/api/items.json",
            page_url,
        );
        assert!(tracker.inflight_same_site_data.is_empty());
        assert_eq!(tracker.total_data_requests, 1);

        let failed = RequestId::new("xhr-failed".to_owned());
        tracker.request_failed(failed.clone(), "net::ERR_FAILED");
        tracker.request_started(
            failed,
            Some(&frame),
            Some(&ResourceType::Xhr),
            "https://example.com/api/reviews.json",
            page_url,
        );
        assert!(tracker.inflight_same_site_data.is_empty());
        assert_eq!(tracker.total_data_requests, 2);

        let redirected = RequestId::new("fetch-redirected".to_owned());
        tracker.request_started(
            redirected.clone(),
            Some(&frame),
            Some(&ResourceType::Fetch),
            "https://example.com/api/old",
            page_url,
        );
        tracker.request_finished(redirected.clone(), 128.0);
        tracker.request_started(
            redirected,
            Some(&frame),
            Some(&ResourceType::Fetch),
            "https://example.com/api/new",
            page_url,
        );
        assert!(tracker.inflight_same_site_data.is_empty());

        let normal = RequestId::new("fetch-normal".to_owned());
        tracker.request_started(
            normal.clone(),
            Some(&frame),
            Some(&ResourceType::Fetch),
            "https://example.com/api/details.json",
            page_url,
        );
        assert_eq!(tracker.inflight_same_site_data.len(), 1);
        tracker.request_failed(normal, "net::ERR_ABORTED");
        assert!(tracker.inflight_same_site_data.is_empty());
    }

    #[test]
    fn a_page_that_loads_too_slowly_fails_only_when_nothing_arrived() {
        assert_eq!(navigation_failure(CdpError::Timeout, true), None);
        assert_eq!(
            navigation_failure(CdpError::Timeout, false).as_deref(),
            Some("ERR_TIMED_OUT")
        );
        assert_eq!(
            navigation_failure(CdpError::ChromeMessage("net::ERR_FAILED".to_owned()), true)
                .as_deref(),
            Some("net::ERR_FAILED")
        );
    }

    #[tokio::test]
    async fn the_browsers_own_transfers_do_not_count_towards_a_page() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut lines = BufReader::new(&mut stream).lines();
                    let request = lines.next_line().await?.unwrap_or_default();
                    while lines
                        .next_line()
                        .await?
                        .is_some_and(|line| !line.is_empty())
                    {}
                    let size = if request.starts_with("GET /browser ") {
                        64 * 1024
                    } else {
                        2048
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{}",
                        "x".repeat(size)
                    );
                    stream.write_all(response.as_bytes()).await
                });
            }
        });
        let folder = tempfile::tempdir()?;
        let runner = BrowserRunner::new(
            Browsers::new(folder.path()),
            RenderPolicy {
                address_policy: AddressPolicy::custom(move |target| target == addr),
                max_transfer_bytes: 16 * 1024,
                ..Default::default()
            },
        );
        let lease = runner.acquire().await?;
        let page = lease
            .instance
            .browser
            .read()
            .await
            .new_page("about:blank")
            .await?;
        page.goto(format!("http://{addr}/browser")).await?;
        let own = lease.instance.proxy.bytes_transferred();
        page.close().await?;
        let rendered = runner.render(&format!("http://{addr}/page")).await?;
        drop(lease);
        runner.shutdown().await;
        server.abort();
        assert!(own >= 64 * 1024, "{own}");
        assert_eq!(rendered.visible_text.len(), 2048);
        assert!(!rendered.transfer_capped);
        assert!((2048..16 * 1024).contains(&rendered.bytes_transferred));
        Ok(())
    }

    #[tokio::test]
    async fn render_rejects_non_http_schemes_and_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let runner = BrowserRunner::with_defaults(Browsers::new(dir.path()));

        let file_err = runner.render("file:///etc/passwd").await.unwrap_err();
        assert!(
            file_err.to_string().contains("unsupported URL scheme"),
            "{file_err:#}"
        );

        let cred_err = runner
            .render("https://user:pass@example.com/")
            .await
            .unwrap_err();
        assert!(cred_err.to_string().contains("credentials"), "{cred_err:#}");

        let user_only_err = runner.render("http://user@example.com/").await.unwrap_err();
        assert!(
            user_only_err.to_string().contains("credentials"),
            "{user_only_err:#}"
        );
    }
}
