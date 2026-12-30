# RFC 104: Ambient Runtime Capabilities and Receipts

- **Status:** In Progress
- **Created:** 2026-05-24
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 033 (`ctx` typed configuration context)
    - RFC 037 (`std.web`, where a request is a boundary)
    - RFC 055 (`std.fs` path-centric filesystem APIs)
    - RFC 063 (`std.process` process spawning and command execution)
    - RFC 066 (`std.http` HTTP client surface)
    - RFC 075 (starter profiles and capability packs)
    - RFC 076 (project mutation policy and recovery)
    - RFC 078 (tool execution and typed workflow actions)
    - RFC 089 (`std.environ` runtime environment access)
    - RFC 090 (typed CLI framework)
    - RFC 092 (interactive runtime stdlib contracts)
    - RFC 093 (`std.telemetry`)
    - RFC 094 (context managers)
    - RFC 095 (`span` vocabulary blocks)
    - RFC 102 (semantic layer inspection surface)
    - RFC 103 (secret values and redaction-safe values)
    - RFC 142 (task context)
    - RFC 147 (Result matching with `except`)
    - RFC 156 (typed MCP servers and `@tool(caps=...)`)
    - RFC 165 (`std.db` record format and retention)
    - RFC 169 (record streams and resumable changes)
- **Issue:** https://github.com/encero-systems/incan/issues/662
- **RFC PR:** -
- **Written against:** v0.3
- **Shipped in:** —

## Summary

This RFC defines ambient runtime capabilities and receipts for Incan. Importing a module remains Python-readable and low ceremony, but using authority-bearing operations such as filesystem, environment, process, HTTP, clock, random, model, tool, or package-defined domain operations produces structured receipts and may be denied by a governed runtime. In reporting modes, those operations are receipt-required: a receipt binds the checked authority to the selected execution boundary and its observed outcome. The stdlib is the first capability publisher, not the only one: library authors can define domain capabilities, attach receipt schemas, and participate in the same audit and policy system without reimplementing tracing or reaching for stdlib internals. The goal is ambient observation with explicit authority.

## Core model

Read this RFC as thirteen foundations:

1. **Import is not authority:** source code may import `std.fs`, `std.process`, `std.environ`, `std.http`, or a capability-aware package without automatically receiving permission to perform those operations.
2. **Observation is ambient:** ordinary stdlib and library calls can emit structured receipts without requiring users to annotate every function with effect types.
3. **Authority is granted at boundaries:** runs, actions, tests, packages, and hosts grant capabilities; library code may request or declare capabilities, but cannot grant itself authority.
4. **Stdlib capabilities are built in:** host authority such as filesystem, environment, process, network, clock, random, model invocation, and tool invocation has reserved capability identities.
5. **Library capabilities are first-class:** packages may publish domain capabilities such as `example.policy.evaluate` or `example.index.query` that describe domain authority and receipt semantics.
6. **Receipts are not logs:** receipts are structured runtime facts with stable kinds, source spans where available, redaction state, status, and replay information; terminal logs are only one possible view.
7. **Strict enforcement is optional:** ordinary runs should remain simple, while governed runs can deny operations not covered by granted capabilities.
8. **Redaction is mandatory:** receipts must preserve sensitivity metadata and must not expose raw secret or policy-sensitive values by default.
9. **Replay claims must be honest:** the runtime should describe what can be replayed exactly, what requires fixtures, and what cannot be replayed.
10. **Policy consumes receipts:** policy systems, CI, editors, docs tooling, and agents consume the same capability declarations and receipt facts; they do not infer authority from prose or hidden conventions.
11. **Receipt evidence is bound to execution:** a receipt records the exact authority decision, execution boundary, normalized operation inputs, observed outcome, and any applicable attestation or redaction commitment. It must not merely record that source code intended to make a call.
12. **A program can limit itself:** `capabilities.restrict` and `caps=` reduce what the code they cover may do, in every mode, and nothing can widen them again. Strict enforcement of grants remains optional, and these limits do not.
13. **Receipts are typed records:** a program can follow them live, a long-running program never has to exit to report, and retention decides how long they stay.

## Motivation

Python-shaped source is a major Incan strength, but Python's module model also hides authority. If Python code can import `os`, it can generally attempt to read environment variables, inspect and mutate files, spawn processes, or discover host state. External sandboxing can restrict that, but the source/module surface does not make authority visible or explainable.

Incan should preserve the ergonomic part and reject the hidden-authority part. A user should be able to write ordinary readable code, import the modules they need, and run the program normally. When the same code is run in a governed context, the runtime should be able to say that a filesystem read, environment read, process spawn, HTTP request, model invocation, or package-defined domain operation was allowed, denied, redacted, or replay-limited.

This matters most for real tools, automation, generated artifacts, policy-bound workflows, and agent-assisted maintenance. A failed or suspicious run should produce receipts that answer what authority was requested, what authority was granted, what actually happened, which values were redacted, which artifacts were touched, and what can be replayed. Without a shared capability and receipt model, every stdlib module and library will invent its own logs, policy hooks, and audit JSON.

The key design constraint is usability. This RFC must not turn ordinary Incan into an algebraic-effect language where every helper function has capability algebra in its type signature. The default user experience should be: write normal Incan; capability-aware boundaries produce structured receipts; governed entrypoints can restrict and audit those receipts.

## Goals

- Split module availability from runtime authority.
- Define reserved host capability identities for common authority-bearing operations.
- Allow library authors to define domain capabilities and receipt schemas.
- Define ambient receipt emission for stdlib and library boundaries.
- Define governed runtime behavior when an operation requires a capability that was not granted.
- Define machine-readable run reports that include requested capabilities, granted capabilities, denied operations, emitted receipts, redaction state, and replay limits.
- Define how domain capabilities may imply or request host capabilities without granting themselves authority.
- Make receipts consumable by RFC 102 semantic inspection, RFC 078 typed actions, RFC 093 telemetry, RFC 076 policy, CI, LSP, docs tooling, and agents.
- Align typed action dry-runs and runtime reports so declared capability requirements can be compared with actual receipt emission.
- Make receipt evidence re-derivable by an authorized reviewer, with an explicit statement of what the runtime can and cannot attest.
- Keep ordinary source readable and low ceremony.
- Make capability identities checked symbols, resolved from where they are declared, rather than string literals a caller can misspell or a package can spoof.
- Let the compiler statically verify that a typed action's declared capabilities match what its body actually calls, so a mismatch is a compile-time diagnostic rather than a runtime capability denial discovered later.
- Allow a host to supply a capability ceiling that bounds an invocation's effective grants regardless of what that invocation requests, so an untrusted or agent-driven caller cannot widen its own authority.

