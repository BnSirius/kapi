"""F08 regressions: all outside sources are synthetic, inside the outer sandbox."""

import importlib.util
import json
import os
import subprocess
from contextlib import ExitStack
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
RUNNER = ROOT / "scripts/agent-safe-run.py"


@pytest.fixture
def launcher():
    spec = importlib.util.spec_from_file_location("agent_safe_run", RUNNER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture
def repository(tmp_path):
    repo = tmp_path / "repository"
    (repo / "scripts").mkdir(parents=True)
    runner = repo / "scripts/agent-safe-run.py"
    runner.write_bytes(RUNNER.read_bytes())
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "canary.txt").write_text("synthetic-outside")
    return repo, runner, outside


def child(repository, code, *, before_exec=""):
    repo, runner, _ = repository
    # Optional deterministic swap at the exact pin-to-exec boundary. It changes
    # only a disposable fake repo, not the trusted production launcher.
    harness = f"""
import os, runpy, sys
real_execve = os.execve
def execve(binary, args, env):
    {before_exec or "pass"}
    real_execve(binary, args, env)
os.execve = execve
sys.argv = [{str(runner)!r}, '/usr/bin/python3', '-I', '-S', '-c', {code!r}]
runpy.run_path({str(runner)!r}, run_name='__main__')
"""
    return subprocess.run(  # noqa: S603 — trusted runner; synthetic fixture paths only
        ["/usr/bin/python3", "-I", "-S", "-c", harness],
        cwd=repo,
        env={"PATH": "/usr/bin:/bin"},
        text=True,
        capture_output=True,
        timeout=20,
    )


@pytest.mark.parametrize(
    "entry",
    [
        "panel",
        "app",
        "scripts",
        "docs",
        "audit",
        "assets",
        "examples",
        "shell",
        ".venv",
        "README.md",
        "AGENTS.md",
        "CLAUDE.md",
        ".editorconfig",
        ".gitignore",
    ],
)
def test_every_allowlisted_entry_rejects_symlinks(tmp_path, launcher, monkeypatch, entry):
    repo = tmp_path / "repo"
    repo.mkdir()
    (repo / entry).symlink_to(tmp_path / "absent-synthetic-target")
    monkeypatch.setattr(launcher, "ROOT", repo)
    with ExitStack() as stack, pytest.raises(ValueError, match="sembolik bağ"):
        launcher.pin_sources(stack)


@pytest.mark.parametrize("entry", ["docs", "examples", ".editorconfig"])
@pytest.mark.parametrize("target", ["outside", "missing", "inside", "loop"])
def test_top_level_aliases_reject_before_child_starts(repository, entry, target):
    repo, _, outside = repository
    (repo / "src").mkdir()
    (repo / "src/normal.txt").write_text("synthetic-permitted")
    alias = repo / entry
    is_dir = entry != ".editorconfig"
    destinations = {
        "outside": outside if is_dir else outside / "canary.txt",
        "missing": outside / "missing",
        "inside": repo / "src" if is_dir else repo / "src/normal.txt",
        "loop": alias,
    }
    alias.symlink_to(destinations[target])
    result = child(repository, "print('CHILD_STARTED')")
    assert result.returncode == 78, result.stderr
    assert "sembolik bağ" in result.stderr
    assert "CHILD_STARTED" not in result.stdout


@pytest.mark.parametrize("entry", ["docs", "examples", ".editorconfig"])
def test_path_swap_after_pinning_mounts_original_object(repository, entry):
    repo, _, outside = repository
    source = repo / entry
    if entry != ".editorconfig":
        source.mkdir()
        (source / "normal.txt").write_text("synthetic-permitted")
        target = source / "normal.txt"
        replacement = outside
    else:
        source.write_text("synthetic-permitted")
        target = source
        replacement = outside / "canary.txt"
    moved = repo / "unlisted-original"
    swap = (
        f"os.rename({str(source)!r}, {str(moved)!r}); "
        f"os.symlink({str(replacement)!r}, {str(source)!r})"
    )
    result = child(
        repository,
        f"from pathlib import Path; print(Path({str(target)!r}).read_text())",
        before_exec=swap,
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "synthetic-permitted"
    assert "synthetic-outside" not in result.stdout


@pytest.mark.parametrize("entry", ["docs", "examples"])
def test_regular_sources_readonly_nested_alias_hidden_and_bind_fds_closed(repository, entry):
    repo, _, outside = repository
    docs = repo / entry
    docs.mkdir()
    (docs / "normal.txt").write_text("synthetic-permitted")
    (docs / "link.txt").symlink_to(outside / "canary.txt")
    code = f"""
import json, os
from pathlib import Path
p = Path({str(docs)!r})
assert (p / 'normal.txt').read_text() == 'synthetic-permitted'
assert not (p / 'link.txt').exists()
try:
    (p / 'normal.txt').write_text('changed')
except OSError:
    pass
else:
    raise AssertionError('source mount writable')
# Bound host directory descriptors must not survive into the child, where
# openat(fd, '..') could otherwise reopen the outside parent.
for number in range(3, 64):
    try:
        os.fstat(number)
    except OSError:
        pass
    else:
        raise AssertionError('setup descriptor leaked')
print(json.dumps({{'normal': True, 'outside': False, 'readonly': True, 'fds_closed': True}}))
"""
    result = child(repository, code)
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {
        "normal": True,
        "outside": False,
        "readonly": True,
        "fds_closed": True,
    }


@pytest.mark.parametrize("entry", ["docs", "examples", ".editorconfig"])
def test_wrong_type_and_fifo_reject_without_child_start(repository, entry):
    repo, _, _ = repository
    if entry != ".editorconfig":
        (repo / entry).write_text("not-a-directory")
    else:
        os.mkfifo(repo / entry)
    result = child(repository, "print('CHILD_STARTED')")
    assert result.returncode == 78, result.stderr
    assert "CHILD_STARTED" not in result.stdout


def test_examples_is_optional_and_nested_dir_alias_cannot_escape(repository):
    repo, _, outside = repository
    # Absent examples/ is skipped: the child still starts and sees no such directory.
    result = child(repository, f"import os; print(os.path.exists({str(repo / 'examples')!r}))")
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "False"
    # A directory alias nested inside examples/ resolves to nothing in the sandbox.
    site = repo / "examples/site"
    site.mkdir(parents=True)
    (site / "kart.js").write_text("synthetic-permitted")
    (repo / "examples/escape").symlink_to(outside, target_is_directory=True)
    code = f"""
import os
from pathlib import Path
base = Path({str(repo / "examples")!r})
assert (base / 'site/kart.js').read_text() == 'synthetic-permitted'
assert not (base / 'escape').exists() and not (base / 'escape/canary.txt').exists()
try:
    (base / 'site/new.txt').write_text('x')
except OSError:
    print('READONLY')
"""
    result = child(repository, code)
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "READONLY"
