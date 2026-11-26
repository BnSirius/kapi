"""public-export.py on a synthetic temporary git repository (no real repository, no network)."""

import importlib.util
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "public-export.py"
GIT_ENV = {
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.invalid",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.invalid",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_CONFIG_SYSTEM": "/dev/null",
    "PATH": "/usr/bin:/bin",
}


def _module():
    spec = importlib.util.spec_from_file_location("public_export", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BASE = {
    "AGENTS.md": "internal\n",
    "CLAUDE.md": "internal\n",
    ".claude/settings.json": "{}\n",
    "audit/r/REPORT.md": "audit\n",
    "tauri.json": "{}\n",
    "README.md": "private readme, see [x](docs/KARARLAR.md)\n",
    "public/README.md": "# public\n\n[tr](README.tr.md) [doc](docs/DOCKER.md)\n",
    "public/README.tr.md": "# genel\n\n[en](README.md)\n",
    "public/SECURITY.md": "# security\n\n[readme](README.md)\n",
    "public/CONTRIBUTING.md": "# contributing\n\n[sec](SECURITY.md)\n",
    "docs/DOCKER.md": "docker, see [api](API-SOZLESMESI.md#a) and `[code](nope.md)`\n",
    "docs/API-SOZLESMESI.md": "api [web](https://example.com/x) [top](#a)\n",
    "docs/SENKRON-KULLANIM.md": "sync\n",
    "docs/KARARLAR.md": "internal decisions\n",
    "docs/YOL-HARITASI.md": "internal plan\n",
    "crates/a/src/lib.rs": "fn main() {}\n",
}


def _repo(tmp_path, files=None, commit=True):
    repo = tmp_path / "repo"
    repo.mkdir()
    for name, content in (files or BASE).items():
        path = repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    run = lambda *a: subprocess.run(["git", "-C", str(repo), *a], check=True, env=GIT_ENV, capture_output=True)
    run("init", "-q")
    if commit:
        run("add", "-A")
        run("commit", "-q", "-m", "x")
    return repo


def _tracked(out):
    return {p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_file()}


def test_excluded_paths_and_readme_placement(tmp_path):
    repo = _repo(tmp_path)
    out = tmp_path / "out"
    assert _module().main(["--repo", str(repo), str(out)]) == 0
    assert _tracked(out) == {
        "README.md",
        "README.tr.md",
        "SECURITY.md",
        "CONTRIBUTING.md",
        "docs/DOCKER.md",
        "docs/API-SOZLESMESI.md",
        "docs/SENKRON-KULLANIM.md",
        "crates/a/src/lib.rs",
    }
    assert (out / "README.md").read_text().startswith("# public")
    assert not (out / "public").exists()
    assert (out / "SECURITY.md").read_text().startswith("# security")
    assert not (out / "docs/screenshots").exists()


def test_screenshots_copied_when_present(tmp_path):
    files = dict(BASE)
    files["public/screenshots/a.png"] = "png\n"
    files["public/screenshots/sub/b.png"] = "png2\n"
    files["public/README.md"] = "# public\n\n![a](docs/screenshots/a.png)\n"
    repo = _repo(tmp_path, files)
    out = tmp_path / "out"
    assert _module().main(["--repo", str(repo), str(out)]) == 0
    assert (out / "docs/screenshots/a.png").read_text() == "png\n"
    assert (out / "docs/screenshots/sub/b.png").exists()
    assert not (out / "public").exists()


def test_uncommitted_and_untracked_files_never_enter(tmp_path):
    repo = _repo(tmp_path)
    (repo / "crates/a/src/lib.rs").write_text("changed\n")
    (repo / "untracked.txt").write_text("x\n")
    out = tmp_path / "out"
    assert _module().main(["--repo", str(repo), str(out)]) == 0
    assert "untracked.txt" not in _tracked(out)
    assert (out / "crates/a/src/lib.rs").read_text() == "fn main() {}\n"


def test_broken_link_is_rejected_and_output_removed(tmp_path, capsys):
    files = dict(BASE)
    files["docs/SENKRON-KULLANIM.md"] = "see [gone](KARARLAR.md)\n"
    repo = _repo(tmp_path, files)
    out = tmp_path / "out"
    assert _module().main(["--repo", str(repo), str(out)]) == 1
    assert "docs/SENKRON-KULLANIM.md: KARARLAR.md" in capsys.readouterr().err
    assert not any(out.iterdir())


def test_non_empty_output_dir_is_rejected(tmp_path):
    repo = _repo(tmp_path)
    out = tmp_path / "out"
    out.mkdir()
    (out / "keep.txt").write_text("x")
    assert _module().main(["--repo", str(repo), str(out)]) == 1
    assert (out / "keep.txt").exists()


def test_secret_pattern_is_rejected(tmp_path, capsys):
    files = dict(BASE)
    files["crates/a/src/lib.rs"] = 'const K: &str = "AKIA' + "A" * 16 + '";\n'
    repo = _repo(tmp_path, files)
    assert _module().main(["--repo", str(repo), str(tmp_path / "out")]) == 1
    assert "crates/a/src/lib.rs" in capsys.readouterr().err


def test_missing_public_readme_is_rejected(tmp_path):
    files = {k: v for k, v in BASE.items() if k != "public/README.tr.md"}
    repo = _repo(tmp_path, files)
    assert _module().main(["--repo", str(repo), str(tmp_path / "out")]) == 1


@pytest.mark.parametrize("missing", ["public/SECURITY.md", "public/CONTRIBUTING.md"])
def test_missing_security_or_contributing_is_rejected(tmp_path, missing):
    files = {k: v for k, v in BASE.items() if k != missing}
    repo = _repo(tmp_path, files)
    out = tmp_path / "out"
    assert _module().main(["--repo", str(repo), str(out)]) == 1
    assert not any(out.iterdir())


@pytest.mark.parametrize(
    "path,excluded",
    [
        ("docs/DOCKER.md", False),
        ("docs/KARARLAR.md", True),
        ("audit/x/y.json", True),
        (".claude/a", True),
        ("app/WRAPPED-CIKARIMLAR.md", True),
        ("app/README.md", False),
        ("crates/audit/src/lib.rs", False),
    ],
)
def test_exclusion_rules(path, excluded):
    assert _module().is_excluded(path) is excluded
