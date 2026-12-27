# Platform

`incan_platform` is the OS-facing layer below `std`. It is the one home of the OS primitives that the build engine, the compiler's worker host and `std` share: the store substrate, memory mapping, durable I/O, IPC with peer identity, process control, resource probes and tracing. `std` wraps the platform for users, and the engine builds on it directly.

**Versioning:** Release-train cadence; the toolchain bundle pins the generation its tools were built with.

| Module | Holds |
| --- | --- |
| `names` | Managed names for immutable files and folders, target proofs, and repair of a relative folder name in a moved home. |
| `store` | Versioned segment and manifest codecs, immutable payloads, snapshot/transaction publication, claims, leases, collection and repair. Store paths and I/O stay private to the substrate; owners supply policy and observation adapters. |
| `trace` | Versioned engine spans, monotonic clocks, aggregate counters and bounded file channels. |
| `ipc` | Bounded, length-framed transport over local (Unix-domain) sockets, with every frame length checked before its buffer is allocated; per-direction data credits; OS peer identity, the peer's owner compared with the owner of a file; listeners, liveness probes, fresh session identities, and a connection's descriptor lent to native code that only observes it. |
| `capacity` | Filesystem capacity through `available_bytes(path: str) -> Result[int, str]`: the bytes an unprivileged writer can still allocate on the filesystem holding a path, in its fundamental block size. |
| `durability` | Ordinary filesystem synchronization through `sync_ordered(path: str) -> Result[None, str]`, for a regular file or directory. Publishers flush the ordered graph before selecting it and the selection before acknowledging it; ordinary synchronization alone is not a drive-cache flush. |
| `probes` | Current and lifetime process footprint readings plus the current user's process table and parent identities. On macOS, footprint is the kernel's memory-pressure charge; Linux retains the worker's resident-memory approximation until its separate parity work. |
| `heap` | `release_free_heap() -> None` asks the system allocator to return its free heap pages and leaves live allocations untouched. On macOS it asks every malloc zone for pressure relief, which a zone may answer by returning nothing; on Linux with glibc it trims the heap. When to release is the caller's policy. |

## Contract

- **It is not compiler work.** The platform never imports compiler or language-kernel Loaves, and imports no standard package except `std.primitives`. That package is the shared leaf and depends on no other standard package; higher-level standard modules wrap the platform or the primitives.
- **It wraps; it never reimplements.** Each primitive reaches its OS or Rust facility thinly, through interop (`rust::std`). Low level means precise and minimal, not homegrown.
- **It carries no protocol content.** IPC carries bytes and peer identity only. Encoding a payload and knowing a message family belong to the protocol that sends it, so the owner and engine protocols live with Oven, and the compiler worker's side of `incan.compiler-worker/1` lives with its host, `incan_worker_host`.
- **It bounds requests, not stores.** A bound applies to one frame or one read, never to what a connection or store holds over its lifetime.

A consumer declares a path dependency and imports a module by name:

```toml
[dependencies]
incan_platform = { path = "../../loaves/platform" }
```

```incan
from pub::incan_platform.ipc import Connection, dial, listen
```

## Children that end with their starter

A started child, alone or in a process group, outlives a starter that is ended from outside. Where it must not, start it on Windows with `ProcessGroup::spawn` of the native facet and call `end_with_owner` on the group: every process of the group then ends when the group is dropped or its owner ends, however it ends, and whether or not an interrupt reached the child. Keep the group until the child has been waited for. Linux and macOS have no such group.

`children.run_program(command, wait)` starts the program a run waits for and returns its complete host exit status. The interrupt that ends its launcher ends that program on every host. On macOS and Linux this is a plain unmasked start in the inherited foreground group; a launcher ended by force leaves the program running. On Windows it retains an owner-bound job through wait, so an interrupt that misses a child still joining the console, or a launcher ended by force, also ends the program. With `wait=false`, Unix replaces the launcher; Windows always waits.

## Store substrate

`incan_platform.store` owns the storage mechanism: canonical segment and manifest bytes, mapped reads, immutable payload files, snapshot and transaction state, claim and lease publication, collection primitives and repair. New unmanaged stores use `incan.segment-store/4`. Managed stores use `incan.segment-store/5`. A managed store pairs its typed Crumb manifest with a durable reference graph. Each view's history summary addresses an independent revision index. Exact reader registrations group by immutable backing so an unchanged view keeps the same physical reference across manifest generations. An unmanaged store without history writes `incan.segment-manifest/3`. The reader also opens legacy line-oriented managed manifests and positional release records.

