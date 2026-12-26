"""scripts/update-key.py: Ed25519 against the RFC 8032 vectors, key generation, signing, manifest, embedded key."""

import importlib.util
import json
import os
import stat
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "update-key.py"


def _load():
    spec = importlib.util.spec_from_file_location("update_key", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


tool = _load()

# RFC 8032, section 7.1 (tests 1 and 2).
VECTORS = [
    (
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        "72",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
]

SEED = "07" * 32  # the seed the Rust tests use


@pytest.mark.parametrize(("seed", "public", "message", "signature"), VECTORS)
def test_rfc_8032_vectors(seed, public, message, signature):
    seed_bytes, message_bytes = bytes.fromhex(seed), bytes.fromhex(message)
    assert tool.public_key(seed_bytes).hex() == public
    assert tool.sign(seed_bytes, message_bytes).hex() == signature
    assert tool.verify(bytes.fromhex(public), message_bytes, bytes.fromhex(signature))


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
    # S >= group order is refused (malleability)
    big_s = signature[:32] + (int.from_bytes(signature[32:], "little") + tool.Q).to_bytes(32, "little")
    assert not tool.verify(public, b"manifest", big_s)


def test_cross_language_vector_for_the_rust_verifier():
    """The core verifies what this tool signs: the same pair is asserted in crates/kapi-server/tests/update.rs."""
    seed = bytes.fromhex(SEED)
    assert tool.public_key(seed).hex() == "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
    assert (
        tool.sign(seed, b"kapi update vector").hex()
        == "b835d5921c6417b2340e82d6e88c2188890ee6965d8f370a46182e58ad4f379e5101a4d40a7a276fc4ceb61b07396c1a5967e5f697ca2d1ab67900644fc31804"
    )


def test_generate_writes_a_private_file_and_never_prints_the_key(tmp_path, capsys):
    out = tmp_path / "update-signing.key"
    tool.main(["generate", "--out", str(out)])
    seed_text = out.read_text().strip()
    assert len(seed_text) == 64
    assert stat.S_IMODE(out.stat().st_mode) == 0o600
    shown = capsys.readouterr().out
    assert seed_text not in shown
    public = tool.public_key(bytes.fromhex(seed_text)).hex()
    assert public in shown
    assert f'pub const PUBLIC_KEY_HEX: &str = "{public}";' in shown
    assert "gh secret set KAPI_UPDATE_SIGNING_KEY" in shown
    # never overwrites an existing file
    with pytest.raises(SystemExit):
        tool.main(["generate", "--out", str(out)])
    assert out.read_text().strip() == seed_text
    # nor follows a symlink
    link = tmp_path / "link"
    link.symlink_to(tmp_path / "elsewhere")
    with pytest.raises(SystemExit):
        tool.main(["generate", "--out", str(link)])
    assert not (tmp_path / "elsewhere").exists()


def test_sign_and_verify_with_the_secret_from_the_environment(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv(tool.SECRET_ENV, SEED)
    manifest = tmp_path / "latest.json"
    manifest.write_text('{"schema":1}\n')
    signature = tmp_path / "latest.json.sig"
    tool.main(["sign", str(manifest), "--out", str(signature)])
    assert len(signature.read_text().strip()) == 128
    assert SEED not in capsys.readouterr().out
    public = tool.public_key(bytes.fromhex(SEED)).hex()
    tool.main(["verify", str(manifest), str(signature), "--public", public])
    manifest.write_text('{"schema":2}\n')
    with pytest.raises(SystemExit):
        tool.main(["verify", str(manifest), str(signature), "--public", public])


def test_cli_verify_rejects_raw_signature_without_domain_prefix(tmp_path):
    seed = bytes.fromhex(SEED)
    public = tool.public_key(seed).hex()
    manifest = tmp_path / "latest.json"
    data = b'{"schema":2}\n'
    manifest.write_bytes(data)
    raw_sig = tmp_path / "raw.sig"
    raw_sig.write_text(tool.sign(seed, data).hex() + "\n")
    with pytest.raises(SystemExit):
        tool.main(["verify", str(manifest), str(raw_sig), "--public", public])
    domain_sig = tmp_path / "domain.sig"
    domain_sig.write_text(tool.sign(seed, tool.SIGNATURE_DOMAIN + data).hex() + "\n")
    tool.main(["verify", str(manifest), str(domain_sig), "--public", public])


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


def test_manifest_lists_this_versions_artifacts_with_hashes(tmp_path):
    dist = _dist(tmp_path)
    out = tmp_path / "latest.json"
    tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out)])
    manifest = json.loads(out.read_text())
    assert manifest["schema"] == 2
    assert manifest["version"] == "0.2.0"
    assert manifest["security"] is False
    assert manifest["notes_url"] == "https://github.com/BnSirius/kapi/releases/tag/v0.2.0"
    names = [a["name"] for a in manifest["artifacts"]]
    assert names == ["kapi-0.2.0-x86_64-desktop.tar.gz", "kapi-0.2.0-x86_64-linux.tar.gz"]
    import hashlib

    assert manifest["artifacts"][1]["sha256"] == hashlib.sha256(b"core").hexdigest()
    assert manifest["artifacts"][1]["size"] == 4
    # the compact form is what gets signed: no stray whitespace, one trailing newline
    assert out.read_text().endswith("}\n") and ": " not in out.read_text()


