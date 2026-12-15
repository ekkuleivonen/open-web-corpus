use std::time::Duration;

use anyhow::{Result, ensure};
use iroh::{
    EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use super::{Replication, Segment, Servers, Statement, Statements};

pub(crate) const ALPN: &[u8] = b"owc/archive/2";
pub(super) const MAX_METADATA: usize = 512 << 10;
pub(super) const HANDSHAKE: Duration = Duration::from_secs(5);
pub(super) const TRANSFER: Duration = Duration::from_secs(3600);

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Routes,
    ParsedV1(Box<super::parsed::Operation>),
    PinViews(Vec<(super::Hash, super::Hash)>),
    SqlV1(super::sql::Job),
    FindArchive(u64),
    Capture(usize, usize),
    LiveV2(usize, usize, super::capture::Live),
    ForwardV1(usize, usize, super::capture::Live, iroh::EndpointId),
    Confirm(String, [u8; 32]),
    ConfirmForV1(String, [u8; 32], iroh::EndpointId, iroh::Signature),
    RecommendV1(String),
    CrawlV1(String),
    Index(Segment, Statements),
    AnnounceRecord(Box<super::records::Notice>),
    ListRecords(super::records::List),
    CheckCrawls(Option<String>, Vec<super::parsed::Assignment>),
    ReadMembers(String, super::Hash, u64, u64),
    CheckRecord(Box<super::records::Signed>),
    KeepRecord(Box<super::records::Signed>, Statements),
    Check(Segment),
    CheckPart(super::parsed::PartKey),
    RefreshPart(super::Hash, u64, super::Hash),
    KeepPart(super::parsed::PartKey, Statements),
    Keep(Segment, u64, Statements, Servers),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Routes(Servers),
    ParsedHeads {
        claims: Vec<super::parsed::Claim>,
        #[serde(default)]
        expired: Vec<super::parsed::Claim>,
        damaged: bool,
        limited: bool,
    },
    Records(Vec<super::records::Notice>, bool),
    CrawlCoverage(super::Hash, Option<u64>),
    Members(Vec<super::Hash>),
    NewerRecord(Box<super::records::Signed>),
    Stale,
    Outcomes(Vec<super::parsed::Outcome>),
    Writers(Vec<Option<iroh::EndpointId>>),
    Staged {
        fresh: bool,
    },
    Superseded(Box<super::parsed::Head>),
    Checked(Vec<super::parsed::Availability>),
    ParsedPage(super::parsed::Page),
    Published,
    Index(EndpointAddr, Statements),
    State(Statement),
    Replacement(super::parsed::PartKey, Statement),
    Candidate(EndpointAddr),
    Recommendations(Vec<super::recommend::Suggestion>),
    Ready,
    Saved([u8; 32]),
    Accepted([u8; 32]),
    Missing,
    Busy,
    Refused,
}

pub(super) async fn send(stream: &mut SendStream, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_METADATA);
    stream.write_all(&bytes).await?;
    stream.finish()?;
    Ok(())
}

