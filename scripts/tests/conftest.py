"""Fixtures for the isolation-tool tests; no application code is imported.

No real network: loopback services are private too; only fixture Unix sockets.
"""

import socket
from pathlib import Path

import pytest


def _require_fixture_socket(address: object, root: Path) -> None:
    if isinstance(address, (str, bytes)):
        path = Path(address.decode() if isinstance(address, bytes) else address)
        if path.is_absolute() and path.is_relative_to(root) and path.resolve().is_relative_to(root):
            return
    raise AssertionError("Gerçek ağ/runtime erişimi yasak; ASGI/MockTransport kullan")


@pytest.fixture
def fixture_socket_guard():
    return _require_fixture_socket


@pytest.fixture(autouse=True)
def block_external_network(monkeypatch: pytest.MonkeyPatch, tmp_path_factory) -> None:
    original_connect = socket.socket.connect
    original_connect_ex = socket.socket.connect_ex
    root = tmp_path_factory.getbasetemp()

    def forbidden(*args, **kwargs):
        raise AssertionError("Gerçek ağ/DNS erişimi yasak; ASGI/MockTransport kullan")

    def guarded_connect(sock, address):
        _require_fixture_socket(address, root)
        return original_connect(sock, address)

    def guarded_connect_ex(sock, address):
        _require_fixture_socket(address, root)
        return original_connect_ex(sock, address)

    monkeypatch.setattr(socket.socket, "connect", guarded_connect)
    monkeypatch.setattr(socket.socket, "connect_ex", guarded_connect_ex)
    monkeypatch.setattr(socket.socket, "sendto", forbidden)
    for name in (
        "create_connection",
        "getaddrinfo",
        "gethostbyname",
        "gethostbyname_ex",
        "gethostbyaddr",
    ):
        monkeypatch.setattr(socket, name, forbidden)


@pytest.fixture(autouse=True)
def isolated_runtime(monkeypatch, tmp_path_factory):
    runtime = tmp_path_factory.mktemp("runtime")
    runtime.chmod(0o700)
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    for variable, name in (
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_DIRS", "system"),
    ):
        monkeypatch.setenv(variable, str(tmp_path_factory.mktemp(name)))
    for variable in (
        "HYPRLAND_INSTANCE_SIGNATURE",
        "DBUS_SESSION_BUS_ADDRESS",
        "DISPLAY",
        "WAYLAND_DISPLAY",
    ):
        monkeypatch.delenv(variable, raising=False)
    return runtime
