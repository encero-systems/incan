# Oven

Oven is the Incan-authored project command, `oven`. The same installed program answers as `incan`, the language command. Oven reads projects, describes units and invokes the installed native compiler.

<div class="inc-oven-route__grid">
<a href="../tutorials/getting_started/">Run a project</a>
<a href="../reference/cli_reference/">Look up commands</a>
</div>

<section class="inc-oven-capabilities" markdown="1">

## Source, packages and compilation

An authored project has Incan source and a `loaf.toml`. Oven resolves active dependencies and features into a unit description. The compiler checks that unit, lowers Body IR and produces native machine code through the pinned Rust compiler. No generated Rust project or Cargo invocation lies on this path.

</section>

<ol class="inc-oven-proof-story">
<li><span>Producer</span> A library publishes its public contract, retained bodies and native artifacts.</li>
<li><span>Artifact set</span> Checked sidecars stay with their native implementation.</li>
<li><span>Consumer</span> A declared dependency supplies the public namespace and implementation.</li>
</ol>

<section class="inc-oven-mechanic inc-oven-mechanic--commands" markdown="1">

## Normal commands

Run, check and build select the Loaf at or above the current directory when no path is supplied. Test defaults to the current directory. See the [CLI reference](../reference/cli_reference.md#usage). Format takes files or trees. Standard packages are ordinary Loaves supplied by the installed toolchain. Path dependencies are prepared before their consumers.

Oven reuses unchanged executables, and its engine keeps each bakery's prepared records between commands. Test execution remains fresh. Its `reason` records in the [tracing](../reference/cli_reference.md#tracing) channel explain reuse and rebuild decisions.

For Rust procedural-macro tests, the macro library retains its host-domain identity. Test runtime dependencies retain their target-domain identity, allowing the test consumer to use the installed runtime without replacing its support generation.

</section>

<section id="current-alpha-boundary" class="inc-oven-evidence__grid" markdown="1">

## Installed-toolchain boundary

A build requires the matching driver, local Rust sysroot and compiled dependency artifacts for its profile. A missing package is an error, not an automatic download. Toolchain packing and installation transfer the native closure between compatible hosts.

Oven selects compiled registry dependencies together as one producer graph. Each selected artifact pins the exact dependency entries recorded by its producer; compatible versions and feature supersets alone do not establish that two artifacts can link together. Older artifacts whose closure records omit those edges use retained readings of the pinned compiler's crate metadata. Multiple coherent choices without an exact producer selection are reported as an ambiguous registry closure.

The 0.5 Oven Alpha CLI and SDK-component model are historical interfaces. The accepted commands and options are specified in the [CLI reference](../reference/cli_reference.md).

</section>

For practical steps, see [Getting started](../tutorials/getting_started.md), [dependencies](../how-to/dependencies.md) and [testing](../how-to/testing.md).
