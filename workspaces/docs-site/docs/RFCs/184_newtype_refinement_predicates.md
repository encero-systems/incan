# RFC 184: Declarative refinement predicates on validated newtypes

- **Status:** Draft
- **Created:** 2026-12-29
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 017 (validated newtypes and implicit coercion)
    - RFC 085 (type-shaped constraints)
    - RFC 091 (integer storage carriers)
    - RFC 096 (declaration metadata blocks)
    - RFC 099 (generic method constraints)
    - RFC 106 (compiler-backed context)
    - RFC 111 (proof-aware contracts)
- **Issue:** [#4835](https://github.com/encero-systems/incan/issues/4835)
- **RFC PR:** —
- **Written against:** v0.6
- **Shipped in:** —

## Summary

A validated newtype can state a condition on its underlying value with `where`. A package can express a positive multiple of five in one declaration. The compiler checks known literal values at the point of construction and retains runtime validation for dynamic values. A consumer sees the same predicate through a public import, reflection or a diagnostic.

## Motivation

A warehouse sells screws in packs of five. A lower bound excludes zero, but still admits seven. A custom `from_underlying` method can enforce the rule today. A caller has to read the method to discover the multiple, and a tool generating inputs cannot safely run arbitrary application code to find out what the type accepts.

A predicate gives the rule a source location and a checked representation. The same information can explain a failed call, guide a property test and identify the callers affected when the pack size changes.

## Goals

- Express common integer and string length invariants with ordinary comparisons and arithmetic.
- Catch impossible literal constructions during checking, including across package boundaries.
- Keep one meaning for a constraint wherever code constructs or inspects the type.

## Non-goals

- General expressions with user code, mutation, exceptions or I/O in a type declaration.
- Structural subtyping, automatic conversions between nominal types or a general theorem prover.
- Changes to existing validation hooks, unconstrained aliases or the storage layout of a value.

## Guide-level explanation

```incan
type Percentage = newtype int where 0 <= self <= 100
type PackSize = newtype int where self > 0 and self % 5 == 0
type NonEmptyString = newtype str where len(self) > 0

def boxes(count: PackSize) -> int:
    return count.0 // 5
```

Inside the predicate, `self` is the candidate value. `NonEmptyString("")` fails at check time. `NonEmptyString(" ")` succeeds because a space is a character. A call to `boxes(15)` returns three. Checking `boxes(7)` reports the invalid argument and points back to `self % 5 == 0`. Someone fixing the call can see both the offending value and the rule without opening the provider's source.

```incan
def received(count: int) -> PackSize:
    return PackSize(count)
```

The value in `received` is known only when called. Passing seven fails at the conversion through the ordinary validated-newtype path. An application that needs a recoverable conversion keeps its existing fallible boundary.

The following declarations admit the same integers. They still name distinct types.

```incan
type Completion = newtype int[ge=0, le=100]
type Progress = newtype int where 0 <= self <= 100
```

## Reference-level explanation

### Declaration and scope

1. A validated newtype with underlying `int` or `str` may have one `where` clause after the underlying type and before the colon of an optional method body. A trailing clause ends at the declaration boundary. Parentheses allow a multiline predicate. The clause must contain a boolean predicate.
2. The parser must treat `where` contextually at that position. Existing identifiers and the generic constraints of RFC 099 retain their meanings. Within the predicate only, `self` denotes the unwrapped candidate. It must not resolve methods or refer to a constructed instance.
3. The initial fragment accepts a plain string, a plain integer or, where supported under RFC 091, an integer with a storage choice. A declaration must not combine `where` with comparison options in either brackets or an RFC 096 block, a second predicate, or a custom `from_underlying` hook. Diagnostics must identify both conflicting clauses. Method bodies unrelated to construction remain legal.
4. Type aliases, fields, generic parameter bounds and other underlyings must reject this clause. A field uses a named validated newtype in the usual way.

### Predicate language

A predicate is a comparison or a conjunction of predicates joined by `and`. Parentheses may group predicates. For an integer, an operand is `self`, a signed integer literal, or `self % k` for a positive integer literal `k`. Comparisons admit `<`, `<=`, `==`, `!=`, `>=` and `>`. A chain denotes the conjunction of adjacent comparisons. Each comparison must relate one value-dependent operand to one literal. The divisor must be nonzero and positive. For a string, the value-dependent operand must be `len(self)`, with the same Unicode scalar count as the built-in string length operation. This form is intrinsic and must not resolve to a user function. Its other operand must be a signed integer literal. The possible length has lower bound zero.

Comparisons use exact integer values without narrowing a literal to the storage carrier. Remainder by positive `k` is the unique value in the interval from zero through `k - 1` congruent to the candidate modulo `k`. A compiler must reject unsupported expressions at their source spans. It must never silently omit a clause or call a helper during type checking.

The compiler must intersect simple lower, upper and equality bounds on `self` or `len(self)` with the applicable range and reject an empty intersection. It must diagnose a remainder equality outside its possible range. It need not decide whether arbitrary conjunctions have a solution. Tools that exhaust an input search must report that fact separately from a successful check.

### Construction and validation

- At explicit construction and every RFC 017 implicit conversion site, a signed integer literal or a plain string literal, optionally parenthesized, must be checked against the effective range and complete predicate. A known violation is a compile-time error. A named constant or a computed expression is outside this required literal check.
- For other expressions the conversion must evaluate the candidate once, validate it before constructing the value and preserve the RFC 017 failure behavior of that site, including aggregate validation. A valid value of the same nominal type needs no second conversion. The RFC 017 exemption inside a custom validation hook cannot apply because the two declarations are mutually exclusive. Methods constructing a new value must satisfy the predicate too.
- `@no_implicit_coercion` continues to forbid implicit conversion. An intermediate storage conversion must never truncate the candidate before validation. Code receiving a value through decoding must enforce the same rule whenever it constructs the newtype.
- A diagnostic must identify the nominal type, the failed comparison and its declaration span, and locate the construction when available. It should include the value when safe to display. Composite rules report the first failed comparison in source order.

### Inspection and compatibility

The checked description must retain the candidate type, effective bounds, ordered comparison terms, storage choice where applicable and source provenance. Importers must receive the complete checked rule. A consumer unable to interpret a predicate version must refuse it. A change to a term must invalidate dependent construction checks and generated input plans. Formatting alone must preserve the rule's semantic identity.

A simple interval must expose the same bound facts as its bracket equivalent. The compiler must keep nominal identity separate from those facts. The formatter must preserve the author's choice of syntax and evaluation order. Hover and declaration inspection should display the written rule. A tool may use the normalized facts without parsing source text.

Existing bracket-only declarations retain their construction behavior. The new literal diagnostic applies to declarations opting into `where`. A migration from brackets can therefore expose previously runtime-only failures during checking. The public contract must distinguish the literal-check policy even when the admitted values are equal.

## Design details

Storage answers how a value is represented. A predicate answers which values a program admits. With RFC 091, `type Month = newtype int[storage=u8] where 1 <= self <= 12` keeps those decisions separate. RFC 096 already gives dense metadata an optional block. This proposal introduces a condition after the underlying type and leaves that block's grammar alone.

A property generator can use the interval to bound its search, choose multiples directly when possible, and validate every candidate against the entire predicate. Later proofs under RFC 111 can refer to the same terms. Neither use is required to construct a value.

## Alternatives considered

- **Add a key for each new constraint.** A `multiple_of` option works for packs. A closed list of keys grows again for every combination of arithmetic and comparison.
- **Accept any boolean function.** A function can depend on the clock, allocate, fail or never return. The small fragment gives construction, inspection and input generation a common meaning.
- **Change literal behavior for all existing bounds immediately.** Programs can depend on handling validation failures at runtime. Changing those sites deserves its own migration decision.

## Drawbacks

A second spelling for intervals increases the teaching cost. Two equivalent ranges can currently differ in when a literal failure is diagnosed. Restricting the first version to integers and string lengths leaves pattern matching and collection predicates to existing validators. A conjunction with no satisfying value can escape the required static checks.

## Conformance

A conforming implementation must accept 5 and 15 and reject literal 7 for `PackSize`, reject `PackSize(0)` and accept both `Percentage(0)` and `Percentage(100)`, and reject `Percentage(101)`. It must accept negative multiples for a divisibility-only predicate and count a multibyte scalar once in a string length predicate. A dynamic invalid value must fail exactly once through the documented construction path. Tests must cover an imported implicit conversion, an opt-out, an invalid divisor, an empty interval, an unsupported call, a method body, a formatting round trip and a provider whose divisor changes without renaming the type.

## Layers affected

- **Parser and formatter** recognize the contextual clause and preserve method boundaries.
- **Type checking and lowering** share checked predicates across literal checks, conversions and runtime validation.
- **Library metadata, reflection and editor tooling** retain terms, policy, identity and source anchors across imports.
- **Standard library and testing** can consume bounds and validate generated inputs.

## Unresolved questions

- Should a later migration give bracket-only constraints the same literal diagnostics?
- Should named integer constants join the initial fragment with their dependency identities?
- Is `self` the clearest name for a candidate that has no methods yet?

<!-- Rename this section to "Design Decisions" once all questions have been resolved.
     An RFC cannot move from Draft to Planned until no unresolved questions remain. -->
