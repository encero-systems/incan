# Verify an installed release toolchain

Release qualification starts from the immutable host bundle in `build-toolchain.comic`, builds the selected checkout's compiler and complete shipped closure, and verifies the candidate directly and through a fresh installation. Installing the released toolchain is a seed selection; it is not evidence that the checkout compiler passed. DD-0010's fixed-point mode becomes a required release-workflow stage once the separate reproducibility work lands.

## Installed verification

`scripts/verify_installation.incn` verifies an already installed toolchain. It builds this checkout's contract runner, runs the committed Oven test inventory and every production Loaf's Rust-facet suite, and runs all eight contract families once. The census runs with the installed language server, and its `graph/incan/relationships` case, which drives that server live, must pass. The census is complete only when it contains one final total, unique result keys, and every family. Every key in `pass-baseline.txt` must remain `PASS`; existing failures remain visible without weakening that lower bound.

```sh
incan run scripts/verify_installation.incn -- target/release-verification --jobs 2 --timeout 120
```

The selected installation comes from `INCAN_HOME`; `INCAN_LSP` may select its matching server. Each invocation creates and retains one `run.*` evidence directory below the supplied output. It contains the compiler, Oven, Rust-facet, LSP, and contract logs; input digests; the Oven test totals `oven-tests.comic`; the census counts `counts.comic`; and the summary. The supported release hosts are macOS arm64 and Linux x86_64. The release workflow takes its hosts from one table, each with its runner, target and program suffix, and runs a host only when `build-toolchain.comic` pins a seed for it: Windows x86_64 (`x86_64-pc-windows-msvc`, whose programs are `incan.exe` and `incan-lsp.exe`) joins when its line is added there, and the release bootstrap then carries `install.ps1` for it beside `install.sh`, run as `powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1`. CI's Windows job is switched on by the same line.

The composite install action performs only work that must happen before an Incan command exists: read the checked-in target pin, install Rust 1.98.0 with `rustc-dev`, pull the immutable OCI bundle with oras, install its archive, and export the installed commands. Any requested verification then runs the Incan program above.

## Release qualification

`scripts/relink_start/release.incn` creates a clean detached checkout of a full source SHA and builds the candidate without publishing it. The released Oven that runs the program and the toolchain under `INCAN_HOME` are the seed. Worker and timeout choices are arguments, and the fixed-point gate is explicit:

```sh
incan run scripts/relink_start/release.incn -- "$(git rev-parse HEAD)" target/release \
  --prove-fixed-point --jobs 6 --timeout 600
```

A release is signed keylessly from the release workflow's identity (DD-0016), in a job that holds the signing token and runs only `cosign`, so the workflow invokes the program twice around that job. The first invocation adds `--stamp-signer`: it stamps `scripts/release-signer.json` into the `incan` it ships, carries the file in the toolchain it packs, and leaves out installed verification, because a stamped `incan` installs only a signed release; its receipt ends in phase `packed`. The second invocation is `--verify-installed BUNDLE`, where `BUNDLE` holds `toolchain.tar.zst`, `incan` and `incan-lsp`, each with its `ASSET.sigstore.json`: it builds nothing, installs the signed bundle with its stamped `incan`, and runs the seed census and installed verification. The two options exclude each other. Without either, the program builds an unstamped `incan`, says so in one line, and runs every phase; that is every local qualification.

The seed builds only the conductor and the support helper. Both link the seed's installed native crates, and the seed links such a crate only into builds of the sources it was built from. When the source changes one of those crates (`loaves/kernel/incan_lang`), pass `--seed-source SEED_SHA`, the commit the seed was built from: the two seed-built tools then take that crate's sources from the seed's commit and everything else from the source SHA. Every later step, and so every shipped artifact, builds the source SHA alone.

The program builds the source support closure, checked bootstrap interfaces, compiler, runtime, standard Loaves, Oven, language server, and contract runner. It writes the typed receipt `receipt.comic` (`incan.ReleaseReceipt.v2`; a stage receipt of another version is refused with the step that writes it again), `timings.tsv`, one retained log per phase, `bundle/{incan,incan-lsp,toolchain.tar.zst}`, and `ci/run.*/` installed-verification evidence. While a phase runs, the receipt says `running` and has not exited; a failure makes it a refused receipt naming that phase, and a run that died leaves the running one. The receipt also says whether the Oven tests read the registry's own staged feed whole. A local release stages that feed for its build, the run that verifies a signed bundle stages it for its tests and is refused when it was not read, and a pull request's run on the pinned bundle records that it was not. Normal qualification omits `--prove-fixed-point`; release workflows pass the flag because a published release must reproduce DD-0010's driver, runtime, lowering, standard-library floor, Oven, and runner bytes.

The seed census is read back instead of run when a finished census of the same toolchain over the same inputs is stored: the seed's `incan`, `incan-lsp` and installed `toolchain.json` digests, the git trees of `workspaces/contracts/fixtures`, `workspaces/contracts/src` and `loaves/stdlib`, the runner's `loaf.toml`, the timeout and the family set. `--reference-cache DIR` names the store; without it the store is the seed home's `cache/release-reference`. A release stores its own reference run there once it has finished, and its installed census under the installed candidate's digests, so the next release seeded by this bundle reads that census back. Every entry is written whole in one rename and names its origin; a reuse is named in `timings.tsv` (`reference-cache-hit/RELEASE/SHA`), in `reference-origin.comic`, and in the receipt's `reference_release`, `reference_source_sha` and `reference_census`. The installed census differs from a run in the seed home in three ways that decide no outcome when the key matches: it reads the shipped standard sources where the seed run names the source tree's, which are the same bytes when the stdlib tree matches; it runs at the release's jobs where the seed run takes half of them; and its runner is built debug where the seed runner is built release.

The candidate census must have the same case keys as the seed census over the same committed fixture tree, preserve every seed PASS, and preserve the committed baseline. A fresh installation at another source, home, and Rust-sysroot path must reproduce every direct candidate outcome. Linux additionally pulls the pinned Clang artifact with oras and unpacks it through Incan libraries; macOS evidence does not establish that branch.

The toolchain version directory is named by the line's version because that is the installed release identity, not an orchestration name.

## Publication

Publication is a separate maintainer operation. After every native host the pin names passes release qualification, authenticate oras and run, with one `TARGET ARCHIVE OVEN LSP` group per host:

```sh
incan run scripts/publish_build_toolchain.incn -- \
  COMMIT aarch64-apple-darwin MAC_ARCHIVE MAC_OVEN MAC_LSP x86_64-unknown-linux-gnu LINUX_ARCHIVE LINUX_OVEN LINUX_LSP
```

The program refuses a host the pin does not name, a host given twice and a pinned host without a bundle. It validates every complete bundle before publishing any, pushes each annotated OCI artifact once, reads the digest returned by that push, and atomically rewrites `build-toolchain.comic` only after every push succeeds. It does not change repository variables. A failed later push can leave the earlier immutable artifacts present, but the checked-in pin remains unchanged.

## Baseline maintenance

`pass-baseline.txt` is measured evidence, not a desired-result list. Preserve its keys when updating it and investigate any lost key before removal. `oven-tests.txt` is likewise the exact expected passing test-id set for the installed release gate. `oven-tests-only-on.txt` declares each id that runs only on some hosts, as the id, a tab and its comma-separated hosts; the gate does not expect that id on any other host, and an id it names must be in `oven-tests.txt`. Linux and macOS share the same minimum semantic baseline; each host still requires native release evidence.
