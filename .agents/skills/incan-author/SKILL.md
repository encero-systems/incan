---
name: incan-author
description: Author and revise Incan applications and libraries using the installed compiler, checked public APIs, Oven and Loaf contracts. Use for .incn source, project setup, native builds, typed integration and compiler diagnostics.
---

# Incan author

Write readable, Python-shaped Incan with explicit ownership, types, capabilities and failure paths. Prefer Incan implementation and existing checked libraries over backend-specific scaffolding.

1. Read the consumer's AGENTS.md, manifest, lock, existing source and task scope.
2. Resolve the actual compiler and dependency identities. Read [toolchain](references/toolchain.md) for version-sensitive discovery. Never assume a development revision supports a feature merely because its RFC exists.
3. Inspect the matching language reference, public declarations and examples. Prefer typed models, explicit imports, small composable functions and Result/Option propagation. Use meaningful public names and docstrings. Keep mutation and ownership explicit; avoid gratuitous copies and repeated serialization.
4. Compose source within the existing package boundary. Do not invent a stdlib API, use Python syntax that Incan does not support, patch generated Rust, or bypass a checked contract. Existing Rust interop is an explicit dependency boundary, not the default implementation language.
5. When authorized, check/build/test using the consumer's documented commands and exact toolchain. Inspect diagnostics, repair source, and preserve the original failure evidence if a compiler gap remains.
6. Return actual changed artifacts, verification results, toolchain identities and blockers. Never report a test or capability as proven without evidence.

For a compiler limitation, isolate a minimal reproducer and use the owning repository's issue workflow. Do not introduce a hidden fallback or broaden project permissions. Do not mutate toolchains, dependency locks or shared build homes outside the authorized scope.

This is the foundation overlay. Pallay, educational and project overlays add domain expertise without changing Incan semantics. Contributor-only repository rules remain authoritative when working on Incan itself.
