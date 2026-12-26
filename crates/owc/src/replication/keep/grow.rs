use super::*;

impl Keep {
    pub(super) async fn grow(&self, peer: &Replication) {
        loop {
            for key in self.announcements.grow.next().await {
                if let Err(error) = peer.begin_next_segment(&key).await {
                    tracing::warn!(%key, error = format!("{error:#}"), "cannot begin the next segment");
                }
            }
        }
    }
}

impl Replication {
    pub(in crate::replication) async fn begin_next_segment(&self, key: &str) -> Result<()> {
        if !self.keep.archivers(key).contains(&self.endpoint.id()) {
            return Ok(());
        }
        let writer = self.archive_writer()?;
        let bytes = writer.with_store(|s| s.sealed_chunk_bytes(key))?;
        let full = bytes >= self.policy.segment_archive_bytes.get();
        let (site, number) = split_segment_key(key).context("invalid segment")?;
        let count = number + 1 + u32::from(full);
        if count > 1 && self.segment_count(site).await? < count {
            self.raise_segment_count(key, count).await?;
        }
        Ok(())
    }
}
