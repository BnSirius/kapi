"""Static checks of the packaging files (7.5a): what each package installs, markers, bundle config, release workflow.

No package manager, no network: files are parsed, and the archive script runs on fake binaries.
"""

import json
import re
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
PACKAGING = ROOT / "packaging"
KINDS = ["aur", "deb", "rpm", "appimage", "tarball", "docker"]


def _read(path):
    return (ROOT / path).read_text()


def test_the_packaged_unit_is_the_template_rendered_for_a_system_install():
    if not (PACKAGING / "systemd/kapi.service").exists():
        pytest.skip("the template is a link into crates/, which this runner does not mount")
    template = _read("packaging/systemd/kapi.service")
    rendered = template.replace("@KAPI@", "/usr/bin/kapi").replace("@DATA_DIR@", "%h/.local/share/kapi").replace("@PORT@", "8765")
    for placeholder in ("@KAPI@", "@DATA_DIR@", "@PORT@"):
        assert placeholder not in rendered
    assert (PACKAGING / "systemd/kapi.packaged.service").read_text() == rendered
    assert 'ExecStart="/usr/bin/kapi" "serve"' in rendered


@pytest.mark.parametrize("kind", KINDS)
def test_package_type_markers_hold_exactly_their_word(kind):
    assert (PACKAGING / "markers" / kind).read_text() == f"{kind}\n"


def test_the_entries_start_the_core_launcher_and_never_kapi_tray():
    autostart = _read("packaging/xdg/kapi-autostart.desktop")
    assert "Exec=/usr/bin/kapi --background\n" in autostart
    menu = _read("packaging/xdg/kapi.desktop")
    assert "Exec=kapi\n" in menu and "Icon=kapi\n" in menu
    for text in (autostart, menu):
        assert text.startswith("[Desktop Entry]\n") and "kapi-tray" not in text
    assert (PACKAGING / "icons/kapi.svg").read_text().startswith("<svg")


@pytest.mark.parametrize("name", ["kapi", "kapi-bin"])
def test_the_aur_packages_install_the_same_layout(name):
    text = _read(f"packaging/aur/{name}/PKGBUILD")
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
        assert expected in text, (name, expected)
    assert "kapi-tray" not in text
    assert "systemctl" not in text  # no scriptlet touches user units
    assert (PACKAGING / "aur" / name / "kapi.install").is_file()
    # the two packages replace each other
    other = "kapi" if name == "kapi-bin" else "kapi-bin"
    assert f"conflicts=('{other}')" in text


def test_the_aur_install_hook_never_deletes_user_data():
    text = _read("packaging/aur/kapi/kapi.install")
    assert "silinmedi" in text
    assert not re.search(r"\brm\b", text)


def test_the_bundle_config_places_the_files_and_names_the_binary():
    config = json.loads(_read("packaging/tauri-bundle.conf.json"))
    cargo = _read("shell/tauri/Cargo.toml")
    assert f'name = "{config["mainBinaryName"]}"' in cargo
    assert config["mainBinaryName"] == "kapi-app"
    assert set(config["bundle"]["targets"]) == {"deb", "rpm", "appimage"}
    tauri_dir = ROOT / "shell/tauri"
    for kind in ("deb", "rpm", "appimage"):
        files = config["bundle"]["linux"][kind]["files"]
        assert any(dest.endswith("bin/kapi") for dest in files)
        assert files[next(d for d in files if d.endswith("lib/kapi/package-type"))].endswith(f"markers/{kind}")
        for dest, source in files.items():
            assert "kapi-tray" not in dest + source
            if "target/release" not in source:  # the core binary is built before bundling
                assert (tauri_dir / source).resolve().is_file(), source
    # AppImage cannot install units or autostart entries; deb/rpm do (docs/PAKETLEME.md)
    assert not any("systemd" in d or "autostart" in d for d in config["bundle"]["linux"]["appimage"]["files"])
    for kind in ("deb", "rpm"):
        files = config["bundle"]["linux"][kind]["files"]
        assert "/usr/lib/systemd/user/kapi.service" in files and "/etc/xdg/autostart/kapi.desktop" in files
    # the checked-in Tauri config stays inactive; the override is passed by the release job only
    assert json.loads(_read("shell/tauri/tauri.conf.json"))["bundle"]["active"] is False


