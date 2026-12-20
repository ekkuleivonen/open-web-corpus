use super::*;
use crate::{ArchiveFile, writer};
use owc_ranking::{piece_key, piece_of_address, split_piece_key};
use takeover::{install, location, remove};

struct Staging<'a> {
    path: &'a Path,
    committed: bool,
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = remove(self.path);
        }
    }
}

pub struct Split {
    site: String,
    count: u32,
    original: Vec<ArchiveFile>,
    staying: Vec<(ArchiveFile, PathBuf)>,
    pub moving: BTreeMap<String, Vec<(ArchiveFile, PathBuf)>>,
}

impl Split {
    pub fn into_original(self) -> Vec<ArchiveFile> {
        self.original
    }

    pub fn divides(&self) -> bool {
        !self.staying.is_empty() && !self.moving.is_empty()
    }
}

fn piece(site: &str, count: u32) -> io::Result<(&str, u32)> {
    split_piece_key(site)
        .filter(|(_, p)| count.is_power_of_two() && *p < count)
        .ok_or_else(|| corrupt("invalid split piece".into()))
}

fn path(dir: &Path, file: Commit) -> PathBuf {
    writer::sealed(dir, file.id, file.hash.into())
}

fn commits(files: &[ArchiveFile]) -> Vec<Commit> {
    files
        .iter()
        .map(|f| Commit {
            id: f.id,
            hash: f.hash,
            end: f.end,
        })
        .collect()
}

pub(super) fn finish(root: &Path) -> io::Result<()> {
    let marker = root.join("compacting");
    let stage = root.join("compacting.tmp");
    if marker.try_exists()? {
        let (site, old, new): (String, Vec<Commit>, Vec<Commit>) =
            minicbor::decode(&crate::parsed::checked(&marker)?).map_err(io::Error::other)?;
        for &file in &new {
            install(&path(&stage, file), &path(root, file))?;
            install(
                &writer::manifest(&stage, file.id),
                &writer::manifest(root, file.id),
            )?;
            install(&location(&stage, &site, file), &location(root, &site, file))?;
        }
        let part = Part::whole_site(&site).dir();
        let input = stage.join("parts").join(&part);
        if input.try_exists()? {
            let target = root.join("parts").join(&part);
            remove(&root.join("index/parsed").join(&part))?;
            remove(&target)?;
            install(&input, &target)?;
        }
        for file in old {
            if !new
                .iter()
                .any(|f| f.hash == file.hash && path(root, *f) == path(root, file))
            {
                remove(&path(root, file))?;
            }
            remove(&location(root, &site, file))?;
            remove(&writer::manifest(root, file.id))?;
            remove(&writer::written(root, file.id))?;
            remove(&writer::takeover(root, file.id))?;
            remove(&writer::receipts(root, file.id))?;
        }
        remove(&marker)?;
    }
    remove(&stage)
}

impl Store {
    pub fn sealed_archive_bytes(&self, site: &str) -> io::Result<u64> {
        Ok(self.sealed_archives(site)?.iter().map(|f| f.end).sum())
    }

    pub fn compacted_count(&self, site: &str) -> io::Result<u32> {
        let file = self.part_dir(&Part::whole_site(site)).join("compacted");
        if !file.try_exists()? {
            return Ok(1);
        }
        let count = minicbor::decode(&crate::parsed::checked(&file)?).map_err(io::Error::other)?;
        piece(site, count)?;
        Ok(count)
    }

    pub fn prepare_split(&mut self, site: &str, count: u32, scratch: &Path) -> io::Result<Split> {
        self.seal_site(site)?;
        self.partition(site, count, self.sealed_archives(site)?, scratch, None)
    }

    pub fn prepare_moving(
        &self,
        site: &str,
        count: u32,
        current: u32,
        original: Vec<ArchiveFile>,
        scratch: &Path,
    ) -> io::Result<Split> {
        piece(site, count)?;
        self.partition(site, current, original, scratch, Some(count))
    }

