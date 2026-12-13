# Rust facets in 0.6

`oven build LOAF` builds an authored Rust facet with the pinned Rust compiler. `oven test LOAF` builds and runs Rust library and binary unit harnesses and direct `tests/*.rs` integration harnesses. The root's `[envs.test.dependencies]` applies to its harnesses. A dependency's own tests and test overlay are excluded from the consuming graph.

## Crate types and artifacts

| Declaration | Artifact | Domain |
| --- | --- | --- |
| `[rust] type = "lib"` or omitted | Rust `.rlib` | Selected target |
| `[rust] type = "rlib"` | Rust `.rlib` | Selected target |
| `[rust] type = "dylib"` | Rust dynamic library | Selected target |
| `[rust] type = "cdylib"` | Dynamic library for external ABI consumers | Selected target |
| `[rust] type = "staticlib"` | Static `.a` archive for external ABI consumers on macOS and Linux | Selected target |
| `[rust] type = "proc-macro"` | Compiler-loaded procedural macro | Build host |
| `[[rust.bin]]` | Executable | Selected target |

Oven records library paths in `target/incan/rust/<profile>/units.json`, in each unit's `artifact` field. The filename includes the crate name and a selection suffix. The extension for a dynamic library is `.dylib` on macOS and `.so` on Linux. On macOS, the declared dynamic library's install name is `@rpath/<artifact filename>`. A consumer supplies the corresponding runtime search path. A Rust `dylib` prefers dynamic Rust dependencies and needs the matching pinned Rust runtime on the caller's search path. For a binary, Oven prints its path as `binary: PATH`. See [Project configuration](project_configuration.md#rust) for source discovery and field defaults.

A registry-adopted dependency's Rust type is `lib` or `proc-macro`. A `cdylib` or `staticlib` exports symbols for foreign callers. For a `staticlib`, link `lib<crate>-<selection>.a` from the receipt, then pass the adjacent `lib<crate>-<selection>.a.native-static-libs` as a compiler response file. It contains rustc's final native link arguments in their required order and can be empty. A C caller can link with `cc caller.c ARCHIVE @ARCHIVE.native-static-libs -o caller`, substituting the receipt's `artifact` path for `ARCHIVE` in both arguments.

## Native link inputs

Each `[[rust.link]]` for an authored Rust library takes two required strings. `kind` is `static` or `dylib`. `name` is a unique logical library name made of ASCII letters, digits, underscores or hyphens. The declaration applies to native macOS and Linux library builds. The `dylib` kind requires a `dylib`, `cdylib` or `proc-macro` crate type.

```toml
[[rust.link]]
kind = "static"
name = "codec"
```

The `native/` directory is relative to the Loaf. It contains the prebuilt library as a physical file. A static input uses `native/lib<name>.a`. A dynamic input uses `native/lib<name>.dylib` on macOS or `native/lib<name>.so` on Linux. The files are compiler inputs, so changing their contents invalidates the library build. The library's unit harness uses the same declaration. Consumers of a dynamic input also need that library at runtime.

A registry publisher declares C object compilation and archive outputs as `[[rust.facts.link]]` records for the exact build binding. Oven checks the publisher compiler, inputs, and outputs before linking the archive.

## Exclusions and diagnostics

| Input | Diagnostic or behavior |
| --- | --- |
| `rust.type = "bin"` or another library type outside the table above | `unsupported Rust library type …. Expected lib, rlib, dylib, cdylib, staticlib or proc-macro`. Use `[[rust.bin]]` to declare executables. |
| A registry-issued library type other than `lib` or `proc-macro` | `unsupported adopted Rust type …. Expected lib or proc-macro`. |
| A native link kind other than `static` or `dylib` | `unsupported native link kind …. Expected static or dylib`. |
| A missing or symlinked native link input | `rust.link needs the physical file native/…`. A missing or symlinked `native/` directory reports `rust.link requires a physical native directory in the Loaf`. |
| Multiple native files with the same link name | `rust.link name … is ambiguous in native`. |
| A dynamic input on a crate that produces no dynamic library | `rust.link dylib requires a final Rust dynamic library`. |
| A cross-target native link declaration or an unsupported host | `rust.link requires a native macOS or Linux target`. |
| A local `rust.build-script = true` | `<package> requires a recorded build fact for this exact binding`. |
| A conventional `build.rs` present in the selected Loaf | A warning naming the package and script, followed by `is inert and was ignored`. |
| `[build-dependencies]` or `[rust.build-dependencies]` | `Rust build dependencies are unsupported. Declare build-script requirements as recorded build facts`. |
| `[dev-dependencies]` | `use [envs.test.dependencies] for Rust test-only dependencies`. |
| An authored `rust.facts` or registry-issued `rust.link` | `intent is outside local intake` at the refused field. |

Oven uses `loaf.toml`, the selected Loaf dependencies, and the installed toolchain. A neighboring `Cargo.toml` produces a warning and is ignored. Cargo workspace membership and Cargo dependency tables are outside the Rust-facet grammar. Rust-analyzer project export, Cargo adoption, and Rust example, doctest, and benchmark roles have no facet entry points in this envelope.
