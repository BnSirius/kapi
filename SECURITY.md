English | [Türkçe](#güvenlik-politikası-türkçe)

# Security policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately through GitHub:
**Security → Report a vulnerability** on <https://github.com/BnSirius/kapi/security/advisories/new>.

Include what you found, how to reproduce it, which version or commit you tested and how you run kapi (package,
Docker or source; desktop or server). Do not include real personal data, tokens or vault files; synthetic
examples are enough.

You will get an answer as soon as possible. kapi is a one-person project, so there is no fixed response time.
Once a fix is released, the advisory is published and you are credited unless you prefer otherwise.

## Supported versions

The latest release (`v0.1.0`) and the `main` branch are supported. Older releases are not maintained.

## Scope

In scope: the `kapi` server and API, the admin panel, the summary app, the tray and the Tauri window, the sync
protocol, the vault encryption, the update check and its signature verification, the release and packaging
pipeline (`.github/workflows/`, `packaging/`) and the Docker setup in `deploy/docker/`.

Out of scope: vulnerabilities in third-party services kapi talks to (Last.fm, Trakt, Steam and so on), and
setups that expose kapi to the internet without a TLS reverse proxy.

Note: kapi is developed entirely with AI coding agents and has not had an independent human security audit.
See "Built with AI" in the [README](README.md#built-with-ai).

---

## Güvenlik politikası (Türkçe)

### Zafiyet bildirimi

Güvenlik sorunları için herkese açık issue açma. GitHub üzerinden gizli bildir:
<https://github.com/BnSirius/kapi/security/advisories/new> (**Security → Report a vulnerability**).

Ne bulduğunu, nasıl yeniden üretildiğini, hangi sürümü veya commit'i denediğini ve kapi'yi nasıl
çalıştırdığını (paket, Docker veya kaynak; masaüstü veya sunucu) yaz. Gerçek kişisel veri, token veya kasa
dosyası ekleme; yapay örnekler yeterlidir.

Mümkün olan en kısa sürede yanıt verilir. kapi tek kişilik bir projedir, bu nedenle sabit bir yanıt süresi
yoktur. Düzeltme yayımlandığında güvenlik duyurusu açılır ve aksini istemediğin sürece bildiriminle
anılırsın.

### Desteklenen sürümler

Son sürüm (`v0.1.0`) ve `main` dalı desteklenir. Eski sürümlere bakım verilmez.

### Kapsam

Kapsam içi: `kapi` sunucusu ve API'si, yönetim paneli, özet uygulaması, sistem tepsisi ve Tauri penceresi,
senkron protokolü, kasa şifrelemesi, güncelleme denetimi ve imza doğrulaması, yayın ve paketleme hattı
(`.github/workflows/`, `packaging/`) ile `deploy/docker/` altındaki Docker kurulumu.

Kapsam dışı: kapi'nin konuştuğu üçüncü taraf servislerdeki (Last.fm, Trakt, Steam vb.) zafiyetler ve kapi'yi
TLS ters vekil olmadan internete açan kurulumlar.

Not: kapi tamamen yapay zekâ kodlama ajanlarıyla geliştiriliyor ve bağımsız bir insan güvenlik denetiminden
geçmedi. Ayrıntılar için [README.tr.md](README.tr.md#yapay-zekâ-ile-geliştirildi).
