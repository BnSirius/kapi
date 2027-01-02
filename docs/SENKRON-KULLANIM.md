Türkçe | [English](en/SYNC.md)

# Senkron kullanım rehberi

kapi cihazları ortak bir **klasör** üzerinden eşitler. Eşleşmiş cihazlar ayrıca bir sunucu hedefine **HTTPS ile paket gönderebilir**.
Klasörü kendin eşitlersin: Syncthing, Nextcloud/Dropbox istemcisi, USB vb. kapi klasöre yalnız şifreli
paketler, imzalı kontrol belgeleri ve makbuzlar yazar; içerik düz metin olarak çıkmaz.

Senkron **kapalı başlar**. `kapi sync enable` çalıştırmadıkça kapi hiçbir şey yazmaz, hiçbir klasör oluşturmaz.
Tüm komutlar `--data-dir` ister, parolayı sorar; sırlar komut satırına yazılmaz.

## Açma (owner cihaz)

```sh
kapi sync enable --folder ~/Syncthing/kapi --data-dir ~/.local/share/kapi
```

Parolandan sonra **kurtarma anahtarını** sorar (owner anahtarı onunla sarılıdır). Grup kurulur, klasör ayarlanır,
mevcut geçmiş için baseline başlar. `kapi serve` çalışırken geçmiş parça parça kuyruğa alınır; bu sürede
kaynak toplayıcılar duraklar, bitince kendiliğinden sürer. `serve` zaten açıksa en geç birkaç saniyede çalıştırıcı başlar.
Durumu görmek için: `kapi sync status`.

## İkinci cihazı eşleştirme

Altı kopyala-yapıştır adımı. Mesajlar tek satırdır; fingerprint'leri iki ekranda gözle karşılaştır.

1. Owner: `kapi sync invite` → davet ve **owner parmak izi** (10 dk, tek kullanımlık, gizli kod içerir).
2. Yeni cihaz: `kapi sync join --folder KLASÖR` → daveti yapıştır, owner'ın ekranındaki parmak izini **yaz**. İstek ve kendi parmak izlerini basar.
3. Owner: `kapi sync approve` → isteği yapıştır; yeni cihazın adı, kimliği ve iki parmak izi görünür. Yeni cihazın ekranındaki **imza** parmak izini yaz (boş bırakırsan onay verilmez). `kapi sync reject` ile reddedilir. Teklif basar.
4. Yeni cihaz: `kapi sync join-confirm` → teklifi yapıştır, doğrulama basar.
5. Owner: `kapi sync finalize` → doğrulamayı yapıştır, tamamlama mesajı basar.
6. Yeni cihaz: `kapi sync join-finish` → tamamlamayı yapıştır. Cihaz gruba katılır; owner'a ait kaynaklar bu cihazda toplanmaz.

Terminal bir satırda ~4 KiB'tan uzun yapıştırmayı kesebilir (uzun kontrol zinciri): mesajı dosyaya kaydedip
`--input DOSYA` ver. Her iki cihazda da `kapi serve` çalışırken veri klasör üzerinden akar.

## HTTPS ile sunucuya gönderme

