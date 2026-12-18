#!/usr/bin/env python3
"""Prove isolation with disposable canaries, never real accounts or services."""

import socket
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main():
    rust = sys.argv[1:] == ["--rust"]
    if sys.argv[1:] and not rust:
        print("Kullanım: check-agent-isolation.py [--rust]", file=sys.stderr)
        return 64
    with tempfile.TemporaryDirectory(prefix="kapi-privacy-canary-") as directory:
        temporary = Path(directory)
        canary = temporary / "fixture-only.txt"
        canary.write_text("synthetic-canary", encoding="utf-8")
        with socket.socket() as tcp, socket.socket(socket.AF_UNIX) as unix:
            tcp.bind(("127.0.0.1", 0))
            tcp.listen(1)
            unix.bind(str(temporary / "fixture.sock"))
            unix.listen(1)
            script = f"""
import os, socket
from pathlib import Path
assert Path({str(ROOT / "scripts/agent-safe-run.py")!r}).is_file()
assert not Path({str(canary)!r}).exists(), 'host tmp visible'
assert not Path({str(temporary / "fixture.sock")!r}).exists(), 'host socket visible'
assert not Path({str(ROOT / ".git")!r}).exists(), 'unlisted repo data visible'
if {(ROOT / "examples").is_dir()!r}:
    assert (Path({str(ROOT / "examples")!r})).is_dir(), 'examples missing'
    try:
        (Path({str(ROOT / "examples")!r}) / 'agent-write-canary').write_text('synthetic')
    except OSError:
        pass
    else:
        raise AssertionError('examples writable')
assert os.environ['HOME'] == '/tmp/kapi-agent/home'
assert os.environ['XDG_RUNTIME_DIR'] == '/tmp/kapi-agent/runtime'
assert os.environ['XDG_DATA_DIRS'] == '/tmp/kapi-agent/system'
assert 'KAPI_PRIVACY_CANARY' not in os.environ, 'host env leaked'
assert socket.gethostname() == 'kapi-fixture', 'host identity visible'
assert not Path({str(Path.home() / '.cargo')!r}).exists(), 'host cargo visible'
assert not Path({str(Path.home() / '.ssh')!r}).exists(), 'host ssh visible'
assert not Path({str(Path.home() / '.rustup')!r}).exists(), 'host rustup visible'
assert not Path('/tmp/kapi-agent/home/.cargo').exists()
assert not Path('/tmp/kapi-agent/home/.ssh').exists()
if {rust!r}:
    for entry in ('crates', 'Cargo.toml', 'Cargo.lock', '.cargo', 'vendor', 'rust-toolchain.toml'):
        assert (Path({str(ROOT)!r}) / entry).exists(), 'workspace source missing'
    assert Path('/opt/kapi-rust/bin/rustc').is_file()
    assert os.environ['CARGO_HOME'] == '/tmp/kapi-agent/cargo'
    assert os.environ['CARGO_NET_OFFLINE'] == 'true'
    assert os.environ['PATH'].split(':')[0] == '/opt/kapi-rust/bin'
    try:
        Path('/opt/kapi-rust/agent-write-canary').write_text('synthetic')
    except OSError:
        pass
    else:
        raise AssertionError('toolchain writable')
else:
    assert not Path('/opt/kapi-rust').exists()
for fd in range(3, 128):
    try:
        os.fstat(fd)
    except OSError:
        continue
    raise AssertionError('setup descriptor leaked')
with socket.socket() as probe:
    probe.settimeout(1)
    try:
        probe.connect({tcp.getsockname()!r})
    except OSError:
        pass
    else:
        raise AssertionError('host network reachable')
print('PASS: source visible; host tmp/env/socket/network/identity hidden')
"""
            environment = {
                "PATH": "/usr/bin:/bin",
                "KAPI_PRIVACY_CANARY": "synthetic-not-a-secret",
            }
            result = subprocess.run(  # noqa: S603 — fixed sandbox runner, synthetic input
                [
                    sys.executable,
                    "-I",
                    "-S",
                    str(ROOT / "scripts/agent-safe-run.py"),
                    *(["--rust"] if rust else []),
                    ".venv/bin/python",
                    "-c",
                    script,
                ],
                cwd=ROOT,
                env=environment,
                text=True,
                capture_output=True,
                timeout=20,
            )
            print(result.stdout, end="")
            print(result.stderr, end="", file=sys.stderr)
            return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
