# Anti-pattern inventory

Every anti-pattern the repository's own rules name, with the rule's source, one search that finds its violations, and the count of what it finds. The sources hold the rules and their reasons; this file holds only the searches and the counts, so a rule is changed at its source and never here.

## How to read and rerun it

- Run every search from the repository root with ripgrep 14. A search whose count needs structure that a regular expression cannot see (fenced code, docstrings, scopes) names an awk program from [Structural searches](#structural-searches).
- Incan scope is every `*.incn` file outside a `fixtures` directory, and Rust scope is every `*.rs` file outside one. Contract and Loaf fixtures keep the shape their cases assert, so they are not counted.
- **Before** is the count at `dd3ee72d8` (the `queue/square-1` head this inventory was built from). **Now** is the count at the commit that last changed this file. A clearing commit updates its own rule's **Now**.
- **Real** counts the **Now** hits that violate the rule, leaving out those the search over-approximates (comments, user-facing advice text, generated pages), as the notes under each rule list them. A rule whose count changed without a review of its hits reads "pending review"; a sampled rule gives an estimate, and its note says how it was sampled.
## Summary

| ID | Rule | Before | Real | Now |
| --- | --- | ---: | ---: | ---: |
| RS1 | `.unwrap()` / `.expect("…")` in Rust | 6 | 0 | 1 |
| RS2 | `.expect()` spelled `unwrap_or_else(\|…\| panic!(…))` | 11 | 0 | 0 |
| RS3 | `panic!` control flow (tests and production) | 284 | 0 | 7 |
| RS4 | Wildcard `use …::*;` | 644 | 0 | 0 |
| RS5 | `&String`, `&Vec<T>`, `&Box<T>` parameters | 6 | 0 | 80 |
| RS6 | Numeric `as` casts | 290 | 0 | 10 |
| RS7 | `pub fn … -> Result<_, String>` | 32 | 0 | 399 |
| RS8 | `Rc<RefCell<_>>` | 0 | 0 | 0 |
| RS9 | `macro_rules!` outside `incan_derive` | 22 | 0 | 36 |
| RS10 | `collect::<Vec<_>>()` only to iterate again | 0 | 0 | 0 |
| RS11 | Builtin trait names as string literals in compiler layers | 3 | 0 | 2 |
| RS12 | `Err(_) =>` arms that drop the error (Rust) | 47 | 0 | 63 |
| RS13 | `map_err(\|e\| e.to_string())` that drops the operation | 106 | 0 | 131 |
| IN1 | Inline `.map_err((error) => error.message())` plumbing | 2589 | 5 | 18 |
| IN2 | String-literal `match` arms where an `Enum(str)` belongs | 172 | 0 | 186 |
| IN3 | Repeated `kind == "a" or kind == "b"` chains | 46 | 0 | 37 |
| IN4 | Imports after the first declaration | 1 | 0 | 0 |
| IN5 | Incan lines over 120 characters | 1252 | 1869 | 1869 |
| IN6 | `Err(e) => return Err(e)` where `?` reads directly | 32 | 0 | 0 |
| IN7 | `str("literal")` wrappers | 8 | 0 | 0 |
| IN8 | `== true` / `== false` comparisons | 0 | 0 | 0 |
| IN9 | Ceremony helpers `empty_*` / `clone_*` | 26 | 0 | 6 |
| IN10 | `Err(_) =>` arms that drop the error (Incan) | 407 | 0 | 340 |
| IN11 | Stale Python script names in Incan programs | 13 | 0 | 1 |
| IN12 | Declarations without a docstring | 529 | 0 | 0 |
| IN13 | Helpers nested inside function bodies | 0 | 0 | 0 |
| IN14 | Positional magic numbers (`parts[3]`) | 257 | 0 | 82 |
| IN15 | The toolchain version spelled again where its constant exists | 11 | 0 | 6 |
| IN16 | Failure messages that name no subject | 341 | 0 | 41 |
| IN17 | Rust `&` borrows spelled in Incan code | 2337 | 0 | 104 |
| MD1 | Hard-wrapped Markdown prose | 34 | 0 | 31 |
| MD2 | RFC references in user-facing docs | 12 | 0 | 0 |
| MD3 | Workstation paths in committed text | 8 | 0 | 12 |
| PR1 | Production Python outside the allowed uses | 0 | 0 | 0 |
| PR2 | Oven tests missing from `workspaces/contracts/oven-tests.txt` | 0 | 0 | 0 |

Every remaining hit was reviewed. IN1 has five protected journal-test sites awaiting integration; IN5 has long source lines, tracked by #3575.

## Rust rules

### RS1 `.unwrap()` / `.expect("…")`

- Source: `AGENTS.md`, "CRITICAL — NO `.unwrap()` / `.expect()` ANYWHERE"; `.agents/skills/review/SKILL.md`, Checklist 1.
- Search: `git grep -n -P '^\s*(?![/\s]).*(?:\.unwrap\(\)|\.expect\(")' -- '*.rs' ':(exclude,glob)**/fixtures/**'`. The lookahead leaves a leading dot available to match a call on a continuation line.
- Real: none. The one hit is the advice string about Incan's `.unwrap()` in `loaves/kernel/incan_syntax/src/diagnostics/catalog/errors/types/mismatches_and_functions.rs`. The parser's `self.expect(&TokenKind…)` returns a `Result` and has a different argument shape.

### RS2 `.expect()` spelled as `unwrap_or_else(|…| panic!(…))`

- Source: `AGENTS.md`, "CRITICAL — NO `.unwrap()` / `.expect()`"; `readable-maintainable-rust.md`, "Panics on recoverable paths".
- Search: `rg -n -P 'unwrap_or_else\(\|[^|]*\|\s*panic!' -g '*.rs' -g '!**/fixtures/**'`
- Hits: none. Each former site returns its refusal, and the language registries cannot miss a key by construction.

### RS3 `panic!` control flow

- Source: `.agents/skills/review/SKILL.md`, closing checklist ("panic helpers, panic-style control flow"); `AGENTS.md`, "Error handling in tests".
- Search: `rg -n 'panic!\(' -g '*.rs' -g '!**/fixtures/**'`
- Review: all 7. Real: none. Not real: 4 calls in `loaves/stdlib/primitives/rust/src/errors.rs` that raise Incan runtime errors by design, and 3 tests that raise a panic to test panic handling (`loaves/stdlib/primitives/rust/src/task.rs` twice and `incan_frontend/src/compiler_stack.rs`).
- Fix: Mechanical: the test returns `Result` and the arm returns `Err`. Tests only; no behavior change.

### RS4 Wildcard imports

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid"; `readable-maintainable-rust.md`, quick reference.
- Search: `rg -n '^\s*(pub(\([^)]*\))? )?use [^;]*::\*;' -g '*.rs' -g '!**/fixtures/**'`
- Hits: none. `scripts/name_glob_imports.incn` names the items each glob supplies, as the compiler resolves them: a `pub use …::*` re-export keeps every name it exported, a crate-private glob keeps the names its crate uses, names that only tests use sit behind `#[cfg(test)]`, and a trait the glob brought into scope only for its methods is imported `as _`.
- Fix: Mechanical: name the imported items. Compile-time only; no behavior change.

### RS5 Borrowed owning containers as parameters

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P '\w+: &(String\b|Vec<|Box<)' -g '*.rs' -g '!**/fixtures/**'`
- Review: all 80. Real: none. Not real: 70 operations of `incan_native_runtime`, whose signatures the rustc driver checks against the lowering's call sites; the 5 `internal_models_native` row readers (`decode_rows`, `admit_rows`, `admit_rows_view`, `read_wire`, `admit_wire`), whose `&Vec<Description>` is the call that the dev.10 compiler's lowering emits when a release builds the standard library; the primitives `frozen_list_contains_text` and `frozen_set_contains_text`, which the lowering calls with `&String`; and 3 in `incan_frontend`: a closure whose type an iterator bound fixes, `open_type_params`, whose `&String` feeds `std::slice::from_ref`, and `open_inline_executable_owner`, which forwards to an Incan-lowered `&Vec<u8>`.
- Fix: Mechanical where the signature is the crate's own; no behavior change. Read-only `list[T]` parameters lower to slices, so the row readers can take slices once a compiler that lowers them that way builds the standard library.
- `&mut String` and `&mut Vec<T>` are not matched: a callee that pushes needs them.

### RS6 Numeric `as` casts

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P '^\s*[^/\s].*\bas (u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64)\b' -g '*.rs' -g '!**/fixtures/**'`
- Review: all 10. Real: none. Not real: conversions that cannot lose a value or that define the conversion: `int` to `float` in the primitives `num.rs` and `incan_native_runtime/src/numerics.rs`, the `f64` to `f32` narrowing that the Crumb `f32` encoding defines (`semantic_row_set.rs`, `semantic_row_write.rs` twice), the saturating float-to-integer conversions in `numerics.rs` (2), the top 63 bits of a hash taken into an `i64` in `incan_lowering/src/callable_values.rs`, and two `#[repr(u32)]` discriminants in `loaves/toolchain/incan-lsp/src/semantic_tokens.rs`. Every other cast is a checked conversion or a typed index.
- Fix: Judgment per site: a checked conversion or a typed index. A checked conversion changes behavior only on overflow, from wrapping to an error.

### RS7 `Result<_, String>` in public functions

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid"; `.agents/skills/review/SKILL.md`, Checklist 4.
- Search: `rg -n -P '\bpub fn [^{;]*-> Result<.*, ?String>' -g '*.rs' -g '!**/fixtures/**'`. Signatures that span lines: `rg -U -o -n -P '\bpub fn \w+(<[^{;]*?>)?\([^{;]*?\)\s*->\s*Result<[^{;]*?,\s*String>\s*(\{|where\b)' -g '*.rs' -g '!**/fixtures/**' | grep -c 'pub fn'` (808 hits).
- Review: all, by reachability. Real: none; the public functions reachable from the crate roots of `incan_lowering`, `incan_frontend` and `incan_driver` return typed errors. Not real, counted with the signatures that span lines: 565 `pub fn` in private modules of `incan_lowering`, 242 in Rust facets and the native runtime that Incan imports, where `String` is how an Incan `str` error crosses, and 1 in the binary-only rustc driver. One one-line hit is a false positive: `corpus.rs`'s `produced_initializers` returns `CorpusError`, and the `String` belongs to its map. Reachability follows `pub mod` declarations, so it is approximate.
- Fix: Judgment per API: a typed error enum. Changes signatures for Rust callers; no runtime behavior change.

### RS8 `Rc<RefCell<_>>`

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n 'Rc<RefCell<' -g '*.rs' -g '!**/fixtures/**'`

### RS9 Declarative macros outside the derive crate

- Source: `CONTRIBUTING.md`, "Macro Discipline"; `readable-maintainable-rust.md`, "Macro Discipline".
- Search: `rg -n 'macro_rules!' -g '*.rs' -g '!**/fixtures/**' -g '!loaves/stdlib/derive/incan_derive/**'`
- Review: all 36. Real: none. Every macro documents its expansion, 3 of them under a comment that states the deliberate exception; 2 hits are those comments.
- Fix: Mechanical to document the expansion; a judgment per macro to replace it with generics. No behavior change.

### RS10 Collecting only to iterate again

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P 'collect::<Vec<_>>\(\)\.(iter|into_iter)\(' -g '*.rs' -g '!**/fixtures/**'`

### RS11 Builtin trait names as literals in compiler layers

- Source: `.agents/learnings.md`, "RFC 041 (first-class Rust interop) implementation notes".
- Search: `rg -n '"(Clone|Copy|Debug|Default|Eq|PartialEq|Ord|PartialOrd|Hash|Display)"' -g '*.rs' loaves/compiler`
- Review: all 2. Real: none; Lowering, the checker and their tests name builtin traits through the canonical vocabulary helpers. Not real: the `Copy` variant of the stored-read shape in `incan_mir_plan_native/src/records/schema_body_records.rs`, a record name rather than a trait, and 1 rustdoc line.
- Fix: Mechanical: the canonical vocabulary helpers. No behavior change.

### RS12 `Err(_)` arms that drop the error

- Source: `readable-maintainable-rust.md`, "Clear error handling" ("don't lose context when mapping"); `.agents/skills/review-incan-source-quality/SKILL.md`, "safety over silence".
- Search: `rg -n 'Err\(_\)\s*=>' -g '*.rs' -g '!**/fixtures/**'`
- Review: all 63. Real: none. Not real: 9 are Incan source text inside Rust strings, 2 tests assert a rejection, 21 map errors that carry nothing (integer and float conversions, try-lock, closed semaphore and oneshot errors, a poisoned lock, `strip_prefix`, a missing key raised as the same `KeyError`) into the API's own result, 3 keep the input in a typed error, and 27 are deliberate and commented: tolerant lexing, a versioned decode, cache bypasses that read again, protocol replies, a listener retired when it cannot accept, a panic payload already written to stderr, classifications that hand the value to another lowering route, conversions that cannot fail, and COMIC codecs that write nothing on refusal, as their Incan twins do.
- Fix: Judgment per site: propagate or carry the cause. Can change behavior, since failures surface instead of empty results.
- Each hit either swallows a failure or replaces its cause. `unwrap_or` and `unwrap_or_else` are not counted: `.agents/learnings.md` allows them.

### RS13 Errors stringified without their operation

- Source: `readable-maintainable-rust.md`, "Clear error handling" and "Error taxonomy".
- Search: `rg -n -P 'map_err\(\|\w*\|\s*\w+\.to_string\(\)\)' -g '*.rs' -g '!**/fixtures/**'`
- Review: all 131. Real: none; filesystem and I/O failures name their operation and path, in Lowering through its `file_access` module. Not real: typed project errors whose text already names the failure (`LibraryManifestError`, `LoafIndexError`, `GraphArtifactError`, `DigestError`, receipt and driver errors among them), static refusal strings, test helpers whose boxed error carries its message, the primitives `file.rs` and `mapping.rs` host boundary, where `std.fs` adds the operation and path itself, and 4 native runtime builtins whose contract promises the native error's display text.
- Fix: Mechanical per site: name the operation and the path. Changes only error text.
- `std::io::Error` text carries no path, so each hit loses the file and the operation.

## Incan rules

### IN1 Inline error plumbing

- Source: `readable-incan.md`, "Helpers" ("Repeated plumbing is written once … not `.map_err((error) => error.message())` at every call"), which `AGENTS.md` makes binding for all Incan code.
- Search: `rg -n -P 'map_err\(\((\w+)\) => \1\.message\(\)\)' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 18 matching lines. Five real sites remain in `loaves/platform/tests/test_store_record_journal.incn`, which is protected during concurrent journal work. The other 13 matching lines are generated program text in the release-verifier, release-script, runner-options, runner-executables, engine-protocol, engine-resources, lowering-records, and vocabulary programs. Executable source outside that protected test uses shared typed converters; the narrow raw search includes source strings and misses wrapped closures. `incan run scripts/rewrite_message_plumbing.incn -- --check` reports zero rewrites and zero kept sites.
- Fix: Mechanical: the shared helpers, applied by the rewrite tool. No behavior change: each helper renders the message the inline plumbing rendered.
- `std.fs` errors render `"{operation} {path}: {detail}"`, so the helpers keep that context.

### IN2 String-literal `match` arms

- Source: `readable-maintainable-rust.md`, "Stringly-typed APIs"; `.agents/skills/review-incan-source-quality/SKILL.md` ("stringly or byte-twiddling logic without named intent"); repository rule: closed sets are `Enum(str)`.
- Search: `rg -n -P '^\s+"[^"]*"(\s*\|\s*"[^"]*")*\s*=>' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 186. Real: none; internal closed sets are `Enum(str)` and the `""` sentinels are `Option`s. Not real: arms that parse external text at a boundary (datetime format and `strptime` directives, hex digits, wire kinds into enums, among them the node kinds, submodes and clause kinds the checked vocabulary reader takes from the compiler's checked records, semver prefixes, TOML keys), generated Rust source inside a string, and test data keyed by text.
- Fix: Judgment per site: an `Enum(str)` or an `Option`. No behavior change.

### IN3 Repeated kind checks

- Source: `.agents/learnings.md`, "Name repeated kind checks".
- Search: `rg -n -P '(\w+(?:\.\w+)*) == "[^"]*" or \1 == "' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 37. Real: none; path-component checks share `loaves/platform/src/path_components.incn`, the base58 and base85 codecs share one whitespace predicate, and the trace writer names the destinations that write no file once. Not real: 12 CLI option aliases, 12 parses of external text, 4 inside a named predicate, 3 in tests and 6 single short checks.
- Fix: Mechanical: one shared predicate for each grouping. No behavior change.

### IN4 Imports after the first declaration

- Source: `readable-incan.md`, "The shape of a module" ("Imports come first").
- Search: the `lateimport` findings of [`incan_structure.awk`](#incan_structureawk).
- The earlier matcher counted only private imports. Count public re-exports as top-level imports too.
- Hits: none; `loaves/compiler/incan_mir_plan/src/lib.incn` imports before its declarations.

### IN5 Long lines

- Source: `readable-incan.md`, "Lines and names".
- Search: `rg -n '^.{121,}' -g '*.incn' -g '!**/fixtures/**'`
- Real: all 1,869. #3575 tracks wrapping them, with the Rust lines over 120 that rustfmt leaves.

### IN6 Rewrapping an error that `?` would propagate

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("verbose `match` blocks that just rewrap a `Result` where `?` would read naturally"); `.agents/learnings.md`, "Async result passthrough should stay direct".
- Search: `rg -n -P 'Err\((\w+)\)\s*=>\s*(return\s+)?Err\(\1\)\s*$' -g '*.incn' -g '!**/fixtures/**'`
- Hits: none; each rewrap is `?`. The iterator-protocol defaults bind the polled value before matching it (`polled: Result[Option[T], E] = self.__next__()`, then `match polled?:`), the shape that the dev.10 compiler, which builds the standard library in a release, types.
- Fix: Mechanical; no behavior change.

### IN7 String literal wrappers

- Source: `.agents/learnings.md`, "String literal wrappers are showcase noise".
- Search: `rg -n '(?:^|[^.\w])str\("' -g '*.incn' -g '!**/fixtures/**'`
- Hits: none.

### IN8 Boolean equality

- Source: `.agents/learnings.md`, "Boolean equality checks are noise".
- Search: `rg -n -P '[!=]= (true|false)\b' -g '*.incn' -g '!**/fixtures/**'`

### IN9 Ceremony helpers

- Source: `.agents/learnings.md`, "Ceremony helpers need a job".
- Search: `rg -n 'def (empty|_?clone)_\w+\(' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 6. Real: none. `empty_registry` in `internal_models_bindings` is the free function through which Rust builds an empty `KindRegistry`: Rust reaches Incan through free functions, not class methods. Not real: 2 helpers that clone a source tree or an output, 2 that carry a stated invariant or encode through the production codec, and 1 test function named after its subject.
- Fix: Mechanical; no behavior change.
- Each hit passes on review when it carries a type witness, a cross-stage invariant or a boundary contract; the count is the review set.

### IN10 `Err(_)` arms that drop the error

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("safety over silence"); `readable-maintainable-rust.md`, "Clear error handling".
- Search: `rg -n 'Err\(_\)\s*=>' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 340. Real: none. Not real: tests that assert a rejection or count until one, UTF-8 decode errors that only locate a byte while the caller names the subject, integer parse fallbacks, errors that carry nothing (a missing key, an unknown id, a poisoned lock that the next read or write reports), the COMIC text reader's typed refusals, manifest reads that intake already validated, shape probes whose next step reports, versioned or legacy read fallbacks, protocol and security replies, and deliberate recoveries (cache, view and receipt misses that redo the work, documented lossy reads), each with a comment that says why. Also not real: path-dependency and workspace walks that leave an unreadable manifest or an unresolved path to the lock or the graph that names why, unit descriptions an earlier Oven wrote, which bind nothing admitted, the crash matrix's switch when it is not armed, the probe of whether a directory is installed when no home is set, and test thread joins whose panic carries no message.
- Fix: Judgment per site. Can change behavior, since failures surface.

### IN11 Stale Python script names

- Source: `AGENTS.md`, "No Python in production logic" (the checks are Incan programs, so a `.py` name in their usage text is a stale fact).
- Search: `rg -n -P '\b[a-z_]+\.py\b' scripts workspaces/docs-site/utils -g '*.incn'`
- Hits: one line in the spelling scan's ignore list names two historical paths so `--root` can still audit older checkouts. The four checkers and the Markdown table utility report their Incan invocations in help and option errors.

### IN12 Declarations without a docstring

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("docstrings on every authored declaration, including private/internal helpers"); `.agents/skills/review/SKILL.md`, Checklist 5.
- Search: the `nodoc` findings of [`incan_structure.awk`](#incan_structureawk).
- Hits: none.
- Fix: Mechanical, but each docstring must be written. No behavior change.
- The search skips bodyless method signatures. Correcting header handling recovered six concrete declarations that followed abstract signatures.

### IN13 Helpers nested in function bodies

- Source: `readable-incan.md`, "Helpers" ("Each distinct job is its own small function").
- Search: the `nested` findings of [`incan_structure.awk`](#incan_structureawk).

### IN14 Positional magic numbers

- Source: `readable-incan.md`, "Helpers" ("A decision gets a name … a constant named after the rule, not an inline expression"); `.agents/skills/review/SKILL.md`, Checklist 3 ("magic constants").
- Search: `rg -n '\w\[([2-9]|[1-9][0-9]+)\]' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 82. Real: none; record fields, split text and `argv` are read through named positions or decoded models. Not real: the operands of a standard builder call, read once its arity is checked, tests that check a fixture-list element or a produced layout (argv, output lines, spans, frame bytes), a contract harness's replies keyed by request id, dicts keyed by pid or build ordinal, generated source inside strings, a docstring, place-value digits and byte order, benchmarks that print the first sorted elements, and examples that index their own literal lists.
- Fix: Judgment per record shape: named constants or a decoded model. No behavior change.

### IN15 One fact, one home: the toolchain version

- Source: `.agents/skills/review/SKILL.md`, Checklist 8 ("Single source of truth is preserved"); `.agents/learnings.md`, "Single-source plans prevent split brain".
- Search: `rg -n -F '0.6.0-dev.16' -g '*.incn' -g '*.rs' -g '!**/fixtures/**'`
- Homes: `TOOLCHAIN` in `workspaces/oven/src/home_paths.incn`, `TOOLCHAIN_VERSION` in `scripts/release_support.incn` and `TOOLCHAIN_NAME` in `workspaces/benchmarks/benchmark_support.incn`; the other three are examples: one in rustdoc and two in a comment and a docstring of `workspaces/contracts/src/compare.incn`. Real: none; the spellings beside the homes now read them.

### IN16 Failure messages that name no subject

- Source: `readable-maintainable-rust.md`, "Clear error handling" ("keep error messages actionable"); repository rule: an error names its path or operation.
- Search: `rg -n 'Err\("(cannot|could not|failed to|unable to|invalid|malformed|missing|unexpected|corrupt)[^"{]*"\)' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 41. Real: none; parser and decoder messages name the file, key or record. Not real: test, fixture and support assertions that name their scenario, and messages that state their condition completely; the two in `compiler_executable_metadata` carry the cell through `{cell:?}`, which the search still matches.
- Fix: Mechanical per site: add the subject. Changes only error text.

### IN17 Rust borrows spelled in Incan code

- Source: `workspaces/docs-site/docs/language/reference/explicit_ownership.md`, "Annotation names" and "Native calls": Incan spells borrowed access `Borrowed[T]` and `BorrowedMut[T]`; `&T` and `&mut T` are the Rust signatures they map to.
- Search: `rg -n -P '(^|[(,=\[:]\s*)&(mut\s+)?[A-Za-z_]|&mut\b|: &\w|-> &\w' -g '*.incn' -g '!**/fixtures/**'`
- Review: all 104. Real: none. Each hit but one is Rust source or rustc output that an Incan program holds as text: the checker artifact codec generator (90), the glob-import tool's test (7) and Oven fixtures and tests (6). The last is an HTML `&gt;` entity in the learning-journey check. Most of the 2,337 hits at `dd3ee72d8` were in the Incan-authored lowering, which the Rust `loaves/compiler/incan_lowering` has since replaced.

## Markdown and process rules

### MD1 Hard-wrapped prose

- Source: `AGENTS.md`, "Docs-site Workflow" ("Line length: no hard wrap … and other non-code markdown files"); `.agents/skills/review/SKILL.md`, Checklist 5.
- Search: [`markdown_wrap.awk`](#markdown_wrapawk) over every tracked `*.md` outside `fixtures`.
- Review: all 31. Real: none. Not real: 24 in closed RFCs, whose text is never edited; the button rows of `workspaces/docs-site/docs/index.md` (2), the generated `workspaces/docs-site/docs/language/reference/feature_inventory.md` (3) and `workspaces/benchmarks/results/results.md` (1), and a deliberate line break spelled with two trailing spaces in `.agents/skills/create-github-issue/SKILL.md`.
- Fix: mechanical (join the lines); no behavior change.

### MD2 RFC references in user-facing docs

- Source: `.agents/skills/review/SKILL.md`, Checklist 5 ("User-facing docs do not lean on RFC references").
- Search: `rg -n -P '\bRFC[ -]?\d{2,3}\b|/RFCs/closed/' workspaces/docs-site/docs/language workspaces/docs-site/docs/tooling workspaces/docs-site/docs/start_here workspaces/docs-site/docs/project workspaces/docs-site/docs/comparisons -g '!**/reference/language.md' -g '!**/feature_inventory.md'`
- Links to the RFC index for contributors are not matched.

### MD3 Workstation paths

- Source: `.agents/learnings.md`, "Never expose local paths".
- Search: `git grep -n -I -E '/Users/[A-Za-z]|/home/[a-z]|/var/folders/[a-z0-9_]' -- ':!workspaces/contracts/fixtures'`
- Review: all 12. Real: none. Each hit is a placeholder path in a guide or a closed RFC, a synthetic test value, or prose that names a fixture, home and job in one phrase. Oven's engine protocol test builds its macOS-style temporary directory below the test root.

### PR1 Production Python

- Source: `AGENTS.md`, "No Python in production logic".
- Search: `git ls-files '*.py'`; every file must be a docs-site hook, lexer or extraction script, a benchmark baseline, the pip shim, an agent hook or a research script.

### PR2 Unlisted Oven tests

- Source: `scripts/oven_tests.incn` (the passing ids must equal `workspaces/contracts/oven-tests.txt`).
- Search: the `test_` definitions of `workspaces/oven/src/test_*.incn` and `loaves/*/*/tests/test_*.incn`, spelled `<file>::<name>`, compared with the registry: `for f in $(git ls-files 'workspaces/oven/src/test_*.incn' 'loaves/*/*/tests/test_*.incn'); do sed -nE "s/^ *(pub )?(async )?(def|fn) (test_[A-Za-z0-9_]+)\\(.*/$(basename "$f")::\\4/p" "$f"; done | LC_ALL=C sort | diff - <(LC_ALL=C sort workspaces/contracts/oven-tests.txt)`

## Sizes and methods

`incan run scripts/check_source_shape.incn` runs the size scan and the methods scan (T9.4 and T8.3) at every dev line's boundary, beside the searches above.

- Files over 1,300 lines: 0. Functions over 120 lines: 0 (counted from each definition to the last line of its body).
- State-threading families: 34 of three or more top-level functions in one file threading a `mut` parameter of one type. 26 thread Crumb's `Budget` meter, which stays a parameter. The other 8 thread a resource, sink, cursor or test harness the functions use, like `Budget`: the store `Transaction` in `compiler_graph_records.incn`, the page codec `Reader` in `installation_codec.incn` and `installation_intent.incn`, the observation `Ledger` in `unit_sources.incn`, the error lists the two docs-site checks append to, the LSP contract `Peer` and the engine test `Channel`.
- The families that threaded state are methods now. `Census`, `PreparedBodyRecordSource`, `_StrptimeFields` and the platform's `Connection` own their steps, and new types own the rest: `RowValueWriter` the Crumb row request's values, `_ByteWriter` the ordinal map's buffer, `Discovery` and `GroupQueue` the contract batch's work queue, and `OwnerMarks` a source projection's scope marks.
- Free functions threading state: 103 Incan functions whose first parameter is `mut` (`rg -n '^(pub )?def \w+\(mut \w+:' -g '*.incn' -g '!**/fixtures/**'`), and 216 with a later `mut` parameter (`rg -n -P '^(pub )?def \w+\(.*,\s*mut \w+:' -g '*.incn' -g '!**/fixtures/**'`).

## Structural searches

Run each with `git ls-files -z '<glob>' | xargs -0 awk -f <program>`, writing the program to a scratch file first.

### incan_structure.awk

Over `*.incn` outside `fixtures`. It skips string bodies, so docstring examples are not read as code.

```awk
# Prints `<rule>\t<file>:<line>:<text>`: nested (a def inside a function body), lateimport (a top-level import after
# the first declaration) and nodoc (a def, model, class, enum, trait or newtype whose body does not open with a string).
function indent(s) { match(s, /^[ ]*/); return RLENGTH }
function quote_at(text, start,    char, triple) {
  char = substr(text, start, 1)
  if (char != "\"" && char != "\047") return ""
  triple = char char char
  return substr(text, start, 3) == triple ? triple : char
}
function after_quote(text, start, quote,    i, width) {
  width = length(quote)
  for (i = start; i <= length(text); i++) {
    if (substr(text, i, 1) == "\\") {
      if (i == length(text)) return -1
      i++; continue
    }
    if (substr(text, i, width) == quote) return i + width
  }
  return 0
}
# An unclosed triple quote or an escaped physical newline carries the delimiter forward.
function quote_continues(quote, following) { return following < 0 || (!following && length(quote) == 3) }
function multiline_quote(text, active,    i, quote, following) {
  i = active == "" ? 1 : after_quote(text, 1, active)
  if (quote_continues(active, i)) return active
  if (!i) return ""
  while (i <= length(text)) {
    if (substr(text, i, 1) == "#") break
    quote = quote_at(text, i)
    if (quote == "") { i++; continue }
    following = after_quote(text, i + length(quote), quote)
    if (following <= 0) return quote_continues(quote, following) ? quote : ""
    i = following
  }
  return ""
}
function code_after(text, position) { return substr(text, position) !~ /^[ \t]*(#.*)?$/ }
# Pending documentation: 1 is the header, 2 the first statement, 3 a multiline literal.
function documentation_after_header(text) {
  if (text ~ /^[^#]*:[ \t]*\.\.\.[ \t]*(#.*)?$/) return 0
  return text ~ /:[ \t]*(#.*)?$/ ? 2 : 1
}
FNR == 1 { depth = 0; seen = 0; multiline = ""; pending = 0 }
{
  line = $0
  if (multiline != "") {
    if (pending == 3) {
      # Finish the declaration's potential multiline docstring.
      following = after_quote(line, 1, multiline)
      if (quote_continues(multiline, following)) next
      if (!following || code_after(line, following)) print "nodoc\t" at
      pending = 0
      multiline = following ? multiline_quote(substr(line, following), "") : ""
    } else multiline = multiline_quote(line, multiline)
    next
  }
  if (line ~ /^[ ]*$/ || line ~ /^[ ]*#/) next
  ind = indent(line)
  if (pending == 2) {
    # A function docstring is a standalone string literal, including either quote style.
    quote = quote_at(line, ind + 1)
    if (quote != "") {
      following = after_quote(line, ind + 1 + length(quote), quote)
      if (quote_continues(quote, following)) { multiline = quote; pending = 3; next }
      if (!following || code_after(line, following)) print "nodoc\t" at
      pending = 0
      multiline = following ? multiline_quote(substr(line, following), "") : ""
      next
    }
    print "nodoc\t" at
    pending = 0
  }
  multiline = multiline_quote(line, "")
  is_def = (line ~ /^[ ]*(pub(\([a-z]+\))? )?(async )?(def|fn) [A-Za-z_]/)
  is_type = (line ~ /^[ ]*(pub(\([a-z]+\))? )?(model|class|enum|trait|newtype) [A-Za-z_]/)
  if (pending == 1) {
    # A bare abstract method has no colon. Let the next declaration or dedent end its header.
    starts_declaration = is_def || is_type || line ~ /^[ ]*@/
    ends_header = ind < sind[depth] || (ind == sind[depth] && starts_declaration)
    if (!ends_header) {
      pending = documentation_after_header(line)
      next
    }
    pending = 0
  }
  while (depth > 0 && ind <= sind[depth]) depth--
  if (is_def && depth > 0 && kind[depth] == "def") print "nested\t" FILENAME ":" FNR ":" line
  if (ind == 0) {
    if (line ~ /^(pub(\([a-z]+\))? )?(from [^ ]+ import |import [^ ])/ && seen) print "lateimport\t" FILENAME ":" FNR ":" line
    if (is_def || line ~ /^(pub(\([a-z]+\))? )?(async )?(model|class|enum|trait|newtype|const|static|type|module) / || line ~ /^@/) seen = 1
  }
  if (is_def || is_type) {
    depth++; sind[depth] = ind; kind[depth] = (is_def ? "def" : "type")
    at = FILENAME ":" FNR ":" line
    pending = documentation_after_header(line)
    next
  }
  if (line ~ /^[ ]*module [A-Za-z_]+:/) { depth++; sind[depth] = ind; kind[depth] = "module"; next }
}
```

### markdown_wrap.awk

Over `*.md` outside `fixtures`. It prints the first line of each paragraph or list item that continues on the next line, skipping front matter, fenced code, tables, headings, HTML, admonitions, snippets and link definitions.

```awk
function prose(s) {
  if (s ~ /^[ \t]*$/ || s ~ /^[ \t]/) return 0
  if (s ~ /^(#|\||>|<|!!!|\?\?\?|---|\*\*\*|___|--8<--|\[[^]]*\]:|\{|:::)/) return 0
  return 1
}
function item(s) { return s ~ /^[ ]*([-*+]|[0-9]+[.)])[ ]+[^ ]/ }
FNR == 1 { fence = 0; front = 0; prevkind = ""; reported = 0 }
FNR == 1 && /^---[ ]*$/ { front = 1; next }
front { if ($0 ~ /^---[ ]*$/) front = 0; next }
/^[ ]*(```|~~~)/ { fence = !fence; prevkind = ""; next }
fence { next }
{
  kind = ""
  if (item($0)) kind = "item"
  else if (prose($0)) kind = "prose"
  else if ((prevkind == "item" || prevkind == "cont") && $0 ~ /^[ ]{2,4}[^ *+0-9|>`<!-]/ && $0 !~ /^[ ]*([-*+]|[0-9]+[.)])[ ]/) kind = "cont"
  if ((kind == "prose" && prevkind == "prose") || (kind == "cont" && (prevkind == "item" || prevkind == "cont"))) {
    if (!reported) { print FILENAME ":" startline ":" start; reported = 1 }
  } else { reported = 0; start = $0; startline = FNR }
  if (kind == "item") { reported = 0; start = $0; startline = FNR }
  prevkind = kind
}
```
