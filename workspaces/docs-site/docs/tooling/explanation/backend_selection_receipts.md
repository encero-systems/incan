# Native compilation and output identity

Incan has one native compilation route. Checked Body IR reaches Incan lowering and the driver's Rust MIR adapter, then the pinned Rust compiler produces native artifacts. A program does not select a backend.

Oven retains executables while their observed inputs and output identity are unchanged. The reuse record belongs to that compilation unit and its installed compiler closure. A changed source, selected feature, dependency or artifact invalidates the corresponding reuse.

Earlier releases exposed backend-selection receipts and generated-Rust inspection commands. Those are not interfaces of the current CLI. Use `oven describe-unit PATH` for selected compilation inputs, `incan check PATH --format json` for diagnostics and the `reason` records of the [tracing](../reference/cli_reference.md#tracing) channel (`INCAN_ENGINE_TRACE`) for executable reuse decisions.

[Projects and Loaves](projects_today.md) explains ownership; the [CLI reference](../reference/cli_reference.md) specifies commands.
