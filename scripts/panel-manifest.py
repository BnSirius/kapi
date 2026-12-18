#!/usr/bin/env python3
"""Rebuild spec/openapi/panel-assets.json from the files under panel/ (tests excluded).

Run from the repo root: python3 -I -S scripts/panel-manifest.py [--check]
The `kabul` test (`panel_assets_are_byte_identical_to_the_recorded_hashes`) compares the served panel
against this manifest; a new panel file must also be embedded in crates/kapi-api/src/panel.rs and the
file count in that test updated.
"""
import hashlib
import json
import os
import sys

ROOT = "panel"
OUT = "spec/openapi/panel-assets.json"
TYPES = {
    ".css": "text/css; charset=utf-8",
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".svg": "image/svg+xml",
}


def build():
    with open(OUT, encoding="utf-8") as fh:
        old = json.load(fh)
    files = []
    for base, dirs, names in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d != "tests")
        for name in sorted(names):
            full = os.path.join(base, name)
            rel = os.path.relpath(full, ROOT).replace(os.sep, "/")
            ext = os.path.splitext(name)[1]
            if ext not in TYPES:
                sys.exit(f"bilinmeyen uzantı: {rel}")
            with open(full, "rb") as fh:
                data = fh.read()
            files.append(
                {
                    "content_type": TYPES[ext],
                    "path": rel,
                    "sha256": hashlib.sha256(data).hexdigest(),
                    "size": len(data),
                    "url": "/panel/" if rel == "index.html" else f"/panel/{rel}",
                }
            )
    files.sort(key=lambda f: f["path"])
    return {"files": files, "root": old["root"]}


def main():
    new = build()
    text = json.dumps(new, ensure_ascii=False, indent=2, sort_keys=True) + "\n"
    with open(OUT, encoding="utf-8") as fh:
        current = fh.read()
    if "--check" in sys.argv:
        if text != current:
            sys.exit("panel-assets.json güncel değil")
        print("panel-assets.json güncel", len(new["files"]))
        return
    with open(OUT, "w", encoding="utf-8") as fh:
        fh.write(text)
    print("yazıldı", len(new["files"]))


if __name__ == "__main__":
    main()
