# Anti-pattern inventory

Every anti-pattern the repository's own rules name, with the rule's source, one search that finds its violations, and the count of what it finds. The sources hold the rules and their reasons; this file holds only the searches and the counts, so a rule is changed at its source and never here.

## How to read and rerun it

- Run every search from the repository root with ripgrep 14. A search whose count needs structure that a regular expression cannot see (fenced code, docstrings, scopes) names an awk program from [Structural searches](#structural-searches).
- Incan scope is every `*.incn` file outside a `fixtures` directory, and Rust scope is every `*.rs` file outside one. Contract and Loaf fixtures keep the shape their cases assert, so they are not counted.
- **Before** is the count at `dd3ee72d8` (the `queue/square-1` head this inventory was built from). **Now** is the count at the commit that last changed this file. A clearing commit updates its own rule's **Now**.
- **Real** counts the **Now** hits that violate the rule, leaving out those the search over-approximates (comments, user-facing advice text, generated pages), as the notes under each rule list them. A rule whose count changed without a review of its hits reads "pending review".
- Some hits sit in paths other lanes were rewriting when this was built: `workspaces/oven/src/compiler_body_publication.incn`, `loaves/compiler/internal_models/src/compiled_body_rows.incn`, `loaves/platform/src/store/index.incn` and `loaves/toolchain/incan-lsp/`. They are counted, and listed as lane hits, but not cleared here.

## Summary

| ID | Rule | Before | Real | Now |
| --- | --- | ---: | ---: | ---: |
| RS1 | `.unwrap()` / `.expect("…")` in Rust | 6 | 25 | 26 |
| RS2 | `.expect()` spelled `unwrap_or_else(\|…\| panic!(…))` | 11 | 11 | 11 |
| RS3 | `panic!` control flow (tests and production) | 284 | pending review | 270 |
| RS4 | Wildcard `use …::*;` | 644 | pending review | 725 |
| RS5 | `&String`, `&Vec<T>`, `&Box<T>` parameters | 6 | pending review | 92 |
| RS6 | Numeric `as` casts | 290 | pending review | 974 |
| RS7 | `pub fn … -> Result<_, String>` | 32 | pending review | 443 |
| RS8 | `Rc<RefCell<_>>` | 0 | 0 | 0 |
| RS9 | `macro_rules!` outside `incan_derive` | 22 | pending review | 37 |
| RS10 | `collect::<Vec<_>>()` only to iterate again | 0 | 0 | 0 |
| RS11 | Builtin trait names as string literals in compiler layers | 3 | pending review | 55 |
| RS12 | `Err(_) =>` arms that drop the error (Rust) | 47 | pending review | 70 |
| RS13 | `map_err(\|e\| e.to_string())` that drops the operation | 106 | pending review | 345 |
| IN1 | Inline `.map_err((error) => error.message())` plumbing | 2589 | pending review | 3920 |
| IN2 | String-literal `match` arms where an `Enum(str)` belongs | 172 | pending review | 184 |
| IN3 | Repeated `kind == "a" or kind == "b"` chains | 46 | pending review | 44 |
| IN4 | Imports after the first declaration | 1 | 5 | 5 |
| IN5 | Incan lines over 120 characters | 1252 | 2040 | 2040 |
| IN6 | `Err(e) => return Err(e)` where `?` reads directly | 32 | pending review | 25 |
| IN7 | `str("literal")` wrappers | 8 | 7 | 7 |
| IN8 | `== true` / `== false` comparisons | 0 | 0 | 0 |
| IN9 | Ceremony helpers `empty_*` / `clone_*` | 26 | pending review | 6 |
| IN10 | `Err(_) =>` arms that drop the error (Incan) | 407 | pending review | 384 |
| IN11 | Stale Python script names in Incan programs | 13 | 0 | 1 |
| IN12 | Declarations without a docstring | 529 | pending review | 106 |
| IN13 | Helpers nested inside function bodies | 0 | 0 | 0 |
| IN14 | Positional magic numbers (`parts[3]`) | 257 | pending review | 399 |
| IN15 | The toolchain version spelled again where its constant exists | 11 | 0 | 4 |
| IN16 | Failure messages that name no subject | 341 | pending review | 148 |
| MD1 | Hard-wrapped Markdown prose | 34 | 0 | 0 |
| MD2 | RFC references in user-facing docs | 12 | 0 | 0 |
| MD3 | Workstation paths in committed text | 8 | 0 | 9 |
| PR1 | Production Python outside the allowed uses | 0 | 0 | 0 |
| PR2 | Oven tests missing from `workspaces/contracts/oven-tests.txt` | 0 | 0 | 0 |

IN15 counts candidates, and IN16 counts a superset to review one by one: a message that names its subject in the surrounding error type passes.

## Rust rules

### RS1 `.unwrap()` / `.expect("…")`

- Source: `AGENTS.md`, "CRITICAL — NO `.unwrap()` / `.expect()` ANYWHERE"; `.agents/skills/review/SKILL.md`, Checklist 1.
- Search: `git grep -n -P '^\s*(?![/\s]).*(?:\.unwrap\(\)|\.expect\(")' -- '*.rs' ':(exclude,glob)**/fixtures/**'`. The lookahead leaves a leading dot available to match a call on a continuation line.
- Real: 25 test calls in Lowering's `record_codec_parity.rs` and `scalar_store.rs`, the old record codec that the one-graph issue deletes, so they are not cleared first. The ABI string codec tests, `plan_modules/tests.rs` and `producer_trace.rs` return their errors. One extra hit is the advice string about Incan's `.unwrap()` in `loaves/kernel/incan_syntax/src/diagnostics/catalog/errors/types/mismatches_and_functions.rs`. The parser's `self.expect(&TokenKind…)` returns a `Result` and has a different argument shape.

### RS2 `.expect()` spelled as `unwrap_or_else(|…| panic!(…))`

- Source: `AGENTS.md`, "CRITICAL — NO `.unwrap()` / `.expect()`"; `readable-maintainable-rust.md`, "Panics on recoverable paths".
- Search: `rg -n -P 'unwrap_or_else\(\|[^|]*\|\s*panic!' -g '*.rs' -g '!**/fixtures/**'`
- Hits: `incan_lang` (3), `incan_syntax/src/lexer/mod.rs` (2), `incan_frontend/src/typechecker/diagnostic_values.rs` (2), `loaves/stdlib/web/rust/src/lib.rs` (4).

### RS3 `panic!` control flow

- Source: `.agents/skills/review/SKILL.md`, closing checklist ("panic helpers, panic-style control flow"); `AGENTS.md`, "Error handling in tests".
- Search: `rg -n 'panic!\(' -g '*.rs' -g '!**/fixtures/**'`
- Split: 268 in test context (a file under a `tests` directory, a `tests.rs` file, or a line after `#[cfg(test)]`), 16 in production. Four of the production hits are `loaves/stdlib/primitives/rust/src/errors.rs`, which raises Incan's runtime errors by design.

### RS4 Wildcard imports

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid"; `readable-maintainable-rust.md`, quick reference.
- Search: `rg -n '^\s*(pub(\([^)]*\))? )?use [^;]*::\*;' -g '*.rs' -g '!**/fixtures/**'`
- Split: 442 are `use super::*;`, mostly in split submodules and test modules. Lane hits: 37 in `loaves/toolchain/incan-lsp/`.

### RS5 Borrowed owning containers as parameters

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P '\w+: &(String\b|Vec<|Box<)' -g '*.rs' -g '!**/fixtures/**'`
- `&mut String` and `&mut Vec<T>` are not matched: a callee that pushes needs them.

### RS6 Numeric `as` casts

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P '^\s*[^/\s].*\bas (u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64)\b' -g '*.rs' -g '!**/fixtures/**'`
- Lane hits: 18.

### RS7 `Result<_, String>` in public functions

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid"; `.agents/skills/review/SKILL.md`, Checklist 4.
- Search: `rg -n -P '\bpub fn [^{;]*-> Result<.*, ?String>' -g '*.rs' -g '!**/fixtures/**'`

### RS8 `Rc<RefCell<_>>`

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n 'Rc<RefCell<' -g '*.rs' -g '!**/fixtures/**'`

### RS9 Declarative macros outside the derive crate

- Source: `CONTRIBUTING.md`, "Macro Discipline"; `readable-maintainable-rust.md`, "Macro Discipline".
- Search: `rg -n 'macro_rules!' -g '*.rs' -g '!**/fixtures/**' -g '!loaves/stdlib/derive/incan_derive/**'`

### RS10 Collecting only to iterate again

- Source: `AGENTS.md`, "Rust Anti-Patterns to Avoid".
- Search: `rg -n -P 'collect::<Vec<_>>\(\)\.(iter|into_iter)\(' -g '*.rs' -g '!**/fixtures/**'`

### RS11 Builtin trait names as literals in compiler layers

- Source: `.agents/learnings.md`, "RFC 041 (first-class Rust interop) implementation notes".
- Search: `rg -n '"(Clone|Copy|Debug|Default|Eq|PartialEq|Ord|PartialOrd|Hash|Display)"' -g '*.rs' loaves/compiler`
- Real: `loaves/compiler/incan_frontend/src/body_ir/rust_values.rs:32` and `:64` push `"Copy"`. The third hit is a rustdoc example.

### RS12 `Err(_)` arms that drop the error

- Source: `readable-maintainable-rust.md`, "Clear error handling" ("don't lose context when mapping"); `.agents/skills/review-incan-source-quality/SKILL.md`, "safety over silence".
- Search: `rg -n 'Err\(_\)\s*=>' -g '*.rs' -g '!**/fixtures/**'`
- Each hit either swallows a failure or replaces its cause. `unwrap_or` and `unwrap_or_else` are not counted: `.agents/learnings.md` allows them.

### RS13 Errors stringified without their operation

- Source: `readable-maintainable-rust.md`, "Clear error handling" and "Error taxonomy".
- Search: `rg -n -P 'map_err\(\|\w*\|\s*\w+\.to_string\(\)\)' -g '*.rs' -g '!**/fixtures/**'`
- `std::io::Error` text carries no path, so each hit loses the file and the operation. Lane hits: 5.

## Incan rules

### IN1 Inline error plumbing

- Source: `readable-incan.md`, "Helpers" ("Repeated plumbing is written once … not `.map_err((error) => error.message())` at every call"), which `AGENTS.md` makes binding for all Incan code.
- Search: `rg -n -P 'map_err\(\((\w+)\) => \1\.message\(\)\)' -g '*.incn' -g '!**/fixtures/**'`
- The original inventory found 1287 in sources and 1302 in tests. `std.fs` errors already render `"{operation} {path}: {detail}"`, so these hits repeat plumbing without losing context.
- The native Crumb row fixture reuses one named renderer per error type across its seven existing cases.
- The Markdown table utility shares its filesystem error renderer across six operations.
- Documentation contract checks compile search and capture patterns through one helper.
- Repository checkers and their fixtures share typed filesystem diagnostics and regex compilation.
- The US English checker uses the shared renderers for filesystem operations and the letter-run pattern.
- The development-loop benchmark and its retained-report command share the typed filesystem diagnostic.

### IN2 String-literal `match` arms

- Source: `readable-maintainable-rust.md`, "Stringly-typed APIs"; `.agents/skills/review-incan-source-quality/SKILL.md` ("stringly or byte-twiddling logic without named intent"); repository rule: closed sets are `Enum(str)`.
- Search: `rg -n -P '^\s+"[^"]*"(\s*\|\s*"[^"]*")*\s*=>' -g '*.incn' -g '!**/fixtures/**'`
- Lane hits: 9. A hit that parses external text into an enum at one boundary is the enum's constructor and passes on review.

### IN3 Repeated kind checks

- Source: `.agents/learnings.md`, "Name repeated kind checks".
- Search: `rg -n -P '(\w+(?:\.\w+)*) == "[^"]*" or \1 == "' -g '*.incn' -g '!**/fixtures/**'`

### IN4 Imports after the first declaration

- Source: `readable-incan.md`, "The shape of a module" ("Imports come first").
- Search: the `lateimport` findings of [`incan_structure.awk`](#incan_structureawk).
- The earlier matcher counted only private imports. Count public re-exports as top-level imports too.
- Remaining verified hits: five statements in `loaves/compiler/incan_mir_plan/src/lib.incn` at lines 169–228. The primitive async and I/O imports precede declarations. The scanner skips both multiline string delimiters, including the fixture text in `scripts/test_check_doc_paths.incn`.

### IN5 Long lines

- Source: `readable-incan.md`, "Lines and names".
- Search: `rg -n '^.{121,}' -g '*.incn' -g '!**/fixtures/**'`
- Real: all. `incan fmt` removes 828 and keeps 1,212 it does not wrap; 311 are generated by `scripts/generate_executable_projection.incn`. #3575 tracks wrapping them, with the 1,391 Rust lines over 120 that rustfmt leaves.

### IN6 Rewrapping an error that `?` would propagate

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("verbose `match` blocks that just rewrap a `Result` where `?` would read naturally"); `.agents/learnings.md`, "Async result passthrough should stay direct".
- Search: `rg -n -P 'Err\((\w+)\)\s*=>\s*(return\s+)?Err\(\1\)\s*$' -g '*.incn' -g '!**/fixtures/**'`

### IN7 String literal wrappers

- Source: `.agents/learnings.md`, "String literal wrappers are showcase noise".
- Search: `rg -n '(?:^|[^.\w])str\("' -g '*.incn' -g '!**/fixtures/**'`
- Hits: seven lines in the JSON numeric classifier in `loaves/stdlib/data/src/math.incn`.

### IN8 Boolean equality

- Source: `.agents/learnings.md`, "Boolean equality checks are noise".
- Search: `rg -n -P '[!=]= (true|false)\b' -g '*.incn' -g '!**/fixtures/**'`

### IN9 Ceremony helpers

- Source: `.agents/learnings.md`, "Ceremony helpers need a job".
- Search: `rg -n 'def (empty|_?clone)_\w+\(' -g '*.incn' -g '!**/fixtures/**'`
- Each hit passes on review when it carries a type witness, a cross-stage invariant or a boundary contract; the count is the review set.

### IN10 `Err(_)` arms that drop the error

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("safety over silence"); `readable-maintainable-rust.md`, "Clear error handling".
- Search: `rg -n 'Err\(_\)\s*=>' -g '*.incn' -g '!**/fixtures/**'`
- Lane hits: 2.
- The adjacency benchmark propagates failed graph operations and reports the workload and graph error. Its timing rows require complete results.
- Benchmark entry points reject unreadable arguments before selecting workloads. The examples runner reports a failure to start timeout lookup.
- The Comic writer checks report malformed expected outcomes by case ID. Valid decoder refusals stay outside the writer comparison.
- The hexadecimal speed test includes the codec error when valid input is refused.
- The Rust regex example handles the fallible constructor and reports which pattern failed.

### IN11 Stale Python script names

- Source: `AGENTS.md`, "No Python in production logic" (the checks are Incan programs, so a `.py` name in their usage text is a stale fact).
- Search: `rg -n -P '\b[a-z_]+\.py\b' scripts workspaces/docs-site/utils -g '*.incn'`
- Hits: one line in the spelling scan's ignore list names two historical paths so `--root` can still audit older checkouts. The four checkers and the Markdown table utility report their Incan invocations in help and option errors.

### IN12 Declarations without a docstring

- Source: `.agents/skills/review-incan-source-quality/SKILL.md` ("docstrings on every authored declaration, including private/internal helpers"); `.agents/skills/review/SKILL.md`, Checklist 5.
- Search: the `nodoc` findings of [`incan_structure.awk`](#incan_structureawk).
- The search skips bodyless method signatures. Correcting header handling recovered six concrete declarations that followed abstract signatures.
- The seven advanced async examples have no missing declaration docstrings.
- The core hash module documents each incremental operation and one-shot namespace method.
- The six class and trait examples document their concrete declarations, including override behavior and required adopter fields.
- The simple, intermediate and advanced examples have one remaining candidate in the Hello memory-budget input.
- The three Rust interop examples document their checked conversions, native adapters and example entry points.
- The Hello Web example and three verified web tutorial snippets document their response models, route handlers, and startup functions.
- The verified Errors and Models and Classes solutions document their exercise helpers and entry points.
- The eight compute and sorting benchmarks document their inputs, algorithms, and reported results.
- The vocabulary examples document their entry points and exported names. The constants example and Codegraph importer tests document their remaining concrete functions.
- System's typed byte streams document cursor and byte-order behavior, and the temporary-file helpers document path and error handling.
- The async error methods document their messages, unsent values, and lack of a chained error.
- The checked-namespace generator documents how it validates selectors and when it writes the native projection.
- The compiler record tests document the checking basis, compiled scope, overload membership, and fixed read source.
- The compiler model fixtures document namespace identities, manifest evidence, and unit-document validation.
- The civil interval, offset, and calendar helpers document their normalization, rendering, and month-end rules.
- The Oven evidence fixtures document producer replacement, store view recovery, typed observations, sealed index membership, and owner record selection.
- Oven's capture, sealed membership, and compiler owner records document their stored fields and reader checks.
- The executable declaration schemas document their retained identities, bindings, and initialization contracts.
- The executable body schemas document the fields and variants retained for checked execution.
- Oven's source graph records document retained fields, identity agreement, and reads limited to reachable records.
- Graph demand records document request capture and snapshot selection. Retained reading records document the value families and their publication generations.
- Unit publication helpers document the admitted producer, transported record, and stored refusal.
- Producer trace methods document the attempt clock and event writer. Lowering orders document their current namespace evidence and default order. The comparison defaults describe their reverse ordering and equality checks.

### IN13 Helpers nested in function bodies

- Source: `readable-incan.md`, "Helpers" ("Each distinct job is its own small function").
- Search: the `nested` findings of [`incan_structure.awk`](#incan_structureawk).

### IN14 Positional magic numbers

- Source: `readable-incan.md`, "Helpers" ("A decision gets a name … a constant named after the rule, not an inline expression"); `.agents/skills/review/SKILL.md`, Checklist 3 ("magic constants").
- Search: `rg -n '\w\[([2-9]|[1-9][0-9]+)\]' -g '*.incn' -g '!**/fixtures/**'`
- Split: 217 in sources, 40 in tests. Lane hits: 14. Indexes 0 and 1 are not counted.

### IN15 One fact, one home: the toolchain version

- Source: `.agents/skills/review/SKILL.md`, Checklist 8 ("Single source of truth is preserved"); `.agents/learnings.md`, "Single-source plans prevent split brain".
- Search: `rg -n -F '0.6.0-dev.11' -g '*.incn' -g '*.rs' -g '!**/fixtures/**'`
- Homes: `TOOLCHAIN` in `workspaces/oven/src/home_paths.incn`, `TOOLCHAIN_VERSION` in `scripts/release_support.incn` and `TOOLCHAIN_NAME` in `workspaces/benchmarks/benchmark_support.incn`; the fourth hit is a rustdoc example. Real: none; the spellings beside the homes now read them.

### IN16 Failure messages that name no subject

- Source: `readable-maintainable-rust.md`, "Clear error handling" ("keep error messages actionable"); repository rule: an error names its path or operation.
- Search: `rg -n 'Err\("(cannot|could not|failed to|unable to|invalid|malformed|missing|unexpected|corrupt)[^"{]*"\)' -g '*.incn' -g '!**/fixtures/**'`
- The benchmark commands identify the executable when source discovery fails. The benchmark and report commands identify invalid manifest files and fields, missing selected toolchain members, and malformed timing files.

## Markdown and process rules

### MD1 Hard-wrapped prose

- Source: `AGENTS.md`, "Docs-site Workflow" ("Line length: no hard wrap … and other non-code markdown files"); `.agents/skills/review/SKILL.md`, Checklist 5.
- Search: [`markdown_wrap.awk`](#markdown_wrapawk) over every tracked `*.md` outside `fixtures`.
- Not real: the button rows of `workspaces/docs-site/docs/index.md` (2), the generated `workspaces/docs-site/docs/language/reference/feature_inventory.md` (1, fixed in its generator) and the generated `workspaces/benchmarks/results/results.md` (1).

### MD2 RFC references in user-facing docs

- Source: `.agents/skills/review/SKILL.md`, Checklist 5 ("User-facing docs do not lean on RFC references").
- Search: `rg -n -P '\bRFC[ -]?\d{2,3}\b|/RFCs/closed/' workspaces/docs-site/docs/language workspaces/docs-site/docs/tooling workspaces/docs-site/docs/start_here workspaces/docs-site/docs/project workspaces/docs-site/docs/comparisons -g '!**/reference/language.md' -g '!**/feature_inventory.md'`
- Links to the RFC index for contributors are not matched.

### MD3 Workstation paths

- Source: `.agents/learnings.md`, "Never expose local paths".
- Search: `git grep -n -I -E '/Users/[A-Za-z]|/home/[a-z]' -- ':!workspaces/contracts/fixtures'`
- Every hit is a placeholder (`/path/to/home`) or a synthetic test value.

### PR1 Production Python

- Source: `AGENTS.md`, "No Python in production logic".
- Search: `git ls-files '*.py'`; every file must be a docs-site hook, lexer or extraction script, a benchmark baseline, the pip shim, an agent hook or a research script.

### PR2 Unlisted Oven tests

- Source: `scripts/oven_tests.incn` (the passing ids must equal `workspaces/contracts/oven-tests.txt`).
- Search: the `test_` definitions of `workspaces/oven/src/test_*.incn` and `loaves/*/*/tests/test_*.incn`, spelled `<file>::<name>`, compared with the registry: `for f in $(git ls-files 'workspaces/oven/src/test_*.incn' 'loaves/*/*/tests/test_*.incn'); do sed -nE "s/^ *(pub )?(async )?(def|fn) (test_[A-Za-z0-9_]+)\\(.*/$(basename "$f")::\\4/p" "$f"; done | LC_ALL=C sort | diff - <(LC_ALL=C sort workspaces/contracts/oven-tests.txt)`

## Sizes and methods

`incan run scripts/check_source_shape.incn` runs the size scan and the methods scan (T9.4 and T8.3) at every dev line's boundary, beside the searches above.

- Files over 1,300 lines: 0. Functions over 120 lines: 0 (counted from each definition to the last line of its body).
- State-threading families: 42 of three or more top-level functions in one file threading a `mut` parameter of one type. 26 thread Crumb's `Budget` meter, which stays a parameter; the rest are candidates for methods on their type.
- Free functions threading state: 133 Incan functions whose first parameter is `mut` (`rg -n '^(pub )?def \w+\(mut \w+:' -g '*.incn' -g '!**/fixtures/**'`), and 226 with a later `mut` parameter.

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
