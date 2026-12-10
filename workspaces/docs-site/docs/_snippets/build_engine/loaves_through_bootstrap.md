### 6. How Loaves and toolchain bundles contribute data

All sources of reusable facts use the sealed record-set admission contract in storage-note §6. A toolchain bundle is a pinned collection of those sets, not a private initialization route.

Admission proceeds as follows:

1. Verify transport digest, format/profile, publisher/builder/trust evidence, and the manifest's declared source/native capabilities in private staging. Acquisition and verification execute no package code.
2. Verify record and payload digests, exact exported roots, external-set references, and capability closure. Reject an incomplete semantic capability even if a native rlib is present.
3. Compare full immutable identities with the physical directory. Import only missing objects; normalize partially overlapping packs to avoid retaining duplicate canonical records merely for transport convenience.
4. Publish the admitted-set roots and provenance atomically. Admission does not move a project's package/toolchain selection.
5. Resolve a selected plan against the new set. Bind exact namespace/signature/body/native capabilities in that view only after policy and native-unit identity checks.
6. Release staging. Repeating the same admission under the same policy and bindings is a no-op.

A dependency's generic definition may be frozen in an admitted set while a consumer instantiation is a new local fact. A selected Loaf cannot cause the engine to recheck or edit that frozen definition. Swapping Loaf versions diffs namespace/member values and invalidates subscribers, including absent name slots, rather than flattening and rescanning both complete Loaves.

Two views may bind different Loaf versions at the same time. Generic object deduplication does not replace those bindings with a global std pointer. An already imported but unselected DataFusion capability has no effect on a selected lightweight core/db build closure.

Local bake, registry asset, and bundle import converge on the same immutable object identities. Follow the referenced RFC 124 payload rule: if two otherwise valid bakes with equal unit identity produce different payload digests, retain both immutable payload variants under that identity, record the conflict, and mark the unit identity machine-local and ineligible for export. Every plan/selection receipt pins the payload digest it actually linked, including the exact external payload choices used to build its dependents. Existing receipts are never rewritten to select the newer variant. Physical bytes remain content-addressed and deduplicated by their actual digest; there is no longer a unique interchangeable payload for that unit identity.

A conflicted-unit lookup must resolve an exact payload selection from its receipt or explicit validated selection. A unit id alone is insufficient and produces a typed ambiguous-payload diagnostic. Neither newest, first-found nor another caller's choice is a default. Reuse and claim-joining must preserve exact linked external payload selections; requests with different selections cannot join merely because their RFC unit ids coincide. This qualifies claim/reuse compatibility without silently redefining RFC 124's unit identity. Native seeds use the same exact payload envelope.

Preserving a variant does not admit corrupt or malformed output: those candidates are still quarantined as faults. A payload conflict is visible in diagnostics and evidence, prevents interchangeable/portable reuse, and blocks export; it does not delete the second otherwise valid local result. Retention follows explicit variant/diagnostic roots and leases, while the unit's conflict status remains until an explicit policy resolves it. The conflict rule must not be erased merely because one variant is later collected. A stricter reject-the-second-bake policy would require a deliberate RFC 124 amendment and is not adopted here.

Assets are exact matches or misses. Missing assets can be baked from the selected source/producer capabilities; missing required capabilities or failed integrity checks are not approximate-match opportunities. Host-machine-specific native requirements stay machine-local and cannot become exportable merely because their bytes were stored.

### 7. Scheduling, claims, back-pressure, and failure

#### 7.1 Ready work and fairness

The scheduler holds a bounded frontier of keys, ranks, priorities, and handles, not a decoded DAG. Larger ready sets, reverse edges, and preparation descriptors remain paged. Work is selected by dependency readiness, then round-robin across active requests within priority classes, then canonical key. Interactive requests receive four scheduling opportunities for every one background opportunity; background work therefore cannot starve. A running native unit is not preempted merely because an interactive request arrives.

An activation batch contains ready records with the same compiler generation, target/domain, producer phase, input scope, and compatible resource class. Its descriptor is a paged list of keys. Batch size is limited by reserved bytes and the ready window, not by concatenating an entire closure. Batching amortizes worker dispatch and shared small context; it does not turn multiple records into one uninspectable cache entry.

The engine is the sole admission scheduler for this physical store. Census jobs and native parallel work acquire its tokens rather than creating nested independent pools. An explicit `--jobs` remains a caller upper bound; it does not multiply the global budget for every caller.

#### 7.2 Resource model

Let `C` be the OS-allowed logical CPU count, further reduced by an explicit engine jobs setting. Let `H` be the effective physical/cgroup memory limit. The initial service working-memory budget is `M = floor(0.75 * H)`, bounded downward by an explicit working-memory setting and current memory pressure. If `H` cannot be determined, require an explicit budget instead of guessing an effectively unbounded worker count. These are scheduling budgets, not artifact-store size caps or statements of optimal compiler memory. Independent physical stores do not share this scheduler; their budgets must be configured under the host/OS limit rather than each being assumed to own the machine.

Each job reserves at least one CPU token and a predicted working set. Predictions are keyed by producer/toolchain/profile and input-size class, using measured high-water observations where available. Unknown lightweight record work starts with a `min(256 MiB, M)` reservation; an unknown native job starts with `min(2 GiB, M)` and runs alone until measured. Reservations include the worker's baseline and read/decode windows, not just the expected new allocation. A known job larger than `M` is not silently overcommitted: run it alone only with an explicit larger budget, otherwise report the required budget. A smaller machine is not promised to compile every project.

Record work uses one CPU token per worker. A native job reserves its configured LLVM/codegen parallelism; the adapter passes the corresponding bounded parallelism to rustc where supported. When a toolchain cannot bound its native threads, that job reserves the whole CPU budget and runs alone. CPU accounting includes child linker/tool processes.

