---
title: Oven
hide:
  - toc
  - navigation
---

<!-- markdownlint-disable MD033 -->

<section class="inc-oven-hero" aria-labelledby="oven-hero-title" markdown="1">

<div class="inc-oven-hero__copy" markdown="1">

<p class="inc-oven-hero__kicker">Incan's project command</p>

<h1 id="oven-hero-title"><span>Oven builds </span><span>Incan projects.</span></h1>

<p class="inc-oven-hero__lead">Oven is the project command of the Incan language, and it is written in Incan. One installed program answers as <code>oven</code> and as <code>incan</code>. It checks, runs, tests and builds native programs through the pinned Rust compiler, with no Cargo and no generated Rust project.</p>

<div class="inc-oven-hero__actions" markdown="1">
[Try a first session](#first-session){ .md-button .md-button--primary }
[Look up commands](../reference/cli_reference.md){ .md-button }
</div>

<p class="inc-oven-hero__truth"><strong>Incan 0.6 is in development.</strong> See <a href="#current-alpha-boundary">what works today and what does not</a>.</p>

</div>

<div class="inc-oven-hero__image" role="img" aria-label="An alpaca baker tending a glowing oven in a mountain workshop"></div>

</section>

<nav class="inc-oven-local-nav" aria-label="Oven page sections">
<span class="inc-oven-local-nav__label">Explore Oven</span>
<span class="inc-oven-local-nav__links">
<a href="#first-session">First session</a>
<a href="#project-toolchain-and-bakery">Project and storage</a>
<a href="#normal-commands">Commands</a>
<a href="#why-oven-exists">Why Oven</a>
<a href="#source-packages-and-compilation">How a build flows</a>
<a href="#installed-toolchain-boundary">Installed toolchain</a>
<a href="#current-alpha-boundary">Today</a>
<a href="#where-to-go-next">Next</a>
</span>
</nav>

<section class="inc-oven-route" aria-labelledby="oven-route-title">

<div class="inc-oven-section-heading">
<h2 id="oven-route-title">Three ways in</h2>
<p>Start with the page that matches your question.</p>
</div>

<div class="inc-oven-route__grid">

<a class="inc-oven-route__card inc-oven-route__card--developer" href="../../tutorials/getting_started/">
<span class="inc-oven-route__icon"><img src="../../../shared/incapunk/icons/rocket.svg" alt="" aria-hidden="true"></span>
<span class="inc-oven-route__number">TRY IT</span>
<strong>Getting started</strong>
<span>Install a toolchain, write a small project, test it and build a native executable.</span>
<em>Follow the tutorial →</em>
</a>

<a class="inc-oven-route__card inc-oven-route__card--maintainer" href="../../reference/cli_reference/">
<span class="inc-oven-route__icon"><img src="../../../shared/incapunk/icons/terminal.svg" alt="" aria-hidden="true"></span>
<span class="inc-oven-route__number">LOOK IT UP</span>
<strong>Commands</strong>
<span>Every command and option of <code>oven</code> and <code>incan</code>, with defaults and exit codes.</span>
<em>Open the CLI reference →</em>
</a>

<a class="inc-oven-route__card inc-oven-route__card--operator" href="../../how-to/dependencies/">
<span class="inc-oven-route__icon"><img src="../../../shared/incapunk/icons/package.svg" alt="" aria-hidden="true"></span>
<span class="inc-oven-route__number">USE PACKAGES</span>
<strong>Dependencies</strong>
<span>Add a local Incan library or a Rust crate, and lock the graph your project selected.</span>
<em>Manage dependencies →</em>
</a>

</div>

</section>

<section id="first-session" class="inc-oven-architecture" aria-labelledby="oven-session-title" markdown="1">

<div class="inc-oven-section-heading">
<h2 id="oven-session-title">A first session</h2>
<p>Create a project, check it, run it, test it and build it.</p>
</div>

**Install first.** Incan 0.6 has not shipped as a release, and the one-line installer at `incan.io` follows shipped releases. This session needs a 0.6 development toolchain: an `incan` executable and a toolchain archive from the same build for your host, together with Rust 1.98.0 and its `rustc-dev` component. If [Incan releases](https://github.com/encero-systems/incan/releases) lists a 0.6 development build for your host, [Install and run Incan](../how-to/install_and_run.md) shows how to verify and install it.

```bash
oven new hello
cd hello
oven check src/main.incn
oven run src/main.incn
oven test tests/test_main.incn
oven build src/main.incn
```

| Command | What it does |
| --- | --- |
| `oven new hello` | Creates the directory `hello` with a `loaf.toml` manifest, a small program in `src`, a starter test, a README and a `.gitignore`. |
| `oven check` | Checks the source without producing an executable. |
| `oven run` | Compiles the program and runs it. The starter program prints `Hello from hello!`. |
| `oven test` | Compiles the tests and runs each one in its own process. |
| `oven build` | Writes a native executable under `target/incan/debug/bin/`. Add `--profile release` for a release build. |

Run the commands again and Oven reuses the executables that did not change. The tests still run every time. To write the project files by hand instead, follow [Getting started](../tutorials/getting_started.md).

</section>

<section class="inc-oven-architecture" aria-labelledby="project-toolchain-and-bakery" markdown="1">

<div class="inc-oven-section-heading">
<h2 id="project-toolchain-and-bakery">Your project, toolchain and Bakery</h2>
<p>Project files describe your program. The installed toolchain supplies the tools. The Bakery keeps reusable build work.</p>
</div>

Creating a project gives you files to author; it does not install a compiler. The installed toolchain supplies Oven, the native driver and compiled standard packages. Both command names, `oven` and `incan`, select that installation from the Incan home, the directory that holds your installed toolchains. [Install and run Incan](../how-to/install_and_run.md) explains how to set it up.

| Part | Its role |
| --- | --- |
| Incan source and `loaf.toml` | The code you author and the manifest that declares the project's identity and dependencies. |
| `oven.lock` | The recorded dependency selection, written by dependency and lock commands. Ordinary checks and builds read it without rewriting it. |
| `target/incan/` | The project's generated executables and build views. These are outputs of the authored inputs. |
| Bakery | Oven's store of reusable build records and payload files, shared by projects using the same store. It lives in the Incan home unless `INCAN_BAKERY` or storage configuration selects another location. |

The Bakery lets Oven keep prepared work between commands; the project's output directories provide the files you run. Source edits remain the inputs to the next build. [Projects and Loaves](projects_today.md) explains preparation and reuse, and [Build artifact storage](generated_build_storage.md) maps the generated locations.

</section>

<section id="normal-commands" class="inc-oven-mechanic inc-oven-mechanic--commands" aria-labelledby="oven-commands-title">
<header>
<span>Everyday use</span>
<h2 id="oven-commands-title">Normal commands</h2>
<p>Four commands carry most of the work. <code>incan run</code>, <code>incan check</code>, <code>incan test</code> and <code>incan build</code> perform the same project operations. Formatting and compiler explanations belong to <code>incan</code>; locks, dependencies and new projects belong to <code>oven</code>.</p>
</header>
<div class="inc-oven-command-stack" role="group" aria-label="Normal Oven commands">
<code><span>$</span>oven check</code>
<code><span>$</span>oven run</code>
<code><span>$</span>oven test</code>
<code><span>$</span>oven build</code>
</div>
<div class="inc-oven-mechanic__explain">
<strong>The path is optional inside a project.</strong>
<p>Run, check and build select the Loaf at or above the current directory when no path is supplied. Test defaults to the current directory. See the <a href="../../reference/cli_reference/#usage">CLI reference</a>. Format takes files or trees. Standard packages are ordinary Loaves supplied by the installed toolchain. Path dependencies are prepared before their consumers.</p>
<p>Oven reuses unchanged executables, and its engine keeps each bakery's prepared records between commands. Test execution remains fresh. Its <code>reason</code> records in the <a href="../../reference/cli_reference/#tracing">tracing</a> channel explain reuse and rebuild decisions.</p>
<details class="inc-oven-detail">
<summary>Rust procedural-macro tests</summary>
<p>For Rust procedural-macro tests, the macro library retains its host-domain identity. Test runtime dependencies retain their target-domain identity, allowing the test consumer to use the installed runtime without replacing its support generation.</p>
</details>
</div>
</section>

<section id="why-oven-exists" class="inc-oven-thesis" aria-labelledby="oven-thesis-title">
<header>
<span>Why Oven exists</span>
<h2 id="oven-thesis-title">One program owns the project.</h2>
<p>Oven alone owns manifests, dependency resolution and locks, feature selection, preparation and reuse. The compiler receives an explicit description of what to compile, so it never resolves the project a second time or keeps a second store.</p>
</header>
<div class="inc-oven-thesis__grid">
<article><span>Packages</span><strong>A Loaf keeps the contract with the code.</strong><p>A Loaf is Incan's package. It holds checked declarations, retained bodies and native artifacts together, and the standard packages are ordinary Loaves too.</p></article>
<article><span>Toolchain</span><strong>The toolchain carries its dependencies.</strong><p>Standard packages and registry Loaves arrive compiled with the installed toolchain. A missing package is an error, not an automatic download.</p></article>
<article><span>Rust</span><strong>Rust crates work without Cargo.</strong><p><code>oven add crates-io/regex</code> records the requirement and locks the project. Incan source then imports it with <code>from rust::regex import Regex</code>.</p></article>
</div>
<p class="inc-oven-thesis__conclusion"><strong>Unchanged work is reused, and a rebuild has a reason.</strong> A file that nothing imports does not rebuild a program. When Oven compiles, reuses or refuses a unit, its <a href="../../reference/cli_reference/#tracing">trace</a> records why.</p>
</section>

<section class="inc-oven-architecture" aria-labelledby="source-packages-and-compilation" markdown="1">

<div class="inc-oven-section-heading">
<p class="inc-oven-section-heading__kicker">How a build flows</p>
<h2 id="source-packages-and-compilation">Source, packages and compilation</h2>
<p>Oven reads projects, describes units and invokes the installed native compiler.</p>
</div>

An authored project has Incan source and a `loaf.toml`. Oven resolves active dependencies and features into a unit description. The compiler checks that unit, lowers Body IR and produces native machine code through the pinned Rust compiler. No generated Rust project or Cargo invocation lies on this path.

<ol class="inc-oven-proof-story" aria-label="How a library reaches the program that uses it">
<li><span>Producer</span><strong>Build the library.</strong><p>A library publishes its public contract, retained bodies and native artifacts.</p></li>
<li><span>Artifact set</span><strong>Keep the parts together.</strong><p>Checked sidecars stay with their native implementation.</p></li>
<li><span>Consumer</span><strong>Use the library.</strong><p>A declared dependency supplies the public namespace and implementation.</p></li>
</ol>

<div class="inc-oven-evidence" role="group" aria-labelledby="oven-evidence-title">
<header>
<span>Look inside</span>
<h2 id="oven-evidence-title">Ask Oven what it did</h2>
<p>Each question about a build has a command or a setting that answers it.</p>
</header>
<div class="inc-oven-evidence__grid">
<article><img src="../../../shared/incapunk/icons/workflow.svg" alt="" aria-hidden="true"><span><b>Inputs</b><strong>What goes into this build?</strong><small><code>oven describe-unit src/main.incn</code> lists the active features, Loaves, Rust crates and native artifacts.</small></span></article>
<article><img src="../../../shared/incapunk/icons/eye.svg" alt="" aria-hidden="true"><span><b>Decisions</b><strong>Why did it compile again?</strong><small>Set <code>INCAN_ENGINE_TRACE</code> to an existing directory. Its <code>reason</code> records say why each unit was compiled, reused or refused.</small></span></article>
<article><img src="../../../shared/incapunk/icons/database-arrow-right.svg" alt="" aria-hidden="true"><span><b>Storage</b><strong>What is kept on disk?</strong><small><code>oven bakery status</code> reports where the stored bytes are and why they remain. <code>oven bakery gc</code> removes what no project uses any more.</small></span></article>
</div>
</div>

</section>

<section class="inc-oven-architecture" aria-labelledby="installed-toolchain-boundary" markdown="1">

<div class="inc-oven-section-heading">
<h2 id="installed-toolchain-boundary">Installed-toolchain boundary</h2>
<p>What a build needs on your machine, and what it does when something is missing.</p>
</div>

A build requires the matching driver, local Rust sysroot and compiled dependency artifacts for its profile. A missing package is an error, not an automatic download. Toolchain packing and installation transfer the native closure between compatible hosts.

<details class="inc-oven-detail" markdown="1">
<summary>How compiled registry dependencies are selected</summary>

Oven selects compiled registry dependencies together as one producer graph. Each selected artifact pins the exact dependency entries recorded by its producer; compatible versions and feature supersets alone do not establish that two artifacts can link together. Older artifacts whose closure records omit those edges use retained readings of the pinned compiler's crate metadata. Multiple coherent choices without an exact producer selection are reported as an ambiguous registry closure.

</details>

</section>

<section id="current-alpha-boundary" class="inc-oven-cargo" aria-labelledby="oven-today-title">

<div class="inc-oven-cargo__compare">
<p>Oven today</p>
<h2 id="oven-today-title">What to expect from 0.6</h2>
<div class="inc-oven-cargo__intro">Incan is in beta, and 0.6 is still in development. The getting-started tutorial is verified with 0.6.0-dev.16. Expect some surfaces to change.</div>
<div class="inc-oven-cargo__table" role="table" aria-label="What Oven supports and where it stops">
<div role="row"><span role="columnheader">Supported</span><b role="columnheader">Area</b><span role="columnheader">Limit</span></div>
<div role="row"><span role="cell">macOS on Apple silicon and Linux on x86-64.</span><b role="cell">Hosts</b><span role="cell">Release archives are built for these two hosts only.</span></div>
<div role="row"><span role="cell">Local Loaves, Loaves in Git repositories, and registry Loaves.</span><b role="cell">Packages</b><span role="cell">The installed toolchain must already carry a registry Loaf.</span></div>
<div role="row"><span role="cell">The <code>debug</code> and <code>release</code> profiles.</span><b role="cell">Profiles</b><span role="cell">Each profile needs its own compiled standard packages.</span></div>
<div role="row"><span role="cell">The <code>--target</code> option builds for another platform.</span><b role="cell">Targets</b><span role="cell">The release must list the target, and its support must be installed.</span></div>
</div>
</div>

<div class="inc-oven-capabilities" role="group" aria-label="What works today">
<p>Works today</p>
<strong>The project loop</strong>
<ul><li>Create, check, run, test and build a project</li><li>Workspaces with several members</li><li>A committed <code>oven.lock</code>, enforced with <code>--locked</code></li><li>Rust crates and Rust unit tests in a Loaf</li></ul>
<a href="../../tutorials/getting_started/">Start a project →</a>
</div>

<div class="inc-oven-north-star" role="group" aria-label="What does not work today">
<p>Do not expect</p>
<strong>Outside this toolchain</strong>
<ul><li>Cargo projects: a <code>Cargo.toml</code> beside <code>loaf.toml</code> is ignored with a warning</li><li>Registry crates the toolchain does not carry</li><li>Portable C builds: C sources compile only with the host compiler, which you select explicitly</li><li>Rust doctests in <code>oven test</code></li></ul>
<small>The 0.5 Oven Alpha CLI and SDK-component model are historical interfaces. The accepted commands and options are specified in the <a href="../../reference/cli_reference/">CLI reference</a>.</small>
</div>

</section>

<section id="where-to-go-next" class="inc-oven-closing" aria-labelledby="oven-next-title">
<div class="inc-oven-closing__commands">
<p>Help in the terminal</p>
<code><span>$</span>oven --help</code>
<code><span>$</span>oven build --help</code>
<code><span>$</span>incan explain INCAN-T0001</code>
<a href="../../reference/cli_reference/">Open the CLI reference →</a>
</div>
<div class="inc-oven-closing__boundary">
<p>Where to go next</p>
<h2 id="oven-next-title">Keep going</h2>
<ul>
<li><a style="margin-top: 0" href="../../tutorials/getting_started/">Getting started</a>: build and test a small project.</li>
<li><a style="margin-top: 0" href="../../how-to/dependencies/">Dependencies</a>: use local Loaves and Rust crates.</li>
<li><a style="margin-top: 0" href="../../how-to/testing/">Testing</a>: select, run and report tests.</li>
<li><a style="margin-top: 0" href="../../tutorials/build_and_consume_library/">Build and consume a library</a>: share code between projects.</li>
<li><a style="margin-top: 0" href="../projects_today/">Projects and Loaves</a>: how Oven prepares and stores a project.</li>
<li><a style="margin-top: 0" href="../../how-to/move_from_0_5/">Move from 0.5</a>: convert an existing project.</li>
</ul>
</div>
<div class="inc-oven-closing__visual" aria-hidden="true">
<span>Incus keeps watch.</span>
</div>
</section>

## Checking and editor views

Checking and building share declaration owners’ checked records in the selected store view. A check publishes checking pairs and source projections; it prepares no executable body except temporary bodies needed for callable-input diagnostics. A later build restores matching pairs, checks changed modules’ headers, and prepares their executable bodies. An editor buffer publishes in its editor view, and a save builds in that view. The [check reference](../reference/cli_reference.md#oven-check) defines the command’s observable result.

## Why publication builds the archive

`oven publish` extracts the selected source archive into an empty scratch folder and starts an ordinary `oven build` there. Building the packed copy rather than the author's checkout exposes a compile-time input that source selection omitted. For an Incan library, that same build produces the executable representation added to the published archive; the author does not name a separate representation file. See [Publication](../reference/project_configuration.md#publication) for archive membership and [Prepare a Loaf for publication](../how-to/dependencies.md#prepare-a-loaf-for-publication) for workflow steps.
