[Türkçe](../SURUM-NOTLARI.md) | English

# Release Notes

## v0.1.0 (2027-01-02)

First public Linux release (`linux/amd64`, glibc 2.35+). Prebuilt packages are available on GitHub Releases and
the Docker image is published at `ghcr.io/bnsirius/kapi:0.1.0`. These notes cover features, API compatibility
changes, and known limitations.
For endpoint details and schema definitions, see [API.md](API.md) and
[spec/openapi/kapi.json](../../spec/openapi/kapi.json).

### API Compatibility Notes

- **Strict query parameter validation:** Unknown or invalid query parameters on `GET /v1/timeline`,
  `GET /v1/media/events/{event_id}/detail`, `GET /v1/reviews*`, `/public/reviews`, and `/v1/ingest/*` are
  rejected with `400 QUERY_INVALID` instead of being silently ignored (for allowed repeated parameters, the
  last value wins; `/v1/ingest/*` accepts no query parameters).
- **Pairing `pair_id` binding and explicit cancellation (`POST /v1/sync/join-cancel`):**
  - `POST /v1/sync/invite` and `POST /v1/sync/reject` bind the pairing session to `pair_id`.
  - The new `POST /v1/sync/join-cancel` endpoint (`pair_id` required) explicitly cancels a pending pairing
    attempt on the joining device (`204`); a stale or mismatched `pair_id` leaves any newer attempt untouched
    and returns `409` (`PAIR_UNKNOWN`, `PAIR_STATE`, or `PAIR_NO_JOIN`).
- **Isolated write token scopes (`game_scrobble.write` and `ingest:<name>`):**
  - `POST /v1/games/scrobble` and `GET /v1/games/scrobble/validate` require a standalone `game_scrobble.write`
    token; other scopes (including `admin`), session cookies, and local control tokens are rejected.
  - `/v1/ingest/*` endpoints require a standalone `ingest:<name>` token (`<name>`: `^[a-z][a-z0-9_-]{1,31}$`).
    15 reserved built-in source names are blocked (`activitywatch`, `lastfm`, `listenbrainz`, `maloja`,
    `koito`, `trakt`, `steam`, `retroachievements`, `heroic`, `lutris`, `game_scrobble`, `scrobble`,
    `hardcover`, `superproductivity`, `jellyfin`) and `admin` does not grant access. When a matching canonical
    `media_items` entry exists, the event links to it without overwriting existing metadata.
- **`/v1/reviews*` and `/public/reviews` rules:**
  - Review visibility always defaults to `private`.
  - `item_key` accepts only ASCII `[A-Za-z0-9._~:-]{1,128}` (`.` and `..` are rejected).
  - Non-owner views enforce `view.visible_event_types()` (`watch` for movies and shows, `game` for games,
    `read` for books).
  - `/public/reviews` enforces a process-wide concurrency quota (`429` with `Retry-After: 1` when saturated)
    and caps listing scans at `MAX_SCAN_ROWS = 4096` candidate rows per request.
- **`GET /v1/changes` view isolation:** Full `ViewPolicy` hiding rules are enforced for non-owner views; if a
  policy is missing, the endpoint fails closed.
