use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::net::{UnixListener, UnixStream};

pub const RUN_DIR: &str = "run";
pub const SOCKET_NAME: &str = "owc.sock";

#[cfg(target_os = "linux")]
pub const MAX_SOCKET_PATH_BYTES: usize = 107;

#[cfg(not(target_os = "linux"))]
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

pub fn socket_path(data: &Path) -> PathBuf {
    data.join(RUN_DIR).join(SOCKET_NAME)
}

pub fn check_socket_path(data: &Path) -> io::Result<PathBuf> {
    let path = socket_path(data);
    check_path_length(&path)?;
    Ok(path)
}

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

pub struct ControlListener {
    listener: UnixListener,
    path: PathBuf,
    owned: bool,
}

impl ControlListener {
    pub fn bind(data: &Path) -> io::Result<ControlListener> {
        let path = check_socket_path(data)?;
        prepare_run_dir(data)?;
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

    pub async fn accept(&self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        Ok(stream)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn remove(mut self) -> io::Result<()> {
        self.owned = false;
        remove_if_socket(&self.path)
    }
}

impl Drop for ControlListener {
    fn drop(&mut self) {
        if self.owned {
            self.owned = false;
            let _ = remove_if_socket(&self.path);
        }
    }
}

pub async fn connect(data: &Path) -> io::Result<UnixStream> {
    let path = check_socket_path(data)?;
    UnixStream::connect(&path).await
}
