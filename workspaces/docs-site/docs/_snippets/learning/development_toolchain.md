For checkout-source verification, use an installed Incan toolchain of the same line as the checkout: `incan --version` prints the version, which the checkout names in `loaves/kernel/incan_lang/loaf.toml`. Put the matching `incan` executable on `PATH`, install its matching archive, and set `INCAN_STDLIB` to the checkout's `loaves/stdlib` directory.

```bash
incan --version
incan check examples/simple/hello.incn
incan run examples/simple/hello.incn
```

Compiler bootstrap is a separate maintainer operation. A source checkout does not supply a compiler executable or compiled standard packages by itself. See [the compiler architecture](../../contributing/explanation/architecture.md) for the source boundaries.
