//! The connection's stream, watched while nothing is asked of the server: a session that waits for a command
//! hears at once that the server closed it ([`Wire::closed`]), and not at its next request.

use datarig_core::transport::BoxedStream;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// How much of what the server sends unasked is kept for the connection. Past it the stream is watched no more: its
/// end shows at the next request.
const KEPT: usize = 64 << 10;

struct Shared {
    stream: BoxedStream,
    /// Read while the session waited, and not yet by the connection.
    ahead: Vec<u8>,
    ended: bool,
    /// How many bytes came from the server.
    came: u64,
}

/// The session's view of the stream.
#[derive(Clone)]
pub(crate) struct Wire(Arc<Mutex<Shared>>);

/// The connection's.
pub(crate) struct WireStream(Wire);

impl Wire {
    pub(crate) fn new(stream: BoxedStream) -> (Wire, WireStream) {
        let wire = Wire(Arc::new(Mutex::new(Shared { stream, ahead: Vec::new(), ended: false, came: 0 })));
        (wire.clone(), WireStream(wire))
    }

    fn lock(&self) -> io::Result<MutexGuard<'_, Shared>> {
        self.0.lock().map_err(|_| io::Error::other("the connection's stream is unusable"))
    }

    /// How many bytes the server has sent so far: whether more came since, tells a server that still sends from one
    /// that says nothing.
    pub(crate) fn came(&self) -> u64 {
        self.lock().map_or(0, |s| s.came)
    }

    /// A read or a write has found that the connection has ended.
    #[cfg(test)]
    fn ended(&self) -> bool {
        self.lock().is_ok_and(|s| s.ended)
    }

    /// Returns when the connection has ended. Awaited only while nothing is asked of the server. What the server sends
    /// meanwhile stays for the connection.
    pub(crate) async fn closed(&self) {
        std::future::poll_fn(|cx| self.poll_closed(cx)).await;
    }

    fn poll_closed(&self, cx: &mut Context<'_>) -> Poll<()> {
        let Ok(mut s) = self.lock() else { return Poll::Ready(()) };
        let mut bytes = [0; 4096];
        while !s.ended && s.ahead.len() < KEPT {
            let mut buf = ReadBuf::new(&mut bytes);
            match Pin::new(&mut s.stream).poll_read(cx, &mut buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) if !buf.filled().is_empty() => {
                    s.came += buf.filled().len() as u64;
                    s.ahead.extend_from_slice(buf.filled());
                }
                Poll::Ready(_) => s.ended = true,
            }
        }
        match s.ended {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    }
}

impl AsyncRead for WireStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let mut s = self.0.lock()?;
        if !s.ahead.is_empty() {
            let n = s.ahead.len().min(buf.remaining());
            buf.put_slice(&s.ahead[..n]);
            s.ahead.drain(..n);
            return Poll::Ready(Ok(()));
        }
        let before = buf.filled().len();
        let read = Pin::new(&mut s.stream).poll_read(cx, buf);
        s.came += (buf.filled().len() - before) as u64;
        s.ended |= match &read {
            Poll::Ready(Ok(())) => buf.remaining() > 0 && buf.filled().len() == before,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        read
    }
}

impl AsyncWrite for WireStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let mut s = self.0.lock()?;
        let wrote = Pin::new(&mut s.stream).poll_write(cx, buf);
        s.ended |= matches!(wrote, Poll::Ready(Err(_)));
        wrote
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut s = self.0.lock()?;
        let flushed = Pin::new(&mut s.stream).poll_flush(cx);
        s.ended |= matches!(flushed, Poll::Ready(Err(_)));
        flushed
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0.lock()?.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn the_end_is_heard_while_it_waits_and_what_came_before_is_kept() {
        let (mut server, client) = tokio::io::duplex(64);
        let (wire, mut stream) = Wire::new(Box::new(client));
        let waits = tokio::time::timeout(Duration::from_millis(20), wire.closed());
        assert!(waits.await.is_err() && !wire.ended(), "the server is there");
        server.write_all(b"last words").await.unwrap();
        drop(server);
        wire.closed().await;
        assert!(wire.ended());
        assert_eq!(wire.came(), 10);
        let mut read = Vec::new();
        stream.read_to_end(&mut read).await.unwrap();
        assert_eq!(read, b"last words");
        assert_eq!(wire.came(), 10, "what was kept is not counted again");
    }

    #[tokio::test]
    async fn an_end_that_a_request_finds_is_known() {
        let (server, client) = tokio::io::duplex(64);
        let (wire, mut stream) = Wire::new(Box::new(client));
        drop(server);
        assert!(!wire.ended(), "nobody looked");
        assert_eq!(stream.read(&mut [0; 8]).await.unwrap(), 0);
        assert!(wire.ended());
        assert!(stream.write_all(b"x").await.is_err());
    }

    #[tokio::test]
    async fn what_a_request_reads_is_counted() {
        let (mut server, client) = tokio::io::duplex(64);
        let (wire, mut stream) = Wire::new(Box::new(client));
        server.write_all(b"answer").await.unwrap();
        stream.read_exact(&mut [0; 4]).await.unwrap();
        assert_eq!(wire.came(), 4);
    }

    #[tokio::test]
    async fn a_flood_nobody_asked_for_is_not_kept_without_end() {
        let (mut server, client) = tokio::io::duplex(4 * KEPT);
        let (wire, _stream) = Wire::new(Box::new(client));
        server.write_all(&vec![0; 3 * KEPT]).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(20), wire.closed()).await.is_err());
        assert!(wire.lock().unwrap().ahead.len() <= KEPT + 4096);
    }
}
