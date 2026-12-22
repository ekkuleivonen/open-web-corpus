use super::{
    Replication, Reservation, disk,
    protocol::{MAX_METADATA, blocking},
};
use anyhow::{Result, ensure};
use iroh::EndpointId;
use owc_control::{DeleteViewRequest, SaveViewRequest, ViewColumn, ViewInfo};
use owc_query::views::{FleetView, ResolvedView};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Notify;

const FILE: &str = "fleet-views.json";
const MAX_VIEWS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredView {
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
    pub(super) changed: Notify,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn validate(entries: &[StoredView], fleet: &str) -> Result<()> {
    ensure!(entries.len() <= MAX_VIEWS, "fleet view list is full");
    for entry in entries {
        ensure!(entry.fleet_id == fleet, "view belongs to another fleet");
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

    pub(crate) async fn list_views(&self) -> Result<Vec<ViewInfo>> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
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
            .map_err(anyhow::Error::msg)?;
        Ok(resolved
            .into_iter()
            .map(|view| {
                let (updated_at, author) = meta.get(&view.name).cloned().unwrap_or_default();
                to_view_info(view, updated_at, author)
            })
            .collect())
    }

    pub(crate) async fn save_view(&self, request: SaveViewRequest) -> Result<ViewInfo> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        let (active, prev_updated_at) = {
            let entries = self.fleet_views.entries.lock().unwrap();
            let prev_updated_at = entries
                .iter()
                .filter(|entry| entry.name == request.name)
                .map(|entry| entry.updated_at)
                .max()
                .unwrap_or(0);
            let mut active: Vec<FleetView> = entries
                .iter()
                .filter(|entry| !entry.deleted)
                .map(StoredView::to_fleet_view)
                .collect();
            active.sort_by(|a, b| a.name.cmp(&b.name));
            (active, prev_updated_at)
        };
        let candidate = FleetView {
            name: request.name,
            sql: request.sql,
            description: request.description,
            column_descriptions: request.column_descriptions,
        };
        let resolved = owc_query::views::validate_save(&active, &candidate)
            .await
            .map_err(anyhow::Error::msg)?;
        let updated_at = now_ms().max(prev_updated_at.saturating_add(1));
        let author = self.endpoint.id().to_string();
        if request.dry_run {
            return Ok(to_view_info(resolved, updated_at, author));
        }
        let stored = StoredView {
            fleet_id: self.fleets.own.binding.fleet_id.to_string(),
            name: candidate.name,
            updated_at,
            author: author.clone(),
            deleted: false,
            sql: candidate.sql,
            description: candidate.description,
            column_descriptions: candidate.column_descriptions,
        };
        self.merge_views(self.endpoint.id(), vec![stored]).await?;
        Ok(to_view_info(resolved, updated_at, author))
    }

    pub(crate) async fn delete_view(&self, request: DeleteViewRequest) -> Result<Vec<String>> {
        ensure!(
            self.fleets.in_my_fleet(self.endpoint.id()),
            "Not in this fleet."
        );
        let (active, prev_updated) = {
            let entries = self.fleet_views.entries.lock().unwrap();
            let mut prev_updated: BTreeMap<String, u64> = BTreeMap::new();
            let mut active = Vec::new();
            for entry in entries.iter() {
                prev_updated
                    .entry(entry.name.clone())
                    .and_modify(|prev| *prev = (*prev).max(entry.updated_at))
                    .or_insert(entry.updated_at);
                if !entry.deleted {
                    active.push(entry.to_fleet_view());
                }
            }
            active.sort_by(|a, b| a.name.cmp(&b.name));
            (active, prev_updated)
        };
        let targets = owc_query::views::plan_delete(&active, &request.name, request.cascade)
            .map_err(anyhow::Error::msg)?;
        let fleet_id = self.fleets.own.binding.fleet_id.to_string();
        let author = self.endpoint.id().to_string();
        let now = now_ms();
        let tombstones: Vec<StoredView> = targets
            .iter()
            .map(|name| {
                let prev = prev_updated.get(name).copied().unwrap_or(0);
                StoredView {
                    fleet_id: fleet_id.clone(),
                    name: name.clone(),
                    updated_at: now.max(prev.saturating_add(1)),
                    author: author.clone(),
                    deleted: true,
                    sql: String::new(),
                    description: String::new(),
                    column_descriptions: BTreeMap::new(),
                }
            })
            .collect();
        self.merge_views(self.endpoint.id(), tombstones).await?;
        Ok(targets)
    }

    pub(super) async fn share_views(&self) {
        self.sync_fleet_state(&self.fleet_views.changed, |peer| self.sync_views(peer))
            .await;
    }
}