Do not change codegen-unit count or other output-observable flags to fit an available slot. Native parallelism settings that affect compiler output are fixed in the native recipe and identity before claiming; a scheduling-only permit mechanism may vary execution concurrency only after its output-independence is qualified. An unbounded native tool running exclusively is a containment fallback, not proof that the CPU-budget gate passed. The initial qualified native profile can use one native worker thread, with cross-unit parallelism supplied by the engine, until broader native token sharing is proven.

Admission requires that running reservations, live mapped/decode windows, and engine control buffers fit the working budget. Observe physical pressure and actual process footprints while jobs run. Stop admitting new jobs when reservations are exceeded; cancel with a resource error rather than silently OOMing the service if the configured hard limit is reached. Completed observations improve estimates but never change semantic or native identity.

Working budgets may evict unborrowed mappings, postpone work, or require a larger explicit allocation. They must not delete reachable store objects. The efficiency report shows reservations versus actual peaks, concurrency, CPU utilization, and wait reasons.

#### 7.3 Claim-once protocol

Claims use physical-store locks keyed by full completed computation/native identity. Claim filenames may be bucketed, but hash prefixes are not identity authority. Locks have persistent identities and are never unlinked while contenders may hold them.

The order is:

1. Finalize prerequisites and complete the work identity.
2. Ask the global result directory, then apply the requesting view's admission policy.
3. Acquire the claim without occupying a compiler slot; re-read a fresh snapshot and recheck after acquisition.
4. Reserve worker resources. If resources are unavailable, release the claim and requeue; do not hold claims while waiting indefinitely for memory/CPU.
5. Compute into private staging, validate all outputs and read witnesses, and enter the short publication transaction.
6. Revalidate computation read/write/absence/range witnesses against its finalized captured inputs and commit the shared immutable result and evidence under a protected result lease. Rebase disjoint physical-store changes. A caller's mutable latest head is not a precondition for this shared-result transaction. Apply §6 if a native payload conflicts.
7. Release the computation claim. For each remaining interested caller, independently validate admission and exact payload compatibility, then compare and update that caller's expected view revision in a selection transaction. Issue handles bound to that caller's snapshot and lease. A failed or superseded selection does not roll back the shared result or another caller's selection.
8. Complete each caller with its own selection outcome. Release the shared result lease only after every interested caller has either acquired its own protected roots/lease or reached a terminal outcome. Durable unresolved publication/selection transactions retain recoverable pins until resolved; they do not require replaying the computation.

A producer holds at most one claim and never waits on an unfinished prerequisite while holding it. Preparation discovers prerequisites first. Native units wait for all exact externs before claiming. This avoids dependency lock cycles and makes bake-once meaningful across virtual homes.

Healthy, identical inputs in one physical store produce at most one successful computation for a completed identity. A crash can waste an unfinished attempt; the report distinguishes attempts, completed computations, and committed distinct results. It does not claim exactly-once execution through arbitrary process failure.

#### 7.3.1 One computation with independent callers

Consider homes A and B selecting the same admitted compiler, native recipe and inputs. Their requests join one claim. While that bake runs, A advances its project view; B does not. The completed immutable result remains valid for the captured inputs. A's head update returns `Superseded` without overwriting its newer selection. B independently admits and selects the same result successfully. A may inspect its old result while its request lease is valid or retain it through an explicit pin; there is no implicit permanent history root.

The same separation applies if A cancels or its admission policy refuses the result: B can still complete. If B's acknowledgment is lost after its selection commits, resolving B's selection transaction returns its committed handles; it does not rebake or reselect A's view. Use separate transaction identities for shared-result publication and each caller's selection, correlated by the shared work id and caller request id.

A lease protects the result through the gap between shared publication and caller selection. GC or compaction during that gap cannot remove objects that a remaining caller may still bind. Each successful caller receives its own scoped lease before the shared protection is released. Publication may optimize compatible transactions into one physical commit only if their independent outcomes and recovery identities remain observable; no all-callers-must-succeed precondition is allowed.

#### 7.4 Publication and recovery

The store note owns staging, file and directory synchronization, atomic manifest replacement, leases, and transaction outcomes. The engine never calls a convenient non-atomic file replacement as a substitute. Expensive compilation happens outside the writer lock.

| Failure | Required behavior |
| --- | --- |
| Worker dies before staging completes | Release resources/claim through OS ownership; discard only its proven-abandoned staging; retry side-effect-free compilation under the same inputs if still requested. |
| Worker returns malformed or mismatched output | Quarantine output; retire worker; compiler/toolchain fault, not a cache miss. |
| Publisher dies before commit | No partial result becomes visible. Recovery follows the store transaction state. |
| Commit succeeds but reply is lost | Resolve the shared-result or individual selection transaction id, as appropriate. Return caller-scoped handles only after its selection/admission resolves; do not rebake or relaunch a program blindly. |
| Another request advances one caller's project head | Keep the result for captured inputs under its result/request lease; report `Superseded` only for that caller's head selection. Other callers independently select it. Never overwrite the newer head or roll back the shared result. |
| Snapshot object is corrupt | Return a corruption `DbError`. A compiler-owned repair policy may quarantine and recompute from verified source, in a new explicit transaction; generic lookup does not turn corruption into absence. |
| Native unit id collides with different output | Determinism conflict as in §6; never last-writer-wins. |
| Engine crashes | Preserve committed roots and unresolved effect pins; recover desired work from captured inputs, not saved process heaps. |

#### 7.5 Cancellation

A request holds interest in shared work. Disconnect or cancellation removes that interest. If another request still needs the same bake, computation continues. With no interests, record work stops at the next record boundary; a running native job receives cancellation and a two-second shutdown grace before its process group is killed. Its incomplete staging is never selected.

