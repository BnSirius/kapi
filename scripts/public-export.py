#!/usr/bin/env python3
"""Build a clean tree for the public repository from the tracked files of HEAD.

Usage:
    python3 -I -S scripts/public-export.py OUT_DIR

Only files committed in HEAD are exported (`git archive HEAD`); uncommitted or
untracked files in the working tree never enter the output. The public READMEs, SECURITY.md and CONTRIBUTING.md come from `public/` in the private repository
and are placed at the root; `public/screenshots/` (optional) is copied to
`docs/screenshots/`.
The export fails (non-zero exit, output removed) if a link is broken, an
excluded path is present, or the secret scan finds a match.
"""

import argparse
import io
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from urllib.parse import unquote

# --- Exclude list (paths relative to the repository root) -------------------
# A path is excluded when it equals an entry or lies below it.
EXCLUDE = (
    "AGENTS.md",  # internal agent rules
    "CLAUDE.md",  # internal agent rules
    ".claude",  # local agent settings
    "audit",  # internal audit reports and evidence
    "tauri.json",  # local scratch file
    "README.md",  # replaced by the public README (public/README.md)
    "public",  # README sources; copied to the root, the directory itself is not exported
    # Internal research note about another product's feature history; not user documentation.
    "app/WRAPPED-CIKARIMLAR.md",
)
# Under docs/ only these files are kept; everything else there is excluded.
DOCS_KEEP = frozenset(
    (
        "docs/DOCKER.md",
        "docs/API-SOZLESMESI.md",
        "docs/SENKRON-KULLANIM.md",
    )
)
# Required public root files (private path -> path in the output): READMEs, SECURITY, CONTRIBUTING.
README_SOURCES = (
    ("public/README.md", "README.md"),
    ("public/README.tr.md", "README.tr.md"),
    ("public/SECURITY.md", "SECURITY.md"),
    ("public/CONTRIBUTING.md", "CONTRIBUTING.md"),
)
# Optional screenshots directory (private path -> output directory).
SCREENSHOTS_SOURCE = ("public/screenshots", "docs/screenshots")

# --- Secret scan -------------------------------------------------------------
SECRET_PATTERNS = (
    re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY"),
    re.compile(r"ghp_[A-Za-z0-9]{20,}"),
    re.compile(r"github_pat_[A-Za-z0-9_]{20,}"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"xox[bp]-[A-Za-z0-9-]{10,}"),
)
# Deliberately synthetic matches: (relative path, matched text prefix). Empty unless a fixture needs it.
SECRET_ALLOWLIST = ()

FENCE = re.compile(r"^\s{0,3}(```+|~~~+)")
INLINE_CODE = re.compile(r"`[^`\n]*`")
INLINE_LINK = re.compile(r"!?\[[^\]\n]*\]\(([^)\n]*)\)")
REF_LINK = re.compile(r"^\s{0,3}\[[^\]\n]+\]:\s*(\S+)", re.MULTILINE)
SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


def is_excluded(rel):
    rel = rel.strip("/")
    if rel in EXCLUDE or any(rel.startswith(e + "/") for e in EXCLUDE):
        return True
    return rel.startswith("docs/") and rel not in DOCS_KEEP


def copy_tree(src, out):
    """Copy src to out without excluded paths; return the sorted list of copied files."""
    copied = []
    for root, dirs, files in os.walk(src):
        rel_root = Path(root).relative_to(src).as_posix()
        rel_root = "" if rel_root == "." else rel_root
        dirs[:] = [d for d in dirs if not is_excluded(f"{rel_root}/{d}".lstrip("/"))]
        for name in files:
            rel = f"{rel_root}/{name}".lstrip("/")
            if is_excluded(rel):
                continue
            dest = out / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            source = Path(root) / name
            if source.is_symlink():
                os.symlink(os.readlink(source), dest)
            else:
                shutil.copy2(source, dest)
            copied.append(rel)
    return sorted(copied)


def place_readmes(src, out):
    for source, dest in README_SOURCES:
        path = src / source
        if not path.is_file():
            raise ExportError(f"Public kaynak dosya yok: {source} (HEAD'e eklenmiş olmalı)")
        shutil.copy2(path, out / dest)
    placed = [d for _s, d in README_SOURCES]
    shots, shots_dest = src / SCREENSHOTS_SOURCE[0], SCREENSHOTS_SOURCE[1]
    if shots.is_dir() and not shots.is_symlink():
        for root, _dirs, names in os.walk(shots):
            for name in names:
                source = Path(root) / name
                if source.is_symlink():
                    continue
                rel = f"{shots_dest}/{source.relative_to(shots).as_posix()}"
                (out / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, out / rel)
                placed.append(rel)
    return placed