- **Schema 34 (`webhooks.allow_local`):** Local/LAN delivery opt-in is stored per webhook (existing rows
  migrate with default `0`). IPv4-compatible IPv6 (`::/96`), NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`), and
  6to4 (`2002::/16`) transition ranges are rejected even when `allow_local` is enabled.
- **Schema 35 (webhook delivery):** Delivery cursors and retry state move out of settings into a dedicated
  table on startup. Signed delivery and retries run in a background worker.
- **Webhook and MCP targets:** Webhook destination address checks also apply to resolved DNS answers. The
  HTTP MCP client is restricted to loopback addresses; the HTTPS MCP client rejects blocked destinations.
- **Version ordering:** The `0.9.0-rc.1` development build sorts newer than `0.1.0` under SemVer. When moving
  from that development build, take an encrypted vault backup and install `0.1.0` manually.

### Security

- Core and Tauri lockfiles update `curve25519-dalek` to `4.1.4`, `serde_json` to `1.0.157`, `zbus` to
  `5.19.3`, and `zvariant` to `5.15.2` to include RustSec fixes.

### New Features

- **Full English support in the admin panel:** Complete Turkish and English parity across `/panel`.
- **Heroic and Lutris local game collectors:** Read-only, desktop-only playtime and library collectors for
  Heroic Games Launcher and Lutris (excluding the `steam` runner), with panel cards.
- **Jellyfin collector:** Built-in collector and `/panel` source card for self-hosted Jellyfin servers.
- **RetroAchievements and IGDB enrichment:** Cloud-based, transferable RetroAchievements game source and IGDB
  game metadata/cover enrichment (with panel configuration cards).
- **`game_scrobble` push endpoint and `kapi game-wrap`:** `POST /v1/games/scrobble` and the `kapi game-wrap`
  CLI wrapper for external game launchers and shell scripts, reporting live `playing_now` status and exact
  sessions.
- **Adaptive poll scheduler and source health:** Adaptive polling, owner + `admin` `GET /v1/sources/health`
  endpoint, and source health badges in `/panel`.
- **Generic Ingest API, change feed, and webhooks:** `POST /v1/ingest/{events,batch,now}`, cursor-based change
  feed (Schema 33, `GET /v1/changes`), and opt-in signed webhooks (`/v1/webhooks` and `/panel` webhook
  management).
- **Persistent media catalog (Schema 32) and unified search/detail endpoints:** `media_items`,
  `media_identifiers`, and `media_relations` tables with `events.media_item_id`, plus `GET /v1/media/{id}`,
  `GET /v1/media/{id}/children`, `GET /v1/media/{id}/history`, and `GET /v1/search`.
- **Full-page media detail, universal search, and catalog page:** Full-page `/app/medya/:eventId` view
  (replacing the modal), `Ctrl+K` universal search at `/app/ara`, and unified `/app/katalog/:id` catalog
  detail page with season/episode and album/track hierarchies plus a cursor-paginated personal timeline.
- **E2EE reviews and zero-CDN `/reviews` showcase:** End-to-end encrypted reviews synced across devices
  (`review.set`), `/app/incelemeler`, and a public `/reviews` showcase bound to the `public` view with zero
  CDN dependencies and strict CSP.
- **Encrypted backups and system diagnostics:** SQLCipher backup manager with `VACUUM INTO`, `0o600` file
  permissions, retention pruning, and integrity verification; 7 admin endpoints
  (`GET /v1/system/{health,storage,jobs,metrics}`, `GET/POST /v1/backups`, `POST /v1/backups/{id}/verify`);
  and System & Backups cards under `/panel/#/veri`.
- **`kapi mcp` and `kapi query`:** View-scoped, read-only stdio MCP server (`kapi mcp`) and local vault JSONL
  query CLI (`kapi query`).
- **One-time history import (`kapi import`):** Offline, idempotent importers for Spotify, Goodreads,
  StoryGraph, Letterboxd, Backloggd, and HowLongToBeat exports.
- **Explicit pairing cancellation:** `POST /v1/sync/join-cancel` with stale-attempt protection.
- **Offline installation check (`kapi doctor`):** Offline, read-only check of data directory permissions,
  vault files, desktop app, and autostart status without opening the vault (`--json` supported).
- **Isolated synthetic demo mode (`kapi serve --demo`):** Preview with synthetic data via
  `kapi serve --demo --data-dir /tmp/kapi-demo --no-tray` without touching the real vault directory, keyring,
  `$XDG_RUNTIME_DIR`, network, or local collectors (`/panel` passphrase: `kapi-demo-passphrase`).

### Known Limitations

- **Linux only:** Desktop, tray, and server builds are currently supported on Linux only.
- **Distribution:** `v0.1.0` Linux `x86_64` packages (`.deb`, `.rpm`, `.AppImage`, `desktop.tar.gz`,
  `linux.tar.gz`) are published on GitHub Releases and the Docker image is on GHCR
  (`ghcr.io/bnsirius/kapi:0.1.0`); Arch Linux AUR (`kapi` / `kapi-bin`) package files are ready in the
  repository and awaiting AUR publication. See [PACKAGING.md](PACKAGING.md).
- **Music scrobble:** The ListenBrainz-compatible intake endpoint is implemented in the core; panel setup and
  broader client support are planned after 1.0.
