use super::*;

impl Keep {
    pub(super) async fn grow(&self, peer: &RunningPeer) {
        loop {
            for key in self.announcements.grow.next().await {
                if let Err(error) = peer.begin_next_segment(&key).await {
                    tracing::warn!(%key, error = format!("{error:#}"), "cannot begin the next segment");
                }
            }
        }
    }
}

impl RunningPeer {
    pub(in crate::running_peer) async fn begin_next_segment(&self, key: &str) -> Result<()> {
        if !self.keep.archivers(key).contains(&self.endpoint.id()) {
            return Ok(());
        }
        let writer = self.archive_writer()?;
        let own = self.endpoint.id();
        let alone = self.keep.try_now(Job::Archive, key, Purpose::Handover).0 == [own];
        let full = writer.with_store(|s| {
            let target = self.policy.segment_archive_bytes.get();
            Ok::<_, io::Error>(s.sealed_chunk_bytes(key)? >= target || (alone && s.refuses(key)))
        })?;
        let (site, number) = split_segment_key(key).context("invalid segment")?;
        let count = number + 1 + u32::from(full);
        if count > 1 && self.segment_count(site).await? < count {
            self.raise_segment_count(key, count).await?;
        }
        Ok(())
    }
}
