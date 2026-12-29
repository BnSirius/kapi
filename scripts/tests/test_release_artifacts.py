"""Offline publication guards, including failure cases."""

import hashlib
import runpy
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
import packaging_checks as checks  # noqa: E402

verify = runpy.run_path(str(SCRIPTS / "release-artifacts.py"))["verify"]


class PublicationTests(unittest.TestCase):
    def test_aur_requires_one_digest(self):
        digest = "a" * 64
        checks.require_aur_digest(f"sha256sums=('{digest}')", "fixture")
        for bad in ("", "sha256sums=('SKIP')", "sha256sums=('abc')",
                    f"sha256sums=('{digest}')\nsha256sums+=('SKIP')"):
            with self.assertRaises(AssertionError):
                checks.require_aur_digest(bad, "fixture")

    def test_release_inputs(self):
        for bundles in (True, False):
            with self.subTest(bundles=bundles), tempfile.TemporaryDirectory() as tmp:
                self.check_directory(Path(tmp), bundles)

    def check_directory(self, root, bundles):
        groups = {
            "SHA256SUMS-desktop": ["x86_64-desktop.tar.gz"],
            "SHA256SUMS-bundles": ["amd64.deb", "x86_64.rpm", "x86_64.AppImage"],
        } if bundles else {"SHA256SUMS": ["x86_64-linux.tar.gz"]}
        for manifest, suffixes in groups.items():
            lines = []
            for suffix in suffixes:
                path = root / f"kapi-1.2.3-{suffix}"
                path.write_bytes(suffix.encode())
                lines.append(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n")
            (root / manifest).write_text("".join(lines))
        self.assertEqual(verify(root, "1.2.3", bundles), sorted(root.iterdir()))
        extra = root / ".unexpected"
        extra.touch()
        with self.assertRaises(ValueError):
            verify(root, "1.2.3", bundles)
        extra.unlink()
        path.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            verify(root, "1.2.3", bundles)
        path.write_bytes(suffix.encode())
        (root / manifest).write_text(lines[-1].replace(path.name, "../other"))
        with self.assertRaises(ValueError):
            verify(root, "1.2.3", bundles)


if __name__ == "__main__":
    unittest.main()
