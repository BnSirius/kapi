#!/usr/bin/env python3
"""Signing tool of the release update check (7.5a, K28; docs/PAKETLEME.md). Standard library only.

    update-key.py generate --out FILE          once, on your machine: new key pair
    update-key.py public --key FILE            print the public key of a key file
    update-key.py manifest --version V ...     build latest.json (schema 2: issued, expires, min_version) from the release files
    update-key.py sign FILE --out FILE.sig     sign (key from $KAPI_UPDATE_SIGNING_KEY or --key-file)
    update-key.py verify FILE FILE.sig --public HEX
    update-key.py check-embedded --source crates/kapi-server/src/update/mod.rs
                                               the key in the source is the real one and matches the secret

Why Python and not the Rust core: the shipped `kapi` binary must never contain signing code, and the release
job needs no extra build step. The cost is a small pure-Python Ed25519 (RFC 8032, written for this file);
the core verifies with `ed25519-dalek` (strict), and the tests check the two against the RFC test vectors.
Signing a 1 KiB manifest takes a few milliseconds.

The private key is a 32-byte seed as 64 hex characters. `generate` writes it to a new file with mode 0600
and never prints it. Put the file's content into the GitHub secret KAPI_UPDATE_SIGNING_KEY and then
delete the file or keep it offline.
"""

import argparse
import hashlib
import json
import os
import re
import stat
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

SECRET_ENV = "KAPI_UPDATE_SIGNING_KEY"
REPO = "BnSirius/kapi"
SIGNATURE_DOMAIN = b"kapi-update-v2\x00"

# --- Ed25519 (RFC 8032, section 5.1) -------------------------------------------------------

P = 2**255 - 19
Q = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
SQRT_M1 = pow(2, (P - 1) // 4, P)


def _recover_x(y, sign):
    if y >= P:
        return None
    xx = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(xx, (P + 3) // 8, P)
    if (x * x - xx) % P:
        x = x * SQRT_M1 % P
    if (x * x - xx) % P:
        return None
    if x == 0 and sign:
        return None
    return P - x if x & 1 != sign else x


_BY = 4 * pow(5, P - 2, P) % P
BASE = (_recover_x(_BY, 0), _BY)
NEUTRAL = (0, 1)


def _add(a, b):
    (x1, y1), (x2, y2) = a, b
    t = D * x1 * x2 * y1 * y2 % P
    x3 = (x1 * y2 + x2 * y1) * pow(1 + t, P - 2, P) % P
    y3 = (y1 * y2 + x1 * x2) * pow(1 - t, P - 2, P) % P
    return (x3, y3)


def _multiply(k, point):
    result = NEUTRAL
    while k:
        if k & 1:
            result = _add(result, point)
        point = _add(point, point)
        k >>= 1
    return result


def _encode(point):
    x, y = point
    return (y | ((x & 1) << 255)).to_bytes(32, "little")


def _decode(data):
    if len(data) != 32:
        return None
    value = int.from_bytes(data, "little")
    y, sign = value & ((1 << 255) - 1), value >> 255
    x = _recover_x(y, sign)
    return None if x is None else (x, y)


def _expand(seed):
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], "little")
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    return scalar, digest[32:]


def _hash_int(*parts):
    return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little")


def public_key(seed):
    if len(seed) != 32:
        raise ValueError("seed must be 32 bytes")
    scalar, _ = _expand(seed)
    return _encode(_multiply(scalar, BASE))


def sign(seed, message):
    scalar, prefix = _expand(seed)
    public = _encode(_multiply(scalar, BASE))
    r = _hash_int(prefix, message) % Q
    big_r = _encode(_multiply(r, BASE))
    k = _hash_int(big_r, public, message) % Q
    s = (r + k * scalar) % Q
    return big_r + s.to_bytes(32, "little")


