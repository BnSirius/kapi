#!/usr/bin/env bash
# Hazır Linux ikilisini paketler (release.yml'in paketleme adımı; elle de çalışır).
#
#   scripts/package-release.sh SÜRÜM ÇIKTI_DİZİNİ [HEDEF_DİZİNİ]
#
# Girdi: `cargo build --release --locked --offline -p kapi-server -p kapi-desktop` çıktısı
# (HEDEF_DİZİNİ/release/{kapi,kapi-tray}; varsayılan $CARGO_TARGET_DIR ya da `target`).
# Çıktı: ÇIKTI_DİZİNİ/kapi-SÜRÜM-x86_64-linux.tar.gz ve ÇIKTI_DİZİNİ/SHA256SUMS.
# Arşiv içeriği: kapi, kapi-tray (strip edilmiş kopya), LICENSE, KURULUM.txt, kapi.service örneği.
# Arşiv, dosya sırası/sahip/zaman damgası sabitlenerek üretilir (aynı ikili -> aynı arşiv).
set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  echo "kullanım: $0 SÜRÜM ÇIKTI_DİZİNİ [HEDEF_DİZİNİ]" >&2
  exit 2
fi
version=$1
out=$2
target=${3:-${CARGO_TARGET_DIR:-target}}
arch=x86_64

# Sürüm dosya adına ve KURULUM.txt'ye girer: yalnız güvenli karakterler.
if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+.][0-9A-Za-z.+-]+)?$ ]]; then
  echo "geçersiz sürüm: $version" >&2
  exit 2
fi

# KAPI_PACKAGE_ROOT yalnız izole denemeler içindir (LICENSE ve packaging/ görünmüyorsa sahte kök).
root=${KAPI_PACKAGE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
name="kapi-${version}-${arch}-linux"
epoch=${SOURCE_DATE_EPOCH:-0}

for bin in kapi kapi-tray; do
  [ -x "$target/release/$bin" ] || { echo "eksik ikili: $target/release/$bin" >&2; exit 1; }
done

mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name"

for bin in kapi kapi-tray; do
  install -m 0755 "$target/release/$bin" "$stage/$name/$bin"
  strip "$stage/$name/$bin"
done
install -m 0644 "$root/LICENSE" "$stage/$name/LICENSE"
install -m 0644 "$root/packaging/systemd/kapi.service" "$stage/$name/kapi.service"

cat > "$stage/$name/KURULUM.txt" <<TXT
kapi $version (Linux $arch)

Gereksinim: glibc 2.35 veya yenisi (Ubuntu 22.04+, Debian 12+, Fedora 36+ ve benzeri).
SQLCipher ve OpenSSL ikiliye gömülüdür; ek kütüphane gerekmez.

Kurulum:
  install -m 0755 kapi kapi-tray ~/.local/bin/
  kapi --version
  kapi init --data-dir ~/.local/share/kapi     # kasayı oluşturur, kurtarma anahtarını bir kez gösterir
  kapi serve --data-dir ~/.local/share/kapi

kapi.service, systemd kullanıcı birimi örneğidir (@KAPI@, @DATA_DIR@, @PORT@ yer tutucularını doldur).
Sunucu (VDS) kurulumu için Docker yolunu kullan: docs/DOCKER.md ve docs/SUNUCU-ROLU.md.
Arşivi açmadan önce SHA256SUMS ile ve "gh attestation verify" ile doğrula: docs/SURUM.md.

Lisans: AGPL-3.0-or-later (LICENSE). Kaynak: https://github.com/BnSirius/kapi
TXT
chmod 0644 "$stage/$name/KURULUM.txt"

archive="$out/$name.tar.gz"
# --sort/--owner/--group/--mtime/gzip -n: arşiv baytları ikili aynıysa aynı çıkar.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" \
  -C "$stage" -cf - "$name" | gzip -n -9 > "$archive"
(cd "$out" && sha256sum "$name.tar.gz" > SHA256SUMS)
echo "yazıldı: $archive"
cat "$out/SHA256SUMS"