    fn partition(
        &self,
        site: &str,
        count: u32,
        original: Vec<ArchiveFile>,
        scratch: &Path,
        replacement: Option<u32>,
    ) -> io::Result<Split> {
        let (root, p) = piece(site, count)?;
        if self.transient(site) || self.historical_metadata(site)? || self.broken {
            return Err(corrupt("cannot split incomplete archives".into()));
        }

        let mut seen = HashSet::new();
        let mut moving = BTreeMap::<_, Vec<_>>::new();
        let mut staying = Vec::new();
        for file in &original {
            let path = writer::sealed(&self.dir, file.id, file.hash.into());
            let bytes = fs::read(&path)?;
            if blake3::hash(&bytes).as_bytes() != &file.hash {
                return Err(corrupt("wrong split archive hash".into()));
            }
            let mut groups = BTreeMap::<_, Vec<u8>>::new();
            crate::scan_warc(&path, 0, Bodies::None, |row, range| {
                if !seen.insert(row.capture_id) {
                    return Ok(true);
                }
                let mut signed = crate::signed_capture(
                    &bytes[range.start as usize..range.end as usize],
                    row.capture_id,
                )?;
                if !signed.belongs_to(&Part::whole_site(site))?
                    || *signed.record.network_id != self.fleet.network_id
                {
                    return Err(corrupt("wrong split source".into()));
                }
                if replacement.is_some_and(|n| piece_of_address(&row.record.url, n) == p) {
                    return Ok(true);
                }
                let target = piece_of_address(&row.record.url, count);
                signed.meta.part = Part::whole_site(&piece_key(root, target)).to_string();
                signed.meta.sequence = row.sequence;
                signed.meta.write(
                    groups.entry(target).or_default(),
                    &mut blake3::Hasher::new(),
                    &signed.record,
                    signed.body.as_deref(),
                )?;
                Ok(true)
            })?;
            for (target, data) in groups {
                let path = scratch.join(format!("{}-{target}", file.id));
                fs::write(&path, &data)?;
                let output = (
                    ArchiveFile {
                        id: file.id,
                        end: data.len() as u64,
                        hash: *blake3::hash(&data).as_bytes(),
                    },
                    path,
                );
                if target == p {
                    staying.push(output)
                } else {
                    moving
                        .entry(piece_key(root, target))
                        .or_default()
                        .push(output)
                }
            }
        }
        if self.has_site(site) {
            self.each_record(&Part::whole_site(site), |row| {
                if !seen.contains(&row.capture_id) {
                    return Err(corrupt("split source is missing a signed capture".into()));
                }
                Ok(())
            })?;
        }
        Ok(Split {
            site: site.into(),
            count,
            original,
            staying,
            moving,
        })
    }

    pub fn receive_split(
        &mut self,
        site: &str,
        count: u32,
        file: ArchiveFile,
        bytes: &[u8],
    ) -> io::Result<u64> {
        let (_, p) = piece(site, count)?;
        let part = Part::whole_site(site);
        if bytes.is_empty()
            || file.end != bytes.len() as u64
            || blake3::hash(bytes).as_bytes() != &file.hash
            || self.compacted_count(site)? > count
        {
            return Err(corrupt("invalid split archive".into()));
        }
        self.seal_site(site)?;
        let mut seen = HashSet::new();
        for path in self.sealed_files(site)? {
            crate::scan_warc(&path, 0, Bodies::None, |row, _| {
                seen.insert(row.capture_id);
                Ok(true)
            })?;
        }
        let mut fresh = Vec::new();
        let mut input = io::Cursor::new(bytes);
        while input.position() < file.end {
            let start = input.position() as usize;
            let crate::archive::Entry::Capture(row) = crate::archive::read_entry(
                &mut input,
                Some((&part, None)),
                Bodies::None,
                file.end,
            )?
            else {
                return Err(corrupt("want in split archive".into()));
            };
            if *row.record.network_id != self.fleet.network_id
                || !crate::capture::belongs_to(&row.record.url, site)?
                || piece_of_address(&row.record.url, count) != p
            {
                return Err(corrupt("wrong split destination".into()));
            }
            let raw = &bytes[start..input.position() as usize];
            crate::signed_capture(raw, row.capture_id)?;
            if seen.insert(row.capture_id) {
                fresh.extend_from_slice(raw);
            }
        }
        self.select_storage(site, true)?;
        if fresh.is_empty() {
            return Ok(0);
        }
        let file = ArchiveFile {
            id: file.id,
            end: fresh.len() as u64,
            hash: *blake3::hash(&fresh).as_bytes(),
        };
        let before = self.piece_bytes(site)?;
        self.receive_sealed(site, file, &fresh)?;
        Ok(self.piece_bytes(site)? - before)
    }

    pub fn compact_split(&mut self, split: &Split) -> io::Result<(u64, u64)> {
        self.replace_piece(
            &split.site,
            split.count,
            &split.original,
            &split.staying,
            false,
        )
    }

    fn piece_bytes(&self, site: &str) -> io::Result<u64> {
        let mut size = self.sealed_archive_bytes(site)?;
        if self.has_site(site) {
            size += offsets(&self.part_dir(&Part::whole_site(site)))? + fingerprint::INPUT_BYTES;
        }
        Ok(size)
    }

