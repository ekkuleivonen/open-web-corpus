use super::*;
use futures::TryStreamExt;

impl Replication {
    pub(crate) async fn seal_followed_due(&self) -> io::Result<()> {
        let store = self.archive_writer().map_err(io::Error::other)?;
        let due = store.with_store(|s| s.followed_due());
        stream::iter(due)
            .map(Ok)
            .try_for_each_concurrent(8, |(site, file)| async move {
                let ranks = self.keep.archive_holders(&site);
                let ready = || {
                    let view = self.network_view();
                    !view.catching_up && (ranks.len() > 1 || view.last_board_match.is_some())
                };
                if !ready() {
                    return Ok(());
                }
                let mut takeover = ranks.contains(&self.endpoint.id());
                for &id in &ranks {
                    if id == self.endpoint.id() {
                        break;
                    }
                    if self.follow(&site, id, true).await.is_ok() {
                        takeover = false;
                        break;
                    }
                }
                if !ready() {
                    return Ok(());
                }
                let board = self.keep.view.subscribe();
                let store = self.archive_writer().map_err(io::Error::other)?;
                let announcements = self.keep.announcements.clone();
                blocking(move || {
                    let current = board.borrow();
                    if holders(&current, &site) != ranks {
                        return Ok(());
                    }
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

    pub(super) async fn saved(
        &self,
        site: &str,
        holder: EndpointId,
        file: ArchiveFile,
    ) -> Result<()> {
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let store = self.archive_writer()?;
        let name = site.to_owned();
        let receipts = self
            .keep
            .pieces
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_default()
            .receipts
            .clone();
        blocking(move || {
            let board = view.borrow();
            if downstream(&holders(&board, &name), own, holder) {
                store.with_store(|s| s.record_receipt(&name, file, holder))?;
                receipts.send_modify(|r| {
                    r.insert(holder, file);
                });
            }
            Ok::<_, io::Error>(())
        })
        .await??;
        Ok(())
    }

    pub(super) async fn take_seal(
        &self,
        site: &str,
        peer: EndpointId,
        old: ArchiveFile,
        file: ArchiveFile,
    ) -> Result<bool> {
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
        ensure!(space.fits_capture(&self.settings));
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
                        return Ok(Some(Ok(0)));
                    }
                    ensure!(current == Some(old));
                    if s.written_here(&name, file.id)? {
                        if s.confirmed_past(file, &ranks)? {
                            return Ok(None);
                        }
                    } else if !downstream(&ranks, peer, own) {
                        return Ok(None);
                    }
                    Ok(Some(s.take_seal(&name, file)))
                })?;
                match result {
                    None => return Ok(false),
                    Some(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Some(result) => {
                        let freed = result?;
                        used.update(
                            super::super::Ordering::Relaxed,
                            super::super::Ordering::Relaxed,
                            |n| n.saturating_sub(freed),
                        );
                        announcements.committed(&name, false);
                        return Ok::<_, anyhow::Error>(true);
                    }
                }
            }
        })
        .await?
    }
}
