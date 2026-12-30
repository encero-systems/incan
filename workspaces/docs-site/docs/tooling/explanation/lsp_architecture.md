# LSP architecture

This page explains how the Incan Language Server works internally.

## High-level design

The LSP is built with [tower-lsp](https://github.com/ebkalderon/tower-lsp). It holds the editor's buffers and presents answers; it does not check source itself. Every check, navigation question and model command goes to the `incan` installed beside it, which the server starts once as `incan check --overlay-serve` with the server’s profile and sends one request line at a time.

- **Diagnostics and the checked document.** On each change the server sends the buffer, its version and the other open buffers. Oven mirrors them into the program's editor view, checks the document through the records engine, and answers its diagnostics together with the editor document of that same check: the identity the checker bound to each token, values, constants, Rust facts, and the checked API, registry and C binding previews. The server installs a document only when it describes the bytes it sent. After a type error the document is the authored one: what the failing checker established stays, and the checked previews are withheld.
- **Navigation.** Definitions, references and call hierarchy send the checked identity under the cursor, or a call hierarchy item, and Oven answers from the editor view's export of the overlay, the same records `incan graph` and the MCP server read. A call hierarchy item answers only at the document version it was prepared in.
- **Loaf imports.** Completion and hover in `from pub::…` and `from std.…` imports read the program's Loaf index, which the server asks for once for each Loaf closure a checked document names.
- **Model commands.** The `workspace/executeCommand` command `incan.metadata.model.emit` asks Oven to select the model as `incan tools metadata model` does.

The server parses each buffer itself, with the vocabulary and DSL surfaces its checked document names, for its outline, semantic tokens and syntax-level hover and completion; vocabulary blocks stay as written there.

Oven prepares the editor's checks unattended. It may fetch and verify dependencies, but it does not compile procedural macros, run vocabulary registration, or admit vocabulary workers unless user or organization trust covers the providing Loaf. A dependency that could not be prepared safely is reported as not yet checked. A vocabulary block whose provider is withheld remains an opaque syntax node: the check publishes one informational `INCAN-T0134` diagnostic for that block and does not type-check through an invented expansion.

This trust decision is separate from compilation mode and from the editor buffer. A trusted provider may expand an unsaved buffer in the editor's check; an untrusted provider never starts merely because its block is present in that buffer. The quick fix carries the exact publisher, Loaf, project, repository or commit entry Oven offered, asks the user to confirm, and delegates the user-configuration change back to `oven trust add`.

The checked API, registry and C binding previews come from the compiler's checked document, never from reparsing `@describe` syntax, reconstructing a C declaration from generated Rust, or querying linker state, so editor details cannot silently diverge from compiler validation. Full checked API metadata package retrieval remains a CLI surface through `incan tools metadata api`.

## Semantic tokens

The protocol has the server classify a whole document: the server publishes a legend of token types and modifiers, and answers `textDocument/semanticTokens/full` with one entry per token that indexes into it. There is no way to classify part of a file and leave the rest to the editor's own grammar, so the server classifies every token.

The legend uses only standard LSP token types and modifiers. An editor renders a custom type it does not know with no color at all, which would make the regions a library vocabulary owns less visible rather than more. Because each token refers to its type by index, the legend's order is part of the wire contract: appending an entry is safe, while reordering would recolor every document.

An embedded fragment, where a library vocabulary claims another language's syntax inside Incan source, is highlighted as its own submode, so a markup tag or a style selector never looks like an Incan local. The expression holes inside the fragment are ordinary Incan and are highlighted as such. A document that does not parse is still highlighted from its token stream, losing only type positions and fragment ownership, so color does not disappear while you type.

Hover follows the same rule as the rest of the server: checked metadata appears only after a successful typecheck, and a document with parse or type errors falls back to syntax-level hover details while its diagnostics stay the source of truth.
