# Incan Toolchain npm Package

Incan is a statically typed, Pythonic programming language for writing clear high-level application code that compiles to native Rust. Learn more at [incan.io](https://incan.io).

This package provides `incan` and `incan-lsp` command shims for the Incan toolchain. The install itself is a small reference shim and runs no npm lifecycle script; the first `incan` invocation provisions the matching signed toolchain bundle for the current host from the GitHub release, exactly like the pip package. Later invocations reuse that installation.

```bash
npm install -g @incan/toolchain
incan --version
```

The command shims run the provisioned toolchain commands directly. The Incan 0.6 release qualifies Linux x64 and macOS arm64. The package does not install on Windows, where the release's installer runs as `powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1`; inside WSL it installs the Linux toolchain.

On first use, the bundled installer checks the release manifest and bootstrap with `shasum` or `sha256sum`. The verified bootstrap checks the archive's signature and installs the toolchain. It also checks the pinned Rust compiler and its components and prints the command to run if they are missing.

Run `install-incan` for an explicit install, or pass `--manifest` to use a mirror of the pinned host manifest and its release assets. Set `INCAN_NPM_TOOLCHAIN_HOME` and `INCAN_NPM_BIN_DIR` to choose the private home and command link directory.
