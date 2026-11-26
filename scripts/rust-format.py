"""Apply rustfmt to crates/. Host-side wrapper; rustfmt itself runs in the sandbox.

    /usr/bin/python3 -I -S scripts/rust-format.py

The sandbox mounts the workspace read-only, so `cargo fmt` cannot write. This
script runs `cargo fmt -- --emit stdout` inside `agent-safe-run.py --rust` and
writes the formatted text back to files under crates/ only. It never executes
repository code outside the sandbox.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def parse_emit(stdout, root):
    """Maps each file in `rustfmt --emit stdout` output to its formatted text.

    Headers are any absolute `*.rs` path (so a file outside `crates/`, e.g. reached through
    `#[path]`, is split off instead of being glued onto the previous file). A file reached
    through `mod` from several targets (`tests/common/mod.rs`) is printed once per target;
    the entries are identical, so the last one wins. Only files under `root/crates` are kept.
    """
    header = re.compile(r"^(/\S+\.rs):\n\n", re.MULTILINE)
    parts = header.split(stdout)
    crates = Path(root) / "crates"
    files = {}
    for path, body in zip(parts[1::2], parts[2::2], strict=True):
        if Path(path).is_relative_to(crates):
            # rustfmt separates files with one blank line; each file ends with one newline.
            files[path] = body.rstrip("\n") + "\n"
    return files


def main():
    result = subprocess.run(  # noqa: S603 — fixed interpreter and runner
        [
            "/usr/bin/python3", "-I", "-S", str(ROOT / "scripts/agent-safe-run.py"), "--rust",
            "/opt/kapi-rust/bin/cargo", "fmt", "--all", "--", "--emit", "stdout",
        ],
        cwd=ROOT, capture_output=True, text=True, check=False,
    )
    if result.returncode:
        sys.stderr.write(result.stderr)
        return result.returncode
    files = parse_emit(result.stdout, ROOT)
    changed = 0
    for path, text in files.items():
        target = Path(path)
        if target.read_text(encoding="utf-8") != text:
            target.write_text(text, encoding="utf-8")
            changed += 1
    print(f"{len(files)} dosya denetlendi, {changed} dosya yeniden biçimlendi")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
