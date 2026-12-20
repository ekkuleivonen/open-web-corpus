use super::*;
use crate::ArchiveChunk;
use crate::archive::{Entry, Metadata, compress, read_entry};
use crate::writer::{self, Input, Location, manifest, sealed, segment_dir};
use std::io::{Read, Write};

#[derive(minicbor::Encode, minicbor::Decode)]
struct Change {
    #[n(0)]
    site: String,
    #[n(1)]
    old: Commit,
    #[n(2)]
    prefix: Option<Commit>,
    #[n(3)]
    extra: Option<Commit>,
}

pub(super) fn remove(path: &Path) -> io::Result<()> {
    if path.try_exists()? {
        if path.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
        sync_dir(path.parent().unwrap())?;
    }
    Ok(())
}

pub(super) fn install(source: &Path, target: &Path) -> io::Result<()> {
    if source.try_exists()? {
        make_dirs(target.parent().unwrap())?;
        fs::rename(source, target)?;
        sync_dir(target.parent().unwrap())?;
        sync_dir(source.parent().unwrap())?;
    } else if !target.try_exists()? {
        return Err(corrupt("missing staged takeover file".into()));
    }
    Ok(())
}

pub(super) fn location(root: &Path, site: &str, file: Commit) -> PathBuf {
    segment_dir(root, site).join(format!(
        "{}-{}",
        file.id,
        blake3::Hash::from_bytes(file.hash)
    ))
}

pub(super) fn mark(root: &Path, id: u64, hash: &[u8; 32]) -> io::Result<()> {
    let path = writer::takeover(root, id);
    let mut mark = File::create(&path)?;
    mark.write_all(hash)?;
    mark.sync_all()?;
    sync_dir(path.parent().unwrap())
}

pub(super) fn finish(root: &Path) -> io::Result<()> {
    let stage = root.join("takeover.tmp");
    let marker = root.join("takeover");
    if marker.try_exists()? {
        let Change {
            site,
            old,
            prefix,
            extra,
        } = minicbor::decode(&crate::parsed::checked(&marker)?).map_err(io::Error::other)?;
        for file in extra.into_iter().chain(prefix) {
            install(
                &sealed(&stage, file.id, file.hash.into()),
                &sealed(root, file.id, file.hash.into()),
            )?;
            install(&manifest(&stage, file.id), &manifest(root, file.id))?;
            install(&location(&stage, &site, file), &location(root, &site, file))?;
        }
        let segment = Segment::from_key(&site).dir();
        let target = root.join("parts").join(&segment);
        if stage.join("offsets").try_exists()? {
            remove(&root.join("index/parsed").join(segment))?;
            remove(&target)?;
            install(&stage.join("offsets"), &target)?;
        }
        remove(&location(root, &site, old))?;
        if prefix.is_none() {
            remove(&manifest(root, old.id))?;
        }
        if extra.is_none_or(|f| f.hash != old.hash) {
            remove(&sealed(root, old.id, old.hash.into()))?;
        }
        remove(&writer::written(root, old.id))?;
        remove(&writer::receipts(root, old.id))?;
        if let Some(file) = prefix {
            mark(root, file.id, &file.hash)?;
        } else {
            remove(&writer::takeover(root, old.id))?;
        }
        remove(&marker)?;
    }
    remove(&stage)
}

fn stage_file(root: &Path, site: &str, id: u64, bytes: &[u8]) -> io::Result<Commit> {
    let hash = blake3::hash(bytes);
    let file = Commit {
        id,
        end: bytes.len() as u64,
        hash: *hash.as_bytes(),
    };
    let mut input = io::Cursor::new(bytes);
    let segment = Segment::from_key(site);
    while input.position() < file.end {
        if let Entry::Crawl = read_entry(&mut input, Some((&segment, None)), Bodies::All, file.end)?
        {
            return Err(corrupt("crawl in capture archive".into()));
        }
    }
    for (path, data) in [
        (sealed(root, id, hash), bytes),
        (manifest(root, id), hash.as_bytes().as_slice()),
        (location(root, site, file), b"".as_slice()),
    ] {
        let dir = path.parent().unwrap();
        make_dirs(dir)?;
        let mut out = File::create_new(path.as_path())?;
        out.write_all(data)?;
        out.sync_all()?;
        sync_dir(dir)?;
    }
    Ok(file)
}

