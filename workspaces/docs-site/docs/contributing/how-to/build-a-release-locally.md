# Build and verify a release locally

Use this procedure to produce the toolchain archive for your host from one commit and verify it as an installed toolchain, on your own machine. It is the same program CI runs, so a local run answers the same question without a push.

## Before you start

- **An installed seed toolchain.** The release is built by an installed toolchain, never by the checkout. Select it with `INCAN_HOME`; it must contain `bin/incan` and `bin/incan-lsp`. Set `INCAN_LSP` when the language server lives elsewhere. [Install and run](../../tooling/how-to/install_and_run.md) shows how to install a toolchain archive.
- **Rust 1.98.0 with `rustc-dev`.** Installing the seed already requires it.
- **`git`, `tar` and `zstd` on `PATH`, and `oras` on Linux.** The release clones with `git` and packs and installs the archive with `tar` and `zstd`. On Linux it also pulls the pinned Clang toolchain with `oras`; macOS uses the machine's Xcode instead.
- **A commit.** The release clones the exact commit you name and builds that. Uncommitted changes are not part of it.
- **A new output directory**, or the output of a run you continue (see [Continue a stopped run](#continue-a-stopped-run)). Any other existing directory is refused.
- **A clean environment.** Leave `INCAN_STDLIB` and `INCAN_SOURCE_ROOT` unset. They select checkout sources, which is the opposite of what this procedure verifies. The one exception is a seed installed from the published `0.6.0-dev.8` archive, which ships no standard sources: set `INCAN_STDLIB` to the checkout's `loaves/stdlib` so that seed can run at all.

## Run the release

From the repository root:

```sh
incan run scripts/relink_start/release.incn -- "$(git rev-parse HEAD)" /path/to/new/output
```

The commit must be written as its full lowercase SHA, which `git rev-parse` prints.

Options:

- `--jobs N` and `--timeout SECONDS` set the process budgets: how many cases and builds run at once, and how long one step may run before the release stops it. The defaults are 4 and 3600. The timeout default fits the longest step the release runs, the support-tool build, which takes about 20 minutes on a Mac and longer on Linux; the release workflow passes the same value. A step that times out is stopped together with the build work it handed to its home's engine, so nothing it started keeps running.
- `--prove-fixed-point` rebuilds the toolchain with itself twice more and requires the second and third generations to be byte-identical. Release production uses it; an ordinary check can leave it out, because it builds two more generations.
- `--link-owner DIR` names one local compiler directory for registry Loaves whose C objects were recorded with a compiler this host does not have. Without it such a release stops and names the option. A published seed of 0.6.0-dev.16 or earlier takes no such directory when it recompiles registry Loaves whose pins moved. The release prints the compiler owner of each native library in the registry it ends with, inherited units included, and keeps the list in `native-link-owners.txt` beside its step logs.
- `--keep-trees` keeps the work trees that a passing run otherwise removes after measuring them.

The program exits `0` and prints `release receipt:` with the receipt's path when the release qualifies. It exits `1` when a phase refuses the release, and `2` when the arguments are wrong.

## Continue a stopped run

A run that stopped, refused or timed out can continue on its own output. Start the same command again, with the same commit, the same seed (`INCAN_HOME`), the same options and the same `INCAN_BAKERY` setting. The release skips every step that completed and runs the first one that did not, from its start. `--jobs` and `--timeout` may differ: they bound processes and change nothing the release produces.

- The recorded steps are, in order: `source-providers` (checkout, seed home, source closure and the seed census), `candidate-compiler`, `bundle`, and `fixed-point` when the proof runs before installed verification. Installed verification continues by gate, as below; everything after it runs again.
- A step counts as completed only by the record it writes at its end, in `steps/`; a folder a step left behind is never trusted. Before a step runs again, the files its stopped attempt left are removed. Compiled units in the build Bakery stay, so the step reuses what its stopped attempt already built.
- When the commit, the seed or an option differs from the recorded run, the release refuses and names each difference with both values. An output whose release completed is refused too.
- Installed verification records its installation and each gate that passed in `steps/gates/`, bound to the run, the installed bundle's digest and the digest of every output of the gate that the release reads. A continued run keeps the installed home, the verification checkout and the evidence directory while the installation's record holds, and starts only the gates without a trusted record: one that failed, one that was stopped, or one whose recorded output is missing or changed. The gates keep their order, one at a time on a small host. When the installed home or the checkout changed, the archive is installed again and every gate runs.
- The receipt of a continued run says by itself that it continued: it names each step record it reused and each installed-verification gate it reused, with the digest of each record.

A run started with `--verify-installed` or `--verify-pinned` records one step, `adopted-bundle`, with the archive's digest, once the seed census has joined. It continues only with the same bundle path and archive bytes, and refuses otherwise; the pin is the commit's. On a continuation the checkout and the adoption run again from a clean state and the seed census comes from the reference cache; its installed-verification gates continue as on a source build.

## Use an intermediate toolchain as the seed

1. Select the published seed pinned by the stage commit and run `incan run scripts/relink_start/release.incn -- STAGE /path/to/stage-output --build-stage`. The stage builds its closure, packs the archive, and installs it in `stage-output/verification-home`. Its `stage-installed` receipt records the archive and installed identities.
2. In the top commit's `build-toolchain.comic`, set `stage_source` to the full stage commit and `stage_<target>` to that host's archive digest with the `sha256:` prefix. Keep the published seed pin for that host.
3. Set `INCAN_HOME` to the stage's `verification-home` and run `incan run scripts/relink_start/release.incn -- TOP /path/to/top-output --stage-seed-release /path/to/stage-output --prove-fixed-point`. The top authenticates the stage and runs its fixed point and installed gates.

## What the release does

1. Clones the commit and prepares a fresh home bound to the seed.
2. Builds the compiler, runtime, standard Loaves, Oven and the language server from that source.
3. Packs the archive.
4. Runs the contract census with the seed, which defines the cases and the outcomes that must be kept.
5. Installs the archive into a second home and verifies that installation: relocation, Oven tests, the Rust facets, driver integration, the language server, the contract census and memory.

## What you get

Everything is written below the output directory:

| Path | Content |
| --- | --- |
| `bundle/incan`, `bundle/incan-lsp`, `bundle/toolchain.tar.zst` | The release for your host |
| `receipt.comic` | The typed receipt: outcome, phase, counts, Oven test totals, digests, installed identity, and the step and gate records a continued run reused; it says `running` while a phase works, and a failed phase leaves a refused receipt |
| `timings.tsv` | Elapsed time per release phase |
| `ci/run.*/memory.tsv` | Installed-verification memory observations |
| `steps/*.comic` | The record of each completed step |
| Per-phase logs | The complete output of each phase |
| `ci/run.*/` | Evidence from verifying the installed archive |

To try the result by hand, copy `bundle/incan` and `bundle/incan-lsp` into the `bin` directory of a new home, select that home with `INCAN_HOME`, and run `incan toolchain install` on `bundle/toolchain.tar.zst`.

## When a checkout is not the place to verify

A command run from a development setup reads standard sources from the checkout. That proves the sources. It does not prove what an archive installs.

Some defects exist only in the installed form: a file the archive does not ship, a path that stops resolving once the toolchain is moved, an artifact built for a different profile. No run against checkout sources can see them. Verify against an installed archive when a change touches:

- what the archive contains or how it is packed and installed;
- how the standard Loaves or their compiled artifacts are found;
- paths recorded in anything the toolchain reads back later.

To verify a toolchain that is already installed, without building one, run the verification step alone:

```sh
INCAN_HOME=/path/to/installed/home incan run scripts/verify_installation.incn -- /path/to/new/evidence
```

It refuses an installation that ships no standard sources, so it cannot fall back to the checkout's.

## See also

- [Toolchain release design](../explanation/toolchain_release_design.md) explains why releases are built this way.
- `scripts/README.md` in the repository lists every release and verification program.