impl Replication {
    async fn authenticate(
        &self,
        conn: &Connection,
        out: &mut SendStream,
        input: &mut RecvStream,
        dialling: bool,
    ) -> Result<()> {
        ensure!(!self.fleets.removed(conn.remote_id()), "removed peer ID");
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, ALPN, b"network membership")
            .map_err(|_| anyhow::anyhow!("missing session binding"))?;
        let proof = |client: bool| {
            let mut mac = blake3::Hasher::new_keyed(&self.secret);
            mac.update(&binding).update(&[u8::from(client)]).finalize()
        };
        out.write_all(proof(dialling).as_bytes()).await?;
        let mut bytes = [0; 32];
        input.read_exact(&mut bytes).await?;
        ensure!(
            proof(!dialling) == blake3::Hash::from(bytes),
            "not a member of this network"
        );
        let own = serde_json::to_vec(&self.fleets.own)?;
        out.write_all(&(own.len() as u16).to_be_bytes()).await?;
        out.write_all(&own).await?;
        let mut len = [0; 2];
        input.read_exact(&mut len).await?;
        let len = usize::from(u16::from_be_bytes(len));
        ensure!(len <= 1024, "oversized fleet binding");
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes).await?;
        self.fleets
            .admit(conn.remote_id(), serde_json::from_slice(&bytes)?)?;
        if conn.remote_id() != self.endpoint.id() {
            self.shared()?;
        }
        Ok(())
    }

    pub(super) async fn begin(
        &self,
        peer: EndpointAddr,
        request: &Request,
    ) -> Result<(Connection, RecvStream)> {
        timeout(HANDSHAKE, async {
            ensure!(!self.fleets.removed(peer.id), "removed peer ID");
            let conn = self.endpoint.connect(peer, ALPN).await?;
            let (mut tx, mut rx) = conn.open_bi().await?;
            self.authenticate(&conn, &mut tx, &mut rx, true).await?;
            send(&mut tx, request).await?;
            Ok((conn, rx))
        })
        .await?
    }

    pub(super) async fn ask(&self, peer: EndpointAddr, request: Request) -> Result<Reply> {
        let mut remaining = MAX_METADATA;
        self.ask_bounded(peer, request, &mut remaining).await
    }

    pub(super) async fn ask_bounded(
        &self,
        peer: EndpointAddr,
        request: Request,
        remaining: &mut usize,
    ) -> Result<Reply> {
        Ok(self.ask_connected(peer, request, remaining).await?.0)
    }

    pub(super) async fn ask_connected(
        &self,
        peer: EndpointAddr,
        request: Request,
        remaining: &mut usize,
    ) -> Result<(Reply, Connection)> {
        let id = peer.id;
        ensure!(
            matches!(request, Request::Confirm(..) | Request::ConfirmForV1(..))
                || !self.unreachable.lock().unwrap().contains(&id),
            "peer unreachable this round"
        );
        let (conn, mut rx) = self.begin(peer, &request).await.inspect_err(|_| {
            if !matches!(request, Request::RecommendV1(..)) {
                self.unreachable.lock().unwrap().insert(id);
            }
        })?;
        let read = rx.read_to_end(MAX_METADATA.min(*remaining));
        tokio::pin!(read);
        let bytes = if matches!(
            request,
            Request::Keep(..) | Request::KeepPart(..) | Request::KeepRecord(..)
        ) {
            let serving = async {
                match &request {
                    Request::KeepRecord(signed, ..) => self.provide_record(&conn, signed).await,
                    Request::Keep(segment, ..) => self.provide(&conn, *segment).await,
                    Request::KeepPart(key, ..) => self.provide_part(&conn, *key).await,
                    _ => unreachable!(),
                }
            };
            tokio::select! {
                result = timeout(TRANSFER, serving) => {
                    result??;
                    timeout(TRANSFER, read).await??
                },
                bytes = &mut read => bytes?,
            }
        } else {
            let wait = if matches!(request, Request::Confirm(..) | Request::ConfirmForV1(..)) {
                super::capture::CAPTURE
            } else if matches!(request, Request::CheckCrawls(..)) {
                Duration::from_secs(120)
            } else {
                HANDSHAKE
            };
            timeout(wait, read).await?.inspect_err(|error| {
                if matches!(error, iroh::endpoint::ReadToEndError::TooLong) {
                    *remaining = 0;
                }
            })?
        };
        *remaining -= bytes.len();
        #[cfg(test)]
        if matches!(request, Request::RecommendV1(..)) {
            &self.lookups
        } else {
            &self.traffic
        }
        .lock()
        .unwrap()
        .push((id, serde_json::to_vec(&request)?.len() + bytes.len()));
        Ok((serde_json::from_slice(&bytes)?, conn))
    }

    async fn respond(&self, conn: Connection) -> Result<()> {
        let (mut tx, request, size) = timeout(HANDSHAKE, async {
            let (mut tx, mut rx) = conn.accept_bi().await?;
            self.authenticate(&conn, &mut tx, &mut rx, false).await?;
            let bytes = rx.read_to_end(MAX_METADATA).await?;
            let request = serde_json::from_slice(&bytes)?;
            Ok::<_, anyhow::Error>((tx, request, bytes.len()))
        })
        .await??;
        #[cfg(test)]
        let head = matches!(&request, Request::ParsedV1(op) if matches!(**op, super::parsed::Operation::Put(super::parsed::Update::Head(_))));
        let reply = match request {
            Request::PinViews(views) => return self.hold_views(conn, tx, views, size).await,
            Request::SqlV1(job) => return self.serve_sql(conn, tx, job, size).await,
            Request::FindArchive(bytes) => {
                if self.admits(super::ARCHIVE, bytes) {
                    Reply::Candidate(self.endpoint.addr())
                } else if let Some(id) = self.preferred(conn.remote_id(), bytes) {
                    Reply::Candidate(self.address(id).await)
                } else {
                    Reply::Refused
                }
            }
            Request::Capture(record, body) => {
                self.receive_capture(&conn, &mut tx, record, body, None, None)
                    .await?
            }
            Request::LiveV2(record, body, live) => {
                self.receive_capture(&conn, &mut tx, record, body, Some(live), None)
                    .await?
            }
            Request::ForwardV1(record, body, job, signer) => {
                self.receive_capture(&conn, &mut tx, record, body, Some(job), Some(signer))
                    .await?
            }
            Request::RecommendV1(role) => self.recommend(conn.remote_id(), &role).await,
            Request::CrawlV1(site) => return self.help(&conn, &mut tx, site).await,
            Request::ConfirmForV1(site, id, fetcher, permission) => {
                self.check_for(conn.remote_id(), site, id, fetcher, permission)
                    .await?
            }
            Request::Confirm(site, id) => self.confirm(conn.remote_id(), site, id).await?,
            Request::ParsedV1(op) => self
                .parsed_request(conn.remote_id(), *op)
                .await
                .unwrap_or(Reply::Refused),
            Request::Routes => Reply::Routes(self.roots()),
            Request::Index(segment, statements) => match self.index(segment, statements) {
                Ok(found) => Reply::Index(self.endpoint.addr(), found),
                Err(_) => Reply::Refused,
            },
            Request::CheckPart(key) => self.check_part(key).await,
            Request::RefreshPart(source, generation, lower) => {
                match self.replacement(source, generation, lower)? {
                    Some(key) => match self.check_part(key).await {
                        Reply::State(receipt) if receipt.stored => Reply::Replacement(key, receipt),
                        other => other,
                    },
                    None => Reply::Missing,
                }
            }
            Request::KeepPart(key, statements) => {
                ensure!(statements.get(&conn.remote_id()).is_some_and(|s| s.stored));
                self.verify(key, &statements)?;
                match timeout(TRANSFER, self.receive_part(&conn, key, statements, None)).await? {
                    Ok(reply) => reply,
                    Err(error) => {
                        eprintln!("owc: refusing parsed part: {error:#}");
                        Reply::Refused
                    }
                }
            }
            Request::CheckCrawls(site, work) => self
                .record_scope(site, work, None)
                .await
                .unwrap_or(Reply::Refused),
            Request::ListRecords(query) => self.serve_records(&query).unwrap_or(Reply::Refused),
            Request::ReadMembers(crawl, digest, through, from) => self
                .read_members(&crawl, digest, through, from)
                .unwrap_or(Reply::Refused),
            Request::AnnounceRecord(n) => self
                .announce(conn.remote_id(), *n)
                .await
                .unwrap_or(Reply::Refused),
            Request::CheckRecord(signed) => {
                self.check_record(&signed).await.unwrap_or(Reply::Refused)
            }
            Request::KeepRecord(signed, statements) => {
                timeout(TRANSFER, self.receive_record(&conn, *signed, statements))
                    .await?
                    .unwrap_or(Reply::Refused)
            }
            Request::Check(segment) => {
                let stored = self.local(segment).await.is_ok();
                Reply::State(self.statement(segment, stored))
            }
            Request::Keep(segment, size, statements, servers) => {
                ensure!(
                    servers.len() <= super::INDEX_COPIES
                        && servers.iter().all(|(id, addr)| *id == addr.id)
                );
                ensure!(statements.get(&conn.remote_id()).is_some_and(|s| s.stored));
                self.verify(segment, &statements)?;
                if self.local(segment).await.is_ok() {
                    Reply::State(self.statement(segment, true))
                } else {
                    match timeout(
                        TRANSFER,
                        self.receive(conn.clone(), segment, size, statements, servers),
                    )
                    .await?
                    {
                        Ok(()) => Reply::State(self.statement(segment, true)),
                        Err(_) => Reply::Refused,
                    }
                }
            }
        };
        #[cfg(test)]
        let reply = match reply {
            Reply::Outcomes(mut statuses)
                if self.short_reply.swap(false, super::Ordering::Relaxed) =>
            {
                statuses.pop();
                Reply::Outcomes(statuses)
            }
            reply => reply,
        };
        #[cfg(test)]
        if (head
            || matches!(
                reply,
                Reply::Accepted(_) | Reply::State(_) | Reply::Saved(_)
            ))
            && self.lose_acceptance.swap(false, super::Ordering::Relaxed)
        {
            conn.close(1u8.into(), b"lost acceptance");
            return Ok(());
        }
        #[cfg(test)]
        if matches!(
            reply,
            Reply::ParsedHeads { .. } | Reply::Accepted(_) | Reply::Recommendations(_)
        ) {
            self.reached_gate.notify_one();
            drop(self.reply_gate.lock().await);
        }
        send(&mut tx, &reply).await?;
        timeout(HANDSHAKE, tx.stopped()).await??;
        if let Reply::Replacement(key, _) = reply {
            tokio::select! {
                result = timeout(TRANSFER, self.provide_part(&conn, key)) => result??,
                _ = conn.closed() => (),
            }
        }
        Ok(())
    }
}

impl ProtocolHandler for Replication {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.respond(connection)
            .await
            .map_err(|e| AcceptError::from_boxed(e.into_boxed_dyn_error()))
    }

    async fn shutdown(&self) {
        if let Some(cache) = self.cache.get() {
            let _ = cache.shutdown().await;
        }
    }
}
