use super::{
    Replication, Reservation, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use iroh::EndpointId;
use owc_control::{DeleteViewRequest, ErrorCode, SaveViewRequest, ViewColumn, ViewInfo};
use owc_query::views::{FleetView, ResolvedView};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt, fs,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Notify;

const FILE: &str = "fleet-views.json";
const MAX_VIEWS: usize = 256;
pub(super) const MAX_UPDATED_AT: u64 = 8_640_000_000_000_000;
const MAX_COMMIT_RETRIES: usize = 8;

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
    pub fleet_id: String,
    pub name: String,
    pub updated_at: u64,
    pub author: String,
    pub deleted: bool,
    pub sql: String,
    pub description: String,
    pub column_descriptions: BTreeMap<String, String>,
}

impl StoredView {
    fn to_fleet_view(&self) -> FleetView {
        FleetView {
            name: self.name.clone(),
            sql: self.sql.clone(),
            description: self.description.clone(),
            column_descriptions: self.column_descriptions.clone(),
        }
    }
}

pub(super) struct FleetViews {
    entries: Mutex<Vec<StoredView>>,
    size: AtomicU64,
    mutate_lock: tokio::sync::Mutex<()>,
    pub(super) changed: Notify,
}

enum LocalCommit {
    Committed,
    Retry,
    Rejected(String),
    StorageFailed(String),
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn next_updated_at(now: u64, prev: u64) -> Result<u64, ViewError> {
    if prev >= MAX_UPDATED_AT {
        return Err(ViewError::Invalid(
            "view version timestamp has reached its maximum".into(),
        ));
    }
    let next = now.max(prev + 1);
    if next > MAX_UPDATED_AT {
        return Err(ViewError::Invalid(
            "view version timestamp has reached its maximum".into(),
        ));
    }
    Ok(next)
}

fn validate(entries: &[StoredView], fleet: &str) -> Result<()> {
    ensure!(entries.len() <= MAX_VIEWS, "fleet view list is full");
    for entry in entries {
        ensure!(entry.fleet_id == fleet, "view belongs to another fleet");
        ensure!(
            entry.updated_at <= MAX_UPDATED_AT,
            "view version timestamp out of range"
        );
        ensure!(
            entry.author.parse::<EndpointId>().is_ok(),
            "invalid view author ID"
        );
        owc_query::views::validate_name(&entry.name).map_err(anyhow::Error::msg)?;
        if entry.deleted {
            ensure!(
                entry.sql.is_empty()
                    && entry.description.is_empty()
                    && entry.column_descriptions.is_empty(),
                "deleted view must have empty content"
            );
        } else {
            owc_query::views::validate_fields(&entry.to_fleet_view())
                .map_err(anyhow::Error::msg)?;
        }
    }
    Ok(())
}

fn to_view_info(resolved: ResolvedView, updated_at: u64, author: String) -> ViewInfo {
    ViewInfo {
        name: resolved.name,
        sql: resolved.sql,
        description: resolved.description,
        updated_at,
        author,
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

impl FleetViews {
    pub(super) fn open(dir: &Path, fleet: EndpointId) -> Result<(Arc<Self>, u64)> {
        let path = dir.join(FILE);
        let size = if path.try_exists()? {
            fs::metadata(&path)?.len()
        } else {
            0
        };
        ensure!(size <= MAX_METADATA as u64, "fleet view list is too large");
        let entries: Vec<StoredView> = disk::read(&path)?;
        validate(&entries, &fleet.to_string())?;
        Ok((
            Arc::new(Self {
                entries: Mutex::new(entries),
                size: AtomicU64::new(size),
                mutate_lock: tokio::sync::Mutex::new(()),
                changed: Notify::new(),
            }),
            size,
        ))
    }
}

impl Replication {
    pub(super) fn active_views(&self) -> Vec<FleetView> {
        let mut views: Vec<FleetView> = self
            .fleet_views
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| !entry.deleted)
            .map(StoredView::to_fleet_view)
            .collect();
        views.sort_by(|a, b| a.name.cmp(&b.name));
        views
    }

    pub(super) fn raw_views(&self) -> Result<Vec<StoredView>> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        Ok(self.fleet_views.entries.lock().unwrap().clone())
    }

    pub(super) async fn merge_views(
        &self,
        peer: EndpointId,
        incoming: Vec<StoredView>,
    ) -> Result<()> {
        let fleets = self.fleets.clone();
        ensure!(fleets.in_my_fleet(peer));
        validate(&incoming, &fleets.own.binding.fleet_id.to_string())?;
        let fleet_views = self.fleet_views.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        blocking(move || {
            fleets.while_member(peer, || {
                let mut by_name: BTreeMap<String, StoredView> = BTreeMap::new();
                for entry in fleet_views
                    .entries
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .chain(incoming)
                {
                    match by_name.entry(entry.name.clone()) {
                        Entry::Vacant(slot) => {
                            slot.insert(entry);
                        }
                        Entry::Occupied(mut slot) => {
                            let current = slot.get();
                            if (entry.updated_at, &entry.author)
                                > (current.updated_at, &current.author)
                            {
                                slot.insert(entry);
                            }
                        }
                    }
                }
                let merged: Vec<StoredView> = by_name.into_values().collect();
                if merged == *fleet_views.entries.lock().unwrap() {
                    return Ok(());
                }
                let path = settings.dir.join(FILE);
                let bytes = serde_json::to_vec(&merged)
                    .map_err(|e| e.to_string())?
                    .len();
                if merged.len() > MAX_VIEWS || bytes > MAX_METADATA {
                    return Err("fleet view list is full".into());
                }
                let reservation =
                    Reservation::new(&used, &settings, bytes as u64).map_err(|e| e.to_string())?;
                disk::save(&path, &merged).map_err(|e| e.to_string())?;
                reservation.commit(bytes as u64);
                let old = fleet_views.size.swap(bytes as u64, Ordering::Relaxed);
                used.fetch_sub(old, Ordering::Relaxed);
                *fleet_views.entries.lock().unwrap() = merged;
                fleet_views.changed.notify_one();
                Ok(())
            })
        })
        .await?
        .map_err(anyhow::Error::msg)
    }

    async fn commit_local_views(
        &self,
        expected_snapshot: Vec<StoredView>,
        incoming: Vec<StoredView>,
    ) -> Result<LocalCommit, ViewError> {
        let self_id = self.endpoint.id();
        let fleets = self.fleets.clone();
        if !fleets.in_my_fleet(self_id) {
            return Err(ViewError::Internal("Not in this fleet.".into()));
        }
        validate(&incoming, &fleets.own.binding.fleet_id.to_string())
            .map_err(|e| ViewError::Invalid(e.to_string()))?;
        let fleet_views = self.fleet_views.clone();
        let used = self.used.clone();
        let settings = self.settings.clone();
        let outcome = blocking(move || {
            fleets.while_member(self_id, || {
                let current_entries = fleet_views.entries.lock().unwrap().clone();
                if current_entries != expected_snapshot {
                    return Ok(LocalCommit::Retry);
                }
                let mut by_name: BTreeMap<String, StoredView> = current_entries
                    .into_iter()
                    .map(|entry| (entry.name.clone(), entry))
                    .collect();
                for entry in incoming {
                    match by_name.entry(entry.name.clone()) {
                        Entry::Vacant(slot) => {
                            slot.insert(entry);
                        }
                        Entry::Occupied(mut slot) => {
                            let current = slot.get();
                            if (entry.updated_at, &entry.author)
                                <= (current.updated_at, &current.author)
                            {
                                return Ok(LocalCommit::Rejected(
                                    "view update was superseded by a newer version".into(),
                                ));
                            }
                            slot.insert(entry);
                        }
                    }
                }
                let merged: Vec<StoredView> = by_name.into_values().collect();
                let bytes = match serde_json::to_vec(&merged) {
                    Ok(buf) => buf.len(),
                    Err(e) => return Ok(LocalCommit::StorageFailed(e.to_string())),
                };
                if merged.len() > MAX_VIEWS || bytes > MAX_METADATA {
                    return Ok(LocalCommit::Rejected("fleet view list is full".into()));
                }
                let path = settings.dir.join(FILE);
                let reservation = match Reservation::new(&used, &settings, bytes as u64) {
                    Ok(reservation) => reservation,
                    Err(e) => return Ok(LocalCommit::StorageFailed(e.to_string())),
                };
                if let Err(e) = disk::save(&path, &merged) {
                    return Ok(LocalCommit::StorageFailed(e.to_string()));
                }
                reservation.commit(bytes as u64);
                let old = fleet_views.size.swap(bytes as u64, Ordering::Relaxed);
                used.fetch_sub(old, Ordering::Relaxed);
                *fleet_views.entries.lock().unwrap() = merged;
                fleet_views.changed.notify_one();
                Ok(LocalCommit::Committed)
            })
        })
        .await
        .map_err(|e| ViewError::Internal(e.to_string()))?
        .map_err(ViewError::Internal)?;
        Ok(outcome)
    }

    pub(crate) async fn import_solo_views(
        &self,
        incoming: Vec<StoredView>,
    ) -> Result<Vec<String>, ViewError> {
        if !self.fleets.in_my_fleet(self.endpoint.id()) {
            return Err(ViewError::Internal("Not in this fleet.".into()));
        }
        let mut solo_views: Vec<StoredView> = incoming
            .into_iter()
            .filter(|entry| !entry.deleted)
            .collect();
        if solo_views.is_empty() {
            return Ok(Vec::new());
        }
        solo_views.sort_by(|a, b| a.name.cmp(&b.name));
        let author = self.endpoint.id().to_string();
        let fleet_id = self.fleets.own.binding.fleet_id.to_string();
        let _guard = self.fleet_views.mutate_lock.lock().await;
        for _ in 0..MAX_COMMIT_RETRIES {
            let snapshot = self.fleet_views.entries.lock().unwrap().clone();
            let existing: BTreeMap<&str, &StoredView> = snapshot
                .iter()
                .map(|entry| (entry.name.as_str(), entry))
                .collect();
            let existing_active: Vec<FleetView> = snapshot
                .iter()
                .filter(|entry| !entry.deleted)
                .map(StoredView::to_fleet_view)
                .collect();
            let mut candidates: Vec<FleetView> = Vec::new();
            let mut skipped = Vec::new();
            for view in &solo_views {
                if let Some(current) = existing.get(view.name.as_str()) {
                    if current.deleted || current.to_fleet_view() != view.to_fleet_view() {
                        skipped.push(view.name.clone());
                    }
                    continue;
                }
                let candidate = view.to_fleet_view();
                if owc_query::views::validate_name(&candidate.name).is_err()
                    || owc_query::views::validate_fields(&candidate).is_err()
                {
                    skipped.push(view.name.clone());
                    continue;
                }
                candidates.push(candidate);
            }
            loop {
                if candidates.is_empty() {
                    break;
                }
                let mut combined = existing_active.clone();
                combined.extend(candidates.iter().cloned());
                let resolved = owc_query::views::resolve_views(&combined)
                    .await
                    .map_err(ViewError::Internal)?;
                let broken: std::collections::BTreeSet<String> = resolved
                    .into_iter()
                    .filter(|v| v.error.is_some())
                    .map(|v| v.name)
                    .collect();
                let before = candidates.len();
                candidates.retain(|candidate| {
                    if broken.contains(&candidate.name) {
                        skipped.push(candidate.name.clone());
                        false
                    } else {
                        true
                    }
                });
                if candidates.len() == before {
                    break;
                }
            }
            let room = MAX_VIEWS.saturating_sub(snapshot.len());
            if candidates.len() > room {
                for overflow in candidates.drain(room..) {
                    skipped.push(overflow.name);
                }
            }
            if candidates.is_empty() {
                skipped.sort();
                skipped.dedup();
                return Ok(skipped);
            }
            let mut to_commit: Vec<StoredView> = candidates
                .into_iter()
                .map(|candidate| StoredView {
                    fleet_id: fleet_id.clone(),
                    name: candidate.name,
                    updated_at: 1,
                    author: author.clone(),
                    deleted: false,
                    sql: candidate.sql,
                    description: candidate.description,
                    column_descriptions: candidate.column_descriptions,
                })
                .collect();
            let mut trimmed = Vec::new();
            loop {
                if to_commit.is_empty() {
                    skipped.extend(trimmed);
                    skipped.sort();
                    skipped.dedup();
                    return Ok(skipped);
                }
                match self
                    .commit_local_views(snapshot.clone(), to_commit.clone())
                    .await?
                {
                    LocalCommit::Committed => {
                        skipped.extend(trimmed);
                        skipped.sort();
                        skipped.dedup();
                        return Ok(skipped);
                    }
                    LocalCommit::Retry => break,
                    LocalCommit::Rejected(_) => {
                        if let Some(dropped) = to_commit.pop() {
                            trimmed.push(dropped.name);
                        }
                    }
                    LocalCommit::StorageFailed(msg) => return Err(ViewError::Internal(msg)),
                }
            }
        }
        Err(ViewError::Internal(
            "could not commit imported fleet views after retries".into(),
        ))
    }

    pub(crate) async fn list_views(&self) -> Result<Vec<ViewInfo>, ViewError> {
        if !self.fleets.in_my_fleet(self.endpoint.id()) {
            return Err(ViewError::Internal("Not in this fleet.".into()));
        }
        let (meta, active) = {
            let entries = self.fleet_views.entries.lock().unwrap();
            let mut meta: BTreeMap<String, (u64, String)> = BTreeMap::new();
            let mut active = Vec::new();
            for entry in entries.iter().filter(|entry| !entry.deleted) {
                meta.insert(entry.name.clone(), (entry.updated_at, entry.author.clone()));
                active.push(entry.to_fleet_view());
            }
            (meta, active)
        };
        let resolved = owc_query::views::resolve_views(&active)
            .await
            .map_err(ViewError::Internal)?;
        Ok(resolved
            .into_iter()
            .map(|view| {
                let (updated_at, author) = meta.get(&view.name).cloned().unwrap_or_default();
                to_view_info(view, updated_at, author)
            })
            .collect())
    }

    pub(crate) async fn save_view(&self, request: SaveViewRequest) -> Result<ViewInfo, ViewError> {
        if !self.fleets.in_my_fleet(self.endpoint.id()) {
            return Err(ViewError::Internal("Not in this fleet.".into()));
        }
        let author = self.endpoint.id().to_string();
        let fleet_id = self.fleets.own.binding.fleet_id.to_string();
        let candidate = FleetView {
            name: request.name,
            sql: request.sql,
            description: request.description,
            column_descriptions: request.column_descriptions,
        };
        if request.dry_run {
            let snapshot = self.fleet_views.entries.lock().unwrap().clone();
            if request.create_only
                && snapshot
                    .iter()
                    .any(|entry| !entry.deleted && entry.name == candidate.name)
            {
                return Err(ViewError::Invalid(format!(
                    "view 'views.{}' already exists; pass replace to overwrite it",
                    candidate.name
                )));
            }
            let prev_updated_at = snapshot
                .iter()
                .filter(|entry| entry.name == candidate.name)
                .map(|entry| entry.updated_at)
                .max()
                .unwrap_or(0);
            let mut active: Vec<FleetView> = snapshot
                .iter()
                .filter(|entry| !entry.deleted)
                .map(StoredView::to_fleet_view)
                .collect();
            active.sort_by(|a, b| a.name.cmp(&b.name));
            let resolved = owc_query::views::validate_save(&active, &candidate)
                .await
                .map_err(ViewError::Invalid)?;
            let updated_at = next_updated_at(now_ms(), prev_updated_at)?;
            return Ok(to_view_info(resolved, updated_at, author));
        }

        let _mutate_guard = self.fleet_views.mutate_lock.lock().await;
        for _ in 0..MAX_COMMIT_RETRIES {
            let snapshot = self.fleet_views.entries.lock().unwrap().clone();
            if request.create_only
                && snapshot
                    .iter()
                    .any(|entry| !entry.deleted && entry.name == candidate.name)
            {
                return Err(ViewError::Invalid(format!(
                    "view 'views.{}' already exists; pass replace to overwrite it",
                    candidate.name
                )));
            }
            let prev_updated_at = snapshot
                .iter()
                .filter(|entry| entry.name == candidate.name)
                .map(|entry| entry.updated_at)
                .max()
                .unwrap_or(0);
            let mut active: Vec<FleetView> = snapshot
                .iter()
                .filter(|entry| !entry.deleted)
                .map(StoredView::to_fleet_view)
                .collect();
            active.sort_by(|a, b| a.name.cmp(&b.name));
            let resolved = owc_query::views::validate_save(&active, &candidate)
                .await
                .map_err(ViewError::Invalid)?;
            let updated_at = next_updated_at(now_ms(), prev_updated_at)?;
            let stored = StoredView {
                fleet_id: fleet_id.clone(),
                name: candidate.name.clone(),
                updated_at,
                author: author.clone(),
                deleted: false,
                sql: candidate.sql.clone(),
                description: candidate.description.clone(),
                column_descriptions: candidate.column_descriptions.clone(),
            };
            match self.commit_local_views(snapshot, vec![stored]).await? {
                LocalCommit::Committed => return Ok(to_view_info(resolved, updated_at, author)),
                LocalCommit::Retry => continue,
                LocalCommit::Rejected(msg) => return Err(ViewError::Invalid(msg)),
                LocalCommit::StorageFailed(msg) => return Err(ViewError::Internal(msg)),
            }
        }
        Err(ViewError::Internal(
            "view catalogue changed concurrently; try again".into(),
        ))
    }

    pub(crate) async fn delete_view(
        &self,
        request: DeleteViewRequest,
    ) -> Result<Vec<String>, ViewError> {
        if !self.fleets.in_my_fleet(self.endpoint.id()) {
            return Err(ViewError::Internal("Not in this fleet.".into()));
        }
        let fleet_id = self.fleets.own.binding.fleet_id.to_string();
        let author = self.endpoint.id().to_string();
        let _mutate_guard = self.fleet_views.mutate_lock.lock().await;
        for _ in 0..MAX_COMMIT_RETRIES {
            let snapshot = self.fleet_views.entries.lock().unwrap().clone();
            let mut prev_updated: BTreeMap<String, u64> = BTreeMap::new();
            let mut active = Vec::new();
            for entry in &snapshot {
                prev_updated
                    .entry(entry.name.clone())
                    .and_modify(|prev| *prev = (*prev).max(entry.updated_at))
                    .or_insert(entry.updated_at);
                if !entry.deleted {
                    active.push(entry.to_fleet_view());
                }
            }
            active.sort_by(|a, b| a.name.cmp(&b.name));
            let targets = owc_query::views::plan_delete(&active, &request.name, request.cascade)
                .map_err(ViewError::Invalid)?;
            let now = now_ms();
            let mut tombstones = Vec::with_capacity(targets.len());
            for name in &targets {
                let prev = prev_updated.get(name).copied().unwrap_or(0);
                let updated_at = next_updated_at(now, prev)?;
                tombstones.push(StoredView {
                    fleet_id: fleet_id.clone(),
                    name: name.clone(),
                    updated_at,
                    author: author.clone(),
                    deleted: true,
                    sql: String::new(),
                    description: String::new(),
                    column_descriptions: BTreeMap::new(),
                });
            }
            match self.commit_local_views(snapshot, tombstones).await? {
                LocalCommit::Committed => return Ok(targets),
                LocalCommit::Retry => continue,
                LocalCommit::Rejected(msg) => return Err(ViewError::Invalid(msg)),
                LocalCommit::StorageFailed(msg) => return Err(ViewError::Internal(msg)),
            }
        }
        Err(ViewError::Internal(
            "view catalogue changed concurrently; try again".into(),
        ))
    }

    pub(super) async fn share_views(&self) {
        self.sync_fleet_state("fleet_views", &self.fleet_views.changed, |peer| {
            self.sync_views(peer)
        })
        .await;
    }
}