## Non-Goals

- This RFC does not introduce a full algebraic effect system.
- This RFC does not require every function type to include a capability parameter or effect row.
- This RFC does not make imports fail merely because the current run has not granted a capability.
- This RFC does not define a complete operating-system sandbox.
- This RFC does not define no-std/freestanding target profiles, kernel support, unsafe/layout controls, panic strategy, or allocator strategy. Capability and receipt metadata may inform those RFCs, but this RFC is not the freestanding/kernel RFC.
- This RFC does not guarantee perfect deterministic replay for external systems.
- This RFC does not replace `std.telemetry`, `std.logging`, diagnostics, or semantic inspection.
- This RFC does not require every package to publish capability metadata.
- This RFC does not allow libraries to grant themselves host authority.
- This RFC does not define global CLI flags unrelated to capability grants and reports, such as verbosity, color, or profile selection.
- This RFC does not define a secret-value type; it only requires receipts to preserve sensitivity and redaction metadata from the owning subsystem.
- This RFC does not make local runtime evidence equivalent to independent proof that an untrusted external system performed an effect.
- This RFC does not define how signing keys are issued, distributed, stored, or rotated by a host or signer, nor how a verifier's trust roots or revocation policy are configured; it requires only that signed receipt and report-anchor evidence retain enough metadata (issuer identity, key id and generation, algorithm, signing time, verification material) to remain historically verifiable across rotation. This RFC does not define a general-purpose remote-attestation protocol for claims outside receipt and report-anchor evidence, and it does not define a secret-reveal system.

## Guide-level explanation

Ordinary code should stay ordinary:

```incan
from std.environ import env
from std.http import get

def fetch_status() -> int:
    url = env.get("STATUS_URL")?
    response = get(url)?
    return response.status.code
```

A default run behaves like a normal program while the runtime records local authority facts, keeping ordinary development unblocked:

```text
incan run status.incn
```

`--report json` materializes those observed facts as a machine-readable report:

```text
incan run status.incn --report json
```

The report can show the authority-bearing operations that happened:

```json
{
  "entrypoint": "status.fetch_status",
  "granted_capabilities": [],
  "mode": "observe",
  "receipts": [
    {
      "capability": "host.env.read",
      "operation": "env.get",
      "status": "observed",
      "attributes": {"key": "STATUS_URL"},
      "redacted": false
    },
    {
      "capability": "host.http.request",
      "operation": "http.request",
      "status": "observed",
      "attributes": {"method": "GET", "url_policy": "external", "status_code": 200},
      "redacted": false
    }
  ]
}
```

`fetch_status` still returns an ordinary `int`; receipt-required does not create a value that the author must capture or pass around. The runtime retains the evidence in the report, including the report's ordered receipt-set commitment and its attestation classification.

A governed run grants only selected authority:

```text
incan run status.incn --allow host.env.read,host.http.request --report json
```

If the program later tries to spawn a process, the runtime should fail with a useful diagnostic:

```text
status.incn:8 used std.process.Command.run(...)
This requires capability: host.process.spawn

Granted capabilities:
  host.env.read
  host.http.request
```

Library authors should be able to participate without depending on stdlib-private hooks. A package can define a domain capability, declared inside its own module tree so its identity comes from where it lives rather than from a string the author types:

```incan
# declared inside the package's own `policy` submodule
capability evaluate:
    description = "Evaluate an input against a policy"
    requires = [host.fs.read]
```

This resolves to a fully-qualified identity such as `example_lib.policy.evaluate`, namespaced by the declaring package's own registered identity so two packages can never collide on the same name. `requires` documents that evaluating a policy needs `host.fs.read` to load the policy file; it does not grant that authority by implication -- see "Import, request, grant, and use."

Library code can then emit a receipt through a low-ceremony boundary, referencing the capability as a checked symbol rather than a string:

```incan
from example_lib.capabilities import policy_evaluate
from std.runtime import receipts

def evaluate(policy: Policy, input: Input) -> Decision:
    with receipts.event(policy_evaluate, subject=policy.id):
        return policy.evaluate(input)
```

For common entrypoints, typed actions declare the capabilities they require the same way:

```incan
from example_lib.capabilities import policy_evaluate
from std.runtime import host

@action(caps=[policy_evaluate, host.model.invoke])
def review(input: ReviewInput) -> ReviewReport:
    ...
```

Granting a domain capability does not automatically let a package bypass host policy. `policy_evaluate` declares that it `requires` `host.fs.read`, but that relationship is inspectable documentation the runtime and host policy can check and warn against when it is missing -- it is never an implicit grant. Libraries can name and explain authority; the runtime grants authority.

## Reference-level explanation

### Capability identities

A capability identity must be a checked symbol, not a string literal that source code writes out by hand. A capability declaration's fully-qualified identity must be derived from where it is declared, the same way any other Incan symbol's fully-qualified path is derived from its declaration site rather than from a string the author types. A package capability declared inside a package's own module tree resolves to `<package_identity>.<module_path>.<name>`, where `<package_identity>` is the package's own registered identity (the same identity a registry already enforces as unique), never a prefix the author writes literally. Two packages must never collide on the same capability name, because the namespace segment is derived from an identity the registry already guarantees is unique, not from an author-chosen string.

`host.*` is reserved for capabilities owned by the Incan toolchain and runtime. It must use the same declaration mechanism as package capabilities -- a `capability` declaration with the same fully-qualified-identity-from-location rule -- except that only the compiler's own bundled `std.runtime` source may declare under it. A package that attempts to declare a capability under `host.*` must be rejected with a reserved-namespace diagnostic, the same enforcement class as a package trying to claim another package's registered identity. There is exactly one capability-declaration mechanism in this RFC; `host.*` capabilities look fixed because `std.runtime`'s source is fixed between releases, not because host and package capabilities are two different kinds of thing.

The minimum stable host capability set for this RFC is exactly:

- `host.env.read`
- `host.fs.read`
- `host.fs.write`
- `host.process.spawn`
- `host.http.request`
- `host.clock.read`
- `host.random`
- `host.model.invoke`
- `host.tool.invoke`

This set must not be extensible by packages. A package that needs narrower or additional authority defines its own capability and, where applicable, declares which of these host capabilities it `requires` -- see "Capability declarations."

