#!/usr/bin/env python3
"""Run fixture code with no host network, home, runtime, env or temporary files."""

import os
import platform
import re
import shutil
import stat
import sys
import tomllib
from contextlib import ExitStack
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Bind source material explicitly: never expose .git, .env, local-data or secrets.
SOURCE_ENTRIES = (
    "panel",
    "app",
    "scripts",
    "docs",
    "audit",
    "assets",
    "spec",
    "examples",
    "shell",
    "packaging",
    "deploy",
    ".github",
    ".venv",
    "LICENSE",
    "README.md",
    "AGENTS.md",
    "CLAUDE.md",
    ".editorconfig",
    ".gitignore",
)
SOURCE_DIRECTORIES = frozenset(
    (
        "panel",
        "app",
        "scripts",
        "docs",
        "audit",
        "assets",
        "spec",
        "examples",
        "shell",
        "packaging",
        "deploy",
        ".github",
        ".venv",
    )
)
RUST_MOUNT = "/opt/kapi-rust"
MAX_RUST_CONFIG_BYTES = 8 * 1024 * 1024  # channel manifest is about 1 MiB
RUST_ENTRIES = ("crates", "Cargo.toml", "Cargo.lock", ".cargo", "vendor", "rust-toolchain.toml")
RUST_DIRECTORIES = frozenset(("crates", ".cargo", "vendor"))


def pin_directory(stack, path):
    """Pin every absolute path component, rejecting symlinks before traversing."""
    if not path.is_absolute() or ".." in path.parts:
        raise ValueError("Mutlak, üst dizin içermeyen bağlama yolu gerekli")
    flags = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_DIRECTORY
    fd = os.open("/", flags)
    stack.callback(os.close, fd)
    for component in path.parts[1:]:
        fd = os.open(component, flags, dir_fd=fd)
        stack.callback(os.close, fd)
    return fd


def pin_sources(stack, rust=False):
    """Open single-component entries relative to one pinned root, without following links.

    Keep the exact objects alive through exec. --ro-bind-fd also verifies the mounted
    inode, so a rename/symlink swap during bwrap setup cannot import another object.
    O_PATH never opens a FIFO/device for I/O, including before type validation.
    """
    flags = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC
    root_fd = os.open(ROOT, flags | os.O_DIRECTORY)
    stack.callback(os.close, root_fd)
    sources = []
    for entry in SOURCE_ENTRIES + (RUST_ENTRIES if rust else ()):
        try:
            fd = os.open(entry, flags, dir_fd=root_fd)
        except FileNotFoundError:
            # A genuinely absent optional entry is fine; dangling links are opened
            # as links by O_PATH|O_NOFOLLOW, then rejected below, never skipped.
            continue
        stack.callback(os.close, fd)
        mode = os.fstat(fd).st_mode
        directories = SOURCE_DIRECTORIES | RUST_DIRECTORIES if rust else SOURCE_DIRECTORIES
        expected_type = stat.S_ISDIR if entry in directories else stat.S_ISREG
        if not expected_type(mode):
            raise ValueError(f"İzinli kaynak türü geçersiz veya sembolik bağ: {entry}")
        sources.append((fd, ROOT / entry))
    return sources


BUILD_CACHE = ("target", "agent")


def pin_build_cache(stack):
    """Open (creating if absent) the one writable entry, `target/agent`, for Rust build output.

    Each component is created with 0700 and opened relative to the previous pinned FD with
    O_NOFOLLOW, so a symlink anywhere in the path is refused rather than followed. It must be
    a directory owned by the caller. It holds only cargo build output; the sources stay
    read-only. Deleting it just costs a full rebuild.
    """
    flags = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_DIRECTORY
    fd = os.open(ROOT, flags)
    stack.callback(os.close, fd)
    for component in BUILD_CACHE:
        try:
            os.mkdir(component, 0o700, dir_fd=fd)
        except FileExistsError:
            pass
        try:
            fd = os.open(component, flags, dir_fd=fd)
        except NotADirectoryError as error:
            raise ValueError("Derleme önbelleği dizin değil") from error
        except OSError as error:
            raise ValueError("Derleme önbelleği sembolik bağ veya erişilemez") from error
        stack.callback(os.close, fd)
        info = os.fstat(fd)
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid():
            raise ValueError("Derleme önbelleği bu kullanıcıya ait bir dizin olmalı")
    return fd


