# Security policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately through GitHub:
**Security → Report a vulnerability** on <https://github.com/BnSirius/kapi/security/advisories/new>.

Include what you found, how to reproduce it, which version or commit you tested and how you run kapi (package, Docker or source; desktop or server). Do not include real
personal data, tokens or vault files; synthetic examples are enough.

You will get an answer as soon as possible. kapi is a one-person project, so there is no fixed response time.
Once a fix is released, the advisory is published and you are credited unless you prefer otherwise.

## Supported versions

Only the latest commit on `main` is supported. There are no maintained release branches yet.

## Scope

In scope: the `kapi` server and API, the admin panel, the summary app, the tray and the Tauri window, the sync
protocol, the vault encryption, the update check and its signature verification, the release and packaging
pipeline (`.github/workflows/`, `packaging/`) and the Docker setup in `deploy/docker/`.

Out of scope: vulnerabilities in third-party services kapi talks to (Last.fm, Trakt, Steam and so on), and
setups that expose kapi to the internet without a TLS reverse proxy.

Note: kapi is developed entirely with AI coding agents and has not had an independent human security audit.
See "Built with AI" in the [README](README.md).

---

## Güvenlik politikası (Türkçe)

Güvenlik sorunları için herkese açık issue açma. <https://github.com/BnSirius/kapi/security/advisories/new>
adresinden (**Security → Report a vulnerability**) gizli bildir. Ne bulduğunu, nasıl yeniden üretildiğini ve
hangi sürümü ya da commit'i denediğini yaz; gerçek kişisel veri, token ya da kasa dosyası ekleme. Yalnız `main`
dalının son hali desteklenir. kapi tamamen yapay zekâ ajanlarıyla geliştiriliyor ve bağımsız bir insan güvenlik
denetiminden geçmedi.
