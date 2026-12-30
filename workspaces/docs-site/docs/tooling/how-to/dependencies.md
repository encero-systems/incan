# Manage dependencies

Oven builds local Loaf dependencies and the published registry sources pinned by the root project's lock. It also uses compatible compiled Loaves from the installed toolchain.

## Add a local Incan library

Point a dependency alias at its source project:

```toml
[project]
name = "pricing_app"
version = "0.1.0"

[project.scripts]
main = "src/main.incn"

[dependencies]
pricing = { path = "../producer" }
```

The producer has its own `loaf.toml` and `src/lib.incn`. Import its public API through `pub::pricing`. Build and run the consumer with explicit paths:

```bash
incan build src/main.incn
incan run src/main.incn
```

Oven prepares the active path libraries before the consumer. Their artifacts live under the consumer root's `target/incan/loaves/`.

## Add a Rust requirement

```bash
oven add crates-io/regex
```

`oven add` writes the dependency line with the newest version the registry publishes, then locks the project. Name the Loaf in full. `oven add regex` doesn't pick one: it lists every published Loaf named `regex` for you to choose from. You can also write the line yourself:

```toml
[dependencies]
regex = { loaf = "crates-io/regex", version = "1" }
```

Use a versionless source import when the manifest declares the dependency:

```incan
from rust::regex import Regex
```

The dependency key `regex` is the `rust::regex` import name. The `loaf` field is the package identity; any syntactically valid scope is accepted at intake. The requirement selects a compatible toolchain unit or a source version from a registered registry, including its features. Register a registry and lock the project as described below when the toolchain does not supply the Loaf. For a single source, inline requirements use `@ "VERSION"` and `with ["FEATURE"]`; they do not provision missing artifacts.

## Add a Loaf from a registered registry

Your toolchain brings its own compiled Loaves. For any other Loaf, or another version of one of these, register the registry that publishes it in `config.toml` in your Incan home, with the root key its operator gives you:

```toml
[registries.acme]
kind = "loaf"
trust = "require-signature"
id = "sha256:<digest of the root key's 32 raw bytes>"
root-keys = ["ed25519:<base64 public key>"]
endpoints = ["https://loaves.acme.example"]
```

Then `oven add acme/widgets` and `oven update` read that registry's signed index over HTTPS, and the lock records the source they select. These commands ask only registries you registered. One registry must publish every registry Loaf the project names, so `crates-io/regex` beside `acme/widgets` works only when `acme` publishes both. If your project is already locked from the toolchain's Loaves and `acme` isn't where they came from, the command stops and names the Loaf; remove `oven.lock` to select every version from `acme`.

After adding the Loaf, build and run the project normally:

```bash
oven build .
oven run .
```

