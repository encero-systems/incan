# Author a vocabulary in Incan

Use an Incan vocabulary entry to publish a library's import-activated block syntax. This guide adds a query expression that returns its `FROM` value. The manifest and execution contract is in [Vocabulary entries](../../tooling/reference/vocabulary.md); type and method signatures are in [`std.vocab`](../../language/reference/stdlib/vocab.md).

## Register the surface

Declare the entry in the producer's `loaf.toml`:

```toml
[project]
name = "queries"
version = "0.1.0"

[vocab]
entry = "src/vocab.incn"
```

Export the registration from that module. This example registers an expression named `query` with a required `FROM` clause, activated by importing the `queries` library:

```incan
from std.vocab import ClauseSurface, DeclarationSurface, DslSurface, VocabRegistration
from std.vocab import DesugarError, DesugarOutput, DesugarRequest, DesugarResponse, VocabSyntaxNode


pub def library_vocab() -> VocabRegistration:
    """Register the library's import-activated query expression."""
    mut declaration = DeclarationSurface.named("query").with_clause_body().desugars_to_expression()
    declaration = declaration.with_clause(ClauseSurface.expr("FROM").required())
    surface = DslSurface.on_import("queries").with_declaration(declaration)
    return VocabRegistration.new().with_surface(surface).with_desugarer()
```

The `.with_desugarer()` registration requires the public typed export below. A registration without it publishes descriptors only; consumers can then use only its embedded fragments, which are checked but not compiled.

## Define the expansion

Add this function below registration in the same entry module:

```incan
pub def desugar(request: DesugarRequest) -> Result[DesugarResponse, DesugarError]:
    """Return the FROM expression with its original source location."""
    match request.node:
        VocabSyntaxNode.Declaration(declaration) =>
            clause = declaration.clause("FROM")?
            expression = clause.expression()?
            return Ok(DesugarResponse(output=DesugarOutput.Expression(expression)))
        _ => return Err(DesugarError.at(request.node.span(), "query requires a declaration"))
```

Return structured public syntax, never generated source. Each returned node carries the original-source span it came from. Preserve a clause expression's own span when returning it so a later type error points at that expression. A newly constructed node may use any span inside its input node, such as the input node's own span.

Keep the entry separate from your ordinary library module. In `src/lib.incn`, expose the symbol the consumer imports to activate the vocabulary:

```incan
pub def marker() -> int:
    """Return a value usable inside an expanded query."""
    return 7
```

Build the producer with `incan build path/to/queries`. Oven generates the worker's main, builds the entry and its imports for the host, and publishes its registration. A consumer importing the library reads those descriptors.

## Use the library

Add the producer as a path dependency in the consumer's `loaf.toml`, with an explicit executable entry:

```toml
[project]
name = "query_consumer"
version = "0.1.0"

[project.scripts]
main = "src/main.incn"

[dependencies]
queries = { path = "../queries" }
```

In the consumer's `src/main.incn`, import the ordinary public symbol and use the registered syntax:

```incan
from pub::queries import marker


def main() -> None:
    """Execute the query's expanded expression as ordinary Incan."""
    value = query:
        FROM marker() + 1
    println(value)
```

Run `incan run path/to/query_consumer/src/main.incn`. This prints `8`. Provider diagnostics point at the requesting source node. For error conditions and execution bounds, see the [entry reference](../../tooling/reference/vocabulary.md#publication-and-execution).

## Call a public helper from an expansion

Import the producer module that exposes the helper. For a helper published by `src/lib.incn`, use `import crate.lib as api` in the vocabulary entry. Pass the qualified callable directly to `IncanExpr.helper`, then build the call with `IncanExpr.call`.

```incan
import crate.lib as api
from std.vocab import IncanExpr

# Inside the declaration arm of desugar:
helper = IncanExpr.helper(api.marker, declaration.span)
expression = IncanExpr.call(helper, [])
return Ok(DesugarResponse(output=DesugarOutput.Expression(expression)))
```

The provider build checks that the name selects one public callable in its package. An exported alias, a re-export through a facade, and a public partial can each supply that callable. The expansion carries its checked declaration identity. Importing the provider to activate the vocabulary gives the expansion access to that declaration, so the consumer needs no helper import.

When migrating from a companion's helper keys, replace each key with the corresponding qualified reference and remove the helper table. Rebuild the provider to publish the current worker schema before building its consumers.

## Choose an output position

Set `desugars_to_expression()`, `desugars_to_statements()` or `desugars_to_declarations()` on the declaration descriptor, and return the matching `DesugarOutput` variant. Use declaration output at compilation-unit scope to introduce functions, models or constants through `IncanDeclaration`. Keep each generated declaration's genuine source range; its fields, annotations and body values retain their own ranges. See [declaration output](../../language/reference/stdlib/vocab.md#compilation-unit-output) for the accepted shapes.

For scoped glyphs or leading-dot paths, register `ScopedSurfaceDescriptor` values with `DslSurface.with_scoped_surfaces(...)`, and give each an eligible position with `in_declaration_body(...)` or `with_eligibilities(...)`. Match the request's `IncanExprKind.Scoped` values by their descriptor identity and return ordinary Incan syntax. The querykit, routekit and studiokit entries under `examples/pro/` contain complete implementations.

## Inspect admission and reuse

Run `INCAN_ENGINE_TRACE=trace incan check src/main.incn`, with `trace` an existing directory, to record vocabulary decisions there. The default policy admits exact units in the build's provider lock. Set `INCAN_VOCAB_POLICY=deny` to refuse provider execution even for a resolved dependency. The build records the provider, vocabulary unit identity, module, admission decision and response decision (`computed`, `reused` or `denied`) under `target/incan/vocab-responses/evidence.jsonl`.

Providers must be pure functions of their unit identity and request. Responses can be reused, and the compiler can keep workers running between invocations. No capabilities are granted to a worker invocation. This is an admission boundary rather than an operating-system sandbox; ambient filesystem, environment, clock or network access is unsupported.

Keep registration deterministic and reserve a desugarer's stdout for its protocol. Use `DesugarError.at(...)` to return a diagnostic at a genuine input range. Rebuild a provider when its published syntax version is unsupported.

## The submode catalog

The embedded-fragment submodes are markup, style, raw text, regex/template, selector/declaration-value and type position. Register an `EmbeddedFragmentDescriptor` with `DslSurface.with_embedded_fragment(...)`, selecting its `EmbeddedFragmentSubmode` and an eligible declaration body, clause body or call argument. An embedded block body occupies statement position.

A registered native desugarer receives the structured artifact through `VocabDeclaration.fragment()`. Its `VocabFragmentNode` tree retains descriptor identity, source ranges, attributes and ordinary Incan expression holes. Return ordinary Incan syntax from the desugarer, retaining any original hole expressions that contribute to that output. Without `.with_desugarer()`, the fragment and its holes are checked, and executable compilation refuses the fragment.

When constructing a wrapper call around an original hole, assign the wrapper the enclosing fragment's range and keep the hole's finer range when available. Several output nodes, including nested generated calls, may share one original-source range; keep genuine coordinates rather than offsetting them.