A capability reference at a use site (an `@action(caps=[...])` list, a `receipts.event(...)` call, an `--allow` grant) must resolve against the declaration the same way an import resolves against a definition. A misspelled or nonexistent capability reference must be an unresolved-symbol compile error, not a runtime capability-denial diagnostic discovered later.

### Import, request, grant, and use

Importing a module must not grant authority. Importing `std.process` is allowed even in a run that has not granted `host.process.spawn`. Authority is checked when an authority-bearing operation is invoked.

A package, action, function, descriptor, or runtime operation may request capabilities. A run, host, action invoker, test harness, package manager, CI environment, or policy system may grant capabilities. Only the runtime or host authority boundary may decide whether a request is granted.

When an operation requiring a capability is invoked in governed mode and the capability is not granted, the operation must fail before performing the authority-bearing behavior. The diagnostic must identify the required capability and should include the source span, import/module/function path, and a suggested grant spelling when available.

A host may also supply a capability ceiling: a maximum grant set sourced from outside the invocation itself, such as a policy file a harness writes before starting an agent or CI job. The effective grant for any invocation must be the intersection of its ceiling, if one is supplied, and whatever it requests via `--allow` or a typed action's declared caps -- never their union. An invocation cannot widen its own authority by requesting more than its ceiling allows; it can only receive less. This applies uniformly to host and package capabilities alike. The exact mechanism for supplying a ceiling is illustrative, not normative; what is normative is that a ceiling source exists, is distinct from per-invocation requests, and is enforced as an intersection. Capability checks bind Incan code: the standard library's host operations and the provider operations packages declare. Code the checks cannot see, such as code reached through Rust interop, a Rust facet or C, and any program such code starts or replaces itself with, is bound by the launch's operating-system containment only. The host generates that containment from the effective grant before the program starts, and the program cannot lift it. It covers what reaches outside the process: reading files, writing files, reading environment variables, starting programs and the network. Capabilities the operating system cannot enforce, which are the clock, the random source, model and tool invocation and the capabilities packages define, bind Incan code only. A governed run that holds such code is contained, not refused. A launch must be refused when its effective grant cannot be expressed exactly as containment, rather than contained more loosely, and when it grants starting an executable that the same launch may write, since that would let checked code hand its authority to code the checks cannot see. If the host cannot contain a launch at all, the governed run is refused rather than weakened.

A contained program may stop children it started and open the exact `/dev/null` device for child standard streams without an additional grant; these exceptions must not widen its executable grants or permit signaling a process outside its containment.

### Runtime modes

The runtime should support at least these conceptual modes:

- `permissive`: operations run normally with receipt and report emission disabled; this is an escape hatch rather than the default.
- `observe`: operations run normally and receipts are emitted; this is the default for ordinary development.
- `governed`: operations require granted capabilities and receipts are emitted.

`observe` and `governed` are collectively the reporting modes: both retain a receipt for every attempted operation, including denials. `permissive` is not a reporting mode and remains receipt-free.

The user-facing shape is:

```text
incan run app.incn --report json
incan run app.incn --allow host.env.read,host.http.request --report json
```

`incan run` defaults to `observe`: ordinary local development stays uninterrupted while authority facts are recorded without unexpectedly denying an undeclared access, and `--report` makes those facts available to a machine-readable consumer. `permissive` is an explicit escape hatch for runs that must disable observation. `incan test` defaults to `governed` with nothing pre-granted, so a test that unexpectedly reaches the real filesystem or network fails with a capability diagnostic instead of silently succeeding -- the same test-isolation property most test frameworks already enforce by convention, made structural here instead. A typed action runs under whatever mode and grants its invoking context provides (a CI job's explicit `--allow`, a host's policy-selected grant set); this RFC does not define a third default distinct from `incan run` and `incan test`, since actions are never invoked in a vacuum.

### Limits

A program may reduce its own authority. A grant says what the host allows the program to do, and a limit is the program saying that this part of it may do less. One web server handles many callers, so a grant fixed for a whole run cannot express "this request may only touch member 42".

```incan
with capabilities.restrict(manage_members, member_id=member.id):
    await store.remove(id)?    # refused unless id is the member's own
```

`capabilities.restrict(capability, **scope)` must be an RFC 094 context manager. `Restriction(capability, **scope)` is the same limit as a value, for a boundary to apply, such as an RFC 037 guard. A limit must obey these rules:

- **Limits apply in every mode.** A limit must be enforced in `observe`, `governed` and `permissive`. Modes decide what the host grants, and a limit is the program limiting itself. `permissive` stays receipt-free, so a refusal there has no receipt.
- **Access only goes down.** Effective authority must be the intersection of the grant, any host ceiling, and every active limit. A nested limit must combine with the one above it and must never widen it, and there must be no operation that lifts a limit.
- **Limits follow the task.** Like the current span under RFC 095, the active limits belong to the task's context under RFC 142: they must survive `await`, and a task must inherit its parent's limits, including a task that outlives the block or request that started it. The manager must carry the same contract RFC 094 requires of task-local state held across suspension.
- **Limits end with their scope.** On every way out of a `with` block, the limits above it apply again. A closure saved inside a block and called later runs under whatever limits apply at that moment.
- **A scope is checked against the operation.** A scope must be compared with the actual attributes of the operation at the moment it happens, as for a grant.
- **A request is a boundary that can only reduce.** A server may apply a limit for one request. It must never grant anything.

`caps=[...]` on an `@action`, on an RFC 156 `@tool` and on an RFC 037 route or group is also a ceiling: while the call runs, it may use only what the declaration covers, including through callbacks and trait calls the static check cannot see. A use outside the declaration must be refused at runtime and recorded. Without `caps=`, there is no ceiling and no static check. A route may omit it, and a governed run still enforces its grants.

Limits are a safety net for code that declares its capabilities, not a sandbox. They cover only operations that require a capability, and they do not defend against hostile code in the same process.

### How code sees a refusal

A refused operation must not run, and its caller must see an ordinary error. A callable with `@provider_operation` must return a `Result` whose error type can hold `CapabilityDenied`, and anything else must be a compile error. A standard-library operation that already returns a `Result` must report a refusal the same way.

An operation with no error to return, such as reading the clock, cannot do this, so a refusal must stop the calling task as a panic does. A server reports that as a 500.

`?` propagates a refusal like any other error, and RFC 147's `except` may handle it. Handling a refusal must not remove its receipt.

### Capability declarations

