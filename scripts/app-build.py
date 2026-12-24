#!/usr/bin/env python3
"""Build the web app (`app/`) in the isolated runner and install the result into app/dist.

The build itself (Vite, plugins, app code) runs only inside scripts/agent-safe-run.py, where
app/ is read-only and there is no network. It streams the output files to stdout as JSON lines
({"path", "b64"}); this host-side script only validates those paths against the shared catalog
(`spec/openapi/asset-catalog.json`), replaces app/dist and regenerates spec/openapi/app-assets.json.
It never executes anything from the build output.

    /usr/bin/python3 -I -S scripts/app-build.py
"""

import base64
import hashlib
import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path, PurePosixPath

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
MAX_FILES = 512
MAX_TOTAL = 32 * 1024 * 1024


def _load_asset_catalog():
    spec = importlib.util.spec_from_file_location("asset_catalog", HERE / "asset_catalog.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


asset_catalog = _load_asset_catalog()
CATALOG = asset_catalog.load_catalog(ROOT / "spec" / "openapi" / "asset-catalog.json")
APP_TARGET = CATALOG["targets"]["app"]
EXPECTED_DIST = (ROOT / "app" / "dist").resolve()
EXPECTED_MANIFEST = (ROOT / "spec" / "openapi" / "app-assets.json").resolve()
DIST = (ROOT / APP_TARGET["root"]).resolve()
MANIFEST = (ROOT / APP_TARGET["manifest"]).resolve()
if DIST != EXPECTED_DIST:
    raise ValueError(f"beklenmeyen app root yolu: {DIST}")
if MANIFEST != EXPECTED_MANIFEST:
    raise ValueError(f"beklenmeyen app manifest yolu: {MANIFEST}")


def safe_path(raw):
    return asset_catalog.validate_safe_path(raw, "app", CATALOG, case_insensitive=True)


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
    url_prefix = APP_TARGET["url_prefix"]
    entries = []
    for path, data in sorted(files.items()):
        target = DIST.joinpath(*path.parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        rel = str(path)
        entries.append(
            {
                "content_type": asset_catalog.content_type_for(
                    "app", rel, CATALOG, case_insensitive=True
                ),
                "path": rel,
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
                "url": url_prefix if rel == "index.html" else f"{url_prefix}{rel}",
            }
        )
    MANIFEST.write_text(
        json.dumps({"files": entries, "root": APP_TARGET["root"]}, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(f"app/dist: {len(entries)} dosya, {total} bayt; manifest güncellendi.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