Publication already in its atomic commit section is allowed to finish; cancellation then means the caller detached from an existing fact. This avoids leaving ambiguous partially committed state for a cosmetic prompt deadline.

Execution actions are different. A user program/test is an effect, not a shared compilation. It is not automatically retried, coalesced with another invocation, or resumed after lost acknowledgment. User-requested timeouts apply to the intended case/action; the scheduler does not impose the old five-second batch-compilation split deadline.

### 8. Memory, disk, and views

#### 8.1 Read-scope ownership

Workers follow `open snapshot -> begin read scope -> keyed reads -> produce -> drop borrowed views/decoded values -> end scope`. A mapped view owns or borrows the mapping for its full lifetime. Bounds and scalar access are checked; copying a full payload to simulate a borrowed view does not qualify as zero-copy.

The service's idle state contains no checked bodies, ABI maps, deserialized manifests, full key catalogs, or global `Plan`. A worker's request arena owns its decoded inputs, compiler contexts, and mapping guards. Returning a result cannot leave those values in a static cache. The existing B4 mapping/keyed adapters are a starting point, not proof that every current global cache has disappeared.

After each activation, assert zero live record borrows, zero request-owned mapped windows, zero unfinished read scopes, and zero retained decoded semantic bytes. Release allocator pages where the platform supports it. Measure post-request private/physical footprint against the worker's initialized baseline. If logical cleanup fails, terminate the worker immediately. If physical footprint remains more than 16 MiB above baseline for two completed activations, retire it instead of retaining its high-water heap. The threshold is a proposed recycling control, not a claim that 16 MiB is intrinsic or a store limit; its cost is reported in the acceptance run.

Idle compiler drivers in one home share one quarter of effective memory, using the Linux cgroup memory limit when it is below physical memory. This leaves the other three quarters for the working budget in §7.2. On a 15 GiB runner the idle limit is 3.75 GiB. The charge is the driver's post-activation physical footprint on macOS and resident plus swapped memory on Linux. An operator sharing the host with other services can lower the idle limit with `INCAN_WORKER_RETENTION_BYTES` across the home's invocations.

A home has one compiler pool for each launch identity. Its slot locks and socket names derive from the physical home and identity. A long Unix socket address uses a bounded, user-private prefix keyed by the same home. The coordinator and its settlement start in the home's resident directory with explicit configuration. They serve the admitted Bakery and service generation. The request supplies its working directory, console sinks, scratch and temporary roots, issuing Oven, and snapshot authority. The installed compiler record reader's once-initialized selection is separate from the request's snapshot authority.

The launch identity is the exact admitted compiler fingerprint, executable path, compile and record wire schemas, activation envelope version, and the following settings. Paths and values use exact Unicode.

| Launch inputs | Reason |
| --- | --- |
| Canonical `INCAN_HOME`, `INCAN_COMPILER_RECORD_ROOT`, `INCAN_COMPILER_RECORD_DIGEST`, `INCAN_COMPILER_RECORD_DIRECTORY` | Home placement supplies installed facts. `compiler_record_set.rs` selects and caches the installed compiler record set once. |
| `MACOSX_DEPLOYMENT_TARGET`, `IPHONEOS_DEPLOYMENT_TARGET`, `TVOS_DEPLOYMENT_TARGET`, `WATCHOS_DEPLOYMENT_TARGET`, `XROS_DEPLOYMENT_TARGET` | Pinned rustc reads the exact Apple deployment selection directly in `rustc_session/src/session.rs`. `rustc_target/src/spec/base/apple/mod.rs` names the variable for each target OS. |
| `PATH`, `SDKROOT`, `DEVELOPER_DIR`, `TOOLCHAINS`, and the toolchain's `RC_UUID_SALT` on macOS | Rustc finds archive and link tools and selects the SDK in `rustc_codegen_ssa/src/back/{archive,link,linker}.rs`. The toolchain fixes the Darwin linker UUID salt. |
| `RUST_TARGET_PATH`, `QNX_TARGET` | `rustc_target/src/spec/mod.rs` and `spec/base/qnx_sdp.rs` read target specifications directly. |
| `RUST_MIN_STACK`, `RAYON_NUM_THREADS`, `RAYON_RS_NUM_CPUS`, `CI` | Rustc chooses worker thread settings in `rustc_interface/src/util.rs`, `rustc_thread_pool/src/lib.rs`, and `rustc_codegen_llvm/src/llvm_util.rs`. |
| `RUSTC_FORCE_RUSTC_VERSION`, `RUSTC_OVERRIDE_VERSION_STRING` | Rustc reads these for incremental format and version selection in `rustc_span/src/def_id.rs`, `rustc_incremental/src/persist/file_format.rs`, and `rustc_ast/src/attr/version.rs`. |
| `RUSTC_LOG`, `RUSTC_CTFE_BACKTRACE`, `COLORTERM`, `TERM`, `CARGO_CRATE_NAME`, `CARGO_PKG_NAME`, `CARGO_PKG_VERSION_MAJOR`, `CARGO_PKG_VERSION_MINOR`, `CARGO_PKG_VERSION_PATCH` | Rustc reads diagnostics and Cargo context directly in `rustc_session/src/{session,utils}.rs`, `rustc_interface/src/passes.rs`, and `rustc_metadata/src/creader.rs`. |
| `RUST_BACKTRACE`, `RUSTC_ICE`, `RUSTC_BREAK_ON_ICE`, `RUSTC_GRAPHVIZ_FONT`, `RUST_DEP_GRAPH`, `RUST_DEP_GRAPH_FILTER`, `RUST_FORBID_DEP_GRAPH_EDGE`, `DUMP_OBLIGATION_FOREST_GRAPHVIZ` | Rustc's panic hook, graph diagnostics, and debug checks read process settings in `rustc_driver_impl/src/lib.rs`, `rustc_session/src/config.rs`, `rustc_incremental/src/assert_dep_graph.rs`, `rustc_middle/src/dep_graph/graph.rs`, and `rustc_data_structures/src/obligation_forest/graphviz.rs`. |
| `INCAN_ENGINE_TRACE`, `INCAN_ENGINE_RUN`, `INCAN_ENGINE_REQUEST`, `INCAN_TRACE_DIR`, `INCAN_TRACE_PARENT`, `INCAN_JEC_TRACE`, `OVEN_TRACE`, `RUST_LOG`, `INCAN_NATIVE_TIMING`, `INCAN_TRACE_PRODUCERS`, `INCAN_TRACE_RUST_FACTS`, `INCAN_TRACE_TYPECHECK_MEMORY`, `INCAN_TRACE_LOWERING`, `INCAN_TRACE_LOWERING_FOOTPRINT`, `INCAN_TRACE_GRAPH`, `INCAN_BODY_IR_FREE_BASELINE` | The resident's trace writers, labels, filters, diagnostic categories, and optional native heap sampler use one process configuration. |
| `INCAN_WORKER_RETENTION_BYTES`, `INCAN_WORKER_FOOTPRINT_BOUND`, `INCAN_WORKER_RELEASE_BOUND_MILLIS` | The worker host binds admission, recycling, and release limits before readiness. The coordinator also binds `INCAN_WORKING_MEMORY_BYTES` for its scheduler. |

