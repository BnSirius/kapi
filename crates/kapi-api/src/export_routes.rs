//! `GET /v1/export` (P.5): the owner's data as a streamed download (docs/DISA-AKTARMA.md).
//!
//! * Owner only: `admin` scope on the owner view (a panel session qualifies); every other view
//!   reads `404`, a token without `admin` `403`, no credentials `401`.
//! * What leaves is decided by the store's allow list (`kapi_store::export::POLICY`), never here.
//! * One export at a time (`409 EXPORT_BUSY`) and a per-minute budget (`429` + `Retry-After`).
//! * The body is produced page by page on the blocking pool and handed to hyper through a tiny
//!   bounded channel: a slow client slows the producer (no full result in memory), a client
//!   that goes away drops the receiver and the producer stops at its next send. The producer
//!   re-checks before every chunk that the credential is still valid and the vault still the
//!   same unlock; otherwise it aborts the body (the connection is reset, the file is visibly
//!   truncated: an NDJSON export without its `end` line is incomplete).
use crate::http::{Ctx, Fail, R};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::sessions::{Admission, AdmissionGuard};
use crate::state::{dbf, AppState, Live, UnlockGen};
use crate::vault_session::{blocking as run_blocking, blocking_ctx as blocking};
use axum::body::Body;
use axum::http::{header, HeaderValue, Response};
use bytes::Bytes;
use http_body::Frame;
use kapi_model::Utc;
use kapi_store::export::{Export, Format, Kind, Options};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::mpsc;

/// Chunks that may wait between the producer and hyper.
const QUEUE: usize = 2;
/// Longest accepted query value (all legitimate values are far shorter).
const MAX_PARAM: usize = 64;

/// Data export (`GET /v1/export`, P.5): token bucket settings (`burst`, refilled at `rate` per
/// second); only one export runs at a time. Tests widen it.
#[derive(Clone, Debug)]
pub struct ExportConfig {
    pub burst: f64,
    pub rate: f64,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            burst: 5.0,
            rate: 5.0 / 60.0,
        }
    }
}

/// The one running data export (`409 EXPORT_BUSY` for a second) and the per-minute budget.
pub struct ExportState {
    pub active: Admission,
    pub budget: Admission,
}

impl ExportState {
    pub fn new(cfg: &ExportConfig) -> Self {
        Self {
            active: Admission::new(1.0e9, 0.0, 1),
            budget: Admission::new(cfg.burst, cfg.rate, usize::MAX),
        }
    }
}

pub(crate) struct Params {
    pub format: Format,
    pub kind: Option<Kind>,
    pub start: Option<Utc>,
    pub end: Option<Utc>,
}

fn value<'a>(ctx: &'a Ctx, name: &str) -> Result<Option<&'a str>, Fail> {
    match ctx.query.get(name) {
        Some(text) if text.chars().count() > MAX_PARAM => Err(Fail::query_invalid()),
        other => Ok(other),
    }
}

fn instant(ctx: &Ctx, name: &str) -> Result<Option<Utc>, Fail> {
    value(ctx, name)?
        .map(|text| Utc::parse(text).map_err(|_| Fail::coded(400, crate::codes::EXPORT_RANGE)))
        .transpose()
}

/// Strict query validation: an unknown value is `400` with its own code, never a default.
pub(crate) fn parse(ctx: &Ctx) -> Result<Params, Fail> {
    crate::stats_routes::only(ctx, &["format", "kind", "start", "end"])?;
    let format = match value(ctx, "format")? {
        None => Format::Ndjson,
        Some(text) => {
            Format::parse(text).ok_or_else(|| Fail::coded(400, crate::codes::EXPORT_FORMAT))?
        }
    };
    let kind = match value(ctx, "kind")? {
        None => None,
        Some(text) => {
            Some(Kind::parse(text).ok_or_else(|| Fail::coded(400, crate::codes::EXPORT_KIND))?)
        }
    };
    if format == Format::Csv && kind.is_none() {
        return Err(Fail::coded(400, crate::codes::EXPORT_KIND));
    }
    let (start, end) = (instant(ctx, "start")?, instant(ctx, "end")?);
    if let (Some(first), Some(last)) = (start, end) {
        if first >= last {
            return Err(Fail::coded(400, crate::codes::EXPORT_RANGE));
        }
    }
    Ok(Params {
        format,
        kind,
        start,
        end,
    })
}

type Item = Result<Bytes, std::io::Error>;

/// The streamed response body: the receiving end of the producer's channel. Dropping it (the
/// client left, the connection was reset) closes the channel and stops the producer.
struct ExportBody {
    rx: mpsc::Receiver<Item>,
}

impl http_body::Body for ExportBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.rx
            .poll_recv(cx)
            .map(|item| item.map(|chunk| chunk.map(Frame::data)))
    }
}

/// Is this export still allowed to continue? (credential alive, same unlock.)
fn still_valid(state: &AppState, gen: UnlockGen, identity: &str) -> bool {
    state.stream_valid(identity) && state.live().is_some_and(|now| now.gen == gen)
}

