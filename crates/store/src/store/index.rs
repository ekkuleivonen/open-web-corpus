use super::*;
use crate::{ArchiveChunk, ReadView, writer};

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
    for same in writer::segment_files(root, &site)? {
        if same.hash == hash {
            remove_file(&same.path)?;
            forget(root, same.id, &same.location)?;
        }
    }
    remove_file(&dir.with_file_name(format!("through-{hash}")))?;
    remove_file(&pending)
}

impl Store {
    pub fn wake_rows(&self) {
        self.tell();
    }

    pub fn indexed(&self, site: &str) -> bool {
        self.segment_dir(&Segment::from_key(site))
            .join(format!("parsed-v{}", owc_parse::PARSER_VERSION))
            .is_file()
    }

    pub fn has_tables(&self, site: &str) -> bool {
        let tables = self.dir.join("index/parsed");
        self.indexed(site) || tables.join(Segment::from_key(site).dir()).is_dir()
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
            remove_file(&marker)?;
        } else if !marker.try_exists()?
            && self.open_chunk(site).is_none()
            && writer::segment_files(&self.dir, site)?.is_empty()
        {
            make_dirs(&dir)?;
            File::create(marker)?.sync_all()?;
            sync_dir(&dir)?;
        }
        Ok(())
    }

    pub fn retain_index(&mut self, site: &str, confirmed: &[ArchiveChunk]) -> io::Result<()> {
        if self.damaged(site)
            || self.transient(site)
            || (self.open_chunk(site).is_some() && !self.following(site))
            || self.sealed_chunks(site)? != confirmed
            || self.historical_metadata(site)?
        {
            return Ok(());
        }
        let readers = self.publications.clone();
        when_free(readers.as_deref(), || {
            let segment = Segment::from_key(site);
            let dir = self.segment_dir(&segment);
            let (view, read) = ReadView::open(&self.dir, segment.clone(), None)?;
            if view.ready != view.committed {
                return Ok(());
            }
            read.check()?;
            self.finish_index(&segment)?;
            for archive in index_chunks_in(&dir)? {
                if archive.length == Some(0) {
                    continue;
                }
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
        })?
    }

    pub fn drop_inputs(
        &mut self,
        site: &str,
        confirmed: impl Fn(&ArchiveChunk) -> bool,
    ) -> io::Result<u64> {
        if self.broken || self.damaged(site) || !self.transient(site) || !self.indexed(site) {
            return Ok(0);
        }
        let files = self.sealed_chunks(site)?;
        if files.is_empty() {
            return Ok(0);
        }
        let readers = self.publications.clone();
        when_free(readers.as_deref(), || {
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
        })?
    }

    pub fn discard_tables(&self, site: &str) -> io::Result<()> {
        if self.damaged(site) {
            return Ok(());
        }
        let segment = Segment::from_key(site);
        let dir = self.dir.join("index/parsed").join(segment.dir());
        when_free(self.publications.as_deref(), || {
            remove_dir(&dir)?;
            for version in 0..=owc_parse::PARSER_VERSION {
                remove_file(
                    &self
                        .segment_dir(&segment)
                        .join(format!("parsed-v{version}")),
                )?;
            }
            Ok::<_, io::Error>(())
        })??;
        if let Some(readers) = &self.publications {
            readers.published();
        }
        Ok(())
    }
}
