use std::io;
use std::path::Path;
use std::time::Duration;

use minicbor::Decode;
use owc::network::Membership;
use owc_control::{
    ClientError, ControlError, ErrorCode, PROTOCOL_VERSION, RESPONSE_ERROR, RESPONSE_STATUS,
    RESPONSE_STOPPED, Request, read_frame, transport::connect, write_frame,
};
use tokio::net::UnixStream;
use tokio::time::timeout;

const OLDEST_PROTOCOL: u32 = 21;
const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Decode)]
#[cbor(map)]
struct Reply {
    #[n(0)]
    version: u32,
    #[n(1)]
    kind: u32,
    #[n(2)]
    status: Option<Identity>,
    #[n(5)]
    error: Option<ControlError>,
}

#[derive(Decode)]
#[cbor(map)]
struct Identity {
    #[n(0)]
    peer: String,
    #[n(4)]
    network: String,
    #[n(11)]
    fleet: String,
}

pub(super) struct LocalPeer {
    stream: UnixStream,
    version: u32,
}

impl LocalPeer {
    pub(super) async fn find(folder: &Path) -> Result<Option<Self>, String> {
        timeout(IDENTIFY_TIMEOUT, Self::identify(folder))
            .await
            .map_err(|_| "the peer’s control socket is unresponsive")?
    }

    async fn identify(folder: &Path) -> Result<Option<Self>, String> {
        let mut version = PROTOCOL_VERSION;
        loop {
            let stream = match connect(folder).await {
                Ok(stream) => stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error.to_string()),
            };
            let mut peer = Self { stream, version };
            let reply = peer.request(Request::check_target()).await?;
            if reply.version != version {
                let refused = reply.kind == RESPONSE_ERROR
                    && reply
                        .error
                        .is_some_and(|e| e.error_code() == ErrorCode::IncompatibleVersion);
                if refused
                    && version == PROTOCOL_VERSION
                    && (OLDEST_PROTOCOL..PROTOCOL_VERSION).contains(&reply.version)
                {
                    version = reply.version;
                    continue;
                }
                return Err(if reply.version < OLDEST_PROTOCOL {
                    "the running peer is too old; stop it with the version that started it".into()
                } else {
                    ClientError::Incompatible(reply.version).to_string()
                });
            }
            let unverified = "could not verify that the running peer belongs to this data folder";
            let (saved, _) = Membership::load(folder).map_err(|e| format!("{unverified}: {e}"))?;
            if reply.kind != RESPONSE_STATUS
                || !reply.status.is_some_and(|id| {
                    id.peer == saved.peer.to_string()
                        && id.network == saved.network.id()
                        && id.fleet == saved.fleet_id.to_string()
                })
            {
                return Err(unverified.into());
            }
            return Ok(Some(peer));
        }
    }

    async fn request(&mut self, mut request: Request) -> Result<Reply, String> {
        request.version = self.version;
        write_frame(&mut self.stream, &request)
            .await
            .map_err(|e| e.to_string())?;
        read_frame(&mut self.stream)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "the peer closed the connection".into())
    }

    pub(super) async fn stop(mut self) -> Result<(), String> {
        let reply = self
            .request(Request::stop())
            .await
            .map_err(|e| format!("could not stop the peer: {e}"))?;
        if reply.version == self.version && reply.kind == RESPONSE_STOPPED {
            return Ok(());
        }
        Err(match reply.error {
            Some(error) => format!("could not stop the peer: {error}"),
            None => "the peer did not confirm that it stopped".into(),
        })
    }
}