Capability declarations live in source, as a first-class `capability` declaration form -- not in package manifest metadata, generated descriptors, or capability packs. This is required, not a style preference: deriving a capability's fully-qualified identity from its declaration location (see "Capability identities") only works if the declaration site is something the compiler resolves, the same way it resolves a function or type declaration.

A capability declaration must include:

- a human-readable description;
- an optional `scope` schema: a typed set of named scope dimensions the capability accepts, such as `tenant: str` or `path: str`. A grant may constrain zero or more of a capability's declared scope dimensions; a grant referencing a scope key the capability did not declare is a checked error, not a silently ignored key;
- an optional `requires` list of other capabilities (checked symbol references, typically host capabilities) whose authority this capability's implementation needs;
- an optional `risks` list naming which risk classes the capability carries, from the standard `Risk` enum:
    - `Risk.UntrustedInput`: it brings in content from outside the program's trust;
    - `Risk.PrivateData`: it reads data its principal holds privately;
    - `Risk.ExternalEffect`: it changes state or sends data out.

    Host capabilities declare their classes. A package capability carries the classes of the capabilities it `requires`, plus any it declares.

```incan
capability refund:
    description = "Issue a refund for a captured charge"
    scope:
        tenant: str
    requires = [host.http.request]
    risks = [Risk.ExternalEffect]
```

A session that holds all three risk classes can be steered by its untrusted input into reading private data and sending it out. The rule against that applies to an agent session as a whole, not to one server. One agent can use a browser server, a server over private records and an email server: each passes alone, and together they hold all three.

The host that coordinates a governed agent session, such as an agent harness or `incan mcp`, must therefore combine the risk classes of every server and tool the session can reach with every class the session has already held. Classes accumulate for the life of the session, because the input and data a session has received stay in its context: disconnecting a server or dropping a grant never removes the class it brought in. It must refuse to start or extend the session when the combination carries all three, unless the session's grant names that combination explicitly. A server running without such a host can enforce the rule only for its own grant, and its run report must say so.

Arguments an agent passes to a tool count as untrusted input, whether or not the client is authenticated. A server whose tools read private data and send data out therefore already holds all three. The refusal and any explicit allowance must be recorded in receipts.

RFC 102 semantic inspection must be able to expose capability declarations, their scope schemas, and their `requires` relationships as project facts.

Package-defined capabilities must not grant host authority by implication alone. `requires` documents that a domain capability's implementation needs a host capability; it is metadata the runtime, host policy, and the static check in "Typed action alignment" can inspect and warn against when missing, but granting the domain capability never automatically grants the capabilities it `requires`. Those must always be granted separately.

Scope values are never written into a static declaration such as `@action(caps=[...])` -- a static declaration only names which capabilities, generically, an action needs. Scope values bind at grant time (`--allow example_lib.policy.refund:tenant=acct_a`) and are checked against the actual attributes of the operation being performed at the moment it happens, independent of whatever the calling code decided. This holds for both host and package capabilities: a scoped `host.http.request` grant is checked against the real outbound host at the point `std.http` makes the request, not against anything decided when the action was defined.

### Provider-operation declarations

A package provider attaches its checked capability requirement to an authority-bearing callable with exactly one `@provider_operation(...)` decorator argument:

```incan
capability refund:
    description = "Issue a refund for a captured charge"

@provider_operation(refund)
pub def issue_refund(charge_id: str) -> None:
    ...
```

The decorator argument is a capability reference, not a string. The compiler resolves it at the provider declaration and publishes the canonical callable-to-capability pair in the provider manifest. A missing reference, a non-capability reference, or multiple provider-operation decorators is a compiler diagnostic. Importing `issue_refund` remains ordinary source resolution and grants nothing. When a selected provider operation is invoked, its backend plan carries the checked pair to the authority and receipt contracts; it must not rederive either identity from the call spelling, provider name, or emitted Rust.

### Receipts

A receipt is a structured runtime fact emitted by a capability-aware operation. A receipt must include:

- event id or sequence id;
- capability identity;
- operation kind;
- status, such as observed, allowed, denied, failed, redacted, skipped, or unknown;
- source location or semantic identity when available;
- package/module/function identity when available;
- parent span or context id when available;
- the caller on whose behalf the operation ran, when a boundary has established one, protected like any other sensitive value;
- redacted attributes;
- sensitivity metadata;
- replay classification.
- a versioned receipt identity;
- an authority-decision binding;
- an execution-evidence binding; and
- a boundary attestation and redaction commitment when applicable.

A status of `unknown` means the operation may have executed and confirmation is unavailable, such as a request that timed out. Such a receipt must carry an operation identity, so that a later receipt or query can reconcile the outcome. A retry must reuse that identity or reconcile first; a timeout must not be read as evidence that repeating an effect is safe.

A receipt should include operation-specific attributes such as environment variable key, filesystem path policy, HTTP method, URL policy, process command policy, model id policy, artifact id, action id, or policy id. Sensitive values must be redacted by default.

Receipts must be machine-readable. Human output may summarize receipts, but human output must not be the integration contract.

### Receipt-required operations

An authority-bearing operation is receipt-required whenever the selected runtime mode reports authority use. `observe` and `governed` modes must retain a receipt for every attempted operation, including a denial. User code may ignore an operation's ordinary return value; it must not be able to discard the authority evidence for an operation that ran.

`permissive` mode is receipt-free. It must not create, retain, link, export, or summarize a receipt for an authority-bearing operation, including an `observed` receipt. A generic report may state `authority_reporting: disabled`, but it must not contain a receipt, receipt-linked execution record, receipt-set commitment, or claim of authority audit evidence.

If a runtime cannot complete the required evidence for an operation in a reporting mode, it must represent the report as incomplete and must not present that operation as fully audited.

### Receipt integrity and execution evidence

Every receipt must bind the authority decision to the operation boundary that either executed the operation or refused it. The authority-decision binding must cover the canonical capability and operation identities, selected mode, effective grant or denial, applicable ceiling, and available source or semantic provenance. A display spelling, suggested grant, provider name, or emitted-language name must not substitute for those checked identities.

The execution-evidence binding must be created at the execution boundary after final argument conversion or marshaling. It must cover the selected implementation identity, the target boundary, a commitment to the normalized arguments or byte streams delivered to that boundary, and the observed outcome. When the operation produces a result, it must also cover the result or result descriptor. When the boundary returns an acknowledgment or its own evidence of an external effect, the receipt must retain or commit to that evidence.

