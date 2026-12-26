"""scripts/update-key.py: canonical checks + pytest-only negative/edge cases."""

import hashlib
import json
import os
import sys
import time
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import packaging_checks as checks  # noqa: E402

tool = checks.load_update_key()
SEED = checks.CROSS_LANG_SEED


def test_rfc_8032_and_cross_language_vectors():
    checks.check_rfc8032_and_cross_lang(tool)


def test_canonical_update_key_roundtrip():
    checks.check_update_key_roundtrip()


def test_verify_rejects_tampering_wrong_keys_and_malformed_input():
    seed = bytes.fromhex(SEED)
    public = tool.public_key(seed)
    signature = tool.sign(seed, b"manifest")
    assert tool.verify(public, b"manifest", signature)
    assert not tool.verify(public, b"manifesT", signature)
    flipped = bytes([signature[0] ^ 1]) + signature[1:]
    assert not tool.verify(public, b"manifest", flipped)
    assert not tool.verify(tool.public_key(b"\x09" * 32), b"manifest", signature)
    assert not tool.verify(public, b"manifest", signature[:63])
    assert not tool.verify(public[:31], b"manifest", signature)
    big_s = signature[:32] + (int.from_bytes(signature[32:], "little") + tool.Q).to_bytes(32, "little")
    assert not tool.verify(public, b"manifest", big_s)


def test_generate_refuses_symlinks(tmp_path):
    link = tmp_path / "link"
    link.symlink_to(tmp_path / "elsewhere")
    with pytest.raises(SystemExit):
        tool.main(["generate", "--out", str(link)])
    assert not (tmp_path / "elsewhere").exists()


def test_signing_fails_closed_without_a_valid_secret(tmp_path, monkeypatch):
    manifest = tmp_path / "latest.json"
    manifest.write_text("{}")
    for value in (None, "", "   ", "zz", "07" * 31):
        if value is None:
            monkeypatch.delenv(tool.SECRET_ENV, raising=False)
        else:
            monkeypatch.setenv(tool.SECRET_ENV, value)
        with pytest.raises(SystemExit):
            tool.main(["sign", str(manifest), "--out", str(tmp_path / "x.sig")])
    assert not (tmp_path / "x.sig").exists()


def test_a_key_file_that_others_can_read_is_refused(tmp_path, monkeypatch):
    monkeypatch.delenv(tool.SECRET_ENV, raising=False)
    key = tmp_path / "k"
    key.write_text(SEED + "\n")
    os.chmod(key, 0o644)
    with pytest.raises(SystemExit):
        tool.main(["public", "--key-file", str(key)])
    os.chmod(key, 0o600)
    tool.main(["public", "--key-file", str(key)])


def _dist(tmp_path, version="0.2.0"):
    dist = tmp_path / "dist"
    dist.mkdir()
    (dist / f"kapi-{version}-x86_64-linux.tar.gz").write_bytes(b"core")
    (dist / f"kapi-{version}-x86_64-desktop.tar.gz").write_bytes(b"desktop")
    (dist / "SHA256SUMS").write_text("ignored")
    (dist / "kapi-0.1.0-x86_64-linux.tar.gz").write_bytes(b"old release is not listed")
    return dist


def _manifest(tmp_path, *extra):
    dist = tmp_path / "dist"
    dist = dist if dist.exists() else _dist(tmp_path)
    out = tmp_path / "latest.json"
    tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), *extra])
    return json.loads(out.read_text())


def test_manifest_carries_issue_time_expiry_and_minimum(tmp_path):
    manifest = _manifest(tmp_path, "--issued-at", "1796128496")
    assert manifest["issued"] == 1796128496
    assert manifest["expires"] == "2027-05-30T12:34:56Z"
    assert manifest["min_version"] == "0.0.0"
    manifest = _manifest(tmp_path, "--issued-at", "1796128496", "--valid-days", "30", "--min-version", "0.1.5")
    assert manifest["expires"] == "2026-12-31T12:34:56Z"
    assert manifest["min_version"] == "0.1.5"
    assert abs(_manifest(tmp_path)["issued"] - time.time()) < 60
    assert manifest["artifacts"][1]["sha256"] == hashlib.sha256(b"core").hexdigest()


def test_minimum_version_comes_from_the_file(tmp_path):
    listing = tmp_path / "min.txt"
    listing.write_text("# comment\n0.1.9  # why\n")
    assert _manifest(tmp_path, "--min-version-file", str(listing))["min_version"] == "0.1.9"
    assert _manifest(tmp_path, "--min-version-file", str(tmp_path / "missing"))["min_version"] == "0.0.0"


@pytest.mark.parametrize(
    "extra",
    [
        ["--min-version", "0.3.0"],
        ["--min-version", "latest"],
        ["--valid-days", "0"],
        ["--valid-days", "366"],
        ["--issued-at", "0"],
    ],
)
def test_manifest_refuses_bad_expiry_and_minimum(tmp_path, extra):
    dist = _dist(tmp_path)
    with pytest.raises(SystemExit):
        tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(tmp_path / "m.json"), *extra])
    assert not (tmp_path / "m.json").exists()


def test_security_releases_come_from_the_list_file(tmp_path):
    dist = _dist(tmp_path)
    listing = tmp_path / "security.txt"
    listing.write_text("# security releases\n0.1.5  # CVE\n0.2.0\n")
    out = tmp_path / "latest.json"
    tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), "--security-list", str(listing)])
    assert json.loads(out.read_text())["security"] is True
    listing.write_text("0.2.1\n")
    tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), "--security-list", str(listing)])
    assert json.loads(out.read_text())["security"] is False


@pytest.mark.parametrize(
    "arguments",
    [
        ["--version", "v0.2.0", "--released", "2026-12-01"],
        ["--version", "0.2", "--released", "2026-12-01"],
        ["--version", "0.2.0", "--released", "1.12.2026"],
        ["--version", "9.9.9", "--released", "2026-12-01"],
    ],
)
def test_manifest_refuses_bad_input(tmp_path, arguments):
    dist = _dist(tmp_path)
    with pytest.raises(SystemExit):
        tool.main(["manifest", *arguments, "--dist", str(dist), "--out", str(tmp_path / "m.json")])
    assert not (tmp_path / "m.json").exists()


def test_the_repository_still_ships_the_placeholder_until_the_owner_generates_a_key():
    source = Path(__file__).resolve().parents[2] / "crates/kapi-server/src/update/mod.rs"
    if not source.is_file():
        pytest.skip("crates/ is not mounted in this runner")
    key = tool.embedded_key(source)
    assert len(key) == 64
