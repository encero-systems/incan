# Verify the compiler defect contracts

The eight selectors below cover the original defects in [#3533](https://github.com/encero-systems/incan/issues/3533). The original reports retain the failures for the inherited fixes. The installed macOS assembly at `96f22b95cc76e55f8b7a94795899145c848f819d` passed each selector. The scalar indexing row includes a separate comparison of the work witness on the two installed toolchains.

| Defect | Before the fix | Assembly contract |
| --- | --- | --- |
| Rust keyword arguments | The named call emitted zero arguments and rustc reported `E0061`. [#718](https://github.com/encero-systems/incan/issues/718) | PASS `interop/calls/rust_keyword_arguments_bind_by_name` |
| Owned text from a borrowed Rust getter | The inferred binding selected list slicing and an unresolved `startswith` method. rustc reported `E0308` and `E0599`. [#2250](https://github.com/encero-systems/incan/issues/2250) | PASS `interop/ownership/rust_borrowed_text_to_owned_infers_string` |
| Fresh enum passed to `list.append` | A fresh constructor result was refused because an argument to the constructor read a name and the enum lacked `Clone`. [#2251](https://github.com/encero-systems/incan/issues/2251) | PASS `interop/ownership/appends_a_fresh_native_enum_with_computed_payload` |
| Unicode scalar indexing in a loop | The original slicing path sought from the start on each iteration. The later sparse checkpoint path also fails the dense-table work witness below. [#3070](https://github.com/encero-systems/incan/issues/3070) | PASS `behavior/execution_strings_and_output/loop_string_positions_scale_with_text` |
| Generator field in a class | The same class fixture passed Incan checking and failed on the generated `Clone` and `Debug` requirements. [#3175](https://github.com/encero-systems/incan/issues/3175) | PASS `check/refused/generator_field_requires_automatic_derives` |
| Borrowed slice iterator over a numeric tuple | Native Plan refused the `std::slice::Iter` alias with `unsupported SDK alias type argument`. [#3408](https://github.com/encero-systems/incan/issues/3408) | PASS `interop/calls/rust_slice_iterator_borrows_a_sized_tuple` |
| Standard import beside a local suffix match | `std.graph` resolved to the local module. The compiler refused `NodeId` and named the local `marker` export. [#3460](https://github.com/encero-systems/incan/issues/3460) | PASS `behavior/cli_modules_and_declarations/standard_import_excludes_local_suffix` |
| Exact-width remainder on Rust file metadata | The checker accepted the `u32` operands. Body IR refused the expression as mixed numeric arithmetic without a retained coercion. [#3501](https://github.com/encero-systems/incan/issues/3501) | PASS `interop/calls/rust_metadata_mode_compares_to_exact_width_constant` |

## Reproduce the scalar indexing work witness

From the repository root, run the scalar selector using an installed compiler. To compare versions, build the contract runner with the assembly toolchain and pass each installed executable as its `INCAN` operand. Run the same fixture in fresh scratch for each version.

```bash
incan run workspaces/contracts/src/main.incn -- incan workspaces/contracts/fixtures \
  behavior/execution_strings_and_output/loop_string_positions_scale_with_text
```

The compiled loop makes a scalar index and a one-scalar slice on the same Unicode string for every position. It reports the positions visited and samples the allocator outside the loop. The input already exists when sampling starts. An individual returned scalar or slice is too small to count. The table must hold one machine word per scalar and one for the count, with at most twice that storage allowed for capacity growth.

| Input scalars | Before the dense table, installed dev.15 at `9c520ea9d9` | Installed assembly |
| --- | --- | --- |
| 64 | 64 positions, 0 requests large enough for a dense table | 64 positions, 1 request |
| 128 | 128 positions, 0 requests large enough for a dense table | 128 positions, 1 request |
| Contract verdict | FAIL, stdout differs, program exit 0 | PASS, program exit 0 |

The runtime selection `cached_scalar_access_preserves_signed_bounds_and_steps` checks the exact offsets against Rust's Unicode scalar boundaries and covers both signed index and stepped slice semantics. In `text_indices.rs`, the runtime fills the offsets only while the cache is empty and reads subsequent indices directly from that table. The compiled contract counts visits and the table allocation. The runtime test checks the table entries.
