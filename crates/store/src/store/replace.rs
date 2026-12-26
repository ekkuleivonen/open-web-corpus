use super::*;
use crate::{ArchiveChunk, writer};
use takeover::location;

struct Staging<'a> {
    path: &'a Path,
    committed: bool,
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = remove_dir(self.path);
        }
    }
}

fn path(dir: &Path, file: Commit) -> PathBuf {
    writer::sealed(dir, file.id, file.hash.into())
}

fn commits(files: &[ArchiveChunk]) -> Vec<Commit> {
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
            install_archive(&stage, root, &site, file)?;
        }
        let segment = Segment::from_key(&site).dir();
        install_rows(root, &segment, &stage.join("parts").join(&segment))?;
        for file in old {
            if !new
                .iter()
                .any(|f| f.hash == file.hash && path(root, *f) == path(root, file))
            {
                remove_file(&path(root, file))?;
            }
            forget(root, file.id, &location(root, &site, file))?;
        }
        remove_file(&marker)?;
    }
    remove_dir(&stage)
}

impl Store {
    pub fn sealed_chunk_bytes(&self, site: &str) -> io::Result<u64> {
        Ok(self.sealed_chunks(site)?.iter().map(|f| f.end).sum())
    }

    pub fn replace_segment(
        &mut self,
        site: &str,
        original: &[ArchiveChunk],
        incoming: &[(ArchiveChunk, PathBuf)],
        transient: bool,
    ) -> io::Result<(u64, u64)> {
        if self.broken || self.damaged(site) || self.historical_metadata(site)? {
            return Err(corrupt("cannot replace this segment".into()));
        }
        self.seal_site(site)?;
        self.require_captures(site)?;
        let old = self.sealed_chunks(site)?;
        if original.iter().any(|f| !old.contains(f)) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let before = self.sealed_chunk_bytes(site)?;
        let segment = Segment::from_key(site);
        let stage = self.dir.join("compacting.tmp");
        remove_dir(&stage)?;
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
        let dir = next.segment_dir(&segment);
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
            next.each_record(&segment, |row| {
                ids.insert(row.capture_id);
                Ok(())
            })?;
        }
        let every_input = self.known_inputs(site)?.len() == self.sealed_chunks(site)?.len();
        if self.has_site(site) && (transient || every_input) {
            self.each_record(&segment, |row| {
                if !ids.contains(&row.capture_id) {
                    return Err(corrupt("missing capture".into()));
                }
                Ok(())
            })?;
        }
        sync_dir(&dir)?;
        let new = next.sealed_chunks(site)?;
        let plan = stage.join("plan");
        crate::parsed::write(&plan, (site, commits(&old), commits(&new)))?;
        drop(next);
        let readers = self.publications.clone();
        when_free(readers.as_deref(), || {
            fs::rename(plan, self.dir.join("compacting"))?;
            staging.committed = true;
            self.broken = true;
            sync_dir(&self.dir)?;
            finish(&self.dir)?;
            self.segments
                .insert(segment.clone(), self.recover(&segment)?);
            self.broken_rows.remove(&segment);
            self.replay_filter = None;
            self.broken = false;
            self.tell();
            Ok((before, self.sealed_chunk_bytes(site)?))
        })?
    }
}