    pub fn replace_piece(
        &mut self,
        site: &str,
        count: u32,
        original: &[ArchiveFile],
        incoming: &[(ArchiveFile, PathBuf)],
        transient: bool,
    ) -> io::Result<(u64, u64)> {
        let (_, p) = piece(site, count)?;
        if self.broken || self.historical_metadata(site)? || self.compacted_count(site)? > count {
            return Err(corrupt("cannot replace this piece".into()));
        }
        self.seal_site(site)?;
        self.require_captures(site)?;
        let old = self.sealed_archives(site)?;
        if original.iter().any(|f| !old.contains(f)) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let before = self.piece_bytes(site)?;
        let part = Part::whole_site(site);
        let stage = self.dir.join("compacting.tmp");
        remove(&stage)?;
        let mut staging = Staging {
            path: &stage,
            committed: false,
        };
        make_dirs(&stage)?;
        let mut next = Store::open_bound(
            &stage,
            ArchivePolicy::default(),
            self.key.clone(),
            self.fleet,
        )?;
        next.select_storage(site, !transient)?;
        let dir = next.part_dir(&part);
        make_dirs(&dir)?;
        let extra = old
            .iter()
            .filter(|f| !original.contains(f))
            .map(|f| (*f, writer::sealed(&self.dir, f.id, f.hash.into())));
        let mut hashes = HashSet::new();
        for (mut file, path) in incoming.iter().cloned().chain(extra) {
            if !hashes.insert(file.hash) {
                continue;
            }
            let bytes = fs::read(path)?;
            file.id = self.free_archive_id(file.id)?;
            while writer::manifest(&stage, file.id).try_exists()? {
                file.id = self.free_archive_id(file.id + 1)?;
            }
            next.receive_sealed(site, file, &bytes)?;
        }
        let mut ids = HashSet::new();
        if next.has_site(site) {
            next.each_record(&part, |row| {
                if piece_of_address(&row.record.url, count) != p {
                    return Err(corrupt("unconfirmed capture in split".into()));
                }
                ids.insert(row.capture_id);
                Ok(())
            })?;
        }
        if self.has_site(site) {
            self.each_record(&part, |row| {
                if piece_of_address(&row.record.url, count) == p && !ids.contains(&row.capture_id) {
                    return Err(corrupt("missing staying capture".into()));
                }
                Ok(())
            })?;
        }
        crate::parsed::write(&dir.join("compacted"), count)?;
        sync_dir(&dir)?;
        let new = next.sealed_archives(site)?;
        let plan = stage.join("plan");
        crate::parsed::write(&plan, (site, commits(&old), commits(&new)))?;
        drop(next);
        let readers = self.publications.clone();
        let work = || {
            fs::rename(plan, self.dir.join("compacting"))?;
            staging.committed = true;
            self.broken = true;
            sync_dir(&self.dir)?;
            finish(&self.dir)?;
            self.parts.insert(part.clone(), self.recover(&part)?);
            self.broken_rows.remove(&part);
            self.replay_filter = None;
            self.broken = false;
            self.tell();
            Ok((before, self.piece_bytes(site)?))
        };
        match readers {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        }
    }
}

#[cfg(test)]
#[test]
fn reopen_finishes_an_interrupted_install_but_ignores_uncommitted_staging() -> io::Result<()> {
    for committed in [false, true] {
        let dir = crate::test_peer::folder()?;
        let root = dir.path();
        let scratch = tempfile::tempdir()?;
        let mut store = Store::open(root)?;
        let site = "example.com";
        let part = Part::whole_site(site);
        for p in 0..2 {
            let address = (0..)
                .map(|i| format!("https://example.com/{i}"))
                .find(|url| piece_of_address(url, 2) == p)
                .unwrap();
            store.record_response(&part, CaptureRecord::new(&address, 1, "split"), None, None)?;
        }
        let split = store.prepare_split(site, 2, scratch.path())?;
        let readers = crate::Readers::new();
        store.track_publications(readers.clone());
        let guard = readers.enter();
        assert_eq!(
            store.compact_split(&split).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(store.verify()?, 2);
        drop(guard);
        let stage = root.join("compacting.tmp");
        if committed {
            let (file, _) = &split.staying[0];
            let blocked = writer::sealed(root, file.id, file.hash.into());
            fs::create_dir(&blocked)?;
            assert!(store.compact_split(&split).is_err());
            assert!(root.join("compacting").exists());
            fs::remove_dir(blocked)?;
            let file = writer::piece_files(&stage, site)?.pop().unwrap();
            install(&file.path, &writer::sealed(root, file.id, file.hash))?;
        } else {
            assert!(!stage.exists());
            fs::create_dir(&stage)?;
            fs::write(stage.join("plan"), b"partial")?;
        }
        drop(store);
        for _ in 0..2 {
            let store = Store::open(root)?;
            assert_eq!(store.compacted_count(site)?, if committed { 2 } else { 1 });
            assert_eq!(store.verify()?, if committed { 1 } else { 2 });
            assert_eq!(store.sealed_archives(site)?.len(), 1);
            assert!(!stage.exists());
        }
    }
    Ok(())
}
