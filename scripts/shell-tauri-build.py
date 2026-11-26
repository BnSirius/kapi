"""Build/test the kapi desktop program (shell/tauri, roadmap 7.1/7.3) inside the isolation.

    /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust \
        /usr/bin/python3 -I -S scripts/shell-tauri-build.py [--release] [--test] [--clippy] [--fmt]

shell/ is mounted read-only and tauri-build writes gen/schemas next to the crate, so the crate is
copied (without vendor/) to a private tmpfs dir, vendor/ is symlinked and cargo runs there. The crate
depends on ../../crates/kapi-desktop, which inherits from the root workspace, so the private dir mirrors
the repo layout: <tmp>/shell/tauri (copy), <tmp>/crates, <tmp>/Cargo.toml and <tmp>/Cargo.lock
(symlinks to the repo). Output goes to <CARGO_TARGET_DIR>/shell-tauri
(host: target/agent/shell-tauri/{debug,release}/kapi-shell-tauri).
"""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

if os.environ.get("CARGO_HOME") != "/tmp/kapi-agent/cargo":
    raise SystemExit("Run via /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust")

CARGO = "/opt/kapi-rust/bin/cargo"
BIN = "kapi-shell-tauri"
ROOT = Path.cwd()
CRATE = ROOT / "shell" / "tauri"
COPY = ("Cargo.toml", "Cargo.lock", "build.rs", "src", ".cargo", "tauri.conf.json", "dist", "icons")
FLAGS = {"--release", "--test", "--clippy", "--fmt"}


def run(work, *args):
    print("+ cargo", *args, flush=True)
    if subprocess.run([CARGO, *args], cwd=work).returncode:
        raise SystemExit(f"cargo {args[0]} başarısız")


def main():
    unknown = [a for a in sys.argv[1:] if a not in FLAGS]
    if unknown:
        raise SystemExit(f"Bilinmeyen argüman: {unknown[0]} (izinli: {', '.join(sorted(FLAGS))})")
    flags = set(sys.argv[1:])
    if not (CRATE / "vendor").is_dir():
        raise SystemExit("shell/tauri/vendor yok")
    target = Path(os.environ["CARGO_TARGET_DIR"]) / "shell-tauri"
    os.environ["CARGO_TARGET_DIR"] = str(target)
    release = ["--release"] if "--release" in flags else []
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        work = Path(tmp) / "shell" / "tauri"
        work.mkdir(parents=True)
        for name in ("crates", "Cargo.toml", "Cargo.lock"):
            os.symlink(ROOT / name, Path(tmp) / name)
        for name in COPY:
            source = CRATE / name
            if source.is_dir():
                shutil.copytree(source, work / name)
            else:
                shutil.copy2(source, work / name)
        os.symlink(CRATE / "vendor", work / "vendor")
        if "--fmt" in flags:
            run(work, "fmt", "--check")
        if "--clippy" in flags:
            run(work, "clippy", "--all-targets", "--locked", "--offline", *release, "--", "-D", "warnings")
        if "--test" in flags:
            run(work, "test", "--locked", "--offline", *release)
        if release or not flags & {"--test", "--clippy", "--fmt"}:
            run(work, "build", "--locked", "--offline", *release)
    profile = "release" if release else "debug"
    binary = target / profile / BIN
    if binary.is_file():
        host = ROOT / "target" / "agent" / "shell-tauri" / profile / BIN
        print(f"Binary: {host}  ({binary.stat().st_size} bayt, {binary.stat().st_size / 1048576:.2f} MiB)")
    elif release or not flags & {"--test", "--clippy", "--fmt"}:
        # Only a build is expected to leave a binary; --fmt/--clippy/--test alone do not.
        raise SystemExit(f"Binary üretilmedi: {binary}")


if __name__ == "__main__":
    main()
