#!/usr/bin/env python3
"""Build the web app (`app/`) in the isolated runner and install the result into app/dist.

The build itself (Vite, plugins, app code) runs only inside scripts/agent-safe-run.py, where
app/ is read-only and there is no network. It streams the output files to stdout as JSON lines
({"path", "b64"}); this host-side script only validates those paths, replaces app/dist and
regenerates spec/openapi/app-assets.json. It never executes anything from the build output.

    /usr/bin/python3 -I -S scripts/app-build.py
"""

import base64
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "app" / "dist"
MANIFEST = ROOT / "spec" / "openapi" / "app-assets.json"
MAX_FILES = 512
MAX_TOTAL = 32 * 1024 * 1024

# Same table as crates/kapi-api/src/webapp.rs::content_type; unknown extensions are rejected.
CONTENT_TYPES = {
    "html": "text/html; charset=utf-8",
    "js": "text/javascript; charset=utf-8",
    "mjs": "text/javascript; charset=utf-8",
    "css": "text/css; charset=utf-8",
    "json": "application/json",
    "map": "application/json",
    "webmanifest": "application/manifest+json",
    "svg": "image/svg+xml",
    "png": "image/png",
    "jpg": "image/jpeg",
    "jpeg": "image/jpeg",
    "webp": "image/webp",
    "avif": "image/avif",
    "gif": "image/gif",
    "ico": "image/vnd.microsoft.icon",
    "woff2": "font/woff2",
    "woff": "font/woff",
    "txt": "text/plain; charset=utf-8",
}


def safe_path(raw):
    path = PurePosixPath(raw)
    if (
        not raw
        or path.is_absolute()
        or "\\" in raw
        or "\0" in raw
        or any(part in ("", ".", "..") or part.startswith(".") for part in path.parts)
    ):
        raise ValueError(f"güvensiz yol: {raw!r}")
    if path.suffix[1:].lower() not in CONTENT_TYPES:
        raise ValueError(f"bilinmeyen uzantı: {raw!r}")
    return path


def main():
    command = [
        sys.executable, "-I", "-S", str(ROOT / "scripts" / "agent-safe-run.py"),
        "node", "app/scripts/build.mjs",
    ]
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=False)  # noqa: S603
    if result.returncode != 0:
        print(f"Derleme başarısız (çıkış {result.returncode}); app/dist değişmedi.", file=sys.stderr)
        return result.returncode or 1
    files = {}
    total = 0
    for line in result.stdout.decode("utf-8").splitlines():
        if not line.strip():
            continue
        entry = json.loads(line)
        path = safe_path(entry["path"])
        data = base64.b64decode(entry["b64"], validate=True)
        total += len(data)
        if path in files or len(files) >= MAX_FILES or total > MAX_TOTAL:
            raise ValueError("çıktı sınırı aşıldı ya da yinelenen yol")
        files[path] = data
    if PurePosixPath("index.html") not in files:
        raise ValueError("index.html üretilmedi")
    if DIST.exists():
        shutil.rmtree(DIST)
    entries = []
    for path, data in sorted(files.items()):
        target = DIST.joinpath(*path.parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        entries.append(
            {
                "content_type": CONTENT_TYPES[path.suffix[1:].lower()],
                "path": str(path),
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
                "url": "/app/" if str(path) == "index.html" else f"/app/{path}",
            }
        )
    MANIFEST.write_text(
        json.dumps({"files": entries, "root": "app/dist"}, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(f"app/dist: {len(entries)} dosya, {total} bayt; manifest güncellendi.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
