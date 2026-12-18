"""rust-check.py binary discovery, result counting and failure accounting on synthetic data (no cargo)."""

import importlib.util
import json
import sys
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "rust-check.py"


def _module(monkeypatch):
    monkeypatch.setenv("CARGO_HOME", "/tmp/kapi-agent/cargo")
    spec = importlib.util.spec_from_file_location("rust_check", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _artifact(path, name, kind, test=True, package="path+file:///w/crates/kapi-x#kapi-x@0.1.0"):
    return json.dumps(
        {
            "reason": "compiler-artifact",
            "package_id": package,
            "manifest_path": "/w/crates/kapi-x/Cargo.toml",
            "target": {"name": name, "kind": kind},
            "profile": {"test": test},
            "executable": path,
        }
    )


def test_binary_list_keeps_only_test_executables_once(monkeypatch):
    lines = [
        "not json",
        json.dumps({"reason": "build-finished", "success": True}),
        _artifact("/t/deps/lib-1", "kapi_x", ["lib"]),
        _artifact("/t/deps/lib-1", "kapi_x", ["lib"]),
        _artifact("/t/deps/e2e-2", "e2e", ["test"]),
        _artifact("/t/deps/libdep.rlib", "kapi_x", ["lib"], test=False),
        _artifact(None, "kapi_x", ["lib"]),
        _artifact("/t/deps/old-3", "old", ["test"], package="path+file:///w/crates/kapi-y#0.2.0"),
    ]
    found = _module(monkeypatch).list_test_binaries(lines)
    assert [b["path"] for b in found] == ["/t/deps/lib-1", "/t/deps/e2e-2", "/t/deps/old-3"]
    assert found[1]["dir"] == "/w/crates/kapi-x"
    assert (found[0]["package"], found[0]["version"]) == ("kapi-x", "0.1.0")
    assert (found[2]["package"], found[2]["version"]) == ("kapi-y", "0.2.0")


def test_result_lines_are_summed(monkeypatch):
    output = (
        "test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n"
        "test result: FAILED. 2 passed; 3 failed; 0 ignored; 0 measured; 0 filtered out\n"
    )
    assert _module(monkeypatch).count_results(output) == (7, 3, 1)


def test_all_binaries_run_and_failures_are_counted(monkeypatch, tmp_path):
    module = _module(monkeypatch)
    script = tmp_path / "bin.py"
    script.write_text(
        "import sys, os\n"
        "print('test result: ok. 2 passed; 0 failed; 1 ignored;' if sys.argv[1] == 'ok' "
        "else 'test result: FAILED. 1 passed; 1 failed; 0 ignored;')\n"
        "print(os.getcwd(), os.environ['CARGO_PKG_NAME'])\n"
        "sys.exit(0 if sys.argv[1] == 'ok' else 101)\n"
    )
    wrapper = tmp_path / "run"
    wrapper.write_text(f"#!/bin/sh\nexec {sys.executable} {script} \"$@\"\n")
    wrapper.chmod(0o755)
    binaries = [
        {"path": str(wrapper), "label": label, "package": "p", "version": "1", "crate": "p", "dir": str(tmp_path)}
        for label in ("a", "b", "c")
    ]
    # the first binary gets "bad", the others "ok": extra args are shared, so use per-label dispatch
    for jobs in (1, 3):
        outputs = []
        results = module.run_binaries(binaries[:1], ["bad"], jobs, emit=lambda text, **_: outputs.append(text))
        results += module.run_binaries(binaries[1:], ["ok"], jobs, emit=lambda text, **_: outputs.append(text))
        lines = []
        assert module.summarize(results, emit=lines.append) is False
        assert any("5 geçti, 1 kaldı, 2 yoksayıldı" in line for line in lines)
        assert any(line == "Başarısız ikililer: a" for line in lines)
        assert all(str(tmp_path) in text and " p" in text for text in outputs)


def test_all_green_summary(monkeypatch):
    module = _module(monkeypatch)
    results = [{"label": "a", "ok": True, "seconds": 1.0, "passed": 3, "failed": 0, "ignored": 0}]
    assert module.summarize(results, emit=lambda *_: None) is True


def test_jobs_setting(monkeypatch):
    module = _module(monkeypatch)
    monkeypatch.delenv("KAPI_TEST_JOBS", raising=False)
    assert 1 <= module.jobs_setting() <= 6
    monkeypatch.setenv("KAPI_TEST_JOBS", "1")
    assert module.jobs_setting() == 1


def test_jobs_variable_does_not_reach_test_processes(monkeypatch):
    module = _module(monkeypatch)
    monkeypatch.setenv("KAPI_TEST_JOBS", "1")
    monkeypatch.setenv("KAPI_OTHER", "kept")
    env = module.test_environment()
    assert "KAPI_TEST_JOBS" not in env and env["KAPI_OTHER"] == "kept"


def test_cargo_environment_defaults_aws_lc_sys_without_overriding(monkeypatch):
    module = _module(monkeypatch)
    monkeypatch.delenv("AWS_LC_SYS_USE_SYSTEM", raising=False)
    assert module.cargo_environment()["AWS_LC_SYS_USE_SYSTEM"] == "0"
    assert module.test_environment()["AWS_LC_SYS_USE_SYSTEM"] == "0"

    monkeypatch.setenv("AWS_LC_SYS_USE_SYSTEM", "1")
    assert module.cargo_environment()["AWS_LC_SYS_USE_SYSTEM"] == "1"


def test_cargo_subprocesses_receive_aws_lc_default(monkeypatch):
    module = _module(monkeypatch)
    monkeypatch.delenv("AWS_LC_SYS_USE_SYSTEM", raising=False)
    seen = []

    class Done:
        returncode = 0
        stdout = ""

    def fake_run(cmd, **kwargs):
        seen.append((cmd, kwargs.get("env")))
        return Done()

    monkeypatch.setattr(module.subprocess, "run", fake_run)
    assert module.main(["rust-check.py", "clippy", "test"]) == 0
    assert len(seen) == 3  # clippy, test --no-run, test --doc
    assert all(env is not None and env.get("AWS_LC_SYS_USE_SYSTEM") == "0" for _, env in seen)
