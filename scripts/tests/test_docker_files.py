"""Static invariants of the Docker/VDS files (6.2, 6.3): files are parsed as text, nothing is run or fetched."""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
DOCKER = ROOT / "deploy" / "docker"

# The isolated runner does not mount deploy/ (SOURCE_ENTRIES), so these skip there.
needs_deploy = pytest.mark.skipif(not DOCKER.exists(), reason="deploy/ is not mounted in this runner")


def _read(name):
    return (DOCKER / name).read_text()


def _service(compose, name):
    match = re.search(rf"^  {name}:\n((?:    .*\n|\n)+)", compose, re.M)
    assert match, name
    return match.group(1)


@needs_deploy
def test_final_image_runs_as_a_non_root_user_with_a_vault_volume():
    final = _read("Dockerfile").split("\nFROM ")[-1]
    user = re.search(r"^USER (\S+)", final, re.M)
    assert user and user.group(1).split(":")[0] not in ("root", "0")
    assert 'VOLUME ["/data"]' in final
    assert "HEALTHCHECK" in final and "/health" in final
    assert "KAPI_ROLE=server" in final


@needs_deploy
def test_base_images_carry_version_tags_not_latest():
    images = re.findall(r"^FROM (\S+)", _read("Dockerfile"), re.M)
    images.append(re.search(r"^\s+image: (caddy\S+)", _read("compose.yaml"), re.M).group(1))
    assert len(images) == 3
    for image in images:
        tag = image.split("@")[0].partition(":")[2]
        assert tag and tag != "latest", image
    assert any(re.search(r":\d+\.\d+\.\d+", image) for image in images)


@needs_deploy
def test_only_caddy_publishes_ports():
    compose = _read("compose.yaml")
    kapi, caddy = _service(compose, "kapi"), _service(compose, "caddy")
    assert not re.search(r"^    ports:", kapi, re.M)
    assert re.search(r"^    expose:", kapi, re.M)
    assert re.findall(r'- "(\d+:\d+(?:/udp)?)"', caddy) == ["80:80", "443:443", "443:443/udp"]


@needs_deploy
def test_kapi_service_is_hardened_and_keeps_the_vault_in_a_named_volume():
    compose = _read("compose.yaml")
    kapi = _service(compose, "kapi")
    caddy = _service(compose, "caddy")
    assert "kapi-data:/data" in kapi
    assert re.search(r"^volumes:\n(?:  .*\n)*  kapi-data:", compose, re.M)
    for needle in ("read_only: true", "cap_drop: [ALL]", "no-new-privileges:true"):
        assert needle in kapi
    assert "read_only: true" in caddy
    assert "kapi-genel" not in kapi


@needs_deploy
def test_internal_network_and_trusted_proxy_match_caddy_address():
    compose = _read("compose.yaml")
    assert re.search(r"kapi-ic:\n    internal: true", compose)
    assert "KAPI_TRUSTED_PROXIES: 172.28.0.2" in compose
    assert "ipv4_address: 172.28.0.2" in compose


@needs_deploy
def test_no_secrets_in_the_sample_environment_or_compose():
    for text in (_read("env.ornek"), _read("compose.yaml")):
        assert not re.search(r"^\s*(?:KAPI_)?(?:PASSWORD|RECOVERY_KEY|TOKEN)\w*\s*[:=]", text, re.M | re.I)


@needs_deploy
def test_caddyfile_proxies_to_the_internal_service_only():
    caddyfile = _read("Caddyfile")
    assert "reverse_proxy kapi:8765" in caddyfile
    assert "{$KAPI_DOMAIN}" in caddyfile
    # A7: the access log (which would carry /v1/sync/read query strings) stays discarded
    assert re.search(r"^\s*log \{\s*output discard\s*\}", caddyfile, re.M)


def test_install_doc_states_the_restart_lock_risk():
    doc = (ROOT / "docs" / "DOCKER.md").read_text()
    assert "kilitli açılır" in doc and "panel" in doc
