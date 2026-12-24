#!/usr/bin/env python3
"""Shared loader and validator for spec/openapi/asset-catalog.json (stdlib only).

Single source of truth for static asset ignore rules, target extensions, and MIME types
shared between crates/kapi-api/build.rs and the Python manifest/build scripts.
"""

from __future__ import annotations

import hashlib
import json
import os
import stat
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
CATALOG_PATH = ROOT / "spec" / "openapi" / "asset-catalog.json"

_TOP_KEYS = frozenset({"ignore_dirs", "ignore_dotfiles", "mime_types", "targets"})
_TARGET_KEYS = frozenset({"extensions", "manifest", "root", "url_prefix"})


def _require_str(value: object, what: str) -> str:
    if not isinstance(value, str) or not value:
        raise ValueError(f"{what}: boş olmayan dizge olmalı")
    if any(ord(ch) < 0x20 for ch in value):
        raise ValueError(f"{what}: kontrol karakteri içeremez")
    return value


def _validate_catalog(raw: object) -> dict:
    if not isinstance(raw, dict):
        raise ValueError("asset-catalog.json kökü nesne olmalı")
    keys = set(raw.keys())
    if keys != _TOP_KEYS:
        raise ValueError(f"beklenmeyen/eksik üst alanlar: {sorted(keys ^ _TOP_KEYS)}")

    ignore_dotfiles = raw["ignore_dotfiles"]
    if not isinstance(ignore_dotfiles, bool):
        raise ValueError("ignore_dotfiles bool olmalı")

    raw_ignore_dirs = raw["ignore_dirs"]
    if not isinstance(raw_ignore_dirs, list):
        raise ValueError("ignore_dirs dizi olmalı")
    ignore_dirs: list[str] = []
    seen_dirs: set[str] = set()
    for item in raw_ignore_dirs:
        name = _require_str(item, "ignore_dirs öğesi")
        if "/" in name or "\\" in name or name in (".", ".."):
            raise ValueError(f"geçersiz ignore_dirs öğesi: {name!r}")
        if name in seen_dirs:
            raise ValueError(f"yinelenen ignore_dirs öğesi: {name!r}")
        seen_dirs.add(name)
        ignore_dirs.append(name)

    raw_mime = raw["mime_types"]
    if not isinstance(raw_mime, dict) or not raw_mime:
        raise ValueError("mime_types boş olmayan nesne olmalı")
    mime_types: dict[str, str] = {}
    for ext, mime in raw_mime.items():
        if (
            not isinstance(ext, str)
            or not ext
            or not all(ch.isascii() and (ch.islower() or ch.isdigit()) for ch in ext)
        ):
            raise ValueError(f"geçersiz uzantı anahtarı: {ext!r}")
        mime_types[ext] = _require_str(mime, f"mime_types[{ext}]")

    raw_targets = raw["targets"]
    if not isinstance(raw_targets, dict) or not raw_targets:
        raise ValueError("targets boş olmayan nesne olmalı")
    targets: dict[str, dict] = {}
    for name, cfg in raw_targets.items():
        if not isinstance(cfg, dict) or set(cfg.keys()) != _TARGET_KEYS:
            raise ValueError(f"targets[{name}] alanları geçersiz")
        exts = cfg["extensions"]
        if not isinstance(exts, list) or not exts:
            raise ValueError(f"targets[{name}].extensions boş olmayan dizi olmalı")
        seen_exts: set[str] = set()
        for ext in exts:
            if not isinstance(ext, str) or ext not in mime_types:
                raise ValueError(f"targets[{name}] bilinmeyen MIME uzantısı: {ext!r}")
            if ext in seen_exts:
                raise ValueError(f"targets[{name}] yinelenen uzantı: {ext!r}")
            seen_exts.add(ext)
        root_rel = _require_str(cfg["root"], f"targets[{name}].root")
        manifest_rel = _require_str(cfg["manifest"], f"targets[{name}].manifest")
        for field, val in ((f"targets[{name}].root", root_rel), (f"targets[{name}].manifest", manifest_rel)):
            if "\\" in val or val.startswith("/") or val.endswith("/"):
                raise ValueError(f"{field} göreli posix yol olmalı: {val!r}")
            parts = PurePosixPath(val).parts
            if not parts or any(p in ("", ".", "..") for p in parts):
                raise ValueError(f"{field} geçersiz yol bileşeni içeriyor: {val!r}")
        targets[name] = {
            "root": root_rel,
            "url_prefix": _require_str(cfg["url_prefix"], f"targets[{name}].url_prefix"),
            "manifest": manifest_rel,
            "extensions": sorted(seen_exts),
        }

    return {
        "ignore_dotfiles": ignore_dotfiles,
        "ignore_dirs": sorted(ignore_dirs),
        "mime_types": dict(sorted(mime_types.items())),
        "targets": targets,
    }


