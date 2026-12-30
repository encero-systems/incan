# LSP protocol support

This page lists the Language Server Protocol methods `incan-lsp` serves and what each returns. `incan-lsp [--profile NAME]` communicates over stdio and identifies itself as `incan-lsp` with its version. The profile is a string, defaults to `debug`, and selects the standard-package and native-support artifacts for every document analyzed during that server process.

## Methods

| Method | Contract |
| --- | --- |
| `initialize`, `initialized`, `shutdown` | Lifecycle. `initialize` advertises the capabilities on this page. |
| `textDocument/didOpen` | Analyzes the document and publishes its diagnostics through `textDocument/publishDiagnostics`. |
| `textDocument/didChange` | Full-document sync: each change carries the whole text, which is analyzed again. |
| `textDocument/didSave` | Requests save notifications with document text. For an Incan file, builds against the saved text when supplied and logs a warning if the build fails. Rust saves have no action. |
| `textDocument/didClose` | Drops the document and publishes an empty diagnostic list for it. |
| `textDocument/hover` | See [Hover](#hover). |
| `textDocument/signatureHelp` | The signature of a function declared in the same document, at a call to it inside a function or method body, including a call inside an embedded fragment's expression hole. Triggered by `(` and `,`, and retriggered by `,`. |
| `textDocument/definition` | For an `@describe` decorator, the subject it describes; for a raw C call, its binding declaration; for a standard-library module named in an import, or the module of a decorator, that module's source; for a symbol of a library vocabulary, the `pub::` import that brings it into scope; for any other checked name, such as a local partial or its target, the declaration of its canonical identity. A token inside an embedded fragment has no definition. |
| `textDocument/references` | The locations of the checked declaration under the cursor across the document's unit, matched by canonical identity; the declaration itself is included when the request asks for it. |
| `textDocument/documentSymbol` | The document outline, including module-level partial declarations. |
| `textDocument/completion` | Basic completions, including local partial names as function-like items. Triggered by `.`, `:` and `[`. |
| `textDocument/codeAction` | For an `INCAN-T0134` diagnostic, returns one quick fix per exact publisher, Loaf, project, repository or commit trust entry offered by Oven. No action is returned when the unattended stop offered no entry. For an `INCAN-P0101` diagnostic whose range covers exactly one bidirectional control, returns two quick fixes over that range: `Replace with \u{XXXX}`, the preferred fix, which writes the control as its escape, and `Remove bidirectional control`. For an unknown-symbol diagnostic, when the document's unit graph has exactly one public declaration of that name in another project module, returns `Import NAME from MODULE`, the preferred fix, which adds `from MODULE import NAME` after the last top-level import. |
| `textDocument/semanticTokens/full` | See [Semantic tokens](#semantic-tokens). |
| `textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls`, `callHierarchy/outgoingCalls` | See [Graph navigation](#graph-navigation). |
| `workspace/executeCommand` | Supports `incan.metadata.model.emit`, whose arguments are in [Checked contract metadata](contract_metadata.md#lsp-command), and `incan.trust.add` with string arguments `[kind, value]`, or `[commit, url, commit]` for a commit entry. The trust command accepts `publisher`, `loaf`, `project`, `repository` or `commit`, asks the client to confirm, then runs the sibling compiler as `oven trust add KIND OPERANDS`; it returns an object with `applied` or `error`. Any other command returns an object with an `error`. |

Range semantic tokens, semantic-token deltas, rename, and formatting are unsupported.

For `.rs` documents, open and change notifications register the text for completion. At a `LIBRARY::caller::incan::` path, completion offers exported caller names from the selected library's checked metadata that match the prefix under the cursor.

## Check route

Checks include unsaved open buffers. A conventional test module (`test_*.incn`, `*_test.incn` or `conftest.incn`) uses its project’s test dependencies; other modules use production dependencies.

## Trust diagnostics

Oven prepares the editor's checks unattended. Dependencies that cannot be prepared without untrusted compile-time execution contribute `INCAN-T0134` informational diagnostics rather than ordinary compiler errors. Each unexpanded vocabulary block receives one diagnostic and remains an opaque placeholder, so it produces no follow-on type error. Imports from an unavailable dependency receive the same informational diagnostic. A trust action changes only user configuration and does not select or widen an execution mode.

## Graph navigation

Definition, references and incoming/outgoing call hierarchy describe the document with open buffers in place of their files. Their records follow [codegraph inspection](agent_context_cli.md). Source ranges use the document text's UTF-16 positions. The consumer's declared Loaves must have compiled interfaces. Call hierarchy items carry a document version; an item from an earlier version returns null. An answer that describes older text than the documents now hold, or an item from an earlier version, returns null, and the server shows one warning (`window/showMessage`) per document version that the code graph describes an older buffer. Without a checked document, navigation returns no result.

## Hover

After a document type-checks, hover shows:

- for a public declaration, a public partial callable preset, a checked method of a public type, a field of a public model or class, or a public enum variant: the [checked API metadata](checked_api_metadata.md) preview, with its checked signature, raw docstring, field visibility, alias and description metadata, value-enum backing type and raw value, derives, trait adoptions and safe const values. A private field's or method's preview labels it private.
- the authored signature and canonical identity of a private module-level function when the cursor is on its name in the declaration. The returned UTF-16 range covers the name.
- for a partial: the projected callable signature, with presets shown as default parameters, and the target and preset provenance.
- for a decorated function whose checked binding is callable-valued: the callable signature the checked API metadata exposes.
- for a computed property, in hover and completion: its owner and return type, such as `property Account.total -> int`.
- for a value enum and its variants, in hover and completion: the backing type and raw values where available.
- for a canonical or supported-alias `@describe` decorator: the checked registry, key, descriptor and described subject.
- for a checked C binding declaration: its header, logical system-library capability, resources and release operations, symbols with their checked C signatures, enum carriers and plain structures; for a direct raw C call: its checked declaration and its `unsafe:` acknowledgment.
- for a declaration's name, once Oven holds the export of the document's current text: its impact, `**Impact:** N references, M callers in K modules`. A hover never starts an export.

A document with parse or type errors keeps its diagnostics, and hover shows syntax-level details instead of checked metadata. No LSP command returns the checked API metadata package.

## Semantic tokens

`textDocument/semanticTokens/full` classifies every token of the document with this legend. Its order is the index each token refers to.

| Legend | Entries, in order |
| --- | --- |
| Token types | `keyword`, `operator`, `string`, `number`, `comment`, `decorator`, `function`, `method`, `class`, `struct`, `enum`, `interface`, `type`, `typeParameter`, `parameter`, `property`, `variable`, `namespace`, `enumMember`, `regexp`, `macro` |
| Token modifiers | `declaration`, `definition`, `readonly`, `defaultLibrary` |

- A declaration's name takes the kind of what it declares.
- Type positions come from the parsed program.
- A member access is a `method` when it is called and a `property` when it is read.
- The expressions interpolated in an f-string are classified as code; the text around them is `string`.
- An embedded fragment, where a library's vocabulary claims another language's syntax inside Incan source, is classified as that submode; the Incan expressions inside the fragment are classified as Incan.
- A document that does not parse is classified from its token stream alone, without type positions or fragment ownership.

## See also

- [Incan Language Server (LSP)](../how-to/lsp.md)
- [LSP architecture](../explanation/lsp_architecture.md)
- The [Language Server Protocol](https://microsoft.github.io/language-server-protocol/) specification
