#!/usr/bin/env python3
"""Zero-dependency offline verifier for packaging, Docker, release workflow, and update-key tooling.

Runs with `/usr/bin/python3 -I -S scripts/verify-packaging.py` both on the host and inside
`scripts/agent-safe-run.py`. Standard library only; never touches real user data or network.
"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import packaging_checks  # noqa: E402


def main() -> int:
    return packaging_checks.run_all()


if __name__ == "__main__":
    raise SystemExit(main())
