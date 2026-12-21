use super::*;
use crate::{ArchiveChunk, ReadView, writer};
use minicbor::bytes::ByteSlice;

fn remove(path: &Path) -> io::Result<()> {
    if path.try_exists()? {
        fs::remove_file(path)?;
        sync_dir(path.parent().unwrap())?;
    }
    Ok(())
}

pub(super) fn finish(root: &Path) -> io::Result<()> {
    let pending = root.join("dropping-input");
    if !pending.try_exists()? {
        return Ok(());
    }
    let (site, file): (String, Commit) =
        minicbor::decode(&crate::parsed::checked(&pending)?).map_err(io::Error::other)?;
    let hash = blake3::Hash::from_bytes(file.hash);
    let dir = root
        .join("parts")
        .join(Segment::from_key(&site).dir())
        .join("indexed");
    make_dirs(&dir)?;
    let tmp = dir.join("pending");
    crate::parsed::write(&tmp, file)?;
    fs::rename(tmp, dir.join(hash.to_hex().as_str()))?;
    sync_dir(&dir)?;
    remove(&writer::sealed(root, file.id, hash))?;
    remove(&writer::segment_dir(root, &site).join(format!("{}-{hash}", file.id)))?;
    remove(&writer::manifest(root, file.id))?;
    remove(&writer::written(root, file.id))?;
    remove(&writer::takeover(root, file.id))?;
    remove(&writer::receipts(root, file.id))?;
    remove(&dir.with_file_name(format!("through-{hash}")))?;
    remove(&dir.with_file_name(format!("captures-{hash}")))?;
    remove(&pending)
}