The build takes the source version and archive digest from the root `oven.lock`, including the dependencies of that Loaf. An admitted source is reused without consulting the index; a missing source is fetched from the registry whose identity the lock records. The build does not select a newer version. Use `oven update` when you intend to change the selection. The [CLI reference](../reference/cli_reference.md#storage-policy) lists the registry configuration keys.

## Prepare registry sources for offline use

Save the project's lock and fetch its exact registry sources before disconnecting:

```bash
oven lock .
oven fetch .
oven build . --offline
oven run . --offline
```

`oven fetch [PATH]` defaults to the current directory and requires an existing root lock. It prepares the registry sources named by that lock without selecting versions or rewriting it. To check that those sources are already available in the selected Bakery, run `oven fetch . --offline`.

On `build`, `run` and `test`, `--offline` refuses a registry source missing from that Bakery and names its Loaf, version and the `oven fetch` remedy. Fetch the sources in the same home and Bakery that will build the project. Retained registry revocations still refuse a source, and an operator's explicit checkpoint age bound still applies; an advisory is reported without refusing the source build. These options govern registry source transfers, not the fetching of Git dependencies.

## Select optional behavior

Use `optional = true` on an edge and activate it from a package feature with `dep:ALIAS`. Dependency feature requests use `ALIAS/FEATURE`. See [Select package features](sdk_components_and_package_features.md).

## Lock the selected graph

Generate the root project's selected dependency graph:

```bash
oven lock .
```

The generated `oven.lock` records exact path, Git, registry-source and compiled-unit edges. Commit it with the manifest. To choose another version-selection mode, run `oven lock --versions newest .` or `oven lock --versions lowest-direct .`; later lock commands keep that mode.

An `untested lower bound` line means a requirement's lower bound names a version the registry does not publish, so the lock selected a later version and the bound itself was never tested. Raise the requirement's lower bound to the locked version when the project needs a tested bound.

Require an unchanged committed graph in a build:

```bash
oven build --locked .
```

A missing or stale lock is refused and names `oven lock`. Ordinary run, build and test commands resolve a missing or stale graph in memory. Use `oven lock` to save it.

## Raise a requirement

A newly published version never reaches your project on its own. Raise a requirement when you want it:

```bash
oven update crates-io/regex
```

`oven update` moves the requirement to the newest published version it already admits, so a requirement of `1` can rise to a later `1.x.y` but never to `2`. Then it locks the project again. Every other dependency keeps its locked version.

The name also selects other dependencies. A Git dependency's key resolves its tag or branch again, and the name of a local Loaf outside the workspace admits the current files of its directory, which is how edits to that Loaf reach your project. Neither changes `loaf.toml`; the lock records the new commit or digest. Without a name, `oven update` does all of this: it raises every registry requirement, resolves every Git dependency again and admits every such local Loaf again. The [CLI reference](../reference/cli_reference.md#oven-update) specifies the command.

## Check the lock for withdrawn packages

A registry can withdraw a version after you locked it: revoke it, publish an advisory against it, or record that its publisher yanked it. Ask for all of them:

```bash
oven audit
```

It exits `1` when a locked package is revoked or vulnerable, so a CI job can run it as its own step. Add `--deny yanked` to fail on yanked versions too. `oven update` moves the lock off every revoked version; `oven update NAME` does so for one Loaf that `loaf.toml` names and what it links. See [`oven audit`](../reference/cli_reference.md#oven-audit).

## Inspect the selection

```bash
oven describe-unit src/main.incn
```

The unit description lists active features, Loaves, Rust crates and native artifacts. `incan lock` remains an unknown command.

The [manifest reference](../reference/project_configuration.md) lists accepted fields and defaults.

## Prepare a Loaf for publication

Give the project a scoped name and SemVer version, registry dependencies, a license file and a README. List custom license paths in `[project] license-files` and a custom README path in `readme`. Save its current lock with `oven lock`, then prepare the archive:

```bash
oven publish . --dry-run
```

If verification reports a file that the Loaf reads while compiling but its archive omits, add that file to `[rust.source] inputs`, keeping any other inputs, and publish again. The diagnostic names the relative path and manifest. Check the prepared name, version and digest before sending the archive; a published name and version are permanent.

Publish from a workflow the registry recorded as a trusted publisher of the scope. This toolchain has no hosted transport, so the workflow prepares the release assets, attests every file `publication.comic` names, and attaches them to a release of the repository. The registry reads `publication.comic` from that release.

Use two jobs. `oven publish` builds the Loaf, which runs compile-time code of the Loaf and its dependencies, so the job that runs it gets no write permission and no identity. The second job has the publisher's identity and runs no code of the project. This example publishes `acme/widgets` when a version tag such as `v0.1.0` is pushed:

```yaml
name: publish
on:
  push:
    tags: ["v*"]
permissions: {}
jobs:
  prepare:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@v4
        with:
          persist-credentials: false
      # Install the toolchain here and put its bin directory on PATH.
      - run: echo "VERSION=${GITHUB_REF_NAME#v}" >> "$GITHUB_ENV"
      - run: oven publish --dry-run --output release
      - uses: actions/upload-artifact@v4
        with:
          name: release
          path: release/acme/widgets/${{ env.VERSION }}/
          if-no-files-found: error
  attest-and-release:
    needs: prepare
    runs-on: ubuntu-latest
    permissions:
      contents: write
      id-token: write
      attestations: write
    steps:
      - uses: actions/download-artifact@v4
        with:
          name: release
          path: release
      - uses: actions/attest-build-provenance@v3
        with:
          subject-path: |
            release/*.tar
            release/*.loaf
            release/closure.comic
      - run: gh release create "$GITHUB_REF_NAME" release/* --repo "$GITHUB_REPOSITORY"
        env:
          GH_TOKEN: ${{ github.token }}
```

The upload names the folder of the tagged version, so a tag that differs from the manifest's version stops the workflow. `publication.comic` itself needs no attestation. The command's `attest:` line names the files to attest; for `oven yank` that is the one `.yank.comic` file, attached with its `publication.comic`.

### Release compiled units

Compiled units come in a second release. `oven compile-closure` compiles a version from the registry's index, so the version must be in the index first.

1. Release the source Loaf as above and wait until the registry's index holds the version.
2. In a separate project, depend on this Loaf alone and save its lock. The closure states every registry Loaf of the lock it was compiled from, so the lock of a larger project would publish the names and versions of its other Loaves.
3. Compile that lock with [`oven compile-closure`](../reference/cli_reference.md#oven-compile-closure).
4. Check out the commit you released, and run `oven publish --dry-run --closure DIR --output release` with the same toolchain. The source Loaf must have the same bytes as in the first release; otherwise the units are refused. Read the `closure.comic also names:` line, if there is one, before you continue.
5. Attest and attach the files as above, under another tag on the same commit, such as `v0.1.0-units`. `VERSION` stays the Loaf's version, so the workflow of this release takes the suffix off the tag.

The compile and `oven publish` both run project code, so they belong in the job without the identity.

### Publish to a local mirror

A local registry mirror accepts `oven publish . --mirror DIR` instead. See [`oven publish`](../reference/cli_reference.md#oven-publish) for options, destinations and refusals.

## Prepare source inputs for copying and publication

Use paths relative to the containing C or Rust file for literal inputs, and keep the target inside the Loaf. Replace an input of the generated `oven.lock` with a separate authored file.

Use a path through the directories of selected files. Even a directory canceled by `..` needs a selected file beneath it to survive copying. The [archive explanation](../explanation/projects_today.md#source-archive-boundaries) describes this constraint.

For C inputs named by `#include_next`, `#embed`, `#import` or assembler `.incbin`, put the required files in a declared `include` directory. A computed include or an angle-bracket include also needs its files selected independently; declaring their include directory carries the complete tree. The [manifest reference](../reference/project_configuration.md#dependencies) gives the selection rules.

Rename a decomposed filename to its composed spelling before copying or publication. For example, replace `e` followed by a combining accent with the composed `é`. The [source-name rules](../reference/project_configuration.md#names-of-a-sources-files) give the full portable-name contract.

Feature inspection and editor requests use source trees already retained in the selected Bakery. If one is missing, fetch the registry sources explicitly with `oven fetch .` (or build once to prepare Git sources), then repeat the request. With a configured checkpoint age bound, refresh a missing or expired registry feed with `oven audit` before fetching or building.
