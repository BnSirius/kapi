[Türkçe](../DOCKER.md) | English

# Docker setup

The files for running kapi with Docker on a server are under `deploy/docker/`: `Dockerfile`, `compose.yaml`,
`compose.build.yaml` (override for building from source), and `env.ornek`. The server role's API behaviour is
documented in [API.md](API.md).

The default `compose.yaml` starts **only the `kapi` container** and binds it to `127.0.0.1:8765` on the host.
Bring your own HTTPS reverse proxy or tunnel (Caddy, Nginx, Traefik, Cloudflare Tunnel, Tailscale Serve). The
prebuilt image pushed to GHCR on release tags is the default; building from source is the fallback
(`compose.build.yaml`).

## Architecture

```
internet ──HTTPS──> Your reverse proxy / tunnel ──> 127.0.0.1:8765 (kapi)
                    (Caddy / Nginx / Traefik /           └─ /data (kapi-data volume)
                     Cloudflare Tunnel / Tailscale)
```

- **kapi** listens only on `127.0.0.1:8765` on the host (`127.0.0.1:${KAPI_BIND_PORT:-8765}:8765`); plain
  HTTP is never exposed on `0.0.0.0`.
- **Reverse proxy / tunnel:** your proxy handles TLS termination and sets `Host`, `X-Forwarded-For`, and
  `X-Forwarded-Proto`. kapi trusts these headers only when the TCP peer is listed in `KAPI_TRUSTED_PROXIES`;
  if left empty, `X-Forwarded-*` headers are ignored.
- **Security headers:** kapi sends CSP, `X-Frame-Options`, `nosniff`, `Referrer-Policy`,
  `Cache-Control: no-store`, and HSTS headers itself; you do not need to duplicate them in your proxy.
- **Resource limits and hardening:** `pids_limit: 256`, `mem_limit: 1g`, `read_only: true`,
  `cap_drop: [ALL]`, `no-new-privileges:true`, non-root user (`10001`). Raise `mem_limit` if large vaults or
  summary builds need more memory.
- **Request body limit:** kapi enforces per-endpoint limits (largest is 4 MiB for sync packets). Allow at
  least `5 MB` request bodies in your proxy and configure appropriate read timeouts for long-lived
  connections (`/v1/stream` SSE).
- **Image:** the build stage compiles offline with `--locked --offline` and `vendor/`; SQLCipher and OpenSSL
  are statically linked into the binary. The runtime image is based on `debian:bookworm-slim`. `HEALTHCHECK`
  calls `GET /health` from inside the container (`/health` returns only `{"status":"ok"}` to anonymous callers;
  lock state is reported by `GET /v1/panel/session`).

## Configuration (`kapi.toml` or environment)

`kapi serve` reads non-secret settings from three places with precedence **CLI > environment > file > default**.

| Setting | Flag | Environment | `kapi.toml` key |
| --- | --- | --- | --- |
| Data directory | `--data-dir` | `KAPI_DATA_DIR` | `data_dir` |
| Role | `--role` | `KAPI_ROLE` | `role` |
| Bind address | `--host` | `KAPI_HOST` | `host` |
| Port | `--port` | `KAPI_PORT` | `port` |
| Allowed public hosts | `--allowed-host` | `KAPI_ALLOWED_HOSTS` (comma-separated) | `allowed_hosts` |
| Trusted proxies | `--trusted-proxy` | `KAPI_TRUSTED_PROXIES` (comma-separated) | `trusted_proxies` |
| CORS origins for `/public/*` | `--public-cors-origin` | `KAPI_PUBLIC_CORS_ORIGINS` (comma-separated) | `public_cors_origins` |
| Connection limit | `--max-connections` | `KAPI_MAX_CONNECTIONS` | `max_connections` |
| Initial setup mode (`--role server` only, when no vault exists) | `--setup` | `KAPI_SETUP` (`1`/`0`) | `setup` |
| Config file | `--config PATH` | `KAPI_CONFIG` | – |

