"""shell-measure.py on a fake shell (no real windows, no network): timing, tree PSS, cleanup, sizes."""

import importlib.util
import json
import os
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "shell-measure.py"
spec = importlib.util.spec_from_file_location("shell_measure", SCRIPT)
sm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sm)

FAKE = textwrap.dedent(
    """
    import os, subprocess, sys, time
    mode = sys.argv[1]
    pidfile = sys.argv[2]
    child = subprocess.Popen([sys.executable, "-c",
        "import time; b = bytearray(40*1024*1024); b[::4096] = b'x' * len(b[::4096]); time.sleep(60)"])
    ballast = bytearray(20 * 1024 * 1024)
    ballast[::4096] = b"x" * len(ballast[::4096])
    open(pidfile, "w").write(f"{os.getpid()} {child.pid}")
    time.sleep(0.3)
    if mode == "ok":
        print("kapi-shell: ready", flush=True)
    elif mode == "exit":
        sys.exit(3)
    time.sleep(60)
    """
)


@pytest.fixture
def fake(tmp_path):
    script = tmp_path / "fake_shell.py"
    script.write_text(FAKE)
    pidfile = tmp_path / "pids"

    def command(mode):
        return [sys.executable, str(script), mode, str(pidfile)]

    command.pidfile = pidfile
    return command


def _alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    try:  # zombies do not count
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


def _pids(fake):
    return [int(p) for p in fake.pidfile.read_text().split()]


def test_run_measures_startup_and_tree_pss_and_cleans_up(fake):
    run = sm.run_once(fake("ok"), ready_timeout=20, loaded_seconds=0.2, idle_seconds=0.4)
    assert run["ok"], run
    assert run["startup_ms"] >= 250  # fake sleeps 0.3 s before ready
    assert run["processes"] >= 2  # shell + its child
    # child holds ~40 MiB and parent ~20 MiB of touched memory; the sum must include both
    assert run["loaded_mib"] > 55
    assert run["idle_mib"] > 55
    assert not any(_alive(pid) for pid in _pids(fake))


def test_process_exit_before_ready_fails_fast(fake):
    run = sm.run_once(fake("exit"), ready_timeout=20, loaded_seconds=0, idle_seconds=0)
    assert not run["ok"]
    assert "before ready" in run["error"]
    assert not any(_alive(pid) for pid in _pids(fake))


def test_timeout_path_kills_group(fake):
    run = sm.run_once(fake("silent"), ready_timeout=1.0, loaded_seconds=0, idle_seconds=0)
    assert not run["ok"]
    assert "timeout" in run["error"]
    assert not any(_alive(pid) for pid in _pids(fake))


def test_spawn_failure_is_reported():
    run = sm.run_once(["/nonexistent/kapi-shell"], 1, 0, 0)
    assert not run["ok"] and "spawn failed" in run["error"]


def test_process_tree_only_contains_own_descendants(fake):
    proc = subprocess.Popen(fake("silent"), start_new_session=True, stdout=subprocess.PIPE)
    try:
        import time

        time.sleep(0.8)
        pids = sm.process_tree(proc.pid, proc.pid)
        assert proc.pid in pids and len(pids) >= 2
        assert os.getpid() not in pids
    finally:
        sm.stop_group(proc, grace=2)


def test_path_size(tmp_path):
    (tmp_path / "a").write_bytes(b"x" * 1000)
    (tmp_path / "sub").mkdir()
    (tmp_path / "sub" / "b").write_bytes(b"y" * 500)
    (tmp_path / "link").symlink_to(tmp_path / "a")
    os.link(tmp_path / "a", tmp_path / "hard")
    size = sm.path_size(str(tmp_path))
    link_len = os.lstat(tmp_path / "link").st_size
    assert size == 1000 + 500 + link_len  # hard link counted once, symlink not followed
    assert sm.path_size(str(tmp_path / "a")) == 1000


def test_summarize_median():
    assert sm.summarize([]) is None
    assert sm.summarize([3, 1, 2]) == {"median": 2, "min": 1, "max": 3, "n": 3}
    assert sm.summarize([1, 2, 3, 10])["median"] == 2.5


def test_report_cold_warm_split_and_failures():
    runs = [
        {"ok": True, "startup_ms": 900.0, "loaded_mib": 100.0, "idle_mib": 90.0, "error": None},
        {"ok": True, "startup_ms": 300.0, "loaded_mib": 110.0, "idle_mib": 80.0, "error": None},
        {"ok": False, "startup_ms": None, "loaded_mib": None, "idle_mib": None, "error": "boom"},
        {"ok": True, "startup_ms": 500.0, "loaded_mib": 120.0, "idle_mib": 70.0, "error": None},
    ]
    report = sm.build_report("x", ["c"], runs, {"p": 1048576})
    assert report["cold_startup_ms"] == 900.0
    assert report["warm_startup_ms"]["median"] == 400.0
    assert report["loaded_mib"]["median"] == 110.0
    assert report["ok_runs"] == 3
    text = sm.format_report(report)
    assert "BAŞARISIZ (boom)" in text and "1.00 MiB" in text


def test_main_json_and_exit_codes(fake, tmp_path, capsys):
    out = tmp_path / "out.json"
    code = sm.main(
        ["--label", "fake", "--runs", "2", "--idle-seconds", "0.3", "--loaded-seconds", "0.1",
         "--size", str(tmp_path / "fake_shell.py"), "--json", str(out), "--"] + fake("ok")
    )
    assert code == 0
    data = json.loads(out.read_text())
    assert data["label"] == "fake" and data["ok_runs"] == 2
    assert data["cold_startup_ms"] > 0 and data["warm_startup_ms"]["n"] == 1
    assert next(iter(data["sizes_bytes"].values())) > 0
    assert "Açılış" in capsys.readouterr().out
    code = sm.main(["--runs", "1", "--ready-timeout", "0.5", "--"] + fake("silent"))
    assert code == 1


def test_missing_command_is_usage_error():
    with pytest.raises(SystemExit) as exc:
        sm.parse_args(["--runs", "1"])
    assert exc.value.code == 2
