use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[cfg(unix)]
use std::fs::{DirBuilder, Permissions};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

#[cfg(windows)]
use interprocess::os::windows::{
    named_pipe::{
        PipeListenerOptions, pipe_mode,
        tokio::{DuplexPipeStream, PipeListener},
    },
    security_descriptor::SecurityDescriptor,
};
#[cfg(windows)]
use sha2::{Digest, Sha256};
#[cfg(windows)]
use widestring::U16CString;

pub const RUN_DIR: &str = "run";
pub const SOCKET_NAME: &str = "owc.sock";

#[cfg(target_os = "linux")]
pub const MAX_SOCKET_PATH_BYTES: usize = 107;

#[cfg(not(target_os = "linux"))]
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

#[cfg(windows)]
const PIPE_PREFIX: &str = r"\\.\pipe\";
#[cfg(windows)]
const OWNER_ONLY_SDDL: &str = "D:P(A;;GA;;;OW)(A;;GA;;;SY)";

pub struct ControlStream {
    #[cfg(unix)]
    inner: UnixStream,
    #[cfg(windows)]
    inner: DuplexPipeStream<pipe_mode::Bytes>,
}

pub struct ReadHalf<'a> {
    #[cfg(unix)]
    inner: tokio::net::unix::ReadHalf<'a>,
    #[cfg(windows)]
    inner: &'a DuplexPipeStream<pipe_mode::Bytes>,
}

pub struct WriteHalf<'a> {
    #[cfg(unix)]
    inner: tokio::net::unix::WriteHalf<'a>,
    #[cfg(windows)]
    inner: &'a DuplexPipeStream<pipe_mode::Bytes>,
}

impl ControlStream {
    #[cfg(unix)]
    pub fn split(&mut self) -> (ReadHalf<'_>, WriteHalf<'_>) {
        let (reader, writer) = self.inner.split();
        (ReadHalf { inner: reader }, WriteHalf { inner: writer })
    }

    #[cfg(windows)]
    pub fn split(&mut self) -> (ReadHalf<'_>, WriteHalf<'_>) {
        (
            ReadHalf { inner: &self.inner },
            WriteHalf { inner: &self.inner },
        )
    }
}

#[cfg(unix)]
impl From<UnixStream> for ControlStream {
    fn from(inner: UnixStream) -> Self {
        Self { inner }
    }
}

impl AsyncRead for ControlStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for ControlStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(unix)]
        {
            Pin::new(&mut self.inner).poll_flush(cx)
        }
        #[cfg(windows)]
        {
            let _ = (&mut self.inner, cx);
            Poll::Ready(Ok(()))
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl AsyncRead for ReadHalf<'_> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        #[cfg(unix)]
        {
            Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
        }
        #[cfg(windows)]
        {
            let mut inner = self.get_mut().inner;
            Pin::new(&mut inner).poll_read(cx, buf)
        }
    }
}

impl AsyncWrite for WriteHalf<'_> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        #[cfg(unix)]
        {
            Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
        }
        #[cfg(windows)]
        {
            let mut inner = self.get_mut().inner;
            Pin::new(&mut inner).poll_write(cx, buf)
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(unix)]
        {
            Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }
        #[cfg(windows)]
        {
            let _ = (self, cx);
            Poll::Ready(Ok(()))
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(unix)]
        {
            Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
        #[cfg(windows)]
        {
            let mut inner = self.get_mut().inner;
            Pin::new(&mut inner).poll_shutdown(cx)
        }
    }
}

#[cfg(unix)]
pub fn socket_path(data: &Path) -> PathBuf {
    data.join(RUN_DIR).join(SOCKET_NAME)
}

#[cfg(windows)]
fn normalize_key_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .or_else(|_| {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty());
            let name = path.file_name();
            match (parent.and_then(|dir| fs::canonicalize(dir).ok()), name) {
                (Some(dir), Some(file)) => Ok(dir.join(file)),
                _ => std::path::absolute(path),
            }
        })
        .unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let mut normalized = stripped.replace('/', "\\");
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized.to_ascii_lowercase()
}

#[cfg(windows)]
fn pipe_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text
        .get(..PIPE_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PIPE_PREFIX))
    {
        return path.to_path_buf();
    }
    let digest = Sha256::digest(normalize_key_path(path).as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    PathBuf::from(format!("{PIPE_PREFIX}owc-{hex}"))
}

#[cfg(windows)]
pub fn socket_path(data: &Path) -> PathBuf {
    pipe_path(data)
}

#[cfg(unix)]
pub fn check_socket_path(data: &Path) -> io::Result<PathBuf> {
    let path = socket_path(data);
    check_path_length(&path)?;
    Ok(path)
}