The platform does not decide which records to build, retain or collect. Oven keeps build orchestration, typed bakery families, sealed-set JSON policy, scheduling and observation destination selection. Oven's single `store_path_conversion.incn` adapter converts application-facing `std.fs.Path` values to the store-private path type and otherwise delegates to this Loaf. The store reports publication work only through `WorkObserver`, so the platform never imports or calls Oven.

## Observations

`trace` owns the `incan.engine.trace/1` JSONL schema, monotonic operation clocks, aggregated byte/record/call counters and retained file channels. `begin(false)` returns before touching clock state; `record("", span)` returns before encoding. A record has at most 65,536 UTF-8 bytes, and a text field at most 4,096. Invalid durations, counters and failed channels return `TraceError`; no diagnostic is written to a program stream. JSON string escaping delegates to the existing native `serde_json` serializer, including control characters. Consumers own retention and correlation identities; traces do not grant build or cache authority.

`open_writer(path)` returns a typed `Writer` with a 65,536-byte native `BufWriter` and a separate fixed encoding slice of the same size. `Writer.record(span)` validates the span and serializes it through native serde into that slice; overflow refuses the record without writing a prefix. `Writer.append(text)` rejects oversized text before buffering it. Writes that fill the output buffer synchronously drain to the OS, providing back-pressure. `Writer.flush()` drains that channel. Copies share the writer, encoding storage and locks. The `record` and `append` convenience functions retain at most eight named channels per process, opening each once; `flush()` drains every retained channel and reports any failure after attempting them all. These are bounds on producer resources, never on file size. Callers must flush before normal process return, explicit exit, or process replacement; abrupt termination can leave the last buffer unwritten. Oven flushes at all three lifecycle boundaries. An explicitly owned writer also has the native buffer's best-effort drop behavior, but that is not a substitute for checking `flush()`.

`Emitter.open(path, producer, run, request)` retains the channel and validates its invariant text fields once. `Emitter.emit(clock, operation, key, bytes)` takes a fixed `Operation` enum, checks dynamic bounds and timing, and serializes the wire record directly without an intermediate public span or JSON value. It emits one completed call with `calls=1`; byte counts describe the logical input once. The general `Writer.record` API still validates caller-built spans. The emitter uses the calling thread identity for each event and participates in the same process-wide flush boundary.

A span carries run/request/work identities, its parent, producer and operation, a key or redacted locator, input snapshot, monotonic start/end nanoseconds, process and thread, outcome, optional CPU time, and byte/record/call counters. CPU time is null when unavailable. Span identities are scoped to a process and its lifetime; callers must supply the run identity when combining process trees.

Trace records label their clock `host-monotonic-raw`: nanoseconds on the host's raw monotonic clock, shared by processes on the same boot. macOS uses `mach_absolute_time` and its timebase conversion; Linux uses `clock_gettime(CLOCK_MONOTONIC_RAW)`. Both exclude suspend time and wall-clock adjustments. The safe `rust::incan_platform_clock::raw_uptime_ns() -> Result[u64, Error]` binding lives in this Loaf's `rust/` facet. RFC 005 permits Incan to call the safe signature. The [native facet](rust/src/lib.rs) also owns the operating-system boundaries for process inspection, sockets, and file durability. Tracing, lifecycle policy, and encoding remain Incan. Unsupported targets, failed clock reads and values outside the schema's signed nanosecond range refuse observations rather than substituting another clock. Raw nanoseconds compare only within one host boot, never across hosts or reboots. Request-scoped paged trace retention remains a tracked boundary of #2481 and DD-0013 §11.1; no wall timestamp reconstructs an elapsed duration.

Oven enables the canonical file channel with `INCAN_ENGINE_TRACE=<existing directory>`, writing `engine-oven-<pid>.jsonl`. `INCAN_ENGINE_RUN` and `INCAN_ENGINE_REQUEST` provide caller correlation across processes; absent overrides, the run is scoped to a process's clock lifetime and the request to the invocation process. Each span separately names its process lifetime in `clock_id`, which scopes span identities rather than changing the shared timestamp epoch. A wall-clock reading distinguishes process lifetimes only; it never enters durations. The compiler worker host writes `engine-worker-<pid>.jsonl` through the same platform emitter and flushes its activation before replying, so the engine request encloses its worker interval. `INCAN_JEC_TRACE` retains its existing `oven-<pid>.jsonl` export and `OVEN_TRACE` retains its text export (including the explicitly requested `-` stderr destination). These are format adapters over the platform observations and file writer. A relayed owner text line is not recorded twice as canonical work.

