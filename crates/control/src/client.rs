use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use tokio::net::UnixStream;

use crate::frame::{FrameError, read_frame, write_frame};
use crate::protocol::{
    AccessRequestInfo, CaptureEvent, ControlError, CrawlArgs, CrawlReport, ListInfo,
    NetworkRecordView, NetworkSettingsInput, PROTOCOL_VERSION, QueryAnswer,
    RESPONSE_ACCESS_REQUESTS, RESPONSE_ANSWER, RESPONSE_ANSWER_DONE, RESPONSE_CAPTURE,
    RESPONSE_CRAWL_DONE, RESPONSE_ERROR, RESPONSE_LIST, RESPONSE_NETWORK_RECORD, RESPONSE_OK,
    RESPONSE_STATUS, RESPONSE_STOPPED, Request, Response, StatusInfo,
};
use crate::transport::{connect, socket_path};

#[derive(Debug)]
pub enum ClientError {
    NotRunning(PathBuf),
    Protocol(String),
    Remote(ControlError),
    Io(io::Error),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NotRunning(path) => write!(
                f,
                "peer is not running ({}); start it with `owc peer start`",
                path.display()
            ),
            ClientError::Protocol(message) => f.write_str(message),
            ClientError::Remote(error) => write!(f, "{error}"),
            ClientError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<FrameError> for ClientError {
    fn from(error: FrameError) -> ClientError {
        match error {
            FrameError::Io(error) => ClientError::Io(error),
            other => ClientError::Protocol(other.to_string()),
        }
    }
}

fn version_error(version: u32) -> ClientError {
    let update = if version < PROTOCOL_VERSION {
        "update owc on the peer computer and restart the peer"
    } else {
        "update this client"
    };
    ClientError::Protocol(format!(
        "control protocol mismatch: peer {version}, client {PROTOCOL_VERSION}; {update}"
    ))
}

pub struct Client {
    stream: UnixStream,
}

impl Client {
    pub async fn connect(data: &Path) -> Result<Client, ClientError> {
        let path = socket_path(data);
        match connect(data).await {
            Ok(stream) => Ok(Client { stream }),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Err(ClientError::NotRunning(path))
            }
            Err(error) => Err(ClientError::Io(error)),
        }
    }

    pub fn from_stream(stream: UnixStream) -> Client {
        Client { stream }
    }

    async fn read_response(&mut self) -> Result<Response, ClientError> {
        let response: Response = read_frame(&mut self.stream).await?.ok_or_else(|| {
            ClientError::Protocol("peer closed the connection before finishing".to_owned())
        })?;
        if response.version != PROTOCOL_VERSION {
            return Err(version_error(response.version));
        }
        Ok(response)
    }

    pub async fn status(mut self) -> Result<StatusInfo, ClientError> {
        self.read_status(Request::status()).await
    }

    pub async fn check_target(&mut self) -> Result<StatusInfo, ClientError> {
        self.read_status(Request::check_target()).await
    }

