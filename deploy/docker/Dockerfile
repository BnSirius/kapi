# kapi sunucu imajı (6.2). Bağlam: depo kökü.
#   docker build -f deploy/docker/Dockerfile -t kapi:local .
# Derleme ağ kullanmaz: bağımlılıklar vendor/ dizininden gelir (`.cargo/config.toml` kaynağı
# değiştirir), --locked --offline ile Cargo.lock dışına çıkılmaz. SQLCipher (OpenSSL ile
# birlikte) rusqlite'ın `bundled-sqlcipher-vendored-openssl` özelliğiyle kaynaktan derlenip
# ikiliye statik gömülür; çalışma imajında ayrı bir libsqlcipher/libssl gerekmez.
# Tekrarlanabilirlik için üst imajları özetiyle (@sha256:...) sabitlemek istersen
#   docker buildx imagetools inspect rust:1.100.0-bookworm
# çıktısındaki özeti buraya yaz; etiket yeniden yayımlanabilir.

FROM rust:1.100.0-bookworm AS build
# openssl-src (SQLCipher için OpenSSL) perl ve make ister; ikisi de rust imajında vardır.
ENV CARGO_INCREMENTAL=0 \
    CARGO_NET_OFFLINE=true \
    SOURCE_DATE_EPOCH=0 \
    RUSTFLAGS="--remap-path-prefix=/src=/build"
WORKDIR /src
COPY . .
RUN cargo build --release --locked --offline -p kapi-server --bin kapi \
 && strip target/release/kapi \
 && install -D target/release/kapi /out/kapi

FROM debian:bookworm-slim
# Giden HTTPS için kök sertifikalar ikiliye (webpki-roots) gömülüdür; ek paket gerekmez.
# bash yalnız HEALTHCHECK içindir (curl/wget kurulmaz).
# tzdata: kasa saat dilimi (/v1/settings, ?tz=) /usr/share/zoneinfo'dan okunur (jiff tzdb-zoneinfo);
# bookworm-slim'de zaten vardır, yine de açıkça kurulur ki imaj değişse de dilimler kaybolmasın.
RUN apt-get update \
 && apt-get install -y --no-install-recommends tzdata \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 kapi \
 && useradd --system --uid 10001 --gid kapi --no-create-home --shell /usr/sbin/nologin kapi \
 && install -d -o kapi -g kapi -m 0700 /data
COPY --from=build /out/kapi /usr/local/bin/kapi
# 7.5a: kurulum türü işareti; güncelleme denetimi "docker compose pull" komutunu gösterir (docs/PAKETLEME.md).
# Çekirdek `<exe dizini>/../lib/kapi/package-type` dosyasını arar: /usr/local/bin/kapi -> /usr/local/lib/kapi.
RUN install -d /usr/local/lib/kapi && echo docker > /usr/local/lib/kapi/package-type
USER 10001:10001
VOLUME ["/data"]
EXPOSE 8765
# Rol, adres ve izinli ad KAPI_* ortam değişkenlerinden gelir (docs/DOCKER.md); gizli değer
# imajda ve ortamda yoktur. Kasa parolası yalnız panelden girilir.
ENV KAPI_ROLE=server \
    KAPI_HOST=0.0.0.0 \
    KAPI_PORT=8765 \
    KAPI_DATA_DIR=/data
# Yalnız kapsayıcı içi loopback'e `GET /health`; yanıt gövdesi okunmaz ve atılır (kilitliyken de
# yanıt verir; anonim yanıt yalnız {"status":"ok"} içerir). Başarı yalnız durum satırındaki 200 ile ölçülür.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/${KAPI_PORT:-8765} && printf 'GET /health HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n' >&3 && read -r status <&3 && case \"$status\" in *' 200 '*) exit 0;; *) exit 1;; esac"]
ENTRYPOINT ["kapi"]
CMD ["serve"]