- `trusted_proxies` accepts single IPs or CIDRs, e.g. `172.17.0.1` or `172.20.0.0/24`. Overly broad ranges are
  rejected: minimum prefix is `/8` for IPv4 and `/32` for IPv6 (`0.0.0.0/0` and `::/0` are rejected). Host bits
  must be zero (`10.0.0.1/8` is rejected). Give the narrowest range possible (only your proxy's IP).
- `public_cors_origins` (empty by default = no CORS): exact `scheme://host[:port]` origins allowed to read
  **only** the tokenless `/public/*` endpoints from a browser.
- **Strict:** unknown keys, unknown `KAPI_*` environment variables, and any key whose name contains
  `password`, `passwd`, `secret`, `token`, `key`, `recovery`, `credential`, `auth`, or `cookie` are rejected.
- Only `serve` reads these sources. Subcommands such as `init`, `token`, and `sync` require `--data-dir`.

## Prebuilt image (GHCR)

On `v*` tags, `release.yml` builds `deploy/docker/Dockerfile` and pushes it to GitHub Container Registry
(`ghcr.io/bnsirius/kapi`, `linux/amd64`):

```sh
docker pull ghcr.io/bnsirius/kapi:0.1.0
```

- Tags: version tag (`0.1.0` for `v0.1.0`), plus `latest` on stable releases. Pre-releases get only the version
  tag.
- The GHCR image (`ghcr.io/bnsirius/kapi:0.1.0`) is public; no authentication is required to pull it.
- In production, pin `KAPI_IMAGE=ghcr.io/bnsirius/kapi:0.1.0` (or `@sha256:<digest>`) in `.env`.

## Setup

### 2-file setup (default — GHCR image)

No repository clone is needed on the server; download only `compose.yaml` and `.env`:

```sh
mkdir -p ~/kapi && cd ~/kapi
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/compose.yaml
curl -fsSL  https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/env.ornek -o .env
# set KAPI_DOMAIN, KAPI_IMAGE, and (for your proxy) KAPI_TRUSTED_PROXIES in .env
docker compose up -d
docker compose ps          # kapi should report "healthy"
docker compose exec kapi kapi setup-code --data-dir /data
```

### Building from source (fallback)

If you want to test local changes or build the image yourself:

```sh
cd deploy/docker
cp env.ornek .env          # fill in KAPI_DOMAIN and KAPI_TRUSTED_PROXIES
docker compose -f compose.yaml -f compose.build.yaml up -d --build
docker compose ps          # kapi should report "healthy"
```

`compose.build.yaml` only adds `build:` and tags the image as `kapi:local` (`KAPI_IMAGE` is ignored).

### Reverse proxy and tunnel examples

`kapi` listens on `127.0.0.1:8765` on the host. Forward traffic from your chosen proxy and set the internal IP
that reaches the container in `KAPI_TRUSTED_PROXIES` inside `.env` (for a host proxy connecting to
`127.0.0.1:8765`, this is usually the Compose network gateway — check the `Gateway` field in
`docker network inspect kapi_default`).

**Caddy (installed on host):**
```caddyfile
kapi.example.org {
    log { output discard }
    reverse_proxy 127.0.0.1:8765
}
```

**Nginx (installed on host):**
```nginx
location / {
    proxy_pass http://127.0.0.1:8765;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto https;
    proxy_buffering off;          # required for /v1/stream SSE
    client_max_body_size 5m;
}
```

**Cloudflare Tunnel (`cloudflared`):**
- In the Zero Trust dashboard (or `config.yml`), route `kapi.example.org` to `http://127.0.0.1:8765`. No
  ports 80/443 need to be opened on the host.

**Tailscale Serve (private HTTPS for your tailnet devices):**
```sh
tailscale serve --bg http://127.0.0.1:8765
```
*(Set `KAPI_DOMAIN` to `<machine>.<tailnet>.ts.net`.)*

> **Access log note:** `GET /v1/sync/read?...` carries read parameters in the URL query string. Disable access
> logs in your proxy if possible, or omit query strings from logs.

### 1. Get the setup code and create the vault in the panel (once)

`KAPI_SETUP=1` is enabled by default: when no vault exists in the data directory, kapi starts in **setup mode**
(ignored once a vault exists). Read the one-time setup code (kept in memory, never written to disk):

```sh
docker compose exec kapi kapi setup-code --data-dir /data
```

1. Open `https://KAPI_DOMAIN/panel` in a browser; the initial setup screen appears.
2. Enter the code, your vault password (at least 8 characters), a device name, and your time zone.
3. The **recovery key** is shown once — store it somewhere safe.
4. The server remains locked; enter your password to unlock the vault.

**Fallback (`kapi init`):**
```sh
docker compose run --rm kapi init --data-dir /data
```

### 2. Unlocking from the panel or over SSH

The server always starts **locked**. Unlock it with your password at `https://KAPI_DOMAIN/panel`. If you hit
the network rate limit or prefer unlocking over SSH:

```sh
docker compose exec kapi kapi unlock --data-dir /data
```

### Restarts, updates, and lock behaviour

**Every time the server restarts, it comes up locked; until you unlock it, cloud sources do not collect data
and `/public/*` returns `404`.** This is by design: neither the password nor the recovery key is stored on the
server disk.

- A `healthy` status from `HEALTHCHECK` does not mean the vault is **unlocked** (`/health` returns `200` even
  when locked).
- To monitor lock state externally (Uptime Kuma / cron):
  ```sh
  curl -fsS https://KAPI_DOMAIN/v1/panel/session | grep -q '"locked":false' || echo "kapi locked"
  ```
- Once unlocked, cloud sources catch up from their saved cursors; only real-time state during the locked
  interval (`now playing`) cannot be reconstructed.

### 3. Sync

The server vault joins your sync group through normal pairing; devices set the push target with
`kapi sync push-target https://KAPI_DOMAIN`. Details: [SYNC.md](SYNC.md#pushing-to-a-server-over-https).

## Updating

```sh
cd ~/kapi
docker compose pull
docker compose up -d
docker compose ps && docker compose logs --tail 50 kapi
```

Because updating restarts the container, unlock the vault again from the panel or with
`docker compose exec kapi kapi unlock --data-dir /data`.

## Backup and restore

For a consistent copy, stop kapi and archive the `kapi-data` volume:

```sh
docker compose stop kapi
mkdir -p ~/kapi-backup
docker run --rm -v kapi_kapi-data:/data:ro -v ~/kapi-backup:/backup debian:bookworm-slim \
  tar czf /backup/kapi-vault-$(date +%F).tgz -C /data .
docker compose start kapi
```

Restore:

```sh
docker compose stop kapi
docker run --rm -v kapi_kapi-data:/data -v ~/kapi-backup:/backup debian:bookworm-slim \
  sh -c 'rm -rf /data/* /data/.[!.]* 2>/dev/null; tar xzf /backup/kapi-vault-DATE.tgz -C /data && chown -R 10001:10001 /data'
docker compose start kapi
```