    async fn read_status(&mut self, request: Request) -> Result<StatusInfo, ClientError> {
        write_frame(&mut self.stream, &request).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_STATUS => {
                let info = response
                    .status
                    .ok_or_else(|| ClientError::Protocol("missing status payload".to_owned()))?;
                if info.protocol_version != PROTOCOL_VERSION {
                    return Err(version_error(info.protocol_version));
                }
                Ok(info)
            }
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for status"
            ))),
        }
    }

    pub async fn stop(mut self) -> Result<(), ClientError> {
        write_frame(&mut self.stream, &Request::stop()).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_STOPPED => Ok(()),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for stop"
            ))),
        }
    }

    async fn call_network_record(
        mut self,
        request: &Request,
        label: &str,
    ) -> Result<NetworkRecordView, ClientError> {
        write_frame(&mut self.stream, request).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_NETWORK_RECORD => response
                .network_record
                .ok_or_else(|| ClientError::Protocol("missing network record payload".to_owned())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for {label}"
            ))),
        }
    }

    async fn call_ok(mut self, request: &Request, label: &str) -> Result<(), ClientError> {
        write_frame(&mut self.stream, request).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_OK => Ok(()),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for {label}"
            ))),
        }
    }

    pub async fn list(mut self, shelf: String) -> Result<ListInfo, ClientError> {
        write_frame(&mut self.stream, &Request::list(shelf)).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_LIST => response
                .list
                .ok_or_else(|| ClientError::Protocol("missing list payload".to_owned())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for network reliable"
            ))),
        }
    }

    pub async fn restart_list(self) -> Result<(), ClientError> {
        self.call_ok(&Request::restart_list(), "network restart")
            .await
    }

    pub async fn network_show(self) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::network_show(), "network show")
            .await
    }

    pub async fn network_edit(
        self,
        settings: NetworkSettingsInput,
    ) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::network_edit(settings), "network edit")
            .await
    }

    pub async fn member_requests(mut self) -> Result<Vec<AccessRequestInfo>, ClientError> {
        write_frame(&mut self.stream, &Request::member_requests()).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_ACCESS_REQUESTS => response
                .access_requests
                .ok_or_else(|| ClientError::Protocol("missing access requests payload".to_owned())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for member requests"
            ))),
        }
    }

    pub async fn member_approve(self, member: String) -> Result<(), ClientError> {
        self.call_ok(&Request::member_approve(member), "member approve")
            .await
    }

    pub async fn member_remove(self, member: String) -> Result<(), ClientError> {
        self.call_ok(&Request::member_remove(member), "member remove")
            .await
    }

    pub async fn member_make_admin(self, member: String) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::member_make_admin(member), "member make-admin")
            .await
    }

    pub async fn member_remove_admin(
        self,
        member: String,
    ) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::member_remove_admin(member), "member remove-admin")
            .await
    }

    pub async fn member_make_owner(self, member: String) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::member_make_owner(member), "member make-owner")
            .await
    }

    pub async fn member_step_down(self) -> Result<NetworkRecordView, ClientError> {
        self.call_network_record(&Request::member_step_down(), "member step-down")
            .await
    }

    pub async fn sync_state(self) -> Result<(), ClientError> {
        self.call_ok(&Request::sync_state(), "sync state").await
    }

    pub async fn sql(
        mut self,
        sql: String,
        mut on_rows: impl FnMut(QueryAnswer),
    ) -> Result<(), ClientError> {
        write_frame(&mut self.stream, &Request::sql(sql)).await?;
        loop {
            let response = self.read_response().await?;
            match response.kind {
                RESPONSE_ANSWER => {
                    let answer = response.answer.ok_or_else(|| {
                        ClientError::Protocol("missing answer payload".to_owned())
                    })?;
                    on_rows(answer);
                }
                RESPONSE_ANSWER_DONE => return Ok(()),
                RESPONSE_ERROR => return Err(remote_error(response)),
                other => {
                    return Err(ClientError::Protocol(format!(
                        "unexpected response kind {other} for sql"
                    )));
                }
            }
        }
    }

    pub async fn crawl(
        self,
        args: CrawlArgs,
        on_capture: impl FnMut(CaptureEvent),
    ) -> Result<CrawlReport, ClientError> {
        let mut reports = Vec::new();
        self.crawls(vec![args], on_capture, |report| reports.push(report))
            .await?;
        reports
            .pop()
            .ok_or_else(|| ClientError::Protocol("missing report payload".to_owned()))
    }

    pub async fn crawls(
        mut self,
        args: Vec<CrawlArgs>,
        mut on_capture: impl FnMut(CaptureEvent),
        mut on_report: impl FnMut(CrawlReport),
    ) -> Result<(), ClientError> {
        let mut waiting = args.len();
        write_frame(&mut self.stream, &Request::crawls(args)).await?;
        while waiting > 0 {
            let response = self.read_response().await?;
            match response.kind {
                RESPONSE_CAPTURE => {
                    let event = response.capture.ok_or_else(|| {
                        ClientError::Protocol("missing capture payload".to_owned())
                    })?;
                    on_capture(event);
                }
                RESPONSE_CRAWL_DONE => {
                    let report = response.crawl_done.ok_or_else(|| {
                        ClientError::Protocol("missing report payload".to_owned())
                    })?;
                    on_report(report);
                    waiting -= 1;
                }
                RESPONSE_ERROR => return Err(remote_error(response)),
                other => {
                    return Err(ClientError::Protocol(format!(
                        "unexpected response kind {other} for crawl"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn remote_error(response: Response) -> ClientError {
    match response.error {
        Some(error) => ClientError::Remote(error),
        None => ClientError::Protocol("missing error payload".to_owned()),
    }
}
