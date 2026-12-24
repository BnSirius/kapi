#!/usr/bin/env python3
"""Rebuild spec/openapi/panel-assets.json using the shared asset catalog.

Run from the repo root: python3 -I -S scripts/panel-manifest.py [--check]
The `kabul` test (`panel_assets_are_byte_identical_to_the_recorded_hashes`) compares the served panel
against this manifest and the embedded table derived from spec/openapi/asset-catalog.json.
"""
import importlib.util
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT / "spec" / "openapi" / "panel-assets.json"


def _load_asset_catalog():
    spec = importlib.util.spec_from_file_location("asset_catalog", HERE / "asset_catalog.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


asset_catalog = _load_asset_catalog()


def build():
    catalog = asset_catalog.load_catalog(ROOT / "spec" / "openapi" / "asset-catalog.json")
    with open(OUT, encoding="utf-8") as fh:
        old = json.load(fh)
    panel_dir = ROOT / catalog["targets"]["panel"]["root"]
    try:
        return asset_catalog.build_manifest(
            panel_dir,
            "panel",
            catalog,
            manifest_root=old["root"],
        )
    except ValueError as err:
        sys.exit(str(err))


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
