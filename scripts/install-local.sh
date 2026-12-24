#!/usr/bin/env bash
# kapi için tek komutlu yerel kurulum betiği.
# Gerçek kasa ve yapılandırma verilerine (~/.local/share/kapi, ~/.config/kapi) dokunmaz.
set -euo pipefail

script_dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
default_repo_dir="$(CDPATH= cd -- "${script_dir}/.." && pwd)"

mode="desktop"
prefix="${HOME:-}/.local"
prefix_explicit=0
skip_build=0
dry_run=0
repo_dir="${KAPI_REPO_DIR:-$default_repo_dir}"

usage() {
  cat <<'EOF'
Kullanım: install-local.sh [SEÇENEKLER]

kapi için tek komutlu yerel kurulum betiği (bash/zsh/fish ortamlarından doğrudan
./scripts/install-local.sh olarak çalıştırılabilir). Gerçek kasa ve yapılandırma
verilerine (~/.local/share/kapi, ~/.config/kapi) dokunmaz.

Seçenekler:
  --desktop             Hem kapi çekirdeğini hem kapi-app masaüstü arayüzünü,
                        ikonu ve .desktop başlatıcısını kur (varsayılan)
  --server-only         Yalnız kapi çekirdeğini kur (VDS / başsız sunucu için)
  --prefix <DİZİN>      Kurulum kökü (varsayılan: $HOME/.local)
  --skip-build          Mevcut target/release ikililerini derlemeden kur
  --dry-run             Derleme veya dosya yazımı yapmadan yapılacak adımları yazdır
  --repo-dir <DİZİN>    Depo kök dizinini geçersiz kıl (veya KAPI_REPO_DIR)
  -h, --help            Bu yardım iletisini göster ve çık

Kurulan yollar:
  <PREFIX>/bin/kapi
  <PREFIX>/bin/kapi-app                                    (yalnız --desktop)
  <PREFIX>/share/icons/hicolor/scalable/apps/kapi.svg      (yalnız --desktop)
  <PREFIX>/share/applications/kapi.desktop                 (yalnız --desktop)
EOF
}

die() {
  local code="$1"
  shift
  printf 'Hata: %s\n' "$*" >&2
  exit "$code"
}

vendor_has_entries() {
  local dir="$1"
  [[ -d "$dir" ]] || return 1
  local entry
  for entry in "$dir"/* "$dir"/.[!.]* "$dir"/..?*; do
    if [[ -e "$entry" || -L "$entry" ]]; then
      return 0
    fi
  done
  return 1
}

normalize_prefix() {
  local val="$1"
  while [[ "$val" != "/" && "$val" == */ ]]; do
    val="${val%/}"
  done
  printf '%s' "$val"
}

while (($# > 0)); do
  case "$1" in
    --desktop)
      mode="desktop"
      shift
      ;;
    --server-only)
      mode="server-only"
      shift
      ;;
    --prefix)
      if (($# < 2)) || [[ -z "$2" || "$2" == --* ]]; then
        die 2 "--prefix seçeneği boş olmayan bir dizin değeri gerektirir."
      fi
      prefix="$2"
      prefix_explicit=1
      shift 2
      ;;
    --prefix=*)
      prefix="${1#--prefix=}"
      if [[ -z "$prefix" || "$prefix" == --* ]]; then
        die 2 "--prefix seçeneği boş olmayan bir dizin değeri gerektirir."
      fi
      prefix_explicit=1
      shift
      ;;
    --repo-dir)
      if (($# < 2)) || [[ -z "$2" || "$2" == --* ]]; then
        die 2 "--repo-dir seçeneği boş olmayan bir dizin değeri gerektirir."
      fi
      repo_dir="$2"
      shift 2
      ;;
    --repo-dir=*)
      repo_dir="${1#--repo-dir=}"
      if [[ -z "$repo_dir" || "$repo_dir" == --* ]]; then
        die 2 "--repo-dir seçeneği boş olmayan bir dizin değeri gerektirir."
      fi
      shift
      ;;
    --skip-build)
      skip_build=1
      shift
      ;;
    --dry-run)
      dry_run=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die 2 "Bilinmeyen bayrak: $1 (yardım için --help kullanın)."
      ;;
  esac