Rust source preparation keeps the request's byte environment through the existing exchange. The dependency scan names the values the Rust compile session receives for `env!` and `option_env!`. The disposable Rust facet process uses the request's exact environment, so an absent value stays absent if rustc falls through the session map. Unrelated environment edits leave the native incremental session options unchanged.

A request takes a matching idle driver before starting another. An invocation's job limit controls its own requests and the compiler threads they use. A busy pool can grow while the home's memory budget permits admission. Admission and return to the idle pool reclaim the oldest available idle drivers only when their measured bytes make room. The caller slot and activation guard protect pending and running work. The pool releases its accounting lock before joining a retiring process. A blocked admission records its elapsed wait and reason in the engine report. Socket I/O, startup, budget admission, and compiler activation have separate trace spans, independent of engine service admission. Bakery records, artifacts, and native incremental state remain available to the next driver after retirement.

If the compiler/runtime cannot demonstrate safe reuse, use the same fixed worker executable as a disposable activation process until that lifecycle defect is fixed. This preserves one compilation route and correctness; it does not pass the warm-worker efficiency gate or justify claiming the intended memory result. No special cold semantic path is introduced.

Large body records may need decoding into the compiler's existing owned types. Record that copy and its necessary lifetime. The zero-copy claim applies only to mapped fields/views actually consumed without copying, not to all checking or rustc's internal arenas.

#### 8.2 Physical memory accounting

Same-inode immutable mappings can share clean pages through the OS. A copied file or a filesystem COW clone does not prove the same page-cache sharing. Report virtual mapped bytes, resident mapped bytes, private anonymous bytes, RSS/physical footprint, and proportional sharing where the platform exposes it. Never add lifetime process maxima and call that simultaneous physical memory.

Use a synchronized sample of the process tree plus per-request counters. When an OS cannot attribute shared pages precisely, report the limitation and bounds. Do not replace missing measurement with an assumed division by worker count.

#### 8.3 Retained disk growth

An unchanged build with the same selected facts and no explicit observation retention adds **zero retained objects and no new logical result manifest**. It may perform control I/O and verification. New source versions, changed read evidence, executed tests and runs, and explicitly recorded traces are new facts; their costs must not be hidden as ordinary unchanged-build growth.

Default traces and request queues use bounded transient arenas/spools under the substrate's request staging. They are discarded after delivery. This is not a second persistent store. Recording a trace or run observation is an explicit root-producing action. An ordinary successful reuse does not append a timestamped receipt just to say it was reused.

Compaction uses the storage design's deterministic record ordering and profile: equal retained logical contents produce a byte-identical compacted base. Different telemetry histories or retained observations are different input sets, not determinism failures. Physical compaction does not change semantic or native identities.

Collection starts from explicit home/project/toolchain/package/result/evidence roots and live scoped leases. There is no age-based or capacity-based deletion. Dropping a test fork removes its root; it does not immediately unlink bytes that another view or running process still needs. Current project results remain roots; old results survive only if reachable from an explicit history/evidence/pin policy. That policy is visible, not an unbounded hidden list of every prior build.

#### 8.4 `target/` and test scratch

`target/` is an output view, not the compilation cache's authority. It carries handles/manifests and requested materializations. Prefer direct canonical paths for immutable linker inputs and executable payloads when the native loader layout permits. Where stable names or writable outputs are required, create a COW clone; where unsupported, make an explicit copy and count the copied bytes. Never expose a writable hardlink to a canonical artifact.

Removing `target/` does not invalidate an otherwise admitted native unit. Recreating it materializes the same selected artifact. A relocated path is normalized only if the compiler says that path is unobserved; debug, `argv[0]`, resource lookup, and loader-relative paths retain their actual behavior.

A test scratch directory contains mutable fixtures and view descriptors, not a duplicate std/Loaf store. Tests that intentionally mutate toolchain/store state receive an isolated virtual view and controlled writable projections. Tests of physical corruption or store initialization use separate physical stores deliberately; they cannot share the object under destructive test.

### 9. Run, test, and effect evidence

#### 9.1 Launching a program

`build` and `run` ask for the same program unit. `run` then requests an execution ticket with exact binary/loader roots, arguments, cwd, environment policy, and input snapshot. The CLI launches the native program directly; no generated launcher or new executable format is introduced. The ticket pins the needed payload/loader closure for the entire execution, including libraries loaded after startup.