fn produce(
    state: Arc<AppState>,
    live: Arc<Live>,
    identity: String,
    mut export: Export,
    tx: mpsc::Sender<Item>,
    _active: AdmissionGuard,
) {
    loop {
        if tx.is_closed() {
            return;
        }
        let chunk = if still_valid(&state, live.gen, &identity) {
            export.next_chunk(&live.db).map_err(|_| ())
        } else {
            Err(())
        };
        match chunk {
            Ok(Some(bytes)) => {
                if tx.blocking_send(Ok(Bytes::from(bytes))).is_err() {
                    return;
                }
            }
            Ok(None) => return,
            Err(()) => {
                // Fixed text only: nothing about the vault reaches the client.
                let _ = tx.blocking_send(Err(std::io::Error::other("export aborted")));
                return;
            }
        }
    }
}

/// `GET /v1/export?format=ndjson|csv&kind=<kind>&start=<ts>&end=<ts>`.
pub async fn export(state: &Arc<AppState>, ctx: Arc<Ctx>) -> R {
    let (live, identity, params) = blocking(state, &ctx, |state, ctx| {
        state.with_state(|| {
            let auth = OwnerGate::admin(state, ctx, OwnerDenied::NotFound)?;
            Ok((auth.live, auth.info.id, parse(ctx)?))
        })
    })
    .await?;
    // One at a time first (a clear 409), then the per-minute budget (a 429 with a hint).
    let active = state
        .export
        .active
        .acquire()
        .ok_or_else(|| Fail::coded(409, crate::codes::EXPORT_BUSY))?;
    if state.export.budget.acquire().is_none() {
        return Err(Fail::with(429, "retry-after", "12"));
    }
    let now = state.clock();
    let options = Options {
        format: params.format,
        kind: params.kind,
        start: params.start,
        end: params.end,
        now,
    };
    let export = {
        let live = Arc::clone(&live);
        run_blocking(move || {
            // No API mutex: the counts are short reads of their own (the vault lock still
            // answers `Locked` -> 503).
            Export::new(&live.db, options).map_err(dbf)
        })
        .await??
    };
    let (format, filename) = (export.format(), filename(&export, params.kind));
    let (tx, rx) = mpsc::channel(QUEUE);
    {
        let (state, live) = (Arc::clone(state), Arc::clone(&live));
        // Detached on purpose: it ends by itself when the channel closes or the data runs out.
        std::mem::drop(tokio::task::spawn_blocking(move || {
            produce(state, live, identity, export, tx, active)
        }));
    }
    let mut response = Response::new(Body::new(ExportBody { rx }));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(format.content_type()),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // The name is built from digits, ASCII letters and `-_.` only.
    if let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

fn filename(export: &Export, kind: Option<Kind>) -> String {
    let base = export.filename();
    match kind {
        None => base,
        Some(kind) => match base.rsplit_once('.') {
            Some((stem, extension)) => format!("{stem}-{}.{extension}", kind.name()),
            None => base,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Query;
    use axum::http::HeaderMap;

    fn ctx(query: &str) -> Ctx {
        Ctx {
            method: "GET".into(),
            path: "/v1/export".into(),
            query: Query::parse(query),
            headers: HeaderMap::new(),
            body: Bytes::new(),
            peer: "127.0.0.1".into(),
            scheme: "http",
            params: Vec::new(),
            owner_read: false,
            policy: None,
        }
    }

    fn code(result: Result<Params, Fail>) -> Option<&'static str> {
        result.err().and_then(|fail| fail.code)
    }

    #[test]
    fn the_query_is_validated_strictly() {
        let ok = parse(&ctx("")).unwrap();
        assert_eq!(ok.format, Format::Ndjson);
        assert!(ok.kind.is_none());
        assert_eq!(code(parse(&ctx("format=xml"))), Some("EXPORT_FORMAT"));
        assert_eq!(code(parse(&ctx("format="))), Some("EXPORT_FORMAT"));
        assert_eq!(code(parse(&ctx("format=NDJSON"))), Some("EXPORT_FORMAT"));
        assert_eq!(code(parse(&ctx("kind=nope"))), Some("EXPORT_KIND"));
        assert_eq!(code(parse(&ctx("format=csv"))), Some("EXPORT_KIND"));
        assert!(parse(&ctx("format=csv&kind=event")).is_ok());
        assert_eq!(code(parse(&ctx("start=yesterday"))), Some("EXPORT_RANGE"));
        assert_eq!(
            code(parse(&ctx(
                "start=2026-01-02T00:00:00Z&end=2026-01-01T00:00:00Z"
            ))),
            Some("EXPORT_RANGE")
        );
        assert_eq!(
            code(parse(&ctx(
                "start=2026-01-01T00:00:00Z&end=2026-01-01T00:00:00Z"
            ))),
            Some("EXPORT_RANGE")
        );
        // a naive time has no zone: refused, never guessed
        assert_eq!(
            code(parse(&ctx("start=2026-01-01T00:00:00"))),
            Some("EXPORT_RANGE")
        );
        let long = "x".repeat(65);
        assert!(parse(&ctx(&format!("kind={long}"))).is_err());
    }

    #[test]
    fn unknown_query_parameters_are_rejected() {
        for bad in ["formt=csv", "format=csv&kind=event&extra=1"] {
            let fail = parse(&ctx(bad)).err().expect(bad);
            assert_eq!(fail.status, 400, "{bad}");
            assert_eq!(fail.code, Some(crate::codes::QUERY_INVALID), "{bad}");
        }
        for ok in [
            "",
            "format=csv&kind=event",
            "format=ndjson&kind=event&start=2026-01-01T00:00:00Z&end=2026-01-02T00:00:00Z",
        ] {
            assert!(parse(&ctx(ok)).is_ok(), "{ok}");
        }
    }
}
