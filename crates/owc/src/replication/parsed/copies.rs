use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iroh::endpoint::Connection;
use iroh_blobs::Hash;
use owc_control::protocol::ParsedStatus;
use owc_store::{
    fingerprint::{Builder, EVIDENCE_BYTES, Evidence},
    sealed::{self, Blob, Catalog, Entry},
};
use tokio::sync::Notify;
use tokio::time::{Instant, timeout};

use super::super::{
    History, INDEX, Limits, Replication, Reply, Servers, Session, Statements, disk,
    maintain::{Contributions, Work},
    merge,
    protocol::{HANDSHAKE, MAX_METADATA, blocking},
    routes, transfer,
};
use super::{
    SQL, Tree, now,
    proof::{Head, PartKey, Proof},
};

type CopyChecks = BTreeMap<(PathBuf, [u8; 32]), (Instant, owc_control::Copies)>;

#[derive(Default)]
pub(in crate::replication) struct Copies {
    pub(in crate::replication) dirty: Notify,
    pub(super) sealed: Mutex<BTreeSet<owc_store::Part>>,
    pub(super) published: Mutex<BTreeSet<Hash>>,
    status: Mutex<Option<(Instant, ParsedStatus)>>,
    pub(in crate::replication) checks: Mutex<CopyChecks>,
    checked: Arc<Mutex<BTreeMap<PathBuf, disk::Stamp>>>,
    retired: Mutex<BTreeMap<PathBuf, u64>>,
    #[cfg(test)]
    pub(in crate::replication) payload: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(in crate::replication) manifests: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(in crate::replication) verifications: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    pub(in crate::replication) interrupt: std::sync::atomic::AtomicBool,
}

fn matching(
    file: &Blob,
    folder: &Path,
    checked: &Mutex<BTreeMap<PathBuf, disk::Stamp>>,
) -> Result<bool> {
    let path = file.path(folder);
    if !path.try_exists()? {
        return Ok(false);
    }
    let stamp = disk::Stamp::read(&path)?;
    if stamp.size() != file.bytes {
        return Ok(false);
    }
    if checked.lock().unwrap().get(&path) == Some(&stamp) {
        return Ok(true);
    }
    let mut hash = blake3::Hasher::new();
    hash.update_reader(File::open(&path)?)?;
    if hash.finalize().as_bytes() != &*file.hash || stamp != disk::Stamp::read(&path)? {
        return Ok(false);
    }
    checked.lock().unwrap().insert(path, stamp);
    Ok(true)
}

fn space(folder: &Path) -> Result<u64> {
    let mut bytes = 0;
    if folder.try_exists()? {
        for item in fs::read_dir(folder)? {
            let item = item?;
            if item.file_name().len() == 64 || item.file_name() == "current" {
                bytes += item.metadata()?.len();
            }
        }
    }
    Ok(bytes)
}

pub(in crate::replication) fn stored(dir: &Path) -> Result<u64> {
    let mut bytes = 0;
    for writer in [false, true] {
        for folder in sealed::folders(dir, writer)?
            .into_iter()
            .chain(sealed::previous_folders(dir, writer)?)
        {
            for item in fs::read_dir(&folder)? {
                let item = item?;
                if item
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".partial-")
                {
                    fs::remove_dir_all(item.path())?;
                }
            }
            bytes += space(&folder)?;
        }
    }
    Ok(bytes)
}

fn generation(catalog: &Catalog) -> u64 {
    catalog
        .pending
        .first()
        .or_else(|| catalog.active.first())
        .map_or(0, |e| e.generation)
        .max(catalog.observed)
}

fn checked_inputs(catalog: &Catalog, root: &super::Root) -> Result<Option<(Evidence, Evidence)>> {
    let Some((all, ready)) = root.fingerprints else {
        return Ok(None);
    };
    if catalog.active.len() as u64 != root.revision.parts {
        return Ok(None);
    }
    let checked = catalog.combined()?;
    ensure!(
        checked.count == root.revision.committed
            && checked.count == root.revision.ready
            && all == ready
            && checked.value == *ready.as_bytes(),
        "conflicting parsed fingerprint"
    );
    Ok(Some((checked.clone(), checked)))
}

