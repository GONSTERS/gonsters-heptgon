//! Closes connections of clients that do not read (ADR-0032).

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Sleep, sleep};

const WRITE_LIMIT: Duration = Duration::from_secs(30);

/// A stream whose writes fail when the client accepts nothing for 30 seconds. Below TLS, so that
/// it covers everything that is sent.
pub(crate) struct WriteLimit<S> {
    stream: S,
    /// Set while a write cannot proceed.
    blocked: Option<Pin<Box<Sleep>>>,
}

impl<S> WriteLimit<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self {
            stream,
            blocked: None,
        }
    }

    fn limit<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if result.is_ready() {
            self.blocked = None;
            return result;
        }
        let blocked = self
            .blocked
            .get_or_insert_with(|| Box::pin(sleep(WRITE_LIMIT)));
        ready!(blocked.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WriteLimit<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WriteLimit<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.limit(cx, result)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.stream).poll_flush(cx);
        self.limit(cx, result)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.stream).poll_shutdown(cx);
        self.limit(cx, result)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::time::Instant;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_time_starts_again_with_every_byte() {
        let (server, mut client) = tokio::io::duplex(1);
        let mut server = WriteLimit::new(server);
        let start = Instant::now();
        let slow = async {
            for _ in 0..4 {
                sleep(Duration::from_secs(29)).await;
                client.read_u8().await.unwrap();
            }
            Instant::now()
        };
        let (result, last) = tokio::join!(server.write_all(&[0; 9]), slow);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!((last - start).as_secs(), 4 * 29);
        assert_eq!(last.elapsed().as_secs(), 30);
    }
}
