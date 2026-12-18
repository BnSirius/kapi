"""Rust mount regressions use only disposable fake toolchain directories."""

import importlib.util
import os
import platform
import subprocess
from contextlib import ExitStack
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "scripts/agent-safe-run.py"


def load_runner():
    spec = importlib.util.spec_from_file_location("safe_rust", RUNNER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("ancestor", [True, False])
def test_rust_directory_symlink_rejected_before_traversal(tmp_path, ancestor):
    module = load_runner()
    real = tmp_path / "real"
    real.mkdir()
    (real / "leaf").mkdir()
    alias = tmp_path / "alias"
    alias.symlink_to(real if ancestor else real / "leaf", target_is_directory=True)
    with ExitStack() as stack, pytest.raises(OSError):
        module.pin_directory(stack, alias / "leaf" if ancestor else alias)


def test_pinned_rust_directory_survives_path_replacement(tmp_path):
    module = load_runner()
    original = tmp_path / "toolchain"
    original.mkdir()
    (original / "canary").write_text("permitted")
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "canary").write_text("outside")
    with ExitStack() as stack:
        fd = module.pin_directory(stack, original)
        original.rename(tmp_path / "moved")
        original.symlink_to(outside, target_is_directory=True)
        child = os.open("canary", os.O_RDONLY, dir_fd=fd)
        try:
            assert os.read(child, 64) == b"permitted"
        finally:
            os.close(child)