def load_catalog(path: Path | str = CATALOG_PATH) -> dict:
    with open(path, encoding="utf-8") as fh:
        raw = json.load(fh)
    return _validate_catalog(raw)


def is_ignored_dir(name: str, catalog: dict) -> bool:
    return (catalog["ignore_dotfiles"] and name.startswith(".")) or name in catalog["ignore_dirs"]


def is_ignored_file(name: str, catalog: dict) -> bool:
    return catalog["ignore_dotfiles"] and name.startswith(".")


def is_ignored_rel(rel: str, catalog: dict) -> bool:
    parts = [part for part in rel.split("/") if part]
    for part in parts[:-1]:
        if is_ignored_dir(part, catalog):
            return True
    return bool(parts) and is_ignored_file(parts[-1], catalog)


def extension_of(rel: str, *, case_insensitive: bool = False) -> str:
    suffix = PurePosixPath(rel).suffix
    ext = suffix[1:] if suffix.startswith(".") else ""
    return ext.lower() if case_insensitive else ext


def content_type_for(
    target_name: str,
    rel: str,
    catalog: dict,
    *,
    case_insensitive: bool = False,
) -> str:
    target = catalog["targets"][target_name]
    ext = extension_of(rel, case_insensitive=case_insensitive)
    if ext not in target["extensions"]:
        raise ValueError(f"bilinmeyen uzantı: {rel}")
    return catalog["mime_types"][ext]


def validate_safe_path(
    raw: str,
    target_name: str,
    catalog: dict,
    *,
    case_insensitive: bool = False,
) -> PurePosixPath:
    """Validate a build-streamed asset path against traversal, ignore rules, and MIME map."""
    path = PurePosixPath(raw)
    if (
        not raw
        or path.is_absolute()
        or "\\" in raw
        or "\0" in raw
        or any(part in ("", ".", "..") for part in path.parts)
    ):
        raise ValueError(f"güvensiz yol: {raw!r}")
    if is_ignored_rel(raw, catalog):
        raise ValueError(f"güvensiz yol: {raw!r}")
    content_type_for(target_name, raw, catalog, case_insensitive=case_insensitive)
    return path


def walk_target_files(root_dir: Path | str, target_name: str, catalog: dict) -> list[tuple[str, Path]]:
    """Return sorted (posix_rel, full_path) pairs for publishable regular files under root_dir."""
    root = Path(root_dir)
    if not root.exists():
        return []
    found: list[tuple[str, Path]] = []
    for base, dirs, names in os.walk(root, followlinks=False):
        kept_dirs = []
        for d in sorted(dirs):
            if is_ignored_dir(d, catalog):
                continue
            full_dir = Path(base) / d
            if os.path.islink(full_dir):
                continue
            kept_dirs.append(d)
        dirs[:] = kept_dirs
        for name in sorted(names):
            if is_ignored_file(name, catalog):
                continue
            full = Path(base) / name
            try:
                mode = os.lstat(full).st_mode
            except OSError:
                continue
            if not stat.S_ISREG(mode):
                continue
            rel = os.path.relpath(full, root).replace(os.sep, "/")
            content_type_for(target_name, rel, catalog)
            found.append((rel, full))
    found.sort(key=lambda item: item[0])
    return found


def build_manifest(
    root_dir: Path | str,
    target_name: str,
    catalog: dict,
    *,
    manifest_root: str | None = None,
) -> dict:
    target = catalog["targets"][target_name]
    url_prefix = target["url_prefix"]
    files = []
    for rel, full in walk_target_files(root_dir, target_name, catalog):
        data = full.read_bytes()
        files.append(
            {
                "content_type": content_type_for(target_name, rel, catalog),
                "path": rel,
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
                "url": url_prefix if rel == "index.html" else f"{url_prefix}{rel}",
            }
        )
    return {
        "files": files,
        "root": manifest_root if manifest_root is not None else target["root"],
    }
