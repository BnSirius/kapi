//! The TCP front end: hyper HTTP/1.1 over `App::handle`, with a write-stall guard.
//!
//! No TLS, proxy headers only from `--trusted-proxy` peers (6.5; else ignored, G11), no server header, no access
//! log. The stall guard is the socket-level half of `SEND_TIMEOUT`: if a write makes no
//! progress for 2 s (a client that does not read) the connection is dropped.
use crate::app::App;
use crate::stream::SEND_TIMEOUT;
use axum::body::Body;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Sleep;

pub struct StallGuard<T> {
    inner: T,
    stall: Option<Pin<Box<Sleep>>>,
    limit: Duration,
}

impl<T> StallGuard<T> {
    pub fn new(inner: T, limit: Duration) -> Self {
        Self {
            inner,
            stall: None,
            limit,
        }
    }
    fn pending<R>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<R>> {
        let limit = self.limit;
        let sleep = self
            .stall
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        if sleep.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "write stalled",
            )));
        }
        Poll::Pending
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallGuard<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallGuard<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(result) => {
                self.stall = None;
                Poll::Ready(result)
            }
            Poll::Pending => self.pending(cx),
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_flush(cx) {
            Poll::Ready(result) => {
                self.stall = None;
                Poll::Ready(result)
            }
            Poll::Pending => self.pending(cx),
        }
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write_vectored(cx, bufs) {
            Poll::Ready(result) => {
                self.stall = None;
                Poll::Ready(result)
            }
            Poll::Pending => self.pending(cx),
        }
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

/// K2: reply for connections refused by the global cap.
const OVERLOAD_RESPONSE: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 5\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
/// At most this many 503 replies are in flight at once; beyond it the socket is just closed.
const REJECT_SLOTS: usize = 32;
const REJECT_TIMEOUT: Duration = Duration::from_secs(1);

/// Serve until `shutdown` resolves; open connections are dropped with the listener loop.
pub async fn serve(
    app: App,
    listener: TcpListener,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let mut connections = JoinSet::new();
    // N2: global cap on simultaneous connections; over the cap see K2 below.
    let slots = Arc::new(Semaphore::new(app.state.cfg.network.max_connections.max(1)));
    let rejects = Arc::new(Semaphore::new(REJECT_SLOTS));
    tokio::pin!(shutdown);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(_) => continue,
            },
            () = &mut shutdown => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => continue,
        };
        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
            // K2: over the cap answer a minimal 503. Bounded: a few rejection slots, a 1 s
            // deadline, one non-blocking write of a tiny reply, then one read so closing does
            // not reset the connection and lose the reply. No slot left: just close the socket.
            if let Ok(reject) = Arc::clone(&rejects).try_acquire_owned() {
                connections.spawn(async move {
                    let _reject = reject;
                    let _ = tokio::time::timeout(REJECT_TIMEOUT, async {
                        let _ = stream.writable().await;
                        let _ = stream.try_write(OVERLOAD_RESPONSE);
                        let _ = stream.readable().await;
                        let _ = stream.try_read(&mut [0u8; 1024]);
                    })
                    .await;
                });
            }
            continue;
        };
        let app = app.clone();
        connections.spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
                let app = app.clone();
                async move {
                    app.handle(request.map(Body::new), Some(peer.ip()))
                        .await
                        .map_err(|_| io::Error::other("connection aborted"))
                }
            });
            let io = TokioIo::new(StallGuard::new(stream, SEND_TIMEOUT));
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .max_buf_size(16 * 1024)
                .serve_connection(io, service)
                .await;
        });
    }
    Ok(())
}
