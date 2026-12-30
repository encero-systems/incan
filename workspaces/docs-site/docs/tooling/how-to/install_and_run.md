# Install and run Incan

## Install a published release

Open the [latest stable release](https://github.com/encero-systems/incan/releases/latest) and follow its installation instructions for your platform. Run `incan --version` in the shell where you will use Incan.

## Use the 0.6 preview

For a project that requires a specific 0.6 build, check the version before continuing. The latest stable release may be older than the preview used in this guide.

Find the matching build in [Incan releases](https://github.com/encero-systems/incan/releases). Use the launcher and toolchain archive from the same build for your host. If the build is unpublished, obtain both files from the build provider. A source checkout alone cannot supply them.

If you already have the matching launcher and archive for a development build, [install the archive](#install-a-toolchain-archive). For a signed release, verify the files first.

### Verify the release before running the launcher

Incan 0.6 releases are signed with Sigstore by the GitHub Actions identity `https://github.com/encero-systems/incan/.github/workflows/release.yml@refs/tags/<tag>`, with issuer `https://token.actions.githubusercontent.com`.

Once 0.6 is published, choose its tag from [Incan releases](https://github.com/encero-systems/incan/releases) and download the launcher, archive, and their matching `.sigstore.json` files. Set `tag` to the exact tag and `target` to `aarch64-apple-darwin` on Apple silicon or `x86_64-unknown-linux-gnu` on Linux x86-64. From the download directory, run the following with [Cosign](https://docs.sigstore.dev/cosign/system_config/installation/).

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

A local development build carries no release signer and may report `installing ARCHIVE unverified: this incan is a local build and carries no release signer`. This is an example of its warning wording, not a message contract: it installs without signature verification and records no signer. Use a release build when installing a signed published release.

If `oven lint` reports that the pinned Rust toolchain lacks clippy, add the component with the command it names, then install the Incan toolchain again. For Rust 1.98.0, the component command is `rustup component add --toolchain 1.98.0 clippy`. An installed toolchain uses the copy of the pinned Rust toolchain it took when it was installed, which is why adding the component alone does not update that copy.

On macOS, any installed version of Apple's macOS SDK will do; it need not match the SDK used to build the toolchain. Installing a toolchain whose native libraries record only SDK identity documents also works without an SDK. Install Xcode or Command Line Tools to build programs that link against Apple's macOS SDK.

A refusal before publication leaves the existing toolchain in place. If moving the staged toolchain into place or preparing it there fails, the installer attempts to restore the previous installation. Use a separate `INCAN_HOME` to test an archive in its own home.

If installation refuses a native library's earlier-form compiler receipt, install the archive with the toolchain that built it, or build the library again and pack the toolchain with the selected one.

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

If packing refuses a compiled registry entry with `OVEN-ADMISSION-PROFILE`, correct its recorded profile to one portable filename component, such as `release`, and publish the entry again before retrying the pack. If entries declare different profiles for the same companion file, publish each profile's artifacts in a separate directory. The [profile contract](../reference/cli_reference.md#incan-toolchain-pack-install-and-verify) defines the refusal.

To relocate an installed home, copy the complete directory and set `INCAN_HOME` to the copy. Do not carry checkout-only `INCAN_STDLIB` or `INCAN_SOURCE_ROOT` values into the installed invocation.

## Continue

- [Project configuration](../reference/project_configuration.md)
- [Oven](../explanation/oven_alpha.md)
