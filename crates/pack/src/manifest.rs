use std::io;

use iroh_base::{EndpointId, SecretKey, Signature};
use iroh_blobs::Hash;
use minicbor::bytes::{ByteArray, ByteSlice};

const PACK_MANIFEST_DOMAIN: &[u8] = b"owc:pack-manifest:v1";
const PEER_RECORD_DOMAIN: &[u8] = b"owc:peer-record:v1";
pub const MAX_PACK_BLOB_BYTES: u64 = 64 << 20;

pub fn pack_tag(pack_id: Hash) -> Vec<u8> {
    format!("owc:pack:{}", pack_id.to_hex()).into_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackManifest {
    pub pack_id: Hash,
    pub author: EndpointId,
    pub site: String,
    pub created_at: u64,
    pub min_ts: u64,
    pub max_ts: u64,
    pub capture_count: u32,
    pub byte_size: u64,
    pub signature: Signature,
}

type PackWire = (
    ByteArray<32>,
    ByteArray<32>,
    String,
    u64,
    u64,
    u64,
    u32,
    u64,
    ByteArray<64>,
);

impl PackManifest {
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        key: &SecretKey,
        network_id: [u8; 32],
        pack_id: Hash,
        site: String,
        created_at: u64,
        min_ts: u64,
        max_ts: u64,
        capture_count: u32,
        byte_size: u64,
    ) -> Self {
        let mut manifest = Self {
            pack_id,
            author: key.public(),
            site,
            created_at,
            min_ts,
            max_ts,
            capture_count,
            byte_size,
            signature: Signature::from_bytes(&[0; 64]),
        };
        manifest.signature = key.sign(&manifest.signing_bytes(network_id));
        manifest
    }

    pub fn verify(&self, network_id: [u8; 32]) -> io::Result<()> {
        self.author
            .verify(&self.signing_bytes(network_id), &self.signature)
            .map_err(|_| invalid("invalid pack manifest signature"))
    }

    pub fn encode(&self) -> Vec<u8> {
        let wire: PackWire = (
            (*self.pack_id.as_bytes()).into(),
            (*self.author.as_bytes()).into(),
            self.site.clone(),
            self.created_at,
            self.min_ts,
            self.max_ts,
            self.capture_count,
            self.byte_size,
            self.signature.to_bytes().into(),
        );
        minicbor::to_vec(&wire).expect("encoding pack manifest cannot fail")
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (pack_id, author, site, created_at, min_ts, max_ts, capture_count, byte_size, sig): PackWire =
            decode_canonical(bytes)?;
        let author = EndpointId::from_bytes(&author).map_err(invalid)?;
        Ok(Self {
            pack_id: Hash::from_bytes(*pack_id),
            author,
            site,
            created_at,
            min_ts,
            max_ts,
            capture_count,
            byte_size,
            signature: Signature::from_bytes(&sig),
        })
    }

    fn signing_bytes(&self, network_id: [u8; 32]) -> Vec<u8> {
        let body = minicbor::to_vec((
            <&ByteSlice>::from(network_id.as_slice()),
            <&ByteSlice>::from(self.pack_id.as_bytes().as_slice()),
            <&ByteSlice>::from(self.author.as_bytes().as_slice()),
            self.site.as_str(),
            self.created_at,
            self.min_ts,
            self.max_ts,
            self.capture_count,
            self.byte_size,
        ))
        .expect("encoding signing payload cannot fail");
        [PACK_MANIFEST_DOMAIN, &body].concat()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerRecord {
    pub peer_id: EndpointId,
    pub seq: u64,
    pub offered_bytes: u64,
    pub version: u32,
    pub updated_at: u64,
    pub signature: Signature,
}

type PeerWire = (ByteArray<32>, u64, u64, u32, u64, ByteArray<64>);

impl PeerRecord {
    pub fn next_seq(previous: Option<u64>, now: u64) -> u64 {
        previous.map_or(now, |prev| prev.saturating_add(1).max(now))
    }

    pub fn sign(
        key: &SecretKey,
        network_id: [u8; 32],
        seq: u64,
        offered_bytes: u64,
        version: u32,
        updated_at: u64,
    ) -> Self {
        let mut record = Self {
            peer_id: key.public(),
            seq,
            offered_bytes,
            version,
            updated_at,
            signature: Signature::from_bytes(&[0; 64]),
        };
        record.signature = key.sign(&record.signing_bytes(network_id));
        record
    }

    pub fn verify(&self, network_id: [u8; 32]) -> io::Result<()> {
        self.peer_id
            .verify(&self.signing_bytes(network_id), &self.signature)
            .map_err(|_| invalid("invalid peer record signature"))
    }

    pub fn encode(&self) -> Vec<u8> {
        let wire: PeerWire = (
            (*self.peer_id.as_bytes()).into(),
            self.seq,
            self.offered_bytes,
            self.version,
            self.updated_at,
            self.signature.to_bytes().into(),
        );
        minicbor::to_vec(wire).expect("encoding peer record cannot fail")
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (peer_id, seq, offered_bytes, version, updated_at, sig): PeerWire =
            decode_canonical(bytes)?;
        let peer_id = EndpointId::from_bytes(&peer_id).map_err(invalid)?;
        Ok(Self {
            peer_id,
            seq,
            offered_bytes,
            version,
            updated_at,
            signature: Signature::from_bytes(&sig),
        })
    }

    fn signing_bytes(&self, network_id: [u8; 32]) -> Vec<u8> {
        let body = minicbor::to_vec((
            <&ByteSlice>::from(network_id.as_slice()),
            <&ByteSlice>::from(self.peer_id.as_bytes().as_slice()),
            self.seq,
            self.offered_bytes,
            self.version,
            self.updated_at,
        ))
        .expect("encoding signing payload cannot fail");
        [PEER_RECORD_DOMAIN, &body].concat()
    }
}

fn invalid(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

fn decode_canonical<'b, T: minicbor::Encode<()> + minicbor::Decode<'b, ()>>(
    bytes: &'b [u8],
) -> io::Result<T> {
    let value: T = minicbor::decode(bytes).map_err(invalid)?;
    if minicbor::to_vec(&value).map_err(io::Error::other)? != bytes {
        return Err(invalid("non-canonical CBOR encoding"));
    }
    Ok(value)
}
