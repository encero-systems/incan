# Incan Toolchain Python Installer

Incan is a statically typed, Pythonic programming language for writing clear high-level application code that compiles to native Rust. Learn more at [incan.io](https://incan.io).

This package is a thin installer and command shim for the Incan toolchain. It provisions the matching signed host bundle through the native Incan installer.

```bash
pipx install incan
incan --version
```

The command shims install the toolchain into a package-local cache on first use and default to the release manifest that matches this package version. If `pipx` warns that `~/.local/bin` is not on `PATH`, run `pipx ensurepath` or add that directory to your shell startup before calling `incan`. Set `INCAN_PIP_TOOLCHAIN_HOME`, `INCAN_PIP_BIN_DIR`, or `INCAN_TOOLCHAIN_MANIFEST` when you need a custom cache location or manifest.

First use requires `jq` and `cosign` on `PATH` to admit the host package manifest. The native installer checks the pinned Rust compiler and its components and prints the command to run if they are missing.
