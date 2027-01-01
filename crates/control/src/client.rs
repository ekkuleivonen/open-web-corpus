use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use tokio::io::{AsyncRead, AsyncWriteExt};

use crate::frame::{FrameError, read_frame, write_frame};
use crate::protocol::{
    BrowserCheck, CaptureEvent, ControlError, CrawlArgs, CrawlReport, DeleteViewRequest,
    DoctorReport, PROTOCOL_VERSION, QueryAnswer, QueryReply, RESPONSE_ANSWER, RESPONSE_ANSWER_DONE,
    RESPONSE_BROWSER_REINSTALL, RESPONSE_BROWSER_SANDBOX, RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE,
    RESPONSE_DOCTOR, RESPONSE_ERROR, RESPONSE_INVITATION, RESPONSE_LOGS, RESPONSE_QUERY,
    RESPONSE_STATUS, RESPONSE_STOPPED, RESPONSE_VIEW, RESPONSE_VIEWS, RESPONSE_VIEWS_DELETED,
    RecentLogs, Request, Response, SaveViewRequest, StatusInfo, ViewInfo,
};
use crate::transport::{ControlStream, connect, socket_path};

#[derive(Debug)]
pub enum ClientError {
    NotRunning(PathBuf),
    Protocol(String),
    Incompatible(u32),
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
            ClientError::Incompatible(version) => {
                let update = if *version < PROTOCOL_VERSION {
                    "update owc on the peer computer and restart the peer"
                } else {
                    "update this client"
                };
                write!(
                    f,
                    "control protocol mismatch: peer {version}, client {PROTOCOL_VERSION}; {update}"
                )
            }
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

pub enum StartedCrawl {
    Saved(String),
    Finished(CrawlReport),
}

pub struct Client {
    stream: ControlStream,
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

    pub fn from_stream(stream: ControlStream) -> Client {
        Client { stream }
    }

    async fn read_response(reader: &mut (impl AsyncRead + Unpin)) -> Result<Response, ClientError> {
        let response: Response = read_frame(reader).await?.ok_or_else(|| {
            ClientError::Protocol("peer closed the connection before finishing".to_owned())
        })?;
        if response.version != PROTOCOL_VERSION {
            return Err(ClientError::Incompatible(response.version));
        }
        Ok(response)
    }

    pub async fn list_crawls(self) -> Result<Vec<crate::CrawlStatus>, ClientError> {
        self.crawl_response(Request::list_crawls(), crate::protocol::RESPONSE_CRAWLS)
            .await?
            .crawls
            .ok_or_else(|| ClientError::Protocol("missing crawl list".into()))
    }

    pub async fn crawl_status(self, name: String) -> Result<crate::CrawlStatus, ClientError> {
        self.crawl_response(
            Request::crawl_status(name),
            crate::protocol::RESPONSE_CRAWL_STATUS,
        )
        .await?
        .crawl_status
        .map(|s| *s)
        .ok_or_else(|| ClientError::Protocol("missing crawl status".into()))
    }

    async fn crawl_response(
        mut self,
        request: Request,
        expected: u32,
    ) -> Result<Response, ClientError> {
        write_frame(&mut self.stream, &request).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_ERROR => Err(update_or_error(response)),
            kind if kind == expected => Ok(response),
            _ => Err(ClientError::Protocol("unexpected crawl response".into())),
        }
    }

    pub async fn status(mut self) -> Result<StatusInfo, ClientError> {
        self.read_status(Request::status()).await
    }

    pub async fn check_target(&mut self) -> Result<StatusInfo, ClientError> {
        self.read_status(Request::check_target()).await
    }

