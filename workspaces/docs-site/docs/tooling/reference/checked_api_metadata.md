# Checked API metadata

Compiled libraries publish checked API metadata in the `contract_metadata.api` field of their `.incnlib` manifest. The package and each module use `schema_version: 2`.

## Metadata input

`incan tools metadata api [PATH] [--format json|markdown]` accepts a project directory, an Incan source file, or a published `.incnlib` manifest. The default path is the current directory and the default format is JSON. A project or source file is checked as a dependent sees it, with ordinary source diagnostics and no native compilation. A manifest input reads its admitted API, callable facts, and documentation from the published records without reopening the source.

An item imported from a local Rust crate, such as a path dependency with a `[rust]` section, is checked from the facts the last build of the project admitted for that crate. Metadata compiles no Rust and runs no extraction. Before the project is built, or after the crate's sources, compile command, environment or linked libraries change, the import is refused with `INCAN-T0138`, which names the item and the crate and says what changed. The refusal names a changed library when the import reaches it through another crate. Build the project once, then read the metadata again.

With `--format markdown`, a package's published [vocabulary registration](vocabulary.md#entry-exports) can add a **Vocabulary** section. The command reads the registration for the selected debug inputs from the Bakery. If that registration is missing, build the Loaf for the debug profile before requesting its grammar. Each surface lists declarations and clauses in registration order, followed by embedded fragment keys and lexical modes, scoped glyphs, and leading-dot paths with their allowed segment counts.

## Package and namespaces

| Field | Type | Contract |
| --- | --- | --- |
| `schema_version` | Integer | `2`. |
| `package` | Object, optional | `name: str` and optional `version: str`. |
| `modules` | Array | Module API records. |
| `callable_api` | Array, omitted when empty | Type-directed facts and decorator identities for individual callable declarations. |
| `public_namespaces` | Array, omitted when empty | Public namespace records with `path: list[str]`, `members` and `child_modules: list[str]`. Empty member and child lists may be omitted. |

A namespace member has `name: str` and `source_path: list[str]`, the source module path followed by the declaration name. A module record has `schema_version`, `module_path: list[str]`, `declarations`, and an optional `derivable_traits: list[str]` (empty when omitted).

## Declarations

Each declaration has a `kind`, a `name` and an `anchor`. The anchor has `id: str` and `span`, the declaration's source coordinates and expansion identity. Declaration kinds are:

| `kind` | API data |
| --- | --- |
| `function` | Type parameters, parameters, return type, async marker, `decorators` and documentation. |
| `model` | Type parameters, traits and trait adoptions, derives, fields, properties, methods and documentation. |
| `class` | The model fields above and optional `extends` base class. |
| `trait` | Type parameters, supertraits, required fields, methods and documentation. |
| `enum` | Type parameters, traits, derives, variants, variant aliases, optional value type, methods and documentation. Each variant has a name, payload field types, optional value and optional canonical identity. |
| `newtype` | Type parameters, traits, derives, underlying type, `is_rusttype`, optional checked constructor, constraints, implicit-coercion flag, methods and documentation. |
| `type_alias` | The exported type alias. |
| `const` | `ty` and optional safe metadata `value`. |
| `static` | `ty`. |
| `alias` | `target_path`, `is_public`, optional projected function and optional projected type. |
| `partial` | Target path and kind, presets, type parameters, parameters, return type and async marker. |

A function's `type_params` array gives each parameter's `name` and checked `bounds`. Each overload has its own declaration record with its type parameters, parameter types and return type.

Callables retain parameter names, types, default values and `is_mut`; function types retain mutable parameter markers. Methods also retain their receiver, canonical identity when available, alias target when applicable, whether they have a body, and `visibility`, which is present only as `private`, for a method that consumers cannot call. Documentation-bearing declarations retain both `docstring` and parsed `docstring_sections`, each nullable.

A function's `decorators` array includes imported native macros used as decorators. Each entry gives its written `source_name`, checked `path`, and `args`.

A method's optional `read_decorators` array gives the checked applications in execution order when reading the method binds it and applies whole-callable decorators. Each entry has a canonical function `target`, an array of checked `type_arguments` in binder order, and the caller-facing `result` type after that application. The array is omitted for methods with no read-time applications. Each application can also carry `result_dependency`, the selected decorator's checked dependency. Function and projected callable records can carry the same field. Its value is `"independent"` if the result retains no inputs or `{"retains": 0}` if the result retains the input at slot 0. Slots are zero-based in declaration order. An omitted field means the dependency is unknown.

## Type-directed callables

Each `callable_api` entry has a zero-based integer `position` and an `anchor` string matching the corresponding declaration's `anchor.id`. Positions follow module and declaration order, counting top-level functions and methods in each declaration's method order. Same-name overloads have distinct positions.

| Entry field | Type | Contract |
| --- | --- | --- |
| `type_token_parameters` | Array of strings, omitted when empty | Names of parameters with a checked `Type[T]` type. |
| `return_mappings` | Array, omitted when empty | Exact type bounds declared on the overload and their resulting return type. |
| `source_callable_name` | String, optional | Authored name of the decorated callable. |
| `emitted_name` | String, optional | Backend name of the decorated function when it has a generated name. |

Each return mapping gives the `parameter` name, the authored bound in `source`, the checked `input_type` and the substituted `return_type`, all strings. Trait and inferred bounds do not declare mappings. Markdown shows token parameters and exact bounds in the authored signatures. It also labels the token slots when several overloads take tokens and lists each mapping in an overload set that maps an input type to a different return type. Aliases display the public alias and its target.

## Editor preview

LSP hover on an imported public declaration previews its checked signature and documentation. Module hover identifies the imported package namespace. Completion lists public namespace members and child modules. Hover and completion can show the checked signatures of a type-directed overload set and its source callable name. An overload list obtained from a document with errors is marked as potentially incomplete. The protocol's supported requests are listed in [LSP protocol support](lsp_protocol_support.md).

Public source declaration records, documentation digests and checked identities are specified in [Codegraph records](codegraph_inspection.md). [Agent context CLI and MCP](agent_context_cli.md) specifies declaration queries, context packs and snapshot freshness. Model-bundle data is specified in [Checked contract metadata](contract_metadata.md).
