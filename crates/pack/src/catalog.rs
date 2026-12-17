use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use iroh_base::{EndpointId, Signature};
use iroh_blobs::Hash;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::manifest::{PackManifest, PeerRecord};

const SUMMARY_DOMAIN: &[u8] = b"owc:catalog-summary:v1";
const PACK_COLS: &str =
    "pack_id, author, site, created_at, min_ts, max_ts, capture_count, byte_size, signature";
const PEER_COLS: &str = "peer_id, seq, offered_bytes, version, updated_at, signature";

pub struct Catalog {
    conn: Connection,
    network_id: [u8; 32],
}

impl Catalog {
    pub fn open(path: &Path, network_id: [u8; 32]) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        Self::init(
            Connection::open(path).map_err(io::Error::other)?,
            network_id,
        )
    }

    pub fn open_in_memory(network_id: [u8; 32]) -> io::Result<Self> {
        Self::init(
            Connection::open_in_memory().map_err(io::Error::other)?,
            network_id,
        )
    }

    fn init(conn: Connection, network_id: [u8; 32]) -> io::Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS packs (
                 pack_id BLOB PRIMARY KEY,
                 author BLOB NOT NULL,
                 site TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 min_ts INTEGER NOT NULL,
                 max_ts INTEGER NOT NULL,
                 capture_count INTEGER NOT NULL,
                 byte_size INTEGER NOT NULL,
                 signature BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_packs_site_ts ON packs (site, max_ts, min_ts);
             CREATE TABLE IF NOT EXISTS peers (
                 peer_id BLOB PRIMARY KEY,
                 seq INTEGER NOT NULL,
                 offered_bytes INTEGER NOT NULL,
                 version INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 signature BLOB NOT NULL
             );",
        )
        .map_err(io::Error::other)?;
        Ok(Self { conn, network_id })
    }

    pub fn insert_pack(&self, m: &PackManifest) -> io::Result<bool> {
        m.verify(self.network_id)?;
        let changed = self
            .conn
            .execute(
                &format!(
                    "INSERT OR IGNORE INTO packs ({PACK_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"
                ),
                params![
                    m.pack_id.as_bytes().as_slice(),
                    m.author.as_bytes().as_slice(),
                    &m.site,
                    m.created_at,
                    m.min_ts,
                    m.max_ts,
                    m.capture_count,
                    m.byte_size,
                    m.signature.to_bytes().as_slice(),
                ],
            )
            .map_err(io::Error::other)?;
        Ok(changed > 0)
    }

    pub fn upsert_peer(&self, r: &PeerRecord) -> io::Result<bool> {
        r.verify(self.network_id)?;
        let changed = self
            .conn
            .execute(
                &format!(
                    "INSERT INTO peers ({PEER_COLS}) VALUES (?1,?2,?3,?4,?5,?6)
                     ON CONFLICT(peer_id) DO UPDATE SET
                         seq = excluded.seq,
                         offered_bytes = excluded.offered_bytes,
                         version = excluded.version,
                         updated_at = excluded.updated_at,
                         signature = excluded.signature
                     WHERE excluded.seq > peers.seq"
                ),
                params![
                    r.peer_id.as_bytes().as_slice(),
                    r.seq,
                    r.offered_bytes,
                    r.version,
                    r.updated_at,
                    r.signature.to_bytes().as_slice(),
                ],
            )
            .map_err(io::Error::other)?;
        Ok(changed > 0)
    }

    pub fn delete_peer(&self, peer_id: EndpointId) -> io::Result<bool> {
        let changed = self
            .conn
            .execute(
                "DELETE FROM peers WHERE peer_id = ?1",
                [peer_id.as_bytes().as_slice()],
            )
            .map_err(io::Error::other)?;
        Ok(changed > 0)
    }

    pub fn manifest(&self, pack_id: Hash) -> io::Result<Option<PackManifest>> {
        let sql = format!("SELECT {PACK_COLS} FROM packs WHERE pack_id = ?1");
        self.conn
            .query_row(&sql, [pack_id.as_bytes().as_slice()], row_to_manifest)
            .optional()
            .map_err(io::Error::other)
    }

    pub fn summary_hash(&self) -> io::Result<[u8; 32]> {
        let pack_ids = self.all_pack_ids()?;
        let mut stmt = self
            .conn
            .prepare("SELECT peer_id, seq FROM peers ORDER BY peer_id ASC")
            .map_err(io::Error::other)?;
        let peers: Vec<([u8; 32], u64)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(io::Error::other)?
            .collect::<Result<_, _>>()
            .map_err(io::Error::other)?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(SUMMARY_DOMAIN);
        hasher.update(&(pack_ids.len() as u64).to_le_bytes());
        for id in &pack_ids {
            hasher.update(id.as_bytes());
        }
        hasher.update(&(peers.len() as u64).to_le_bytes());
        for (peer_id, seq) in &peers {
            hasher.update(peer_id);
            hasher.update(&seq.to_le_bytes());
        }
        Ok(*hasher.finalize().as_bytes())
    }

    pub fn all_pack_ids(&self) -> io::Result<Vec<Hash>> {
        let mut stmt = self
            .conn
            .prepare("SELECT pack_id FROM packs ORDER BY pack_id ASC")
            .map_err(io::Error::other)?;
        let rows = stmt
            .query_map([], |row| Ok(Hash::from_bytes(row.get::<_, [u8; 32]>(0)?)))
            .map_err(io::Error::other)?;
        rows.collect::<Result<_, _>>().map_err(io::Error::other)
    }

    pub fn diff_ids(&self, remote: &[Hash]) -> io::Result<(Vec<Hash>, Vec<Hash>)> {
        let local: BTreeSet<Hash> = self.all_pack_ids()?.into_iter().collect();
        let remote_set: BTreeSet<Hash> = remote.iter().copied().collect();
        Ok((
            remote_set.difference(&local).copied().collect(),
            local.difference(&remote_set).copied().collect(),
        ))
    }

    pub fn manifests_for(&self, ids: &[Hash]) -> io::Result<Vec<PackManifest>> {
        let sql = format!("SELECT {PACK_COLS} FROM packs WHERE pack_id = ?1");
        let mut stmt = self.conn.prepare(&sql).map_err(io::Error::other)?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &id in ids {
            if seen.insert(id)
                && let Some(m) = stmt
                    .query_row([id.as_bytes().as_slice()], row_to_manifest)
                    .optional()
                    .map_err(io::Error::other)?
            {
                out.push(m);
            }
        }
        Ok(out)
    }

    pub fn all_peers(&self) -> io::Result<Vec<PeerRecord>> {
        self.query_peers(
            &format!("SELECT {PEER_COLS} FROM peers ORDER BY peer_id ASC"),
            [],
        )
    }

    pub fn packs_for(
        &self,
        site: Option<&str>,
        min_ts: Option<u64>,
        max_ts: Option<u64>,
    ) -> io::Result<Vec<PackManifest>> {
        let sql = format!(
            "SELECT {PACK_COLS} FROM packs
             WHERE (?1 IS NULL OR site = ?1)
               AND (?2 IS NULL OR max_ts >= ?2)
               AND (?3 IS NULL OR min_ts <= ?3)
             ORDER BY min_ts ASC, pack_id ASC"
        );
        let mut stmt = self.conn.prepare(&sql).map_err(io::Error::other)?;
        let rows = stmt
            .query_map(params![site, min_ts, max_ts], row_to_manifest)
            .map_err(io::Error::other)?;
        rows.collect::<Result<_, _>>().map_err(io::Error::other)
    }

    pub fn active_peers(&self, now: u64, ttl_secs: u64) -> io::Result<Vec<PeerRecord>> {
        self.query_peers(
            &format!("SELECT {PEER_COLS} FROM peers WHERE updated_at >= ?1 ORDER BY peer_id ASC"),
            [now.saturating_sub(ttl_secs)],
        )
    }

    fn query_peers(&self, sql: &str, p: impl rusqlite::Params) -> io::Result<Vec<PeerRecord>> {
        let mut stmt = self.conn.prepare(sql).map_err(io::Error::other)?;
        let rows = stmt.query_map(p, row_to_peer).map_err(io::Error::other)?;
        rows.collect::<Result<_, _>>().map_err(io::Error::other)
    }
}

