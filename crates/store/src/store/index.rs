use super::*;
use crate::{ArchiveFile, ReadView, writer};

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
        .join(Part::whole_site(&site).dir())
        .join("indexed");
    make_dirs(&dir)?;
    let tmp = dir.join("pending");
    crate::parsed::write(&tmp, file)?;
    fs::rename(tmp, dir.join(hash.to_hex().as_str()))?;
    sync_dir(&dir)?;
    remove(&writer::sealed(root, file.id, hash))?;
    remove(&writer::piece_dir(root, &site).join(format!("{}-{hash}", file.id)))?;
    remove(&writer::manifest(root, file.id))?;
    remove(&writer::written(root, file.id))?;
    remove(&writer::takeover(root, file.id))?;
    remove(&writer::receipts(root, file.id))?;
    remove(&dir.with_file_name(format!("through-{hash}")))?;
    remove(&pending)
}

impl Store {
    pub fn wake_rows(&self) {
        self.tell();
    }

    pub fn indexed(&self, site: &str) -> bool {
        self.part_dir(&Part::whole_site(site))
            .join(format!("parsed-v{}", owc_parse::PARSER_VERSION))
            .is_file()
    }

    pub fn known_inputs(&self, site: &str) -> io::Result<Vec<ArchiveFile>> {
        let mut files = self.sealed_archives(site)?;
        let dir = self.part_dir(&Part::whole_site(site)).join("indexed");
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
                    files.push(ArchiveFile {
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
        self.part_dir(&Part::whole_site(site))
            .join("transient")
            .is_file()
    }

    pub fn select_storage(&mut self, site: &str, archive: bool) -> io::Result<()> {
        self.require_captures(site)?;
        let dir = self.part_dir(&Part::whole_site(site));
        let marker = dir.join("transient");
        if archive {
            remove(&marker)?;
        } else if !marker.try_exists()?
            && self.open_archive(site).is_none()
            && self.sealed_archives(site)?.is_empty()
        {
            make_dirs(&dir)?;
            File::create(marker)?.sync_all()?;
            sync_dir(&dir)?;
        }
        Ok(())
    }

    pub fn retain_index(&mut self, site: &str, confirmed: &[ArchiveFile]) -> io::Result<()> {
        if self.transient(site)
            || self.open_archive(site).is_some()
            || self.sealed_archives(site)? != confirmed
            || self.historical_metadata(site)?
        {
            return Ok(());
        }
        let readers = self.publications.clone();
        let mut work = || {
            let part = Part::whole_site(site);
            let dir = self.part_dir(&part);
            let (view, read) = ReadView::open(&self.dir, part.clone(), None)?;
            if view.ready != view.committed {
                return Ok(());
            }
            read.check()?;
            self.finish_index(&part)?;
            for archive in archives_in(&dir)? {
                if archive.length.is_some() {
                    return Ok(());
                }
                let mut records = Records::open(&part, &archive, Bodies::All)?;
                let tmp = dir.join("input.tmp");
                let mut output = File::create(&tmp)?;
                while let Some(row) = records.read()? {
                    let mut meta =
                        crate::archive::Metadata::signed(row.record.encode(), row.signature);
                    meta.sequence = row.sequence;
                    meta.part = part.to_string();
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
        confirmed: impl Fn(&ArchiveFile) -> bool,
    ) -> io::Result<u64> {
        if self.broken || !self.transient(site) || !self.indexed(site) {
            return Ok(0);
        }
        let files = self.sealed_archives(site)?;
        if files.is_empty() {
            return Ok(0);
        }
        let (view, read) = ReadView::open(&self.dir, Part::whole_site(site), None)?;
        let dir = self.part_dir(&view.part);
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
        let part = Part::whole_site(site);
        let dir = self.dir.join("index/parsed").join(part.dir());
        let work = || {
            if dir.try_exists()? {
                fs::remove_dir_all(&dir)?;
                sync_dir(dir.parent().unwrap())?;
            }
            remove(
                &self
                    .part_dir(&part)
                    .join(format!("parsed-v{}", owc_parse::PARSER_VERSION)),
            )
        };
        match &self.publications {
            Some(readers) => readers.while_free(work).ok_or(io::ErrorKind::WouldBlock)?,
            None => work(),
        }
    }
}
