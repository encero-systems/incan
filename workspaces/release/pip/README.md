# Incan Toolchain Python Installer

Incan is a statically typed, Pythonic programming language for writing clear high-level application code that compiles to native Rust. Learn more at [incan.io](https://incan.io).

This package is a thin installer and command shim for the Incan toolchain. It provisions the matching signed host bundle through the native Incan installer. It installs the toolchain on Linux x64 and macOS arm64; on Windows its commands refuse and name the release's installer, `powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1`, and inside WSL it installs the Linux toolchain.

```bash
pipx install incan
incan --version
```

The command shims install the toolchain into a package-local cache on first use and use the release manifest pinned by this package version. If `pipx` warns that `~/.local/bin` is not on `PATH`, run `pipx ensurepath` or add that directory to your shell startup before calling `incan`. Set `INCAN_PIP_TOOLCHAIN_HOME` and `INCAN_PIP_BIN_DIR` to choose the private home and command link directory. Set `INCAN_TOOLCHAIN_MANIFEST` to use a mirror of the pinned host manifest and its release assets.

On first use, the bundled installer checks the release manifest and bootstrap with `shasum` or `sha256sum`. The verified bootstrap checks the archive's signature and installs the toolchain. It also checks the pinned Rust compiler and its components and prints the command to run if they are missing.
