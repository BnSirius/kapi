"""Desktop shell measurement tool (7.1 prototype), run by the USER on their own desktop.

    python3 -I -S scripts/shell-measure.py --label tauri --runs 5 --idle-seconds 30 \
        --size target/agent/release/kapi-shell-tauri --json tauri.json \
        -- target/agent/release/kapi-shell-tauri --url 'http://127.0.0.1:18474/app/?senaryo=dolu'

The command must print the line `kapi-shell: ready` on stdout once its window has loaded.
Per run: startup time (spawn -> ready), summed PSS of the process tree at "loaded"
(ready + --loaded-seconds) and "idle" (ready + --idle-seconds). Only processes started by this
tool are inspected: our child, its descendants and members of its own process group.
The first run is reported as cold, the rest as warm. Stdlib only; Linux /proc only.
"""

import argparse
import json
import os
import signal
import statistics
import subprocess
import sys
import threading
import time

READY_LINE = "kapi-shell: ready"
KILL_GRACE_S = 5.0


def _read_stat(pid):
    """Return (ppid, pgrp) from /proc/<pid>/stat or None (comm may contain spaces/parens)."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as handle:
            data = handle.read().decode("utf-8", "replace")
    except OSError:
        return None
    rest = data[data.rfind(")") + 2 :].split()
    try:
        return int(rest[1]), int(rest[2])
    except (IndexError, ValueError):
        return None


def process_tree(root_pid, pgid=None):
    """PIDs of root, its descendants (via ppid) and any process in group `pgid`."""
    table = {}
    for name in os.listdir("/proc"):
        if name.isdigit():
            info = _read_stat(int(name))
            if info:
                table[int(name)] = info
    children = {}
    for pid, (ppid, _) in table.items():
        children.setdefault(ppid, []).append(pid)
    found = set()
    stack = [root_pid]
    while stack:
        pid = stack.pop()
        if pid in found or (pid != root_pid and pid not in table):
            continue
        found.add(pid)
        stack.extend(children.get(pid, []))
    if pgid is not None:
        found.update(pid for pid, (_, grp) in table.items() if grp == pgid)
    return sorted(found)


def process_memory_kib(pid):
    """(kib, source): PSS from smaps_rollup, else VmRSS from status, else (0, None)."""
    for path, key, source in (
        (f"/proc/{pid}/smaps_rollup", "Pss:", "pss"),
        (f"/proc/{pid}/status", "VmRSS:", "rss"),
    ):
        try:
            with open(path, "r", errors="replace") as handle:
                for line in handle:
                    if line.startswith(key):
                        return int(line.split()[1]), source
        except (OSError, ValueError, IndexError):
            continue
    return 0, None


def tree_memory_mib(root_pid, pgid=None):
    """(MiB, process count, sources) summed over the tree."""
    total = 0
    sources = set()
    pids = process_tree(root_pid, pgid)
    for pid in pids:
        kib, source = process_memory_kib(pid)
        total += kib
        if source:
            sources.add(source)
    return total / 1024.0, len(pids), sorted(sources)


def path_size(path):
    """Total bytes of files under path (du-like apparent size, symlinks not followed)."""
    seen = set()

    def one(p):
        st = os.lstat(p)
        if st.st_nlink > 1 and not os.path.isdir(p):
            key = (st.st_dev, st.st_ino)
            if key in seen:
                return 0
            seen.add(key)
        return st.st_size

    if not os.path.isdir(path) or os.path.islink(path):
        return one(path)
    total = 0
    for base, dirs, files in os.walk(path, followlinks=False):
        for name in files + [d for d in dirs if os.path.islink(os.path.join(base, d))]:
            try:
                total += one(os.path.join(base, name))
            except OSError:
                pass
    return total


def summarize(values):
    """median/min/max of a list, or None if empty."""
    if not values:
        return None
    return {"median": statistics.median(values), "min": min(values), "max": max(values), "n": len(values)}


def group_alive(pgid):
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def stop_group(proc, grace=KILL_GRACE_S):
    """SIGTERM the whole group, wait up to `grace`, then SIGKILL whatever is left."""
    pgid = proc.pid
    try:
        os.killpg(pgid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        proc.poll()  # reap our direct child so the group can become empty
        if not group_alive(pgid):
            break
        time.sleep(0.05)
    else:
        try:
            os.killpg(pgid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    try:
        proc.wait(timeout=grace)
    except subprocess.TimeoutExpired:
        pass
    # Belt and braces: anything still in the group after the child exited.
    if group_alive(pgid):
        try:
            os.killpg(pgid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        time.sleep(0.05)
        proc.poll()


def run_once(command, ready_timeout, loaded_seconds, idle_seconds):
    result = {"ok": False, "error": None, "startup_ms": None, "loaded_mib": None, "idle_mib": None, "processes": None}
    try:
        proc = subprocess.Popen(
            command, stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, start_new_session=True
        )
    except OSError as exc:
        result["error"] = f"spawn failed: {exc.strerror or exc}"
        return result
    spawn = time.monotonic()
    ready = threading.Event()
    state = {"at": None}

    def reader():
        for raw in iter(proc.stdout.readline, b""):
            if raw.decode("utf-8", "replace").strip() == READY_LINE and state["at"] is None:
                state["at"] = time.monotonic()
                ready.set()
        ready.set()  # EOF: unblock the waiter

    thread = threading.Thread(target=reader, daemon=True)
    thread.start()
    try:
        exited = False
        while not ready.wait(0.05) and time.monotonic() - spawn < ready_timeout:
            if proc.poll() is not None:  # grandchildren may keep the pipe open, so watch the child too
                exited = True
                ready.wait(0.3)  # let the reader deliver a last buffered line
                break
        if state["at"] is None:
            result["error"] = "exited or closed stdout before ready" if exited or not thread.is_alive() else "timeout waiting for ready line"
            return result
        result["startup_ms"] = (state["at"] - spawn) * 1000.0
        for key, delay in (("loaded_mib", loaded_seconds), ("idle_mib", idle_seconds)):
            wait = state["at"] + delay - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            if proc.poll() is not None:
                result["error"] = "process exited before memory sample"
                return result
            mib, count, _ = tree_memory_mib(proc.pid, proc.pid)
            result[key] = mib
            result["processes"] = max(result["processes"] or 0, count)
        result["ok"] = True
        return result
    finally:
        stop_group(proc)
        proc.stdout.close()


def build_report(label, command, runs, sizes):
    ok = [r for r in runs if r["ok"]]
    cold = runs[0] if runs else None
    warm = runs[1:]
    return {
        "label": label,
        "command": command,
        "runs": runs,
        "ok_runs": len(ok),
        "cold_startup_ms": cold["startup_ms"] if cold and cold["ok"] else None,
        "warm_startup_ms": summarize([r["startup_ms"] for r in warm if r["ok"]]),
        "loaded_mib": summarize([r["loaded_mib"] for r in ok]),
        "idle_mib": summarize([r["idle_mib"] for r in ok]),
        "sizes_bytes": sizes,
    }


def _fmt(stat, unit, digits=0):
    if not stat:
        return "-"
    f = f"{{:.{digits}f}}"
    return f"{f.format(stat['median'])} {unit} (min {f.format(stat['min'])}, maks {f.format(stat['max'])})"


def format_report(report):
    lines = [f"Etiket: {report['label']}", f"Başarılı koşu: {report['ok_runs']}/{len(report['runs'])}"]
    cold = report["cold_startup_ms"]
    lines.append(f"Açılış (soğuk, 1. koşu): {'-' if cold is None else f'{cold:.0f} ms'}")
    lines.append(f"Açılış (ılık):           {_fmt(report['warm_startup_ms'], 'ms')}")
    lines.append(f"RAM yüklü (PSS toplamı): {_fmt(report['loaded_mib'], 'MiB', 1)}")
    lines.append(f"RAM boşta (PSS toplamı): {_fmt(report['idle_mib'], 'MiB', 1)}")
    for path, size in report["sizes_bytes"].items():
        lines.append(f"Boyut {path}: {size / 1048576:.2f} MiB")
    for index, run in enumerate(report["runs"], 1):
        if not run["ok"]:
            lines.append(f"  koşu {index}: BAŞARISIZ ({run['error']})")
    return "\n".join(lines)


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0], usage="%(prog)s [options] -- COMMAND [ARGS...]")
    parser.add_argument("--label", default="shell")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--idle-seconds", type=float, default=30.0)
    parser.add_argument("--loaded-seconds", type=float, default=3.0)
    parser.add_argument("--ready-timeout", type=float, default=60.0)
    parser.add_argument("--size", action="append", default=[], metavar="PATH")
    parser.add_argument("--json", metavar="FILE")
    if "--" not in argv:
        parser.error("command missing: put it after `--`")
    split = argv.index("--")
    args = parser.parse_args(argv[:split])
    args.command = argv[split + 1 :]
    if not args.command:
        parser.error("command missing after `--`")
    if args.runs < 1 or args.idle_seconds < 0 or args.loaded_seconds < 0:
        parser.error("--runs must be >= 1 and times >= 0")
    return args


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    sizes = {}
    for path in args.size:
        try:
            sizes[path] = path_size(path)
        except OSError as exc:
            print(f"boyut hesaplanamadı: {path}: {exc.strerror}", file=sys.stderr)
    runs = []
    for index in range(args.runs):
        run = run_once(args.command, args.ready_timeout, args.loaded_seconds, args.idle_seconds)
        runs.append(run)
        status = f"{run['startup_ms']:.0f} ms" if run["ok"] else f"başarısız: {run['error']}"
        print(f"koşu {index + 1}/{args.runs}: {status}", file=sys.stderr)
    report = build_report(args.label, args.command, runs, sizes)
    print(format_report(report))
    if args.json:
        with open(args.json, "w", encoding="utf-8") as handle:
            json.dump(report, handle, indent=2, ensure_ascii=False)
            handle.write("\n")
    return 0 if report["ok_runs"] else 1


if __name__ == "__main__":
    sys.exit(main())
