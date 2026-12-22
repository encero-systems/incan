# Compiler record contracts

`internal_models` publishes the compiler's shared record contracts for Incan callers. The record scope, compiler service, and checker codec are implemented by `internal_models_native`, which also provides the frontend's native imports. The Incan Loaf retains the public import paths and the source-authored executable schemas and codecs.

**Versioning:** Release-train cadence, with the driver that links it.

| Module | Holds |
| --- | --- |
| `record_scope` | Revision-bound reads over one pinned snapshot: full record keys, selections, read evidence, witnesses, faults and the one complete receipt. Sources own bytes; the scope owns read evidence. |
| `records` | The public read boundary over `record_scope`. |
| `record_service` | The DD-0013 compiler producer interface over those reads: stages, ranks, preparation and evaluation. |
| `checker_records` | The canonical checker record schema, its bounded Crumb rows and its content and semantic digests, for the initial free-function profile. |

## Contract

- **Reads.** `record_service` reuses `records` for keyed reads. Preparation distinguishes final inputs, earlier prerequisites, semantic diagnostics and compiler faults; evaluation distinguishes staged results, semantic diagnostics and compiler faults. An unfinished supplier during evaluation is a typed contract fault.
- **Contracts only.** This Loaf does not implement record-scoped checking or plan production. The current reader's table positions and boolean witnesses cannot certify revision-bound read roots. Producers require the existing checker and Body IR operations to consume final keyed environments before they can implement this interface; whole-program checking or lowering followed by record slicing does not satisfy it.
- **Canonical values.** A checker record is a profile, a checked stable owner, a position-free semantic root and ordered fields. Native objects never enter the codec, and an unsupported capability is refused, never silently omitted.

The [record-scope cases](./tests/test_record_scope.incn) exercise the public Incan imports. The [canonical controls](./tests/canonical_record_controls.incn) also compare against the frontend fixture adapter, declared as a test-only dependency in this Loaf's manifest. The native implementation has direct tests under `internal_models_native/src/ported_tests/`.

## Ownership record profile

`incan.checker-free-functions/29` and `incan.checker-fields/15` distinguish declaration ownership annotations from body-owned access facts and encode each checked owner as one Crumb row. The profile retains each callable’s checked lexical scope tree and binds the selected final Body IR owner frame, retains checked expression-type identities and witnesses both the module's body-independent declaration index and checked project-module callee signatures. It also retains the checked return sites that shared method-decorator receiver planning reads. A checked owner records its Rust lookup slots, including absent slots and the definition and alias identities of named declarations. Declaration changes therefore invalidate every body in their own module before retained records are selected, even when a compiler path does not report a same-module callee read. An owner with typed signature reflection uses `incan.checker-fields/16`. Its selected reflection retains the checked type and the published documentation witness in separately readable fields. The executable representation keeps its own independent version.

Graph body, graph namespace and compiled-output values are Crumb rows whose Body IR fields remain opaque kernel executable-owner frames. `incan_semantics_core::executable_representation::EXECUTABLE_REPRESENTATION_VERSION` identifies the frame representation. Compiled outputs retain only their eight-byte outer streaming delimiter; the payload is exactly one model row, with no second field codec or legacy reader. The record graph authenticates and transports those bytes, while `incan_semantics_core` alone encodes and interprets the native `Body`. `body_ir_declarations.incn` remains a transitional adapter test surface and is not a durable Body IR authority.

| Field family | Retained information |
| --- | --- |
| `ownership` | Declaration modes, parameter/result components and an explicitly named result source. The ownership mode names that the owner's module declares for itself. |
| `input-copy` | The callable owner's exact checked Copy decisions by resolved value type, independent of graph event tags or ABI adaptation heuristics. Beside them: every other answer about a value type that the owner's graph was built from, such as whether the type can be cloned or holds a borrow. |
| `input-call` | The exact callable owner and callee, explicit-versus-ordinary declaration classification, instantiated parameter contracts and receiver mode. |
| `input-local` | A canonical local declaration, its callable owner, selected access mode, checked type, write permission and annotation anchor. |
| `input-flow` | Complete storage permissions, place projections, loans and parent relationships, local loan destinations, owned destinations with exact initializer/source-event relationships, operation completion and ordered operand dependencies, invocation argument bindings, closures with their captures, loans and capture reads, graph nodes and control-flow edges. Beside the graph: how each classified value uses its storage, and the reads a guarded `match` arm repeats. |
| `binding-type` | The checked type of a canonical body binding, or a canonical parameter requirement retaining Some(type) versus an explicit None conflict. |
| `identifier`, `type` | The checked identifier kind and expression type, including validated namespace positions and vocabulary expressions whose type is governed by their vocabulary. |
| `mutation` | Completed changed-parameter inventories, reassigned local declarations, parameters forwarded to a callee and each argument a callee may change in place. Empty changed-owner inventories remain distinct from absent ones. |

