use std::collections::BTreeMap;
use std::sync::Arc;

use iroh_blobs::Hash;
use owc_control::{Copies, DoctorReport, Problem, SealedFile};
use owc_pack::PackManifest;

use crate::mesh::Mesh;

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
                if let Some(m) = manifests.get(&pack_id) {
                    report.captures += u64::from(m.capture_count);
                }
                report.sealed.push(SealedFile {
                    kind: "pack".into(),
                    path: mesh.pack_index.pack_dir(pack_id).display().to_string(),
                    hash: hex,
                    bytes: bytes.len() as u64,
                    intact,
                    copies: Some(Copies {
                        confirmed: 1,
                        unknown: 0,
                    }),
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
