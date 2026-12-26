"""Command shims for the Incan toolchain Python package."""

from __future__ import annotations

import os
import sys
from pathlib import Path


# The bundled installer is a bash program. Windows has no bash of its own, and where WSL is installed `bash` starts it,
# which would install the Linux toolchain inside WSL. Windows installs with the release's install.ps1.
_WINDOWS_REFUSAL = (
    "install-incan: this package installs the toolchain on macOS and Linux; on Windows, run the release's installer "
    "with powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1, or install this package inside WSL\n"
)


def _run_installer(args: list[str]) -> None:
    if os.name == "nt":
        sys.stderr.write(_WINDOWS_REFUSAL)
        raise SystemExit(1)
    cli = Path(__file__).resolve()
    installer = cli.parent / "vendor" / "install-incan.sh"
    cache = cli.parents[2] / ".incan"
    env = {
        **os.environ,
        "INCAN_HOME": os.environ.get("INCAN_PIP_TOOLCHAIN_HOME") or str(cache / "home"),
        "INCAN_BIN_DIR": os.environ.get("INCAN_PIP_BIN_DIR") or str(cache / "bin"),
        "INCAN_INSTALL_TOOLCHAIN_DIR": "",
    }
    os.execvpe("bash", ["bash", str(installer), *args], env)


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
