"""Static invariants of the Docker/VDS files (6.2, 6.3): delegates to canonical `scripts/packaging_checks.py`."""

import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import packaging_checks as checks  # noqa: E402

needs_deploy = pytest.mark.skipif(not checks.DOCKER.exists(), reason="deploy/ is not mounted in this runner")


@needs_deploy
def test_docker_security_and_contract():
    checks.check_docker_security_and_contract()


def test_install_doc_states_the_restart_lock_risk():
    checks.check_docker_doc()
