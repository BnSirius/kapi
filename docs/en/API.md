# kapi External API Reference

[Türkçe](../API-SOZLESMESI.md) | English

This document is the English reference for kapi's HTTP API, real-time SSE stream, error contract, and CLI. The full Turkish specification lives in [docs/API-SOZLESMESI.md](../API-SOZLESMESI.md); whenever a detail is omitted here, the Rust server source (`crates/kapi-api`) and the machine-readable OpenAPI schema are authoritative.

## Contents

1. [Overview and machine-readable schema](#1-overview-and-machine-readable-schema)
2. [Transport, host validation, trusted proxies, and `/public/*` CORS](#2-transport-host-validation-trusted-proxies-and-public-cors)
3. [Authentication, token scopes, and view binding](#3-authentication-token-scopes-and-view-binding)
4. [Request limits, rate limits, body limits, and vault lock behaviour](#4-request-limits-rate-limits-body-limits-and-vault-lock-behaviour)
5. [Endpoint reference](#5-endpoint-reference)
6. [Error format and key status/error codes](#6-error-format-and-key-statuserror-codes)
7. [Real-time SSE stream (`GET /v1/stream`)](#7-real-time-sse-stream-get-v1stream)
8. [CLI commands and configuration](#8-cli-commands-and-configuration)

---

## 1. Overview and machine-readable schema

* **OpenAPI 3.1.0 schema:** [spec/openapi/kapi.json](../../spec/openapi/kapi.json) is the single source of truth for the Rust server (`crates/kapi-api`). It documents **196 operations across 167 paths**, including `operationId`, authentication metadata (`x-kapi-auth` and `security`), parameters, request body schemas and byte limits (`x-kapi-body-limit`), success responses, and error status codes.
* **Error code registry:** [spec/openapi/error-codes.json](../../spec/openapi/error-codes.json) lists all **172** stable machine-readable error codes with their HTTP status, meaning, and routes.
* **Runtime schema endpoint:** `/openapi.json` is **not** served by the Rust binary (`404 NOT_FOUND`). Interactive docs (Swagger/ReDoc) are disabled.
* **Supporting artifacts:** [spec/openapi/wire-models.json](../../spec/openapi/wire-models.json) (wire model JSON Schemas), [spec/openapi/panel-assets.json](../../spec/openapi/panel-assets.json) (embedded `/panel` assets), and [spec/openapi/app-assets.json](../../spec/openapi/app-assets.json) (embedded `/app` assets).

---

## 2. Transport, host validation, trusted proxies, and `/public/*` CORS

* **Protocol & default bind:** HTTP/1.1 on `127.0.0.1:8765`, no URL path prefix, no trailing-slash redirects (`/v1/status/` → `404`, while both `/panel` and `/panel/`, `/app` and `/app/`, `/reviews` and `/reviews/` are registered). TLS is not built in; expose remotely only behind a TLS-terminating reverse proxy.
* **Methods:** Only registered methods are accepted. Unsupported methods return `405` with an `Allow` header. `HEAD` is not supported on any endpoint. Under `/public/*`, method checking runs before lock and view checks so `405` + `Allow: GET` never leaks vault lock or public view state.
* **Encoding & strict types:** Requests and responses are UTF-8 JSON (`Content-Type: application/json`; parameters after `;` are ignored). Wrong or missing `Content-Type` returns `400 BAD_CONTENT_TYPE` (never `415`). Owner/admin write endpoints reject unknown fields (`400 FIELD_UNKNOWN`) and enforce strict JSON types (strings are not coerced to integers or booleans).
* **Query parameters:** Unknown query parameters are rejected with `400 QUERY_INVALID` on `/v1/timeline`, `/v1/summary`, `/v1/stats/*`, `/v1/wrapped/*`, `/v1/discover/*`, `/v1/image/events/{event_id}`, `/v1/image/discover/{kind}/{tmdb_id}`, `/v1/media/events/{event_id}/detail`, `/v1/media/{id}*`, `/v1/search`, `/v1/reviews*`, `/public/reviews`, `/v1/export`, `/v1/changes`, `/v1/webhooks*`, `/v1/sources/health`, `/v1/system/*`, `/v1/backups*`, `/v1/games/scrobble/validate`, and `/v1/ingest/*` (where no query parameters are accepted). Repeated parameters use the last value unless rejected.
* **Timestamps:** Input timestamps (`start`, `end`) must include a timezone offset or `Z` (naive timestamps → `400`). Output formats:
  1. Domain models (`Event`, `NowState`, `SourceStatus.last_sync`, media): `YYYY-MM-DDTHH:MM:SS[.ffffff]Z` (fractional seconds only when non-zero).
  2. Usage/cursors/pause (`usage[].hour`, `paused_until`, cursor payloads): `YYYY-MM-DDTHH:MM:SS.ffffffZ` (always 6-digit microseconds).
  3. Token metadata (`GET /v1/tokens`): `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00`.
* **Security headers:** Every response (including errors, SSE, and static assets) sets `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, and `Referrer-Policy: no-referrer`. `/panel*`, `/app*`, and `/reviews*` also set strict `Content-Security-Policy` and `X-Frame-Options: DENY`. Image endpoints set `Content-Security-Policy: default-src 'none'; sandbox` and `Cross-Origin-Resource-Policy: same-origin`.
* **Host validation:** Enforced on `/panel*`, `/v1/panel/*`, `/app*`, `/v1/app/*`, `/public/*`, `/reviews*`, `/v1/unlock`, `/v1/setup*`, and cookie-authenticated requests without `Authorization`. Allowed hosts default to `127.0.0.1`, `localhost`, and `[::1]` (extendable via `--allowed-host`). Invalid `Host` returns `400`.
* **Trusted proxies:** Disabled by default (`X-Forwarded-*` ignored). When `--trusted-proxy <IP|CIDR>` is configured, only connections from those TCP peers honor `X-Forwarded-For` (rightmost untrusted IP is used for rate-limit keys) and `X-Forwarded-Proto`. When effective scheme is `https`, session cookies switch to `__Host-` prefixed `Secure` cookies and `Strict-Transport-Security` is emitted. See [Docker guide](DOCKER.md).
* **CORS (opt-in, `/public/*` only):** Disabled by default (`OPTIONS` → `405`, no `Access-Control-*` headers). When configured with `--public-cors-origin`, `KAPI_PUBLIC_CORS_ORIGINS`, or `public_cors_origins` (exact `scheme://host[:port]` entries; `*` and `null` are forbidden):
  * Only `/public/*` paths emit `Vary: Origin` and, on exact `Origin` match, `Access-Control-Allow-Origin: <origin>` + `Access-Control-Expose-Headers: Retry-After`.
  * `Access-Control-Allow-Credentials` and `Access-Control-Allow-Private-Network` are never sent.
  * Preflight `OPTIONS /public/*` returns `204` (`Access-Control-Allow-Methods: GET`, `Access-Control-Max-Age: 600`) only when `Origin` is allowlisted, `Access-Control-Request-Method` is `GET`, and requested headers are empty or safelisted (`Accept`, `Accept-Language`, `Content-Language`). Preflight never touches the vault or rate-limit buckets. All other `OPTIONS` return `405` without CORS headers.

---

## 3. Authentication, token scopes, and view binding

### 3.1 Authentication mechanisms

| Principal | Presentation | Scope / View | Notes |
| --- | --- | --- | --- |
| **Bearer token** | `Authorization: Bearer kapi_<43 chars>` | Token's `scopes` & `view` (default `owner`) | Stored as SHA-256 hash only; `last_used_at` updated at most once/minute. Takes precedence over cookies if both are sent. |
| **Panel session** | `kapi_session` (HttpOnly) + `kapi_csrf` cookies (`__Host-*` over HTTPS) + `X-Kapi-CSRF` header on non-GET | `admin` / `owner` | In-memory; 1 h idle / 12 h absolute timeout; cleared on lock or restart. `Origin` must match effective scheme + `Host` if present. One-click VDS grant sessions (`grant: true`) are restricted to an explicit allowlist and return `403 PASSWORD_REQUIRED` for sensitive operations. |
| **`/app` session** | `kapi_app` (HttpOnly) + `kapi_app_csrf` cookies + `X-Kapi-CSRF` on non-GET | Read-only (`owner` or token `view`) | Created via `POST /v1/app/login` (from a `read` token → `kind: "view"` or `"owner"`) or passwordless desktop local login (`kind: "local"`, `read_only: true`, loopback desktop role only; may write follows and reviews with CSRF, `403 PASSWORD_REQUIRED` elsewhere). |
| **Local desktop control** | `Authorization: Bearer kapi_local_<43 chars>` | `control` / `owner` | Derived via HMAC-SHA256 from `$XDG_RUNTIME_DIR/kapi/server-<port>.key` (0600). Used by tray/desktop shell for `status`, `pause`, `resume`, `lock`, `local-login`, `setup-login`, `update`, and VDS panel grant helpers. |
| **Setup session** | `kapi_app` + `kapi_app_csrf` (`kind: "setup"`) | Desktop wizard subset | Active only under `kapi serve --setup-app` on direct loopback. Obtained via `POST /v1/app/setup-login` + `GET /app/local-login`. |
| **Signed sync device** | `X-Kapi-Auth: <device_id>.<ts>.<sig>` | Sync receiver / VDS read / panel grant | Ed25519 signature over domain-separated canonical payload (`kapi-read-v1`, `kapi-panel-grant-v1`, etc.). Any pre-auth failure returns uniform `401 SYNC_AUTH`. |
| **ListenBrainz / Game / Ingest** | `Authorization: Token <token>` or `Bearer <token>` | Isolated write scope | Never accepted in URL query parameters. |

### 3.2 Token scopes

| Scope | Allowed endpoints | Notes |
| --- | --- | --- |
| `read` | `/v1/now`, `/v1/timeline`, `/v1/usage`, `/v1/status`, `/v1/stream`, `/v1/changes`, `/v1/productivity*`, `/v1/summary*`, `/v1/stats/*`, `/v1/wrapped/*`, `/v1/discover/*` (GET), `/v1/titles/*`, `/v1/media/{id}*`, `/v1/media/events/*` (GET), `/v1/search`, `/v1/image/*`, `/v1/reviews*` (GET), `/v1/panel/overview` | Always filtered by the token's bound view. |
| `control` | `/v1/lock`, `/v1/pause`, `/v1/resume`, `/v1/status` | Does **not** grant `read` (`/v1/now`, `/v1/stream` → `403`). |
| `admin` | All `read` + `control` endpoints plus sources, tokens, rules, views, device, settings, media config/enrich, reviews write, follows write, webhooks, backups, export, sync, account, updates, and system diagnostics | Does **not** cover isolated write scopes below. Certain endpoints also require `view == "owner"`. |
| `scrobble.write` | `/apis/listenbrainz/1/*` only | Must be the sole scope on the token; not covered by `admin`. |
| `game_scrobble.write` | `POST /v1/games/scrobble`, `GET /v1/games/scrobble/validate` only | Must be the sole scope on the token; not covered by `admin`. |
| `ingest:<name>` | `POST /v1/ingest/events`, `/v1/ingest/batch`, `/v1/ingest/now` only | `<name>` matches `^[a-z][a-z0-9_-]{1,31}$` and cannot be one of the 15 reserved built-in source names. Must be the sole scope; not covered by `admin`. |

### 3.3 View binding

Every read response is filtered by the caller's bound view (tokens bind a `view` at creation; cookie sessions use `owner`; `/public/*` and `/reviews*` always use the built-in `public` view). Clients cannot override their view via headers or query parameters.

* Built-in views: `owner` (unrestricted, cannot be edited/deleted, shows device names) and `public` (**disabled by default**; `achievement` events are always hidden; `/public/timeline` projects a strict allowlist of fields and omits `device_id` and `dedup_key`).
* Hide rules match exact equality after Unicode normalization (`NFKC` → casefold → `ı→i` → `i̇→i` → collapse whitespace) across `artist`, `title`, `show`, `app`, `domain`, and `game`.
* If a token's bound view is disabled or deleted, read endpoints return `403` (`/public/*` returns `404`).

---

## 4. Request limits, rate limits, body limits, and vault lock behaviour

### 4.1 Middleware order

1. Security headers attached on every response.
2. Host validation (on browser/panel/app/public/cookie-authenticated routes).
3. Public timeline/usage admission buckets.
4. Vault lock gate (`503 LOCKED`, or `404` under `/public/*` and `/reviews*`).
5. Media & image proxy admission bucket (before auth).
6. Request body size & `Content-Type` validation (`413` / `400`, before auth on standard JSON routes; isolated ingest/scrobble routes authenticate and rate-limit first).
7. Policy-change ACK barrier (waits for in-flight SSE writes before acknowledging privacy/view/token/lock/pause/device/logout mutations).

### 4.2 Request body size limits

| Endpoints | Limit |
| --- | --- |
| `POST /v1/sync/packets` | 4 MiB (`4 194 304` B) |
| `POST /apis/listenbrainz/1/submit-listens` | 2 MiB (`2 097 152` B; `single`/`playing_now` ≤ 16 KiB, single listen ≤ 10 KiB) |
| `POST /v1/sources/{name}/claim` | 2 000 000 B |
| `POST /v1/sync/{finalize,join,join-confirm,join-finish}` | 380 000 B |
| `POST /v1/sync/control`, `POST /v1/games/scrobble`, `POST /v1/ingest/batch` | 256 KiB (`262 144` B) |
| `PUT /v1/reviews/{kind}/{item_key}`, `POST /v1/ingest/events` | 64 KiB (`65 536` B; ingest `data` field ≤ 16 KiB) |
| `POST/PUT/DELETE` on `pause`, `resume`, `sources/{name}`, `tokens`, `rules`, `views*`, `webhooks`, `ingest/now`, `sync/{request,capsule-install,pair/request,pair/confirm}` | 16 KiB (`16 384` B) |
| `PUT /v1/media/config`, `POST /v1/sync/{enable,keys}`, `PUT /v1/sync/folder` | 8 KiB (`8 192` B) |
| `POST /v1/unlock`, `/v1/panel/login`, `/v1/app/login`, `/v1/setup`, `/v1/setup/resume`, `/v1/account/*`, `/v1/sync/leave`, `/v1/panel/grants`, `/v1/vds/panel-grant` | 4 KiB (`4 096` B) |
| `POST /v1/sources/{name}/test` | 2 048 B |
| `PUT /v1/device`, `/v1/setup/wizard`, `/v1/panel/onboarding`, `/v1/sync/push-target`, `/v1/discover/follows/*`, `POST /v1/backups`, `/v1/sources/{name}/release`, `/v1/sync/{approve,revoke,leave-approve,capsule}`, `/v1/panel/grant-login` | 1 024 B |
| `POST /v1/sync/{invite,reject,join-cancel}` | 512 B |
| `POST /v1/identity`, `/v1/app/{local-login,setup-login}`, `/v1/setup/{device-key,finish}`, `/v1/device/key`, `/v1/media/{tmdb/test,igdb/test,events/{id}/enrich}`, `/v1/backups/{id}/verify`, `/v1/sync/{disable,resume,grant-activitywatch,join-step}`, `/v1/panel/grant-release`, `/v1/vds/panel-login`, `PUT /v1/settings`, `/v1/update`, `/v1/vds/read-mode` | 256 B |

### 4.3 Rate limits and concurrency

| Surface | Limit | On exceed |
| --- | --- | --- |
| Password attempts (`/v1/unlock`, `/v1/panel/login`, `/v1/setup/resume`, `/v1/app/login`, `/v1/panel/grants`) | 5 failures / 15 min per client IP (IPv4 full, IPv6 `/64`); 200 global | `429` + `Retry-After` |
| `GET /public/timeline`, `GET /public/usage`, `GET /public/reviews` | Burst 4, 1 req/s, max 1 concurrent (separate buckets) | `429` + `Retry-After: 1` (or `404` if closed/locked) |
| Media & image proxy (`GET …/media/events/*`, `/v1/image/*`) | Burst 32, 8 req/s, max 4 concurrent; max 4 upstream image fetches | `429` + `Retry-After: 1` |
| SSE `GET /v1/stream` | Max 4 concurrent streams per principal (token or session) | `429` |
| `POST /v1/sources/{name}/test` | 1 per 3 s per source name (process-wide) | `429` + `Retry-After: 3` |
| Media enrichment / TMDB & IGDB tests | Burst 4, 1 req/s, max 1 concurrent | `429` + `Retry-After: 1` |
| Summary / stats jobs | Single worker, max 4 live jobs | `429` + `Retry-After: 1` |
| Scrobble (`submit-listens`, `games/scrobble`) | Burst 30, 2 req/s, max 4 concurrent (plus separate failed-auth IP limiter) | `429` + `Retry-After: 1` |
| Generic ingest (`/v1/ingest/{events,batch,now}`) | Burst 30, 5 req/s, max 4 concurrent (plus separate failed-auth IP limiter) | `429` + `Retry-After` |
| Manual update check (`POST /v1/update/check`) | 1 per minute (process-wide) | `429` + `Retry-After` |
| Sync pairing relay (`/v1/sync/pair/*`) | Burst 8, 2 req/s per IP, max 2 concurrent | `429` + `Retry-After` |
| Export (`GET /v1/export`) | 1 concurrent (`409 EXPORT_BUSY`), per-minute rate limit | `429` + `Retry-After` |
| Query budgets (timeline, usage, summary, stats, productivity) | 4 096 rows / 2 000 000 SQLite VM steps (jobs: 2M rows, 250k groups / 32 MiB, output ≤ 256 KiB) | `422 VALIDATION` |

### 4.4 Vault lock behaviour

* `GET /health` always returns `200 {"status":"ok"}` regardless of lock state (no version or lock state is leaked to anonymous callers).
* While locked, `/health`, `/v1/identity`, `/v1/unlock`, `/v1/panel/{login,logout,session}`, `/v1/app/session`, `/panel*`, and `/app*` remain reachable; all other `/v1/*` routes return `503 {"detail":"kapi kilitli","code":"LOCKED"}`.
* While locked, `/public/*` and `/reviews*` return `404` (indistinguishable from `public` view disabled).
* Calling `POST /v1/lock` terminates all panel/app sessions, sends a terminal `event: locked` frame on all SSE streams, stops source runners, and locks the vault.
* In `--setup` / `--setup-app` mode (no vault yet), all non-setup API endpoints return `503 SETUP_REQUIRED`.

---

## 5. Endpoint reference

All paths and HTTP methods below are verified against [spec/openapi/kapi.json](../../spec/openapi/kapi.json) (196 operations / 167 paths).

### 5.1 Lifecycle, identity, setup, and updates

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /health` | Anonymous | Liveness probe (`{"status":"ok"}`). |
| `POST /v1/identity` | Anonymous | HMAC-SHA256 server identity proof for local tray/shell (`nonce` → `proof`). |
| `POST /v1/unlock` | Anonymous (Host-checked) | Unlock vault with passphrase (`204`); validates password even if already unlocked. |
| `POST /v1/lock` | `control` (Bearer, local, panel) | Lock vault, clear sessions, close SSE streams (`204`). |
| `GET /v1/setup`, `POST /v1/setup` | Anonymous / setup session | Initial vault creation (`--setup` server code mode or `--setup-app` desktop wizard). `404` outside setup mode. |
| `POST /v1/setup/resume` | Setup session | Resume an unfinished desktop wizard vault with passphrase. |
| `GET /v1/setup/environment` | Setup session | Boolean availability hints (keyring, systemd user, ActivityWatch, Super Productivity). |
| `POST /v1/setup/device-key` | Setup session | Enroll device unlock key in OS keyring during desktop setup. |
| `GET`, `PUT /v1/setup/wizard` | Setup session | Read/update desktop wizard progress (`step`, `recovery_ack`, `skipped`). |
| `POST /v1/setup/finish` | Setup session | Finalize desktop wizard, remove setup marker, and exit setup server cleanly. |
| `GET`, `POST /v1/device/key` | `admin` + `owner` | Inspect or repair OS keyring device-key enrollment on desktop hosts (`404` on server role). |
| `GET /v1/update`, `POST /v1/update/check` | `admin\|control` + `owner` (also local `/app`) | Inspect cached signed update manifest or trigger an immediate check (`429` max 1/min). |
| `PUT /v1/update` | `admin` + `owner` | Enable/disable automatic update checks (`{"enabled": bool}`). |

### 5.2 Status, now, timeline, usage, and productivity

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/status` | `read\|control` | Vault state (`locked`, `paused`, `paused_until`, `version`) and per-source status (`sources` is `{}` for non-`owner` views). |
| `POST /v1/pause`, `POST /v1/resume` | `control` | Pause collection (`{"minutes": 1..1440 | null}`; clears `now` and closes SSE) or resume (`204`). |
| `GET /v1/now` | `read` | Current `listening`, `watching`, `app`, `game` slots (view-filtered; includes optional `image_event`). |
| `GET /v1/timeline` | `read` | Cursor-paginated events (`start`, `end`, `type`, `limit=1..500`, `cursor`). |
| `GET /v1/usage` | `read` | App/domain usage (`start`, `end`, `kind=app\|domain`, `group=total\|hour`, `limit=1..500`, `device_id`, `tz`). |
| `GET /v1/productivity` | `read` | Super Productivity task snapshots (`limit=1..100`, `cursor`). |
| `GET /v1/productivity/worklog` | `read` | Daily Super Productivity worklog (`start`, `end` as `YYYY-MM-DD`, ≤ 366 days, `limit`, `cursor`). |

### 5.3 Stats, Wrapped, Discover, Titles, and summary jobs

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/summary` | `read` | Monthly/yearly summary (`year`, optional `month`, `limit=1..20`, `device_id`, `tz`). Returns `200` or `202 {"status":"pending","job_id"}`. |
| `GET /v1/summary/jobs/{id}` | `read` | Advance/poll a pending summary or stats job (`200` or `202`; `409` if stale/expired). |
| `DELETE /v1/summary/jobs/{id}` | `read` | Cancel a pending job (`204`). |
| `GET /v1/stats/summary` | `read` | Period overview stats (`period`, `compare`, `limit=1..20`, `device_id`, `tz`). `200` / `202`. |
| `GET /v1/stats/detail/{section}` | `read` | Detailed section stats (`music`, `watch`, `games`, `books`, `usage`, `work`). `200` / `202`. |
| `GET /v1/stats/series` | `read` | Time-series buckets (`period` or `start`/`end`, up to 400 buckets). `200` / `202`. |
| `GET /v1/stats/top` | `read` | Ranked top items (`period` or `start`/`end`, `limit=1..100`; `kind=devices` requires `show_device_names`). `200` / `202`. |
| `GET /v1/wrapped/{year}` | `read` | Year-in-review summary (`200` / `202`). |
| `GET /v1/wrapped/{year}/{monthly-top,day-parts,busiest-days,genres}` | `read` | Additional Wrapped breakdown cards (`200` / `202`). |
| `GET /v1/discover/{continue,calendar,recommendations,similar}` | `read` | Derived from visible watch history (`calendar`/`recommendations`/`similar` require TMDB → `409 TMDB_NOT_CONFIGURED`). |
| `GET /v1/discover/follows` | `read` | Followed movies/shows list. |
| `PUT`, `DELETE /v1/discover/follows/{kind}/{tmdb_id}` | `admin` + `owner` (or local `/app`) | Follow or unfollow a movie/show (`kind` ∈ `movie\|show`). |
| `GET /v1/titles/{kind}/{tmdb_id}` | `read` | Personal watch history + optional TMDB metadata for a visible or followed title. |

### 5.4 Media, catalog, search, and image proxy

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/media/events/{event_id}` | `read` | Cached enrichment metadata for an event (never makes outbound network calls). |
| `GET /v1/media/events/{event_id}/detail` | `read` | Combined metadata, personal history, canonical review target, and review (`?scope=event\|show`). |
| `GET /v1/media/events/{event_id}/image` | `read` | Cached `image/jpeg` cover (≤ 512 KiB). |
| `GET /v1/media/{id}` | `read` | Persistent media catalog item detail with identifiers, metadata, child summary, history, and review. |
| `GET /v1/media/{id}/children` | `read` | Catalog children (seasons/episodes or album/tracks; optional `?season=N`). |
| `GET /v1/media/{id}/history` | `read` | Cursor-paginated event history for a catalog item (`limit=1..100`). |
| `GET /v1/search` | `read` | View-filtered local search over catalog items and reviews (`q` 1–200 chars, optional `kind`, `limit=1..50`). |
| `GET /v1/image/events/{event_id}` | `read` | Server-side image proxy for event covers/posters (Steam, TMDB, IGDB, MusicBrainz, Last.fm). No client-supplied URLs. |
| `GET /v1/image/discover/{kind}/{tmdb_id}` | `read` | Server-side poster proxy for Discover recommendations/similar results (RAM allowlist per token/view). |
| `GET`, `PUT /v1/media/config` | `admin` + `owner` | Read or update TMDB, MusicBrainz, IGDB, and auto-enrichment settings. |
| `POST /v1/media/tmdb/test`, `DELETE /v1/media/tmdb/token` | `admin` + `owner` | Test TMDB token or delete it and disable TMDB. |
| `POST /v1/media/igdb/test`, `DELETE /v1/media/igdb/credentials` | `admin` + `owner` | Test IGDB/Twitch credentials or delete them and disable IGDB. |
| `POST /v1/media/events/{event_id}/enrich` | `admin` + `owner` | Trigger on-demand metadata enrichment for an event. |

### 5.5 Reviews and `/public/*`

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/reviews`, `GET /v1/reviews/{kind}/{item_key}` | `read` | List or fetch reviews (`kind` ∈ `show\|movie\|game\|book`; `visibility=private\|public`, `min_rating=1..10`, `sort=updated\|rating`, `limit=1..200`). |
| `PUT`, `DELETE /v1/reviews/{kind}/{item_key}` | `admin` + `owner` (or local `/app`) | Create/update (`title`, `rating`, `body` ≤ 8000 chars, `spoiler`, `visibility`, default `private`) or tombstone-delete a review (synced via E2EE `review.set`). |
| `GET /public/now` | Public (`public` view) | Public currently-playing/active slots (`404` when locked or `public` disabled). |
| `GET /public/timeline` | Public (`public` view) | Allowlist-projected public events (omits `device_id`, `dedup_key`, provider IDs, and `achievement`). |
| `GET /public/usage` | Public (`public` view) | Public app/domain usage summary. |
| `GET /public/media/events/{event_id}`, `…/image` | Public (`public` view) | Projected public media metadata and cached cover image. |
| `GET /public/reviews` | Public (`public` view) | Public reviews list (`visibility == "public"`, view-filtered, `limit=1..100`). |
| `GET /reviews`, `/reviews/`, `/reviews/app.js`, `/reviews/style.css` | Public (`public` view) | Built-in zero-CDN public reviews showcase page with strict `'self'` CSP. |

### 5.6 Tokens, views, privacy rules, settings, export, backups, account, and system diagnostics

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET`, `POST /v1/tokens`, `DELETE /v1/tokens/{id}` | `admin` + `owner` | List (includes revoked), create (`201`, plaintext token returned once), or revoke tokens (`204`, closes active SSE). |
| `GET`, `POST`, `DELETE /v1/rules` | `admin` + `owner` | Manage global never-store rules (`field` ∈ `artist\|title\|show\|app\|domain\|game`; values normalized). |
| `GET`, `POST /v1/views`, `GET`, `PUT`, `DELETE /v1/views/{id}` | `admin` + `owner` | Manage views (`owner` is immutable → `409`; toggle `public` via `PUT /v1/views/public`). |
| `POST`, `DELETE /v1/views/{id}/rules` | `admin` + `owner` | Add or remove per-view hide rules. |
| `GET`, `PUT /v1/device` | `admin` + `owner` | Read or rename this device (1–48 chars; increments privacy generation and closes SSE). |
| `GET`, `PUT /v1/settings` | `admin` + `owner` | Read or set vault reporting timezone (IANA name, default `UTC`; invalid → `400 TIMEZONE_INVALID`). |
| `GET /v1/export` | `admin` + `owner` | Stream vault export as NDJSON (default) or single-kind CSV (`format`, `kind`, `start`, `end`). Secrets are never exported. |
| `GET`, `POST /v1/backups`, `POST /v1/backups/{id}/verify` | `admin` + `owner` | List, create (with optional `{"prune": bool}`), and integrity-verify encrypted vault backups. |
| `POST /v1/account/password` | `admin` + `owner` | Change vault passphrase (`current`, `new` ≥ 8 chars; revokes other panel sessions, preserves DEK and recovery key). |
| `POST /v1/account/recovery-key` | `admin` + `owner` | Rotate recovery key (`{"password"}` → `{"recovery_key"}` returned once; re-wraps sync root seed). |
| `GET /v1/system/{health,storage,jobs,metrics}` | `admin` + `owner` | Technical diagnostics without personal content or secrets. |

### 5.7 Sources, ownership handoff, scrobble, and general ingest

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/sources`, `GET`, `PUT /v1/sources/{name}` | `admin` + `owner` | List and configure sources (`activitywatch`, `lastfm`, `listenbrainz`, `maloja`, `koito`, `scrobble`, `trakt`, `jellyfin`, `steam`, `retroachievements`, `heroic`, `lutris`, `game_scrobble`, `hardcover`, `superproductivity`). Secrets are write-only (`*_set` booleans returned). Music sources support `replace_music_source: true` for atomic switching. |
| `GET /v1/sources/health` | `admin` + `owner` | Secret-free health summary across configured sources. |
| `POST /v1/sources/{name}/test` | `admin` + `owner` | Dry-run connectivity test with stored or candidate fields (3 s per-source rate limit, no writes). |
| `DELETE /v1/sources/{name}/data` | `admin` + `owner` | Delete all stored events/snapshots for a source (preserves settings; closes SSE). |
| `GET`, `POST`, `DELETE /v1/sources/trakt/auth` | `admin` + `owner` | Trakt OAuth device-code status, start, and revoke. |
| `GET /v1/sources/{name}/handoff`, `POST …/release`, `POST …/claim` | `admin` + `owner` | Transfer cloud-source collection ownership between devices without copying credentials. |
| `POST /apis/listenbrainz/1/submit-listens` | `scrobble.write` | ListenBrainz-compatible `single`, `playing_now`, and `import` (1–1000 listens) intake. |
| `GET /apis/listenbrainz/1/validate-token` | `lb-token` | Validate scrobble token (`valid: true/false`). |
| `GET /apis/listenbrainz/1/user/{user_name}/{listens,playing-now}` | `scrobble.write` | Always returns an empty page (write-only token cannot read history). |
| `POST /v1/games/scrobble`, `GET /v1/games/scrobble/validate` | `game_scrobble.write` | Push game `playing_now`, `stopped`, `session`, or `import` (1–100 sessions) and validate token. |
| `POST /v1/ingest/{events,batch,now}` | `ingest:<name>` | General-purpose custom source intake: single event (≤ 64 KiB), batch of 1–100 events (≤ 256 KiB), or expiring presence (≤ 16 KiB). |

### 5.8 Sync, VDS pairing, relay bundles, VDS read mode, and panel grants

For full multi-device and VDS setup workflows, see [docs/en/SYNC.md](SYNC.md).

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/sync/status` | `admin` + `owner` (or setup) | Group state, `instance_role`, devices, queue, worker, leave state, backfill counters, `push` target, and server `relay` stats. |
| `POST /v1/sync/{enable,resume,disable}`, `PUT /v1/sync/folder` | `admin` + `owner` | Initialize/enable sync group (requires `recovery_key` on genesis), pause/resume worker, or change folder. |
| `POST /v1/sync/{invite,request,approve,reject,finalize}` | `admin` + `owner` | Owner-side pairing steps (`invite` with optional `url` also returns a one-code `kapi-connect-v1:` string). |
| `POST /v1/sync/{join,join-cancel,join-confirm,join-finish,join-step}` | `admin` + `owner` (or setup) | Member-side manual or automatic (`connect` + `join-step`) pairing. |
| `POST /v1/sync/pair/{request,confirm}`, `GET /v1/sync/pair/{pair_id}` | Anonymous (server role only) | Sealed HTTPS pairing relay while an owner invite is active (uniform `404 PAIR_UNKNOWN` on any mismatch). |
| `POST /v1/sync/{revoke,leave,leave-approve,capsule,capsule-install,grant-activitywatch}` | `admin` + `owner` | Device revocation, member leave + source handoff/release, key epoch capsules, and legacy AW grant. |
| `PUT`, `DELETE /v1/sync/push-target` | `admin` + `owner` (`PUT` also setup) | Configure or clear HTTPS VDS push target (`https://` only via API). |
| `POST /v1/sync/{packets,control,keys}` | Sync protocol / signed | HTTPS sync receiver intake (`4 MiB` packets, `256 KiB` control, `8 KiB` keys). |
| `GET /v1/sync/{heads,keys}`, `GET /v1/sync/control/{revision}` | Device signature | Fetch sync heads, key capsules, and control chain documents. |
| `GET /v1/sync/bundles/index/{after}`, `GET /v1/sync/bundles/{first_seq}` | Device signature | Full-copy bundle index and raw packet download (`application/vnd.kapi.sync-packet`). |
| `GET /v1/sync/bundles/from/{author}/index/{after}`, `GET /v1/sync/bundles/from/{author}/{first_seq}` | Device signature | Server-relayed packets authored by other active group members. |
| `GET /v1/sync/read` | Device signature | VDS cache-mode proxied read (`?p=<allowlisted GET path>`). |
| `GET /v1/vds`, `GET`, `PUT /v1/vds/read-mode`, `DELETE /v1/vds/copy` | `read\|control` / `admin` + `owner` | Inspect VDS link & full-copy progress, switch `cache`/`full` read mode, or purge downloaded foreign copy. |
| `POST /v1/panel/{grants,grant-login,grant-release}` | Device signature | VDS-side one-click panel grant issuance, login code exchange, and self-release. |
| `GET /v1/panel/grants`, `DELETE /v1/panel/grants/{id}` | Password panel session (`admin` + `owner`) | List and revoke one-click panel grants (tokens and grant sessions receive `403 PASSWORD_REQUIRED`). |
| `POST`, `DELETE /v1/vds/panel-grant`, `POST /v1/vds/panel-login` | `control` (local, bearer, or panel) + `owner` | Desktop-side keyring enrollment, one-click login URL generation, and removal. |

### 5.9 Webhooks and change feed

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /v1/changes` | `read` | Cursor-based incremental event feed (`cursor`, `limit=1..200`). Returns `409 CURSOR_EXPIRED` if view policy changed. |
| `GET`, `POST /v1/webhooks`, `DELETE /v1/webhooks/{id}` | `admin` + `owner` | Manage HMAC-SHA256 webhooks (`POST` returns the 32-byte hex signing secret once; per-webhook `allow_local` flag). See [examples/ingest-ve-webhook/README.md](../../examples/ingest-ve-webhook/README.md). |

### 5.10 Panel and `/app`

| Method & path | Auth / Scope | Purpose |
| --- | --- | --- |
| `GET /panel`, `/panel/`, `/panel/assets/{path}` | Anonymous (Host-checked) | Embedded admin web panel (served even while locked). |
| `GET /panel/grant-login` | Anonymous (Host-checked) | Two-step code exchange for one-click VDS panel grant sessions. |
| `POST /v1/panel/login`, `POST /v1/panel/logout`, `GET /v1/panel/session` | Anonymous / session | Panel login (also unlocks vault), logout, and session/lock/`instance_role` probe. |
| `GET /v1/panel/overview` | `read` | Combined `status`, `now`, and today's top 10 apps/domains. |
| `GET`, `PUT /v1/panel/onboarding` | `admin` + `owner` | Persist VDS panel onboarding step (`connect\|sources\|activitywatch\|done`). |
| `GET /app`, `/app/`, `/app/{path}` | Owner or `/app` session | Embedded React summary app (`/app/giris*` is anonymous; unauthenticated page → `302 /app/giris`, asset → `401`). |
| `GET /app/local-login` | Anonymous (direct loopback) | Two-step code exchange for desktop read-only local or setup sessions. |
| `POST /v1/app/login`, `POST /v1/app/logout`, `GET /v1/app/session` | Anonymous / `/app` session | Token-to-cookie login (`read` token), logout, and session probe (`authenticated`, `kind`, `locked`, `read_only`). |
| `POST /v1/app/local-login`, `POST /v1/app/setup-login` | Local `control` (direct loopback) | Mint 30 s single-use code for desktop read-only session or setup wizard session. |

---

## 6. Error format and key status/error codes

### 6.1 Error envelope schemas

* **Standard (`Error`):** All endpoints except `/apis/listenbrainz/1/*` return `{"detail": "<human-readable message>", "code": "<STABLE_UPPER_SNAKE_CODE>"}`. One extra field `reason` may appear on `PUT /v1/sources/{name}` (`400 FIELD_INVALID`).
* **ListenBrainz (`LbError`):** `/apis/listenbrainz/1/*` returns `{"code": <HTTP status integer>, "error": "<message>"}` for client compatibility.
* **Sync receiver (`SyncReject`):** Sync intake endpoints return `{"detail": "...", "code": "...", "expected_seq"?: int, "expected_revision"?: int}`. Any request rejected before signature verification returns uniform `401 {"detail": "yetkisiz erişim", "code": "SYNC_AUTH"}`.

### 6.2 Key HTTP status and machine error codes

| Status | Default `code` | Common specific codes / meaning |
| --- | --- | --- |
| `400` | `BAD_REQUEST` | `BAD_JSON`, `BAD_CONTENT_TYPE`, `FIELD_TYPE`, `FIELD_UNKNOWN`, `FIELD_MISSING`, `FIELD_INVALID`, `QUERY_INVALID`, `TIMEZONE_INVALID`, `ACCOUNT_PASSWORD_SHORT`, `ACCOUNT_PASSWORD_WRONG`, `EXPORT_FORMAT`, `EXPORT_KIND`, `EXPORT_RANGE`, `SYNC_INPUT`, `SYNC_PUSH_URL`, `BAD_CURSOR`, `PAIR_STATE`, `PAIR_EXPIRED`, `WAIT_CONTROL`, `TRAKT_*` |
| `401` | `UNAUTHORIZED` | Missing/invalid bearer or session (`WWW-Authenticate: Bearer` on bearer auth); `SYNC_AUTH` (uniform sync pre-auth reject); `PANEL_GRANT_INVALID` |
| `403` | `FORBIDDEN` | Insufficient scope, CSRF/Origin failure, disabled view; `PASSWORD_REQUIRED` (grant/local/setup session on privileged route); `SETUP_CODE_WRONG`, `SETUP_CODE_VOID`, `SETUP_INSECURE_TRANSPORT`; `READ_FORBIDDEN`; `DEVICE_LEFT` |
| `404` | `NOT_FOUND` | Unknown route/resource, locked or disabled `/public/*`, `PAIR_UNKNOWN`, `BUNDLE_UNKNOWN`, `CONTROL_UNKNOWN` |
| `405` | `METHOD_NOT_ALLOWED` | Unsupported HTTP method (includes `Allow` header) |
| `409` | `CONFLICT` | `CURSOR_EXPIRED`, `SERVER_ROLE_LOCAL_SOURCE`, `SOURCE_SUSPENDED`, `TMDB_NOT_CONFIGURED`, `UPDATE_DISABLED`, `EXPORT_BUSY`, `SYNC_OFF`, `LEAVE_*`, `PAIR_STATE` / `PAIR_EXPIRED` / `PAIR_UNKNOWN` / `PAIR_NO_JOIN` (on `reject` and `join-cancel`), `COPY_ACTIVE`, `COPY_FOLDER`, `COPY_SERVER`, `VAULT_KEYFILE_OLD`, `SETUP_STAGE`, `SETUP_NEEDS_DEVICE_KEY_ACK`, `SEQUENCE_GAP`, `WAIT_CONTROL` |
| `413` | `PAYLOAD_TOO_LARGE` | Request body exceeds `x-kapi-body-limit` |
| `422` | `VALIDATION` | Query work budget exceeded (narrow the date range) |
| `429` | `RATE_LIMITED` | Rate limit or concurrency cap reached (usually includes `Retry-After`); `DISCOVER_BUDGET`, `DISCOVER_BUSY` |
| `500` | `INTERNAL` | Internal error (fixed message; no stack trace or secret leakage; `/public/*` maps internal errors to `404`) |
| `502` | `UPSTREAM` | Upstream failure (`DISCOVER_UPSTREAM`, `READ_TOO_LARGE`) |
| `503` | `LOCKED` | Vault is locked; `SETUP_REQUIRED` (setup mode); `VAULT_OPEN_FAILED`; `VDS_UNAVAILABLE`; `SYNC_STORE` |
| `504` | `UPSTREAM_TIMEOUT` | Source test timeout, `READ_TIMEOUT`, `SETUP_KEYRING_TIMEOUT`, `DEVICE_KEYRING_TIMEOUT` |

Full catalog (172 codes): [spec/openapi/error-codes.json](../../spec/openapi/error-codes.json).

---

## 7. Real-time SSE stream (`GET /v1/stream`)

* **Auth & limits:** Bearer token or panel session with `read` scope (local `control` → `403`). Maximum **4 concurrent streams** per principal (`429`).
* **Headers:** `Content-Type: text/event-stream; charset=utf-8`, `Cache-Control: no-store`, `X-Accel-Buffering: no`. No `id:` or `retry:` fields; `Last-Event-ID` is ignored.
* **Frame format:**
  ```text
  event: <type>
  data: <compact JSON with sorted keys>

  ```
  Idle keepalive: `: ping\n\n` after 15 seconds of inactivity (only if authorization is still valid). Status is polled every 5 seconds and emitted only on change.
* **Event types:**
  * `hello` — `{"now": NowState, "status": status}` (subscription registered before snapshot; first frame).
  * `now` — `NowState` (view-filtered; disallowed slots are `null`).
  * `usage` — changed hourly usage entries (filtered; empty lists omitted).
  * `event` — newly ingested `Event` (+ `device_name` if allowed).
  * `status` — updated status (`sources: {}` for non-`owner` views).
  * `productivity` — `{}` invalidation signal (`owner` only).
  * `locked` — `null` (terminal frame; sent when the vault locks or shuts down, followed by stream close).
* **Policy invalidation & ACK barrier:** Streams close silently (dropping queued frames) on privacy generation changes (`pause`, new `rules`, `PUT /v1/device`, `DELETE /v1/sources/{name}/data`), view mutations, token revocation, session expiry/logout, or subscriber queue overflow (64 frames). Policy-changing HTTP mutations wait for in-flight SSE writes before sending their response (`SEND_TIMEOUT = 2.0 s`, `POLICY_BARRIER_TIMEOUT = 4.0 s`).

---

## 8. CLI commands and configuration

Binary names: `kapi` and `kapi-tray`. Exit codes: `0` on success, `2` on usage or runtime error. Passphrases are read interactively from a hidden prompt only (never passed as CLI flags).

| Command | Summary |
| --- | --- |
| `kapi` (no args) / `kapi --background` | Launch `<libexec>/kapi-app` desktop app if installed. |
| `kapi --version` / `kapi --help` | Print version or help text. |
| `kapi init --data-dir DIR` | Create a new encrypted vault (passphrase ≥ 8 chars) and print the recovery key once. |
| `kapi serve --data-dir DIR [flags]` | Run the HTTP server. Flags: `--host` (default `127.0.0.1`), `--port` (default `8765`), `--role server\|desktop`, `--config FILE`, `--allowed-host HOST`, `--trusted-proxy IP/CIDR`, `--public-cors-origin ORIGIN`, `--max-connections N`, `--unlock-with-device` (forbidden with `--role server`), `--no-tray`, `--setup`, `--setup-app`, `--panel-dir DIR`, `--demo`, `--exit-on-stdin-eof`. |
| `kapi unlock --data-dir DIR` | Unlock a running server interactively. |
| `kapi setup-code --data-dir DIR` | Display or inspect the initial server setup code. |
| `kapi token {create\|list\|revoke} --data-dir DIR` | Create (`--name`, repeatable `--scope`: `admin`, `read`, `control`, `scrobble.write`, `game_scrobble.write`; binds to `owner` view — use `/panel` or `POST /v1/tokens` for custom views or `ingest:<name>`), list (JSON), or revoke tokens by name or ID. |
| `kapi device {enroll\|revoke\|status} --data-dir DIR` | Manage OS keyring (Secret Service) device unlock key. |
| `kapi autostart {enable\|disable\|status} --data-dir DIR [--port P]` | Manage `~/.config/systemd/user/kapi.service`. |
| `kapi sync <subcommand> --data-dir DIR` | Multi-device sync management: `status`, `enable --folder`, `disable`, `invite`, `join --folder [--name] [--input]`, `join-confirm`, `join-finish`, `approve`, `reject`, `finalize`, `revoke`, `capsule`, `capsule-install`, `push-target URL [--server-device]`, `push-clear`, `migrate-to-server [URL] [--server-device ID] [--apply]`, `leave [--handoff S=D] [--release S] [--force]`, `leave-approve`, `history-grant`. See [docs/en/SYNC.md](SYNC.md). |
| `kapi import --data-dir DIR --format F --input FILE [--dry-run] [--json]` | Offline one-time history import (`spotify`, `goodreads`, `storygraph`, `letterboxd`, `backloggd`, `hltb`; ≤ 64 MiB, ≤ 500 000 records; applies never-store rules and dedup). |
| `kapi query --data-dir DIR --kind timeline\|usage\|now [--view V] [--type T] [--start S] [--end E] [--limit N]` | Offline read-only JSONL query against the vault (default `--view owner`, `--limit 100`, max `1000`). |
| `kapi mcp [--url URL] [--token-env VAR \| --token-file FILE]` | Read-only stdio JSON-RPC 2.0 MCP server over HTTP `GET` (defaults: `http://127.0.0.1:8765`, `KAPI_MCP_TOKEN`; exposes `kapi_status`, `kapi_now`, `kapi_timeline`, `kapi_summary`, `kapi_stats_top`, `kapi_wrapped`, `kapi_search`, `kapi_media`, `kapi_reviews`). |
| `kapi game-wrap --game NAME [flags] -- <cmd...>` | Wrap a game launch command and push `playing_now` / `stopped` / `session` to `POST /v1/games/scrobble` (`--platform`, `--external-id`, `--url`, `--token-env` default `KAPI_GAME_TOKEN` or `--token-file`, `--min-seconds` default `30`, `--dry-run`; refuses `--token`). |
| `kapi doctor [--data-dir DIR] [--json]` | Local environment and vault health check. |
| `kapi update {check\|apply} [--data-dir DIR] [--config FILE]` | Check signed `latest.json` release manifest or atomically apply a `tarball` update. |
| `kapi export --data-dir DIR [--format ndjson\|csv] [--kind K] [--start T] [--end T] [--out FILE]` | Offline streaming vault export (secrets excluded). |
| `kapi password --data-dir DIR` | Change the vault passphrase offline. |
| `kapi recovery-key rotate --data-dir DIR` | Rotate the vault recovery key offline. |

For `kapi.toml`, `KAPI_*` environment variables, reverse proxy examples, and container deployment, see [docs/en/DOCKER.md](DOCKER.md). For E2EE multi-device and VDS sync, see [docs/en/SYNC.md](SYNC.md).