A denied operation must bind its denial decision and source provenance, and must state that no provider or external boundary was invoked. It must not claim an execution outcome or external side effect.

The receipt identity must be computed from a canonical, versioned serialization of the receipt's non-secret fields and declared commitments. A run report with authority reporting enabled must anchor its complete ordered receipt set with a canonical commitment to those receipt identities. A digest stored only inside a mutable receipt or report does not make that record trustworthy: it makes it re-derivable only when a reviewer has the relevant inputs and an independently trusted report anchor or execution attestation.

### Attestation and redaction commitments

Attestation has two independent scopes that must not be collapsed into one strongest classification. Every receipt must carry a per-receipt execution attestation for its own execution evidence. It must name the receipt identity, exact execution boundary, normalized-input commitment, and observed outcome that it covers. It is either `local`, meaning the local runtime recorded the evidence, or `boundary-attested`, meaning the external boundary supplied verifiable evidence. A boundary-attested receipt must retain signed evidence: the attestation issuer identity, immutable signer key id and key generation, signature algorithm, signing time, signature over the canonical stated coverage, and public verification material or certificate-chain snapshot needed to verify it.

Every run report with authority reporting enabled must separately carry a report-anchor authentication. It must name the report identity, the canonical ordered receipt-set commitment, and the exact receipt identities and execution-evidence bindings that anchor covers. It is either `local`, meaning the local runtime recorded the anchor, or `host-signed`, meaning a configured host attestation identity signed that stated coverage. A host-signed anchor must retain the same signed-evidence fields as a boundary-attested receipt. A report-anchor authentication establishes the integrity of that set and its ordering; it must not upgrade a receipt with local execution attestation into a boundary-attested receipt, or imply that every receipt in the set has the same external proof.

Signer metadata identifies attestation only; it is not an authority grant or a second source of policy. A signer key rotation creates a new immutable key generation and does not alter evidence signed under an earlier generation. A verifier may evaluate revocation or trust-policy changes using the evidence's signing time and a separately recorded verification result that identifies the verifier policy and check time. That result may change the verifier's current trust judgment, but must not rewrite the receipt identity, signed evidence, authority decision, or execution outcome. This RFC requires these durable bindings without defining how signing keys are issued, distributed, stored, or rotated, or how a verifier's trust roots or revocation policy are configured -- see Non-Goals.

At either scope, `local` evidence is re-derivable by an authorized reviewer from available inputs, but carries no independent proof for an untrusted reviewer. A boundary-attested receipt proves only what its attesting boundary asserts. A locally attested receipt or host-signed report anchor must not be represented as independently proving that an untrusted external system performed an effect.

Redaction must preserve an authorized audit link for every protected value that materially affected the operation or outcome. Such a value must use a keyed commitment or encrypted audit envelope, with an explicit algorithm and key or envelope identity. An ordinary unkeyed digest of a secret is forbidden: low-entropy values are vulnerable to offline guessing. An authorized reviewer must be able to verify the permitted redaction commitments; an unauthorized consumer may establish only that the published, attested evidence has not changed.

### Run reports

A run report is a machine-readable summary of a run, action, test, or governed entrypoint. A report with authority reporting enabled must include:

- toolchain version;
- run mode;
- entrypoint identity;
- action identity when the run was invoked through a typed action;
- requested capabilities when available;
- granted capabilities;
- denied capability requests;
- emitted receipts;
- canonical receipt-set commitment, its report-anchor attestation, and the exact receipt identities and execution-evidence bindings that anchor covers;
- diagnostics;
- redaction summary;
- replay manifest or replay limitations.

Reports may include artifact references, span trees, telemetry correlation ids, package versions, lockfile identity, source snapshot identity, and semantic package references.

Reports must not include raw secret values or sensitive payloads unless a separate, explicit reveal policy approves that exposure.

A permissive report may state `authority_reporting: disabled`. It must not contain emitted receipts, receipt-linked execution records, a receipt-set commitment, report-anchor authentication, or a claim of authority audit evidence.

Report output reuses the existing `--report`/`--report-output` contract `incan build` already established, rather than defining a new one: `--report json` writes to stdout by default, and `--report-output <PATH>` redirects it to a file. Receipts and run reports use a numeric `schema_version`, matching the same convention already used by `incan check --format json`, `incan build --report json`, and other existing JSON report surfaces; this RFC does not define a new versioning scheme.

### Receipts as records

Receipts must be typed records in `std.db`'s format, so a run's evidence is read the same way as any other records. A run that never ends, such as a server or a worker, must not have to exit to report, and must not hold its receipts until exit.

```incan
# Follow refusals live, and pick up where this left off after a restart
async def watch_refusals(last_seen: ResumePosition) -> None:
    refused = receipts.changes(after=last_seen).filter((r) => r.status == ReceiptStatus.Denied)
    async for receipt in refused:
        alert(receipt)
```

- `receipts.changes(after=position)` must deliver receipts as an RFC 169 `RecordStream`, and a saved position must resume it. `--report json` is one way of reading the same records, and must be able to cover any retained range of a run that is still going.
- Every report anchor must commit to the anchor before it, so a missing or edited range is detectable.
- Evidence must be exportable as an RFC 165 sealed set.
- What survives a crash is what the selected store reports as achieved.
- Receipts must follow a family retention policy under RFC 165, with a default of 24 hours. A deployment relying on receipts as evidence sets its own.
- Recording a receipt must not itself produce receipts.

How the store is selected and how it commits are not this RFC's concern.

### Typed action alignment

Typed actions from RFC 078 provide the expected authority contract before execution. A typed action may declare required capabilities, optional capabilities, receipt schemas, mutation categories, network or model access, input and output artifacts, replay expectations, and non-plannable behavior. Those declarations are static metadata; they do not grant authority.

When a typed action runs under this RFC, the run report must preserve the action identity and should include enough metadata to compare declared capability requirements with runtime behavior. A use outside the declaration is refused under "Limits", and the report should mark the mismatch. If the action declares a required capability that is never requested during a successful run, the report may mark the declaration as unused rather than treating it as an error by default. Policy may choose to reject undeclared capability use, require review for unused broad grants, or allow either case in permissive workflows.

Dry-run output from RFC 078 and run reports from this RFC should use compatible capability identities, action identities, risk categories, redaction markers, artifact identities, and replay classifications. A user, CI job, LSP client, or agent should be able to read the dry-run plan, run the action, and compare the actual receipts without interpreting separate schemas.