impl Store {
    pub fn each_archived_id(
        &self,
        site: &str,
        mut take: impl FnMut(&[u8; 32]) -> bool,
    ) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        if let Some(file) = self.open_chunk(site) {
            if fs::metadata(writer::opened(&self.dir, file.id))?.len() < file.end {
                return Err(corrupt("truncated WARC".into()));
            }
            if !self.writers[&file.id].pending.iter().all(&mut take) {
                return Ok(());
            }
        }
        let dir = self.segment_dir(&Segment::from_key(site));
        for file in writer::segment_files(&self.dir, site)? {
            let path = dir.join(format!("captures-{}", file.hash));
            let end = file.path.metadata()?.len();
            if !path.try_exists()? {
                let mut ids = Vec::new();
                crate::scan_warc(&file.path, 0, Bodies::None, |row, _| {
                    ids.push(row.capture_id);
                    Ok(true)
                })?;
                writer::save_ids(&path, end, &ids)?;
            }
            let data = crate::parsed::checked(&path)?;
            let (length, bytes): (u64, &ByteSlice) =
                minicbor::decode(&data).map_err(io::Error::other)?;
            let (ids, rest) = bytes.as_chunks::<32>();
            if length != end || !rest.is_empty() {
                return Err(corrupt("invalid archive capture list".into()));
            }
            if !ids.iter().all(&mut take) {
                break;
            }
        }
        Ok(())
    }

    pub fn wake_rows(&self) {
        self.tell();
    }

    pub fn indexed(&self, site: &str) -> bool {
        self.segment_dir(&Segment::from_key(site))
            .join(format!("parsed-v{}", owc_parse::PARSER_VERSION))
            .is_file()
    }

    pub fn known_inputs(&self, site: &str) -> io::Result<Vec<ArchiveChunk>> {
        let mut files = self.sealed_chunks(site)?;
        let dir = self.segment_dir(&Segment::from_key(site)).join("indexed");
        if dir.try_exists()? {
            let mut known: HashSet<_> = files.iter().map(|f| f.hash).collect();
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if entry.file_name() == "pending" {
                    continue;
                }
                let file: Commit = minicbor::decode(&crate::parsed::checked(&entry.path())?)
                    .map_err(io::Error::other)?;
                if entry.file_name() != blake3::Hash::from_bytes(file.hash).to_hex().as_str() {
                    return Err(corrupt("invalid indexed file hash".into()));
                }
                if known.insert(file.hash) {
                    files.push(ArchiveChunk {
                        id: file.id,
                        end: file.end,
                        hash: file.hash,
                    });
                }
            }
        }
        Ok(files)
    }

    pub fn transient(&self, site: &str) -> bool {
        self.segment_dir(&Segment::from_key(site))
            .join("transient")
            .is_file()
    }

    pub fn select_storage(&mut self, site: &str, archive: bool) -> io::Result<()> {
        self.require_captures(site)?;
        let dir = self.segment_dir(&Segment::from_key(site));
        let marker = dir.join("transient");
        if archive {
            remove(&marker)?;
        } else if !marker.try_exists()?
            && self.open_chunk(site).is_none()
            && self.sealed_chunks(site)?.is_empty()
        {
            make_dirs(&dir)?;
            File::create(marker)?.sync_all()?;
            sync_dir(&dir)?;
        }
        Ok(())
    }

    pub fn retain_index(&mut self, site: &str, confirmed: &[ArchiveChunk]) -> io::Result<()> {
        if self.transient(site)
            || self.open_chunk(site).is_some()
            || self.sealed_chunks(site)? != confirmed
            || self.historical_metadata(site)?
        {
            return Ok(());
        }
        let readers = self.publications.clone();
        let mut work = || {
            let segment = Segment::from_key(site);
            let dir = self.segment_dir(&segment);
            let (view, read) = ReadView::open(&self.dir, segment.clone(), None)?;
            if view.ready != view.committed {
                return Ok(());
            }
            read.check()?;
            self.finish_index(&segment)?;
            for archive in index_chunks_in(&dir)? {
                if archive.length.is_some() {
                    return Ok(());
                }
                let mut records = Records::open(&segment, &archive, Bodies::All)?;
                let tmp = dir.join("input.tmp");
                let mut output = File::create(&tmp)?;
                while let Some(row) = records.read()? {
                    let mut meta =
                        crate::archive::Metadata::signed(row.record.encode(), row.signature);
                    meta.sequence = row.sequence;
                    meta.segment = segment.to_string();
                    meta.write_rows(
                        &mut output,
                        &crate::archive::compress(row.document.as_deref())?,
                    )?;
                }
                output.sync_all()?;
                drop((records, output));
                fs::rename(tmp, archive.path)?;
            }
            sync_dir(&dir)?;
            File::create(dir.join("transient"))?.sync_all()?;
            sync_dir(&dir)
        };
        match readers {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        }
    }

    pub fn drop_inputs(
        &mut self,
        site: &str,
        confirmed: impl Fn(&ArchiveChunk) -> bool,
    ) -> io::Result<u64> {
        if self.broken || !self.transient(site) || !self.indexed(site) {
            return Ok(0);
        }
        let files = self.sealed_chunks(site)?;
        if files.is_empty() {
            return Ok(0);
        }
        let (view, read) = ReadView::open(&self.dir, Segment::from_key(site), None)?;
        let dir = self.segment_dir(&view.segment);
        let ready = read.ready_prefix();
        read.check()?;
        let mut freed = 0;
        for file in files.iter().filter(|f| confirmed(f)) {
            if ready < view.committed {
                let path = dir.join(format!("through-{}", hex(&file.hash)));
                if !path.try_exists()?
                    || minicbor::decode::<u64>(&crate::parsed::checked(&path)?)
                        .map_err(io::Error::other)?
                        > ready
                {
                    continue;
                }
            }
            let tmp = self.dir.join("dropping-input.tmp");
            crate::parsed::write(
                &tmp,
                (
                    site,
                    Commit {
                        id: file.id,
                        end: file.end,
                        hash: file.hash,
                    },
                ),
            )?;
            fs::rename(tmp, self.dir.join("dropping-input"))?;
            let result = sync_dir(&self.dir).and_then(|_| finish(&self.dir));
            self.broken |= result.is_err();
            result?;
            freed += file.end;
        }
        Ok(freed)
    }

    pub fn discard_tables(&self, site: &str) -> io::Result<()> {
        let segment = Segment::from_key(site);
        let dir = self.dir.join("index/parsed").join(segment.dir());
        let work = || {
            if dir.try_exists()? {
                fs::remove_dir_all(&dir)?;
                sync_dir(dir.parent().unwrap())?;
            }
            remove(
                &self
                    .segment_dir(&segment)
                    .join(format!("parsed-v{}", owc_parse::PARSER_VERSION)),
            )
        };
        match &self.publications {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        }
    }
}