def verify(public, message, signature):
    if len(public) != 32 or len(signature) != 64:
        return False
    a = _decode(public)
    r = _decode(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    if a is None or r is None or s >= Q:
        return False
    k = _hash_int(signature[:32], public, message) % Q
    return _multiply(s, BASE) == _add(r, _multiply(k, a))


# --- key files ------------------------------------------------------------------------------


def parse_seed(text):
    text = text.strip()
    if not re.fullmatch(r"[0-9a-f]{64}", text):
        raise SystemExit("Özel anahtar 64 onaltılık karakter olmalı.")
    return bytes.fromhex(text)


def load_seed(args):
    if getattr(args, "key_file", None):
        path = Path(args.key_file)
        mode = path.stat().st_mode
        if mode & (stat.S_IRWXG | stat.S_IRWXO):
            raise SystemExit(f"{path}: anahtar dosyası yalnız sahibine açık olmalı (chmod 600).")
        return parse_seed(path.read_text())
    value = os.environ.get(SECRET_ENV, "")
    if not value.strip():
        raise SystemExit(f"{SECRET_ENV} boş ya da tanımsız; imzalama yapılmaz (kapalı hata).")
    return parse_seed(value)


def write_new_private(path, seed):
    """Creates `path` (mode 0600, never overwriting) holding the seed as hex."""
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as handle:
        handle.write(seed.hex() + "\n")


def cmd_generate(args):
    out = Path(args.out)
    if out.exists() or out.is_symlink():
        raise SystemExit(f"{out} zaten var; üzerine yazılmaz.")
    seed = os.urandom(32)
    write_new_private(out, seed)
    public = public_key(seed).hex()
    print(f"Özel anahtar yazıldı: {out} (mod 0600; ekrana yazdırılmadı)")
    print(f"Açık anahtar: {public}")
    print()
    print("1. crates/kapi-server/src/update/mod.rs içinde şunu değiştir:")
    print(f'   pub const PUBLIC_KEY_HEX: &str = "{public}";')
    print("2. Özel anahtarı GitHub secret'ına koy (içerik ekrana çıkmaz):")
    print(f"   gh secret set {SECRET_ENV} --repo {REPO} < {out}")
    print("3. Dosyayı çevrimdışı bir yere taşı ya da sil; kaybedersen yeni anahtar üretip yeni sürüm yayımlarsın.")


def cmd_public(args):
    print(public_key(load_seed(args)).hex())


def cmd_sign(args):
    seed = load_seed(args)
    data = Path(args.file).read_bytes()
    message = SIGNATURE_DOMAIN + data
    signature = sign(seed, message)
    if not verify(public_key(seed), message, signature):
        raise SystemExit("İmza kendi açık anahtarıyla doğrulanamadı; durduruldu.")
    Path(args.out).write_text(signature.hex() + "\n")
    print(f"imza yazıldı: {args.out}")


def cmd_verify(args):
    public = bytes.fromhex(args.public)
    signature = bytes.fromhex(Path(args.signature).read_text().strip())
    if not verify(public, SIGNATURE_DOMAIN + Path(args.file).read_bytes(), signature):
        raise SystemExit("İmza GEÇERSİZ.")
    print("imza geçerli")


# --- manifest -------------------------------------------------------------------------------

VERSION = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$")


SCHEMA = 2
DEFAULT_VALID_DAYS = 180
MAX_VALID_DAYS = 365  # the client refuses anything over 400 days


def version_key(version):
    """Sortable key of a MAJOR.MINOR.PATCH[-pre] version (a release sorts above its pre-releases)."""
    core, _, pre = version.partition("+")[0].partition("-")
    numbers = tuple(int(part) for part in core.split("."))
    return numbers, (1, ()) if not pre else (0, tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")))


def build_manifest(version, released, security, dist, issued=None, valid_days=DEFAULT_VALID_DAYS, min_version="0.0.0"):
    if not VERSION.match(version):
        raise SystemExit(f"Geçersiz sürüm: {version}")
    if not VERSION.match(min_version):
        raise SystemExit(f"Geçersiz en düşük sürüm: {min_version}")
    if version_key(min_version) > version_key(version):
        raise SystemExit("--min-version, yayımlanan sürümden büyük olamaz.")
    if not 1 <= valid_days <= MAX_VALID_DAYS:
        raise SystemExit(f"--valid-days 1 ile {MAX_VALID_DAYS} arasında olmalı.")
    issued = int(time.time()) if issued is None else issued
    if issued <= 0:
        raise SystemExit("--issued-at pozitif unix saniyesi olmalı.")
    expires = datetime.fromtimestamp(issued + valid_days * 86400, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", released):
        raise SystemExit("--released YYYY-AA-GG olmalı.")
    artifacts = []
    for path in sorted(Path(dist).iterdir()):
        if not path.is_file() or path.name.startswith(".") or not path.name.startswith(f"kapi-{version}-"):
            continue
        if not path.name.endswith((".tar.gz", ".deb", ".rpm", ".AppImage")):
            continue
        data = path.read_bytes()
        artifacts.append({"name": path.name, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)})
    if not artifacts:
        raise SystemExit(f"{dist} içinde kapi-{version}-* dosyası yok.")
    return {
        "schema": SCHEMA,
        "version": version,
        "released": released,
        "security": security,
        "issued": issued,
        "expires": expires,
        "min_version": min_version,
        "notes_url": f"https://github.com/{REPO}/releases/tag/v{version}",
        "artifacts": artifacts,
    }


def security_release(version, list_file):
    """True when `version` is listed in the security-release file (one version per line, # comments)."""
    if not list_file or not Path(list_file).is_file():
        return False
    lines = (line.split("#", 1)[0].strip() for line in Path(list_file).read_text().splitlines())
    return version in {line for line in lines if line}


def min_version_from(path):
    """The first non-comment line of the minimum-version file; `0.0.0` (no minimum) without a file."""
    if not path or not Path(path).is_file():
        return "0.0.0"
    lines = (line.split("#", 1)[0].strip() for line in Path(path).read_text().splitlines())
    return next((line for line in lines if line), "0.0.0")


def cmd_manifest(args):
    min_version = args.min_version or min_version_from(args.min_version_file)
    manifest = build_manifest(
        args.version,
        args.released,
        security_release(args.version, args.security_list),
        args.dist,
        issued=args.issued_at,
        valid_days=args.valid_days,
        min_version=min_version,
    )
    text = json.dumps(manifest, sort_keys=True, separators=(",", ":")) + "\n"
    if len(text.encode()) > 16 * 1024:
        raise SystemExit("Bildirim 16 KiB sınırını aşıyor.")
    Path(args.out).write_text(text)
    print(
        f"bildirim yazıldı: {args.out} (güvenlik: {manifest['security']}, en düşük sürüm: {manifest['min_version']}, "
        f"geçerlilik sonu: {manifest['expires']})"
    )


# --- the embedded key -----------------------------------------------------------------------

CONSTANT = re.compile(r'pub const PUBLIC_KEY_HEX: &str = "([0-9a-f]{64})";')


def embedded_key(source):
    match = CONSTANT.search(Path(source).read_text())
    if not match:
        raise SystemExit(f"{source}: PUBLIC_KEY_HEX bulunamadı.")
    return match.group(1)


def cmd_check_embedded(args):
    embedded = embedded_key(args.source)
    if set(embedded) == {"0"}:
        raise SystemExit("Kaynaktaki açık anahtar hâlâ yer tutucu; önce `update-key.py generate` çalıştır (docs/PAKETLEME.md).")
    actual = public_key(load_seed(args)).hex()
    if embedded != actual:
        raise SystemExit("Kaynaktaki açık anahtar, imza anahtarının açık anahtarıyla uyuşmuyor.")
    print("gömülü açık anahtar imza anahtarıyla uyuşuyor")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("generate")
    p.add_argument("--out", required=True)
    p.set_defaults(run=cmd_generate)

    for name, run in (("public", cmd_public),):
        p = sub.add_parser(name)
        p.add_argument("--key-file")
        p.set_defaults(run=run)

    p = sub.add_parser("sign")
    p.add_argument("file")
    p.add_argument("--out", required=True)
    p.add_argument("--key-file")
    p.set_defaults(run=cmd_sign)

    p = sub.add_parser("verify")
    p.add_argument("file")
    p.add_argument("signature")
    p.add_argument("--public", required=True)
    p.set_defaults(run=cmd_verify)

    p = sub.add_parser("manifest")
    p.add_argument("--version", required=True)
    p.add_argument("--released", required=True)
    p.add_argument("--dist", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--security-list")
    p.add_argument("--min-version", help="bu sürümün altındakiler güncellemek zorunda (varsayılan: --min-version-file ya da 0.0.0)")
    p.add_argument("--min-version-file")
    p.add_argument("--valid-days", type=int, default=DEFAULT_VALID_DAYS)
    p.add_argument("--issued-at", type=int, help="unix saniyesi (varsayılan: şimdi; yeniden imzada ilk değerden küçük olmamalı)")
    p.set_defaults(run=cmd_manifest)

    p = sub.add_parser("check-embedded")
    p.add_argument("--source", required=True)
    p.add_argument("--key-file")
    p.set_defaults(run=cmd_check_embedded)

    args = parser.parse_args(argv)
    args.run(args)


if __name__ == "__main__":
    sys.exit(main())
