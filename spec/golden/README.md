# Altın vaka seti (golden)

Türkçe | [English](#english)

Bu klasör, **tamamen yapay** girdilerle üretilmiş ve dondurulmuş davranış vakalarını içerir;
Rust eşdeğerlik testlerinin karşılaştırma kaynağıdır. Üretici repoda yoktur; set yalnız okunur.
Gerçek kasa, ActivityWatch,
keyring, hesap veya servis verisi hiçbir vakada yoktur; üretici gerçek ağı,
keyring'i ve soketleri koruma katmanıyla engeller ve yalnız
`scripts/agent-safe-run.py` içinde çalışır.

## Dondurulmuş (22 Kasım 2026)

Bu set **dondurulmuştur**: yeni vaka eklenmez, mevcut vaka dosyaları ve `INDEX.json` /
`SHA256SUMS` elle düzenlenmez. Üretici repoda olmadığı için set yeniden üretilemez.

- Rust davranışı bilerek değişirse (K17), vaka dosyası değil test sürücüsü güncellenir. Sürücü
  yeni alanı önce kendi testinde doğrular, sonra karşılaştırmadan önce çıkarır. Örnek:
  `golden_r4.rs` / `golden_r6.rs`, `totals.watch` kırılımını (film, bölüm, dizi sayısı)
  toplamla tutarlı olduğunu denetledikten sonra siler.
- Yeni davranışın testi buraya değil ilgili crate'in kendi testlerine (`crates/*/tests/`) yazılır.
- Set ilk sürümde (v1.0) bütünüyle emekliye ayrılabilir; o zamana kadar regresyon ağı olarak kalır.

## Düzen

```
spec/golden/
├── INDEX.json     # bicim, vaka_sayisi, vakalar[{id,faz,adapter,dosya,bayt,sha256}]
├── SHA256SUMS     # `sha256sum --check` biçimi, vaka başına bir satır
├── r2/ r3/ r4/ r5/ r6/   # <faz>/<id>.json, vaka başına tek dosya
└── README.md      # bu dosya (üretici dokunmaz)
```

Faz klasörü Rust fazını gösterir:
R2 veri modeli/depo, R3 görünümler/gizlilik, R4 API, R5 kaynaklar, R6 özetler.
R1 (kasa/kripto) ve R7 (geçiş) için altın vaka yoktur; bkz.
[../security/KABUL.md](../security/KABUL.md).

## Vaka dosyası biçimi (`bicim: 1`)

Her dosya UTF-8, `ensure_ascii=false`, anahtarlar sıralı, 2 boşluk girinti, sonda
tek `\n` (kanonik JSON). Üst düzey anahtarlar sabit:

| Anahtar | Anlam |
| --- | --- |
| `id` | Küresel benzersiz; dosya adı `<id>.json`, klasör `faz`'ın küçüğü. |
| `faz` | `R2`…`R6`. |
| `adapter` | Rust test sürücüsünün seçeceği çalıştırma biçimi (aşağıda). |
| `girdi` | Sürücünün yeniden oynatacağı tam, kendi kendine yeten girdi. |
| `beklenen` | Referans çıktı; Rust birebir (JSON eşitliği) üretmelidir. |

Saat her yerde sabit: `2026-11-15T12:30:00Z`. Cihaz kimlikleri yapay sabitlerdir
(`00000000-0000-4000-8000-00000000000{1,2}`). UUIDv7 üretimi ve rastgelelik
üretici içinde sabitlenir; vakalar bu yüzden bayt düzeyinde tekrarlanabilir.

### Adaptörler

| `adapter` | Faz | `girdi` | `beklenen` |
| --- | --- | --- | --- |
| `ingest-operations` | R2 | sıralı `op` listesi (`events`, `usage`, `pause`, `resume`, `never_store`, `rename_device`, `now`, `snapshot`, `finish_snapshots`, `clock`) | her adım için `{sonuc, hata, tablolar}`; `tablolar` listelenmiş depo tablolarının dökümü |
| `ownership-checkpoint` / `-handoff` / `-rejections` | R2 | iki yapay cihaz, tohum ayarları, `release`/`claim` adımları | kayıt, claim sonucu, iki tarafın tablo dökümü; sentinel sır asla dışarı çıkmaz |
| `normalize-text` | R3 | metin listesi | NFKC + Türkçe casefold çıktıları |
| `view-projection` | R3 | görünüm yükü, olaylar, now, kullanım, cihazlar | süzülmüş olay yükleri, now ve kullanım |
| `http-testclient` | R4 | `kurulum` (jetonlar, görünümler, tohum veri), `adimlar` (istek) | adım başına `durum`, `basliklar`, `govde`; saat ilerletme/jeton iptali kenar-dışı adımlardır |
| `source-round` | R5 | `kaynak`, `ayarlar`, betikli HTTP `rotalar`, `turlar` | tur başına hata sözleşmesi, yayımlanan durumlar, gönderilen istekler, bekleme, normalize tablolar |
| `summary-queries` | R6 | `olaylar`, `kullanim`, görünüm, `sorgular` | her sorgu için tam özet |
| `summary-queries-hashed` | R6 | üretici parametreleri (`olaylar: "uretici"`), `sorgular` | sorgu başına `ozet_sha256` + `toplamlar` |

R5 yönlendirme (`rotalar`): `eslesme` (method/host/path/yol_sonu/query/govde_icerir)
ve sıralı `yanitlar`; kuyruğun son yanıtı tekrarlanır. Yanıt gövdesi `json`,
`metin` veya üretilmiş `ham` (`bosluk` / `gzip_tekrar`) olabilir; ağ hatası
`ag_hatasi`. Eşleşmeyen istek üretimi hataya düşürür (sessiz geçmez).
`istekler[].yanit.govde_okundu/kapandi` gövde bütçesi (F09) kanıtıdır.

R5'te üretilen UUID'ler `uuid#N` (ilk görünme sırası) ve olay kimlikleri
`id:<dedup_key>` olarak normalize edilir; sabit cihaz kimlikleri korunur. User-Agent'taki
paket sürümü `kapi/<surum>` yazılır.

### R6 yapay yıl üreticisi

`olaylar` ve `kullanim` ya doğrudan listedir ya da (büyük vaka) `"uretici"`
değeridir; o zaman `girdi.uretici` parametreleriyle SplitMix64 algoritması (bit düzeyinde normatif; Rust karşılığı
`crates/kapi-api/tests/common/synth.rs`) yeniden
çalıştırılır. Dedup anahtarı `<kaynak>:<yıl>:s<tohum>:<n>` biçimindedir; farklı
yıl/tohum aynı anahtarı **paylaşmaz** (aksi halde ingest sessizce atlar).
Kullanım satırları `(saat, tür, ad)` anahtarıyla üretici içinde tekilleşir;
yüklenen satır sayısı bu tekil listenin uzunluğuna eşit olmak zorundadır.

## Yeniden üretim ve doğrulama

Üretici repoda değildir; repodaki tüketici testleri seti yalnız okur. Bütünlük denetimi:

```sh
(cd spec/golden && sha256sum --check SHA256SUMS)
```

Üretici her vakada yüklenen kayıt sayısını beklenen sayıyla karşılaştırır
(R6 `load`, R4 `load_checked`); uyuşmazlık üretimi hata ile durdurur. Elle
düzenleme yok: vaka değişecekse üretici değişir, set yeniden üretilir.

## Boyut bütçesi

Toplam < 20 MB (güncel: bkz. `du -sh spec/golden`). Büyük girdiler vaka içinde
liste olarak değil, üretici parametresi ve özet karması olarak tutulur.

---

## English

### Overview

This directory holds a **frozen, read-only** regression suite of golden behavioral test cases generated from strictly synthetic inputs (no real vault, ActivityWatch, keyring, account, or live service data). The generator is no longer in the repository.

- **Do not edit** case files, `INDEX.json`, or `SHA256SUMS` manually.
- When Rust behavior changes intentionally, update the Rust test harness (`crates/*/tests/`) to verify the new behavior first and normalize the diff against the frozen fixture. Write tests for new features in the owning crate's integration tests.
- Phase directories map to Rust layers: `r2/` (storage/ingest), `r3/` (views/privacy), `r4/` (HTTP API), `r5/` (sources), and `r6/` (summaries). R1 (vault/crypto) and R7 (cutover/desktop) are covered in [../security/KABUL.md](../security/KABUL.md).

### Format & Verification

Each `<faz>/<id>.json` file is canonical JSON (`bicim: 1`) with keys `id`, `faz`, `adapter`, `girdi` (self-contained deterministic input using fixed clock `2026-11-15T12:30:00Z` and synthetic device IDs), and `beklenen` (expected JSON output). Large R6 cases use the deterministic SplitMix64 generator (`crates/kapi-api/tests/common/synth.rs`) and compare output SHA-256 digests.

Verify fixture integrity:

```sh
(cd spec/golden && sha256sum --check SHA256SUMS)
```
