English | [Türkçe](#katkı-rehberi-türkçe)

# Contributing

Thanks for looking at kapi. Issues and pull requests are welcome, in English or Turkish.

## Before you start

- For a bug, open an issue with the steps to reproduce, what you expected and what happened. Leave out real
  personal data, tokens and vault files; synthetic examples are enough.
- For a larger change or a new source, open an issue first so we can agree on the shape before you write
  the code.
- Security problems go through [SECURITY.md](SECURITY.md), not public issues.

## Building and checking

Set up `vendor/` once as described in the [README](README.md#building-from-source), then:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
for f in panel/tests/*.mjs; do node "$f"; done
```

CI runs the same checks plus `cargo deny check`. A pull request should keep all of them green.

## Isolated runner and your own data

kapi handles very personal data, so the project runs build and test code in an isolated environment, and you
should do the same with your own data:

- Never point tests, scripts or development builds at your real kapi data (`~/.local/share/kapi`,
  `~/.config/kapi`), your ActivityWatch data, keyring or real accounts (Last.fm, Trakt, Steam, Hardcover, ...).
- On Linux with Bubblewrap you can run any check through `scripts/agent-safe-run.py`. It starts the command in
  new network, PID and IPC namespaces with a clean environment and a temporary HOME, and refuses to run if the
  isolation cannot be set up:

  ```sh
  /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/rust-check.py
  /usr/bin/python3 -I -S scripts/agent-safe-run.py node panel/tests/media.mjs
  /usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/vitest/vitest.mjs run --root app --configLoader runner
  ```

## Rules for changes

- Tests and fixtures use synthetic data only. Never commit real listening history, account names, API keys,
  tokens or vault files, and never point tests at real accounts or a running personal kapi.
- Keep secrets out of logs, exports and error messages.
- New API fields or endpoints update `spec/openapi/kapi.json` and the panel or app mock data that mirrors it.
- One topic per pull request, with a short description of what changed and why.

## Using AI tools

kapi itself is developed entirely with AI coding agents (see "Built with AI" in the [README](README.md#built-with-ai)),
so AI-assisted contributions are welcome. Please say in the pull request which tools you used and what you
reviewed or tested yourself. Passing checks and agent reviews are not a substitute for that.

## License

By contributing you agree that your contribution is licensed under AGPL-3.0-or-later, the license of this
project. Only submit code you wrote or have the right to license that way, and do not copy code from other
projects unless its license is compatible and you say so in the pull request.

---

## Katkı rehberi (Türkçe)

kapi'ye baktığın için teşekkürler. Issue ve pull request'ler Türkçe veya İngilizce olarak açıktır.

### Başlamadan önce

- Hata bildirimi için yeniden üretme adımlarını, beklediğin davranışı ve gerçekleşen durumu yaz. Gerçek kişisel
  veri, token ve kasa dosyası ekleme; yapay örnekler yeterlidir.
- Büyük bir değişiklik veya yeni bir kaynak eklemeden önce konu üzerine anlaşabilmek için bir issue aç.
- Güvenlik sorunlarını herkese açık issue yerine [SECURITY.md](SECURITY.md#güvenlik-politikası-türkçe)
  üzerinden bildir.

### Derleme ve kontroller

`vendor/` dizinini [README.tr.md](README.tr.md#kaynaktan-derleme) içinde anlatıldığı gibi bir kez hazırla,
ardından:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
for f in panel/tests/*.mjs; do node "$f"; done
```

CI aynı kontrollere ek olarak `cargo deny check` çalıştırır. Bir pull request tümünü yeşil tutmalıdır.

### İzole çalıştırıcı ve kendi verin

kapi kişisel veriler işler; bu yüzden proje derleme ve test kodunu izole bir ortamda çalıştırır. Kendi verin
için de aynısını yapmalısın:

- Testleri, betikleri veya geliştirme derlemelerini hiçbir zaman gerçek kapi verine (`~/.local/share/kapi`,
  `~/.config/kapi`), ActivityWatch verine, anahtar zincirine veya gerçek hesaplarına (Last.fm, Trakt, Steam,
  Hardcover, ...) yönlendirme.
- Bubblewrap kurulu Linux sistemlerde tüm kontrolleri `scripts/agent-safe-run.py` üzerinden çalıştırabilirsin.
  Çalıştırıcı komutu yeni ağ, PID ve IPC namespace'lerinde, temiz bir ortam ve geçici HOME ile başlatır;
  izolasyon kurulamazsa çalışmayı reddeder:

  ```sh
  /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/rust-check.py
  /usr/bin/python3 -I -S scripts/agent-safe-run.py node panel/tests/media.mjs
  /usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/vitest/vitest.mjs run --root app --configLoader runner
  ```

### Değişiklik kuralları

- Testler ve fixture'lar yalnızca yapay veri kullanır. Gerçek dinleme geçmişi, hesap adı, API anahtarı, token
  veya kasa dosyası commit etme; testleri gerçek hesaplara ya da çalışan kişisel kapi örneğine yönlendirme.
- Sırları loglardan, dışa aktarımlardan ve hata mesajlarından uzak tut.
- Yeni API alanları veya uçları `spec/openapi/kapi.json` dosyasını ve bunları yansıtan panel/uygulama mock
  verilerini günceller.
- Her pull request tek bir konuya odaklanır; neyin neden değiştiğini kısaca açıklar.

### Yapay zekâ araçları kullanımı

kapi'nin kendisi tamamen yapay zekâ kodlama ajanlarıyla geliştiriliyor (bkz.
[README.tr.md](README.tr.md#yapay-zekâ-ile-geliştirildi)); bu yüzden yapay zekâ destekli katkılar kabul edilir.
Pull request'te hangi araçları kullandığını ve kendin neleri inceleyip test ettiğini belirt. Otomatik
kontrollerin ve ajan incelemelerinin geçmesi bunun yerine geçmez.

### Lisans

Katkıda bulunarak katkının bu projenin lisansı olan AGPL-3.0-or-later altında lisanslanmasını kabul edersin.
Yalnızca kendin yazdığın veya bu şekilde lisanslama hakkına sahip olduğun kodu gönder; başka projelerden
kod kopyalarken lisansın uyumlu olduğundan emin ol ve pull request'te açıkça belirt.