class ExportError(Exception):
    pass


def link_targets(text):
    """Yield link destinations of a Markdown text, ignoring code blocks and code spans."""
    lines, fence = [], None
    for line in text.splitlines():
        match = FENCE.match(line)
        if match:
            marker = match.group(1)[0]
            if fence is None:
                fence = marker
            elif fence == marker:
                fence = None
            continue
        if fence is None:
            lines.append(INLINE_CODE.sub("", line))
    body = "\n".join(lines)
    for match in INLINE_LINK.finditer(body):
        target = match.group(1).strip()
        if target.startswith("<") and ">" in target:
            target = target[1 : target.index(">")]
        else:
            target = target.split(" ")[0]
        yield target
    for match in REF_LINK.finditer(body):
        yield match.group(1).strip("<>")


def broken_links(out):
    broken = []
    for path in sorted(out.rglob("*.md")):
        if path.is_symlink():
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for target in link_targets(text):
            if not target or target.startswith("#") or SCHEME.match(target) or target.startswith("//"):
                continue
            target = unquote(re.split(r"[#?]", target, maxsplit=1)[0])
            if not target:
                continue
            base = out if target.startswith("/") else path.parent
            resolved = (base / target.lstrip("/")).resolve()
            if not resolved.is_relative_to(out.resolve()) or not resolved.exists():
                broken.append(f"{path.relative_to(out).as_posix()}: {target}")
    return broken


def leftover_excluded(out):
    found = []
    for root, dirs, files in os.walk(out):
        rel_root = Path(root).relative_to(out).as_posix()
        rel_root = "" if rel_root == "." else rel_root
        for name in dirs + files:
            rel = f"{rel_root}/{name}".lstrip("/")
            # Root public files and the screenshots copy are intended, not leftovers.
            if rel in {d for _s, d in README_SOURCES} or rel == SCREENSHOTS_SOURCE[1] or rel.startswith(SCREENSHOTS_SOURCE[1] + "/") or rel == "docs":
                continue
            if is_excluded(rel):
                found.append(rel)
    return found


def secret_hits(out):
    hits = []
    for root, _dirs, files in os.walk(out):
        for name in files:
            path = Path(root) / name
            if path.is_symlink():
                continue
            data = path.read_bytes()
            if b"\0" in data[:8192]:
                continue
            text = data.decode("utf-8", errors="replace")
            rel = path.relative_to(out).as_posix()
            for pattern in SECRET_PATTERNS:
                for match in pattern.finditer(text):
                    if any(rel == a and match.group(0).startswith(p) for a, p in SECRET_ALLOWLIST):
                        continue
                    hits.append(f"{rel}: {pattern.pattern}")
    return hits


def verify(out):
    problems = []
    problems += [f"kırık bağlantı: {item}" for item in broken_links(out)]
    problems += [f"hariç tutulan yol çıktıda: {item}" for item in leftover_excluded(out)]
    problems += [f"sır kalıbı: {item}" for item in secret_hits(out)]
    return problems


def build_from_directory(src, out):
    """Build the public tree at `out` from the directory `src`; return the file list."""
    out.mkdir(parents=True, exist_ok=True)
    try:
        files = copy_tree(src, out)
        placed = place_readmes(src, out)
        files = sorted(set(files) | set(placed))
        problems = verify(out)
        if problems:
            raise ExportError("\n".join(problems))
    except Exception:
        for child in out.iterdir():
            shutil.rmtree(child) if child.is_dir() and not child.is_symlink() else child.unlink()
        raise
    return files


def extract_head(repo, dest):
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", "HEAD"],
        check=True,
        capture_output=True,
    ).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(dest, filter="data")


def export(repo, out):
    out = Path(out).resolve()
    if out.exists() and (not out.is_dir() or any(out.iterdir())):
        raise ExportError(f"Çıktı dizini boş değil: {out}")
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / "src"
        src.mkdir()
        extract_head(repo, src)
        return build_from_directory(src, out)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("out_dir", help="boş (ya da var olmayan) çıktı dizini")
    parser.add_argument(
        "--repo",
        default=str(Path(__file__).resolve().parent.parent),
        help="git deposu (varsayılan: bu betiğin deposu)",
    )
    args = parser.parse_args(argv)
    try:
        files = export(Path(args.repo), args.out_dir)
    except ExportError as error:
        print(f"Dışa aktarma başarısız:\n{error}", file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as error:
        print(f"git hatası: {error.stderr.decode(errors='replace')}", file=sys.stderr)
        return 1
    print(f"{len(files)} dosya yazıldı: {args.out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
