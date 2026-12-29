"""Verify exact release inputs independently of paths supplied by checksum files."""

import argparse
import hashlib
import re
import shutil
from pathlib import Path


def verify(directory: Path, version: str, bundles: bool) -> list[Path]:
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+[-+.0-9A-Za-z]*", version):
        raise ValueError("invalid version")
    base = f"kapi-{version}-"
    groups = {
        "SHA256SUMS-desktop": ["x86_64-desktop.tar.gz"],
        "SHA256SUMS-bundles": ["amd64.deb", "x86_64.rpm", "x86_64.AppImage"],
    } if bundles else {"SHA256SUMS": ["x86_64-linux.tar.gz"]}
    names = set(groups) | {base + suffix for group in groups.values() for suffix in group}
    files = sorted(directory.iterdir())
    if directory.is_symlink() or {p.name for p in files} != names or any(
        p.is_symlink() or not p.is_file() for p in files
    ):
        raise ValueError(f"unexpected artifact set in {directory}")
    for manifest, suffixes in groups.items():
        expected = b""
        for suffix in suffixes:
            name = base + suffix
            with (directory / name).open("rb") as stream:
                digest = hashlib.sha256()
                for block in iter(lambda: stream.read(1024 * 1024), b""):
                    digest.update(block)
            expected += f"{digest.hexdigest()}  {name}\n".encode()
        with (directory / manifest).open("rb") as stream:
            if stream.read(len(expected) + 1) != expected:
                raise ValueError(f"invalid checksums in {manifest}")
    return files


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("--bundles", action="store_true")
    args = parser.parse_args()
    if args.bundles:
        for artifact in verify(Path("bundles"), args.version, True):
            shutil.copyfile(artifact, Path("dist") / artifact.name)
    else:
        verify(Path("dist"), args.version, False)
