use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use iroh::EndpointId;
use iroh_blobs::Hash;
use minicbor::bytes::{ByteArray, ByteVec};
use owc_pack::PackTable;
use owc_query::QueryLimits;
use owc_query::pack::{
    PackQueryAnswer, PackRemote, execute_pack_query, plan_query, query_local_packs_ipc,
    scan_local_packs_ipc,
};

use super::Mesh;
use super::protocol::{RpcReply, RpcRequest};

struct MeshRemote(Arc<Mesh>);

fn to_wire_ids(pack_ids: Vec<Hash>) -> Vec<ByteArray<32>> {
    pack_ids
        .into_iter()
        .map(|h| ByteArray::from(*h.as_bytes()))
        .collect()
}

fn from_wire_ids(pack_ids: Vec<ByteArray<32>>) -> Vec<Hash> {
    pack_ids.into_iter().map(|b| Hash::from_bytes(*b)).collect()
}

fn unwrap_ipc(reply: RpcReply) -> Result<Vec<u8>, String> {
    match reply {
        RpcReply::QueryIpcReply(res) => res.map(Into::into),
        _ => Err("unexpected SQL RPC reply".to_owned()),
    }
}

#[async_trait]
impl PackRemote for MeshRemote {
    async fn run_sql(
        &self,
        peer: EndpointId,
        pack_ids: Vec<Hash>,
        sql: String,
    ) -> Result<Vec<u8>, String> {
        let req = RpcRequest::QueryRunSql {
            pack_ids: to_wire_ids(pack_ids),
            sql,
        };
        unwrap_ipc(self.0.rpc(peer, req).await.map_err(|e| e.to_string())?)
    }

    async fn scan_table(
        &self,
        peer: EndpointId,
        table: PackTable,
        pack_ids: Vec<Hash>,
        projection: Option<Vec<usize>>,
        filter_sql: Option<String>,
        limit: Option<usize>,
    ) -> Result<Vec<u8>, String> {
        let req = RpcRequest::QueryScanTable {
            table: table as u8,
            pack_ids: to_wire_ids(pack_ids),
            projection: projection.map(|p| p.into_iter().map(|i| i as u32).collect()),
            filter_sql,
            limit: limit.map(|n| n as u64),
        };
        unwrap_ipc(self.0.rpc(peer, req).await.map_err(|e| e.to_string())?)
    }
}

impl Mesh {
    pub async fn run_sql(
        self: &Arc<Self>,
        sql: &str,
        limits: QueryLimits,
    ) -> Result<PackQueryAnswer, String> {
        let local_packs = self.local_pack_ids().await;
        let peers = self.active_peers().map_err(|e| e.to_string())?;
        let plan = plan_query(
            self.peer_id(),
            &self.catalog.lock().unwrap(),
            &peers,
            &local_packs,
            sql,
            self.config.replication_k,
        )?;
        for &pack_id in &plan.local_packs {
            self.pack_index
                .ensure_indexed(pack_id, &self.blobs, &self.parse_program)
                .await
                .map_err(|e| format!("indexing local pack {}: {e}", pack_id.to_hex()))?;
        }
        execute_pack_query(
            &self.pack_index,
            plan,
            sql,
            Arc::new(MeshRemote(Arc::clone(self))),
            limits,
        )
        .await
    }

    pub(crate) async fn handle_query_run_sql(
        &self,
        pack_ids: Vec<ByteArray<32>>,
        sql: String,
    ) -> RpcReply {
        self.query_rpcs_handled.fetch_add(1, Ordering::Relaxed);
        let hashes = from_wire_ids(pack_ids);
        let res = async {
            self.ensure_packs_ready(&hashes).await?;
            let limits = QueryLimits::of_this_machine()?;
            query_local_packs_ipc(&self.pack_index, &hashes, &sql, limits).await
        }
        .await;
        RpcReply::QueryIpcReply(res.map(ByteVec::from))
    }

    pub(crate) async fn handle_query_scan_table(
        &self,
        table: u8,
        pack_ids: Vec<ByteArray<32>>,
        projection: Option<Vec<u32>>,
        filter_sql: Option<String>,
        limit: Option<u64>,
    ) -> RpcReply {
        self.query_rpcs_handled.fetch_add(1, Ordering::Relaxed);
        let Some(&table) = PackTable::ALL.get(usize::from(table)) else {
            return RpcReply::QueryIpcReply(Err("unknown pack table".to_owned()));
        };
        let hashes = from_wire_ids(pack_ids);
        let projection = projection.map(|p| p.into_iter().map(|i| i as usize).collect());
        let res = async {
            self.ensure_packs_ready(&hashes).await?;
            let limits = QueryLimits::of_this_machine()?;
            scan_local_packs_ipc(
                &self.pack_index,
                table,
                &hashes,
                projection,
                filter_sql.as_deref(),
                limit.map(|n| n as usize),
                limits,
            )
            .await
        }
        .await;
        RpcReply::QueryIpcReply(res.map(ByteVec::from))
    }

    async fn ensure_packs_ready(&self, pack_ids: &[Hash]) -> Result<(), String> {
        for &pack_id in pack_ids {
            if !self.has_local_pack(pack_id).await {
                return Err(format!("pack {} not held locally", pack_id.to_hex()));
            }
            self.pack_index
                .ensure_indexed(pack_id, &self.blobs, &self.parse_program)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
