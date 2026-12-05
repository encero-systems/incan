# Version-sensitive authoring and inspection

Source baseline: Incan main de0e9e3f394518b7529260ea182c9ceecea4f6ea. The 0.6 line is in development; this reference is not proof of an installed compiler's capabilities.

Read the exact revision of:
- workspaces/docs-site/docs/release_notes/0_6.md
- workspaces/docs-site/docs/tooling/how-to/move_from_0_5.md
- workspaces/docs-site/docs/tooling/reference/project_configuration.md
- workspaces/docs-site/docs/tooling/reference/agent_context_cli.md
- workspaces/docs-site/docs/contributing/explanation/readable-incan.md
- workspaces/docs-site/docs/language/reference/explicit_ownership.md

For 0.6, use loaf.toml and the version's Oven-owned lifecycle. Do not copy 0.5 incan.toml tables or generated-Rust assumptions. The migration guide documents versioned external Rust crate imports, explicit public methods/constructor fields, frozen const collections, graph access through operations and explicit integer conversions. Confirm the selected build's syntax and registry closure.

The inspected agent-context CLI reference documents incan inspect codegraph PATH, --query KIND TERM, --task TASK --budget N, --stale SNAPSHOT, and incan mcp PATH. Use the actual installed tool's help and contract before invoking. Check snapshot freshness, report incomplete or unchecked units, and inspect declaration identities rather than assuming a short name is unique. Existing codegraph MCP is not proof that the full proposed RFC 156 typed server API is available.

Use the project's normal build entrypoint; collect machine-readable diagnostics and build evidence where supported. Do not treat successful check as successful execution. Keep generated output derived, preserve exact dependency identity, and use only receipt-listed artifacts when a publication contract requires it.
