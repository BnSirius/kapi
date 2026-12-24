"""Tests for the shared static asset catalog and manifest/build scripts."""

from __future__ import annotations

import importlib.util
import json
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts"


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


catalog_mod = _load("asset_catalog", "asset_catalog.py")
panel_manifest = _load("panel_manifest", "panel-manifest.py")
app_build = _load("app_build", "app-build.py")


def test_catalog_loads_and_matches_both_recorded_manifests():
    catalog = catalog_mod.load_catalog()
    assert catalog["ignore_dotfiles"] is True
    assert "tests" in catalog["ignore_dirs"]

    panel_manifest_path = ROOT / catalog["targets"]["panel"]["manifest"]
    recorded_panel = json.loads(panel_manifest_path.read_text(encoding="utf-8"))
    built_panel = catalog_mod.build_manifest(
        ROOT / catalog["targets"]["panel"]["root"],
        "panel",
        catalog,
        manifest_root=recorded_panel["root"],
    )
    assert built_panel == recorded_panel

    app_manifest_path = ROOT / catalog["targets"]["app"]["manifest"]
    recorded_app = json.loads(app_manifest_path.read_text(encoding="utf-8"))
    built_app = catalog_mod.build_manifest(
        ROOT / catalog["targets"]["app"]["root"],
        "app",
        catalog,
    )
    assert built_app == recorded_app


def test_walk_skips_dotfiles_nested_tests_and_symlinks(tmp_path):
    catalog = catalog_mod.load_catalog()
    root = tmp_path / "panel"
    (root / "assets" / "views").mkdir(parents=True)
    (root / "tests").mkdir()
    (root / "assets" / "tests").mkdir()
    (root / ".vite").mkdir()
    (root / "assets" / ".hidden-dir").mkdir()

    (root / "index.html").write_text("ok", encoding="utf-8")
    (root / "assets" / "app.js").write_text("ok", encoding="utf-8")
    (root / "assets" / "views" / "ui.js").write_text("ok", encoding="utf-8")
    (root / "assets" / "tests-helper.js").write_text("ok", encoding="utf-8")

    # Ignored files and directories
    (root / ".gitkeep").write_text("skip", encoding="utf-8")
    (root / ".vite" / "manifest.json").write_text("skip", encoding="utf-8")
    (root / "assets" / ".secret.js").write_text("skip", encoding="utf-8")
    (root / "assets" / ".hidden-dir" / "a.js").write_text("skip", encoding="utf-8")
    (root / "tests" / "root.mjs").write_text("skip", encoding="utf-8")
    (root / "assets" / "tests" / "nested.js").write_text("skip", encoding="utf-8")

    outside = tmp_path / "outside.js"
    outside.write_text("skip", encoding="utf-8")
    (root / "assets" / "link.js").symlink_to(outside)

    rel_paths = [rel for rel, _ in catalog_mod.walk_target_files(root, "panel", catalog)]
    assert rel_paths == [
        "assets/app.js",
        "assets/tests-helper.js",
        "assets/views/ui.js",
        "index.html",
    ]


def test_walk_rejects_unknown_extension(tmp_path):
    catalog = catalog_mod.load_catalog()
    root = tmp_path / "panel"
    (root / "assets").mkdir(parents=True)
    (root / "assets" / "source.map").write_text("{}", encoding="utf-8")
    with pytest.raises(ValueError, match="bilinmeyen uzantı"):
        catalog_mod.walk_target_files(root, "panel", catalog)


def test_app_build_safe_path_uses_shared_catalog():
    assert str(app_build.safe_path("index.html")) == "index.html"
    assert str(app_build.safe_path("assets/app-1234abcd.js")) == "assets/app-1234abcd.js"
    assert str(app_build.safe_path("assets/logo.PNG")) == "assets/logo.PNG"
    assert str(app_build.safe_path("assets/tests-helper.js")) == "assets/tests-helper.js"

    for bad in [
        "",
        "/etc/passwd",
        "../index.html",
        "assets/../index.html",
        "assets\\app.js",
        "assets/app.js\0.css",
        ".vite/manifest.json",
        "assets/.hidden.js",
        "tests/smoke.js",
        "assets/tests/smoke.js",
        "assets/payload.exe",
    ]:
        with pytest.raises(ValueError):
            app_build.safe_path(bad)


def test_validate_catalog_rejects_malformed_definitions(tmp_path):
    base = json.loads((ROOT / "spec" / "openapi" / "asset-catalog.json").read_text(encoding="utf-8"))

    bad_missing = dict(base)
    bad_missing.pop("ignore_dirs")
    p = tmp_path / "bad1.json"
    p.write_text(json.dumps(bad_missing), encoding="utf-8")
    with pytest.raises(ValueError):
        catalog_mod.load_catalog(p)

    bad_ext = json.loads(json.dumps(base))
    bad_ext["targets"]["panel"]["extensions"].append("nope")
    p.write_text(json.dumps(bad_ext), encoding="utf-8")
    with pytest.raises(ValueError, match="bilinmeyen MIME"):
        catalog_mod.load_catalog(p)

    bad_dir = json.loads(json.dumps(base))
    bad_dir["ignore_dirs"].append("a/b")
    p.write_text(json.dumps(bad_dir), encoding="utf-8")
    with pytest.raises(ValueError, match="ignore_dirs"):
        catalog_mod.load_catalog(p)


def test_panel_manifest_cli_check_passes_in_isolated_mode():
    result = subprocess.run(  # noqa: S603 — fixed stdlib python invoking repo script
        [sys.executable, "-I", "-S", str(SCRIPTS / "panel-manifest.py"), "--check"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr + result.stdout
    assert "panel-assets.json güncel" in result.stdout
