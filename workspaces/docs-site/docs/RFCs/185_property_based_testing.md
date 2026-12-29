# RFC 185: Property-based testing with shrinking and deterministic replay

- **Status:** Draft
- **Created:** 2026-12-29
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 017 (validated newtypes)
    - RFC 018 (standard testing library)
    - RFC 019 (test discovery, fixtures and execution)
    - RFC 104 (capabilities and receipts)
    - RFC 106 (compiler-backed context)
    - RFC 111 (proof-aware contract feedback)
    - RFC 118 (Incan and Oven command surfaces)
    - RFC 126 (evidence-backed investigations)
    - RFC 167 (failure identity and diagnostics)
    - RFC 184 (proposed refinement predicates)
- **Issue:** [#4836](https://github.com/encero-systems/incan/issues/4836)
- **RFC PR:** —
- **Written against:** v0.6
- **Shipped in:** —

## Summary

A property test states a rule over typed parameters. The runner tries boundary values and seeded examples, shrinks a reproducible failure while preserving its identity, and records the concrete case for replay after an edit. A developer can reproduce a failure without recreating the random search.

## Motivation

A discount calculation can be correct for whole dollars and wrong for individual cents. An example at 100 cents misses a mistake in the order of integer operations. A property stating that a full discount leaves nothing to pay can find it. The most useful report gives the developer a small failing amount, the assertion and a command that still works after the function changes.

## Goals

- Derive useful examples from ordinary parameter types and supported validated newtypes.
- Give developers deterministic cases, bounded search costs and a short path from failure to confirmation.
- Keep generated examples inside a property harness and expose the same result to the terminal, CI and editor.
- Distinguish sampled success, a reproducible counterexample and an inconclusive search.

## Non-goals

- Proving a property for every input or certifying the globally smallest failure.
- Converting arbitrary contracts into executable tests, generating external service traffic or inferring generators from arbitrary validation code.
- Changing how ordinary example tests, fixture parameters or parameter tables are interpreted.

## Guide-level explanation

The example uses a bounded amount so that multiplication by 100 stays in range. The implementation divides too early.

```incan
from std.testing import property_test

type Cents = newtype int[ge=0, le=1000000]
type Percentage = newtype int[ge=0, le=100]

def payable(price: Cents, rate: Percentage) -> int:
    return price.0 - (price.0 // 100) * rate.0

@property_test
def test_full_discount(price: Cents) -> None:
    assert payable(price, Percentage(100)) == 0
```

A price of one cent leaves one cent to pay. If the runner encounters 137 first, the reduced result can look like this. A boundary case may also find one cent directly.

```text
FAILED test_full_discount
  assertion    payable(price, Percentage(100)) == 0
  original     price = Cents(137)
  reduced      price = Cents(1)
  actual       1
  expected     0
  replay       incan test --replay pt1_sample
```

The token is illustrative. The developer changes the expression to `price.0 - (price.0 * rate.0) // 100` and replays the saved case. A pass confirms the correction for one cent. A normal test run explores the domain again. An ordinary regression test can keep the one-cent example indefinitely.

A second property can check that any discount leaves the amount between zero and the original price.

```incan
@property_test(trials=500)
def test_discount_bounds(price: Cents, rate: Percentage) -> None:
    amount = payable(price, rate)
    assert 0 <= amount and amount <= price.0
```

This weaker property also holds for the buggy implementation. Generating more examples cannot make an incomplete rule express the missing requirement.

## Reference-level explanation

### Discovery and execution

1. The proposed `std.testing.property_test` decorator accepts the bare form and a keyword form with a positive integer literal `trials` (default 100). A property is one discoverable synchronous test returning `None` with at least one explicitly typed, required value parameter. Unsupported signatures, missing generators, duplicate decorators and conflicting trial settings must produce located diagnostics before execution.
2. All parameters of a property are generated. The first version excludes fixture injection, parameter tables, mutable parameters and asynchronous properties. An ordinary test keeps RFC 019 behavior. Existing selection, skip, timeout, policy and reporting rules apply to the property as one test. A deselected property must generate no values.
3. Both `incan test` and `oven test` must support the same options. `--trials N` overrides the trial count for selected properties. `--property-seed N` accepts an unsigned 64-bit decimal seed, default 0. `--shrink-probes N` limits reduction attempts per failure, default 100. Zero disables reduction. Invalid options, out-of-range values and nonpositive trial counts are usage errors. The RFC 019 shuffle seed continues to govern test order separately.
4. A property runs all its examples in one test harness under its normal execution policy. The harness must construct fresh argument values for each trial, stop at the first failure and observe a single property timeout across generation, execution and reduction. A trial must not inherit mutations to a previous trial's arguments. Global state and external effects can still make a test nondeterministic.

### Generation

The first set of generators covers `bool`, `int`, `str`, `list[T]` for supported elements and constrained integer or string newtypes with supported bounds and no user-defined validation code. The default search window for strings and lists is zero through 32 elements. If a legal string requires more, report exhaustion unless a larger window is supported and selected. A generator must bound the total size of nested values. Unsupported types must name the parameter and type in the diagnostic.

Boundary candidates count toward the trial budget. Try legal extrema, zero, one and negative one for integers where they fit, both truth values for booleans, and empty and singleton sequences. For several arguments vary one position at a time around a valid base tuple before seeded combinations. A small budget may cover only a prefix. Duplicate values are permitted for finite domains. Report the number of cases actually executed.

The generator must construct valid inputs, including during reduction. It must honor both bounds and any supported checked predicate. Existing RFC 017 ranges must work without RFC 184. If RFC 184 is available, a generator must check the complete predicate or refuse the unsupported type. Arbitrary construction errors must not be discarded as ordinary failed assumptions. A generator that cannot supply a valid tuple within 100 candidate attempts for that trial must report exhaustion and exit unsuccessfully.

Derive the case sequence from the seed, stable property identity, generator version, parameter descriptions and trial index. Reordering tests, changing job count or selecting one property must preserve its sequence for a fixed configuration. A new generator version may change that sequence. Reports must identify the version. A completed sample is never a proof under RFC 111.

### Failure and reduction

The harness must save the original failing tuple before it starts shrinking. It must repeat the original failure with reconstructed arguments and compare the failure identity. A failure that disappears or changes identity on confirmation is non-reproducible. Report the discrepancy and exit unsuccessfully.

For a reproducible assertion failure, try simpler candidates in deterministic order. Try smaller magnitudes and legal boundaries for integers, remove contiguous ranges from sequences, then simplify elements. Try parameters in declaration order. Accept a candidate only if it is valid, strictly simpler under the versioned generator's ordering and fails the same rule. A different assertion, exception, panic, timeout or setup failure must never replace it. Compare the authored assertion and compared operand expressions under RFC 167, allowing the observed values to change. Recheck the retained case before publishing it. A changed outcome at that point is non-reproducible.

Stop when no candidate improves the case, the probe budget is reached or the test times out. Report the stopping reason and probe count. If no candidate improves it, retain the original. A timeout is a failed run even when a smaller case has already been found. Follow RFC 126's failure-preservation and minimality rules. Statement coverage and a global minimum are outside this contract.

### Replay and reporting

`--replay TOKEN` selects exactly one saved property and concrete tuple in the selected project. It excludes other case selectors, shuffle, trial, generation and reduction overrides. The runner must validate the record version, project, property identity, parameter types, active constraints and execution policy. It must then execute the saved values against the current implementation, with fresh test execution and no new search. It must never grant authority from the recording.

An edited implementation is expected. A changed generator may still replay compatible stored values. An unknown token, missing case, incompatible signature, invalidated constraint or unavailable required input must produce a specific unsuccessful replay result. Never substitute newly generated values. A pass must say that one replayed case passed. A different failure must identify that the original failure was not reproduced and still fail the run.

Store replayable cases as versioned typed Crumb records scoped to the project. Issue an opaque local reference. A record must contain the concrete original and retained inputs, property identity, type descriptions, generator version, seed, trial index, budgets, failure identity and source provenance. Separate observations of the old and new implementations. If policy forbids retaining any required input, withhold the token and state why. Do not retain secrets in labels, logs or diagnostic text. Removal of local records may expire a token.

The console should show the failing rule, safe values and exact replay command. The proposed `--format comic` view must project the typed result as COMIC with case identity, source spans, seed and version, requested and completed trials, shrink count and stop reason, original and reduced inputs where allowed, explicit omissions, outcome and replay availability. Retained binary evidence and human-readable output must agree. A runner that supports pass reuse must account for the entire sampling configuration and distinguish reused evidence from freshly executed cases. Replay always runs.

## Design details

A failing property is one failed test, regardless of how many probes it took. A successful property has a sample count and configuration. An exhausted or flaky property cannot be counted as passed. Distinct outcomes let an editor offer the right next action without interpreting panic prose.

Example generation and replay have separate identities. The seed reproduces a search under the same generators. The concrete tuple lets a developer revisit a previous failure even if generation has changed. A test author can keep a permanent regression case in source without checking a machine-local token into version control.

## Alternatives considered

- **Parameter tables alone.** They are useful for permanent examples. The author still has to discover the boundary that matters.
- **A loop over random values.** This leaves each author responsible for seeding, reduction, timeout and replay.
- **Generate properties from all declared contracts.** That would couple ordinary testing to verification modes and silently add work. An explicit property sets a clear execution budget.

## Drawbacks

A small sample can miss a defect. Shrinking consumes time and can repeat side effects. Sharing a process between examples can expose hidden state. A local replay token can expire. Supporting arbitrary generators and fixtures would require further decisions about isolation, ordering and lifetime.

## Conformance

The faulty discount must fail, reduce a larger positive nonmultiple of 100 to one cent with a sufficient budget, and pass replay after the correction. Check the same seed across order and job changes, a generator upgrade with compatible stored values, a newly forbidden input, an exhausted generator, an unrelated second assertion, a flaky failure, disabled shrinking, a timed-out property and a policy that forbids retention. Verify one harness launch for hundreds of trials, a fresh replay after an implementation change, and equivalent console and COMIC outcomes.

## Layers affected

- **Standard library and type checking** identify properties and supported argument domains.
- **Test discovery and execution** handle selection, budgets, generation, replay, shrinking and isolation.
- **Diagnostics and inspection** carry source anchors, typed comparisons and failure identity.
- **Storage and policy** control case retention, redaction and access to replay evidence.

## Unresolved questions

- Should user-defined generators enter the first release or follow the built-in set?
- Should a project be able to pin individual reduced cases for longer than the ordinary local retention window?
- What total element budget should the default generator use for nested collections?

<!-- Rename this section to "Design Decisions" once all questions have been resolved.
     An RFC cannot move from Draft to Planned until no unresolved questions remain. -->