    async fn read_status(&mut self, request: Request) -> Result<StatusInfo, ClientError> {
        write_frame(&mut self.stream, &request).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_STATUS => {
                let info = response
                    .status
                    .ok_or_else(|| ClientError::Protocol("missing status payload".to_owned()))?;
                if info.protocol_version != PROTOCOL_VERSION {
                    return Err(ClientError::Incompatible(info.protocol_version));
                }
                Ok(info)
            }
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for status"
            ))),
        }
    }

    pub async fn reports(self) -> Result<crate::reports::NetworkView, ClientError> {
        self.reports_with_browser().await.map(|(view, _)| view)
    }

    pub async fn reports_with_browser(
        mut self,
    ) -> Result<(crate::reports::NetworkView, Option<BrowserCheck>), ClientError> {
        write_frame(&mut self.stream, &Request::reports()).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            crate::protocol::RESPONSE_REPORTS => response
                .reports
                .map(|view| (view, response.browser))
                .ok_or_else(|| ClientError::Protocol("missing peer reports".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for peer reports"
            ))),
        }
    }

    pub async fn fleet(
        mut self,
        peer_id: String,
        operation: crate::fleet::Operation,
    ) -> Result<crate::fleet::Reply, ClientError> {
        write_frame(&mut self.stream, &Request::fleet(peer_id, operation)).await?;
        self.fleet_reply().await
    }

    pub async fn leave(&mut self, peer_id: String) -> Result<(), ClientError> {
        let mut request = Request::fleet(peer_id, crate::fleet::Operation::Leave);
        request.command = crate::protocol::COMMAND_HANDOVER;
        write_frame(&mut self.stream, &request).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            crate::protocol::RESPONSE_HANDOVER => Ok(()),
            RESPONSE_ERROR => Err(update_or_error(response)),
            _ => Err(ClientError::Protocol("unexpected handover response".into())),
        }
    }

    pub async fn handover(
        &mut self,
        request: crate::fleet::HandoverRequest,
    ) -> Result<crate::fleet::Reply, ClientError> {
        write_frame(&mut self.stream, &request).await?;
        self.fleet_reply().await
    }

    async fn fleet_reply(&mut self) -> Result<crate::fleet::Reply, ClientError> {
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            crate::protocol::RESPONSE_FLEET => response
                .fleet
                .ok_or_else(|| ClientError::Protocol("missing fleet reply".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for fleet"
            ))),
        }
    }

    pub async fn doctor(mut self) -> Result<DoctorReport, ClientError> {
        write_frame(&mut self.stream, &Request::doctor()).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_DOCTOR => response
                .doctor
                .ok_or_else(|| ClientError::Protocol("missing doctor report".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for doctor"
            ))),
        }
    }

    pub async fn logs(
        mut self,
        limit: u16,
        at_least: Option<&str>,
    ) -> Result<RecentLogs, ClientError> {
        write_frame(&mut self.stream, &Request::logs(limit, at_least)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_LOGS => response
                .logs
                .ok_or_else(|| ClientError::Protocol("missing logs".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for logs"
            ))),
        }
    }

    pub async fn invite(mut self, name: Option<String>) -> Result<String, ClientError> {
        write_frame(&mut self.stream, &Request::invite(name)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_INVITATION => response
                .invitation
                .ok_or_else(|| ClientError::Protocol("missing invitation".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for invite"
            ))),
        }
    }

    pub async fn remove(mut self, peer_id: String) -> Result<(), ClientError> {
        write_frame(&mut self.stream, &Request::remove(peer_id)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            crate::protocol::RESPONSE_REMOVED => Ok(()),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for removal"
            ))),
        }
    }

    pub async fn stop(mut self) -> Result<(), ClientError> {
        write_frame(&mut self.stream, &Request::stop()).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_STOPPED => Ok(()),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for stop"
            ))),
        }
    }

    pub async fn sql(
        mut self,
        sql: String,
        mut on_rows: impl FnMut(QueryAnswer),
    ) -> Result<crate::QueryStatus, ClientError> {
        write_frame(&mut self.stream, &Request::sql(sql)).await?;
        loop {
            let response = Self::read_response(&mut self.stream).await?;
            match response.kind {
                RESPONSE_ANSWER => {
                    let answer = response.answer.ok_or_else(|| {
                        ClientError::Protocol("missing answer payload".to_owned())
                    })?;
                    on_rows(answer);
                }
                RESPONSE_ANSWER_DONE => {
                    return response
                        .query_status
                        .ok_or_else(|| ClientError::Protocol("missing SQL coverage".into()));
                }
                RESPONSE_ERROR => return Err(remote_error(response)),
                other => {
                    return Err(ClientError::Protocol(format!(
                        "unexpected response kind {other} for sql"
                    )));
                }
            }
        }
    }

    pub async fn query(
        mut self,
        input: String,
        limit: Option<u32>,
    ) -> Result<QueryReply, ClientError> {
        write_frame(&mut self.stream, &Request::query(input, limit)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_QUERY => response
                .query
                .ok_or_else(|| ClientError::Protocol("missing query reply".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for query"
            ))),
        }
    }

    pub async fn set_browser_sandbox(
        mut self,
        allow_no_sandbox: bool,
    ) -> Result<BrowserCheck, ClientError> {
        write_frame(
            &mut self.stream,
            &Request::browser_sandbox(allow_no_sandbox),
        )
        .await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_BROWSER_SANDBOX => response
                .browser
                .ok_or_else(|| ClientError::Protocol("missing browser check".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for browser sandbox"
            ))),
        }
    }

    pub async fn reinstall_browser(mut self) -> Result<BrowserCheck, ClientError> {
        write_frame(&mut self.stream, &Request::browser_reinstall()).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_BROWSER_REINSTALL => response
                .browser
                .ok_or_else(|| ClientError::Protocol("missing browser check".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for browser reinstall"
            ))),
        }
    }

    pub async fn list_views(mut self) -> Result<Vec<ViewInfo>, ClientError> {
        write_frame(&mut self.stream, &Request::list_views()).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_VIEWS => response
                .views
                .ok_or_else(|| ClientError::Protocol("missing views".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for list views"
            ))),
        }
    }

    pub async fn save_view(mut self, request: SaveViewRequest) -> Result<ViewInfo, ClientError> {
        write_frame(&mut self.stream, &Request::save_view(request)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_VIEW => response
                .view
                .ok_or_else(|| ClientError::Protocol("missing view".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for save view"
            ))),
        }
    }

    pub async fn delete_view(
        mut self,
        request: DeleteViewRequest,
    ) -> Result<Vec<String>, ClientError> {
        write_frame(&mut self.stream, &Request::delete_view(request)).await?;
        let response = Self::read_response(&mut self.stream).await?;
        match response.kind {
            RESPONSE_VIEWS_DELETED => response
                .deleted_views
                .ok_or_else(|| ClientError::Protocol("missing deleted views".into())),
            RESPONSE_ERROR => Err(remote_error(response)),
            other => Err(ClientError::Protocol(format!(
                "unexpected response kind {other} for delete view"
            ))),
        }
    }

    pub async fn request_crawl(self, args: CrawlArgs) -> Result<(), ClientError> {
        self.crawl_response(Request::crawl(args), crate::protocol::RESPONSE_CRAWL)
            .await?
            .crawl
            .map(|_| ())
            .ok_or_else(|| ClientError::Protocol("missing saved crawl".into()))
    }

    pub async fn start_crawl(mut self, args: CrawlArgs) -> Result<StartedCrawl, ClientError> {
        write_frame(&mut self.stream, &Request::crawl(args)).await?;
        loop {
            let response = Self::read_response(&mut self.stream).await?;
            match response.kind {
                crate::protocol::RESPONSE_CRAWL => {
                    let message = response
                        .crawl
                        .ok_or_else(|| ClientError::Protocol("missing crawl".into()))?;
                    return Ok(StartedCrawl::Saved(message));
                }
                RESPONSE_CAPTURE => {}
                RESPONSE_CRAWL_DONE => {
                    if let Some(error) = response.error {
                        return Err(ClientError::Remote(error));
                    }
                    let report = response.crawl_done.ok_or_else(|| {
                        ClientError::Protocol("missing report payload".to_owned())
                    })?;
                    return Ok(StartedCrawl::Finished(report));
                }
                RESPONSE_ERROR => return Err(remote_error(response)),
                other => {
                    return Err(ClientError::Protocol(format!(
                        "unexpected response kind {other} for crawl"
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
        self,
        args: Vec<CrawlArgs>,
        on_capture: impl FnMut(CaptureEvent),
        on_report: impl FnMut(CrawlReport),
    ) -> Result<(), ClientError> {
        self.crawls_until(args, on_capture, on_report, std::future::pending())
            .await
    }

    pub async fn crawls_until(
        self,
        args: Vec<CrawlArgs>,
        on_capture: impl FnMut(CaptureEvent),
        on_report: impl FnMut(CrawlReport),
        cancel: impl Future<Output = io::Result<()>>,
    ) -> Result<(), ClientError> {
        self.crawls_with_updates_until(args, on_capture, on_report, |_| {}, |_| {}, cancel)
            .await
    }

    pub async fn crawls_with_updates_until(
        mut self,
        args: Vec<CrawlArgs>,
        mut on_capture: impl FnMut(CaptureEvent),
        mut on_report: impl FnMut(CrawlReport),
        mut on_crawl: impl FnMut(String),
        mut on_failure: impl FnMut(&ControlError),
        cancel: impl Future<Output = io::Result<()>>,
    ) -> Result<(), ClientError> {
        let mut waiting = args.len();
        let mut failed = 0;
        write_frame(&mut self.stream, &Request::crawls(args)).await?;
        let (mut reader, mut writer) = tokio::io::split(&mut self.stream);
        tokio::pin!(cancel);
        let mut sent = false;
        while waiting > 0 {
            let next = Self::read_response(&mut reader);
            tokio::pin!(next);
            let response = tokio::select! {
                response = &mut next => response?,
                interrupted = &mut cancel, if !sent => {
                    interrupted.map_err(ClientError::Io)?;
                    writer.write_u8(crate::protocol::CANCEL_CRAWLS).await.map_err(ClientError::Io)?;
                    sent = true;
                    next.await?
                }
            };
            match response.kind {
                crate::protocol::RESPONSE_CRAWL => on_crawl(
                    response
                        .crawl
                        .ok_or_else(|| ClientError::Protocol("missing crawl".into()))?,
                ),
                RESPONSE_CAPTURE => {
                    let event = response.capture.ok_or_else(|| {
                        ClientError::Protocol("missing capture payload".to_owned())
                    })?;
                    on_capture(event);
                }
                RESPONSE_CRAWL_DONE => {
                    if let Some(error) = response.error {
                        on_failure(&error);
                        failed += 1;
                        waiting -= 1;
                        continue;
                    }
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
        if failed > 0 {
            return Err(ClientError::Remote(ControlError::new(
                crate::ErrorCode::Internal,
                format!("failed crawls: {failed}"),
            )));
        }
        Ok(())
    }
}

fn update_or_error(response: Response) -> ClientError {
    match remote_error(response) {
        ClientError::Remote(error) if error.error_code() == crate::ErrorCode::UnknownCommand => {
            ClientError::Protocol("Update owc on the peer computer and restart the peer.".into())
        }
        error => error,
    }
}

fn remote_error(response: Response) -> ClientError {
    match response.error {
        Some(error) => ClientError::Remote(error),
        None => ClientError::Protocol("missing error payload".to_owned()),
    }
}