Checked signature reflections are not a field family. A record carries each one as its typed `sigref` record beside the fields, ordered by node, under `incan.checker-fields/16`; the transient native form (`CheckerFields`) carries them the same way beside its rows.

Each record stores its text atoms once in sorted order. Its fields are typed tuples of grammar family ordinal, node index, selector index and ordered value indices. The family ordinal follows the codec’s closed family roster. Both record variants use this representation, and neither accepts the earlier unindexed schemas. The table belongs to its owner record, so selecting an owner needs no shared dictionary read and unrelated owners cannot change its bytes. Expanded text remains bounded by the record byte allowance.

The shared native codec validates primitive shapes, counts, indices and canonical ordering. Ownership map keys use length-framed UTF-8 tokens. Declaration identities and source anchors remain opaque handles. The frontend adapter resolves those handles against the current owner and source revision, then recomputes graph analysis. A checked graph can retain source-program conflicts. An explicitly invalid graph must reproduce its recorded infrastructure refusal. Unsupported source projections retain their anchored refusal.

This is still a bounded free-function profile. Callable-value bindings, loop-view state, active mutation frames and other unrepresented checker capabilities refuse projection. They never become empty successful facts. Profiles through 7 are not accepted as profile 8. Each invocation retains explicit evaluation boundaries for its receiver and arguments, the exact source Read/Move or loan-creation node, a completion node, and ordered final loan uses. Restored argument order and complete nested evaluation intervals must agree with the selected source call; neither a surviving signature nor recomputed liveness can replace a missing transfer event. A non-Copy operand can retain its source until the enclosing operation consumes it, after later operands have been evaluated. The record therefore retains the operation, its completion node and every exact operand/place/loan/final-read relationship. Structural graph checks authenticate these relationships; execution admission also requires complete coverage against the checked source operation. Reanalyzing a graph with an omitted consumption event cannot recreate this authority. Owned initializer relationships are retained explicitly; neither source-span searches nor current checker payloads reconstruct a missing relationship. The 64 MiB encoded-record and expanded-text allowances and the 4,096-field limit bound each record.

The canonical codec tests call the shared codec through its Incan import path and compare the complete restored selected owner with an independent fresh check after source positions move. They also remove ownership facts and exercise refusals for invalid versions, map order, counts, and graph references.

Invocation controls additionally test exact protocol-field restoration and synthetic Incan codec records, including receiver intervals. Complete owner projection now retains call-related `ExpressionArtifacts.body_ir_parameter_requirements`, including conflicts. Complete-owner round trips cover the supported ordinary fixed-call shapes; synthetic receiver controls do not claim executable method support.

Copy decisions use the checker's existing derive relation while the source scope is active. Restored source-access validation requires the exact owner and type entry; missing evidence cannot turn into an inferred Copy result. The codec preserves these decisions and canonical type ordering without re-running derive resolution or reconstructing decisions from Read/Move events. The answers include whether the captures of a closure that a Rust function sends to another thread may cross. A restored body asks every recorded decision and answer again, and is checked again when one differs: a body can use a type it never names.

Whether a call may change an argument in place depends on its callee. A record keeps the argument, the callee and the parameter, and a restored body settles them against the module's current bodies. It is checked again when the callee no longer marks that parameter.

Ordinary source-call facts are retained only when their caller independently requires explicit-input analysis. Their synchronous concrete header and parameter inventory must match the selected canonical declaration. The bounded ordinary route admits immutable checked Copy inputs; non-Copy inferred access, mutable adaptation, generic parameter substitution and nominal result dependencies remain refused. Classification is not an input access mode and does not change the ordinary declaration ABI. Changing a stored classification cannot replace an explicit contract.
