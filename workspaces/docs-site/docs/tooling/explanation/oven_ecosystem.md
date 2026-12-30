# Oven and Loaves

One installed program serves two command names. `oven` owns project intake, dependency preparation, execution, and build evidence. `incan` owns diagnostics, formatting, semantic inspection, and toolchain archives. Both names accept `run`, `check`, `test`, and `build`.

![Oven and Loaves: from a project to its artifacts](oven_and_loaves_flow.svg)

The unit description is the boundary between project orchestration and the compiler. Semantic facts live in the checker and Body IR; build orchestration does not infer them independently.

A Loaf is the package boundary for checked declarations, retained bodies and native implementation artifacts. Standard packages follow that boundary too. Rust registry units are supplied by the installed toolchain closure.

Packed toolchains carry the driver and dependency artifacts with portable paths. Installation binds them to the local pinned Rust sysroot and verifies compiler identity before publication.

The compiler context commands share one packer: `incan inspect context` uses the same packer as `incan inspect codegraph . --task`. The command's [context-selection contract](../reference/agent_context_cli.md#context-selection) describes the task inputs and returned pack.

For a registry Loaf's recorded C link facts, Oven writes the static archive in process and links it into the Loaf's library. Toolchain installation also decompresses `.tar.zst` archives in process beside the stage, so installation needs no external `zstd` program. Rejecting archive members whose root component is `sysroot` protects the machine-local Rust sysroot link while allowing ordinary nested directories such as a bundled C environment's `c/sysroot`. The [toolchain archive contract](../reference/cli_reference.md#incan-toolchain-pack-install-and-verify) defines the accepted members and cleanup behavior.

See [Projects](projects_today.md), [Standard-package flow](compiled_sdk_provider_flow.md) and [Install and run](../how-to/install_and_run.md).
