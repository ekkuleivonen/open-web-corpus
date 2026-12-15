use iroh::endpoint::{Connection, RecvStream, SendStream};
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Traffic {
    pub sent: usize,
    pub received: usize,
    pub exhausted: bool,
}

pub(super) struct Budget {
    limit: usize,
    traffic: Mutex<Traffic>,
    pub exceeded: tokio::sync::Notify,
}

impl Budget {
    pub(super) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            traffic: Mutex::default(),
            exceeded: Default::default(),
        })
    }
    pub(super) fn traffic(&self) -> Traffic {
        *self.traffic.lock().unwrap()
    }
    fn remaining(&self, traffic: &mut Traffic) -> io::Result<usize> {
        let left = self.limit - traffic.sent - traffic.received;
        if left == 0 {
            traffic.exhausted = true;
            self.exceeded.notify_one();
            return Err(io::Error::other("SQL transfer limit exceeded"));
        }
        Ok(left)
    }
    pub(super) fn charge(&self, n: usize, sent: bool) -> io::Result<()> {
        let mut traffic = self.traffic.lock().unwrap();
        if n > self.remaining(&mut traffic)? {
            traffic.exhausted = true;
            self.exceeded.notify_one();
            return Err(io::Error::other("SQL transfer limit exceeded"));
        }
        if sent {
            traffic.sent += n;
        } else {
            traffic.received += n;
        }
        Ok(())
    }

    pub(super) async fn reply(
        &self,
        rx: impl AsyncRead + Unpin,
        max: usize,
    ) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        Metered(rx, self)
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > max {
            return Err(io::Error::other("SQL reply message limit exceeded"));
        }
        Ok(bytes)
    }
}

pub(super) struct Wire(
    pub (SendStream, RecvStream),
    pub Arc<Budget>,
    pub Connection,
);
impl AsyncWrite for Wire {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self((tx, _), budget, conn) = &mut *self;
        let mut traffic = budget.traffic.lock().unwrap();
        let n = budget
            .remaining(&mut traffic)
            .inspect_err(|_| conn.close(2u8.into(), b"SQL transfer limit"))?
            .min(data.len());
        let sent = ready!(AsyncWrite::poll_write(Pin::new(tx), cx, &data[..n]))?;
        traffic.sent += sent;
        Poll::Ready(Ok(sent))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0.0).poll_shutdown(cx)
    }
}
impl AsyncRead for Wire {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self((_, rx), budget, conn) = &mut *self;
        let result = Pin::new(&mut Metered(rx, budget)).poll_read(cx, buf);
        if matches!(result, Poll::Ready(Err(_))) && budget.traffic().exhausted {
            conn.close(2u8.into(), b"SQL transfer limit");
        }
        result
    }
}

struct Metered<'a, T>(T, &'a Budget);

impl<T: AsyncRead + Unpin> AsyncRead for Metered<'_, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self(rx, budget) = &mut *self;
        let mut traffic = budget.traffic.lock().unwrap();
        let n = budget.remaining(&mut traffic)?.min(buf.remaining());
        let mut part = ReadBuf::new(buf.initialize_unfilled_to(n));
        ready!(AsyncRead::poll_read(Pin::new(rx), cx, &mut part))?;
        let received = part.filled().len();
        buf.advance(received);
        traffic.received += received;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crawl_replies_stop_reading_at_the_combined_transfer_limit() {
        let budget = Budget::new(16);
        budget.charge(5, true).unwrap();
        budget.reply(&[0; 8][..], 128).await.unwrap();
        let mut second = &[0; 10][..];
        let error = budget.reply(&mut second, 128).await.unwrap_err();
        assert!(error.to_string().contains("transfer limit"));
        assert_eq!(second.len(), 7);
        assert_eq!(budget.traffic().received, 11);
        assert!(budget.traffic().exhausted);
    }
}
