"""Command shims for the Incan toolchain Python package."""

from __future__ import annotations

import os
import sys
from pathlib import Path

from incan_toolchain import __release_version__


def _installer_script() -> Path:
    package = Path(__file__).resolve().parent
    bundled = package / "vendor" / "install-incan.sh"
    return bundled if bundled.is_file() else package.parents[2] / "install-incan.sh"


def _run_installer(args: list[str]) -> None:
    cache = Path(__file__).resolve().parents[2] / ".incan"
    env = {
        **os.environ,
        "INCAN_INSTALL_VERSION": __release_version__,
        "INCAN_HOME": os.environ.get("INCAN_PIP_TOOLCHAIN_HOME") or str(cache / "home"),
        "INCAN_BIN_DIR": os.environ.get("INCAN_PIP_BIN_DIR") or str(cache / "bin"),
        "INCAN_INSTALL_TOOLCHAIN_DIR": "",
    }
    os.execvpe("bash", ["bash", str(_installer_script()), *args], env)


def install() -> None:
    _run_installer(sys.argv[1:])


def incan() -> None:
    _run_installer(["--run", "incan", *sys.argv[1:]])


def incan_lsp() -> None:
    _run_installer(["--run", "incan-lsp", *sys.argv[1:]])


if __name__ == "__main__":
    if len(sys.argv) >= 2 and sys.argv[1] == "install":
        sys.argv.pop(1)
        install()
    if len(sys.argv) >= 2 and sys.argv[1] == "incan-lsp":
        sys.argv.pop(1)
        incan_lsp()
    incan()
