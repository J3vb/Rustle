//! A stream wrapper that gives up when the other side goes quiet, or sends far more
//! than asked for.
//!
//! Without it a server that stops answering halfway (sleeping laptop, dead Wi-Fi,
//! stuck proxy) keeps a read waiting forever, and the sync that owns it never ends.
//! A read budget stops a server that answers one mail with hundreds of MB.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

/// One direction's timer. It only runs while a read (or write) is waiting.
#[derive(Debug)]
struct Waiting {
    limit: Duration,
    timer: Option<Pin<Box<Sleep>>>,
    armed: bool,
}

impl Waiting {
    fn new(limit: Duration) -> Self {
        Self { limit, timer: None, armed: false }
    }

    fn done(&mut self) {
        self.armed = false;
    }

    /// Called when the stream said "not ready yet". Errors once the limit has passed.
    fn check(&mut self, cx: &mut Context<'_>, what: &str) -> Poll<std::io::Error> {
        let deadline = Instant::now() + self.limit;
        let timer = match self.timer.as_mut() {
            Some(timer) => {
                if !self.armed {
                    timer.as_mut().reset(deadline);
                    self.armed = true;
                }
                timer
            }
            None => {
                self.armed = true;
                self.timer.insert(Box::pin(tokio::time::sleep_until(deadline)))
            }
        };
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => {
                self.armed = false;
                Poll::Ready(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("server did not {what} for {}s", self.limit.as_secs()),
                ))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Wraps a stream; a read or write that makes no progress for `limit` fails with `TimedOut`.
#[derive(Debug)]
pub struct IdleTimeout<S> {
    inner: S,
    read: Waiting,
    write: Waiting,
    /// Bytes that may still be read; `None`: no limit.
    budget: Option<u64>,
}

impl<S> IdleTimeout<S> {
    pub fn new(inner: S, limit: Duration) -> Self {
        Self { inner, read: Waiting::new(limit), write: Waiting::new(limit), budget: None }
    }

    /// From now on, fail a read once more than `bytes` came in (`None`: no limit).
    /// The connection cannot be used after that failure.
    pub fn set_read_budget(&mut self, bytes: Option<u64>) {
        self.budget = bytes;
    }

    /// How long a read may wait for the other side.
    pub fn read_limit(&self) -> Duration {
        self.read.limit
    }

    /// Change how long a read may wait. IMAP IDLE needs this: there the server
    /// is meant to stay silent for minutes.
    pub fn set_read_limit(&mut self, limit: Duration) {
        self.read.limit = limit;
        self.read.armed = false;
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for IdleTimeout<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(r) => {
                this.read.done();
                if let Some(left) = this.budget.as_mut() {
                    let got = (buf.filled().len() - before) as u64;
                    if got > *left {
                        *left = 0;
                        return Poll::Ready(Err(std::io::Error::other("the server sent far more than was asked for")));
                    }
                    *left -= got;
                }
                Poll::Ready(r)
            }
            Poll::Pending => this.read.check(cx, "answer").map(Err),
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for IdleTimeout<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(r) => {
                this.write.done();
                Poll::Ready(r)
            }
            Poll::Pending => this.write.check(cx, "accept data").map(Err),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(r) => {
                this.write.done();
                Poll::Ready(r)
            }
            Poll::Pending => this.write.check(cx, "accept data").map(Err),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_shutdown(cx) {
            Poll::Ready(r) => {
                this.write.done();
                Poll::Ready(r)
            }
            Poll::Pending => this.write.check(cx, "close").map(Err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const LIMIT: Duration = Duration::from_secs(90);

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_ends_the_read() {
        let (ours, _theirs) = tokio::io::duplex(64);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        let started = Instant::now();
        let err = stream.read_u8().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed().as_secs(), 90);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_but_alive_server_is_fine() {
        let (ours, mut theirs) = tokio::io::duplex(64);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        tokio::spawn(async move {
            // Each byte arrives inside the limit; together they take far longer than it.
            for b in 0..5u8 {
                tokio::time::sleep(Duration::from_secs(60)).await;
                theirs.write_u8(b).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        for b in 0..5u8 {
            assert_eq!(stream.read_u8().await.unwrap(), b);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn time_between_commands_does_not_count() {
        let (ours, mut theirs) = tokio::io::duplex(64);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        theirs.write_u8(1).await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), 1);
        // A pooled connection sits unused for minutes between syncs.
        tokio::time::sleep(Duration::from_secs(600)).await;
        theirs.write_u8(2).await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_read_limit_can_be_raised_and_lowered_again() {
        let (ours, _theirs) = tokio::io::duplex(64);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        stream.set_read_limit(Duration::from_secs(600));
        let started = Instant::now();
        assert_eq!(stream.read_u8().await.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed().as_secs(), 600);

        stream.set_read_limit(LIMIT);
        assert_eq!(stream.read_limit(), LIMIT);
        let started = Instant::now();
        assert_eq!(stream.read_u8().await.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed().as_secs(), 90);
    }

    #[tokio::test]
    async fn a_read_past_the_budget_fails() {
        let (ours, mut theirs) = tokio::io::duplex(64);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        theirs.write_all(&[7u8; 10]).await.unwrap();
        stream.set_read_budget(Some(12));
        let mut buf = [0u8; 10];
        stream.read_exact(&mut buf).await.unwrap();
        theirs.write_all(&[7u8; 10]).await.unwrap();
        let err = stream.read_exact(&mut buf).await.unwrap_err();
        assert!(err.to_string().contains("more than was asked"), "{err}");
        stream.set_read_budget(None);
        theirs.write_all(&[7u8; 10]).await.unwrap();
        assert!(stream.read_u8().await.is_ok(), "no limit again");
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_stops_reading_ends_the_write() {
        let (ours, _theirs) = tokio::io::duplex(8);
        let mut stream = IdleTimeout::new(ours, LIMIT);
        let err = stream.write_all(&[0u8; 64]).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_shutdown_ends_with_timeout() {
        struct HungShutdown;
        impl AsyncRead for HungShutdown {
            fn poll_read(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Pending
            }
        }
        impl AsyncWrite for HungShutdown {
            fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
                Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                Poll::Pending
            }
        }
        let mut stream = IdleTimeout::new(HungShutdown, LIMIT);
        let err = stream.shutdown().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
