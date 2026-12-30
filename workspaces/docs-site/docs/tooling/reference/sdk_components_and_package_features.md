# Standard packages and package features

## Standard packages

Standard packages are compiled Loaves. Source imports use `std.*`. `INCAN_STDLIB` names a directory of standard-package source projects, each with `loaf.toml`. A package's artifacts for a profile reside in a generated location in the selected toolchain installation. Its internal layout may change. `oven describe-unit PATH` reports the selected standard Loaf directories.

A unit can use the standard packages available in that installation. The unit's own package is excluded from its standard dependencies. Missing compiled artifacts fail compilation.

`incan explain CODE` provides explanations for `INCAN-I0101` and `INCAN-I0102`; neither code is emitted for SDK component selection.

## Package features

Features are declared under `[project.features]`. The accepted edge forms, defaults and refusals are specified in [Project configuration](project_configuration.md#projectfeatures).

| Flag | Contract |
| --- | --- |
| `--features A,B` | Selects named root-package features. |
| `--no-default-features` | Disables the root package's `default` feature. |
| `--all-features` | Selects every declared root-package feature. |

These flags apply to `run`, `check`, `test`, `build` and `describe-unit`. Selected features condition `when feature("NAME"):` declarations and active dependency edges. Multiple active edges union their requested dependency features.

An import of a package-root export that requires an inactive dependency feature fails with `INCAN-I0103`.