def read_pinned_file(stack, directory_fd, name):
    """Read a bounded regular file relative to a pinned directory, never a link."""
    fd = os.open(
        name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=directory_fd
    )
    stack.callback(os.close, fd)
    if not stat.S_ISREG(os.fstat(fd).st_mode):
        raise ValueError("Rust yapılandırması normal dosya olmalı")
    chunks, size = [], 0
    while chunk := os.read(fd, 65536):
        chunks.append(chunk)
        size += len(chunk)
        if size > MAX_RUST_CONFIG_BYTES:
            raise ValueError("Rust yapılandırması çok büyük")
    data = b"".join(chunks)
    return tomllib.loads(data.decode("utf-8"))


def pin_rust_toolchain(stack, sources):
    """Select one installed stable release without executing rustup or listing home.

    Configuration comes from the same pinned file that will be mounted. `stable`
    uses only the installed stable directory, whose manifest must be a release.
    An exact version may also use that alias if its manifest matches exactly.
    No rustup settings, default selection, downloads or cargo credentials are read.
    """
    config_fd = next(fd for fd, path in sources if path.name == "rust-toolchain.toml")
    # Reopen the pinned regular file itself rather than its mutable pathname.
    fd = os.open(f"/proc/self/fd/{config_fd}", os.O_RDONLY | os.O_CLOEXEC)
    stack.callback(os.close, fd)
    data = os.read(fd, 65537)
    if len(data) > 65536:
        raise ValueError("Rust toolchain yapılandırması çok büyük")
    config = tomllib.loads(data.decode("utf-8"))
    channel = config["toolchain"]["channel"]
    if not isinstance(channel, str) or (
        channel != "stable" and not re.fullmatch(r"1\.\d+\.\d+", channel)
    ):
        raise ValueError("rust-toolchain.toml stable veya kesin stable sürümü belirtmeli")
    machine = platform.machine()
    if machine not in ("x86_64", "aarch64"):
        raise ValueError("Desteklenmeyen Rust host mimarisi")
    target = f"{machine}-unknown-linux-gnu"
    rustup_home = Path(os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")))
    names = (f"stable-{target}",) if channel == "stable" else (
        f"{channel}-{target}", f"stable-{target}"
    )
    for name in names:
        try:
            toolchain_fd = pin_directory(stack, rustup_home / "toolchains" / name)
            # Pin manifest ancestors too: a nested symlink must not escape the toolchain.
            flags = os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_DIRECTORY
            lib = os.open("lib", flags, dir_fd=toolchain_fd)
            stack.callback(os.close, lib)
            rustlib = os.open("rustlib", flags, dir_fd=lib)
            stack.callback(os.close, rustlib)
            manifest = read_pinned_file(stack, rustlib, "multirust-channel-manifest.toml")
            # A partial component install has no channel manifest; try the next candidate.
        except FileNotFoundError:
            continue
        version = manifest["pkg"]["rust"]["version"]
        if not isinstance(version, str) or not re.fullmatch(r"1\.\d+\.\d+(?: .+)?", version):
            raise ValueError("Kurulu Rust toolchain stable sürüm değil")
        if channel != "stable" and version.split()[0] != channel:
            raise ValueError("Kurulu Rust toolchain sabit sürümle eşleşmiyor")
        return toolchain_fd, name
    raise ValueError("Sabit Rust toolchain kurulu değil; otomatik indirme yapılmaz")


def main():
    command = sys.argv[1:]
    rust = bool(command and command[0] == "--rust")
    if rust:
        command = command[1:]
    if not command:
        print(
            "Kullanım: python3 scripts/agent-safe-run.py [--rust] KOMUT [ARGÜMAN…]",
            file=sys.stderr,
        )
        return 64
    bwrap = shutil.which("bwrap", path="/usr/bin:/bin")
    if bwrap is None:
        print("İzolasyon kurulamadı: bubblewrap gerekli. Hostta devam edilmez.", file=sys.stderr)
        return 78
    args = [
        bwrap,
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",  # noqa: S108 — new private tmpfs, not the host temporary directory
        "--dir",
        "/etc",
        "--dir",
        str(ROOT),
        "--hostname",
        "kapi-fixture",
        "--clearenv",
    ]
    temp = "/tmp/kapi-agent"  # noqa: S108 — only inside the private tmpfs
    for directory in ("home", "config", "data", "cache", "runtime", "system"):
        args.extend(("--perms", "0700", "--dir", f"{temp}/{directory}"))
    environment = {
        "HOME": f"{temp}/home",
        "USER": "kapi-fixture",
        "LOGNAME": "kapi-fixture",
        "PATH": f"{ROOT}/.venv/bin:/usr/bin:/bin",
        "XDG_CONFIG_HOME": f"{temp}/config",
        "XDG_DATA_HOME": f"{temp}/data",
        "XDG_CACHE_HOME": f"{temp}/cache",
        "XDG_RUNTIME_DIR": f"{temp}/runtime",
        "XDG_DATA_DIRS": f"{temp}/system",
        "TMPDIR": "/tmp",  # noqa: S108 — private tmpfs
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTEST_ADDOPTS": "-p no:cacheprovider",
        "QT_QPA_PLATFORM": "offscreen",
        "LC_ALL": "C.UTF-8",
        "TZ": "UTC",
    }
    if rust:
        args.extend(("--perms", "0700", "--dir", f"{temp}/cargo"))
        environment.update(
            {
                "PATH": f"{RUST_MOUNT}/bin:{environment['PATH']}",
                "RUSTC": f"{RUST_MOUNT}/bin/rustc",
                "RUSTDOC": f"{RUST_MOUNT}/bin/rustdoc",
                "CARGO_HOME": f"{temp}/cargo",
                "CARGO_TARGET_DIR": f"{temp}/target",
                "CARGO_NET_OFFLINE": "true",
            }
        )
    for key, value in environment.items():
        args.extend(("--setenv", key, value))
    args.extend(("--chdir", str(ROOT), "--", *command))
    # No shell, inherited secrets or unsandboxed fallback. bwrap errors are fatal.
    with ExitStack() as stack:
        try:
            sources = pin_sources(stack, rust=rust)
            if rust:
                fd, name = pin_rust_toolchain(stack, sources)
                sources.append((fd, Path(RUST_MOUNT)))
                args[args.index("--chdir"):args.index("--chdir")] = [
                    "--setenv", "RUSTUP_TOOLCHAIN", name,
                ]
            # Add mounts before the child command, using only validated descriptors.
            mounts = []
            for fd, destination in sources:
                os.set_inheritable(fd, True)
                mounts.extend(("--ro-bind-fd", str(fd), str(destination)))
            if rust:
                # The only writable bind: build output survives runs (no full rebuild) and
                # stays off the private tmpfs that the tests' temporary databases use.
                cache_fd = pin_build_cache(stack)
                os.set_inheritable(cache_fd, True)
                mounts.extend(("--bind-fd", str(cache_fd), f"{temp}/target"))
            command_index = args.index("--chdir")
            args[command_index:command_index] = mounts
            # Unsupported --ro-bind-fd is fatal too; never fall back to path binds.
            os.execve(bwrap, args, {})  # noqa: S606 — fixed bwrap; no shell/fallback
        except (OSError, ValueError, KeyError, StopIteration, TypeError) as error:
            detail = str(error) if isinstance(error, ValueError) else "Kaynak sabitlenemedi."
            print(f"İzolasyon kurulamadı: {detail} Hostta devam edilmez.", file=sys.stderr)
            return 78


if __name__ == "__main__":
    raise SystemExit(main())
