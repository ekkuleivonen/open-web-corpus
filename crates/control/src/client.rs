use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use tokio::net::UnixStream;

use crate::frame::{FrameError, read_frame, write_frame};
use crate::protocol::{
    CaptureEvent, ControlError, CrawlArgs, CrawlReport, PROTOCOL_VERSION, QueryAnswer,
    RESPONSE_ANSWER, RESPONSE_ANSWER_DONE, RESPONSE_CAPTURE, RESPONSE_CRAWL_DONE, RESPONSE_ERROR,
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
            return Err(ClientError::Protocol(format!(
                "unsupported control protocol version {}",
                response.version
            )));
        }
        Ok(response)
    }

    pub async fn status(mut self) -> Result<StatusInfo, ClientError> {
        write_frame(&mut self.stream, &Request::status()).await?;
        let response = self.read_response().await?;
        match response.kind {
            RESPONSE_STATUS => response
                .status
                .ok_or_else(|| ClientError::Protocol("missing status payload".to_owned())),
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
