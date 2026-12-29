"""Canonical stdlib-only offline checks for packaging, Docker, release workflow, and update-key tooling.

Shared by `scripts/verify-packaging.py` (zero-dependency CLI) and the pytest suites under
`scripts/tests/test_{packaging,docker_files,update_key}.py`. Standard library only; never touches
real user data or network.
"""

from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGING = ROOT / "packaging"
DOCKER = ROOT / "deploy" / "docker"
PACKAGE_KINDS = ("aur", "deb", "rpm", "appimage", "tarball", "docker")

def _aur_pkgver(version: str) -> str:
    base, sep, pre = version.partition("-")
    return base + re.sub(r"[-.]", "", pre) if sep else base


# Derive the release version dynamically from shell/tauri/tauri.conf.json (single source of truth).
VERSION = json.loads((ROOT / "shell" / "tauri" / "tauri.conf.json").read_text(encoding="utf-8"))["version"]
AUR_PKGVER = _aur_pkgver(VERSION)

# RFC 8032 §7.1 (vectors 1 and 2).
RFC8032_VECTORS = (
    (
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
        "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        "72",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
)
CROSS_LANG_SEED = "07" * 32
CROSS_LANG_PUBLIC = "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
CROSS_LANG_SIG = (
    "b835d5921c6417b2340e82d6e88c2188890ee6965d8f370a46182e58ad4f379e"
    "5101a4d40a7a276fc4ceb61b07396c1a5967e5f697ca2d1ab67900644fc31804"
)


def _read(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def load_update_key():
    path = ROOT / "scripts" / "update-key.py"
    spec = importlib.util.spec_from_file_location("update_key", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"update-key.py yüklenemedi: {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def compose_service(compose: str, name: str) -> str:
    match = re.search(rf"^  {re.escape(name)}:\n((?:    .*\n|\n)+)", compose, re.M)
    _require(match is not None, f"compose.yaml içinde '{name}' servisi bulunamadı")
    return match.group(1)


def _expect_system_exit(fn, match: str | None = None) -> None:
    try:
        fn()
    except SystemExit as exc:
        if match is not None:
            _require(match in str(exc), f"Beklenen SystemExit mesajı '{match}', gelen: {exc!r}")
        return
    raise AssertionError(f"SystemExit bekleniyordu (match={match!r})")


def _run_silent(fn) -> str:
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        fn()
    return buf.getvalue()


def _bash_check(path: Path) -> None:
    bash = shutil.which("bash")
    _require(bash is not None, "bash bulunamadı")
    proc = subprocess.run([bash, "-n", str(path)], capture_output=True, text=True, check=False)
    _require(proc.returncode == 0, f"bash -n başarısız ({path}): {proc.stderr.strip()}")


# --- 1. Packaging checks -------------------------------------------------------------------


def check_packaging_markers() -> str:
    for kind in PACKAGE_KINDS:
        content = (PACKAGING / "markers" / kind).read_text(encoding="utf-8")
        _require(content == f"{kind}\n", f"markers/{kind} beklenmeyen içerik: {content!r}")
    return f"{len(PACKAGE_KINDS)} marker dosyası tam eşleşti"


def check_packaging_xdg_and_icon() -> str:
    autostart = _read("packaging/xdg/kapi-autostart.desktop")
    menu = _read("packaging/xdg/kapi.desktop")
    _require("Exec=/usr/bin/kapi --background\n" in autostart, "kapi-autostart.desktop Exec= hatası")
    _require("Exec=kapi\n" in menu and "Icon=kapi\n" in menu, "kapi.desktop Exec=/Icon= hatası")
    for label, text in (("kapi-autostart.desktop", autostart), ("kapi.desktop", menu)):
        _require(text.startswith("[Desktop Entry]\n"), f"{label} [Desktop Entry] ile başlamıyor")
        _require("kapi-tray" not in text, f"{label} içinde kapi-tray var")
    svg = _read("packaging/icons/kapi.svg")
    _require(svg.startswith("<svg"), "kapi.svg <svg ile başlamıyor")
    return "desktop girdileri ve simge doğrulandı"


def check_packaging_systemd_unit() -> str:
    packaged = _read("packaging/systemd/kapi.packaged.service")
    for placeholder in ("@KAPI@", "@DATA_DIR@", "@PORT@"):
        _require(placeholder not in packaged, f"kapi.packaged.service içinde çözülmemiş {placeholder} yer tutucu var")
    _require('ExecStart="/usr/bin/kapi" "serve"' in packaged, "kapi.packaged.service ExecStart beklenenden farklı")
    template_path = PACKAGING / "systemd" / "kapi.service"
    if template_path.exists():
        rendered = (
            template_path.read_text(encoding="utf-8")
            .replace("@KAPI@", "/usr/bin/kapi")
            .replace("@DATA_DIR@", "%h/.local/share/kapi")
            .replace("@PORT@", "8765")
        )
        _require(packaged == rendered, "kapi.packaged.service şablondan üretilen çıktı ile uyuşmuyor")
        return "kapi.packaged.service şablonla birebir eşleşti"
    return "kapi.packaged.service doğrulandı (şablon bağı bu runner'da bağlı değil)"


def require_aur_digest(text: str, name: str) -> None:
    assignments = re.findall(r"^\s*sha256sums\s*\+?=.*$", text, re.M)
    _require(
        len(assignments) == 1 and re.fullmatch(
            r"""\s*sha256sums=\(\s*(['"]?)[a-fA-F0-9]{64}\1\s*\)\s*""", assignments[0]
        ) is not None,
        f"{name}/PKGBUILD için gerçek SHA-256 gerekli (SKIP kabul edilmez)",
    )


def check_packaging_aur(*, strict_release: bool = False) -> str:
    for name in ("kapi", "kapi-bin"):
        pkgbuild_path = PACKAGING / "aur" / name / "PKGBUILD"
        install_path = PACKAGING / "aur" / name / "kapi.install"
        _bash_check(pkgbuild_path)
        _bash_check(install_path)
        text = pkgbuild_path.read_text(encoding="utf-8")
        if strict_release:
            require_aur_digest(text, name)
        _require(f"pkgver={AUR_PKGVER}\n" in text, f"{name}/PKGBUILD pkgver != {AUR_PKGVER}")
        _require(f"_ver={VERSION}\n" in text, f"{name}/PKGBUILD _ver != {VERSION}")
        for expected in (
            '"${pkgdir}/usr/bin/kapi"',
            '"${pkgdir}/usr/lib/kapi/kapi-app"',
            '"${pkgdir}/usr/lib/kapi/package-type"',
            '"${pkgdir}/usr/lib/systemd/user/kapi.service"',
            '"${pkgdir}/etc/xdg/autostart/kapi.desktop"',
            '"${pkgdir}/usr/share/applications/kapi.desktop"',
            "packaging/markers/aur",
            "install=kapi.install",
            "webkit2gtk-4.1",
        ):
            _require(expected in text, f"{name}/PKGBUILD eksik satır: {expected}")
        _require("kapi-tray" not in text, f"{name}/PKGBUILD içinde kapi-tray var")
        _require("systemctl" not in text, f"{name}/PKGBUILD içinde systemctl var")
        other = "kapi" if name == "kapi-bin" else "kapi-bin"
        _require(f"conflicts=('{other}')" in text, f"{name}/PKGBUILD conflicts=('{other}') eksik")
        hook = install_path.read_text(encoding="utf-8")
        _require("silinmedi" in hook, f"{name}/kapi.install 'silinmedi' mesajını içermiyor")
        _require(re.search(r"\brm\b", hook) is None, f"{name}/kapi.install içinde rm komutu var")
    return "kapi ve kapi-bin PKGBUILD/kapi.install doğrulandı"


def check_packaging_tauri_bundle() -> str:
    config = json.loads(_read("packaging/tauri-bundle.conf.json"))
    cargo = _read("shell/tauri/Cargo.toml")
    tauri_conf = json.loads(_read("shell/tauri/tauri.conf.json"))
    _require(config["mainBinaryName"] == "kapi-app", "mainBinaryName kapi-app değil")
    _require(f'name = "{config["mainBinaryName"]}"' in cargo, "shell/tauri/Cargo.toml içinde kapi-app ikilisi yok")
    _require(f'version = "{VERSION}"' in cargo, f"shell/tauri/Cargo.toml sürümü {VERSION} değil")
    _require(tauri_conf["version"] == VERSION, f"shell/tauri/tauri.conf.json sürümü {VERSION} değil")
    _require(tauri_conf["bundle"]["active"] is False, "shell/tauri/tauri.conf.json bundle.active false değil")
    _require(set(config["bundle"]["targets"]) == {"deb", "rpm", "appimage"}, "bundle.targets kümesi beklenenden farklı")
    tauri_dir = ROOT / "shell" / "tauri"
    for kind in ("deb", "rpm", "appimage"):
        files = config["bundle"]["linux"][kind]["files"]
        _require(any(dest.endswith("bin/kapi") for dest in files), f"{kind}: bin/kapi eksik")
        marker_dest = next((d for d in files if d.endswith("lib/kapi/package-type")), None)
        _require(marker_dest is not None, f"{kind}: lib/kapi/package-type eksik")
        _require(files[marker_dest].endswith(f"markers/{kind}"), f"{kind}: marker kaynağı hatalı")
        for dest, source in files.items():
            _require("kapi-tray" not in dest + source, f"{kind}: kapi-tray referansı var")
            if "target/release" not in source:
                _require((tauri_dir / source).resolve().is_file(), f"{kind}: eksik kaynak {source}")
    _require(
        not any("systemd" in d or "autostart" in d for d in config["bundle"]["linux"]["appimage"]["files"]),
        "appimage içinde systemd/autostart dosyası olmamalı",
    )
    for kind in ("deb", "rpm"):
        files = config["bundle"]["linux"][kind]["files"]
        _require("/usr/lib/systemd/user/kapi.service" in files, f"{kind}: systemd birimi eksik")
        _require("/etc/xdg/autostart/kapi.desktop" in files, f"{kind}: autostart girdisi eksik")
    return "tauri-bundle.conf.json, Cargo.toml ve tauri.conf.json uyumlu"


# --- 2. Docker checks ----------------------------------------------------------------------


def check_docker_doc() -> str:
    doc_text = (ROOT / "docs" / "DOCKER.md").read_text(encoding="utf-8")
    _require("kilitli açılır" in doc_text and "panel" in doc_text, "docs/DOCKER.md yeniden başlatma kilidi notu eksik")
    return "docs/DOCKER.md yeniden başlatma kilidi notu doğrulandı"


def check_docker_security_and_contract() -> str:
    dockerfile = (DOCKER / "Dockerfile").read_text(encoding="utf-8")
    compose = (DOCKER / "compose.yaml").read_text(encoding="utf-8")
    compose_build = (DOCKER / "compose.build.yaml").read_text(encoding="utf-8")
    caddyfile = (DOCKER / "Caddyfile").read_text(encoding="utf-8")
    env_sample = (DOCKER / "env.ornek").read_text(encoding="utf-8")
    dockerignore = (DOCKER / "Dockerfile.dockerignore").read_text(encoding="utf-8")

    final = dockerfile.split("\nFROM ")[-1]
    user = re.search(r"^USER (\S+)", final, re.M)
    _require(user is not None and user.group(1).split(":")[0] not in ("root", "0"), "Dockerfile son aşama non-root değil")
    _require('VOLUME ["/data"]' in final, 'Dockerfile VOLUME ["/data"] eksik')
    _require("HEALTHCHECK" in final and "/health" in final, "Dockerfile HEALTHCHECK /health eksik")
    _require("KAPI_ROLE=server" in final, "Dockerfile KAPI_ROLE=server eksik")

    images = re.findall(r"^FROM (\S+)", dockerfile, re.M)
    caddy_img = re.search(r"^\s+image: (caddy\S+)", compose, re.M)
    _require(caddy_img is not None, "compose.yaml caddy imajı bulunamadı")
    images.append(caddy_img.group(1))
    _require(len(images) == 3, f"3 taban imaj bekleniyordu, bulunan: {images}")
    for image in images:
        tag = image.split("@")[0].partition(":")[2]
        _require(bool(tag) and tag != "latest", f"etiketsiz veya :latest imaj: {image}")
    _require(any(re.search(r":\d+\.\d+\.\d+", image) for image in images), "sabit semver imaj etiketi yok")

    kapi = compose_service(compose, "kapi")
    caddy = compose_service(compose, "caddy")
    _require(re.search(r"^    ports:", kapi, re.M) is None, "kapi servisi port yayımlamamalı")
    _require(re.search(r"^    expose:", kapi, re.M) is not None, "kapi servisi expose tanımlamalı")
    _require(
        re.findall(r'- "(\d+:\d+(?:/udp)?)"', caddy) == ["80:80", "443:443", "443:443/udp"],
        "caddy port listesi beklenenden farklı",
    )
    _require("kapi-data:/data" in kapi, "kapi-data:/data volume bağlantısı eksik")
    _require(re.search(r"^volumes:\n(?:  .*\n)*  kapi-data:", compose, re.M) is not None, "kapi-data volume tanımı eksik")
    for needle in ("read_only: true", "cap_drop: [ALL]", "no-new-privileges:true"):
        _require(needle in kapi, f"kapi servisinde sertleştirme eksik: {needle}")
    _require("read_only: true" in caddy, "caddy servisinde read_only: true eksik")
    _require("kapi-genel" not in kapi, "kapi servisi kapi-genel ağına bağlı olmamalı")
    _require(re.search(r"kapi-ic:\n    internal: true", compose) is not None, "kapi-ic internal: true değil")
    _require("KAPI_TRUSTED_PROXIES: 172.28.0.2" in compose, "KAPI_TRUSTED_PROXIES sabit Caddy IP'siyle eşleşmiyor")
    _require("ipv4_address: 172.28.0.2" in compose, "Caddy ipv4_address 172.28.0.2 değil")

    _require("context: ../.." in compose_build, "compose.build.yaml context hatası")
    _require("dockerfile: deploy/docker/Dockerfile" in compose_build, "compose.build.yaml dockerfile hatası")
    _require("image: kapi:local" in compose_build, "compose.build.yaml image hatası")

    for label, text in (("env.ornek", env_sample), ("compose.yaml", compose)):
        _require(
            re.search(r"^\s*(?:KAPI_)?(?:PASSWORD|RECOVERY_KEY|TOKEN)\w*\s*[:=]", text, re.M | re.I) is None,
            f"{label} içinde gizli değişken sızıntısı tespit edildi",
        )

    _require("reverse_proxy kapi:8765" in caddyfile, "Caddyfile reverse_proxy kapi:8765 eksik")
    _require("{$KAPI_DOMAIN}" in caddyfile, "Caddyfile {$KAPI_DOMAIN} eksik")
    _require(re.search(r"^\s*log \{\s*output discard\s*\}", caddyfile, re.M) is not None, "Caddyfile erişim günlüğü discard değil")

    ignored = {line.strip() for line in dockerignore.splitlines() if line.strip() and not line.strip().startswith("#")}
    for must_ignore in (".git", "target", ".env", ".env.*", "*.db", "*.sqlite3*", "deploy/docker/.env", "secrets", "local-data"):
        _require(must_ignore in ignored, f"Dockerfile.dockerignore eksik girdi: {must_ignore}")

    if (ROOT / "docs" / "DOCKER.md").is_file():
        check_docker_doc()

    return "Dockerfile, compose*.yaml, Caddyfile, env.ornek ve dockerignore doğrulandı"


# --- 3. Release workflow & update-key.py checks --------------------------------------------


def check_release_workflow() -> str:
    text = _read(".github/workflows/release.yml")
    cargo_tauri = _read("shell/tauri/Cargo.toml")

    _require("KAPI_UPDATE_SIGNING_KEY: ${{ secrets.KAPI_UPDATE_SIGNING_KEY }}" in text, "KAPI_UPDATE_SIGNING_KEY bağlanmamış")
    _require("scripts/update-key.py check-embedded" in text, "check-embedded adımı eksik")
    _require("scripts/update-key.py sign" in text and "scripts/update-key.py manifest" in text, "sign/manifest adımı eksik")
    _require("latest.json.sig" in text, "latest.json.sig eksik")
    _require("--min-version-file packaging/min-version.txt" in text, "--min-version-file eksik")
    _require("--valid-days 180" in text, "--valid-days 180 eksik")
    _require("crates/kapi-server/src/update/mod.rs" in text, "update/mod.rs yolu release.yml içinde yok")

    pinned_count = 0
    for line in text.splitlines():
        match = re.match(r"\s*-?\s*uses:\s*(\S+)", line)
        if match and not match.group(1).startswith("./"):
            _require(re.search(r"@[0-9a-f]{40}$", match.group(1)) is not None, f"SHA sabitlenmemiş action: {line.strip()}")
            pinned_count += 1

    _require("pull_request" not in text, "release.yml pull_request tetikleyicisi içermemeli")
    _require('echo "$KAPI_UPDATE_SIGNING_KEY' not in text, "release.yml gizli anahtarı echo etmemeli")

    publish = text[text.index("\n  publish:") : text.index("\n  docker:")]
    _require("\n    environment: release\n" in publish, "publish işi 'release' ortamında çalışmalı")
    _require("fetch-depth: 0" in publish, "publish fetch-depth: 0 eksik")
    _require('git merge-base --is-ancestor "$GITHUB_SHA" refs/remotes/origin/main' in publish, "publish merge-base denetimi eksik")
    _require(
        publish.index("merge-base --is-ancestor") < publish.index("KAPI_UPDATE_SIGNING_KEY"),
        "merge-base denetimi gizli anahtar kullanımından önce olmalı",
    )
    _require('scripts/release-artifacts.py "$VERSION" --bundles' in publish, "Paket doğrulaması eksik")
    _require("dist/*" not in publish and "cp bundles/*" not in publish, "Yayın dosya listesi açık olmalı")
    docker = text[text.index("\n  docker:") :]
    _require("\n    environment: release\n" in docker, "docker işi 'release' ortamında çalışmalı")
    _require('git merge-base --is-ancestor "$GITHUB_SHA" refs/remotes/origin/main' in docker, "docker merge-base denetimi eksik")

    wf_tauri = re.search(r"TAURI_CLI_VERSION:\s*'([^']+)'", text)
    cargo_tauri_ver = re.search(r'^tauri\s*=\s*\{\s*version\s*=\s*"=([^"]+)"', cargo_tauri, re.M)
    _require(wf_tauri is not None and cargo_tauri_ver is not None, "TAURI_CLI_VERSION veya tauri sürümü okunamadı")
    _require(
        wf_tauri.group(1) == cargo_tauri_ver.group(1),
        f"TAURI_CLI_VERSION ({wf_tauri.group(1)}) != Cargo.toml ({cargo_tauri_ver.group(1)})",
    )

    update_rs = ROOT / "crates" / "kapi-server" / "src" / "update" / "mod.rs"
    if update_rs.is_file():
        key = load_update_key().embedded_key(update_rs)
        _require(len(key) == 64, "update/mod.rs PUBLIC_KEY_HEX 64 hex karakter değil")

    return f"{pinned_count} SHA-sabitli action, korunan release ortamı ve TAURI_CLI_VERSION={wf_tauri.group(1)} doğrulandı"


def check_rfc8032_and_cross_lang(tool=None) -> str:
    tool = tool or load_update_key()
    for seed_hex, pub_hex, msg_hex, sig_hex in RFC8032_VECTORS:
        seed_b, msg_b = bytes.fromhex(seed_hex), bytes.fromhex(msg_hex)
        _require(tool.public_key(seed_b).hex() == pub_hex, "RFC 8032 public_key uyuşmuyor")
        _require(tool.sign(seed_b, msg_b).hex() == sig_hex, "RFC 8032 sign uyuşmuyor")
        _require(tool.verify(bytes.fromhex(pub_hex), msg_b, bytes.fromhex(sig_hex)), "RFC 8032 verify başarısız")

    cross_seed = bytes.fromhex(CROSS_LANG_SEED)
    _require(tool.public_key(cross_seed).hex() == CROSS_LANG_PUBLIC, "Rust çapraz dil açık anahtarı uyuşmuyor")
    _require(tool.sign(cross_seed, b"kapi update vector").hex() == CROSS_LANG_SIG, "Rust çapraz dil imzası uyuşmuyor")
    return "RFC 8032 ve Rust çapraz dil vektörleri doğrulandı"


def check_update_key_roundtrip() -> str:
    tool = load_update_key()
    check_rfc8032_and_cross_lang(tool)

    base_ver = VERSION.split("-", 1)[0]
    _require(tool.version_key(VERSION) <= tool.version_key(base_ver), f"{VERSION} <= {base_ver} sıralaması bozuk")
    _require(tool.version_key("0.9.0-rc.1") < tool.version_key("0.9.0"), "0.9.0-rc.1 < 0.9.0 sıralaması bozuk")
    _require(tool.version_key("0.9.0-rc.1") < tool.version_key("0.9.0-rc.2"), "0.9.0-rc.1 < 0.9.0-rc.2 sıralaması bozuk")
    _require(tool.version_key("0.9.0-rc.2") < tool.version_key("0.9.0-rc.10"), "0.9.0-rc.2 < 0.9.0-rc.10 sıralaması bozuk")

    prev_env = os.environ.get(tool.SECRET_ENV)
    try:
        with tempfile.TemporaryDirectory(prefix="kapi-verify-key-") as tmp:
            tmp_path = Path(tmp)
            key_file = tmp_path / "update-signing.key"
            shown = _run_silent(lambda: tool.main(["generate", "--out", str(key_file)]))
            seed_hex = key_file.read_text(encoding="utf-8").strip()
            _require(len(seed_hex) == 64, "üretilen anahtar 64 hex karakter değil")
            _require(stat.S_IMODE(key_file.stat().st_mode) == 0o600, "üretilen anahtar 0600 modunda değil")
            _require(seed_hex not in shown, "generate özel anahtarı stdout'a yazdı")
            pub_hex = tool.public_key(bytes.fromhex(seed_hex)).hex()
            _require(pub_hex in shown, "generate açık anahtarı stdout'a yazmadı")
            _expect_system_exit(lambda: tool.main(["generate", "--out", str(key_file)]))

            dist = tmp_path / "dist"
            dist.mkdir()
            core_art = dist / f"kapi-{VERSION}-x86_64-linux.tar.gz"
            core_art.write_bytes(b"fake-core")
            (dist / f"kapi-{VERSION}-x86_64-desktop.tar.gz").write_bytes(b"fake-desktop")
            (dist / "SHA256SUMS").write_text("ignored", encoding="utf-8")
            manifest_path = tmp_path / "latest.json"
            _run_silent(
                lambda: tool.main(
                    [
                        "manifest", "--version", VERSION, "--released", "2026-12-26",
                        "--dist", str(dist), "--out", str(manifest_path),
                        "--issued-at", "1798243200", "--valid-days", "180",
                        "--min-version-file", str(PACKAGING / "min-version.txt"),
                    ]
                )
            )
            manifest_text = manifest_path.read_text(encoding="utf-8")
            manifest = json.loads(manifest_text)
            _require(manifest["schema"] == 2 and manifest["version"] == VERSION, "manifest schema/version hatası")
            _require(manifest["min_version"] == "0.0.0", "min_version beklenenden farklı")
            _require(manifest_text.endswith("}\n") and ": " not in manifest_text, "manifest compact JSON değil")
            _require(len(manifest["artifacts"]) == 2, "manifest artifact sayısı 2 değil")
            core_entry = next((a for a in manifest["artifacts"] if a["name"] == core_art.name), None)
            _require(
                core_entry is not None and core_entry["sha256"] == hashlib.sha256(b"fake-core").hexdigest(),
                "manifest artifact sha256 uyuşmuyor",
            )

            os.environ[tool.SECRET_ENV] = seed_hex
            sig_path = tmp_path / "latest.json.sig"
            sign_out = _run_silent(lambda: tool.main(["sign", str(manifest_path), "--out", str(sig_path)]))
            _require(seed_hex not in sign_out, "sign özel anahtarı stdout'a yazdı")
            _run_silent(lambda: tool.main(["verify", str(manifest_path), str(sig_path), "--public", pub_hex]))

            raw_sig = tmp_path / "raw.sig"
            raw_sig.write_text(tool.sign(bytes.fromhex(seed_hex), manifest_path.read_bytes()).hex() + "\n", encoding="utf-8")
            _expect_system_exit(lambda: tool.main(["verify", str(manifest_path), str(raw_sig), "--public", pub_hex]))

            source = tmp_path / "update.rs"
            source.write_text(f'pub const PUBLIC_KEY_HEX: &str = "{"0" * 64}";\n', encoding="utf-8")
            _expect_system_exit(lambda: tool.main(["check-embedded", "--source", str(source)]), match="yer tutucu")
            wrong_pub = tool.public_key(b"\x09" * 32).hex()
            source.write_text(f'pub const PUBLIC_KEY_HEX: &str = "{wrong_pub}";\n', encoding="utf-8")
            _expect_system_exit(lambda: tool.main(["check-embedded", "--source", str(source)]), match="uyuşmuyor")
            source.write_text(f'pub const PUBLIC_KEY_HEX: &str = "{pub_hex}";\n', encoding="utf-8")
            _run_silent(lambda: tool.main(["check-embedded", "--source", str(source)]))
    finally:
        if prev_env is None:
            os.environ.pop(tool.SECRET_ENV, None)
        else:
            os.environ[tool.SECRET_ENV] = prev_env

    return f"Ed25519 vektörleri, semver ({VERSION}), manifest, sign/verify ve check-embedded geçti"


# --- 4. Archive rehearsal (scripts/package-release.sh) -------------------------------------


def check_package_release_script() -> str:
    for tool_name in ("bash", "strip", "tar", "gzip", "sha256sum"):
        _require(shutil.which(tool_name) is not None, f"eksik araç: {tool_name}")

    elf = Path(shutil.which("true") or "/usr/bin/true")
    script = ROOT / "scripts" / "package-release.sh"

    with tempfile.TemporaryDirectory(prefix="kapi-verify-pkg-") as tmp:
        tmp_path = Path(tmp)
        target = tmp_path / "target"
        (target / "release").mkdir(parents=True)
        for name in ("kapi", "kapi-tray"):
            shutil.copy(elf, target / "release" / name)
        app = tmp_path / "kapi-app"
        shutil.copy(elf, app)

        fake_root = tmp_path / "root"
        shutil.copytree(PACKAGING, fake_root / "packaging", ignore_dangling_symlinks=True)
        service_link = fake_root / "packaging" / "systemd" / "kapi.service"
        service_link.unlink(missing_ok=True)
        service_link.write_text("[Unit]\n", encoding="utf-8")
        shutil.copy(ROOT / "LICENSE", fake_root / "LICENSE")

        out = tmp_path / "out"

        def run(extra_env: dict[str, str]) -> subprocess.CompletedProcess[str]:
            return subprocess.run(
                ["bash", str(script), VERSION, str(out), str(target)],
                env={"PATH": "/usr/bin:/bin", "KAPI_PACKAGE_ROOT": str(fake_root), **extra_env},
                capture_output=True,
                text=True,
                check=False,
            )

        core = run({})
        _require(core.returncode == 0, f"core paketleme başarısız: {core.stderr}")
        core_name = f"kapi-{VERSION}-x86_64-linux.tar.gz"
        core_path = out / core_name
        with tarfile.open(core_path) as archive:
            names = set(archive.getnames())
            prefix = f"kapi-{VERSION}-x86_64-linux/"
            for entry in ("kapi", "kapi-tray", "LICENSE", "KURULUM.txt", "kapi.service", "kapi.package-type"):
                _require(prefix + entry in names, f"core arşivinde eksik: {entry}")
            marker = archive.extractfile(prefix + "kapi.package-type")
            _require(marker is not None and marker.read() == b"tarball\n", "core arşivinde kapi.package-type hatalı")
        core_sum_line = (out / "SHA256SUMS").read_text(encoding="utf-8").strip().split()
        _require(core_sum_line[1] == core_name, "SHA256SUMS dosya adı uyuşmuyor")
        _require(core_sum_line[0] == hashlib.sha256(core_path.read_bytes()).hexdigest(), "SHA256SUMS özeti uyuşmuyor")

        desktop = run({"KAPI_PACKAGE_KIND": "desktop", "KAPI_APP_BIN": str(app)})
        _require(desktop.returncode == 0, f"desktop paketleme başarısız: {desktop.stderr}")
        desktop_name = f"kapi-{VERSION}-x86_64-desktop.tar.gz"
        desktop_path = out / desktop_name
        with tarfile.open(desktop_path) as archive:
            names = set(archive.getnames())
        prefix = f"kapi-{VERSION}-x86_64-desktop/"
        for entry in (
            "kapi", "kapi-app", "LICENSE",
            "packaging/markers/aur", "packaging/markers/deb", "packaging/markers/rpm", "packaging/markers/appimage",
            "packaging/systemd/kapi.packaged.service",
            "packaging/xdg/kapi.desktop", "packaging/xdg/kapi-autostart.desktop", "packaging/icons/kapi.svg",
        ):
            _require(prefix + entry in names, f"desktop arşivinde eksik: {entry}")
        _require(not any("kapi-tray" in n for n in names), "desktop arşivinde kapi-tray olmamalı")
        desktop_sum_line = (out / "SHA256SUMS-desktop").read_text(encoding="utf-8").strip().split()
        _require(desktop_sum_line[1] == desktop_name, "SHA256SUMS-desktop dosya adı uyuşmuyor")
        _require(desktop_sum_line[0] == hashlib.sha256(desktop_path.read_bytes()).hexdigest(), "SHA256SUMS-desktop özeti uyuşmuyor")
        _require("desktop" not in (out / "SHA256SUMS").read_text(encoding="utf-8"), "desktop çalıştırması SHA256SUMS dosyasını bozdu")

        bad = run({"KAPI_PACKAGE_KIND": "bogus"})
        _require(bad.returncode == 2, f"geçersiz KAPI_PACKAGE_KIND çıkış kodu 2 olmalı, gelen: {bad.returncode}")

    return f"core ve desktop arşivleri ({VERSION}), SHA256SUMS ve SHA256SUMS-desktop doğrulandı"


CHECKS = (
    ("Paketleme işaretleri (packaging/markers/*)", check_packaging_markers),
    ("XDG masaüstü girdileri ve simge", check_packaging_xdg_and_icon),
    ("Systemd birim dosyası (kapi.packaged.service)", check_packaging_systemd_unit),
    ("AUR PKGBUILD ve kapi.install", check_packaging_aur),
    ("Tauri paketleme yapılandırması ve sürüm eşleşmesi", check_packaging_tauri_bundle),
    ("Docker güvenlik ve ağ sözleşmesi (deploy/docker/*)", check_docker_security_and_contract),
    ("Yayın iş akışı (.github/workflows/release.yml)", check_release_workflow),
    ("Güncelleme anahtarı ve manifest provası (update-key.py)", check_update_key_roundtrip),
    ("Arşivleme provası (package-release.sh core/desktop)", check_package_release_script),
)


def run_all(*, strict_release: bool = False) -> int:
    passed = 0
    failed = 0
    for title, fn in CHECKS:
        try:
            detail = fn(strict_release=strict_release) if fn is check_packaging_aur else fn()
            print(f"[GEÇTİ] {title}: {detail}")
            passed += 1
        except Exception as exc:  # noqa: BLE001 — report every failed check cleanly
            print(f"[KALDI] {title}: {exc}", file=sys.stderr)
            failed += 1
    print(f"\nÖzet: {passed}/{len(CHECKS)} kontrol geçti, {failed} kaldı.")
    return 0 if failed == 0 else 1