Before launch, persist a small recoverable execution pin. The launcher records the child identity/process birth evidence and process group, then waits and releases the pin only after observing termination. The pin is deliberately more conservative than a read lease owned solely by the CLI: if the CLI is killed while its child survives, the child must not lose future lazy-loaded files to GC. An ambiguous launch window keeps its pin until recovery proves the child is gone or an explicit operator action resolves it. A PID alone is not proof because it can be reused.

This gives at-most-one automatic launch attempt, not exactly-once external effects. On disconnect the engine can cancel a known child group; if its state is uncertain, it reports unknown and retains the pin rather than retrying. Normal completion removes transient launch metadata; recording execution history is opt-in. These transient durable pins are necessary effect-lifetime bookkeeping, not a new semantic build manifest on every run.

Use the canonical assessed executable inode on repeat runs where observable behavior permits. Do not overwrite that inode with different bytes to evade platform assessment. Do not disable security policy, strip provenance attributes, or assume a fixed host `dlopen` avoids assessment: the local first-launch experiment measured a fresh dylib paying it too. A legitimately new executable can still pay the OS cost; the engine measures it separately from compilation.

#### 9.2 Test compilation and execution

Test discovery produces typed case records with stable case ids, entry handles, fixture roots, expected behavior, execution envelope, and batching eligibility. Compile together only cases sharing target/domain/toolchain, native features/profile, compatible initialization, and namespace/entry semantics. Existing compiler eligibility and refusal rules remain authoritative; the engine must not approve batching by a superficial text scan.

A batch harness has a deterministic ordered entry map and native identity. Additions change its membership and therefore its identity. Each case launches a **fresh process** of that shared binary with its selected entry and its own scratch/cwd/env/timeout. Static state, crashes, panic hooks, and output remain isolated per case. Cases observing incompatible process/entry behavior stay separate; negative compilation tests retain their own diagnostic contexts.

Partition descriptors are reusable planning facts, not cached results. Their key includes compiler eligibility profile and exact fixture/entry projections. A deterministic incompatibility splits the group at the named boundary; a compiler crash, resource error, or transport failure is not treated as proof of semantic incompatibility. There is no automatic five-second compile timeout that repeatedly bisects valid groups.

The minimum executable count is the number of distinct compatible native harness/program identities, not the number of source files or cases. Fresh processes of an already assessed binary are expected to be cheap relative to fresh binaries, but actual platform timing remains measured.

#### 9.3 Test facts and replay

Separate three records:

| Record | Meaning |
| --- | --- |
| `TestDefinition` | Immutable case/fixture/expected-result/runner-policy identity |
| `TestObservation` | A particular execution attempt: exact binary, input envelope, stdout/stderr digests, exit/signal, duration, environment evidence, outcome |
| `TestEvidence` | An observation qualified for a stated reuse policy, with complete controlled-input and tool/runner identities |

Replay is allowed only for explicitly replayable cases whose relevant inputs and effects are controlled: exact code, fixture, case, runner, target, toolchain, selected environment, clock/randomness policy, and external interaction policy. An undeclared network, ambient clock, uncontrolled filesystem, or unknown environment dependency makes the case non-replayable. Saving a digest of unobserved inputs does not prove control.

The default `test` and the acceptance census execute afresh. An explicit evidence-replay mode returns `REPLAYED`, never `PASS (executed)`, and names the original observation. A user can inspect historical outcomes without treating them as current validation. Compiler deterministic refusals may be reused as semantic results with their full read witnesses, but acceptance exercises the requested fresh compiler path when measuring it.

Actual executions create new observations. If retention is not requested, stream them to the caller and discard the transient view after completion. A retained evidence root deliberately keeps its supporting snapshot and artifacts reachable; the report shows that storage cost.

### 10. LSP, MCP, graph, and contract readers

All consumers use the same snapshot/read contract. The LSP creates an overlay view for unsaved buffers, asks for bounded semantic products, and discards responses whose document versions no longer match. Completion depends on namespace/candidate-set witnesses; diagnostics depend on checked-body and coordinate projections. It keeps handles, not an independent decoded compiler world.

MCP and graph requests must specify scope, projection, ordering, maximum rows, and maximum bytes. Default pages are at most 256 records and 1 MiB, whichever is reached first; a single oversized record requires an explicit field/payload request. These are response budgets, not limits on database contents. Relationship traversal follows paged adjacency with an explicit direction/depth/work budget and a continuation cursor. No separate graph language or whole-graph JSON export is required for this engine.

The contract runner consumes typed pages for the precise assertions it needs. A bounded streaming compatibility renderer can still produce the existing public JSON contract where required; the runner must not parse a 64 MB whole-tree answer to answer a single-unit question. Fixtures expecting an existing complete export keep that explicit request and are measured as such, not silently weakened.

Read-only queries do not materialize native artifacts or trigger arbitrary compilation. A reader explicitly requests semantic work when a required record is not yet produced. `Absent`, `NotProduced`, `ExpiredSnapshot`, and corruption remain different outcomes. A reader can hold only a snapshot handle between queries and still preserve its promised future reads through the scoped lease.

Operational trace queries belong to Oven inspection; semantic codegraph queries remain Incan/compiler products. Graph pages and traversals use RFC 166's `GraphRead` protocol over the stored relationships, with snapshot-bound cursors and `Complete`, `Limited`, `Cancelled` or `Failed` outcomes. Query libraries can read the same typed relations through optional adapters (RFC 165), never through a second copy. The bootstrap engine does not pull in a relational planner, Substrait, Protobuf, or DataFusion to inspect its own records.

### 11. Built-in profiling and direct efficiency proofs

#### 11.1 Trace schema and transport

Every logical operation emits structured spans/counters from the start: capture, source read/hash/parse, namespace lookup, record read/batch/decode, preparation, checking, Body IR, plan-function lowering, native codegen/link, admission, claim/recheck/wait, mapping, publication, materialization, launch, query, cancellation, and cleanup.

