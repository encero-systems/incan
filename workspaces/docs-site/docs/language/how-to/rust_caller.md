# Call an Incan library from Rust

Put the Rust project and the Incan library in the same Oven workspace. This example uses `app` for the Rust binary and `policy` for the library.

```toml title="loaf.toml"
[workspace]
members = ["app", "policy"]
```

```toml title="policy/loaf.toml"
[project]
name = "policy"
version = "1.0.0"
```

```incan title="policy/src/lib.incn"
pub def evaluate(score: int) -> Result[int, str]:
    """Return a positive score or a rejection the application can display."""
    if score <= 0:
        return Err("score must be positive")
    return Ok(score)
```

```toml title="app/loaf.toml"
[project]
name = "app"
version = "1.0.0"

[[rust.bin]]
name = "app"
path = "src/main.rs"
```

```rust title="app/src/main.rs"
use policy::caller::incan::evaluate;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let score = evaluate(7)?;
    println!("{score}");
    Ok(())
}
```

Run `oven build app` from the workspace. Oven infers the workspace dependency from the Rust item path and prints the executable it built. The `?` returns either failure from `evaluate`. To handle them separately, match `policy::caller::errors::evaluate::CallError::Domain(reason)` for the Incan `String` and `CallError::Boundary(error)` for the shared `CallerError`. A Rust host polls a projected Incan `async def` through the host's own async context.

Run `incan inspect caller policy` before writing an import to see the library's checked eligible exports and any ineligible signatures. For a build that uses the library, the caller metadata is available through `policy::caller::METADATA`. Its receipt identity and source map link a runtime failure to the build and export.

Run `oven inspect caller-plan app` after a successful `oven build app` to see the selected caller assets, callee units, and source maps. For a release build, add `--profile release`. The installed toolchain also provides `incan::std` in Rust facets that import it, with its published source map under `incan::caller::METADATA`. Both `METADATA` constants contain typed Crumb caller receipts and have type `&[u8]`; their contract is in [Caller metadata constants](../../tooling/reference/rust_caller_metadata.md).

Replace host code that parsed either constant as text with a Crumb record reader. Read the binary caller receipt, including its selected package and source mappings, rather than decoding the payload as a string. Use the inspection commands above for a human-readable report.

Move application imports of checked Incan exports from the library's crate root into `policy::caller::incan`. The compiler's own crates keep direct native access and call each Incan-lowered function through `incan_call!`, which fits whatever passing form the compiler chooses; in a crate that declares `check_lowered_calls!()`, the driver refuses a direct call. If inspection refuses an export's signature, publish a Rust-representable Incan function at the library boundary and import it through the caller namespace.
