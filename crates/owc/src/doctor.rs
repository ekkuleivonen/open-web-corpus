use std::collections::BTreeMap;
use std::sync::Arc;

use iroh_blobs::Hash;
use minicbor::bytes::ByteArray;
use owc_control::{Copies, DoctorReport, Problem, SealedFile};
use owc_pack::{PackManifest, holders};

use crate::mesh::Mesh;
use crate::mesh::protocol::{RpcReply, RpcRequest};

const KEEP: &str = "keep the data folder and make a backup before repairing";

pub(crate) async fn examine(
    mesh: Arc<Mesh>,
    _one: tokio::sync::OwnedMutexGuard<()>,
) -> Result<DoctorReport, String> {
    let mut report = DoctorReport {
        peer_id: mesh.peer_id().to_string(),
        copies_goal: mesh.config.replication_k as u64,
        ..Default::default()
    };
    let (databases, mut problems) = {
        let mesh_db = Arc::clone(&mesh);
        tokio::task::spawn_blocking(move || mesh_db.check_sqlite_files())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("checking SQLite files: {e}"))?
    };
    report.databases = databases;

    let manifests: BTreeMap<Hash, PackManifest> = mesh
        .catalog
        .lock()
        .unwrap()
        .packs_for(None, None, None)
        .unwrap_or_default()
        .into_iter()
        .map(|m| (m.pack_id, m))
        .collect();
    let active = mesh.active_peers().unwrap_or_default();

    let local_ids = mesh.local_pack_ids().await;
    for pack_id in local_ids {
        let hex = pack_id.to_hex().to_string();
        match mesh.blobs.blobs().get_bytes(pack_id).await {
            Ok(bytes) => {
                let intact = Hash::new(&bytes) == pack_id;
                if !intact {
                    problems.push(Problem {
                        what: format!("pack {hex}"),
                        detail: "blob hash does not match pack_id".into(),
                        next: KEEP.into(),
                    });
                }
                if mesh.pack_index.has_index(pack_id) {
                    report.sql_parts += 1;
                }
                let copies = if let Some(m) = manifests.get(&pack_id) {
                    report.captures += u64::from(m.capture_count);
                    let site_holders = holders(&active, &m.site, mesh.config.replication_k);
                    let mut confirmed = u64::from(intact);
                    let mut unknown = 0u64;
                    for &holder in site_holders.iter().filter(|&&h| h != mesh.peer_id()) {
                        let req = RpcRequest::HasBlob {
                            pack_id: ByteArray::from(*pack_id.as_bytes()),
                        };
                        match mesh.rpc(holder, req).await {
                            Ok(RpcReply::HasBlobReply { has: true }) => confirmed += 1,
                            Ok(_) => {}
                            Err(_) => unknown += 1,
                        }
                    }
                    Some(Copies { confirmed, unknown })
                } else {
                    None
                };
                report.sealed.push(SealedFile {
                    kind: "pack".into(),
                    path: mesh.pack_index.pack_dir(pack_id).display().to_string(),
                    hash: hex,
                    bytes: bytes.len() as u64,
                    intact,
                    copies,
                });
            }
            Err(err) => {
                problems.push(Problem {
                    what: format!("pack {hex}"),
                    detail: err.to_string(),
                    next: KEEP.into(),
                });
                report.sealed.push(SealedFile {
                    kind: "pack".into(),
                    path: mesh.pack_index.pack_dir(pack_id).display().to_string(),
                    hash: hex,
                    bytes: 0,
                    intact: false,
                    copies: None,
                });
            }
        }
    }
    report.problems = problems;
    Ok(report)
}