@pytest.mark.parametrize("swap", [False, True])
def test_rust_mount_readonly_offline_and_fds_closed(tmp_path, swap):
    repo = tmp_path / "repo"
    repo.mkdir()
    fake = tmp_path / "fake-toolchain"
    fake.mkdir()
    (fake / "canary").write_text("permitted")
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "canary").write_text("outside")
    code = """
import os
from pathlib import Path
assert Path('/opt/kapi-rust/canary').read_text() == 'permitted'
assert os.environ['CARGO_HOME'] == '/tmp/kapi-agent/cargo'
assert os.environ['CARGO_NET_OFFLINE'] == 'true'
assert os.environ['CARGO_TARGET_DIR'] == '/tmp/kapi-agent/target'
Path('/tmp/kapi-agent/target/probe').write_text('build')
assert os.environ['RUSTC'] == '/opt/kapi-rust/bin/rustc'
for fd in range(3, 128):
    try:
        os.fstat(fd)
    except OSError:
        continue
    raise AssertionError('setup fd survived exec')
try:
    Path('/opt/kapi-rust/canary').write_text('changed')
except OSError:
    pass
else:
    raise AssertionError('toolchain writable')
print('PASS')
"""
    before = (
        f"os.rename({str(fake)!r}, {str(tmp_path / 'moved')!r}); "
        f"os.symlink({str(outside)!r}, {str(fake)!r})"
        if swap
        else "pass"
    )
    harness = f"""
import importlib.util, os, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location('runner', {str(RUNNER)!r})
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
module.ROOT = Path({str(repo)!r})
module.pin_rust_toolchain = lambda stack, sources: (module.pin_directory(stack, Path({str(fake)!r})), 'fake')
real_exec = os.execve
def execve(binary, args, env):
    {before}
    real_exec(binary, args, env)
os.execve = execve
sys.argv = ['runner', '--rust', '/usr/bin/python3', '-I', '-S', '-c', {code!r}]
raise SystemExit(module.main())
"""
    result = subprocess.run(  # noqa: S603 -- fake directories, inside outer isolation
        ["/usr/bin/python3", "-I", "-S", "-c", harness],
        env={"PATH": "/usr/bin:/bin"},
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "PASS"


TARGET = f"{platform.machine()}-unknown-linux-gnu"
MANIFEST = 'date = "2026-11-09"\n[pkg.rust]\nversion = "{version} (0ef1bc386 2026-11-09)"\n'


def fake_rustup(tmp_path, name, version):
    home = tmp_path / "rustup"
    rustlib = home / "toolchains" / name / "lib/rustlib"
    rustlib.mkdir(parents=True)
    (rustlib / "multirust-channel-manifest.toml").write_text(MANIFEST.format(version=version))
    return home


def fake_repo(tmp_path, channel="1.100.0"):
    repo = tmp_path / "repo"
    repo.mkdir(exist_ok=True)
    (repo / "rust-toolchain.toml").write_text(f'[toolchain]\nchannel = "{channel}"\n')
    return repo


def pin(module, repo, monkeypatch, rustup_home):
    monkeypatch.setenv("RUSTUP_HOME", str(rustup_home))
    module.ROOT = repo
    with ExitStack() as stack:
        sources = module.pin_sources(stack, rust=True)
        _, name = module.pin_rust_toolchain(stack, sources)
        return name


def test_toolchain_is_found_from_rustup_home_and_pinned_version(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    assert pin(load_runner(), fake_repo(tmp_path), monkeypatch, home) == f"stable-{TARGET}"


def test_exact_toolchain_directory_wins_and_partial_install_is_skipped(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    (home / "toolchains" / f"1.100.0-{TARGET}" / "bin").mkdir(parents=True)  # no manifest
    assert pin(load_runner(), fake_repo(tmp_path), monkeypatch, home) == f"stable-{TARGET}"
    complete = fake_rustup(tmp_path, f"1.100.0-{TARGET}", "1.100.0")
    assert pin(load_runner(), fake_repo(tmp_path), monkeypatch, complete) == f"1.100.0-{TARGET}"


@pytest.mark.parametrize("channel", ["nightly", "1.100", "latest", "1.100.0-beta"])
def test_inexact_channel_is_refused(tmp_path, monkeypatch, channel):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    with pytest.raises(ValueError):
        pin(load_runner(), fake_repo(tmp_path, channel), monkeypatch, home)


def test_stable_selects_only_installed_release_without_default_discovery(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    assert pin(load_runner(), fake_repo(tmp_path, "stable"), monkeypatch, home) == f"stable-{TARGET}"


@pytest.mark.parametrize("version", ["1.100.0-nightly", "1.100.0-beta.1", "", 123, {}])
def test_stable_rejects_nonrelease_or_invalid_manifest(tmp_path, monkeypatch, version):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", str(version))
    if not isinstance(version, str):
        manifest = home / "toolchains" / f"stable-{TARGET}/lib/rustlib/multirust-channel-manifest.toml"
        manifest.write_text(f"[pkg.rust]\nversion = {version}\n")
    with pytest.raises((ValueError, TypeError)):
        pin(load_runner(), fake_repo(tmp_path, "stable"), monkeypatch, home)


def test_fifo_manifest_is_rejected_without_blocking(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    manifest = home / "toolchains" / f"stable-{TARGET}/lib/rustlib/multirust-channel-manifest.toml"
    manifest.unlink()
    os.mkfifo(manifest)
    with pytest.raises(ValueError, match="normal dosya"):
        pin(load_runner(), fake_repo(tmp_path, "stable"), monkeypatch, home)


def test_oversized_toolchain_config_is_refused(tmp_path, monkeypatch):
    repo = fake_repo(tmp_path, "stable")
    (repo / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "stable"\n' + " " * 65536)
    with pytest.raises(ValueError, match="çok büyük"):
        pin(load_runner(), repo, monkeypatch, tmp_path / "empty")


def test_toolchain_version_mismatch_and_missing_toolchain_are_refused(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.101.0")
    with pytest.raises(ValueError, match="eşleşmiyor"):
        pin(load_runner(), fake_repo(tmp_path), monkeypatch, home)
    with pytest.raises(ValueError, match="kurulu değil"):
        pin(load_runner(), fake_repo(tmp_path), monkeypatch, tmp_path / "empty")


@pytest.mark.parametrize("link", ["toolchain", "lib", "manifest"])
def test_toolchain_symlinks_are_refused(tmp_path, monkeypatch, link):
    outside = fake_rustup(tmp_path / "outside-parent", f"stable-{TARGET}", "1.100.0")
    outside_toolchain = outside / "toolchains" / f"stable-{TARGET}"
    home = tmp_path / "rustup-home"
    toolchain = home / "toolchains" / f"stable-{TARGET}"
    if link == "toolchain":
        toolchain.parent.mkdir(parents=True)
        toolchain.symlink_to(outside_toolchain, target_is_directory=True)
    elif link == "lib":
        toolchain.mkdir(parents=True)
        (toolchain / "lib").symlink_to(outside_toolchain / "lib", target_is_directory=True)
    else:
        rustlib = toolchain / "lib/rustlib"
        rustlib.mkdir(parents=True)
        manifest = outside_toolchain / "lib/rustlib/multirust-channel-manifest.toml"
        (rustlib / "multirust-channel-manifest.toml").symlink_to(manifest)
    with pytest.raises(OSError):
        pin(load_runner(), fake_repo(tmp_path), monkeypatch, home)


def test_oversized_manifest_is_refused(tmp_path, monkeypatch):
    home = fake_rustup(tmp_path, f"stable-{TARGET}", "1.100.0")
    manifest = home / "toolchains" / f"stable-{TARGET}/lib/rustlib/multirust-channel-manifest.toml"
    manifest.write_text("#" * (9 * 1024 * 1024))
    with pytest.raises(ValueError, match="çok büyük"):
        pin(load_runner(), fake_repo(tmp_path), monkeypatch, home)


def test_workspace_entries_are_added_only_with_rust_and_symlinks_are_refused(tmp_path):
    module = load_runner()
    repo = fake_repo(tmp_path)
    for name in ("crates", ".cargo", "vendor"):
        (repo / name).mkdir()
    for name in ("Cargo.toml", "Cargo.lock"):
        (repo / name).write_text("")
    module.ROOT = repo
    with ExitStack() as stack:
        plain = {path.name for _, path in module.pin_sources(stack)}
    with ExitStack() as stack:
        rust = {path.name for _, path in module.pin_sources(stack, rust=True)}
    assert not plain & {"crates", "Cargo.toml", "Cargo.lock", ".cargo", "vendor", "rust-toolchain.toml"}
    assert rust == {"crates", "Cargo.toml", "Cargo.lock", ".cargo", "vendor", "rust-toolchain.toml"}
    (repo / "vendor").rmdir()
    (repo / "vendor").symlink_to(tmp_path, target_is_directory=True)
    with ExitStack() as stack, pytest.raises((OSError, ValueError)):
        module.pin_sources(stack, rust=True)
    with ExitStack() as stack:
        assert "vendor" not in {path.name for _, path in module.pin_sources(stack)}


def test_build_cache_created_private_and_symlink_refused(tmp_path):
    module = load_runner()
    repo = tmp_path / "repo"
    repo.mkdir()
    module.ROOT = repo
    with ExitStack() as stack:
        fd = module.pin_build_cache(stack)
        assert os.path.samefile(f"/proc/self/fd/{fd}", repo / "target/agent")
    assert (repo / "target/agent").stat().st_mode & 0o777 == 0o700
    outside = tmp_path / "outside"
    outside.mkdir()
    for link in ("target/agent", "target"):
        victim = repo / link
        if victim.is_dir() and not victim.is_symlink():
            for child in sorted(victim.rglob("*"), reverse=True):
                child.rmdir()
            victim.rmdir()
        victim.parent.mkdir(exist_ok=True)
        victim.symlink_to(outside, target_is_directory=True)
        with ExitStack() as stack, pytest.raises(ValueError):
            module.pin_build_cache(stack)
        victim.unlink()
    (repo / "target").mkdir(exist_ok=True)
    (repo / "target/agent").write_text("")
    with ExitStack() as stack, pytest.raises(ValueError):
        module.pin_build_cache(stack)
    assert not any(outside.iterdir())