fn include(catalog: &mut Catalog, entry: Entry) -> Result<bool> {
    let latest = generation(catalog);
    ensure!(latest <= entry.generation);
    if catalog
        .pending
        .first()
        .is_some_and(|e| e.generation < entry.generation)
    {
        catalog.pending.clear();
    }
    let ranges = if catalog
        .active
        .first()
        .is_some_and(|e| e.generation == entry.generation)
    {
        &mut catalog.active
    } else {
        &mut catalog.pending
    };
    if let Some(old) = ranges
        .iter()
        .find(|e| e.view.range.id == entry.view.range.id)
    {
        ensure!(minicbor::to_vec(old)? == minicbor::to_vec(&entry)?);
    } else {
        ranges.push(entry);
        ranges.sort_by(|a, b| a.view.lower.cmp(&b.view.lower));
        ensure!(
            ranges
                .windows(2)
                .all(|w| w[0].view.upper.is_some() && w[0].view.upper <= w[1].view.lower)
        );
    }
    if catalog.pending.is_empty() {
        return Ok(true);
    }
    if missing_boundary(catalog)?.is_some() {
        return Ok(false);
    }
    catalog.active = std::mem::take(&mut catalog.pending);
    Ok(true)
}

fn boundary(entry: &Entry) -> Result<Hash> {
    Ok(Hash::new(minicbor::to_vec(&entry.view.lower)?))
}

fn missing_boundary(catalog: &Catalog) -> Result<Option<Hash>> {
    let current = generation(catalog);
    for old in &catalog.active {
        let mut lower = &old.view.lower;
        let mut captures = 0;
        for next in &catalog.pending {
            if next.generation == current && &next.view.lower == lower {
                lower = &next.view.upper;
                captures += next.view.range.captures;
                if lower == &old.view.upper {
                    break;
                }
            }
        }
        if lower != &old.view.upper || captures < old.view.range.captures {
            return Ok(Some(Hash::new(minicbor::to_vec(lower)?)));
        }
    }
    Ok(None)
}

impl Replication {
    pub(in crate::replication) fn replacement(
        &self,
        source: Hash,
        generation_needed: u64,
        lower: Hash,
    ) -> Result<Option<PartKey>> {
        ensure!(self.shares_parts());
        for writer in [true, false] {
            let folder = sealed::folder(&self.dir, writer, source.as_bytes());
            let catalog = Catalog::read(&folder)?;
            for entry in &catalog.active {
                if entry.generation >= generation_needed
                    && entry.generation == generation(&catalog)
                    && boundary(entry)? == lower
                {
                    return Ok(Some(PartKey::new(source, entry)?));
                }
            }
        }
        Ok(None)
    }

