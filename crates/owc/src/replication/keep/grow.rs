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
        let archivers = self.keep.archivers(key);
        let bytes = self
            .archive_writer()?
            .with_store(|s| s.archive_bytes(key))?;
        if archivers.len() < 2
            || !archivers.contains(&self.endpoint.id())
            || bytes < self.policy.segment_archive_bytes.get()
        {
            return Ok(());
        }
        let (site, number) = split_segment_key(key).context("invalid segment")?;
        if self.segment_count(site).await? == number + 1 {
            self.raise_segment_count(key, number + 2).await?;
        }
        Ok(())
    }
}