#[cfg(windows)]
pub fn check_socket_path(data: &Path) -> io::Result<PathBuf> {
    Ok(socket_path(data))
}

#[cfg(unix)]
fn check_path_length(path: &Path) -> io::Result<()> {
    let length = path.as_os_str().as_bytes().len();
    if length > MAX_SOCKET_PATH_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "control socket path is {length} bytes (maximum {MAX_SOCKET_PATH_BYTES}); choose a shorter --data directory: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn prepare_run_dir(data: &Path) -> io::Result<PathBuf> {
    let dir = data.join(RUN_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} exists and is not a directory", dir.display()),
                ));
            }
            fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().mode(0o700).create(&dir)?;
        }
        Err(error) => return Err(error),
    }
    Ok(dir)
}

#[cfg(windows)]
pub fn prepare_run_dir(data: &Path) -> io::Result<PathBuf> {
    let dir = data.join(RUN_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} exists and is not a directory", dir.display()),
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&dir)?;
        }
        Err(error) => return Err(error),
    }
    Ok(dir)
}

#[cfg(unix)]
fn remove_if_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            fs::remove_file(path)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn owner_only_security_descriptor() -> io::Result<SecurityDescriptor> {
    let sddl = U16CString::from_str(OWNER_ONLY_SDDL)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    SecurityDescriptor::deserialize(&sddl)
}

#[cfg(windows)]
fn wide_pipe_path(path: &Path) -> io::Result<U16CString> {
    U16CString::from_os_str(path.as_os_str())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

pub struct ControlListener {
    #[cfg(unix)]
    listener: UnixListener,
    #[cfg(windows)]
    listener: PipeListener<pipe_mode::Bytes, pipe_mode::Bytes>,
    path: PathBuf,
    owned: bool,
}

impl ControlListener {
    pub fn bind(data: &Path) -> io::Result<ControlListener> {
        let path = check_socket_path(data)?;
        prepare_run_dir(data)?;
        Self::bind_resolved(path)
    }

    pub fn bind_path(path: &Path) -> io::Result<ControlListener> {
        #[cfg(unix)]
        {
            check_path_length(path)?;
            Self::bind_resolved(path.to_path_buf())
        }
        #[cfg(windows)]
        {
            Self::bind_resolved(pipe_path(path))
        }
    }

    #[cfg(unix)]
    fn bind_resolved(path: PathBuf) -> io::Result<ControlListener> {
        remove_if_socket(&path)?;
        let listener = UnixListener::bind(&path)?;
        if let Err(error) = fs::set_permissions(&path, Permissions::from_mode(0o600)) {
            let _ = remove_if_socket(&path);
            return Err(error);
        }
        Ok(ControlListener {
            listener,
            path,
            owned: true,
        })
    }

    #[cfg(windows)]
    fn bind_resolved(path: PathBuf) -> io::Result<ControlListener> {
        let wide = wide_pipe_path(&path)?;
        let listener = PipeListenerOptions::new()
            .path(wide.as_ucstr())
            .accept_remote(false)
            .security_descriptor(Some(owner_only_security_descriptor()?))
            .create_tokio_duplex::<pipe_mode::Bytes>()?;
        Ok(ControlListener {
            listener,
            path,
            owned: true,
        })
    }

    pub async fn accept(&self) -> io::Result<ControlStream> {
        #[cfg(unix)]
        {
            let (inner, _) = self.listener.accept().await?;
            Ok(ControlStream { inner })
        }
        #[cfg(windows)]
        {
            let inner = self.listener.accept().await?;
            Ok(ControlStream { inner })
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn remove(mut self) -> io::Result<()> {
        self.owned = false;
        #[cfg(unix)]
        {
            remove_if_socket(&self.path)
        }
        #[cfg(windows)]
        {
            Ok(())
        }
    }
}

impl Drop for ControlListener {
    fn drop(&mut self) {
        if self.owned {
            self.owned = false;
            #[cfg(unix)]
            let _ = remove_if_socket(&self.path);
        }
    }
}

pub async fn connect(data: &Path) -> io::Result<ControlStream> {
    let path = check_socket_path(data)?;
    connect_path(&path).await
}

pub async fn connect_path(path: &Path) -> io::Result<ControlStream> {
    #[cfg(unix)]
    {
        let inner = UnixStream::connect(path).await?;
        Ok(ControlStream { inner })
    }
    #[cfg(windows)]
    {
        let pipe = pipe_path(path);
        let wide = wide_pipe_path(&pipe)?;
        let inner = DuplexPipeStream::<pipe_mode::Bytes>::connect_by_path(wide).await?;
        Ok(ControlStream { inner })
    }
}