def test_the_release_workflow_signs_fail_closed_with_pinned_actions():
    text = _read(".github/workflows/release.yml")
    assert "KAPI_UPDATE_SIGNING_KEY: ${{ secrets.KAPI_UPDATE_SIGNING_KEY }}" in text
    assert "scripts/update-key.py check-embedded" in text
    assert "scripts/update-key.py sign" in text and "scripts/update-key.py manifest" in text
    assert "latest.json.sig" in text
    assert "--min-version-file packaging/min-version.txt" in text and "--valid-days 180" in text
    # every action reference is pinned by a full commit SHA
    for line in text.splitlines():
        match = re.match(r"\s*-?\s*uses:\s*(\S+)", line)
        if match and not match.group(1).startswith("./"):
            assert re.search(r"@[0-9a-f]{40}$", match.group(1)), line
    # the secret never reaches a step that prints it or a job that runs on pull requests
    assert "pull_request" not in text
    assert "echo \"$KAPI_UPDATE_SIGNING_KEY" not in text
    # the signing job runs only in the protected `release` environment, on a tag reachable from main
    publish = text[text.index("\n  publish:"):text.index("\n  docker:")]
    assert "\n    environment: release\n" in publish
    assert "fetch-depth: 0" in publish
    assert 'git merge-base --is-ancestor "$GITHUB_SHA" refs/remotes/origin/main' in publish
    assert publish.index("merge-base --is-ancestor") < publish.index("KAPI_UPDATE_SIGNING_KEY")
    # the docker publish job uses the same protected `release` environment
    docker = text[text.index("\n  docker:"):]
    assert "\n    environment: release\n" in docker


def _fake_target(tmp_path):
    target = tmp_path / "target"
    (target / "release").mkdir(parents=True)
    elf = Path(shutil.which("true") or "/usr/bin/true")
    for name in ("kapi", "kapi-tray"):
        shutil.copy(elf, target / "release" / name)
    app = tmp_path / "kapi-app"
    shutil.copy(elf, app)
    return target, app


@pytest.mark.skipif(not shutil.which("strip"), reason="strip not available")
def test_the_archive_script_builds_the_core_and_desktop_tarballs(tmp_path):
    target, app = _fake_target(tmp_path)
    script = ROOT / "scripts/package-release.sh"
    out = tmp_path / "out"
    # a private copy of the packaging files (the unit template is a link into crates/: stand in for it)
    fake_root = tmp_path / "root"
    shutil.copytree(PACKAGING, fake_root / "packaging", ignore_dangling_symlinks=True)
    (fake_root / "packaging/systemd/kapi.service").unlink(missing_ok=True)
    (fake_root / "packaging/systemd/kapi.service").write_text("[Unit]\n")
    shutil.copy(ROOT / "LICENSE", fake_root / "LICENSE")
    run = lambda env: subprocess.run(  # noqa: E731
        ["bash", str(script), "0.2.0", str(out), str(target)],
        env={"PATH": "/usr/bin:/bin", "KAPI_PACKAGE_ROOT": str(fake_root), **env},
        capture_output=True,
        text=True,
    )
    core = run({})
    assert core.returncode == 0, core.stderr
    with tarfile.open(out / "kapi-0.2.0-x86_64-linux.tar.gz") as archive:
        names = set(archive.getnames())
        assert "kapi-0.2.0-x86_64-linux/kapi.package-type" in names
        assert archive.extractfile("kapi-0.2.0-x86_64-linux/kapi.package-type").read() == b"tarball\n"
        assert "kapi-0.2.0-x86_64-linux/kapi-tray" in names  # the core-only tarball keeps its tray
    desktop = run({"KAPI_PACKAGE_KIND": "desktop", "KAPI_APP_BIN": str(app)})
    assert desktop.returncode == 0, desktop.stderr
    with tarfile.open(out / "kapi-0.2.0-x86_64-desktop.tar.gz") as archive:
        names = set(archive.getnames())
    root = "kapi-0.2.0-x86_64-desktop/"
    for expected in ("kapi", "kapi-app", "LICENSE", "packaging/markers/aur", "packaging/systemd/kapi.packaged.service", "packaging/xdg/kapi.desktop", "packaging/icons/kapi.svg"):
        assert root + expected in names, expected
    assert not any("kapi-tray" in n for n in names)
    assert (out / "SHA256SUMS-desktop").read_text().split()[1] == "kapi-0.2.0-x86_64-desktop.tar.gz"
    # the desktop run did not disturb the core archive's checksum file
    assert "desktop" not in (out / "SHA256SUMS").read_text()
    bad = run({"KAPI_PACKAGE_KIND": "bogus"})
    assert bad.returncode == 2