done

if ((prefix_explicit == 0)) && [[ -z "${HOME:-}" ]]; then
  die 2 "HOME tanımlı değil; lütfen --prefix <DİZİN> belirtin."
fi

prefix="$(normalize_prefix "$prefix")"

check_protected_prefix() {
  local target="$1"
  local protected=""
  local -a guarded=()
  if [[ -n "${HOME:-}" ]]; then
    guarded+=("$(normalize_prefix "${HOME}/.local/share/kapi")")
    guarded+=("$(normalize_prefix "${HOME}/.config/kapi")")
  fi
  if [[ -n "${XDG_DATA_HOME:-}" ]]; then
    guarded+=("$(normalize_prefix "${XDG_DATA_HOME}/kapi")")
  fi
  if [[ -n "${XDG_CONFIG_HOME:-}" ]]; then
    guarded+=("$(normalize_prefix "${XDG_CONFIG_HOME}/kapi")")
  fi
  for protected in "${guarded[@]}"; do
    if [[ "$target" == "$protected" || "$target" == "${protected}/"* ]]; then
      die 2 "Kasa veya yapılandırma dizini --prefix hedefi olamaz: ${target}"
    fi
  done
}

# Desktop Entry Spec Exec quoting: plain paths stay unquoted; paths containing
# spaces or reserved characters are double-quoted with \ " ` $ escaped (plus
# Desktop Entry key-value backslash escaping) and % doubled.
format_desktop_exec() {
  local raw="$1"
  if [[ "$raw" =~ ^[A-Za-z0-9._/+:@,-]+$ ]]; then
    printf '%s' "$raw"
    return 0
  fi
  local out="" i ch
  for ((i = 0; i < ${#raw}; i++)); do
    ch="${raw:i:1}"
    case "$ch" in
      '\') out+='\\\\' ;;
      '"') out+='\\"' ;;
      '`') out+='\\`' ;;
      '$') out+='\\$' ;;
      '%') out+='%%' ;;
      *)   out+="$ch" ;;
    esac
  done
  printf '"%s"' "$out"
}

check_protected_prefix "$prefix"

kapi_bin="${repo_dir}/target/release/kapi"
kapi_app_bin="${repo_dir}/shell/tauri/target/release/kapi-app"
vendor_dir="${repo_dir}/shell/tauri/vendor"
desktop_src="${repo_dir}/packaging/xdg/kapi.desktop"
icon_src="${repo_dir}/packaging/icons/kapi.svg"

dest_kapi="${prefix}/bin/kapi"
dest_kapi_app="${prefix}/bin/kapi-app"
dest_icon="${prefix}/share/icons/hicolor/scalable/apps/kapi.svg"
dest_desktop="${prefix}/share/applications/kapi.desktop"

if ((dry_run == 1)); then
  printf '[dry-run] Mod: %s\n' "$mode"
  printf '[dry-run] Depo: %s\n' "$repo_dir"
  printf '[dry-run] Hedef prefix: %s\n' "$prefix"
  if ((skip_build == 0)); then
    if [[ "$mode" == "desktop" ]]; then
      printf '[dry-run] Doğrula: %s boş değil\n' "$vendor_dir"
    fi
    printf '[dry-run] Derle: (cd %q && cargo build --release --locked --offline -p kapi-server --bin kapi)\n' "$repo_dir"
    if [[ "$mode" == "desktop" ]]; then
      printf '[dry-run] Derle: (cd %q && cargo build --release --locked --offline --bin kapi-app)\n' "${repo_dir}/shell/tauri"
    fi
  else
    printf '[dry-run] Derleme atlandı (--skip-build)\n'
  fi
  printf '[dry-run] Kur: install -Dm755 %q %q\n' "$kapi_bin" "$dest_kapi"
  if [[ "$mode" == "desktop" ]]; then
    printf '[dry-run] Kur: install -Dm755 %q %q\n' "$kapi_app_bin" "$dest_kapi_app"
    printf '[dry-run] Kur: install -Dm644 %q %q\n' "$icon_src" "$dest_icon"
    printf '[dry-run] İşle ve kur: %s (Exec=kapi -> Exec=%s) -> %s (0644)\n' "$desktop_src" "$dest_kapi" "$dest_desktop"
  fi
  exit 0
