---
name: incan-author
description: Write and revise Incan applications and libraries, including project setup, .incn modules, public APIs, tests and compiler diagnostics. Use the consumer project's installed toolchain and Oven commands.
---

# Incan author

Write readable, Python-shaped Incan with explicit ownership, types and failure paths. Prefer Incan and existing checked libraries over backend scaffolding.

1. Read the consumer's AGENTS.md, task scope, manifest, lock and existing source. For a new project, use the setup commands in [toolchain](references/toolchain.md).
2. Resolve the installed toolchain and dependency identities using that reference. An available design document does not establish installed support.
3. Read the matching language and standard-library references before choosing syntax or APIs. Follow the first-project tutorial for modules shared by the entry point and tests. Export imported declarations with `pub`, and give public functions meaningful names and docstrings.
4. Implement within the package boundary. Keep mutation and ownership visible; propagate Result/Option failures, avoid gratuitous copies, and reuse parsed data. Do not assume Python syntax is supported, invent an API, or patch generated output. Use existing Rust interop as an explicit dependency boundary, not the default implementation language.
5. Check, build, run with representative input, and test using the consumer's commands or the explicit Oven commands in the reference. Read diagnostics and repair source. A successful check alone proves neither execution nor tests.
6. Return changed artifacts, the toolchain identity, exact verification commands and results, and remaining blockers.

For a compiler or Oven limitation, preserve the failing command and diagnostic, reduce a reproducer, and follow the owning project's issue workflow. Record any workaround explicitly. Do not mutate toolchains, dependency locks or shared build homes outside the authorized scope.

Contributor-only repository rules apply when working on Incan itself.
