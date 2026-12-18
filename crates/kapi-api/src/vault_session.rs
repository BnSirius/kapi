//! Vault session ownership, serialized lifecycle guard, generation tokens, and three-phase
//! `lock → IO → revalidate` barrier execution.
//!
//! `VaultSession` hides both the API serialization mutex (`ReMutex`) and the async `lifecycle`
//! mutex behind capability methods and [`LifecycleGuard`]:
//! - No caller outside [`AppState`] can invoke `unlock`, `unlock_with_device`, or `lock` without
//!   first acquiring [`AppState::lifecycle`].
//! - Every unlock produces a monotonically increasing [`UnlockGen`] stored on [`Live`].
//! - Lock-and-plan → unlocked IO → relock-verify-commit/send flows share [`three_phase_async`],
//!   [`three_phase_gated`], and [`gated`].
use crate::http::{Ctx, Fail, R};
use crate::runner::SummaryBackend;
use crate::sessions::lock;
use crate::state::{AppState, OpenFail};
use crate::util::{raw_json, set_header, Resp};
use kapi_store::ingest::Ingest;
use kapi_store::{Database, Vault};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

/// Monotonically increasing identifier of one unlocked vault session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnlockGen(pub u64);

/// The unlocked services; replaced wholesale on every unlock.
pub struct Live {
    pub gen: UnlockGen,
    pub db: Arc<Database>,
    pub ingest: Arc<Ingest>,
    /// The 4.1 summary jobs of this unlock; dropped (and cleared) with the vault lock.
    pub summaries: Arc<dyn SummaryBackend>,
}

/// Re-entrant API serialization mutex (the reference's vault `RLock`): handlers hold it for
/// their whole synchronous operation and never across an `.await`. Lock order is always
/// `mutex` → vault/database locks; nothing takes `mutex` inside a database closure.
#[derive(Default)]
struct ReMutex {
    state: Mutex<(Option<ThreadId>, usize)>,
    free: Condvar,
}

struct ReGuard<'a>(&'a ReMutex);

impl ReMutex {
    fn lock(&self) -> ReGuard<'_> {
        let me = std::thread::current().id();
        let mut state = lock(&self.state);
        loop {
            match state.0 {
                None => {
                    *state = (Some(me), 1);
                    break;
                }
                Some(owner) if owner == me => {
                    state.1 += 1;
                    break;
                }
                Some(_) => {
                    state = self.free.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        ReGuard(self)
    }

    fn try_lock(&self) -> Option<ReGuard<'_>> {
        let me = std::thread::current().id();
        let mut state = lock(&self.state);
        match state.0 {
            None => *state = (Some(me), 1),
            Some(owner) if owner == me => state.1 += 1,
            Some(_) => return None,
        }
        Some(ReGuard(self))
    }
}

impl Drop for ReGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.1 -= 1;
        if state.1 == 0 {
            state.0 = None;
            self.0.free.notify_one();
        }
    }
}

/// Encapsulates the API serialization mutex, lifecycle lock, active [`Live`] state, and
/// monotonic [`UnlockGen`] counter.
#[derive(Default)]
pub struct VaultSession {
    mutex: ReMutex,
    lifecycle: tokio::sync::Mutex<()>,
    live: Mutex<Option<Arc<Live>>>,
    closing: AtomicBool,
    next_gen: AtomicU64,
}

impl VaultSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_mutex<T>(&self, work: impl FnOnce() -> T) -> T {
        let _guard = self.mutex.lock();
        work()
    }

    pub fn try_with_mutex<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let _guard = self.mutex.try_lock()?;
        Some(work())
    }

    pub fn live(&self, vault: &Vault) -> Option<Arc<Live>> {
        if self.closing.load(Ordering::SeqCst) || vault.is_locked() {
            return None;
        }
        lock(&self.live).clone()
    }

    pub(crate) fn current_live(&self) -> Option<Arc<Live>> {
        lock(&self.live).clone()
    }

    pub(crate) fn next_generation(&self) -> UnlockGen {
        UnlockGen(self.next_gen.fetch_add(1, Ordering::SeqCst) + 1)
    }

    pub(crate) fn install_live(&self, live: Arc<Live>) {
        *lock(&self.live) = Some(live);
    }

    pub(crate) fn take_live(&self) -> Option<Arc<Live>> {
        lock(&self.live).take()
    }

    pub(crate) fn set_closing(&self, closing: bool) {
        self.closing.store(closing, Ordering::SeqCst);
    }

    pub(crate) async fn lock_lifecycle(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lifecycle.lock().await
    }
}

