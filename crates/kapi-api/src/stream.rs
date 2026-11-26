//! SSE `/v1/stream` and the policy send barrier (Python `api/stream.py` + the stream handler).
//!
//! **Send boundary.** The Python server validates a frame *after encoding, right before the
//! ASGI `send`*. Here the equivalent hand-off instant is `Body::poll_frame` returning the
//! frame to hyper: the body registers the write in [`PolicySends`] **before** the final
//! policy read, validates (blocking pool, under the API mutex) and only then returns the
//! frame, deregistering at the same instant. A policy mutation that has committed waits in
//! [`PolicySends::drain`] for every write that registered before the drain's snapshot, so
//! once the mutation's ACK is handed over no stale frame can still be handed over (F01/F10).
//! A frame that fails validation is discarded and the stream closes.
//!
//! `SEND_TIMEOUT` (a client that does not read) is enforced on the socket by
//! [`crate::serve::StallGuard`] (no write progress for 2 s drops the connection) plus the
//! 64-frame subscriber queue, which closes a slow subscriber without affecting the others.
use crate::bridge::{device_fields, kview, KView};
use crate::bus::{Message, Subscription};
use crate::http::Fail;
use crate::sessions::lock;
use crate::state::{dbf, frame, AppState};
use crate::util::Resp;
use axum::body::Body;
use axum::http::{header, HeaderValue, Response};
use bytes::Bytes;
use http_body::Frame;
use kapi_store::ingest::Ingest;
use kapi_store::queries;
use kapi_store::views::View as StoreView;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

pub const SEND_TIMEOUT: Duration = Duration::from_secs(2);
pub const POLICY_BARRIER_TIMEOUT: Duration = Duration::from_secs(4);
pub const STREAMS_PER_IDENTITY: usize = 4;

/// The barrier timed out: the ACK must not be sent and the connection is aborted.
#[derive(Debug, PartialEq, Eq)]
pub struct BarrierTimeout;

#[derive(Default)]
struct SendsInner {
    pending: Mutex<HashSet<u64>>,
    next: AtomicU64,
    changed: Notify,
}

/// Loop-owned in-flight writes; streams never wait for one another.
#[derive(Clone, Default)]
pub struct PolicySends(Arc<SendsInner>);

/// One registered in-flight write; dropping it is the hand-off.
pub struct SendGuard {
    inner: Arc<SendsInner>,
    id: u64,
}

impl Drop for SendGuard {
    fn drop(&mut self) {
        lock(&self.inner.pending).remove(&self.id);
        self.inner.changed.notify_waiters();
    }
}

