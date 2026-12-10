use std::fmt;
use std::io;

use minicbor::{Decode, Encode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME_BYTES: usize = 80 * 1024 * 1024;
pub const MAX_REQUEST_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    Empty,
    TooLarge { length: usize, max: usize },
    Decode(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(error) => write!(f, "{error}"),
            FrameError::Empty => f.write_str("control frame is empty"),
            FrameError::TooLarge { length, max } => {
                write!(f, "control frame is {length} bytes, maximum is {max}")
            }
            FrameError::Decode(error) => write!(f, "invalid control frame: {error}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> FrameError {
        FrameError::Io(error)
    }
}

pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    T: Encode<()>,
{
    let payload = minicbor::to_vec(value).map_err(|error| FrameError::Decode(error.to_string()))?;
    if payload.is_empty() {
        return Err(FrameError::Empty);
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge {
            length: payload.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    let header = (payload.len() as u32).to_be_bytes();
    writer.write_all(&header).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>, FrameError>
where
    R: AsyncRead + Unpin,
    T: for<'b> Decode<'b, ()>,
{
    read_frame_with_limit(reader, MAX_FRAME_BYTES).await
}

pub async fn read_frame_with_limit<R, T>(
    reader: &mut R,
    max: usize,
) -> Result<Option<T>, FrameError>
where
    R: AsyncRead + Unpin,
    T: for<'b> Decode<'b, ()>,
{
    let mut header = [0u8; 4];
    let mut read = 0;
    while read < header.len() {
        let count = reader.read(&mut header[read..]).await?;
        if count == 0 {
            if read == 0 {
                return Ok(None);
            }
            return Err(FrameError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated control frame header",
            )));
        }
        read += count;
    }
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > max {
        return Err(FrameError::TooLarge { length, max });
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    let mut decoder = minicbor::Decoder::new(&payload);
    let value = decoder
        .decode()
        .map_err(|error| FrameError::Decode(error.to_string()))?;
    if decoder.position() != payload.len() {
        return Err(FrameError::Decode(format!(
            "trailing {} bytes after control frame payload",
            payload.len() - decoder.position()
        )));
    }
    Ok(Some(value))
}