/// Proof that the caller holds the serialized vault lifecycle mutex.
///
/// `unlock`, `unlock_with_device`, and `lock` exist only on this guard so no caller can run
/// lifecycle transitions without holding the lifecycle lock.
pub struct LifecycleGuard<'a> {
    state: &'a Arc<AppState>,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> LifecycleGuard<'a> {
    pub(crate) fn new(state: &'a Arc<AppState>, guard: tokio::sync::MutexGuard<'a, ()>) -> Self {
        Self {
            state,
            _guard: guard,
        }
    }

    pub async fn unlock(&self, password: &str) -> Result<(), OpenFail> {
        self.state.unlock_under_lifecycle(password).await
    }

    pub async fn unlock_with_device(&self) -> Result<(), OpenFail> {
        self.state.unlock_with_device_under_lifecycle().await
    }

    pub async fn lock(&self, user_requested: bool) {
        self.state.lock_under_lifecycle(user_requested).await;
    }
}

/// Runs a synchronous section on the blocking pool; a panic or join error is a `500`.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Fail> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fail::new(500))
}

/// Runs a fallible synchronous handler section on the blocking pool with cloned `state` and `ctx`.
pub async fn blocking_ctx<T: Send + 'static>(
    state: &Arc<AppState>,
    ctx: &Arc<Ctx>,
    work: impl FnOnce(&Arc<AppState>, &Ctx) -> Result<T, Fail> + Send + 'static,
) -> Result<T, Fail> {
    let (state, ctx) = (Arc::clone(state), Arc::clone(ctx));
    blocking(move || work(&state, &ctx)).await?
}

/// Result of Phase 1 (locked planning) of a three-phase barrier.
pub enum PlanStep<Done, Io> {
    /// Planning already produced the final outcome; Phase 2 and Phase 3 are skipped.
    Done(Done),
    /// Release the API mutex and run Phase 2 (unlocked I/O) with `Io`.
    Io(Io),
}

/// Result of Phase 2 (unlocked I/O) of an async three-phase barrier.
pub enum IoStep<Done, Commit> {
    /// I/O produced the final outcome without needing a locked Phase 3 commit.
    Done(Done),
    /// Re-acquire the API mutex and run Phase 3 (re-verify & commit) with `Commit`.
    Commit(Commit),
}

/// Asynchronous three-phase barrier (`lock-and-plan → unlocked async IO → relock-verify-commit`).
pub async fn three_phase_async<Snap, Io, Fetched, Out, Fut>(
    state: &Arc<AppState>,
    ctx: &Arc<Ctx>,
    plan: impl FnOnce(&Arc<AppState>, &Ctx) -> Result<PlanStep<Out, (Snap, Io)>, Fail> + Send + 'static,
    io: impl FnOnce(Io) -> Fut,
    commit: impl FnOnce(&Arc<AppState>, &Ctx, Snap, Fetched) -> Result<Out, Fail> + Send + 'static,
) -> Result<Out, Fail>
where
    Snap: Send + 'static,
    Io: Send + 'static,
    Fetched: Send + 'static,
    Out: Send + 'static,
    Fut: Future<Output = Result<IoStep<Out, Fetched>, Fail>>,
{
    let (snap, work) =
        match blocking_ctx(state, ctx, move |s, c| s.with_state(|| plan(s, c))).await? {
            PlanStep::Done(out) => return Ok(out),
            PlanStep::Io(pair) => pair,
        };
    let fetched = match io(work).await? {
        IoStep::Done(out) => return Ok(out),
        IoStep::Commit(data) => data,
    };
    blocking_ctx(state, ctx, move |s, c| {
        s.with_state(|| commit(s, c, snap, fetched))
    })
    .await
}

/// Response payload sent through the [`gated`] policy send barrier.
pub struct GatedResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub headers: Vec<(&'static str, &'static str)>,
}

/// Drops a registered send at the first body poll that yields data: the hand-off to hyper.
struct GuardedBody {
    inner: axum::body::Body,
    guard: Option<crate::stream::SendGuard>,
}

impl http_body::Body for GuardedBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, axum::Error>>> {
        let polled = std::pin::Pin::new(&mut self.inner).poll_frame(cx);
        if polled.is_ready() {
            self.guard.take();
        }
        polled
    }
}

