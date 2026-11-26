"""Guard failures are tested before OS access, inside the isolated test runner."""

import socket
from pathlib import Path

import pytest


@pytest.mark.parametrize(
    "address",
    [
        ("127.0.0.1", 5600),
        ("127.0.0.1", 8765),
        ("localhost", 5600),
        ("::1", 8765, 0, 0),
        ("192.0.2.1", 443),
        ("fixture.invalid", 443),
        "/run/user/1000/hypr/fixture.sock",
        "\0fixture-abstract",
        b"\0fixture-abstract",
    ],
)
def test_only_fixture_unix_paths_are_accepted(tmp_path, address, fixture_socket_guard):
    with pytest.raises(AssertionError, match="Gerçek ağ/runtime"):
        fixture_socket_guard(address, tmp_path)


def test_fixture_unix_path_allowed_but_escaping_symlink_rejected(tmp_path, fixture_socket_guard):
    fixture_socket_guard(str(tmp_path / "fixture.sock"), tmp_path)
    (tmp_path / "escape").symlink_to("/synthetic-outside")
    with pytest.raises(AssertionError):
        fixture_socket_guard(str(tmp_path / "escape/socket"), tmp_path)


@pytest.mark.parametrize("method", ["connect", "connect_ex"])
def test_loopback_calls_fail_before_connection(method):
    with socket.socket() as client, pytest.raises(AssertionError, match="Gerçek ağ/runtime"):
        getattr(client, method)(("127.0.0.1", 5600))


def test_dns_and_connection_helper_are_blocked():
    for action in (
        lambda: socket.getaddrinfo("fixture.invalid", 443),
        lambda: socket.gethostbyname("fixture.invalid"),
        lambda: socket.create_connection(("127.0.0.1", 8765)),
    ):
        with pytest.raises(AssertionError, match="Gerçek ağ/DNS"):
            action()


def test_home_and_runtime_are_temporary(tmp_path_factory, isolated_runtime):
    assert Path.home().is_relative_to(tmp_path_factory.getbasetemp())
    assert isolated_runtime.is_relative_to(tmp_path_factory.getbasetemp())
