<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" height="72" alt="kapi">
  </picture>
</p>

<p align="center">
  <b>Your own Last.fm, Trakt and ActivityWatch stats in one encrypted API, on your own machine.</b><br>
  Listening, watching, games, reading, computer activity and tasks, collected in one vault you control.
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="docs/en/DOCKER.md">Docker</a> ·
  <a href="#api">API</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="#built-with-ai">Built with AI</a> ·
  <a href="LICENSE">License</a>
</p>

<p align="center">
  English | <a href="README.tr.md">Türkçe</a>
</p>

kapi pulls your history from the services you already use (Last.fm, ListenBrainz, Trakt, Steam, Hardcover,
ActivityWatch and others), keeps it in a single encrypted vault and serves it through one API. Every token is
bound to a view, so a personal site, a widget or a friend sees only what you chose to share.

It runs on your computer, on your own server, or on both. Nothing is sent anywhere except to the services you
turn on.

> **Status:** `v0.1.0` is out for Linux `x86_64` (glibc 2.35+). Prebuilt packages (`.deb`, `.rpm`,
> `.AppImage`, `desktop.tar.gz`, `linux.tar.gz`) are on
> [GitHub Releases](https://github.com/BnSirius/kapi/releases/tag/v0.1.0), and the server image is on GHCR
> (`ghcr.io/bnsirius/kapi:0.1.0`).

<p align="center">
  <img src="docs/screenshots/overview.png" alt="Overview page of the summary app: now playing, recent media shelf and monthly activity rhythm" width="100%">
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/music.png" alt="Music page with the top artist, listening time and plays"></td>
    <td width="50%"><img src="docs/screenshots/year-in-review.png" alt="Year in review with totals for every source"></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/wrapped.png" alt="Wrapped card showing the listener type"></td>
    <td width="50%"><img src="docs/screenshots/panel.png" alt="Admin panel overview with source health"></td>
  </tr>
</table>

<p align="center"><sub>Summary app (overview, music, year in review, Wrapped) and the admin panel. All data shown is synthetic.</sub></p>

## What it does

**Collect**
- **Built-in sources (all off by default):** ActivityWatch, Super Productivity, Heroic Games Launcher, Lutris,
  Last.fm, ListenBrainz, Maloja, Koito, Trakt, Jellyfin, Steam, RetroAchievements and Hardcover.
- **Push intake:** ListenBrainz-compatible music scrobble endpoint (`scrobble`), game session scrobble
  endpoint (`kapi game-wrap` + `POST /v1/games/scrobble`), and a generic ingest API
  (`POST /v1/ingest/{events,batch,now}`) with isolated `ingest:<name>` tokens.
- **Offline history import (`kapi import`):** Spotify, Goodreads, StoryGraph, Letterboxd, Backloggd and
  HowLongToBeat exports.
- **Media enrichment:** posters, covers and metadata from TMDB, IGDB, MusicBrainz and Cover Art Archive
  (with Last.fm cover fallback).

**Keep**
- **Encrypted vault:** SQLCipher database protected by your password and a one-time recovery key, with a
  persistent media catalog linking shows, seasons, episodes, movies, games, books and music.
- **Encrypted backups & diagnostics:** on-demand SQLCipher backups with integrity verification and retention
  pruning, plus owner-only health and storage diagnostics in `/panel`.
- **Device sync:** end-to-end encrypted packets synced over a shared folder (Syncthing, Nextcloud, USB) or
  pushed to your own server over HTTPS.
- **Clean export:** human-readable JSON/CSV export (`kapi export`, `GET /v1/export`) that never includes
  secrets.

**Show**
- **View-scoped API:** every token is bound to a view that controls which event types, hide rules and "now"
  slots it can read.
- **Embedded web UIs (EN/TR):** summary, Wrapped, universal search (`Ctrl+K`), media/catalog pages and
  reviews archive at `/app`, plus the admin panel at `/panel`.
- **Automation & AI:** cursor-based change feed (`GET /v1/changes`), opt-in signed webhooks (`/v1/webhooks`),
  local JSONL query CLI (`kapi query`) and a view-scoped read-only MCP server (`kapi mcp`).
- **Optional public sharing:** token-free `/public/*` JSON endpoints (off by default, origin allowlist), a
  zero-CDN `/reviews` showcase, and ready-to-use examples in `examples/`.
- **Linux desktop:** system tray, systemd user service, XDG autostart and an optional Tauri window.

## Install

Pick the way you want to run it:

- **Desktop:** the vault lives on your machine; local sources (ActivityWatch, Super Productivity, Heroic, Lutris)
  are collected there.
- **Server:** kapi runs with `--role server` behind a TLS reverse proxy, for cloud sources and the web panel.
- **Both:** the desktop pushes its data to your server, so one vault is available everywhere
  ([docs/en/SYNC.md](docs/en/SYNC.md)).

### Desktop

Download a prebuilt Linux `x86_64` (glibc 2.35+) package from
[GitHub Releases (`v0.1.0`)](https://github.com/BnSirius/kapi/releases/tag/v0.1.0):

- **Debian / Ubuntu (`.deb`):** `sudo apt install ./kapi-0.1.0-amd64.deb`
- **Fedora / RHEL (`.rpm`):** `sudo dnf install ./kapi-0.1.0-x86_64.rpm`
- **AppImage (`.AppImage`):** `chmod +x kapi-0.1.0-x86_64.AppImage && ./kapi-0.1.0-x86_64.AppImage`
- **Tarballs:** `kapi-0.1.0-x86_64-desktop.tar.gz` (core `kapi` + desktop window `kapi-app`) or
  `kapi-0.1.0-x86_64-linux.tar.gz` (core `kapi` + `kapi-tray`, headless/CLI use).

Verify checksums (`SHA256SUMS`, `SHA256SUMS-bundles`, `SHA256SUMS-desktop`) and build provenance before
installing:

```sh
sha256sum -c --ignore-missing SHA256SUMS-bundles
gh attestation verify kapi-0.1.0-amd64.deb --repo BnSirius/kapi
```

Create a vault and start the server:

```sh
kapi init --data-dir ~/kapi-data      # new vault; asks for a password, prints a recovery key
kapi serve --data-dir ~/kapi-data     # starts locked; unlock from the panel
```

Open the panel at <http://127.0.0.1:8765/panel> and enter the password to unlock the vault. Keep the recovery
key somewhere safe: without the password and the key the data cannot be recovered.

To start kapi with your session:

```sh
kapi device enroll --data-dir ~/kapi-data              # optional: unlock through the Secret Service
kapi autostart enable --data-dir ~/kapi-data --port 8765
```

This writes a systemd user unit (`kapi.service`, template in `packaging/systemd/`). If you use the standalone
core tarball, start the tray with `kapi-tray autostart enable` or from your compositor. To run an offline,
read-only installation check (data directory permissions, vault files, desktop app and autostart status):

```sh
kapi doctor [--data-dir ~/kapi-data] [--json]
```

### Server (Docker)

`deploy/docker/compose.yaml` runs only `kapi` bound to `127.0.0.1:8765` using the published GHCR image
(`ghcr.io/bnsirius/kapi:0.1.0`). Put your own HTTPS reverse proxy or tunnel (Caddy, Nginx, Traefik, Cloudflare
Tunnel, Tailscale Serve) in front of it. No git clone is needed:

```sh
mkdir -p ~/kapi && cd ~/kapi
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/compose.yaml
curl -fsSL  https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/env.ornek -o .env
# set KAPI_DOMAIN, KAPI_IMAGE=ghcr.io/bnsirius/kapi:0.1.0 and KAPI_TRUSTED_PROXIES in .env
docker compose up -d
docker compose exec kapi kapi setup-code --data-dir /data   # one-time setup code
```

Then open `https://KAPI_DOMAIN/panel` through your reverse proxy/tunnel and create the vault there. Reverse
proxy examples, restarts, updates and the lock behaviour are described in [docs/en/DOCKER.md](docs/en/DOCKER.md).

### Building from source

Requirements:

- Linux, the Rust toolchain pinned in `rust-toolchain.toml` (1.100.0; `rustup` picks it up automatically),
  `git`.
- A C compiler, `make` and `perl`: SQLCipher and OpenSSL are compiled from source and linked into the binary.
- For the system tray: a StatusNotifier host (KDE, waybar tray module, GNOME AppIndicator extension, ...).
- `secret-tool` (libsecret) if you want to unlock the vault with a device key stored in the Secret Service.
- For the optional Tauri window in `shell/tauri`: WebKitGTK 4.1, GTK 3 and libsoup 3 with their development
  packages.

The repository does not contain `vendor/`, but `.cargo/config.toml` points crates.io to it. Generate it once
from `Cargo.lock` (the only step that needs the network; the config file is moved aside while vendoring), then
build offline:

```sh
git clone https://github.com/BnSirius/kapi && cd kapi
cfg=$(mktemp) && mv .cargo/config.toml "$cfg"
cargo vendor --locked vendor > /dev/null; status=$?
mv "$cfg" .cargo/config.toml
[ "$status" -eq 0 ] || echo "cargo vendor failed" >&2

cargo build --release --locked --offline -p kapi-server -p kapi-desktop
```

The binaries are placed in `target/release/kapi` and `target/release/kapi-tray`. To build the Docker image
locally from source instead of pulling from GHCR, see
[Building from source in the Docker guide](docs/en/DOCKER.md#building-from-source-fallback).

## Sources

Enter the settings in the panel under Sources. Only one music source can be active at a time.

| Source | What it reads | What you need |
| --- | --- | --- |
| ActivityWatch | Window, AFK and browser activity | ActivityWatch running on the same machine (default `http://127.0.0.1:5600`); `aw-watcher-web` for site durations |
| Super Productivity | Tasks and daily work records | Super Productivity desktop app with its local REST API (default `http://127.0.0.1:3876`) and its API token |
| Last.fm | Listening history, now playing | Last.fm username and an API key from <https://www.last.fm/api/account/create>; since December 2026 the Last.fm API requires a Pro subscription (ListenBrainz is the free alternative) |
| ListenBrainz | Public listening history | ListenBrainz username and a contact address for the User-Agent; no key |
| Maloja | Scrobbles from your Maloja server | Server address; API key only if your server requires one |
| Koito | Scrobbles and now playing from your Koito server | Server address; API key if the login gate is on |
| Scrobble intake | Listens pushed by clients (ListenBrainz protocol) | A kapi token with the `scrobble.write` scope |
| Trakt | Watch history and ratings | A Trakt application Client ID (create one at <https://app.trakt.tv/settings/apps/api/new>); you authorize with a device code |
| Jellyfin | Self-hosted watch and listening history | Jellyfin server URL and API key / access token |
| Steam | Library, playtime, current game, achievements | Steam Web API key (<https://steamcommunity.com/dev>) and your SteamID64 |
| RetroAchievements | Recently played games and earned achievements (cloud, transferable) | RetroAchievements username and Web API key |
| Heroic | Local playtime and game library (Epic/Legendary, GOG, Amazon/Nile, Sideload; read-only, desktop only) | Heroic Games Launcher on the same machine (`store/timestamp.json` and store metadata; auto-detected under XDG/Flatpak or set via `config_dir` in `/v1/sources/heroic`) |
| Lutris | Local playtime and game library, excluding `steam` runner (read-only, desktop only) | Lutris on the same machine (`pga.db` opened strictly read-only; auto-detected under XDG/Flatpak or set via `db_path` in `/v1/sources/lutris`) |
| Game scrobble intake | Live `playing_now` status and exact game sessions pushed by launchers or `kapi game-wrap` | A kapi token with the `game_scrobble.write` scope |
| Generic ingest API | Custom events, batches and live presence (`POST /v1/ingest/{events,batch,now}`) | An isolated kapi token with an `ingest:<name>` scope |
| Hardcover | Books and reading status | Hardcover API token (see <https://docs.hardcover.app/api/getting-started/>) |
| Media enrichment | Posters, covers, game & music metadata | Optional: TMDB read access token; IGDB Twitch `client_id` + `client_secret`; a MusicBrainz User-Agent with a contact address; Last.fm key for cover fallback |

Heroic and Lutris are local/desktop-only sources: they cannot be transferred between devices and are disabled on
`--role server` instances. Both compute estimated `game` span events from positive playtime deltas after a
baseline. RetroAchievements and `game_scrobble` are transferable and eligible for server instances; `game_scrobble`
can stay enabled alongside Steam or any other game source.

### Game wrapper (`kapi game-wrap`)

`kapi game-wrap` wraps an external game command (Lutris, Heroic, Steam custom launch options or shell scripts),
announces `playing_now`, measures wall-clock duration, announces `stopped`, and submits an exact `session` event
to `POST /v1/games/scrobble` when elapsed time reaches `--min-seconds`:

```sh
KAPI_GAME_TOKEN="kapi_..." kapi game-wrap \
  --game "Hades II" [--platform Lutris] [--external-id <id>] \
  [--url http://127.0.0.1:8765] [--token-env KAPI_GAME_TOKEN | --token-file <path>] \
  [--min-seconds 30] [--dry-run] -- <command...>
```

- Tokens are never accepted as a CLI flag (`--token` is rejected); use `--token-env` (default `KAPI_GAME_TOKEN`)
  or `--token-file` (regular file ≤ 4096 bytes; mutually exclusive with `--token-env`).
- `--url` defaults to `http://127.0.0.1:8765` and allows loopback `http://` or remote `https://` only.
- `--min-seconds` defaults to `30` (max `604800` / 7 days). Requests are best-effort with short timeouts and
  never alter the wrapped command's exit code.

### One-time history import

`kapi import` imports past exports offline into the local vault (no network calls). It reads the vault password
from a hidden prompt, enforces existing `never-store` rules, and deduplicates by `dedup_key` so re-running an
import is idempotent:

```sh
kapi import --data-dir ~/kapi-data --format <format> --input <file> [--dry-run] [--json]
```

Supported `--format` values:
- `spotify` — Spotify Extended Streaming History JSON (`Streaming_History_Audio_*.json`; streams under 30 s skipped)
- `goodreads` — Goodreads library export CSV
- `storygraph` — StoryGraph export CSV
- `letterboxd` — Letterboxd CSV (`diary.csv`, `watched.csv`, `ratings.csv`)
- `backloggd` — Backloggd export CSV
- `hltb` — HowLongToBeat CSV or JSON export

Use `--dry-run` to preview parsed, duplicate and rule-filtered counts without writing, and `--json` for a
machine-readable summary. Input files are bounded to 64 MiB and 500,000 records.

## API

Create a token and call an endpoint:

```sh
kapi token create --data-dir ~/kapi-data --name demo --scope read
curl -H "Authorization: Bearer kapi_..." http://127.0.0.1:8765/v1/now
```

Scopes are `read`, `control`, `admin`, `scrobble.write`, `game_scrobble.write` and `ingest:<name>` (the
write/ingest intake scopes are single-scope only and are not implied by `admin`). Responses are filtered by
the view bound to the token. See [docs/en/API.md](docs/en/API.md) for endpoints, errors and
the event stream; a machine-readable schema is in [spec/openapi/kapi.json](spec/openapi/kapi.json).

### Query CLI (JSONL)

`kapi query` reads directly from the encrypted vault (via the hidden password prompt) and emits one compact
JSON object per line, filtered strictly by `--view` (defaults to `owner`; unknown or disabled views fail
instead of falling back):

```sh
kapi query --data-dir ~/kapi-data --kind timeline|usage|now [--view <name>] [--type <types>] [--start <iso>] [--end <iso>] [--limit <1..1000>]
```

- `--type` takes a comma-separated list (`listen,watch,read,game,achievement,rating,work`) and applies to
  `--kind timeline`.
- `--start` and `--end` take timezone-aware ISO-8601 timestamps (not valid with `--kind now`).

### MCP server (stdio)

`kapi mcp` runs a view-scoped, read-only JSON-RPC 2.0 MCP server over stdio for local AI clients:

```sh
KAPI_MCP_TOKEN="kapi_..." kapi mcp [--url http://127.0.0.1:8765] [--token-env KAPI_MCP_TOKEN | --token-file <path>]
```

- **Security boundary:** `kapi mcp` never opens the vault directly; it only sends authenticated `GET` requests
  to a running `kapi` server using a `read`-scoped bearer token, so clients see only what that token's view
  permits (create view-scoped tokens in `/panel` or via `POST /v1/tokens`; `kapi token create` binds to
  `owner`).
- **Token and URL rules:** tokens are read from `--token-env` (default `KAPI_MCP_TOKEN`) or `--token-file`
  (regular file, symlinks rejected), never as a CLI argument. `--url` defaults to `http://127.0.0.1:8765` and
  accepts only loopback `http://` or `https://` URLs without credentials. Error messages never expose tokens,
  URLs or raw HTTP bodies.
- **Exposed tools (all read-only):** `kapi_status`, `kapi_now`, `kapi_timeline`, `kapi_summary`,
  `kapi_stats_top`, `kapi_wrapped`, `kapi_search`, `kapi_media`, `kapi_reviews`.

## Documentation & examples

- [Docker & server guide](docs/en/DOCKER.md) — minimal Docker Compose, reverse proxy/tunnel examples, backups and unlock flow
- [Sync guide](docs/en/SYNC.md) — pairing devices, shared folders and HTTPS push sync
- [Packaging & releases](docs/en/PACKAGING.md) — Linux archives, AppImage, `.deb`/`.rpm`, AUR (`kapi` / `kapi-bin`) and update signing
- [API contract](docs/en/API.md) & [OpenAPI spec](spec/openapi/kapi.json) — endpoints, scopes, errors and SSE stream
- [Release notes](docs/en/RELEASE-NOTES.md) — v0.1.0 summary and compatibility notes
- [Examples](examples/) — zero-dependency [site card](examples/site-karti/README.md) and [ingest/webhook client](examples/ingest-ve-webhook/README.md)

## Privacy and trust

- Your data stays in the vault you run, encrypted on disk. The vault key is protected by your password and,
  optionally, by a device key in the Secret Service.
- kapi has no analytics and no telemetry. It contacts outside services for the sources you enable and the
  media providers you configure. It also checks for new releases: about once a day it fetches a small signed
  file (`latest.json`) from the GitHub release of this repository and verifies the signature. GitHub sees your IP
  address and the kapi version; no vault data, account or device identifier is sent. The check never installs
  anything. You can turn it off in the panel (or set `enabled` to `false` in `update.json` in the data
  directory); when it is off, no request is made.
- API keys and tokens are stored encrypted in the vault, never in plain configuration files, and are not
  written to logs.
- The server listens on `127.0.0.1` by default (including in Docker Compose). For remote access put it behind
  your own TLS reverse proxy or tunnel (Caddy, Nginx, Traefik, Cloudflare Tunnel, Tailscale).
- Found a vulnerability? Please report it privately: [SECURITY.md](SECURITY.md).

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). The basic checks:

```sh
cargo test --workspace --locked --offline
for f in panel/tests/*.mjs; do node "$f"; done      # panel tests; every file runs in its own process
```

Layout: `crates/` (Rust workspace; `kapi-server` builds the `kapi` binary, `kapi-desktop` builds `kapi-tray`),
`panel/` (admin panel, plain HTML/CSS/JS embedded in the binary), `app/` (summary web app, React + Vite +
TypeScript; the built output in `app/dist` is committed), `shell/tauri/` (optional desktop window),
`spec/` (API schema and fixtures), `deploy/docker/`, `docs/`.

## Why this stack

I like low-level programming and started kapi partly to get better at it, so the stack goes down to the
storage, the encryption and the sync protocol instead of hiding them behind a service. kapi also runs in the
background all day and holds your keys and history, so the choices favour a small footprint, few moving parts
and data that stays encrypted.

- **Rust for the core.** One self-contained binary with low idle memory and CPU, memory safety for the code
  that parses network input and handles keys, and the same language as the tray and the desktop window.
- **SQLite with SQLCipher.** Personal-scale data does not need a database server. SQLCipher encrypts the whole
  file on disk and is compiled into the binary, so there is no system library to match. The vault key is
  wrapped by a key derived from your password with Argon2id, plus a one-time recovery key.
- **Signed, encrypted sync packets.** The shared folder (Syncthing, Nextcloud, ...) or the server in between is
  treated as untrusted storage. Packets are encrypted with XChaCha20-Poly1305 and signed with Ed25519 per
  device, so tampering and replays are rejected. The database file itself is never synced.
- **hyper, tokio and rustls with a small hand-written router.** Fewer dependencies to audit and keep updated.
- **Admin panel in plain HTML, CSS and JavaScript.** No build step and no CDN; it is embedded in the binary and
  works offline. The tool that manages your keys stays simple to read.
- **Summary app in React + Vite.** Charts, animations and Wrapped need a richer UI. It is written once, builds
  to static files, is served at `/app` and is shown as-is in the desktop window. Dependencies are kept to one
  chart and one animation library and locked with `package-lock.json`.
- **Tauri 2 for the desktop window.** It uses the system WebView instead of shipping Chromium: the shell binary
  is about 3.3 MiB and opens in roughly 350–420 ms. It was tested on a Wayland compositor (Hyprland) before it
  was chosen.
- **Minimal Docker Compose for servers.** Ships only the hardened `kapi` container bound to `127.0.0.1:8765`
  so you can plug in your own reverse proxy or tunnel.
- **Vendored dependencies and `--locked --offline` builds.** After vendoring, builds need no network and use
  exactly the versions in `Cargo.lock`; `cargo deny` and `npm audit` check them in CI.
- **AGPL-3.0.** kapi is a server. Under the AGPL, anyone who runs a modified version as a service has to share
  its source, which the GPL does not require.

## Built with AI

kapi is developed entirely with AI. The code, the tests and the documentation were written by AI coding
agents; none of it was written by hand. I started kapi because I like low-level programming and wanted a
project to improve with; I set the direction, make the product and privacy decisions, review the results and
use kapi every day.

What this means for you:

- The automated checks (Rust tests, panel tests, cargo-deny, clippy) pass on every change, and the agents
  ran security reviews against the code. None of that is an independent, human security audit.
- Treat kapi as early software. Keep the recovery key and backups, and do not expose it to the internet
  without a TLS reverse proxy.
- If you contribute with AI tools too, say so in the pull request, along with what you checked yourself.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
