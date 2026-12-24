# Verify foreign-definition identities

Run these three contracts when changing Rust import resolution, checked foreign calls, or native carrier selection. They exercise [#1224](https://github.com/encero-systems/incan/issues/1224) with one Rust provider, `workspaces/contracts/fixtures/.shared/interop_identity/src/lib.rs`. Each consumer declares that Loaf as a path dependency, so the contract runner stages the same definitions and re-exports for all three cases.

| What the consumer exercises | Rust definition selected | Observable result |
| --- | --- | --- |
| `install`, imported from the fixture's `install_hook` re-export | `std::panicking::set_hook`, exposed as `std::panic::set_hook` | Installs the Incan closure as a Rust panic hook. The subsequent `std::panic::panic_any` call prints `hook from the re-export` and exits with status 101. |
| `next_value`, imported from the fixture's `set_hook` | `interop_identity::set_hook(i64) -> i64` | An ordinary numeric call. Passing `7` prints `8` before the hook is installed. |
| `LookupMap`, imported from the fixture's `NativeMap` re-export | `std::collections::HashMap`, including `contains_key` and `get` | A string literal is accepted as a borrowed lookup key. The hit yields the stored `23` through the returned reference, and `copied()` produces the integer. |
| `ForeignMap`, imported from the fixture's `HashMap` | `interop_identity::HashMap::get(i64) -> interop_identity::Option<i64>` | The key is passed by value. Reading the nominal result's payload prints `12` on both sides of the standard lookup. |
| `read_count`, imported from the fixture's `read` | `interop_identity::read() -> interop_identity::Result<i64>` | The nominal result's `value()` prints `17`. |
| `read_bytes`, a fixture re-export | `std::fs::read`, returning `std::io::Result<std::vec::Vec<u8>>` | A missing file produces the standard `Err` arm, which prints `29`. |
| `native_bytes()`, whose signature uses the fixture's `NativeResult` and `NativeOption` re-exports | `core::result::Result<core::option::Option<alloc::vec::Vec<u8>>, i64>` | Matches `Ok(Some(data))` and prints the standard buffer's length, `3`. |
| `Maybe.Some(31)`, with `Maybe` imported from the fixture's `NativeOption` re-export | `core::option::Option::Some` | The standard pattern binds the payload and prints `31`. |
| `ForeignEncoding.encode("abc")` and `ForeignTokenizer.encode(5)` | `interop_identity::Encoding::encode(&str)` and `interop_identity::Tokenizer::encode(i64)`, both returning `interop_identity::Vec<i64>` | The nominal `Vec::to_vec` returns the fixture's nominal `Result<i64>`. The payloads print `3` and `5`. |

With the selected toolchain installed, run the contract runner from the repository root.

```bash
incan run workspaces/contracts/src/main.incn -- incan workspaces/contracts/fixtures \
  interop/calls/native_callable_identity_collisions \
  interop/ownership/native_ownership_identity_collisions \
  interop/rust_types/native_result_identity_collisions
```

The installed macOS assembly at `ab93bd7ee9e7148428fd2d15ed0f55cf1301c147` and the installed build with the mixed-Loaf fixes at `96f22b95cc76e55f8b7a94795899145c848f819d` both produced these results.

```text
PASS interop/calls/native_callable_identity_collisions
PASS interop/ownership/native_ownership_identity_collisions
PASS interop/rust_types/native_result_identity_collisions
```