`EngineSpan` includes run/request/work ids, parent span, producer/operation, key or digest, input snapshot, monotonic start/end, process/thread, CPU time where available, outcome, and byte/record counters. `ResourceSample` records synchronized process-tree observations and phase boundaries. `ReadWitness` is semantic evidence, not a substitute for timing. Sensitive environment values and source contents are not copied into traces; their permitted identities and redacted locators suffice.

Per-scalar field loads use counters inside the enclosing record-read span; they do not allocate an event object per byte or field. Batched reads have a batch span plus keyed read evidence. Every completed logical operation is attributable; events are not silently sampled away. A bounded producer buffer drains to a transient paged trace view and applies back-pressure if necessary. This overhead is itself timed.

Clock durations are monotonic within one run. Cross-process traces share the host monotonic clock contract, and elapsed durations are not reconstructed from wall-clock timestamps. No trace ever enters compared program stdout/stderr. Enabling observation must not change fixture success or diagnostic text.

Default trace retention is request-scoped. Explicit `--record-engine-run` retains a `RunObservation` root. Operational surfaces are `oven inspect run <id>`, `oven inspect run <id> --spans ... --limit ...`, and `oven inspect run <id> --proofs`. A command's `--engine-report` prints the proof summary on a dedicated requested report destination, never implicitly appending it to the program console. Existing `OVEN_TRACE` can export a compatibility stream from these records. These are proposed extensions to Oven's inspection surface, not shipped command claims.

#### 11.2 Proof rows

The run report prints `proved`, `failed`, or `unmeasured` for each property, with counts and evidence handles. Empty counters are not proof.

| Property | Required evidence |
| --- | --- |
| Computed once | By completed computation key: attempts, actual producer calls, commits, hits, and crash retries; healthy duplicate successful producers = 0 |
| Stored once | Unique full canonical identities versus retained copies/bytes; transport duplicates and writable views reported separately |
| Selected work only | Requested roots, prepared/visited/evaluated record counts, dirty closure, and reasons for every native unit |
| Early cutoff | Changed input/read sets, equal-value stops, consumers not evaluated, and a cold recomputation baseline |
| No whole-closure reads | Bytes and records read per family/package, unrelated selected-but-unused Loaf reads, maximum decoded/mapped live set |
| Nothing semantic held idle | Zero owned semantic records/borrows/mappings after release plus measured private footprint and worker retirements |
| Shared physical pages | Same canonical file identities plus supported synchronized sharing measurements; not sums of RSS |
| No-change disk growth | Before/after object and binding roots and retained byte counts, with observations/effect pins separately classified |
| Cheap virtual forks | Root/page deltas, no copied payloads at fork, independence after divergent updates |
| Parallel efficiency | Runnable backlog, CPU-token utilization, claim/memory/CPU/publication waits, critical path versus wall time |
| Native reuse correctness | Tracked-input coverage and edited-vs-cold result comparisons; CGUs actually regenerated, not merely engine plan hits |
| Console integrity | Byte-for-byte outputs with profiling off/on and correlated protocol replies |

Example output shape, with no invented measurement:

```text
Engine run <id>  source <digest>  view <revision>
Semantic evaluation: <actual> / <dirty-required>; duplicate producers <count>
Native units: <hit> reused, <baked> baked, <waited> joined
Read/decode/map: <bytes> / <bytes> / <peak-live-bytes>
Idle retained semantic records: <count>; private-footprint delta: <bytes>
Retained build-store delta: <bytes>; observation delta: <bytes>
Proofs: <proved> proved, <failed> failed, <unmeasured> unmeasured
```

A structured query API filters spans by operation/key/parent, follows read evidence, and pages critical-path and reuse reasons. It uses indexed record families in the platform store, not a new analytics database. Full trace retention is an explicit new fact and can be collected by dropping its root.

#### 11.3 Cost model and targets

For a request, account for:

```text
T = capture + selection + prepare + indexed_reads + necessary_compute
  + claim/resource_wait + native_work + publication + materialization
  + launch_assessment + program_time + observation_overhead
```

Warm record reads should be dominated by already resident index/frame pages and typed access, not milliseconds of RPC setup per record. The earlier 6-16 ms figure is an unverified activation-level envelope, not a record-read budget. Opening ten thousand records must not incur ten thousand service handshakes.

The 2026-10-29 baseline figures are diagnostic anchors, not a current-head baseline: approximately 35 ms loading std facts, about 80 ms traced lowering in that setup, tiny-process peaks around 250 MB, and first-executable launches around 145-203 ms. The first-launch experiment also found a fresh clang program median near 140 ms and a much cheaper repeat launch. Those are local observations, not universal platform constants.

The new engine must remove unnecessary work by counts first: hello loads only its requested runtime/semantic records, an unchanged build invokes no semantic producer/native compiler, and a private-body edit evaluates only its affected semantic closure. It must then beat or match the pinned integration tree under §13. The brief's 3 ms hello lowering and the historical 11-15 ms retained-owner unchanged path are useful comparison targets; missing them requires a measured cause, not an invented success threshold.

### 12. Migration and ownership boundaries

Migration used a single development selector, `INCAN_ENGINE=legacy|records`, inherited by child tools and recorded in the run. It chose the complete invocation before work started and kept existing command arguments and CI scripts intact. The selector was temporary, not a second permanent backend product: 0.6.0-dev.10 removed it with the first engine.

In records mode, unsupported capability or a store/compiler defect is an explicit failure. It never falls through to legacy. Existing valid fixtures remain frozen. A failure is fixed or blocks promotion; it is not removed from the census or hidden by routing that case through the old engine.

