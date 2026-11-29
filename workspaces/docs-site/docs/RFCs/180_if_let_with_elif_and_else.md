# RFC 180: `if let` with `elif` and `else`

- **Status:** Planned
- **Created:** 2026-11-29
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 049 (`if let` and `while let`), whose single-arm rule this RFC replaces
- **Issue:** [#1243](https://github.com/encero-systems/incan/issues/1243)
- **RFC PR:** —
- **Written against:** v0.6
- **Shipped in:** —

## Summary

A `let` pattern test may stand wherever an `if` statement takes a condition: after `if` and after any `elif`, in any mix with boolean conditions, and the statement may end in `else`. Branches are tried in written order, the first one whose condition is true or whose pattern matches runs, and `else` runs when none does. The names a pattern binds exist only in the body of its own branch. This replaces the rule in RFC 049 that an `if let` has a single arm and takes neither `elif` nor `else`. `match` stays the construct that checks coverage.

## Motivation

RFC 049 gave `if let` one arm: the body runs when the pattern matches, and nothing runs when it does not. The parser refuses `elif` and `else` after it and points to `match`. That serves "do this when the value is there", and falls short as soon as the other case matters.

- **A fallback needs a different construct.** Adding "otherwise report it" to an `if let` means rewriting it as a `match` with a wildcard arm.
- **A second lookup nests.** Trying one source and then another is a `match` inside the fallback arm of a `match`, one level deeper for each source.
- **The refusal protects nothing.** Every other `if` takes `elif` and `else`, and the refused forms have one obvious meaning. Authors write them, are refused, and rewrite.

Two lookups and a fallback read like this under RFC 049:

```incan
match lookup(id):
    case Some(user): greet(user)
    case None:
        match guest_pass(id):
            case Some(guest): admit(guest)
            case None: report_missing(id)
```

## Non-Goals

- A `let PATTERN = VALUE else:` statement that binds in the enclosing scope and leaves it when the pattern fails.
- Combining a `let` test with another condition in one branch, or giving it a guard.
- `let` tests in expression positions.
- An `else` on `while let`.
- Checking a chain for coverage.

## Guide-level explanation

An `if let` takes `else` like any other `if`:

```incan
if let Some(user) = lookup(id):
    greet(user)
else:
    report_missing(id)
```

Any branch of a chain may test a pattern or a boolean condition:

```incan
if let Some(user) = lookup(id):
    greet(user)
elif let Some(guest) = guest_pass(id):
    admit(guest)
elif allow_anonymous:
    admit_anonymous()
else:
    report_missing(id)
```

The branches are tried from the top. `guest_pass(id)` is called only when the first pattern did not match, and `allow_anonymous` is read only when the second did not match either.

A name that a pattern binds belongs to the body of that branch:

```incan
if let Ok(port) = parse_port(raw):
    listen(port)
else:
    println(port)       # refused: `port` exists only in the branch that bound it
```

Write `match` when the branches are the shapes of one value. `match` checks that every shape is handled, and each arm names what it matched:

```incan
match result:
    Ok(value) => cache.store(value)
    Err(err) => logger.error(err)
```

## Reference-level explanation

### Syntax

```text
if_stmt ::= "if" if_test ":" block ("elif" if_test ":" block)* ("else" ":" block)?
if_test ::= expr | "let" pattern "=" expr
```

- The pattern grammar is that of a `match` arm, alternation included, in every branch.
- A `let` test is the whole test of its branch. It takes no guard, it is not an operand of `and`, `or` or `not`, and it is not written inside parentheses.
- A `let` test appears only in an `if` or `while` statement, as under RFC 049. `while let` is unchanged.

### Order of evaluation

- Branches are tried in written order.
- A branch's condition or subject is evaluated only when every branch before it failed, and at most once.
- A boolean branch succeeds when its condition is true. A `let` branch succeeds when its pattern matches its subject, by the rules of a `match` arm.
- The body of the first branch that succeeds runs, and no later branch is evaluated.
- The `else` body runs when every branch failed. Without `else`, the statement then does nothing.

The statement

```incan
if let PATTERN_1 = SUBJECT_1:
    BODY_1
elif CONDITION_2:
    BODY_2
elif let PATTERN_3 = SUBJECT_3:
    BODY_3
else:
    BODY_4
```

means

```incan
match SUBJECT_1:
    case PATTERN_1:
        BODY_1
    case _:
        if CONDITION_2:
            BODY_2
        else:
            match SUBJECT_3:
                case PATTERN_3:
                    BODY_3
                case _:
                    BODY_4
```

### Scope and binding

- The names a branch's pattern binds are in scope in that branch's body and nowhere else: not in a later branch's condition, subject or body, not in `else`, and not after the statement.
- A subject is evaluated before its pattern binds anything, so it sees only the names in scope around the `if` statement.
- Two branches may bind the same name. The bindings are unrelated and may differ in type.
- Shadowing, and changes through bound names, follow the rules of a `match` arm.
- A branch that fails binds nothing and takes nothing from its subject. A subject that names a place is as usable in later branches and in `else` as it is in the `_` arm of the equivalent `match`.

### Typing and control flow

- Each `let` branch is checked as a `match` arm over its subject. A pattern that cannot match its subject's type is refused as it is in `match`, and bound names get the types they get there.
- A chain is never checked for coverage. Wherever the checker reasons about which paths through a function run, it treats a `let` test like a boolean condition it cannot decide: with `else`, exactly one body runs, and without `else`, the statement may run no body, even when the patterns together cover a shared subject.
- When a `let` branch's pattern covers its subject's type under the coverage rules of `match`, the branches after it, `else` included, can never run. The checker reports each of them as unreachable code (`INCAN-T0101`), a warning, and still checks them. A covering pattern in the last branch of a statement without `else` is accepted without a warning.

### Diagnostics

- The parser accepts `elif` and `else` after an `if let`. The refusal that pointed to `match` is gone.
- A name used outside the branch that bound it is an unknown name. The diagnostic adds a note that points at the pattern and says the name exists only in that branch's body.
- A `let` test combined with another condition is a syntax error. Its hint says to put the extra condition in a nested `if`, or to use a `match` arm with a guard.

## Design details

### Chains and `match`

Both forms are accepted wherever they type-check. Which one to write is guidance that the language guide carries, not a rule the compiler enforces:

- A chain reads best when each branch asks its own question, or when one shape matters and everything else is one fallback.
- `match` reads best when the branches are the shapes of one value. Only `match` checks coverage, and only a `match` arm names what the other branches did not match.

The formatter keeps the form the author wrote, and no lint prefers one form over the other.

### Interaction with existing features

- **`while let`:** unchanged. A loop takes no `else`.
- **`?` and `await`:** a subject or condition may use them as any `if` condition may. `?` propagates out of the enclosing function.
- **Guards:** a `match` arm takes a guard and a `let` test does not. A branch that needs a pattern and a condition together is a guarded `match` arm.
- **Alternation:** `elif let` accepts it as `if let` does, and every alternative binds the same names with the same types.

### Compatibility

- Every program accepted today keeps its meaning. `elif` and `else` after an `if let`, and `elif let`, were refused and are accepted.
- No program accepted today gains a warning, because the unreachable-branch warning needs a branch after a `let` branch.

## Alternatives considered

- **Keep the single arm.** The fallback and the second lookup stay nested `match` statements, and the refusal stays a rule with no reason behind it.
- **Accept `else` and refuse `elif`.** The first chained lookup meets a refusal, and `elif` gains an exception: it works after every `if` except one that tested a pattern.
- **Accept `elif let` only after `if let`.** A chain could not mix a pattern with a boolean condition, which is the same exception from the other side.
- **Let `else` see what did not match.** A binding on `else` is a second arm under another spelling. `match` already has arms.
- **Check coverage when the branches share a subject.** A chain would become a second spelling of `match`, with rules that depend on whether two subject expressions count as the same.
- **Refuse a branch after a covering pattern.** Code after `return` in the same block is the same finding and is a warning. One finding gets one severity.

## Drawbacks

- A two-way branch on one pattern can be written as `if let` with `else` or as a `match`.
- A chain over one subject is not checked for coverage, so a new enum variant falls to `else`, or to no branch, without a diagnostic.
- Each branch has its own names, and a reader tracks them per branch.

## Layers affected

- **Parser:** every `if` and `elif` branch must accept a `let` test with the pattern grammar of `if let`, and `else` must be accepted after any chain.
- **Typechecker:** each `let` branch must be checked as a `match` arm with names scoped to its own body. Path reasoning must treat a `let` test as undecided, and branches after a covering pattern must be reported as unreachable.
- **Lowering / IR emission:** each `let` branch must lower as a match whose fallback arm holds the rest of the chain, with each subject evaluated at most once.
- **Stdlib:** none.
- **CLI / tooling:** none.
- **LSP / formatter:** the formatter must lay a chain out as any `if` chain. Completion and hover must see a pattern's names only in its own body.

## Inspectability and tooling surface

- **Artifact or metadata:** none.
- **Inspection command:** `incan check`.
- **Diagnostics:** unreachable branches after a covering pattern (`INCAN-T0101`), the note on a name used outside its branch, and the syntax error for a `let` test combined with another condition.
- **Provenance:** each branch's pattern and subject spans.
- **Not implicit:** a chain is never treated as covering its subject, and a pattern's names never reach another branch or `else`.

## Design Decisions

- **A `let` test stands wherever an `if` statement takes a condition.** One rule covers `if`, `elif` and `else`, with no exception for patterns.
- **Names live in the branch that bound them.** Later branches and `else` run only when the pattern did not match, so its names would have nothing to hold.
- **A chain is not checked for coverage.** `match` is the one construct that promises every shape is handled.
- **Branches after a covering pattern are a warning.** They are unreachable code, and unreachable code is a warning.
- **Choosing between a chain and `match` is guidance.** The compiler accepts both and the guide says when each reads better.
