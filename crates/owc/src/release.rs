use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::LazyLock;
use std::time::Duration;

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub site_requests_per_second: NonZeroU32,
    pub report_stay_up_seconds: NonZeroU32,
    pub max_age_seconds: NonZeroU32,
    pub segment_archive_bytes: NonZeroU64,
    pub checkpoint_bytes: NonZeroUsize,
    pub uptime_days: Option<[u8; 30]>,
    pub data_centre: bool,
    pub connection: Option<owc_control::reports::Connection>,
    pub slow_disk: Option<bool>,
    pub chunk_check_seconds: NonZeroU64,
}

const RELEASE: Settings = Settings {
    site_requests_per_second: NonZeroU32::new(1000).unwrap(),
    report_stay_up_seconds: NonZeroU32::new(3 * 86400).unwrap(),
    max_age_seconds: owc_store::ArchivePolicy::MAX_AGE_SECONDS,
    segment_archive_bytes: NonZeroU64::new(256 << 20).unwrap(),
    checkpoint_bytes: NonZeroUsize::new(48 << 20).unwrap(),
    uptime_days: None,
    data_centre: false,
    connection: None,
    slow_disk: None,
    chunk_check_seconds: NonZeroU64::new(30 * 86400).unwrap(),
};

impl Default for Settings {
    fn default() -> Self {
        RELEASE
    }
}

impl Settings {
    pub fn max_age(self) -> Duration {
        Duration::from_secs(self.max_age_seconds.get().into())
    }
}

pub(crate) fn settings() -> Result<Settings, String> {
    static SETTINGS: LazyLock<Result<Settings, String>> = LazyLock::new(|| {
        let Some(values) = std::env::var_os("OWC_TEST_SETTINGS") else {
            return Ok(RELEASE);
        };
        let settings: Settings = serde_json::from_slice(values.as_encoded_bytes())
            .map_err(|e| format!("Invalid OWC_TEST_SETTINGS: {e}"))?;
        if settings.site_requests_per_second > RELEASE.site_requests_per_second {
            return Err("OWC_TEST_SETTINGS cannot raise the site request limit".into());
        }
        Ok(settings)
    });
    SETTINGS.clone()
}
