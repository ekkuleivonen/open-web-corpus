use super::*;
use futures::TryStreamExt;

impl RunningPeer {
    pub(crate) async fn seal_followed_due(&self) -> io::Result<()> {
        let store = self.archive_writer().map_err(io::Error::other)?;
        let due = store.with_store(|s| s.followed_due());
        stream::iter(due)
            .map(Ok)
            .try_for_each_concurrent(8, |(site, file)| async move {
                let board = self.keep.board();
                let own = self.endpoint.id();
                let ranks = if holders(&board, &site).contains(&own) {
                    holders(&board, &site)
                } else {
                    board.active_archivers(&site, own)
                };
                let ready = || {
                    let view = self.network_view();
                    !view.catching_up && (ranks.len() > 1 || view.last_board_match.is_some())
                };
                if !ready() {
                    return Ok(());
                }
                let mut takeover = ranks.contains(&own);
                let [_, earlier] = board.full_repair_order(Job::Archive, &site, own);
                for id in earlier {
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
                    let current_ranks = if holders(&current, &site).contains(&own) {
                        holders(&current, &site)
                    } else {
                        current.active_archivers(&site, own)
                    };
                    if current_ranks != ranks {
                        return Ok(());
                    }
                    store.with_store(|s| {
                        if s.open_chunk(&site) == Some(file) && s.following(&site) {
                            let sealed = if takeover {
                                s.seal_site(&site)
                            } else {
                                s.seal_followed(&site, file).map(drop)
                            };
                            if sealed.is_err() && s.paused(&site).is_some() {
                                return Ok(());
                            }
                            sealed?;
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
        file: ArchiveChunk,
        kept: bool,
    ) -> Result<()> {
        if !kept {
            return Ok(());
        }
        let own = self.endpoint.id();
        let view = self.keep.view.subscribe();
        let store = self.archive_writer()?;
        let name = site.to_owned();
        let receipts = self
            .keep
            .segments
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_default()
            .receipts
            .clone();
        blocking(move || {
            let board = view.borrow();
            if downstream(&board.all_archivers(&name), own, holder) {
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
        old: ArchiveChunk,
        file: ArchiveChunk,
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
        Ok(blocking(move || {
            let _permit = permit;
            let _space = space;
            let taken = free_space(&store, &used, || {
                let board = view.borrow();
                let ranks = board.all_archivers(&name);
                if !board.archives_for(&name, own) || !board.archives_for(&name, peer) {
                    return Err(io::Error::other("archive holders changed"));
                }
                store.with_store(|s| {
                    let current = s.open_chunk(&name).filter(|f| f.id == file.id).or(s
                        .sealed_chunks(&name)?
                        .into_iter()
                        .find(|f| f.id == file.id));
                    if current == Some(file) && s.open_chunk(&name) != current {
                        return Ok(Some(0));
                    }
                    if current != Some(old) {
                        return Err(io::Error::other("archive changed before takeover"));
                    }
                    if s.written_here(&name, file.id)? {
                        if s.confirmed_past(file, &ranks)? {
                            return Ok(None);
                        }
                    } else if !downstream(&ranks, peer, own) {
                        return Ok(None);
                    }
                    s.take_seal(&name, file).map(|()| Some(0))
                })
            })?;
            if taken.is_some() {
                announcements.committed(&name, false);
            }
            Ok::<_, io::Error>(taken.is_some())
        })
        .await??)
    }
}