/// The reference `MediaResponse`: register BEFORE the final policy read under the API mutex; a
/// failed read answers with the original status and a fixed detail (`401`/`403`/`503` keep theirs,
/// G9: others read `bulunamadı`); the registration ends at hand-off.
pub async fn gated(
    state: &Arc<AppState>,
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    headers: &[(&str, &str)],
    valid: impl FnOnce(&Arc<AppState>) -> Result<(), Fail> + Send + 'static,
) -> R {
    let guard = state.policy_sends.begin();
    let checker = Arc::clone(state);
    let checked = blocking(move || checker.with_state(|| valid(&checker))).await?;
    let mut response = match checked {
        Err(fail) => {
            let text = match fail.status {
                401 | 403 | 503 => None,
                _ => Some("bulunamadı"),
            };
            let mut failure = Fail::new(fail.status);
            failure.text = text;
            failure.into_response(false)
        }
        Ok(()) => {
            let mut response = raw_json(status, body);
            set_header(&mut response, "content-type", content_type);
            for (name, value) in headers {
                set_header(&mut response, name, value);
            }
            response
        }
    };
    let (parts, inner) = response.into_parts();
    response = Resp::from_parts(
        parts,
        axum::body::Body::new(GuardedBody {
            inner,
            guard: Some(guard),
        }),
    );
    Ok(response)
}

/// Asynchronous three-phase barrier whose final phase sends an HTTP response through [`gated`].
pub async fn three_phase_gated<Check, Io, Fut>(
    state: &Arc<AppState>,
    ctx: &Arc<Ctx>,
    plan: impl FnOnce(&Arc<AppState>, &Ctx) -> Result<PlanStep<(GatedResponse, Check), Io>, Fail>
        + Send
        + 'static,
    io: impl FnOnce(Io) -> Fut,
    verify: impl FnOnce(&Arc<AppState>, &Ctx, &Check) -> Result<(), Fail> + Send + 'static,
) -> R
where
    Check: Send + 'static,
    Io: Send + 'static,
    Fut: Future<Output = Result<(GatedResponse, Check), Fail>>,
{
    let (payload, check) =
        match blocking_ctx(state, ctx, move |s, c| s.with_state(|| plan(s, c))).await? {
            PlanStep::Done(ready) => ready,
            PlanStep::Io(work) => io(work).await?,
        };
    let check_ctx = Arc::clone(ctx);
    gated(
        state,
        payload.status,
        payload.content_type,
        payload.body,
        &payload.headers,
        move |s| verify(s, &check_ctx, &check),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Config;
    use kapi_store::{KdfParams, Vault};

    const TEST_KDF: KdfParams = KdfParams {
        opslimit: 1,
        memlimit: 8192,
    };
    const PASS: &str = "sentetik-parola-1234";

    #[tokio::test(flavor = "multi_thread")]
    async fn unlock_gen_advances_monotonically_and_three_phase_async_drops_mutex_during_io() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(dir.path(), PASS, TEST_KDF).unwrap();
        vault.lock();
        let state = AppState::new(vault, Config::new(dir.path()));
        let ctx = Arc::new(Ctx {
            method: "GET".into(),
            path: "/v1/test".into(),
            query: crate::util::Query::parse(""),
            headers: axum::http::HeaderMap::new(),
            body: bytes::Bytes::new(),
            peer: "127.0.0.1".into(),
            scheme: "http",
            params: Vec::new(),
            owner_read: false,
            policy: None,
        });

        let gen1 = {
            let lc = state.lifecycle().await;
            lc.unlock(PASS).await.unwrap();
            state.live().unwrap().gen
        };
        assert_eq!(gen1, UnlockGen(1));

        let io_state = Arc::clone(&state);
        let outcome = three_phase_async(
            &state,
            &ctx,
            |s, _| Ok(PlanStep::Io((s.require_unlocked()?.gen, ()))),
            move |()| async move {
                let probe = Arc::clone(&io_state);
                let acquired = std::thread::spawn(move || probe.try_with_state(|| true))
                    .join()
                    .unwrap();
                assert_eq!(acquired, Some(true));
                let lc = io_state.lifecycle().await;
                lc.lock(true).await;
                lc.unlock(PASS).await.unwrap();
                Ok(IoStep::Commit(()))
            },
            |s, _, planned_gen, ()| {
                if s.require_unlocked()?.gen != planned_gen {
                    return Err(Fail::new(409));
                }
                Ok(())
            },
        )
        .await;
        assert_eq!(outcome.unwrap_err().status, 409);
        assert_eq!(state.live().unwrap().gen, UnlockGen(2));
        state.shutdown().await;
    }
}