During coexistence, legacy stores/ledgers remain legacy authority only for legacy runs. Records mode imports verified source/Loaf capabilities through normal admission, not by trusting old stamp files. Use separate virtual views and explicit physical-store isolation when measuring cold behavior. No in-place format upgrade of Path A's active store is required.

| Existing area | Replacement boundary |
| --- | --- |
| `main.incn` command parsing/selection | Preserve public behavior; call one engine request API |
| `owner_client`, `owner_endpoint`, `owner_service`, `owner_state` | Short endpoint/startup concepts retained; per-project held `UnitDescription`, ledger, and closure state removed after acceptance |
| `compiler_worker.incn` / driver worker loop | Bounded correlated record protocol and request-lifetime workers; retain proven endpoint/console fixes |
| `unit*.incn` / `rust_units.incn` | Keep project/provider semantics; replace whole-descriptor freshness/compilation orchestration with typed selection/native descriptor records |
| Per-project observations/stamps | Immutable evaluation/read evidence and result bindings in the shared store |
| `bakery.incn` / the `segment_*` compatibility adapters | The engine calls `incan_platform.store`; additions to the substrate go through the platform API, while admission and collection policy remain in Oven |
| `jec.incn` / timing sinks | Adapter over built-in structured observation, not a competing logger |
| `testing.incn` / contract batch runner | Typed case/harness requests and one resource scheduler; unchanged expected semantics |
| Driver `frontend.rs` / `adapter.rs` | Retain language/native authority; expose record-scoped inputs and audited native query tracking |

Do not delete the old engine while any acceptance row still needs it as the baseline. Once approved as default, run the full census again with the default selector, then remove obsolete owner caches, stamp-ledger authority, whole-closure request transport, implicit cold fallback, and duplicate scheduler paths. Preserve verification tools and compatibility output adapters still required by public contracts. A separate cleanup commit identifies every deleted authority and its replacement.

### 13. Acceptance and head-to-head comparison

#### 13.1 Freeze the experiment

Before measuring, record the integration SHA, candidate SHA, compiler/toolchain/SDK and bundle digests, census manifest and PASS baseline digest, exact selected fixtures, source edit scripts, jobs/memory settings, target/profile/features, OS/hardware, group hints, tracing mode, and input-store roots. The integration snapshot inspected for this note is `69efea3e0f803667cd1431a9e49be051e38a9bd7`; it is not a substitute for pinning the actual comparison tree when the candidate is ready.

Run both engines against the same language-core revision and admitted toolchain/Loaf contents. The current engine may improve during development; final acceptance compares against the then-agreed pinned integration tree, not a deliberately slower old baseline. Never attribute a language-core fix or different fixture census to the engine.

Define four states separately:

| State | Definition |
| --- | --- |
| Empty store | No admitted build facts; import/toolchain acquisition costs stated separately |
| Prefilled cold engine | Same admitted bundle roots, no project results, service/workers stopped; OS page-cache state explicitly stated |
| Warm unchanged | Same captured inputs/results, admitted service generation; no timed-result replay |
| Warm edit | One specified source/configuration mutation, with prior roots pinned for comparison |

Do not call a fresh virtual fork a cold store: its backing objects may already be warm and computed. Do not claim a cold OS cache merely because the process was restarted.

Use at least five alternating paired full-census runs per compared state and at least twenty edit-loop samples after separately reported setup. Keep both two-job CI and machine-capacity runs. Report raw samples, medians, p95 where sample count supports it, and dispersion. Rerun noisy comparisons on a quiet host; do not average away an unrelated competing build. Sampling profiles and resource measurements must not alter expected stdout/stderr.

#### 13.2 Semantic and durability gates

These are mandatory, not performance tradeoffs:

1. **Zero lost PASS** against the exact frozen integration PASS set; no new FAIL/PEND, disabled case, weakened assertion, or automatic legacy fallback. Existing baseline exceptions are named and unchanged.
2. Exact diagnostics, codegraph assertions, formatting, runtime output, exit/signal behavior, and test isolation remain correct, including profiling enabled.
3. Body, signature, layout, default, namespace insertion/deletion, absent import, candidate-set change, feature, toolchain, and Loaf-version edits match a fresh cold recomputation baseline.
4. One-record edit proves unchanged sibling checks/Body IR/plan functions are reused; changed read sets with equal values update witnesses without inappropriate propagation.
5. Concurrent identical requests in two virtual homes produce one successful result computation and, for deterministic input, one payload, with caller-specific admission/selection intact. Advance or cancel A while B remains interested: A is superseded/cancelled and B completes from the same computation. Force GC between shared publication and B's selection, and lose B's selection acknowledgment: leases preserve the result and transaction resolution recovers B without a rebake.
6. Crash injection at every staging/publication/ack boundary yields old-complete or new-complete snapshots, never partial visibility; retries do not replay program effects.
7. Fork/drop/GC/compaction preserve leased readers and running loader closures; corruption is not misreported as absence.
8. Repeat sealed-set import is a no-op and overlapping Loaves deduplicate. Incomplete capabilities and corrupt outputs fail closed. Inject two valid unequal payloads for one unit: both are retained, the identity becomes machine-local/non-exportable, existing receipts retain their exact payload, ambiguous unit-only reuse is refused, and dependents never silently switch external payload variants.
9. Cancellation of one shared interest does not kill another; cancellation of an unshared effect is reported accurately, including ambiguous launch recovery.
10. Edited incremental native results agree with non-incremental cold outputs/behavior and show complete tracked-input coverage before native incremental is enabled.

#### 13.3 Efficiency gates

Every efficiency-ledger row needs necessity, equivalent-work rate, CPU utilization, and top-self-time evidence. A low total wall time does not excuse repeated work hidden behind parallelism.