The declared-versus-actual comparison this section already requires for runtime reports must also happen statically, before a typed action ever runs. The typechecker must resolve every call inside an `@action`-decorated function body, union the host and package capabilities those calls require (via the existing stdlib-to-host-capability mapping in "Relationship to stdlib modules" and via any called capability's own `requires` metadata), and compare that computed set against the function's declared `caps=[...]` list:

- if the body requires a capability the declaration omits, this is a compile error ("incomplete action caps"), not a warning -- an action whose declared caps are incomplete is guaranteed to fail at runtime the first time a governed run reaches the undeclared operation, so catching it statically is strictly better than discovering it as a runtime denial;
- if the declaration lists a capability the body never actually uses, this is a warning, matching the non-error default this section already establishes for runtime-observed unused declarations, not a new stricter policy for the static case.

A declared capability covers what it `requires` for this check, so a declaration need not repeat the host capabilities beneath it. This changes only the check: those host capabilities must still be granted separately. An RFC 156 `@tool` and an RFC 037 route or group follow the same check whenever they declare `caps=`.

This diagnostic must be available through the same channel as any other typechecker diagnostic, including LSP, so it is visible while authoring the decorator, not only at build time. An editor may offer a quick fix that inserts a missing capability into the declared list, the same shape as a quick fix for a missing import.

### Replay classification

Each receipt and run report must classify replayability. This RFC requires four classifications, each motivated by an operation this RFC already describes:

- `deterministic`: the operation can be replayed from recorded local inputs, such as a filesystem write whose output is fully determined by its recorded arguments.
- `external`: replay depends on an external system and cannot be exact without a recording, such as an HTTP call to a partner API whose response can change between calls.
- `fixture-required`: replay requires a recorded fixture or test double, such as the same HTTP call made under `incan test`'s default governed, ungranted mode.
- `redacted`: replay data existed but was intentionally not persisted, such as a receipt whose attributes were redacted before reaching a sink.

`unavailable` (replay is not supported for this operation) remains a trivial always-available fallback classification and needs no further design work in this RFC.

This RFC does not require the runtime to implement full replay. It requires the runtime to avoid dishonest replay claims.

### Budgets

Capability grants may include budgets. Budgets are optional constraints over granted authority, such as maximum request count, maximum bytes written, allowed path roots, allowed hosts, allowed process names, timeout limits, model-token limits, or artifact count.

Budgets are expressed through the same grant syntax as scope, not a separate mechanism, using a reserved `budget.` key prefix alongside a capability's own scope keys:

```text
--allow "host.http.request:host=partner.example.com,budget.max_requests=100"
```

CLI grants, package metadata, and typed action declarations all use this same `budget.<key>=<value>` shape wherever a budget needs to be expressed; there is no separate budget-specific declaration form.

If a budget is exhausted in governed mode, the runtime must deny the operation before performing it where practical and must emit a denial receipt. If the operation cannot be prevented before partial work occurs, the receipt must describe the partial state honestly.

### Library participation

Library authors may define capabilities and receipt schemas. Libraries should not need to import stdlib-private modules or manually construct the full run report.

The stdlib should provide a small public runtime receipt surface for library authors. The exact spelling is unresolved, but it should support scoped events, one-shot events, status updates, redacted attributes, and parent span/context attachment.

Library-defined receipts must flow into the same run report as stdlib receipts. A package manager, LSP, CI job, or agent must not need separate integration logic for each library's audit output.

### Relationship to telemetry

Receipts and telemetry are related but distinct. Receipts are capability and authority facts. Telemetry is observability data. A receipt may be exported as a telemetry event or span attribute when telemetry is configured, but receipt generation must not require telemetry export.

Receipts must remain available to local reports and policy systems even when `std.telemetry` is not configured.

### Relationship to semantic inspection

RFC 102 semantic inspection should expose declared capabilities, receipt schemas, action capability requirements, policy relationships, and report artifacts. Semantic inspection should not need to execute a program to discover static capability declarations.

Runtime receipts may reference semantic identities from RFC 102 so tools can connect a run event back to source declarations, actions, generated artifacts, package metadata, and policy decisions.

### Relationship to stdlib modules

Stdlib modules that cross host authority boundaries must emit receipts when reporting is enabled and must enforce grants in governed mode.

At minimum:

- `std.environ` reads require `host.env.read`.
- `std.fs` reads require `host.fs.read`.
- `std.fs` writes require `host.fs.write`.
- `std.process` spawning requires `host.process.spawn`.
- `std.http` requests require `host.http.request`.
- clock APIs that read current time require `host.clock.read`.
- random APIs require `host.random`.
- model or tool invocation APIs require `host.model.invoke` or `host.tool.invoke`.

Pure computation, parsing, formatting, local model construction, and in-memory transformations should not require host capabilities.

## Design details

### Syntax

This RFC requires new syntax: `capability` is a first-class declaration form, with an optional `scope` schema and an optional `requires` list, as shown in "Capability declarations." This is necessary, not merely convenient -- a capability's fully-qualified identity being derived from its declaration location, rather than typed by the author, only works if the declaration is real source syntax the compiler resolves.

`host.*` capabilities use the same declaration form; only `std.runtime`'s own bundled source may declare under that reserved namespace.

### Semantics

Capability checks occur at authority-bearing operation boundaries. In ordinary source, a helper function that calls `std.http.get` does not need to declare an effect type merely because it may perform HTTP. If the program runs in governed mode without `host.http.request`, the operation fails at the boundary with a capability diagnostic.

Static capability declarations are still useful for actions, packages, generated artifacts, docs, and policy review. They should describe expected authority before a run happens. Runtime receipts describe actual authority use during a run.

Static declarations and runtime receipts should be compared where possible. If a run uses a capability not declared by its action or package metadata, the report should mark that mismatch.

### Interaction with existing features

- **RFC 033 (`ctx`)**: configuration fields may require environment or secret-provider capabilities when resolved at runtime.
- **RFC 055 (`std.fs`)**: file APIs become standard publishers of filesystem receipts and governed checks.
- **RFC 063 (`std.process`)**: process spawning becomes a governed host capability with structured command-policy receipts.
- **RFC 066 (`std.http`)**: HTTP requests become governed host capabilities with redacted request/response receipts and replay classifications.
- **RFC 075 (capability packs)**: project capability packs may declare expected package and action capabilities, but they must not grant host authority without runtime policy.
- **RFC 076 (policy)**: policy consumes capability declarations and receipts, and may approve, deny, or require review for grants and mutations.
- **RFC 078 (typed actions)**: actions may declare required capabilities, optional capabilities, receipt schemas, artifact effects, and dry-run plans; this RFC defines how runtime receipts and reports confirm, deny, or differ from those declarations.
- **RFC 089 (`std.environ`)**: environment access becomes a governed and receipted host boundary.
- **RFC 090 (typed CLI framework)**: CLI commands may declare capability requirements and expose helpful denial diagnostics.
- **RFC 092 (interactive runtime contracts)**: target manifests may describe host capabilities supported by a runtime target.
- **RFC 093 (`std.telemetry`)**: telemetry may export receipts, but receipts remain local authority facts when telemetry is disabled.
- **RFC 094 and RFC 095**: context managers and span vocabulary blocks provide convenient scopes for receipt correlation, but receipts do not require span syntax.
- **RFC 102 (semantic inspection)**: capability declarations, receipt schemas, run reports, and replay manifests become inspectable semantic artifacts.
- **RFC 103 (secret values)**: receipt redaction should preserve secret-value sensitivity metadata without requiring receipts to expose raw secret payloads.

### Compatibility

This RFC is additive. Existing programs continue to run without new failures: the default `observe` mode records local authority facts but denies nothing, and `permissive` mode remains available for callers that want receipt emission fully disabled. Governed mode may reveal hidden authority assumptions in existing programs, but those failures are the point of governed execution and must be diagnosable.

Stdlib APIs that already perform authority-bearing operations should be updated to emit receipts and enforce grants in governed mode. Libraries may opt in incrementally by publishing capability descriptors and using the public receipt surface.

## Alternatives considered

### Full algebraic effects

Rejected. Algebraic effects or effect rows would fight Incan's Python-shaped ergonomics as the user-facing authority model.

### Stdlib-only auditing

Rejected because it would prevent library authors from defining domain capabilities and would force every serious package to invent its own audit layer.

### External sandbox only

Rejected because external sandboxing can restrict behavior but does not provide source-level capability identities, semantic inspection, domain receipts, or useful diagnostics.

### Logging-only receipts

Rejected because logs are human-oriented and often unstructured. Receipts must be machine-readable authority facts with stable semantics, redaction, and replay information.

### Import-time capability checks

Rejected because it makes code harder to reuse and breaks ordinary Python-shaped authoring. Authority should be checked when authority-bearing operations are invoked, not when modules are imported.

## Drawbacks

This RFC adds a cross-cutting runtime contract. Stdlib modules, package metadata, typed actions, policy, LSP, reports, and agents must agree on capability identities and receipt shapes.

Capability names can sprawl if packages publish overly fine-grained or inconsistent capability vocabularies. Tooling will need naming guidance, validation, and docs support.

Receipts can create overhead and sensitive metadata risk. Implementations must make reporting configurable, preserve redaction, and avoid accidental remote export.

Governed mode can frustrate users if diagnostics are vague or if common operations require too many grants. The capability set should stay coarse and understandable.

## Implementation architecture

This section is non-normative.

A practical architecture is to route capability-aware operations through a runtime authority context. That context can hold run mode, grants, budgets, redaction policy, receipt sink, telemetry bridge, and source/semantic identity mapping.

Stdlib modules should call a small shared runtime authority API before crossing host boundaries and emit receipts through the same API after success, failure, denial, or partial completion. Library authors should get a public receipt API that creates domain receipts without exposing private stdlib internals.

Generated build artifacts and run reports should be ordinary artifacts that RFC 102 can inspect. LSP, CI, docs tooling, and agents should consume the report schema rather than parsing logs.

## Layers affected

- **Stdlib / Runtime (`loaves/stdlib/`)**: host-boundary modules need capability checks, receipt emission, redaction handling, and report integration.
- **Runtime attestation and redaction commitments**: signing and verifying boundary-attested receipts and host-signed report anchors (signer key id/generation, algorithm, signature, verification material) and generating/verifying keyed redaction commitments or encrypted audit envelopes needs dedicated cryptographic primitives, likely a distinct crate boundary from ordinary receipt emission.
- **Tooling / CLI**: run, test, action, and build commands need report output, governed-mode grants, denial diagnostics, machine-readable schemas, host-ceiling resolution, and a verification surface for signed receipt/report evidence and redaction commitments.
- **Package metadata**: packages need a way to publish capability declarations and receipt schemas.
- **Typechecker / Semantic metadata**: static capability declarations and action requirements should be exposed as checked metadata where available.
- **IR Lowering / Backend**: source spans and semantic identities should be preserved well enough for receipts to point back to source and semantic objects.
- **LSP / Docs tooling**: editors and docs can surface capability declarations, required grants, denial diagnostics, and report artifacts.
- **Policy / CI / Agents**: policy and automation can consume capability declarations, action dry-runs, receipt schemas, and actual receipts to decide whether runs, actions, generated artifacts, or proposed changes are acceptable.

## Implementation Plan

### Compiler-owned declarations and decision facts

- Resolve capability declarations and provider-operation requirements as canonical semantic identities.
- Preserve capability, operation, source span, execution mode, effective grant or denial, ceiling, and denial reason in one generic authority decision.
- Apply authority only when an admitted authority-bearing operation is invoked, never when its module is imported.

### Project policy and execution boundaries

- Let a Loaf project declare target selection, execution policy, and environment grants without allowing source to grant host authority to itself.
- Have Oven enforce the selected project policy and link each execution to the stable authority decision.

### Receipts and report consumers

- Extend the #1028 operation-receipt, redaction, replay, and report work across stdlib and package boundaries.
- Keep receipts linked to authority decisions rather than duplicating authority or policy semantics.

### Language and tooling integration

- Add typed-action declaration alignment, standard-library host capability families, diagnostics, semantic inspection, and user-facing documentation.

## Progress Checklist

### Compiler semantic facts

- [x] Parse and resolve source capability declarations as checked canonical identities.
- [x] Publish provider-operation capability requirements and lower an admitted call to a canonical provider-operation plan.
- [x] Establish a generic authority-decision fact and a first invocation-time provider consumer without provider-local allow/deny fields.
- [ ] Connect the project-owned Loaf policy, target selection, and environment grants to the authority decision source.
- [ ] Have Oven enforce selected project policy and record the stable decision link for all later execution consumers.

### Runtime and package integration

- [ ] Implement broad standard-library host capability publishers and constraint matchers.
- [ ] Integrate package declarations and typed-action capability alignment.

### Receipts, inspection, and documentation

- [ ] Complete #1028 durable receipt production, redaction, replay, and report surfaces.
- [ ] Expose static declarations and runtime facts through semantic inspection.
- [ ] Document the user-facing policy, report, and diagnostic surfaces.

### Limits and long-running runs

- [ ] Enforce `capabilities.restrict`, `Restriction` and `caps=` ceilings in every mode, across `await` and spawned tasks.
- [ ] Report refusals through `CapabilityDenied`, and require it of provider operations.
- [ ] Record the caller on receipts when a boundary has established one.
- [ ] Store receipts as typed records, with `receipts.changes(after=)`, chained anchors, sealed-set export and retention.

## Design Decisions

- **Capability identities are checked symbols, not strings:** a capability's fully-qualified identity is derived from where it is declared (package or toolchain identity plus module path), never typed by the author. Two packages cannot collide on a capability name because the namespace segment comes from an identity a registry already enforces as unique. A capability reference at a use site resolves like an import; a misspelled or nonexistent reference is a compile error, not a runtime surprise.
- **Capability declarations live in source**, as a first-class `capability` declaration form, because deriving identity from declaration location requires the declaration to be real, compiler-resolved syntax rather than manifest or metadata.
- **Default run modes:** `incan run` defaults to `observe`, recording authority facts without governed denials; `permissive` is an explicit escape hatch that disables observation, while `incan test` defaults to `governed` with nothing pre-granted, enforcing the same test-isolation property most test frameworks already assume by convention. Typed actions run under whatever mode and grants their invoking context provides; there is no third default.
- **Minimum stable host capability set is exactly the nine already proposed** in Reference-level explanation (`host.env.read`, `host.fs.read`, `host.fs.write`, `host.process.spawn`, `host.http.request`, `host.clock.read`, `host.random`, `host.model.invoke`, `host.tool.invoke`), fixed and not package-extensible.
- **Scoped grants:** a capability declares its own typed `scope` schema (host capabilities via `std.runtime`'s own declarations, package capabilities via their own). Scope values bind at grant time, never in a static declaration such as `@action(caps=[...])`, and are checked against the real operation's attributes at the moment it happens, independent of the declaring code.
- **No implicit host-capability grants:** a package capability's `requires` list documents which host capabilities its implementation needs, for tooling and policy to inspect, but granting the package capability never automatically grants what it requires. Those must always be listed and granted separately.
- **Receipt/report schema versioning is not this RFC's decision to make** -- it is already established product convention. Receipts and run reports use a numeric `schema_version`, matching `incan check`, `incan build`, and other existing JSON report surfaces exactly. There is no starting version number for this RFC to bless.
- **Report output reuses `incan build`'s existing `--report`/`--report-output` contract** rather than defining a new one.
- **Four required replay classifications:** `deterministic`, `external`, `fixture-required`, `redacted`. `unavailable` remains a trivial fallback needing no further design.
- **Telemetry export is confirmed orthogonal** to receipt generation, per this RFC's existing text: receipts remain available to local reports and policy regardless of whether `std.telemetry` is configured; telemetry is a second consumer of the same stream, not a dependency of producing it.
- **Authority-bearing operations are receipt-required, not result-required:** in reporting modes, the runtime retains evidence for each attempted operation even when user code ignores its ordinary return value. `permissive` is explicitly receipt-free and may report only `authority_reporting: disabled`; `observe` and `governed` retain receipts, including denials.
- **Report-anchor authentication and execution attestation are distinct:** a report anchor is either locally recorded or host-signed and covers its ordered receipt set. Each receipt is separately locally recorded or boundary-attested, covering its exact boundary, normalized inputs, outcome, issuer, and verification material where applicable. A report must not aggregate those facts into a strongest attestation or upgrade a local receipt.
- **Signed evidence remains historically verifiable across signer rotation:** a host-signed anchor or boundary-attested receipt retains its attestation issuer, immutable signer key id and generation, algorithm, signing time, signature, and verification-material or certificate-chain snapshot. A rotation creates a new generation without rewriting earlier evidence. Revocation and trust-policy changes produce separate, time-stamped verifier judgments; they may change current trust but cannot alter historical receipt facts or turn attestation metadata into authority.
- **Redaction uses authorized commitments, never guessable secret hashes:** protected values that materially influence an operation retain a keyed commitment or encrypted audit envelope. Plain hashes are not an acceptable redaction link because they permit offline guessing of low-entropy secrets.
- **Capability budgets use the same grant syntax as scope**, via a reserved `budget.<key>=<value>` prefix, in CLI grants, package metadata, and typed action declarations alike -- no separate budget declaration form.
- **Typed actions get a static caps-completeness check**, extending "Typed action alignment" from a runtime-only comparison to a compile-time one: the typechecker resolves every call in an `@action`-decorated body, unions the capabilities it actually requires, and diffs that against the declared `caps=[...]` list. A missing required capability is a compile error; an unused declared capability is a warning, matching the non-error default this RFC already gives runtime-observed unused declarations. The diagnostic is available through LSP the same way any other typechecker diagnostic is, including a quick fix to insert a missing capability.
- **Host-supplied capability ceilings bound effective grants via intersection, never union:** a host may supply a maximum grant set sourced from outside the invocation itself -- for example, a harness-written policy file for an agent or CI job. The effective grant for any invocation is always the intersection of its ceiling and what it requests; an invocation can only receive less than its ceiling, never more, regardless of what it asks for. This RFC defines the ceiling as a distinct grant source and the intersection rule; it does not define how the ceiling's own source is protected from tampering, which is an operating-system/sandbox concern already excluded by this RFC's Non-Goals.
- **A program can limit itself, in every mode:** `capabilities.restrict`, `Restriction` and `caps=` reduce authority by intersection, follow the task, and cannot be lifted. A request is a boundary that can only reduce. They hold in `observe` and `permissive` too, because otherwise the default run would only record what a limit was meant to stop.
- **`caps=` means one thing everywhere:** on an action, a tool, a route or a group, it is a checked declaration and a runtime ceiling. A declared capability covers what it `requires` for the check, and grants nothing.
- **A refusal is an ordinary error:** `CapabilityDenied`, required of provider operations. Handling it never removes its receipt. An operation with no error to return stops the task.
- **Receipts are typed records:** in `std.db`'s format, followed with `receipts.changes(after=)`, with chained anchors, and kept for 24 hours by default under a family retention policy. Store mechanics belong to RFC 165.