fi

# Derleme öncesi kontroller
if ((skip_build == 0)); then
  if [[ "$mode" == "desktop" ]] && ! vendor_has_entries "$vendor_dir"; then
    cat >&2 <<EOF
Hata: Masaüstü derlemesi için ${vendor_dir} dizini yok veya boş.
Çevrimdışı derleme için önce bağımlılıkları vendor dizinine indirin:
  (cd "${repo_dir}/shell/tauri" && cargo --config net.offline=false vendor --locked vendor)
EOF
    exit 1
  fi

  printf 'Derleniyor: kapi çekirdeği...\n'
  (
    cd -- "$repo_dir"
    cargo build --release --locked --offline -p kapi-server --bin kapi
  )

  if [[ "$mode" == "desktop" ]]; then
    printf 'Derleniyor: kapi-app masaüstü arayüzü...\n'
    (
      cd -- "${repo_dir}/shell/tauri"
      cargo build --release --locked --offline --bin kapi-app
    )
  fi
fi

# Kurulum öncesi girdi doğrulaması
[[ -f "$kapi_bin" && -x "$kapi_bin" ]] || die 1 "kapi ikilisi bulunamadı veya çalıştırılabilir değil: ${kapi_bin}"
if [[ "$mode" == "desktop" ]]; then
  [[ -f "$kapi_app_bin" && -x "$kapi_app_bin" ]] || die 1 "kapi-app ikilisi bulunamadı veya çalıştırılabilir değil: ${kapi_app_bin}"
  [[ -f "$icon_src" ]] || die 1 "İkon dosyası bulunamadı: ${icon_src}"
  [[ -f "$desktop_src" ]] || die 1 "Başlatıcı şablonu bulunamadı: ${desktop_src}"
fi

# Atomik / izinli kurulum
install -Dm755 -- "$kapi_bin" "$dest_kapi"
printf 'Kuruldu: %s\n' "$dest_kapi"

if [[ "$mode" == "desktop" ]]; then
  install -Dm755 -- "$kapi_app_bin" "$dest_kapi_app"
  printf 'Kuruldu: %s\n' "$dest_kapi_app"

  install -Dm644 -- "$icon_src" "$dest_icon"
  printf 'Kuruldu: %s\n' "$dest_icon"

  tmp_desktop=""
  cleanup() {
    if [[ -n "$tmp_desktop" && -f "$tmp_desktop" ]]; then
      rm -f -- "$tmp_desktop"
    fi
  }
  trap cleanup EXIT

  exec_value="$(format_desktop_exec "$dest_kapi")"
  tmp_desktop="$(mktemp)"
  replaced=0
  while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == "Exec=kapi" ]]; then
      printf 'Exec=%s\n' "$exec_value"
      replaced=1
    else
      printf '%s\n' "$line"
    fi
  done < "$desktop_src" > "$tmp_desktop"

  if ((replaced == 0)); then
    die 1 "Başlatıcı şablonunda 'Exec=kapi' satırı bulunamadı: ${desktop_src}"
  fi

  install -Dm644 -- "$tmp_desktop" "$dest_desktop"
  printf 'Kuruldu: %s\n' "$dest_desktop"
fi

printf 'Kurulum tamamlandı (%s, prefix: %s).\n' "$mode" "$prefix"