    async fn catch_up(&self, folder: &Path, catalog: &Catalog) -> Result<()> {
        let Some(lower) = missing_boundary(catalog)? else {
            return Ok(());
        };
        let first = &catalog.active[0];
        let source = Head::of(first)?.root.source;
        let need = generation(catalog);
        let mut targets = Servers::new();
        for entry in catalog.active.iter().chain(&catalog.pending) {
            let key = PartKey::new(source, entry)?;
            let history: History = disk::read(&key.receipts(folder))?;
            for (id, statement) in history.statements {
                if statement.stored && self.valid(key, id, &statement) {
                    targets.insert(id, statement.addr);
                }
            }
        }
        let mut lookup = self.parsed_lookup(
            owc_control::parsed::Selection::Site(first.view.part.site.clone()),
            self.roots(),
        )?;
        let mut claims = super::Claims::new();
        lookup
            .directory(&mut claims, &mut Default::default(), true)
            .await?;
        for claim in claims.into_values() {
            if !claim.missing
                && claim.root.source == source
                && claim.seal.is_some_and(|h| h.seal.generation >= need)
            {
                targets.insert(claim.addr.id, claim.addr);
            }
        }
        targets.remove(&self.endpoint.id());
        let request = Session::RefreshPart(source, need, lower);
        for (id, addr) in targets.into_iter().take(routes::CONTACTS) {
            if self.unreachable.lock().unwrap().contains(&id) {
                continue;
            }
            let Ok((conn, mut input)) = self.begin(addr, &request).await else {
                continue;
            };
            let Ok(Ok(bytes)) = timeout(HANDSHAKE, input.read_to_end(MAX_METADATA)).await else {
                continue;
            };
            if let Ok(Reply::Replacement(key, receipt)) = serde_json::from_slice(&bytes)
                && key.source == source
                && key.generation >= need
                && receipt.stored
                && self.valid(key, id, &receipt)
            {
                let reply = timeout(
                    super::super::protocol::TRANSFER,
                    self.receive_part(&conn, key, [(id, receipt)].into(), Some(lower)),
                )
                .await;
                match reply {
                    Ok(Ok(Reply::State(_) | Reply::Staged { .. })) => return Ok(()),
                    Ok(Err(error)) => eprintln!("owc: refreshing parsed copy: {error:#}"),
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

impl Replication {
    pub(super) fn writer_head(&self, source: Hash) -> Option<Head> {
        let folder = sealed::folder(&self.dir, true, source.as_bytes());
        let catalog = Catalog::read(&folder).ok()?;
        let head = Head::of(catalog.active.first()?).ok()?;
        (head.root.source == source && self.valid_certificate(&head.root, &head.seal))
            .then_some(head)
    }

    pub(in crate::replication) fn shares_parts(&self) -> bool {
        Limits::read(&self.dir).is_ok_and(|l| l.allows(SQL) && l.allows_capture(INDEX, 1))
    }

    fn clean_parts(&self, folder: &Path, catalog: &Catalog) -> Result<()> {
        let readers = self.readers();
        let mut retired = self.copies.retired.lock().unwrap();
        let mut live = catalog
            .blobs()
            .map(|b| b.path(folder))
            .collect::<BTreeSet<_>>();
        for e in catalog.active.iter().chain(&catalog.pending) {
            let proof: Proof = serde_json::from_slice(&e.proof)?;
            live.insert(PartKey::new(proof.root.source, e)?.receipts(folder));
        }
        for file in fs::read_dir(folder)? {
            let file = file?;
            let path = file.path();
            if live.contains(&path) {
                retired.remove(&path);
                continue;
            }
            if file.file_type()?.is_file()
                && (file.file_name().len() == 64
                    || file.file_name().as_encoded_bytes().starts_with(b"holders-"))
            {
                if let Some(readers) = &readers {
                    let cutoff = retired
                        .entry(path.clone())
                        .or_insert_with(|| readers.last_entered());
                    if !readers.unused(&path, *cutoff) {
                        continue;
                    }
                }
                fs::remove_file(&path)?;
                retired.remove(&path);
                self.copies.checked.lock().unwrap().remove(&path);
            }
        }
        Ok(())
    }

    fn install(
        &self,
        folder: &Path,
        stage: &Path,
        catalog: &Catalog,
        reservation: disk::Reservation,
    ) -> Result<()> {
        let before = space(folder)?;
        let result = (|| {
            if !folder.join("current").try_exists()? {
                Catalog::default().publish(folder)?;
            }
            for file in catalog.blobs() {
                let path = file.path(stage);
                if path.try_exists()? {
                    fs::rename(path, file.path(folder))?;
                }
            }
            catalog.publish(folder)?;
            self.clean_parts(folder, catalog)
        })();
        let after = space(folder)?;
        reservation.commit(after.saturating_sub(before));
        self.used
            .fetch_sub(before.saturating_sub(after), Ordering::Relaxed);
        result
    }

    pub(super) async fn matching_files(&self, folder: &Path, entry: &Entry) -> Result<Vec<Blob>> {
        let folder = folder.to_owned();
        let checked = self.copies.checked.clone();
        let files = entry.view.blobs.clone();
        blocking(move || {
            let mut missing = BTreeMap::new();
            for file in files {
                if !matching(&file, &folder, &checked)? {
                    missing.insert(*file.hash, file);
                }
            }
            Ok(missing.into_values().collect())
        })
        .await?
    }

    pub(in crate::replication) async fn local_part(
        &self,
        key: PartKey,
    ) -> Result<(PathBuf, Entry)> {
        for writer in [true, false] {
            let folder = sealed::folder(&self.dir, writer, key.source.as_bytes());
            let catalog = Catalog::read(&folder)?;
            if generation(&catalog) > key.generation {
                anyhow::bail!("retired parsed part");
            }
            if let Some(entry) = catalog
                .active
                .into_iter()
                .find(|e| e.view.range.id == *key.id.as_bytes())
            {
                ensure!(PartKey::new(key.source, &entry)? == key);
                ensure!(self.branch(&entry)?.root.source == key.source);
                ensure!(self.matching_files(&folder, &entry).await?.is_empty());
                return Ok((folder, entry));
            }
        }
        anyhow::bail!("missing parsed part")
    }

    pub(in crate::replication) fn newer(&self, key: PartKey, head: &Head) -> bool {
        head.root.source == key.source
            && head.root.source.as_bytes()
                == &owc_store::parsed_source(
                    head.root.origin.as_bytes(),
                    head.root.scope.as_bytes(),
                )
            && head.root.revision.parser == owc_parse::PARSER_VERSION
            && head.seal.generation > key.generation
            && self.valid_certificate(&head.root, &head.seal)
    }

    fn observe(&self, folder: &Path, catalog: &mut Catalog, head: &Head) -> Result<()> {
        if !catalog.active.is_empty() && generation(catalog) < head.seal.generation {
            disk::save(&folder.join("successor"), head)?;
            catalog.observed = head.seal.generation;
            catalog.publish(folder)?;
            self.copies
                .published
                .lock()
                .unwrap()
                .insert(head.root.source);
        }
        Ok(())
    }

    pub(in crate::replication) fn retire(&self, head: &Head) -> Result<()> {
        let _permit = self.write.try_lock()?;
        let folder = sealed::folder(&self.dir, false, head.root.source.as_bytes());
        self.observe(&folder, &mut Catalog::read(&folder)?, head)
    }

    fn successor(&self, folder: &Path, key: PartKey) -> Result<Head> {
        let head: Head = serde_json::from_slice(&fs::read(folder.join("successor"))?)?;
        ensure!(self.newer(key, &head));
        Ok(head)
    }

    pub(in crate::replication) async fn alternatives(&self, key: PartKey) -> Result<Servers> {
        let (_, entry) = self.local_part(key).await?;
        let head = Head::of(&entry)?;
        let mut lookup = self.parsed_lookup(
            owc_control::parsed::Selection::Site(entry.view.part.site),
            self.roots(),
        )?;
        let mut claims = super::Claims::new();
        lookup
            .directory(&mut claims, &mut Default::default(), true)
            .await?;
        let mut holders = Servers::new();
        for claim in claims.into_values().filter(|c| c.root.source == key.source) {
            if let Some(other) = claim.seal {
                if self.newer(key, &other) {
                    self.retire(&other)?;
                    anyhow::bail!("retired parsed part");
                }
                if !claim.missing
                    && other.root == head.root
                    && other.seal.generation == key.generation
                {
                    holders.insert(claim.addr.id, claim.addr);
                }
            }
        }
        Ok(holders)
    }

    pub(in crate::replication) async fn check_part(&self, key: PartKey) -> Reply {
        if !self.shares_parts() {
            return Reply::Refused;
        }
        for writer in [true, false] {
            let folder = sealed::folder(&self.dir, writer, key.source.as_bytes());
            if let Ok(catalog) = Catalog::read(&folder)
                && generation(&catalog) > key.generation
            {
                if let Some(entry) = catalog.pending.first().or_else(|| catalog.active.first())
                    && entry.generation > key.generation
                    && let Ok(head) = Head::of(entry)
                {
                    return Reply::Superseded(Box::new(head));
                }
                if let Ok(head) = self.successor(&folder, key) {
                    return Reply::Superseded(Box::new(head));
                }
                return Reply::Stale;
            }
        }
        Reply::State(self.statement(key, self.local_part(key).await.is_ok()))
    }

    pub(in crate::replication) async fn receive_part(
        &self,
        conn: &Connection,
        key: PartKey,
        statements: Statements,
        lower: Option<Hash>,
    ) -> Result<Reply> {
        let _permit = self.write.try_lock()?;
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        ensure!(self.shares_parts());
        let budget = limits.memory_allowance().min(MAX_METADATA as u64) as usize;
        let bytes = timeout(HANDSHAKE, async {
            conn.accept_uni()
                .await?
                .read_to_end(budget)
                .await
                .map_err(anyhow::Error::from)
        })
        .await??;
        #[cfg(test)]
        self.copies
            .manifests
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        ensure!(Hash::new(&bytes) == key.hash);
        let entry: Entry = minicbor::decode(&bytes)?;
        if let Some(expected) = lower {
            ensure!(boundary(&entry)? == expected);
        }
        let tree = self.branch(&entry)?;
        ensure!(
            tree.root.origin != self.endpoint.id()
                && PartKey::new(tree.root.source, &entry)? == key
        );
        let folder = sealed::folder(&self.dir, false, key.source.as_bytes());
        let mut catalog = Catalog::read(&folder)?;
        if generation(&catalog) > entry.generation {
            return Ok(self.check_part(key).await);
        }
        if let Some(prior) = catalog.pending.first().or_else(|| catalog.active.first())
            && prior.generation == entry.generation
        {
            ensure!(Head::of(prior)?.root == tree.root);
        }
        self.observe(&folder, &mut catalog, &Head::of(&entry)?)?;
        let missing = self.matching_files(&folder, &entry).await?;
        let payload = missing
            .iter()
            .try_fold(0u64, |n, b| n.checked_add(b.bytes))
            .context("oversized parsed part")?;
        let footprint = entry
            .view
            .blobs
            .iter()
            .try_fold(0u64, |n, b| n.checked_add(b.bytes))
            .context("oversized parsed part")?;
        let verify = tree.root.fingerprints.is_some();
        let memory = footprint
            .checked_add(bytes.len() as u64 + if verify { 64 << 10 } else { 0 })
            .context("oversized parsed part")?;
        ensure!(limits.fits_in_memory(memory));
        let switching = catalog
            .pending
            .first()
            .is_some_and(|e| e.generation == entry.generation);
        let staged = switching
            && missing.is_empty()
            && catalog
                .pending
                .iter()
                .any(|e| e.view.range.id == entry.view.range.id);
        let reuse = missing.is_empty()
            && catalog.active.iter().any(|e| e.view == entry.view)
            && (!verify || catalog.verified(&entry.view)?.is_some());
        let active = include(&mut catalog, entry.clone())?;
        if staged && !active {
            return Ok(Reply::Staged { fresh: false });
        }
        catalog.observed = entry.generation;
        let reservation = self.reserve(
            payload
                .checked_add(
                    minicbor::to_vec(&catalog)?.len() as u64
                        + 32
                        + if verify && !reuse { EVIDENCE_BYTES } else { 0 },
                )
                .context("oversized parsed part")?,
        )?;
        disk::make_dir(&folder)?;
        let stage = tempfile::Builder::new()
            .prefix(".partial-")
            .tempdir_in(&folder)?;
        for blob in missing {
            ensure!(self.shares_parts());
            let temp = tempfile::NamedTempFile::new_in(stage.path())?;
            transfer::receive_blob(
                conn.clone(),
                Hash::from_bytes(*blob.hash),
                blob.bytes,
                &temp,
            )
            .await?;
            temp.persist(blob.path(stage.path()))?;
            #[cfg(test)]
            self.copies.payload.fetch_add(blob.bytes, Ordering::Relaxed);
            #[cfg(test)]
            if self.copies.interrupt.swap(false, Ordering::Relaxed) {
                conn.close(1u8.into(), b"interrupted update");
                anyhow::bail!("interrupted update");
            }
        }
        let (stage, evidence) = if reuse {
            (stage, None)
        } else {
            #[cfg(test)]
            self.copies.verifications.fetch_add(1, Ordering::Relaxed);
            let installed = folder.clone();
            let checked = self.copies.checked.clone();
            tokio::task::spawn_blocking(move || -> Result<_> {
                let fresh = Mutex::default();
                for blob in &entry.view.blobs {
                    if blob.path(stage.path()).try_exists()? {
                        ensure!(matching(blob, stage.path(), &fresh)?);
                    } else {
                        ensure!(matching(blob, &installed, &checked)?);
                    }
                }
                let mut inputs = verify.then(Builder::default);
                entry.view.verify_update(
                    &installed,
                    stage.path(),
                    &Catalog::read(&installed)?,
                    inputs.as_mut(),
                )?;
                let key = entry.view.input_key()?;
                Ok((stage, inputs.map(|inputs| (key, inputs.finish()))))
            })
            .await??
        };
        if let Some((key, inputs)) = evidence {
            catalog.remember(key, inputs)?;
        }
        if active {
            checked_inputs(&catalog, &tree.root)?;
        }
        if active && switching {
            for sibling in &catalog.active {
                if sibling.view.range.id != *key.id.as_bytes() {
                    ensure!(self.matching_files(&folder, sibling).await?.is_empty());
                }
            }
        }
        #[cfg(test)]
        {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
        ensure!(
            limits.allows(SQL)
                && limits.allows_capture(INDEX, memory)
                && reservation.fits(&self.dir, limits)
        );
        let path = key.receipts(&folder);
        let mut history: History = disk::read(&path)?;
        merge(&mut history.statements, statements);
        disk::save(&path, &history)?;
        self.install(&folder, stage.path(), &catalog, reservation)?;
        self.copies.published.lock().unwrap().insert(key.source);
        self.copies.dirty.notify_one();
        if !active {
            return Ok(Reply::Staged { fresh: true });
        }
        let _ = fs::remove_file(folder.join("successor"));
        Ok(self.check_part(key).await)
    }
}

impl Replication {
    async fn prepare_parts(&self, part: owc_store::Part) -> Result<Option<(PathBuf, u64)>> {
        let guard = self.readers().map(|r| r.enter());
        let dir = self.dir.clone();
        let own = self.endpoint.id();
        let used = self.used.clone();
        let checked = self.copies.checked.clone();
        let Some((folder, old, committed, stage, export, mut reservation)) =
            tokio::task::spawn_blocking(move || -> Result<_> {
                let _guard = guard;
                let Some(view) = owc_store::published_part(&dir, &part, |_| false)? else {
                    return Ok(None);
                };
                if view.origin != *own.as_bytes() {
                    return Ok(None);
                }
                let folder = sealed::folder(&dir, true, &view.source);
                let old = Catalog::read(&folder)?;
                disk::make_dir(&folder)?;
                let stage = tempfile::Builder::new()
                    .prefix(".partial-")
                    .tempdir_in(&folder)?;
                let limits = Limits::read(&dir).map_err(anyhow::Error::msg)?;
                ensure!(limits.allows(SQL) && limits.allows_capture(INDEX, 1));
                let mut reservation = disk::Reservation::new(&used, &dir, 0)?;
                let mut staged = 0u64;
                let export = sealed::export(
                    &dir,
                    &part,
                    &old,
                    stage.path(),
                    limits.memory_allowance(),
                    |bytes| {
                        staged = staged.saturating_add(bytes);
                        reservation
                            .grow(&dir, staged)
                            .map_err(std::io::Error::other)
                    },
                )?;
                if let Some(export) = &export {
                    for blob in export.views.iter().flat_map(|v| &v.blobs) {
                        if !blob.path(stage.path()).try_exists()? {
                            ensure!(matching(blob, &folder, &checked)?);
                        }
                    }
                }
                Ok(Some((
                    folder,
                    old,
                    view.committed,
                    stage,
                    export,
                    reservation,
                )))
            })
            .await??
        else {
            return Ok(None);
        };
        if let Some(export) = export {
            let tree = Tree::build(export.published)?;
            let source = tree.root.source;
            let generation = now().max(generation(&old).saturating_add(1));
            let mut catalog = Catalog::default();
            catalog.marks = export.marks;
            let mut previous = Vec::new();
            for e in &old.active {
                let history: History = disk::read(&PartKey::new(source, e)?.receipts(&folder))?;
                let mut holders: BTreeSet<_> = history
                    .statements
                    .into_iter()
                    .filter(|(_, s)| s.stored)
                    .map(|(id, _)| id)
                    .collect();
                holders.remove(&self.endpoint.id());
                if holders.is_empty() {
                    holders = history.previous;
                }
                previous.push((&e.view, holders));
            }
            for (i, view) in export.views.into_iter().enumerate() {
                let previous = previous
                    .iter()
                    .find(|(old, _)| {
                        old.lower <= view.lower && (old.upper.is_none() || view.lower < old.upper)
                    })
                    .map(|(_, holders)| holders.clone())
                    .unwrap_or_default();
                let entry = self.sign_part(&tree, generation, i, view)?;
                let key = PartKey::new(source, &entry)?;
                disk::save(
                    &key.receipts(&folder),
                    &History {
                        previous,
                        ..Default::default()
                    },
                )?;
                catalog.active.push(entry);
            }
            let bytes = catalog
                .blobs()
                .filter(|b| !b.path(&folder).exists())
                .map(|b| b.bytes)
                .sum::<u64>()
                + minicbor::to_vec(&catalog)?.len() as u64
                + 32;
            reservation.grow(&self.dir, bytes)?;
            let limits = Limits::read(&self.dir).map_err(anyhow::Error::msg)?;
            ensure!(
                limits.allows(SQL)
                    && limits.allows_capture(INDEX, 1)
                    && reservation.fits(&self.dir, limits)
            );
            self.install(&folder, stage.path(), &catalog, reservation)?;
            self.copies.sealed.lock().unwrap().insert(tree.part);
        }
        Ok(Some((folder, committed)))
    }

    async fn repair_part(
        &self,
        contributions: &Contributions,
        key: PartKey,
        at: u64,
    ) -> Result<super::super::maintain::Check> {
        let (folder, entry) = self.local_part(key).await?;
        let size = entry.view.blobs.iter().map(|b| b.bytes).sum();
        let path = key.receipts(&folder);
        let mut history: History = disk::read(&path)?;
        self.verify(key, &history.statements)?;
        let own = self.endpoint.id();
        if history
            .statements
            .get(&own)
            .is_none_or(|s| !s.stored || s.addr != self.endpoint.addr())
        {
            history.statements.insert(own, self.statement(key, true));
        }
        let (check, _) = self
            .top_up(
                contributions,
                Work::Parsed(key),
                size,
                at,
                &mut history,
                &Servers::new(),
            )
            .await?;
        self.local_part(key).await?;
        disk::save(&path, &history)?;
        Ok(check)
    }

    async fn release_previous_export(&self, old: &Path) -> Result<bool> {
        let catalog = Catalog::read(old)?;
        let Some(first) = catalog.active.first() else {
            return Ok(false);
        };
        let head = Head::of(first)?;
        let source = head.root.source;
        ensure!(
            head.root.origin == self.endpoint.id()
                && self.valid_certificate(&head.root, &head.seal)
        );
        ensure!(old.file_name().and_then(|n| n.to_str()) == Some(source.to_hex().as_str()));
        let Some(current) = self.writer_head(source) else {
            return Ok(false);
        };
        let revision = current.root.revision;
        if revision.ready != revision.committed || revision.ready < head.root.revision.committed {
            return Ok(false);
        }
        let folder = sealed::folder(&self.dir, true, source.as_bytes());
        let replacement = Catalog::read(&folder)?;
        ensure!(replacement.active.len() as u64 == revision.parts);
        for entry in &replacement.active {
            ensure!(
                entry.generation == current.seal.generation
                    && Head::of(entry)?.root == current.root
            );
            self.local_part(PartKey::new(source, entry)?).await?;
        }
        self.reclaim(old, &Catalog::default())?;
        let path = old.join("current");
        let bytes = path.metadata()?.len();
        if space(old)? != bytes {
            return Ok(false);
        }
        fs::remove_file(path)?;
        self.used.fetch_sub(bytes, Ordering::Relaxed);
        File::open(old)?.sync_all()?;
        if fs::read_dir(old)?.next().is_none() {
            fs::remove_dir(old)?;
        }
        Ok(true)
    }

    fn reclaim(&self, folder: &Path, catalog: &Catalog) -> Result<()> {
        let before = space(folder)?;
        let result = self.clean_parts(folder, catalog);
        self.used
            .fetch_sub(before.saturating_sub(space(folder)?), Ordering::Relaxed);
        result
    }

    pub(in crate::replication) async fn maintain_parts(
        &self,
        contributions: &Contributions,
        at: u64,
    ) -> Result<ParsedStatus> {
        let mut status = ParsedStatus::default();
        let mut checks = BTreeMap::new();
        let mut folders = Vec::new();
        for part in owc_store::discovery_parts(&self.dir)? {
            if !self.shares_parts() {
                status.unknown += 1;
                continue;
            }
            match self.prepare_parts(part.clone()).await {
                Ok(Some(pair)) => folders.push(pair),
                Ok(None) => (),
                Err(e) => {
                    eprintln!("owc: sealing parsed copy: {e:#}");
                    status.unknown += 1;
                    if let Ok(Some(view)) = owc_store::published_part(&self.dir, &part, |_| false)
                        && view.origin == *self.endpoint.id().as_bytes()
                    {
                        let folder = sealed::folder(&self.dir, true, &view.source);
                        if folder.join("current").is_file() {
                            folders.push((folder, view.committed));
                        }
                    }
                }
            }
        }
        for folder in sealed::folders(&self.dir, false)? {
            folders.push((folder, 0));
        }
        for (folder, committed) in folders {
            let permit = self.write.try_lock();
            let catalog = match Catalog::read(&folder) {
                Ok(c) => c,
                Err(_) => {
                    status.unknown += 1;
                    continue;
                }
            };
            let sealed = catalog
                .active
                .iter()
                .map(|e| e.view.range.captures)
                .sum::<u64>();
            status.open_captures += committed.saturating_sub(sealed);
            let updating = catalog
                .active
                .first()
                .is_none_or(|e| e.generation < generation(&catalog));
            if updating && catalog.active.is_empty() && generation(&catalog) > 0 {
                status.unknown += 1;
            }
            if permit.is_ok() {
                self.reclaim(&folder, &catalog)?;
            }
            drop(permit);
            if updating
                && !catalog.active.is_empty()
                && self.shares_parts()
                && let Err(error) = self.catch_up(&folder, &catalog).await
            {
                eprintln!("owc: refreshing parsed copy: {error:#}");
            }
            for entry in &catalog.active {
                let proof: Proof = serde_json::from_slice(&entry.proof)?;
                let key = PartKey::new(proof.root.source, entry)?;
                if !self.shares_parts() || updating {
                    status.unknown += 1;
                    continue;
                }
                match self.repair_part(contributions, key, at).await {
                    Ok(check) => {
                        checks.insert(
                            (folder.clone(), entry.view.range.id),
                            (
                                Instant::now(),
                                owc_control::Copies {
                                    confirmed: check.live as u64,
                                    unknown: check.offline,
                                },
                            ),
                        );
                        status.local_captures += entry.view.range.captures;
                        status.confirmed_copies += check.stored as u64;
                        status.ready_copies += check.live as u64;
                        status.reachable_copies += check.reachable as u64;
                        status.offline_copies += check.offline;
                        if check.live >= usize::from(self.policy.copies.get()) {
                            status.protected += 1;
                        } else {
                            status.under_replicated += 1;
                        }
                    }
                    Err(e) => {
                        eprintln!("owc: parsed protection: {e:#}");
                        status.unknown += 1;
                    }
                }
            }
        }
        for writer in [true, false] {
            for old in sealed::previous_folders(&self.dir, writer)? {
                if writer && self.release_previous_export(&old).await.unwrap_or(false) {
                    continue;
                }
                status.unknown += Catalog::read(&old).map_or(1, |c| c.active.len() as u64);
            }
        }
        *self.copies.status.lock().unwrap() = Some((Instant::now(), status.clone()));
        *self.copies.checks.lock().unwrap() = checks;
        Ok(status)
    }

    pub(crate) fn parsed_status(&self, at: Instant) -> Option<ParsedStatus> {
        self.copies
            .status
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(checked, _)| {
                at.saturating_duration_since(*checked) < Duration::from_secs(180)
            })
            .map(|(_, status)| status.clone())
    }

    pub(in crate::replication) async fn protect_parts(
        &self,
        contributions: impl Fn() -> Contributions,
    ) {
        loop {
            self.copies.dirty.notified().await;
            if let Err(error) = self
                .maintain_parts(&contributions(), now() / 1_000_000_000)
                .await
            {
                *self.copies.status.lock().unwrap() = None;
                self.copies.checks.lock().unwrap().clear();
                eprintln!("owc: parsed protection: {error:#}");
            }
        }
    }
}

impl Replication {
    pub(super) async fn replica_tree(&self, source: Hash) -> Result<Tree> {
        let guard = self.readers().map(|r| r.enter());
        let folder = sealed::folder(&self.dir, false, source.as_bytes());
        let catalog = Catalog::read(&folder)?;
        let first = catalog.active.first().context("missing parsed copy")?;
        if first.generation < generation(&catalog) {
            let head = self.successor(&folder, PartKey::new(source, first)?)?;
            return Ok(Tree {
                read: None,
                inputs: None,
                part: first.view.part.clone(),
                root: head.root,
                pages: BTreeMap::new(),
                seal: Some(head.seal),
                held: BTreeMap::new(),
                pin: None,
            });
        }
        let mut result: Option<Tree> = None;
        for entry in &catalog.active {
            let branch = self.branch(entry)?;
            ensure!(branch.root.source == source);
            ensure!(
                self.matching_files(&folder, entry).await?.is_empty(),
                "damaged parsed copy"
            );
            match &mut result {
                Some(tree) => {
                    ensure!(tree.root == branch.root);
                    tree.pages.extend(branch.pages);
                    tree.held.extend(branch.held);
                }
                None => result = Some(branch),
            }
        }
        let mut tree = result.context("missing parsed copy")?;
        tree.inputs = checked_inputs(&catalog, &tree.root)?;
        tree.pin = guard.map(|g| {
            g.pin(
                catalog
                    .active
                    .iter()
                    .flat_map(|e| &e.view.blobs)
                    .map(|b| b.path(&folder))
                    .collect(),
            )
        });
        Ok(tree)
    }

    pub(in crate::replication) fn copies_on_disk(&self) -> Result<Vec<Hash>> {
        sealed::folders(&self.dir, false)?
            .into_iter()
            .filter(|p| !Catalog::read(p).is_ok_and(|c| c.active.is_empty()))
            .map(|p| {
                Ok(p.file_name()
                    .and_then(|s| s.to_str())
                    .context("invalid parsed source")?
                    .parse()?)
            })
            .collect()
    }
}
