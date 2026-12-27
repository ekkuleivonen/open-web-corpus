use super::{Activity, Crawl, Reply, RunningPeer, store};
use crate::running_peer::protocol::{HANDSHAKE, MAX_METADATA, Place, TRANSFER, blocking, send};
use anyhow::{Result, ensure};
use iroh::{
    EndpointId,
    endpoint::{RecvStream, SendStream},
};
use serde::{Deserialize, Serialize};
use std::{io::ErrorKind, path::Path};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt, copy},
    time::timeout,
};

const DAMAGED: u8 = u8::MAX;

struct Snapshot {
    _connection: iroh_util::connection_pool::ConnectionRef,
    stream: RecvStream,
    size: u64,
    activity: Activity,
}

pub(in crate::running_peer) const SNAPSHOT: u8 = 2;

#[derive(Serialize, Deserialize)]
enum Transfer {
    Copy(String),
    Read(String, String),
}

async fn header(tx: &mut SendStream, version: &[u8], request: Transfer) -> Result<()> {
    let bytes = serde_json::to_vec(&request)?;
    ensure!(bytes.len() <= MAX_METADATA);
    tx.write_all(&[SNAPSHOT]).await?;
    tx.write_all(version).await?;
    tx.write_u32_le(bytes.len() as u32).await?;
    tx.write_all(&bytes).await?;
    Ok(())
}

async fn send_file(tx: &mut SendStream, file: File) -> Result<()> {
    let size = file.metadata().await?.len();
    ensure!((1..=store::MAX_SNAPSHOT).contains(&size));
    tx.write_u64_le(size).await?;
    ensure!(copy(&mut file.take(size), tx).await? == size);
    tx.finish()?;
    Ok(())
}

impl RunningPeer {
    async fn receive_file(&self, rx: &mut RecvStream, size: u64) -> Result<(Crawl, store::Staged)> {
        let staged = self.stage_dispatch(size).await?;
        let mut file = File::from_std(staged.file.reopen()?);
        ensure!(copy(&mut (&mut *rx).take(size), &mut file).await? == size);
        ensure!(rx.read_to_end(0).await?.is_empty());
        file.flush().await?;
        file.sync_all().await?;
        let network = self.fleets.own.binding.network_id;
        blocking(move || {
            let state = store::decode(staged.file.reopen()?, network)?;
            Ok((state, staged))
        })
        .await?
    }

