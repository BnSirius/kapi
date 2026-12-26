"""Static checks of the packaging files (7.5a): delegates to canonical `scripts/packaging_checks.py`.

No package manager, no network: files are parsed, and the archive script runs on fake binaries.
"""

import shutil
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import packaging_checks as checks  # noqa: E402


def test_the_packaged_unit_is_the_template_rendered_for_a_system_install():
    if not (checks.PACKAGING / "systemd/kapi.service").exists():
        pytest.skip("the template is a link into crates/, which this runner does not mount")
    checks.check_packaging_systemd_unit()


def test_package_type_markers_hold_exactly_their_word():
    checks.check_packaging_markers()


def test_the_entries_start_the_core_launcher_and_never_kapi_tray():
    checks.check_packaging_xdg_and_icon()


def test_the_aur_packages_and_install_hook_are_valid():
    checks.check_packaging_aur()


def test_the_bundle_config_places_the_files_and_names_the_binary():
    checks.check_packaging_tauri_bundle()


def test_the_release_workflow_signs_fail_closed_with_pinned_actions():
    checks.check_release_workflow()


@pytest.mark.skipif(not shutil.which("strip"), reason="strip not available")
def test_the_archive_script_builds_the_core_and_desktop_tarballs():
    checks.check_package_release_script()
