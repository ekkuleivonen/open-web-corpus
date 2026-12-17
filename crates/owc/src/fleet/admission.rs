use std::sync::{Arc, OnceLock, Weak};

use iroh::{
    EndpointAddr,
    endpoint::{AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks},
};

use super::GOSSIP_ALPN;
use crate::mesh::Mesh;

#[derive(Clone, Default, Debug)]
pub(crate) struct Admission(Arc<OnceLock<Weak<Mesh>>>);

impl Admission {
    pub fn attach(&self, mesh: &Arc<Mesh>) {
        let _ = self.0.set(Arc::downgrade(mesh));
    }

    fn mesh(&self) -> Option<Arc<Mesh>> {
        self.0.get().and_then(Weak::upgrade)
    }
}

impl EndpointHooks for Admission {
    async fn before_connect(&self, addr: &EndpointAddr, alpn: &[u8]) -> BeforeConnectOutcome {
        if alpn == GOSSIP_ALPN || alpn == iroh_blobs::ALPN {
            let Some(mesh) = self.mesh() else {
                return BeforeConnectOutcome::Reject;
            };
            if mesh.fleets.removed(addr.id) {
                return BeforeConnectOutcome::Reject;
            }
            if !mesh.fleets.has_authenticated(addr.id)
                && mesh.authenticate_and_sync(addr.clone()).await.is_err()
            {
                return BeforeConnectOutcome::Reject;
            }
        }
        BeforeConnectOutcome::Accept
    }

    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        let reject = |reason: &[u8]| AfterHandshakeOutcome::Reject {
            error_code: 1u8.into(),
            reason: reason.to_vec(),
        };
        let Some(mesh) = self.mesh() else {
            return reject(b"peer not running");
        };
        if !mesh.fleets.track_connection(conn) {
            return reject(b"removed peer ID");
        }
        if (conn.alpn() == GOSSIP_ALPN || conn.alpn() == iroh_blobs::ALPN)
            && !mesh.fleets.has_authenticated(conn.remote_id())
        {
            return reject(b"peer not authenticated");
        }
        AfterHandshakeOutcome::Accept
    }
}