    pub(in crate::running_peer) async fn serve_snapshot(
        &self,
        peer: EndpointId,
        rx: &mut RecvStream,
        tx: &mut SendStream,
    ) -> Result<()> {
        let request = timeout(HANDSHAKE, async {
            let version = self.requests.version();
            let mut prefix = vec![0; version.len()];
            rx.read_exact(&mut prefix).await?;
            ensure!(prefix == version, "peer on another version");
            let length = rx.read_u32_le().await? as usize;
            ensure!(length <= MAX_METADATA);
            let mut bytes = vec![0; length];
            rx.read_exact(&mut bytes).await?;
            anyhow::Ok(serde_json::from_slice::<Transfer>(&bytes)?)
        })
        .await??;
        self.settings.read()?;
        match request {
            Transfer::Copy(site) => {
                ensure!(
                    self.keep
                        .all_dispatchers(&site)
                        .contains(&self.endpoint.id())
                );
                let size = timeout(HANDSHAKE, rx.read_u64_le()).await??;
                let (state, staged) = timeout(TRANSFER, self.receive_file(rx, size)).await??;
                ensure!(state.crawl.site()? == site);
                #[cfg(test)]
                {
                    self.reached_gate.notify_one();
                    drop(self.reply_gate.lock().await);
                }
                let reply = self.accept_dispatch(peer, state, staged).await?;
                send(tx, &reply).await?;
            }
            Transfer::Read(site, name) => {
                ensure!(
                    self.keep
                        .all_dispatchers(&site)
                        .contains(&self.endpoint.id())
                );
                ensure!(timeout(HANDSHAKE, rx.read_to_end(0)).await??.is_empty());
                let path = store::path(&self.dir, &site, &name);
                if self.dispatch.damaged(&path) {
                    tx.write_u8(DAMAGED).await?;
                    tx.finish()?;
                } else {
                    match File::open(path).await {
                        Ok(file) => {
                            #[cfg(test)]
                            {
                                self.reached_gate.notify_one();
                                drop(self.reply_gate.lock().await);
                            }
                            let bytes = serde_json::to_vec(&self.dispatch.activity((site, name)))?;
                            ensure!(bytes.len() < usize::from(DAMAGED));
                            tx.write_u8(bytes.len().try_into()?).await?;
                            tx.write_all(&bytes).await?;
                            timeout(TRANSFER, send_file(tx, file)).await??;
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            tx.write_u8(0).await?;
                            tx.finish()?;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        timeout(TRANSFER, tx.stopped()).await??;
        Ok(())
    }

    pub(in crate::running_peer) async fn pass_dispatch(
        &self,
        site: &str,
        path: &Path,
        id: EndpointId,
    ) -> Result<Reply> {
        let (conn, mut tx, mut rx) = self
            .open_frontier(self.address(id).await, Place::Checkpoint)
            .await?;
        timeout(TRANSFER, async {
            header(
                &mut tx,
                self.requests.version(),
                Transfer::Copy(site.into()),
            )
            .await?;
            let file = File::open(path).await?;
            #[cfg(test)]
            {
                let size = file.metadata().await?.len();
                self.traffic.lock().unwrap().push((id, size as usize));
            }
            send_file(&mut tx, file).await?;
            Ok(serde_json::from_slice(
                &self
                    .wait_for_answer(&conn, &tx, HANDSHAKE * 2, rx.read_to_end(MAX_METADATA))
                    .await??,
            )?)
        })
        .await?
    }

    async fn snapshot_stream(
        &self,
        id: EndpointId,
        site: &str,
        name: &str,
    ) -> Result<Option<Snapshot>> {
        let (connection, mut tx, mut rx) = self
            .open_frontier(self.address(id).await, Place::Checkpoint)
            .await?;
        timeout(TRANSFER, async {
            header(
                &mut tx,
                self.requests.version(),
                Transfer::Read(site.into(), name.into()),
            )
            .await?;
            tx.finish()?;
            let length = self
                .wait_for_answer(&connection, &tx, HANDSHAKE, rx.read_u8())
                .await??;
            ensure!(length != DAMAGED, super::DamagedCheckpoint);
            if length == 0 {
                ensure!(rx.read_to_end(0).await?.is_empty());
                return Ok(None);
            }
            let mut bytes = vec![0; length.into()];
            timeout(HANDSHAKE, rx.read_exact(&mut bytes)).await??;
            let activity = serde_json::from_slice(&bytes)?;
            let size = timeout(HANDSHAKE, rx.read_u64_le()).await??;
            ensure!((1..=store::MAX_SNAPSHOT).contains(&size));
            Ok(Some(Snapshot {
                _connection: connection,
                stream: rx,
                size,
                activity,
            }))
        })
        .await?
    }

    pub(super) async fn read_snapshot(
        &self,
        id: EndpointId,
        site: &str,
        name: &str,
    ) -> Result<Option<(Crawl, store::Staged)>> {
        let Some(mut snapshot) = self.snapshot_stream(id, site, name).await? else {
            return Ok(None);
        };
        let (state, staged) = timeout(
            TRANSFER,
            self.receive_file(&mut snapshot.stream, snapshot.size),
        )
        .await??;
        ensure!(state.validate()? == site && state.crawl.name == name);
        Ok(Some((state, staged)))
    }

    pub(super) async fn read_progress(
        &self,
        id: EndpointId,
        site: &str,
        name: &str,
    ) -> Result<Option<(Crawl, Activity)>> {
        let Some(mut snapshot) = self.snapshot_stream(id, site, name).await? else {
            return Ok(None);
        };
        let bytes = timeout(
            TRANSFER,
            snapshot.stream.read_to_end(snapshot.size as usize),
        )
        .await??;
        ensure!(bytes.len() as u64 == snapshot.size);
        let network = self.fleets.own.binding.network_id;
        let state =
            blocking(move || store::verify(serde_json::from_slice(&bytes)?, network)).await??;
        ensure!(state.validate()? == site && state.crawl.name == name);
        Ok(Some((state, snapshot.activity)))
    }
}
