"""One-command Rust verification, run through agent-safe-run.py --rust.

    /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust \
        /usr/bin/python3 -I -S scripts/rust-check.py [fmt] [clippy] [test] [-- TEST_ARGS...]

Without step names it runs all three, in this order, stopping at the first failure:
`cargo fmt --check`, `cargo clippy -D warnings`, tests. Everything is
offline and locked; build output lives in the sandbox tmpfs. The workspace is
read-only, so formatting is checked but never applied here.

The test step builds every test binary once (`cargo test --no-run --message-format=json`) and then
runs the binaries concurrently (KAPI_TEST_JOBS, default min(6, cpus); 1 = sequential), each in its
package directory like cargo does, with buffered output printed per binary. All binaries run even
after a failure; doctests run afterwards via `cargo test --doc`. CI keeps plain `cargo test`.
"""

import json
import os
import re
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if os.environ.get("CARGO_HOME") != "/tmp/kapi-agent/cargo":
    raise SystemExit("Run via /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust")

CARGO = "/opt/kapi-rust/bin/cargo"
STEPS = {
    "fmt": ["fmt", "--all", "--check"],
    "clippy": ["clippy", "--workspace", "--all-targets", "--locked", "--offline", "--", "-D", "warnings"],
    "test": ["test", "--workspace", "--locked", "--offline"],
}
RESULT = re.compile(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored")


def list_test_binaries(lines):
    """Test executables from `--message-format=json` lines: dicts with path, name, manifest dir."""
    found, seen = [], set()
    for line in lines:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") != "compiler-artifact" or not message.get("executable"):
            continue
        if not message.get("profile", {}).get("test"):
            continue
        path = message["executable"]
        if path in seen:
            continue
        seen.add(path)
        package = message["package_id"]
        fragment = package.rsplit("#", 1)[-1]  # `name@version` or `path+file://.../name#version`
        if "@" in fragment:
            name, version = fragment.split("@", 1)
        else:
            name, version = package.rsplit("/", 1)[-1].split("#", 1)[0], fragment
        target = message["target"]
        found.append(
            {
                "path": path,
                "label": f"{name}::{target['name']} ({'/'.join(target['kind'])})",
                "package": name,
                "version": version,
                "crate": target["name"].replace("-", "_"),
                "dir": str(Path(message["manifest_path"]).parent),
            }
        )
    return found


def count_results(output):
    """(passed, failed, ignored) summed over every `test result:` line of libtest output."""
    totals = [0, 0, 0]
    for match in RESULT.finditer(output):
        for index in range(3):
            totals[index] += int(match.group(index + 1))
    return tuple(totals)


def cargo_environment():
    """Environment for cargo subprocesses: force vendored aws-lc unless explicitly overridden."""
    env = dict(os.environ)
    # Host'ta libcrypto-awslc kuruluysa vendored aws-lc-sys sistem kütüphanesini seçip bağlamada düşüyor.
    env.setdefault("AWS_LC_SYS_USE_SYSTEM", "0")
    return env


def test_environment():
    """Environment for test processes: ours minus KAPI_TEST_JOBS (kapi-server rejects unknown KAPI_* settings)."""
    env = cargo_environment()
    env.pop("KAPI_TEST_JOBS", None)
    return env


def run_binary(binary, extra):
    env = test_environment()
    env.update(
        CARGO_MANIFEST_DIR=binary["dir"],
        CARGO_PKG_NAME=binary["package"],
        CARGO_PKG_VERSION=binary["version"],
        CARGO_CRATE_NAME=binary["crate"],
    )
    started = time.monotonic()
    done = subprocess.run(  # noqa: S603 — test binary built by the fixed toolchain, no shell
        [binary["path"], *extra],
        cwd=binary["dir"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        check=False,
    )
    seconds = time.monotonic() - started
    passed, failed, ignored = count_results(done.stdout)
    return {
        "label": binary["label"],
        "ok": done.returncode == 0,
        "output": done.stdout,
        "seconds": seconds,
        "passed": passed,
        "failed": failed,
        "ignored": ignored,
    }


def run_binaries(binaries, extra, jobs, emit=print):
    """Run every binary (never stopping at a failure); print each one's output whole when it ends."""
    results = []

    def one(binary):
        result = run_binary(binary, extra)
        emit(f"\n===== {result['label']} ({result['seconds']:.1f}s) =====\n{result['output']}", flush=True)
        return result

    with ThreadPoolExecutor(max_workers=max(1, jobs)) as pool:
        results = list(pool.map(one, binaries))
    return results


def summarize(results, emit=print):
    """Print slowest binaries and totals; return True when everything passed."""
    emit("\n===== Özet =====")
    for result in sorted(results, key=lambda r: -r["seconds"])[:8]:
        emit(f"{result['seconds']:8.1f}s  {result['label']}")
    passed = sum(r["passed"] for r in results)
    failed = sum(r["failed"] for r in results)
    ignored = sum(r["ignored"] for r in results)
    bad = [r["label"] for r in results if not r["ok"]]
    emit(f"{len(results)} test ikilisi: {passed} geçti, {failed} kaldı, {ignored} yoksayıldı")
    if bad:
        emit("Başarısız ikililer: " + ", ".join(bad))
    return not bad and failed == 0


def jobs_setting():
    raw = os.environ.get("KAPI_TEST_JOBS")
    if raw is None:
        return min(6, os.cpu_count() or 1)
    try:
        return max(1, int(raw))
    except ValueError:
        raise SystemExit(f"KAPI_TEST_JOBS bir tamsayı olmalı: {raw!r}") from None


def run_tests(root, extra):
    build = [CARGO, *STEPS["test"], "--no-run", "--message-format=json"]
    built = subprocess.run(  # noqa: S603
        build, cwd=root, env=cargo_environment(), stdout=subprocess.PIPE, text=True, check=False
    )
    if built.returncode:
        return False
    binaries = list_test_binaries(built.stdout.splitlines())
    started = time.monotonic()
    results = run_binaries(binaries, extra, jobs_setting())
    ok = summarize(results)
    print(f"Test ikilileri toplam {time.monotonic() - started:.1f}s", flush=True)
    doc = subprocess.run(  # noqa: S603
        [CARGO, "test", "--doc", "--workspace", "--locked", "--offline", "--", *extra], cwd=root, env=test_environment(), check=False
    )
    return ok and doc.returncode == 0


def main(argv):
    separator = argv.index("--") if "--" in argv else len(argv)
    names, extra = argv[1:separator], argv[separator + 1 :]
    unknown = [name for name in names if name not in STEPS]
    if unknown:
        raise SystemExit(f"Bilinmeyen adım: {unknown}; geçerli: {sorted(STEPS)}")
    root = Path(__file__).resolve().parents[1]
    env = cargo_environment()
    for name in names or STEPS:
        if name == "test":
            if not run_tests(root, extra):
                return 1
            continue
        command = [CARGO, *STEPS[name], *(extra if name == "test" else [])]
        subprocess.run(command, check=True, cwd=root, env=env)  # noqa: S603 — fixed toolchain, no shell
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