Sunucu ve gönderen cihaz aynı senkron grubunda olmalı. Gönderen cihazda hedefi panelin
Senkron sayfasından veya `kapi sync push-target https://SUNUCU --data-dir D` ile ayarla.
Grupta birden çok etkin sunucu varsa hedef cihaz kimliğini de belirt.
Bu taşıyıcı cihazdan sunucuya gönderim içindir. Sunucu kilitliyken `503` verir ve gönderen sonraki turlarda yeniden dener.
Sunucu kurulumu için [Docker rehberine](DOCKER.md#3-senkron) bak.

## İptal

Owner: `kapi sync revoke CİHAZ_KİMLİĞİ`. Cihaz çıkarılır ve anahtar dönemi yenilenir. Yeni anahtar klasöre **konmaz**:
komut kalan her cihaz için bir kapsül basar; o cihazda `kapi sync capsule-install` ile yapıştır (10 dk geçerli;
süresi dolarsa owner'da `kapi sync capsule KİMLİK`). Kapsülü kurmayan cihaz yeni paket üretemez/okuyamaz.
İptal edilen cihaz aynı kimlikle yeniden eklenemez; iptal, o cihazın elindeki eski veriyi geri almaz.

## Gruptan ayrılma

Bir üye cihaz (owner olmayan) kendi tarafından ayrılabilir; **owner ayrılamaz** (grubu dağıtmak ayrı bir iştir).

```sh
kapi sync leave --handoff lastfm=CİHAZ_KİMLİĞİ --release steam
```

- Bu cihazda toplanan **her** devredilebilir kaynak için tam bir karar ver: `--handoff KAYNAK=CİHAZ` kaynağı o üyeye
  devreder (imleç taşınır, sırlar taşınmaz; orada hesabı yeniden bağlaman gerekir), `--release KAYNAK` bırakır (owner devralır,
  o da hesabı yeniden bağlar). Hangi kaynakların kaldığını `kapi sync leave` boş çalıştırınca görürsün (onay sorulmadan
  değişmez). Yarım kalmış bir devir ya da süren geçmiş dışa aktarımı (baseline) varken ayrılınamaz.
- Onay için `ayrıl` yazarsın. **Geri alınamaz.** Bu andan sonra yeni yerel veri gruba gitmez; kuyruktakiler diğer cihazlarca
  onaylanana kadar gönderilir (`kapi serve` çalışmalı), sonra tek bir "ayrıldım" kaydı gider ve cihaz grubu unutur: anahtarlar
  ve senkron durumu silinir, **verin (kendi topladığın ve gruptan gelen) kasada kalır**. Beklemeden duyurmak için `--force`:
  diğer cihazlar son kayıtlarını owner iptal etmeden uygulamamış olabilir.
- Ayrılma sürerken owner yoksa ya da bir cihaz hiç yanıt vermiyorsa beklemeyi `kapi sync leave --force` ile bırakırsın (süren
  ayrılmada yalnız `--force` verilir). Ayrılma başladıktan sonra yapılan mahremiyet işlemleri (duraklat, temizle, silme) da
  yalnız bu kasada kalır; gruba yayılmaz.
- Durum: `kapi sync status` ya da `kapi sync leave`'i tekrar çalıştır. Panelde aynı bilgi `GET /v1/sync/status` ile görünür.

**Owner** tarafı otomatiktir: owner cihazda `kapi serve` çalışırken ve kasa açıkken her senkron turunda
ayrılma isteği olan üyenin bekleyen kaynak devirleri onaylanır; üyenin ayrılış duyurusu uygulanmışsa üye gruptan çıkarılır,
anahtar dönemi yenilenir ve devredilmeyen kaynaklar owner'a düşer. **Duyuru uygulanmadan iptal edilmez** (veri kaybı olmasın).
`kapi sync status` bunu bilgi olarak gösterir ("Ayrılma isteği ...", "... gruptan ayrıldı (otomatik)"; her otomatik işlem
`kapi serve`'ün stderr'ine de tek satır yazılır). Tek elle iş kalır: otomatik iptalden sonra kalan cihazlara yeni dönemin kapsülünü
vermek (`kapi sync capsule KİMLİK`, owner'da; kalan cihazda `kapi sync capsule-install`; HTTPS hedefinde sunucu kendisi alır).
Bir tur başarısız olursa (ör. kapsül basılamadı) hiçbir şey yarım kalmaz, durum `status`'ta kalır ve sonraki turda yeniden denenir.
Kurtarma yolu olarak `kapi sync leave-approve CİHAZ` (panelde "Şimdi tamamla") aynı işlemi hemen çalıştırır; otomatik tur işi
bitirmişse "zaten tamamlandı" der. **Katılma onayı (`join`/`approve`, parmak izi karşılaştırması) elle kalır.**

Aynı cihazı gruba sonradan eklemek normal davettir (`kapi sync invite` / `join`): kasa **yeni bir cihaz kimliği** alır, eski
kimlik iptal edilmiş kalır. Olaylar upstream anahtarıyla tekilleşir, çift sayım olmaz; çalışan `kapi serve`'ü yeniden başlat.
Yalnız sunucuya HTTPS ile gönderim yapılan kurulumlarda owner ayrılış kaydını doğrudan almaz; bu durumda owner cihazı elle `kapi sync revoke` ile çıkarır.

## Katılım öncesi bulut kayıtları

Gruba katılan cihazın katılımdan **önce** topladığı bulut kayıtları (Last.fm, ListenBrainz, Trakt, Steam, Hardcover, Maloja,
Koito ve `scrobble`) gruba gönderilir; owner'da ve diğer cihazlarda görünür. Elle bir şey yapmazsın: owner'ın `kapi sync finalize` adımı katılan cihaza tek seferlik
bir izin (`history_grant`) imzalar, katılan cihazın `kapi serve`'ü kayıtları parça parça yollar. Eski sürümden yükseltilen ve geçmiş izni henüz tanımlanmamış cihazlar
için owner `kapi sync history-grant` çalıştırır (izni olmayan her cihaza tek revizyon). Aynı hesabı iki cihaz toplamışsa kayıtlar aynı kayıt anahtarıyla tek kalır; çift sayım olmaz ve
gruptaki mevcut kayıtlar değişmez. İlerleme: `kapi sync status` ("Katılım öncesi bulut kayıtları ... gönderiliyor") ya da
`GET /v1/sync/status` içindeki `backfill`. İş bitmeden `kapi sync leave` reddedilir (`LEAVE_BASELINE`).
Not: gruba yeni grant yayınlayan owner'ın sürümü eski sürümlü cihazların kontrol zincirini durdurur; önce bütün cihazları
yükselt. Kaynak hesabın kendisi (kimlik bilgisi) taşınmaz: toplama owner'da kalır. HTTPS hedefinde sunucunun hız sınırı
(cihaz başına dakikada 8 MiB) çok büyük bir geçmişi dakikalara yayar.

## Durdurma

`kapi sync disable` yalnız bu cihazda çalıştırıcıyı durdurur. **Silmez:** grup, anahtarlar, klasör ve veri kalır; diğer
cihazlar etkilenmez; cihaz gruptan çıkmaz. **Sonucu:** klasör okunmaz/yazılmaz, kayıtlar kuyrukta birikir
(sınır 100.000 kayıt; dolarsa yeni yazmalar reddedilebilir). Sürdürmek: `kapi sync enable --folder KLASÖR`.

## Klasör seçimi

- Kapalı bir Syncthing klasörü uygundur; dosyalar zaten şifrelidir ama dosya adları cihaz kimliği, ay ve sıra numarası taşır.
- Her cihaz yalnız kendi `<cihaz-kimliği>/` dizinine yazar; `.sync-conflict-*` gibi kopyalar okunmadan yok sayılır.
- Klasörü bir sembolik bağ olarak verme; kapi gerçek yola çevirip kaydeder. Klasörü silmek veri silmez, yalnız taşımayı keser.

## Ne eşitlenir, ne eşitlenmez

Eşitlenir: etkinlikler (katılım öncesi bulut kayıtları dahil), kullanım saatleri, kaynak anlık görüntüleri (Last.fm, Trakt, Steam, ListenBrainz, Maloja, Koito, Hardcover, Super Productivity), cihaz adı, silme/temizleme kararları.
Eşitlenmez: parola, kurtarma anahtarı, kaynak API anahtarları ve token'ları, panel oturumları, ActivityWatch ham deposu (cihaza özgüdür), görünümler/token ayarları.

## Riskler

- Kurtarma anahtarını kaybedersen owner anahtarı kurtarılamaz: yeni cihaz ekleyemez, iptal edemezsin.
- Owner cihaz kaybolursa grup yönetilemez (owner devri bu sürümde yok); owner gruptan ayrılamaz.
- Klasör sağlayıcısı dosya adlarından cihaz sayısını ve etkinlik zamanlarını (kabaca) görebilir; içeriği göremez.
- `disable` veya uzun süre kapalı kalan `serve` kuyruğu doldurabilir.
- Aynı vault'u kopyalayıp ikinci cihaz yapma; her cihaz kendi kasasıyla eşleşmelidir.

## Panel

Tüm bu adımlar panelde de var: **Senkron** sayfası (durum, eşleştirme sihirbazı, cihaz iptali, kapsül kurma) ve **Hesap** sayfası (parola, kurtarma anahtarı yenileme; CLI: `kapi password`, `kapi recovery-key rotate`). Klasör yolu, kapi'yi çalıştıran bilgisayardadır. Uçlar: [API-SOZLESMESI.md](API-SOZLESMESI.md) (§5.7).