fn endpoint_from_col(row: &Row<'_>, col: usize) -> rusqlite::Result<EndpointId> {
    let bytes: [u8; 32] = row.get(col)?;
    EndpointId::from_bytes(&bytes).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Blob, Box::new(e))
    })
}

fn row_to_manifest(row: &Row<'_>) -> rusqlite::Result<PackManifest> {
    let pack_id: [u8; 32] = row.get(0)?;
    let sig: [u8; 64] = row.get(8)?;
    Ok(PackManifest {
        pack_id: Hash::from_bytes(pack_id),
        author: endpoint_from_col(row, 1)?,
        site: row.get(2)?,
        created_at: row.get(3)?,
        min_ts: row.get(4)?,
        max_ts: row.get(5)?,
        capture_count: row.get(6)?,
        byte_size: row.get(7)?,
        signature: Signature::from_bytes(&sig),
    })
}

fn row_to_peer(row: &Row<'_>) -> rusqlite::Result<PeerRecord> {
    let sig: [u8; 64] = row.get(5)?;
    Ok(PeerRecord {
        peer_id: endpoint_from_col(row, 0)?,
        seq: row.get(1)?,
        offered_bytes: row.get(2)?,
        version: row.get(3)?,
        updated_at: row.get(4)?,
        signature: Signature::from_bytes(&sig),
    })
}
