use super::*;
use futures::TryStreamExt;

impl Replication {
    pub(crate) async fn seal_followed_due(&self) -> io::Result<()> {
        let store = self.archive_writer().map_err(io::Error::other)?;
        let due = store.with_store(|s| s.followed_due());
        stream::iter(due)
            .map(Ok)
            .try_for_each_concurrent(8, |(site, file)| async move {
                let ranks = self.keep.holders(&site);
                let mut takeover =
                    ranks.contains(&self.endpoint.id()) && !self.network_view().catching_up;
                for id in ranks {
                    if id == self.endpoint.id() {
                        break;
                    }
                    if self.follow(&site, id, true).await.is_ok() {
                        takeover = false;
                        break;
                    }
                }
                let store = self.archive_writer().map_err(io::Error::other)?;
                let announcements = self.keep.announcements.clone();
                blocking(move || {
                    store.with_store(|s| {
                        if s.open_archive(&site) == Some(file) && s.following(&site) {
                            if takeover {
                                s.seal_site(&site)?;
                            } else {
                                s.seal_followed(&site, file)?;
                            }
                            announcements.committed(&site, false);
                        }
                        Ok(())
                    })
                })
                .await
                .map_err(io::Error::other)?
            })
            .await
    }

    pub(super) async fn take_seal(
        &self,
        site: &str,
        peer: EndpointId,
        old: ArchiveFile,
        file: ArchiveFile,
    ) -> Result<()> {
        ensure!(old.id == file.id && old.end <= MAX_FILE && file.end <= old.end);
        let store = self.archive_writer()?;
        let view = self.keep.view.subscribe();
        let own = self.endpoint.id();
        let name = site.to_owned();
        let announcements = self.keep.announcements.clone();
        let used = self.used.clone();
        let permit = self
            .live_bytes
            .clone()
            .acquire_many_owned(old.end.min(super::super::LIVE_BYTES as u64) as u32)
            .await?;
        let space = self.reserve(old.end + owc_store::fingerprint::INPUT_BYTES)?;
        ensure!(space.fits_capture(&self.dir));
        blocking(move || {
            let _permit = permit;
            let _space = space;
            loop {
                store.readers().wait_until_free();
                let board = view.borrow();
                let ranks = holders(&board, &name);
                ensure!(ranks.contains(&own) && ranks.contains(&peer));
                let result = store.with_store(|s| -> Result<_> {
                    let current = s.open_archive(&name).filter(|f| f.id == file.id).or(s
                        .sealed_archives(&name)?
                        .into_iter()
                        .find(|f| f.id == file.id));
                    if current == Some(file) && s.open_archive(&name) != current {
                        return Ok(Ok(0));
                    }
                    ensure!(current == Some(old));
                    ensure!(downstream(&ranks, peer, own) || s.written_here(&name, file.id)?);
                    Ok(s.take_seal(&name, file))
                })?;
                match result {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    result => {
                        let freed = result?;
                        used.update(
                            super::super::Ordering::Relaxed,
                            super::super::Ordering::Relaxed,
                            |n| n.saturating_sub(freed),
                        );
                        announcements.committed(&name, false);
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            }
        })
        .await??;
        Ok(())
    }
}
