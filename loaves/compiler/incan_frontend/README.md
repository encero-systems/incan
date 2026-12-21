# `incan_frontend`

Ring: **compiler**

Typechecker, semantic analysis, vocab desugar pass, body IR, API metadata.

## Current sources

- `loaves/compiler/incan_frontend/src/`

## May depend on

The dependency contract is declared in `loaves/compiler/incan_frontend/loaf.toml`. Kernel contracts, `incan_format` and the standard `incan_semantics_stdlib` pack support checking; Rust facts arrive from rustc metadata through the installed ABI caches and the native driver. All consumers share the same frontend features. Filesystem fixtures use `tempfile` only in the frontend's test harness, so downstream tests do not activate another frontend library variant.

Owns the admitted native vocabulary-worker protocol and its public syntax bridge. The manifest model and provider contract live in this crate, below the provider loaders, so typechecking does not depend on the loader crate.

Published provider metadata lives in [the Loaf manifest model](./src/library_manifest/model/provider_metadata.rs). Body IR reads the [checked provider operation catalog](./src/body_ir/provider_ops.rs), and vocabulary desugaring owns the [native worker protocol](./src/vocab_desugar_pass/runtime.rs). The frontend also owns the [semantics registry](./src/semantics_registry.rs). Oven reads project manifests and passes unit descriptions to the driver.