impl Change {
    fn other_copies(
        &self,
        root: &Path,
        end: u64,
    ) -> io::Result<BTreeMap<[u8; 32], (Location, u64)>> {
        let mut copies = BTreeMap::new();
        if self.extra.is_some() {
            return Ok(copies);
        }
        let mut wanted = HashSet::new();
        let (path, _) = writer::resolve(root, self.old.id)?;
        crate::scan_warc(&path, end, Bodies::None, |row, _| {
            wanted.insert(row.capture_id);
            Ok(true)
        })?;
        for file in writer::segment_files(root, &self.site)? {
            if wanted.is_empty() {
                break;
            }
            if file.id == self.old.id {
                continue;
            }
            crate::scan_warc(&file.path, 0, Bodies::None, |row, range| {
                if wanted.remove(&row.capture_id) {
                    copies.insert(
                        row.capture_id,
                        (
                            Location {
                                id: file.id,
                                start: range.start,
                                end: range.end,
                            },
                            row.sequence,
                        ),
                    );
                }
                Ok(!wanted.is_empty())
            })?;
        }
        Ok(copies)
    }

    fn offsets(&self, root: &Path, stage: &Path) -> io::Result<()> {
        let segment = Segment::from_key(&self.site);
        let dir = root.join("parts").join(segment.dir());
        let out = stage.join("offsets");
        make_dirs(&out)?;
        let head =
            Checkpoint::read(&dir)?.ok_or_else(|| corrupt("missing site checkpoint".into()))?;
        let end = self.prefix.map_or(0, |f| f.end);
        let copies = self.other_copies(root, end)?;
        let mut inputs = Builder::default();
        let mut next = 1;
        let mut last = None;
        for archive in index_chunks_in(&dir)? {
            let first = next;
            let mut hash = Sha256::new();
            let path = open_path(&out, first);
            let mut output = File::create_new(&path)?;
            let mut records = Records::open(&segment, &archive, Bodies::All)?;
            while let Some((row, input)) = records.read_capture()? {
                match input {
                    Input::Original(mut position) | Input::Followed(mut position, _) => {
                        let mut sequence = match input {
                            Input::Followed(_, n) => n,
                            _ => row.sequence,
                        };
                        if position.id == self.old.id && position.start >= end {
                            if let Some(extra) = self.extra {
                                position.id = extra.id;
                                position.start -= end;
                                position.end -= end;
                            } else if let Some(&other) = copies.get(&row.capture_id) {
                                (position, sequence) = other;
                            } else {
                                continue;
                            }
                        }
                        position.followed(&mut output, sequence)?;
                    }
                    Input::Reference(pos, n) => pos.reference(&mut output, n)?,
                    Input::Rows => {
                        let mut meta = Metadata::signed(row.record.encode(), row.signature);
                        meta.sequence = next;
                        meta.segment = segment.to_string();
                        meta.write_rows(&mut output, &compress(row.document.as_deref())?)?;
                    }
                }
                hash.update(row.capture_id);
                inputs.record(&segment, &row.record, row.capture_id);
                next += 1;
            }
            output.sync_all()?;
            drop(output);
            if next == first {
                fs::remove_file(path)?;
            } else {
                let name = ChunkName {
                    first,
                    last: next - 1,
                    id: hash.finalize().into(),
                };
                fs::rename(path, out.join(name.file_name()))?;
                last = Some(name);
            }
        }
        let name = if let Some(name) = last {
            name
        } else {
            File::create_new(open_path(&out, 1))?.sync_all()?;
            ChunkName {
                first: 1,
                last: 0,
                id: sha256(&[]),
            }
        };
        Checkpoint {
            name,
            length: 0,
            sites: head.sites,
            latest: head.latest.filter(|c| c.id != self.old.id),
            inputs: Some(inputs.finish()),
        }
        .publish(&out)
    }
}

impl Store {
    fn receipts(&self, id: u64) -> io::Result<BTreeMap<[u8; 32], u64>> {
        let path = writer::receipts(&self.dir, id);
        if !path.try_exists()? {
            return Ok(BTreeMap::new());
        }
        minicbor::decode(&crate::parsed::checked(&path)?).map_err(io::Error::other)
    }

