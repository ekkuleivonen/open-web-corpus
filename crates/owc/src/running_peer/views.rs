use super::{
    Reservation, RunningPeer, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use owc_control::{DeleteViewRequest, ErrorCode, SaveViewRequest, ViewColumn, ViewInfo};
use owc_sql::views::{ResolvedView, View};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub(crate) const FILE: &str = "views.json";
const MAX_VIEWS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ViewError {
    Invalid(String),
    Internal(String),
}

impl ViewError {
    pub(crate) fn error_code(&self) -> ErrorCode {
        match self {
            Self::Invalid(_) => ErrorCode::InvalidRequest,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) | Self::Internal(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ViewError {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredView {
    pub name: String,
    pub updated_at: u64,
    pub sql: String,
    pub description: String,
    pub column_descriptions: BTreeMap<String, String>,
}

impl StoredView {
    fn to_view(&self) -> View {
        View {
            name: self.name.clone(),
            sql: self.sql.clone(),
            description: self.description.clone(),
            column_descriptions: self.column_descriptions.clone(),
        }
    }
}

pub(super) struct Views {
    entries: Mutex<Vec<StoredView>>,
    size: AtomicU64,
    mutate_lock: tokio::sync::Mutex<()>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn validate(entries: &[StoredView]) -> Result<()> {
    ensure!(entries.len() <= MAX_VIEWS, "view list is full");
    let mut names = BTreeSet::new();
    for entry in entries {
        ensure!(names.insert(entry.name.as_str()), "duplicate view name");
        owc_sql::views::validate_fields(&entry.to_view()).map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

fn to_view_info(resolved: ResolvedView, updated_at: u64) -> ViewInfo {
    ViewInfo {
        name: resolved.name,
        sql: resolved.sql,
        description: resolved.description,
        updated_at,
        columns: resolved
            .columns
            .into_iter()
            .map(|column| ViewColumn {
                name: column.name,
                data_type: column.data_type,
                description: column.description,
            })
            .collect(),
        uses: resolved.uses,
        used_by: resolved.used_by,
        error: resolved.error,
    }
}

impl Views {
    pub(super) fn open(dir: &Path) -> Result<(Arc<Self>, u64)> {
        let (mut entries, size) = disk::read_list(&dir.join(FILE), |bytes| {
            let entries: Vec<StoredView> = serde_json::from_slice(bytes)?;
            validate(&entries)?;
            Ok(entries)
        })?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((
            Arc::new(Self {
                entries: Mutex::new(entries),
                size: AtomicU64::new(size),
                mutate_lock: tokio::sync::Mutex::new(()),
            }),
            size,
        ))
    }
}

impl RunningPeer {
    pub(super) fn active_views(&self) -> Vec<View> {
        self.views
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(StoredView::to_view)
            .collect()
    }

    async fn commit_views(&self, mut next: Vec<StoredView>) -> Result<(), ViewError> {
        next.sort_by(|a, b| a.name.cmp(&b.name));
        validate(&next).map_err(|e| ViewError::Invalid(e.to_string()))?;
        let bytes = serde_json::to_vec(&next)
            .map_err(|e| ViewError::Internal(e.to_string()))?
            .len();
        if bytes > MAX_METADATA {
            return Err(ViewError::Invalid("view list is full".into()));
        }
        let views = self.views.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        blocking(move || {
            let path = settings.dir.join(FILE);
            let reservation = Reservation::new(&used, &settings, bytes as u64)
                .map_err(|e| ViewError::Internal(e.to_string()))?;
            disk::save(&path, &next).map_err(|e| ViewError::Internal(e.to_string()))?;
            reservation.commit(bytes as u64);
            let old = views.size.swap(bytes as u64, Ordering::Relaxed);
            used.fetch_sub(old, Ordering::Relaxed);
            *views.entries.lock().unwrap() = next;
            Ok(())
        })
        .await
        .map_err(|e| ViewError::Internal(e.to_string()))?
    }

    pub(crate) async fn list_views(&self) -> Result<Vec<ViewInfo>, ViewError> {
        let (updated, active) = {
            let entries = self.views.entries.lock().unwrap();
            let mut updated: BTreeMap<String, u64> = BTreeMap::new();
            let mut active = Vec::with_capacity(entries.len());
            for entry in entries.iter() {
                updated.insert(entry.name.clone(), entry.updated_at);
                active.push(entry.to_view());
            }
            (updated, active)
        };
        let resolved = owc_sql::views::resolve_views(&active)
            .await
            .map_err(ViewError::Internal)?;
        Ok(resolved
            .into_iter()
            .map(|view| {
                let updated_at = updated.get(&view.name).copied().unwrap_or_default();
                to_view_info(view, updated_at)
            })
            .collect())
    }

    pub(crate) async fn save_view(&self, request: SaveViewRequest) -> Result<ViewInfo, ViewError> {
        let candidate = View {
            name: request.name,
            sql: request.sql,
            description: request.description,
            column_descriptions: request.column_descriptions,
        };
        if request.dry_run {
            let snapshot = self.views.entries.lock().unwrap().clone();
            if request.create_only && snapshot.iter().any(|entry| entry.name == candidate.name) {
                return Err(ViewError::Invalid(format!(
                    "view 'views.{}' already exists; pass replace to overwrite it",
                    candidate.name
                )));
            }
            let prev = snapshot
                .iter()
                .find(|entry| entry.name == candidate.name)
                .map_or(0, |entry| entry.updated_at);
            let active: Vec<View> = snapshot.iter().map(StoredView::to_view).collect();
            let resolved = owc_sql::views::validate_save(&active, &candidate)
                .await
                .map_err(ViewError::Invalid)?;
            return Ok(to_view_info(resolved, now_ms().max(prev.saturating_add(1))));
        }

        let _mutate_guard = self.views.mutate_lock.lock().await;
        let mut next = self.views.entries.lock().unwrap().clone();
        if request.create_only && next.iter().any(|entry| entry.name == candidate.name) {
            return Err(ViewError::Invalid(format!(
                "view 'views.{}' already exists; pass replace to overwrite it",
                candidate.name
            )));
        }
        let prev = next
            .iter()
            .find(|entry| entry.name == candidate.name)
            .map_or(0, |entry| entry.updated_at);
        let active: Vec<View> = next.iter().map(StoredView::to_view).collect();
        let resolved = owc_sql::views::validate_save(&active, &candidate)
            .await
            .map_err(ViewError::Invalid)?;
        let updated_at = now_ms().max(prev.saturating_add(1));
        let stored = StoredView {
            name: candidate.name.clone(),
            updated_at,
            sql: candidate.sql,
            description: candidate.description,
            column_descriptions: candidate.column_descriptions,
        };
        if let Some(existing) = next.iter_mut().find(|entry| entry.name == stored.name) {
            *existing = stored;
        } else {
            next.push(stored);
        }
        self.commit_views(next).await?;
        Ok(to_view_info(resolved, updated_at))
    }

    pub(crate) async fn delete_view(
        &self,
        request: DeleteViewRequest,
    ) -> Result<Vec<String>, ViewError> {
        let _mutate_guard = self.views.mutate_lock.lock().await;
        let mut next = self.views.entries.lock().unwrap().clone();
        let active: Vec<View> = next.iter().map(StoredView::to_view).collect();
        let targets = owc_sql::views::plan_delete(&active, &request.name, request.cascade)
            .map_err(ViewError::Invalid)?;
        let removed: BTreeSet<&str> = targets.iter().map(String::as_str).collect();
        next.retain(|entry| !removed.contains(entry.name.as_str()));
        self.commit_views(next).await?;
        Ok(targets)
    }
}