impl PolicySends {
    /// Register BEFORE the final policy read.
    pub fn begin(&self) -> SendGuard {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.pending).insert(id);
        SendGuard {
            inner: Arc::clone(&self.0),
            id,
        }
    }

    pub fn in_flight(&self) -> usize {
        lock(&self.0.pending).len()
    }

    /// Wait (concurrently, one bound for all) for the writes in flight *now*; later writes
    /// revalidate against the committed policy. Timeout = fail closed.
    pub async fn drain(&self) -> Result<(), BarrierTimeout> {
        let snapshot: HashSet<u64> = lock(&self.0.pending).clone();
        if snapshot.is_empty() {
            return Ok(());
        }
        let wait = async {
            loop {
                let mut notified = std::pin::pin!(self.0.changed.notified());
                notified.as_mut().enable();
                if lock(&self.0.pending).is_disjoint(&snapshot) {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(POLICY_BARRIER_TIMEOUT, wait)
            .await
            .map_err(|_| BarrierTimeout)
    }
}

enum Item {
    Data(String),
    Terminal(String),
}

struct Setup {
    state: Arc<AppState>,
    sub: Arc<Subscription>,
    identity: String,
    store_view: StoreView,
    view: KView,
    ingest: Arc<Ingest>,
    revision: u64,
}

impl Setup {
    fn valid(&self) -> bool {
        self.state.policy_valid(
            &self.identity,
            &self.ingest,
            self.revision,
            &self.store_view,
        )
    }

    /// Python `transform`: filter under the API mutex; revalidated again at the send boundary.
    fn transform(&self, message: Message) -> Option<Message> {
        let _guard = self.state.mutex.lock();
        if !self.valid() {
            self.sub.close();
            return None;
        }
        let live = self.state.live()?;
        let view = &self.view;
        let owner = view.id == "owner";
        match message.kind.as_str() {
            "event" => {
                let device = message.payload.get("device_id").and_then(Value::as_str);
                let name = device_fields(&live.db, view, device);
                if owner {
                    let mut payload = message.payload;
                    if let (Some(map), Some(name)) = (payload.as_object_mut(), name) {
                        map.insert("device_name".into(), Value::String(name));
                    }
                    return Some(Message::new("event", payload));
                }
                view.event_payload(&message.payload, name.as_deref())
                    .map(|payload| Message::new("event", payload))
            }
            "hello" => Some(message),
            _ if owner => Some(message),
            "now" => Some(Message::new("now", view.filter_now(&message.payload))),
            "usage" => {
                let rows: Vec<Value> = message
                    .payload
                    .as_array()?
                    .iter()
                    .filter(|item| {
                        view.usage_allowed(
                            item["kind"].as_str().unwrap_or(""),
                            item["name"].as_str().unwrap_or(""),
                        )
                    })
                    .cloned()
                    .collect();
                (!rows.is_empty()).then(|| Message::new("usage", Value::Array(rows)))
            }
            "status" => Some(Message::new("status", view.filter_status(&message.payload))),
            _ => None,
        }
    }

    async fn authorized(self: &Arc<Self>) -> bool {
        let this = Arc::clone(self);
        let valid = tokio::task::spawn_blocking(move || this.valid())
            .await
            .unwrap_or(false);
        if !valid {
            self.sub.close();
        }
        !self.sub.is_closed()
    }

    async fn shaped(self: &Arc<Self>, message: Message) -> Option<Message> {
        let this = Arc::clone(self);
        tokio::task::spawn_blocking(move || this.transform(message))
            .await
            .ok()
            .flatten()
    }
}

/// Python `LiveResponse.messages()`.
async fn produce(setup: Arc<Setup>, hello: Value, ping: Duration, tx: mpsc::Sender<Item>) {
    if !setup.sub.is_closed() && setup.authorized().await {
        if let Some(message) = setup.shaped(Message::new("hello", hello)).await {
            if !setup.sub.is_closed()
                && tx
                    .send(Item::Data(frame(&message.kind, &message.payload)))
                    .await
                    .is_err()
            {
                return;
            }
        }
    }
    loop {
        match tokio::time::timeout(ping, setup.sub.next()).await {
            Err(_) => {
                if !setup.authorized().await {
                    continue;
                }
                if tx.send(Item::Data(": ping\n\n".into())).await.is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Ok(Some(message)) => {
                // lock/overflow can overtake a completed queue read: never send an
                // already-dequeued content message after closure.
                if message.kind == "locked" {
                    let _ = tx
                        .send(Item::Terminal(frame(&message.kind, &message.payload)))
                        .await;
                    return;
                }
                if setup.sub.is_closed() || !setup.authorized().await {
                    continue;
                }
                if let Some(shaped) = setup.shaped(message.as_ref().clone()).await {
                    if !setup.sub.is_closed()
                        && tx
                            .send(Item::Data(frame(&shaped.kind, &shaped.payload)))
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

enum Phase {
    Waiting,
    Validating {
        check: JoinHandle<bool>,
        bytes: Bytes,
        guard: SendGuard,
    },
}

/// Releases the stream slot and the subscription when the response is dropped.
struct Cleanup {
    state: Arc<AppState>,
    identity: String,
    sub: Arc<Subscription>,
    producer: JoinHandle<()>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.sub.close();
        self.producer.abort();
        let mut streams = lock(&self.state.streams);
        if let Some(count) = streams.get_mut(&self.identity) {
            *count -= 1;
            if *count == 0 {
                streams.remove(&self.identity);
            }
        }
    }
}

pub struct SseBody {
    rx: mpsc::Receiver<Item>,
    phase: Phase,
    setup: Arc<Setup>,
    _cleanup: Cleanup,
}

impl http_body::Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        loop {
            match &mut self.phase {
                Phase::Waiting => match self.rx.poll_recv(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Ready(Some(Item::Terminal(text))) => {
                        let _guard = self.setup.state.policy_sends.begin();
                        return Poll::Ready(Some(Ok(Frame::data(Bytes::from(text)))));
                    }
                    Poll::Ready(Some(Item::Data(text))) => {
                        // Encoding is not a send boundary: register BEFORE the final read.
                        let guard = self.setup.state.policy_sends.begin();
                        let setup = Arc::clone(&self.setup);
                        let check = tokio::task::spawn_blocking(move || setup.valid());
                        self.phase = Phase::Validating {
                            check,
                            bytes: Bytes::from(text),
                            guard,
                        };
                    }
                },
                Phase::Validating { check, .. } => match Pin::new(check).poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(outcome) => {
                        let Phase::Validating { bytes, guard, .. } =
                            std::mem::replace(&mut self.phase, Phase::Waiting)
                        else {
                            continue;
                        };
                        if matches!(outcome, Ok(true)) && !self.setup.sub.is_closed() {
                            drop(guard); // hand-off
                            return Poll::Ready(Some(Ok(Frame::data(bytes))));
                        }
                        self.setup.sub.close();
                        drop(guard);
                    }
                },
            }
        }
    }
}

/// `GET /v1/stream`: subscribe BEFORE the snapshot so nothing between them is lost.
pub async fn stream_response(
    state: &Arc<AppState>,
    ctx: Arc<crate::http::Ctx>,
) -> Result<Resp, Fail> {
    let sub = Arc::new(state.bus.subscribe());
    let snapshot = {
        let (state, sub, ctx) = (Arc::clone(state), Arc::clone(&sub), Arc::clone(&ctx));
        tokio::task::spawn_blocking(move || -> Result<_, Fail> {
            let _guard = state.mutex.lock();
            let info = state.authorize(&ctx, "read", &[])?;
            let live = state.require_unlocked()?;
            let store_view = state.view_for(&live, &info)?;
            let view = kview(&store_view)?;
            sub.set_principal(&info.id);
            // F10: the generation is captured with the snapshot, under the same mutex.
            let revision = live.ingest.privacy_revision();
            let status = state.status()?;
            let now = queries::now(&live.db, || state.clock()).map_err(dbf)?;
            let now = serde_json::to_value(&now).map_err(|_| Fail::new(500))?;
            let hello =
                json!({"now": view.filter_now(&now), "status": view.filter_status(&status)});
            Ok((
                info.id,
                store_view,
                view,
                live.ingest.clone(),
                revision,
                hello,
            ))
        })
        .await
        .map_err(|_| Fail::new(500))
    };
    let (identity, store_view, view, ingest, revision, hello) = match snapshot.and_then(|r| r) {
        Ok(parts) => parts,
        Err(fail) => {
            sub.close();
            return Err(fail);
        }
    };
    {
        let mut streams = lock(&state.streams);
        if streams.get(&identity).copied().unwrap_or(0) >= STREAMS_PER_IDENTITY {
            drop(streams);
            sub.close();
            return Err(Fail::new(429));
        }
        *streams.entry(identity.clone()).or_insert(0) += 1;
    }
    let setup = Arc::new(Setup {
        state: Arc::clone(state),
        sub: Arc::clone(&sub),
        identity: identity.clone(),
        store_view,
        view,
        ingest,
        revision,
    });
    let (tx, rx) = mpsc::channel(1);
    let producer = tokio::spawn(produce(
        Arc::clone(&setup),
        hello,
        state.cfg.ping_interval,
        tx,
    ));
    let body = SseBody {
        rx,
        phase: Phase::Waiting,
        setup,
        _cleanup: Cleanup {
            state: Arc::clone(state),
            identity,
            sub,
            producer,
        },
    };
    let mut response = Response::new(Body::new(body));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}