    pub fn record_receipt(
        &mut self,
        site: &str,
        file: ArchiveChunk,
        holder: EndpointId,
    ) -> io::Result<()> {
        if !self.written_here(site, file.id)? {
            return Ok(());
        }
        let mut receipts = self.receipts(file.id)?;
        let end = receipts.entry(*holder.as_bytes()).or_default();
        if *end >= file.end {
            return Ok(());
        }
        *end = file.end;
        let path = writer::receipts(&self.dir, file.id);
        let dir = path.parent().unwrap();
        make_dirs(dir)?;
        let tmp = dir.join("receipts.tmp");
        crate::parsed::write(&tmp, receipts)?;
        fs::rename(tmp, &path)?;
        sync_dir(dir)
    }

    pub fn confirmed_past(&self, file: ArchiveChunk, holders: &[EndpointId]) -> io::Result<bool> {
        self.confirmed_through(file.id, file.end + 1, holders)
    }

    pub fn confirmed_through(
        &self,
        id: u64,
        offset: u64,
        holders: &[EndpointId],
    ) -> io::Result<bool> {
        let receipts = self.receipts(id)?;
        Ok(holders.iter().any(|id| {
            receipts
                .get(id.as_bytes())
                .is_some_and(|&end| end >= offset)
        }))
    }

    pub fn written_here(&self, site: &str, id: u64) -> io::Result<bool> {
        if self.open_chunk(site).is_some_and(|f| f.id == id) {
            Ok(!self.following(site))
        } else {
            writer::written(&self.dir, id).try_exists()
        }
    }

    pub fn take_seal(&mut self, site: &str, file: ArchiveChunk) -> io::Result<u64> {
        let readers = self.publications.clone();
        let mut work = || self.replace_archive(site, file);
        match readers {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        }
    }

    fn replace_archive(&mut self, site: &str, file: ArchiveChunk) -> io::Result<u64> {
        if self.broken {
            return Err(io::Error::other("the store must be opened again"));
        }
        if self.historical_metadata(site)? {
            return Err(corrupt(
                "cannot replace an archive with historical crawl metadata".into(),
            ));
        }
        let open = self.open_chunk(site).filter(|f| f.id == file.id);
        let old = match open {
            Some(f) => f,
            None => self
                .sealed_chunks(site)?
                .into_iter()
                .find(|f| f.id == file.id)
                .ok_or_else(|| corrupt("unknown archive".into()))?,
        };
        if old.end < file.end {
            return Err(corrupt("missing archive suffix".into()));
        }
        let keep = !self.written_here(site, file.id)?;
        let (_, mut input) = writer::resolve(&self.dir, file.id)?;
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        if old.end != bytes.len() as u64
            || blake3::hash(&bytes).as_bytes() != &old.hash
            || blake3::hash(&bytes[..file.end as usize]).as_bytes() != &file.hash
        {
            return Err(corrupt("wrong takeover prefix".into()));
        }
        if old == file {
            if open.is_some() {
                self.seal_site(site)?;
            }
            return Ok(0);
        }
        let stage = self.dir.join("takeover.tmp");
        remove(&stage)?;
        let (before, after) = bytes.split_at(file.end as usize);
        let prefix = if before.is_empty() {
            None
        } else {
            Some(stage_file(&stage, site, file.id, before)?)
        };
        let extra = if keep {
            let id = self.free_archive_id(file.id)?;
            Some(stage_file(&stage, site, id, after)?)
        } else {
            None
        };
        let change = Change {
            site: site.into(),
            old: Commit {
                id: old.id,
                end: old.end,
                hash: old.hash,
            },
            prefix,
            extra,
        };
        change.offsets(&self.dir, &stage)?;
        let plan = stage.join("plan");
        crate::parsed::write(&plan, &change)?;
        if open.is_some() {
            self.seal_writer(old.id)?;
        }
        let result = (|| {
            fs::rename(plan, self.dir.join("takeover"))?;
            sync_dir(&self.dir)?;
            finish(&self.dir)?;
            let segment = Segment::from_key(site);
            self.segments
                .insert(segment.clone(), self.recover(&segment)?);
            self.replay_filter = None;
            self.tell();
            Ok(if keep { 0 } else { old.end - file.end })
        })();
        self.broken |= result.is_err();
        result
    }
}
