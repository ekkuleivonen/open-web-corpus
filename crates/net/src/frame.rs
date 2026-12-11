use std::io;

use futures::prelude::*;
use minicbor::{Decode, Encode};
use owc_membership::{decode_strict, encode_cbor};

pub(crate) async fn read_framed<T, Dec>(io: &mut T, max_bytes: usize) -> io::Result<Dec>
where
    T: AsyncRead + Unpin + Send,
    Dec: for<'b> Decode<'b, ()>,
{
    let bytes = read_frame(io, max_bytes).await?;
    decode_strict(&bytes, max_bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

async fn read_frame<T>(io: &mut T, max_bytes: usize) -> io::Result<Vec<u8>>
where
    T: AsyncRead + Unpin + Send,
{
    let mut len_buf = [0u8; 4];
    io.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds {max_bytes}"),
        ));
    }
    let mut bytes = Vec::new();
    (&mut *io).take(len as u64).read_to_end(&mut bytes).await?;
    if bytes.len() != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("frame ended after {} of {len} bytes", bytes.len()),
        ));
    }
    Ok(bytes)
}

pub(crate) async fn write_framed<T, Enc>(
    io: &mut T,
    value: &Enc,
    max_bytes: usize,
) -> io::Result<()>
where
    T: AsyncWrite + Unpin + Send,
    Enc: Encode<()>,
{
    let bytes = encode_cbor(value);
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {} exceeds {max_bytes}", bytes.len()),
        ));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    io.write_all(&len).await?;
    io.write_all(&bytes).await?;
    io.flush().await
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use futures::io::AsyncRead;

    use super::read_frame;

    const MAX: usize = 1024 * 1024;

    struct Trickle {
        bytes: Vec<u8>,
        largest_ask: usize,
    }

    impl AsyncRead for Trickle {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            self.largest_ask = self.largest_ask.max(buf.len());
            let n = buf.len().min(self.bytes.len());
            buf[..n].copy_from_slice(&self.bytes[..n]);
            self.bytes.drain(..n);
            Poll::Ready(Ok(n))
        }
    }

    fn claiming(len: usize, sent: usize) -> Trickle {
        let mut bytes = (len as u32).to_be_bytes().to_vec();
        bytes.extend(std::iter::repeat_n(7u8, sent));
        Trickle {
            bytes,
            largest_ask: 0,
        }
    }

    #[tokio::test]
    async fn a_frame_takes_memory_only_for_the_bytes_that_came() {
        let mut io = claiming(MAX, 100);
        let error = read_frame(&mut io, MAX).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(io.largest_ask < 4096, "asked for {} bytes", io.largest_ask);

        let mut io = claiming(MAX, MAX);
        assert_eq!(read_frame(&mut io, MAX).await.unwrap().len(), MAX);
    }

    #[tokio::test]
    async fn a_frame_longer_than_the_limit_is_refused_before_it_is_read() {
        let mut io = claiming(MAX + 1, MAX + 1);
        let error = read_frame(&mut io, MAX).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(io.bytes.len(), MAX + 1);
    }
}
