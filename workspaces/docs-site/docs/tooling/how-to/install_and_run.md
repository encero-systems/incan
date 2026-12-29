# Install and run Incan

## Install a published release

Open the [latest stable release](https://github.com/encero-systems/incan/releases/latest) and follow its installation instructions for your platform. Run `incan --version` in the shell where you will use Incan.

## Use the 0.6 preview

For a project that requires a specific 0.6 build, check the version before continuing. The latest stable release may be older than the preview used in this guide.

Find the matching build in [Incan releases](https://github.com/encero-systems/incan/releases). Use the launcher and toolchain archive from the same build for your host. If the build is unpublished, obtain both files from the build provider. A source checkout alone cannot supply them.

If you already have the matching launcher and archive for a development build, [install the archive](#install-a-toolchain-archive). For a signed release, verify the files first.

### Verify the release before running the launcher

Incan releases are signed with Sigstore by the GitHub Actions identity `https://github.com/encero-systems/incan/.github/workflows/release.yml@refs/tags/<tag>`, with issuer `https://token.actions.githubusercontent.com`.

Choose a tag from [Incan releases](https://github.com/encero-systems/incan/releases) and download the launcher, archive, and their matching `.sigstore.json` files. Set `tag` to the exact tag and `target` to `aarch64-apple-darwin` on Apple silicon or `x86_64-unknown-linux-gnu` on Linux x86-64. From the download directory, run the following with [Cosign](https://docs.sigstore.dev/cosign/system_config/installation/).

```bash
signer="https://github.com/encero-systems/incan/.github/workflows/release.yml@refs/tags/$tag"
verify_release_asset() {
  cosign verify-blob --bundle "$1.sigstore.json" \
    --certificate-identity "$signer" \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com \
    "$1"
}
verify_release_asset "incan-$target" && verify_release_asset "toolchain-$target.tar.zst"
```

Proceed after both commands report successful verification. For the archive installation below, rename the verified launcher to `incan`, make it executable, and rename the archive and its bundle to `toolchain.tar.zst` and `toolchain.tar.zst.sigstore.json`.

## Install a toolchain archive

--8<-- "_snippets/learning/install_toolchain.md"

The release installer verifies the archive signature, then checks Rust 1.98.0 and `rustc-dev` before unpacking. If a prerequisite is missing, the installer prints the `rustup` command to run. It verifies the staged driver against the local sysroot before publishing the toolchain.

A refusal before publication leaves the existing toolchain in place. If moving the staged toolchain into place or preparing it there fails, the installer attempts to restore the previous installation. Use a separate `INCAN_HOME` to test an archive in its own home.

## Create and exercise a project

Create `loaf.toml`, `src/main.incn` and `tests/test_main.incn` as shown in [Getting started](../tutorials/getting_started.md).

--8<-- "_snippets/learning/first_project_loop.md"

## Use a development checkout

--8<-- "_snippets/learning/development_toolchain.md"

## Pack an installed toolchain

```bash
incan toolchain pack toolchain.tar.zst
```

Packing includes the installed driver, Rust ABI caches, native dependencies, standard Loaves and registry closure. It rewrites paths for relocation and excludes the local sysroot. The destination extension selects tar, gzip or zstd compression.

To relocate an installed home, copy the complete directory and set `INCAN_HOME` to the copy. Do not carry checkout-only `INCAN_STDLIB` or `INCAN_SOURCE_ROOT` values into the installed invocation.

## Continue

- [Project configuration](../reference/project_configuration.md)
- [Oven](../explanation/oven_alpha.md)
