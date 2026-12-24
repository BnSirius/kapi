"""Isolated stdlib unittest suite for scripts/install-local.sh.

Runs with zero external dependencies:
    /usr/bin/python3 -I -S scripts/agent-safe-run.py \
        /usr/bin/python3 -I -S scripts/tests/test_install_local.py -v
    (or: /usr/bin/python3 -I -S scripts/agent-safe-run.py \
        /usr/bin/python3 -S -m unittest -v scripts/tests/test_install_local.py)
"""

import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "install-local.sh"
DESKTOP_TEMPLATE = ROOT / "packaging" / "xdg" / "kapi.desktop"
ICON_FILE = ROOT / "packaging" / "icons" / "kapi.svg"


def write_executable(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    path.chmod(0o755)


def make_fake_repo(base_dir):
    repo = base_dir / "repo"
    (repo / "packaging" / "xdg").mkdir(parents=True)
    (repo / "packaging" / "icons").mkdir(parents=True)
    (repo / "packaging" / "xdg" / "kapi.desktop").write_bytes(DESKTOP_TEMPLATE.read_bytes())
    (repo / "packaging" / "icons" / "kapi.svg").write_bytes(ICON_FILE.read_bytes())
    write_executable(repo / "target" / "release" / "kapi", b"#!/bin/sh\necho fake-kapi\n")
    write_executable(
        repo / "shell" / "tauri" / "target" / "release" / "kapi-app",
        b"#!/bin/sh\necho fake-kapi-app\n",
    )
    return repo


class TestInstallLocal(unittest.TestCase):
    def run_script(self, args, cwd=None, env=None):
        run_env = os.environ.copy()
        if env:
            run_env.update(env)
        return subprocess.run(
            [str(SCRIPT), *args],
            cwd=cwd,
            env=run_env,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_bash_syntax_and_executable_mode(self):
        result = subprocess.run(
            ["bash", "-n", str(SCRIPT)],
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, msg=result.stderr)
        mode = stat.S_IMODE(SCRIPT.stat().st_mode)
        self.assertEqual(mode & 0o755, 0o755)

    def test_help_and_unknown_flag(self):
        for flag in ("--help", "-h"):
            with self.subTest(flag=flag):
                res = self.run_script([flag])
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                self.assertIn("Kullanım:", res.stdout)
                self.assertIn("--server-only", res.stdout)

        bad = self.run_script(["--nope"])
        self.assertEqual(bad.returncode, 2)
        self.assertIn("--nope", bad.stderr)
        self.assertIn("Bilinmeyen bayrak", bad.stderr)

        missing_val = self.run_script(["--prefix"])
        self.assertEqual(missing_val.returncode, 2)
        self.assertIn("--prefix", missing_val.stderr)

    def test_dry_run_writes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            other_cwd = base / "cwd"
            other_cwd.mkdir()

            desktop_prefix = base / "desktop-prefix"
            res_desktop = self.run_script(
                ["--dry-run", "--prefix", str(desktop_prefix)],
                cwd=other_cwd,
            )
            self.assertEqual(res_desktop.returncode, 0, msg=res_desktop.stderr)
            self.assertIn("[dry-run]", res_desktop.stdout)
            self.assertIn("bin/kapi-app", res_desktop.stdout)
            self.assertIn("kapi.desktop", res_desktop.stdout)
            self.assertFalse(desktop_prefix.exists())

            server_prefix = base / "server-prefix"
            res_server = self.run_script(
                ["--server-only", "--dry-run", "--skip-build", "--prefix", str(server_prefix)],
                cwd=other_cwd,
            )
            self.assertEqual(res_server.returncode, 0, msg=res_server.stderr)
            self.assertIn("[dry-run]", res_server.stdout)
            self.assertIn("bin/kapi", res_server.stdout)
            self.assertNotIn("bin/kapi-app", res_server.stdout)
            self.assertNotIn("kapi.desktop", res_server.stdout)
            self.assertFalse(server_prefix.exists())

    def test_desktop_install_skip_build_and_special_prefix(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            other_cwd = base / "cwd"
            other_cwd.mkdir()

            cases = [
                ("plain", base / "prefix-plain", ["--repo-dir", str(repo)]),
                ("special", base / "p|a&b c\\d", []),
            ]
            for label, prefix, extra_args in cases:
                with self.subTest(case=label):
                    env = {"KAPI_REPO_DIR": str(repo)} if not extra_args else None
                    res = self.run_script(
                        ["--skip-build", "--prefix", str(prefix), *extra_args],
                        cwd=other_cwd,
                        env=env,
                    )
                    self.assertEqual(res.returncode, 0, msg=res.stderr)

                    kapi_dst = prefix / "bin" / "kapi"
                    app_dst = prefix / "bin" / "kapi-app"
                    icon_dst = prefix / "share" / "icons" / "hicolor" / "scalable" / "apps" / "kapi.svg"
                    desktop_dst = prefix / "share" / "applications" / "kapi.desktop"

                    self.assertTrue(kapi_dst.is_file())
                    self.assertEqual(stat.S_IMODE(kapi_dst.stat().st_mode), 0o755)
                    self.assertEqual(kapi_dst.read_bytes(), (repo / "target" / "release" / "kapi").read_bytes())

                    self.assertTrue(app_dst.is_file())
                    self.assertEqual(stat.S_IMODE(app_dst.stat().st_mode), 0o755)
                    self.assertEqual(
                        app_dst.read_bytes(),
                        (repo / "shell" / "tauri" / "target" / "release" / "kapi-app").read_bytes(),
                    )

                    self.assertTrue(icon_dst.is_file())
                    self.assertEqual(stat.S_IMODE(icon_dst.stat().st_mode), 0o644)
                    self.assertEqual(icon_dst.read_bytes(), ICON_FILE.read_bytes())

                    self.assertTrue(desktop_dst.is_file())
                    self.assertEqual(stat.S_IMODE(desktop_dst.stat().st_mode), 0o644)
                    lines = desktop_dst.read_text(encoding="utf-8").splitlines()
                    if label == "plain":
                        self.assertIn(f"Exec={kapi_dst}", lines)
                    else:
                        escaped = str(kapi_dst).replace("\\", "\\\\\\\\")
                        self.assertIn(f'Exec="{escaped}"', lines)
                    self.assertNotIn("Exec=kapi", lines)
                    self.assertIn("Icon=kapi", lines)
                    self.assertIn("StartupWMClass=kapi-app", lines)

    def test_server_only_install_skip_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            prefix = base / "server"

            res = self.run_script(
                ["--server-only", "--skip-build", "--repo-dir", str(repo), "--prefix", str(prefix)]
            )
            self.assertEqual(res.returncode, 0, msg=res.stderr)

            kapi_dst = prefix / "bin" / "kapi"
            self.assertTrue(kapi_dst.is_file())
            self.assertEqual(stat.S_IMODE(kapi_dst.stat().st_mode), 0o755)
            self.assertEqual(kapi_dst.read_bytes(), (repo / "target" / "release" / "kapi").read_bytes())

            self.assertFalse((prefix / "bin" / "kapi-app").exists())
            self.assertFalse((prefix / "share" / "applications" / "kapi.desktop").exists())
            self.assertFalse((prefix / "share" / "icons" / "hicolor" / "scalable" / "apps" / "kapi.svg").exists())

    def test_desktop_build_requires_non_empty_vendor(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            prefix = base / "prefix"

            # Absent vendor directory
            res_missing = self.run_script(["--repo-dir", str(repo), "--prefix", str(prefix)])
            self.assertEqual(res_missing.returncode, 1)
            self.assertIn("cargo --config net.offline=false vendor --locked vendor", res_missing.stderr)

            # Empty vendor directory
            (repo / "shell" / "tauri" / "vendor").mkdir(parents=True)
            res_empty = self.run_script(["--repo-dir", str(repo), "--prefix", str(prefix)])
            self.assertEqual(res_empty.returncode, 1)
            self.assertIn("cargo --config net.offline=false vendor --locked vendor", res_empty.stderr)

    def test_skip_build_missing_binary_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            (repo / "shell" / "tauri" / "target" / "release" / "kapi-app").unlink()
            prefix = base / "prefix"

            res = self.run_script(["--skip-build", "--repo-dir", str(repo), "--prefix", str(prefix)])
            self.assertEqual(res.returncode, 1)
            self.assertIn("kapi-app", res.stderr)
            self.assertFalse((prefix / "bin" / "kapi").exists())

    def test_flag_as_prefix_value_and_protected_data_dir_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            res_flag = self.run_script(["--prefix", "--dry-run"])
            self.assertEqual(res_flag.returncode, 2)

            res_repo_flag = self.run_script(["--repo-dir", "--dry-run"])
            self.assertEqual(res_repo_flag.returncode, 2)

            fake_home = base / "home"
            vault_dir = fake_home / ".local" / "share" / "kapi"
            res_vault = self.run_script(
                ["--dry-run", "--prefix", str(vault_dir)],
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_vault.returncode, 2)

            # Dotdot traversal into protected vault and config dirs.
            dotdot_vault = fake_home / ".local" / "share" / "other" / ".." / "kapi"
            res_dotdot_vault = self.run_script(
                ["--dry-run", "--prefix", str(dotdot_vault)],
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_dotdot_vault.returncode, 2)

            dotdot_config = fake_home / ".config" / "other" / ".." / "kapi" / "sub"
            res_dotdot_config = self.run_script(
                ["--dry-run", "--prefix", str(dotdot_config)],
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_dotdot_config.returncode, 2)

            # Symlink pointing into protected vault dir.
            vault_dir.mkdir(parents=True)
            link_to_vault = base / "vault-link"
            link_to_vault.symlink_to(vault_dir)
            res_symlink = self.run_script(
                ["--dry-run", "--prefix", str(link_to_vault)],
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_symlink.returncode, 2)

            res_symlink_sub = self.run_script(
                ["--dry-run", "--prefix", str(link_to_vault / "nested")],
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_symlink_sub.returncode, 2)

            # Relative path resolving to protected vault dir.
            rel_parent = fake_home / ".local" / "share"
            res_relative = self.run_script(
                ["--dry-run", "--prefix", "./kapi"],
                cwd=rel_parent,
                env={"HOME": str(fake_home)},
            )
            self.assertEqual(res_relative.returncode, 2)

    def test_broken_desktop_template_leaves_no_partial_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            (repo / "packaging" / "xdg" / "kapi.desktop").write_text(
                "[Desktop Entry]\nType=Application\nName=kapi\nExec=other\n",
                encoding="utf-8",
            )
            prefix = base / "prefix"

            res = self.run_script(["--skip-build", "--repo-dir", str(repo), "--prefix", str(prefix)])
            self.assertEqual(res.returncode, 1)
            self.assertIn("Exec=kapi", res.stderr)
            self.assertFalse(prefix.exists())
            self.assertFalse((prefix / "bin" / "kapi").exists())
            self.assertFalse((prefix / "bin" / "kapi-app").exists())

    def test_install_failure_rolls_back_newly_created_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo = make_fake_repo(base)
            prefix = base / "prefix"
            blocker = prefix / "share" / "applications"
            blocker.parent.mkdir(parents=True)
            blocker.write_text("not a directory\n", encoding="utf-8")

            res = self.run_script(["--skip-build", "--repo-dir", str(repo), "--prefix", str(prefix)])
            self.assertEqual(res.returncode, 1)
            self.assertFalse((prefix / "bin" / "kapi").exists())
            self.assertFalse((prefix / "bin" / "kapi-app").exists())
            self.assertFalse((prefix / "share" / "icons" / "hicolor" / "scalable" / "apps" / "kapi.svg").exists())
            self.assertTrue(blocker.is_file())


if __name__ == "__main__":
    unittest.main()
