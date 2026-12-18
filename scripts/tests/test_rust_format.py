"""rust-format.py output parsing on a synthetic `rustfmt --emit stdout` sample (no cargo)."""

import importlib.util
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "rust-format.py"


def _module():
    spec = importlib.util.spec_from_file_location("rust_format", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ROOT = Path("/work/kapi")
SAMPLE = (
    "/work/kapi/crates/a/src/lib.rs:\n\nfn a() {}\n\n"
    "/work/kapi/crates/a/tests/common/mod.rs:\n\n//! shared:\n\nfn c() {}\n\n"
    "/work/kapi/crates/a/tests/one.rs:\n\nmod common;\n\n"
    "/work/kapi/crates/a/tests/common/mod.rs:\n\n//! shared:\n\nfn c() {}\n\n"
    "/work/kapi/vendor/x/src/gen.rs:\n\nfn vendored() {}\n\n"
    "/work/kapi/crates/a/src/last.rs:\n\nfn last() {}\n"
)


def test_mod_files_printed_per_target_are_deduplicated():
    files = _module().parse_emit(SAMPLE, ROOT)
    assert files["/work/kapi/crates/a/tests/common/mod.rs"] == "//! shared:\n\nfn c() {}\n"
    assert len(files) == 4


def test_files_outside_crates_do_not_leak_into_the_previous_file():
    files = _module().parse_emit(SAMPLE, ROOT)
    assert not any("vendor" in path for path in files)
    assert files["/work/kapi/crates/a/tests/one.rs"] == "mod common;\n"
    assert files["/work/kapi/crates/a/src/last.rs"] == "fn last() {}\n"


def test_empty_output_yields_no_files():
    assert _module().parse_emit("", ROOT) == {}