| Scenario | Required structural result | Comparative result |
| --- | --- | --- |
| Hello cold, prefilled | No full std/ABI/runtime join; selected records and native units only | Lower activation/read/lowering cost than pinned integration; native/OS-launch floor reported separately |
| Unchanged build | Zero value evaluations and native bakes; no retained build-store growth | Median and tail no worse than integration within measured noise |
| One private-body edit | One affected body check/Body IR/plan evaluation, plus justified compiler dependencies | Improved affected-stage time; native regeneration matches tracked dependency evidence |
| Signature/layout/default edit | Exact affected closure, no stale absent/member witnesses | No unexplained whole-workspace recomputation |
| Two sharing homes | One physical result, one successful healthy bake per identity | Claim waits replace duplicate compilation; no duplicate retained closure memory |
| 1x/2x/4x unrelated admitted packages | Constant demanded-record set and no decoded unrelated closure | No growth proportional to unrelated package contents in warm query/hello work |
| 1x/2x/4x demanded records | Indexed/paged work scales with demanded records/bytes | Explain index/log factors and any superlinear compiler pass; do not call it constant-time |
| Contract graph/LSP | Bounded unit/field pages | No 64 MB whole-tree answer for a bounded question; no whole-tree runner parse |
| Cold/warm census and CI phases | No compiler Loaf rebaked under the same identity; no timer-induced batch explosion | Each phase no worse outside paired noise; total improves |
| Idle workers and forked views | Zero retained semantic heap/mappings, cheap COW roots | Measured post-request footprint/page sharing and copied bytes meet the stated ownership model |
| Instrumented versus uninstrumented | Identical outcomes, complete correlated evidence | Aim for <=5% default observation overhead; above that blocks efficiency acceptance until explained and approved |

The 5% observation figure and recycling/scheduling defaults are engineering budgets, not measured results. The acceptance report must show whether they hold. Store content itself has no imposed size cap.

#### 13.4 Replacement condition

The new engine becomes default only when all semantic/durability gates pass, every mandatory efficiency proof is measured rather than assumed, no comparison row shows an unexplained regression, and the maintainer approves the report. A compiler-native limitation can block an efficiency stage; it cannot be hidden by changing the test or labeling untracked incremental reuse safe. Any deliberate scope reduction or unachievable gate requires an explicit design amendment before promotion.

### 15. Language/platform prerequisites and bootstrap native work

The engine cannot be implemented faithfully by assuming every needed primitive already exists. Verify each prerequisite against the selected development toolchain; source definitions or a type check alone are not native runtime proof.

| Capability | Required contract | Ownership and handling |
| --- | --- | --- |
| Mapped byte views | Lifetime-safe borrowed/owner-anchored slices, bounds/scalar reads, no full copy | Generic `std.fs`/system Loaf work and substrate S2; the prior preparation work is not claimed fully qualified here |
| Durable publication/locking | File and directory durability, atomic manifest replacement, stable process lock identities | Existing std/substrate contract, qualified per platform; no engine-specific replacement helper |
| Scoped virtual views/leases | COW roots, optimistic view publication, view-scoped reachability, future lazy-read protection | Platform store substrate capability (RFC 165); not compiler-aware storage code |
| Typed IPC/process control | Bounded transport, peer identity, cancellation, process groups/birth evidence, exact byte streams | Incan plus existing `rust::` standard/native APIs; any missing language binding is tracked before a workaround |
| Resource/observer probes | CPU limits, effective memory, process footprint, reliable invalidation of observer coverage | Narrow platform probes through existing APIs; unavailable measurements are marked unavailable |
| Compiler record service | Existing checker/Body IR operations exposed at record boundaries, explicit readers/witnesses/preparation | Language-core owners; semantics unchanged, no Oven-side checker |
| Native input tracking | Every injected rustc query answer has a tracked fingerprint and complete dependencies | Pinned native driver adapter; correctness gate for incremental |
| Deterministic schemas/hashes | Canonical typed encoding, full identity checks, bounded decoding | Incan-authored store/engine models using existing standard hashing/encoding |

New engine policy, planning, selection, dependency capture, scheduling, admission orchestration, tests, trace/report logic, and reader APIs are Incan. Generated Rust from Incan is an output, not a hand-authored implementation layer.

The following authored-Rust allowances apply only to the current bootstrap implementation. They are not permanent ownership of a compiler layer by Rust, nor a requirement that Incan 1.0 keep hand-authored Rust. Each adaptation must name its tracked language/interop limitation and the contract that allows its eventual removal. Existing Rust libraries should be consumed through Incan interop wherever it can express that contract. The engine's own policy remains Incan throughout.

The permitted bootstrap adaptations are:

1. **Existing Rust language-core/FFI adapter:** expose the current checker/native compiler objects through safe record-scoped handles/read callbacks where their Rust ownership cannot cross the Incan boundary directly. This is an adapter to existing semantics, not new semantic rules or engine logic. Any missing Incan expressiveness needed for this boundary must be reduced and tracked before introducing a workaround.
2. **Pinned rustc query/AST/MIR adapter:** connect record handles to the existing native route, establish tracked synthetic inputs, retain correct compiler lifetimes, and expose native counters. These use pinned rustc-private types and remain behind the compiler-owned interface, with no scheduler/store policy there. Their current Rust implementation may be replaced by Incan using the qualified low-level authoring surface; native lifetime and query-tracking obligations do not change.
3. **Existing executable bootstrap/linkage:** the minimum entry that calls the Incan-authored record-worker host. Protocol decoding and worker lifecycle policy remain Incan. Retain a tracked replacement boundary for any authored-Rust entry still required; once Incan can express it, the engine must not depend on its former implementation language.

A fourth bespoke Rust service, SQLite side database, generated Cargo project, Python orchestration layer, or untracked compiler workaround is outside this architecture. If a native adaptation cannot be justified by one of these boundaries, stop and record the limitation for review.
