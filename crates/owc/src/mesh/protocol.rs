use anyhow::{Result, ensure};
use iroh::EndpointId;
use iroh::endpoint::{RecvStream, SendStream};
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Encode};

pub const ALPN: &[u8] = b"owc/boring/1";
pub const MAX_REQ_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_RESP_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_GOSSIP_BYTES: usize = 400;
const CRAWL_OPEN_DOMAIN: &str = "owc:crawl-open:v1";

pub fn crawl_open_signing_bytes(
    network_id: [u8; 32],
    crawl_id: &str,
    coordinator: EndpointId,
) -> Vec<u8> {
    minicbor::to_vec((
        CRAWL_OPEN_DOMAIN,
        ByteArray::from(network_id),
        crawl_id,
        ByteArray::from(*coordinator.as_bytes()),
    ))
    .expect("encoding crawl-open payload cannot fail")
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct UrlOutcome {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub ok: bool,
    #[n(2)]
    pub http_status: Option<u16>,
    #[n(3)]
    pub flag: Option<String>,
    #[n(4)]
    pub discovered_links: Vec<String>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub enum RpcRequest {
    #[n(0)]
    CatalogSummary {
        #[n(0)]
        hash: ByteArray<32>,
        #[n(1)]
        fleet_hash: ByteArray<32>,
    },
    #[n(1)]
    HasBlob {
        #[n(0)]
        pack_id: ByteArray<32>,
    },
    #[n(2)]
    CrawlLease {
        #[n(0)]
        crawl_id: String,
        #[n(1)]
        max_urls: u32,
    },
    #[n(3)]
    CrawlComplete {
        #[n(0)]
        crawl_id: String,
        #[n(1)]
        outcomes: Vec<UrlOutcome>,
    },
    #[n(4)]
    QueryRunSql {
        #[n(0)]
        pack_ids: Vec<ByteArray<32>>,
        #[n(1)]
        sql: String,
    },
    #[n(5)]
    QueryScanTable {
        #[n(0)]
        table: u8,
        #[n(1)]
        pack_ids: Vec<ByteArray<32>>,
        #[n(2)]
        projection: Option<Vec<u32>>,
        #[n(3)]
        filter_sql: Option<String>,
        #[n(4)]
        limit: Option<u64>,
    },
}

#[derive(Clone, Debug, Default, Encode, Decode)]
pub struct CatalogDelta {
    #[n(0)]
    pub manifests: Vec<ByteVec>,
    #[n(1)]
    pub peers: Vec<ByteVec>,
    #[n(2)]
    pub peer_addrs: Vec<(ByteArray<32>, Vec<String>)>,
    #[n(3)]
    pub fleet_updates: Vec<ByteVec>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub struct CatalogExchange {
    #[n(0)]
    pub delta: CatalogDelta,
    #[n(1)]
    pub want_packs: Vec<ByteArray<32>>,
    #[n(2)]
    pub want_peers: Vec<ByteArray<32>>,
    #[n(3)]
    pub want_fleets: Vec<ByteArray<32>>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub enum QueryRpcError {
    #[n(0)]
    Sql(#[n(0)] String),
    #[n(1)]
    Unavailable(#[n(0)] String),
}

#[derive(Clone, Debug, Encode, Decode)]
pub enum RpcReply {
    #[n(0)]
    CatalogMatch,
    #[n(1)]
    CatalogNeedDiff {
        #[n(0)]
        pack_ids: Vec<ByteArray<32>>,
        #[n(1)]
        peer_seqs: Vec<(ByteArray<32>, u64)>,
        #[n(2)]
        fleet_peers: Vec<(ByteArray<32>, bool)>,
    },
    #[n(2)]
    CatalogDelta(#[n(0)] CatalogDelta),
    #[n(3)]
    HasBlobReply {
        #[n(0)]
        has: bool,
    },
    #[n(4)]
    CrawlLeaseReply {
        #[n(0)]
        urls: Vec<String>,
        #[n(1)]
        pattern: String,
        #[n(2)]
        done: bool,
    },
    #[n(5)]
    CrawlCompleteAck {
        #[n(0)]
        done: bool,
    },
    #[n(6)]
    QueryIpcReply(#[n(0)] Result<ByteVec, QueryRpcError>),
}

#[derive(Clone, Debug, Encode, Decode)]
pub enum GossipMsg {
    #[n(0)]
    Pack(#[n(0)] ByteVec),
    #[n(1)]
    Peer {
        #[n(0)]
        record: ByteVec,
        #[n(1)]
        addrs: Vec<String>,
    },
    #[n(2)]
    CrawlOpen {
        #[n(0)]
        crawl_id: String,
        #[n(1)]
        coordinator: ByteArray<32>,
        #[n(2)]
        signature: ByteArray<64>,
    },
    #[n(3)]
    Fleet(#[n(0)] ByteVec),
}

impl GossipMsg {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = minicbor::to_vec(self)?;
        ensure!(bytes.len() <= MAX_GOSSIP_BYTES, "gossip message too large");
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_GOSSIP_BYTES, "gossip message too large");
        Ok(minicbor::decode(bytes)?)
    }
}

pub async fn write_msg<T: Encode<()>>(send: &mut SendStream, msg: &T, max: usize) -> Result<()> {
    let bytes = minicbor::to_vec(msg)?;
    ensure!(bytes.len() <= max, "outgoing RPC frame exceeds limit");
    send.write_all(&u32::try_from(bytes.len())?.to_be_bytes())
        .await?;
    send.write_all(&bytes).await?;
    Ok(())
}

pub async fn read_msg<T: for<'b> Decode<'b, ()>>(recv: &mut RecvStream, max: usize) -> Result<T> {
    let mut header = [0u8; 4];
    recv.read_exact(&mut header).await?;
    let len = u32::from_be_bytes(header) as usize;
    ensure!(len > 0 && len <= max, "invalid RPC frame size");
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(minicbor::decode(&buf)?)
}