Oven retains separate file-read, JSON-decode, parse and hash spans: the phases measure different work even when their input locator is the same. Repeated reads remain visible because the underlying work actually repeats. Fixed operation names are checked at call sites rather than accepted as arbitrary text; reducing the emitter cost preserves those timing facts.

When canonical and JEC exports are requested together, Oven completes the operation once and projects that same span into both formats, preserving identical end timestamps and byte counts. The canonical-only configuration uses the retained fixed-key emitter.

`trace.WorkObserver` carries optional start and finish function pointers supplied together by the caller. Its empty default touches no clock or sink. The caller owns destination selection, compatibility exports and flushing, and configures the observer before store work begins. The store reports its six publication operations through this observer without importing Oven. Oven supplies its existing JEC adapter at process entry, preserving both canonical and legacy work channels.

## Process starts and directory moves

`children.spawn_detached(command: BorrowedMut[Command], errors: Option[str]) -> Result[Child, Error]` starts a service with null input and output and apart from the starter's console interrupts. The returned child is retained or waited on by its caller. On Unix the service leads its own session and process group, without a controlling terminal, and starts with an empty signal mask. On Windows it has no console connection to its starter, survives Ctrl+C, Ctrl+Break and console close, and remains in any enclosing job; a job that ends its members still ends the service. `errors` optionally names a private initial error file on Windows; Unix ignores it.

`directory_moves.rename_directory(staged: str, destination: str) -> Result[None, str]` renames a complete directory. On Windows a held file in the source folder is waited for through `held_files::when_free`, with its existing two-second bound; exhaustion reports that a program holds a file and names both folders. Permanent permission errors and other failures are returned. Unix performs one rename without a clock read or wait. The operation does not replace a nonempty destination folder or change any file contents.

## Managed names

Consumers import these functions from `incan_platform.names`. Every path is a Unicode `str`; errors are `str` values naming the operation, path and underlying I/O failure. There are no host arguments. A file name and a directory tree are removed through the shared primitives, which never clear the read-only attribute of a sealed file to remove one of its names.

| Signature | Contract |
| --- | --- |
| `immutable_file_name(target: str, name: str) -> Result[None, str]` | Give a sealed regular file a new name. The publisher keeps the source read-only and named for every consumer's lifetime. Relative target text is measured from the name's parent. Unix creates a symbolic link with that exact text. Windows first checks the held source is read-only and creates a hard link; only a cross-volume failure or the file's name limit selects an independently verified read-only copy. Existing names and other errors are refused. |
| `folder_name(target: str, name: str, published_parent: str = "") -> Result[None, str]` | Give an existing folder a new name: a symbolic link with the supplied text on Unix, a junction on Windows. The name must be absent. A relative target is measured from the name's parent, or from `published_parent` when nonempty for a name staged before publication. Windows retains that text in the sibling `.<name>.incan-folder` record; Unix creates no extra entry. |
| `name_leads_to(name: str, target: str) -> Result[bool, str]` | Prove a managed name reaches the selected object. Symbolic links and junctions are compared by their resolved targets. Windows regular files are compared by identity while both handles stay open; an independent read-only copy must have equal checked content. Missing names or targets return `false`; access and other I/O errors are returned. This does not authenticate a payload: its publisher still verifies the selected payload. |
| `folder_name_target(name: str, home: str) -> Result[str, str]` | Resolve a folder in the ordinary path spelling. On Windows only, a dangling managed junction with saved relative text is recreated once when that text reaches an existing folder inside the home's current physical root. The name's parent must also be inside that home. Other broken folders are errors naming the folder. Unix follows its existing relative link. |
| `retire_folder(name: str) -> Result[bool, str]` | Remove an unselected physical folder, returning `true` when absent. On Windows a held member leaves the remainder under the same name and returns `false`; a later switch retries it. The recognized held errors match running-program replacement (5, 32, 1224), including access denial that Windows does not distinguish from a held program. Other errors are returned. |
| `remove_file_name(name: str) -> Result[None, str]` | Remove a managed file name without clearing its shared payload's read-only attribute. Unix unlinks the name. Windows requests POSIX deletion with the read-only-attribute override; unsupported hosts or volumes refuse that request. Folder links use the primitives' junction-aware removal. |

A file-name proof reads copies with two fixed 64 KiB buffers and rejects a content observation whose file status changed. Identity proofs keep both files open until the comparison ends. A folder's saved relative text is a locator, not evidence that the folder's contents are trusted. These operations do not freeze writable executable views or choose an active toolchain layout.