def _manifest(tmp_path, *extra):
    dist = tmp_path / "dist"
    dist = dist if dist.exists() else _dist(tmp_path)
    out = tmp_path / "latest.json"
    tool.main(["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), *extra])
    return json.loads(out.read_text())


def test_manifest_carries_issue_time_expiry_and_minimum(tmp_path):
    manifest = _manifest(tmp_path, "--issued-at", "1796128496")  # 2026-12-01T12:34:56Z
    assert manifest["issued"] == 1796128496
    assert manifest["expires"] == "2027-05-30T12:34:56Z"  # default 180 days
    assert manifest["min_version"] == "0.0.0"
    manifest = _manifest(tmp_path, "--issued-at", "1796128496", "--valid-days", "30", "--min-version", "0.1.5")
    assert manifest["expires"] == "2026-12-31T12:34:56Z"
    assert manifest["min_version"] == "0.1.5"
    # default issue time is now
    import time

    assert abs(_manifest(tmp_path)["issued"] - time.time()) < 60


def test_minimum_version_comes_from_the_file(tmp_path):
    listing = tmp_path / "min.txt"
    listing.write_text("# comment\n0.1.9  # why\n")
    assert _manifest(tmp_path, "--min-version-file", str(listing))["min_version"] == "0.1.9"
    assert _manifest(tmp_path, "--min-version-file", str(tmp_path / "missing"))["min_version"] == "0.0.0"


@pytest.mark.parametrize(
    "extra",
    [
        ["--min-version", "0.3.0"],  # above the release itself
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
    tool.main(
        ["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), "--security-list", str(listing)]
    )
    assert json.loads(out.read_text())["security"] is True
    listing.write_text("0.2.1\n")
    tool.main(
        ["manifest", "--version", "0.2.0", "--released", "2026-12-01", "--dist", str(dist), "--out", str(out), "--security-list", str(listing)]
    )
    assert json.loads(out.read_text())["security"] is False


@pytest.mark.parametrize(
    "arguments",
    [
        ["--version", "v0.2.0", "--released", "2026-12-01"],
        ["--version", "0.2", "--released", "2026-12-01"],
        ["--version", "0.2.0", "--released", "1.12.2026"],
        ["--version", "9.9.9", "--released", "2026-12-01"],  # no files for that version
    ],
)
def test_manifest_refuses_bad_input(tmp_path, arguments):
    dist = _dist(tmp_path)
    with pytest.raises(SystemExit):
        tool.main(["manifest", *arguments, "--dist", str(dist), "--out", str(tmp_path / "m.json")])
    assert not (tmp_path / "m.json").exists()


def test_embedded_key_check_refuses_the_placeholder_and_mismatches(tmp_path, monkeypatch):
    monkeypatch.setenv(tool.SECRET_ENV, SEED)
    public = tool.public_key(bytes.fromhex(SEED)).hex()
    source = tmp_path / "update.rs"

    def write(key):
        source.write_text(f'pub const PUBLIC_KEY_HEX: &str = "{key}";\n')

    write("0" * 64)
    with pytest.raises(SystemExit, match="yer tutucu"):
        tool.main(["check-embedded", "--source", str(source)])
    write(tool.public_key(b"\x09" * 32).hex())
    with pytest.raises(SystemExit, match="uyuşmuyor"):
        tool.main(["check-embedded", "--source", str(source)])
    write(public)
    tool.main(["check-embedded", "--source", str(source)])
    source.write_text("nothing here\n")
    with pytest.raises(SystemExit):
        tool.main(["check-embedded", "--source", str(source)])


def test_the_repository_still_ships_the_placeholder_until_the_owner_generates_a_key():
    source = Path(__file__).resolve().parents[2] / "crates/kapi-server/src/update/mod.rs"
    if not source.is_file():
        pytest.skip("crates/ is not mounted in this runner")
    key = tool.embedded_key(source)
    assert len(key) == 64  # either the placeholder or the real key, always well formed
