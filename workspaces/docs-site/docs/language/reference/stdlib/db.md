# std.db

`std.db` exposes typed families, records, snapshots and publication scopes for embedded stores.

## Database handles

| Signature | Contract |
| --- | --- |
| `open(path: Path) -> Database` | Describe a disk database at a `std.fs.Path`. |
| `memory(max_write_bytes: Option[int] = None) -> Database` | Describe an isolated memory placement. An optional nonnegative bound applies to the sum of the latest encoded payloads staged in a transaction. Acquisition refuses a negative bound. Copies of the descriptor identify the same placement. |
| `spooled(memory_bytes: int) -> Result[Database, DbError]` | Describe an isolated temporary placement with a nonnegative owned-byte allowance. Once an encoded backing would exceed the allowance, subsequent nonempty backings use host temporary files. |
| `Database.at_path(path: Path) -> Database` | Equivalent to `open(path)`. |
| `Database.in_memory(max_write_bytes: Option[int] = None) -> Database` | Equivalent to `memory(max_write_bytes)`. |
| `Database.with_spool(memory_bytes: int) -> Result[Database, DbError]` | Equivalent to `spooled(memory_bytes)`. |
| `Database.acquire(self) -> Result[Store, DbError]` | Open the store. Relative paths start at the current directory when acquired. A missing disk directory is provisioned on a qualified filesystem. An existing directory must identify a supported database format. An unqualified disk profile returns `db.format` before provisioning. |
| `Database.read(self, view: str = "home") -> ReadScope` | Describe an immutable snapshot acquisition for the named view. |
| `Database.write(self, view: str = "home") -> WriteScope` | Describe a writer acquisition for the named view. |
| `Database.transaction(self, view: str = "home") -> TransactionScope` | Describe acquisition of one read/write transaction for the named view. |
| `ReadScope.acquire(self) -> Result[Snapshot, DbError]` | Acquire the store and pin the selected view. An absent view is read as empty without being registered. |
| `WriteScope.acquire(self) -> Result[Writer, DbError]` | Acquire the store and select a view for independent writes. |
| `TransactionScope.acquire(self) -> Result[Transaction, DbError]` | Acquire the store and begin a transaction against its selected view. |

`Placement` has `Disk = "disk"`, `Memory = "memory"`, and `Spooled = "spooled"`. Reacquiring a disk database by its path opens the same committed data, including after process restart. The path must name the same database directory. Reacquiring memory or spooled storage uses the same `Database` descriptor or a copy of it within the process. Each call to `memory` or `spooled` creates an independent store. Both ephemeral placements preserve atomic publication and retained readers for the lifetime of their resource owners. Spooling uses temporary storage and has the same lifetime as memory storage.

| Host and filesystem | Disk acquisition |
| --- | --- |
| macOS on Apple silicon, writable local APFS | Acquires a local-durable store. A successful disk commit survives process interruption and loss of power under the filesystem's synchronization guarantees. Store files and directories must remain on the selected filesystem. |
| macOS, other targets or mounts | Returns `db.format`. |
| Linux, all filesystems | Returns `db.format`. |
| Windows and other hosts, all filesystems | Returns `db.format`. |

A disk publication orders the file data, index, manifest and their directory entries before it selects a new generation. It synchronizes the directory entry for the new selection and requests the device flush before acknowledging success. A reopened store exposes a complete generation.

| Signature | Contract |
| --- | --- |
| `Store.format(self) -> str` | Return `"incan.std.db/1"`. |
| `Store.storage(self) -> Placement` | Return the selected placement. |
| `Store.spool_usage(self) -> Result[Option[SpoolUsage], DbError]` | Return spool backing admissions for an open spooled store, or `None` for another placement. |
| `Store.close(mut self) -> None` | Release this handle. Methods that need its open root return `db.closed`. Independent views, writers and snapshots retain their resources. |
| `Store.family[T with (Reconstruct, Walk)](self, name: str) -> Result[Family[T], DbError]` | Bind `T` to a nonempty family name in this store. Family publication is explicit. |
| `Store.view(self, name: str) -> Result[View, DbError]` | Open a named view, registering an empty view if the name is absent. |
| `Store.snapshot(self, name: str = "home") -> Result[Snapshot, DbError]` | Read a named view without registering an absent view. |
| `Store.fork(self, source: Snapshot, name: str) -> Result[View, DbError]` | Register a new view with the exact contents selected by `source`. An existing name returns `db.conflict`. |
| `View.snapshot(self) -> Result[Snapshot, DbError]` | Pin the published selection at acquisition. |
| `View.begin(self) -> Result[Transaction, DbError]` | Begin a transaction from the published selection. |

`SpoolUsage` has `memory_bytes: int`, `temporary_bytes: int`, and `spilled: bool`. The counters include encoded staged payloads and physical store objects admitted over the spool's lifetime. They include released backings and exclude caller-held values, metadata objects, and allocator and operating-system caches. A failed staging operation leaves prior staged writes available. A memory write over its encoded payload bound returns `db.resource` and uses no temporary files.

A scope acquires its resource when called. Reacquiring a read scope selects the view's head again. An acquired snapshot keeps its selected revision until closed or dropped. A writer uses the latest view head for each independent publication. A transaction acquires one base selection and closes on commit or abort.

View names are nonempty. ASCII whitespace and controls and leading or trailing Unicode whitespace are refused.

## Families and point reads

`Family[T]` binds a model and its stored field types to a name within a store. `T` must provide `Reconstruct` and `Walk` and a closed persistent record selector. A compatible description can rename a field using its earliest name, reorder fields, and add an optional field. A missing required field or incompatible written field type returns `db.schema` during family admission. Model and field identities follow the [stored-type selector contract](reflection.md#stored-type-selectors).

The typed family contract excludes the standard secret types `SecretStr` and `SecretBytes`, including nested or optional fields. Checking identifies the field path before a record can reach storage or indexing.

An incompatible change to a stored field's type requires explicit migration. The old and new models have distinct stored descriptors. A migration can stage a fully decoded and validated successor family and publish it in one transaction. A leased snapshot continues to select the old descriptor and rows. An incompatible descriptor returns `db.schema`.

`@derive(db)` adopts the `Record` trait through the public module derive. `describe_record[T with (Record, Walk)](mut budget: Budget) -> Result[Description, CrumbError]` returns the checked Crumb descriptor, including the model selector and declared stored fields. Database family names are assigned when a family handle is created.

`Family[T].name(self) -> str` returns the declared name, `store_identity(self) -> str` the store identity, `namespace(self) -> str` the family scope, `descriptor(self) -> Description` the checked Crumb model descriptor, and `shape(self) -> ShapeInfo` the checked stored model shape.

`RecordId[T].identity(self) -> str` returns the opaque identifier within its family. `store_identity(self) -> str` and `family_identity(self) -> str` return its originating scope. Two insertions create independent identities. A record handle is scoped to its originating store and family.

| Signature | Contract |
| --- | --- |
| `Snapshot.family[T with (Reconstruct, Walk)](self, name: str) -> Result[Family[T], DbError]` | Check the named family's committed descriptor. |
| `Snapshot.record_id[T](self, family: Family[T], identity: str) -> Result[RecordId[T], DbError]` | Bind a nonempty identity to a family in this store. |
| `Snapshot.get[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T]) -> Result[RecordState[T], DbError]` | Read the scoped identity from the pinned selection. |
| `Snapshot.observe[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T]) -> Result[ReadTrace, DbError]` | Return evidence about an exact binding in the selected index. |
| `Snapshot.index_bytes[T with (Reconstruct, Walk)](self, family: Family[T], field: str, limits: BatchLimits) -> Result[BinaryIndex, DbError]` | Build an equality index over one required binary field in this snapshot. Incomplete coverage within the supplied row and encoded-byte bounds returns `db.resource`. |
| `Snapshot.project_bytes[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T], field: str) -> Result[Option[ProjectedBytes], DbError]` | Retain a selected binary payload. An absent or deleted record returns `None`. |
| `Snapshot.scan_bytes[T with (Reconstruct, Walk)](self, family: Family[T], field: str) -> Result[RecordSet[ProjectedBytes, BinaryScan], DbError]` | Retain a replayable scan of one binary field on this selection in record identity order. |
| `Snapshot.close(mut self) -> None` | Release this reader's selection. Subsequent reads on this handle return `db.closed`. Independently retained scans, projections and grants retain their selections. |
| `Snapshot.fork_into(self, store_identity: str, name: str) -> Result[None, DbError]` | Register a new view of this selection under its originating store. |

`RecordState[T]` is `Present(RecordVersion[T])`, `Deleted(Tombstone)`, or `Absent`. `RecordVersion[T]` has `record: RecordId[T]`, `revision: str`, and `value: T`. `Tombstone` has `revision: str` and `expired: bool = false`. Revisions in staged read results use the empty string.

`ReadTrace` is `Present(revision: str, value_digest: str, path_digest: str)`, `Deleted(revision: str)`, or `Absent(exclusion_digest: str)`. A trace records the observed binding and holds no retention lease.

Binary projection accepts a required declared `bytes` field by its current name. A missing field or a different type returns `db.codec`. The selection uses the checked stored field identity. Projection validates the stored row and retains the selected payload range without reconstructing the whole model. Batching uses `std.data` and charges the encoded row length toward the byte bound. Each projected value owns its mapping and selection lease.

| Signature | Contract |
| --- | --- |
| `ProjectedBytes.view(self) -> Borrowed[BinaryBuffer] from self.buffer` | Lend a reference to this value's bounded payload. |
| `ProjectedBytes.record_identity(self) -> str` | Return the selected record's identity within its family. |
| `ProjectedBytes.revision_identity(self) -> str` | Return the selected value's immutable revision identity. |
| `ProjectedBytes.field_name(self) -> str` | Return the requested field name. |
| `BinaryBuffer.len(self) -> int` | Return the projected payload length. |
| `BinaryBuffer.read_u8(self, index: int) -> Option[u8]` | Return the byte at a valid index or `None`. |
| `BinaryBuffer.to_bytes(self) -> bytes` | Copy the projected payload into independent bytes. |

A `BinaryIndex` retains one immutable selection. `field_identity(self) -> bytes` returns the checked field identity, and `equality_profile(self) -> str` returns `"incan.db.binary-equality/1"`. `find(self, value: bytes) -> list[str]` confirms byte-for-byte equality for hash candidates and returns matching logical record identities in scan order. The index is held by its owning value and is rebuilt explicitly for another selection.

`BinaryBuffer.digest(self) -> bytes` and `ProjectedBytes.digest(self) -> bytes` return the SHA-256 digest of the selected bytes. `matches(self, other: bytes) -> bool` on either type compares the exact payload without copying it.

## Scalar projections

| API | Contract |
| --- | --- |
| `Snapshot.project_scalar[P with Reconstruct, T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T], field: str, projection: ScalarType[P]) -> Result[Option[ProjectedScalar[P]], DbError]` | Return the selected scalar field for a present record. Absent and deleted records return `None`. |
| `Snapshot.scan_scalar[P with Reconstruct, T with (Reconstruct, Walk)](self, family: Family[T], field: str, projection: ScalarType[P]) -> Result[RecordSet[ProjectedScalar[P], ScalarScan[P]], DbError]` | Acquire a replayable traversal in record identity order. Each demand charges the encoded row size before decoding the field. |

`ProjectedScalar[P]` owns `value: P` and exposes `record: str`, `revision: str`, and `field: str`. The supplied `ScalarType[P]` must equal the field's declared type. `scalar_int()`, `scalar_bool()`, `scalar_str()`, `scalar_bytes()` and `scalar_float()` select the corresponding Incan types. `ScalarType[P].optional(self) -> ScalarType[Option[P]]` adds one declared optional layer. A type mismatch or unsupported projection returns `db.codec`.

## Maintained field indexes

| API | Contract |
| --- | --- |
| `Writer.create_bytes_index[T with (Reconstruct, Walk)](self, family: Family[T], name: str, field: str, limits: BatchLimits, unique: bool = false) -> Result[CommitReceipt, DbError]` | Publish a complete index over a required `bytes` field. An existing name, or duplicate exact values under `unique=true`, returns `db.conflict`. |
| `Transaction.create_bytes_index[T](mut self, family: Family[T], name: str, field: str, limits: BatchLimits, unique: bool = false) -> Result[None, DbError]` | Stage one complete binary index definition per transaction. A second staged definition returns `db.resource`. |
| `Writer.create_index[T with (Reconstruct, Walk)](self, family: Family[T], name: str, field: str, limits: BatchLimits, unique: bool = false) -> Result[CommitReceipt, DbError]` | Publish an index using the field's checked type and the corresponding order profile. An unknown field returns `db.schema`. An existing name or duplicate values under `unique=true` returns `db.conflict`. |
| `Transaction.create_index[T](mut self, family: Family[T], name: str, field: str, limits: BatchLimits, unique: bool = false) -> Result[None, DbError]` | Stage a complete typed index. The transaction allows one new definition. |
| `Writer.rebuild_index[T with (Reconstruct, Walk)](self, family: Family[T], name: str, limits: BatchLimits) -> Result[CommitReceipt, DbError]` | Publish complete replacement membership for an existing index under its saved definition. An absent definition returns `db.unavailable`. |
| `Transaction.rebuild_index[T](mut self, family: Family[T], name: str, limits: BatchLimits) -> Result[None, DbError]` | Stage a complete rebuild. Old membership keys and the selected records examined count against `limits.records`. Their encoded lengths count against `limits.bytes`. |
| `Snapshot.field_index[T](self, family: Family[T], name: str) -> Result[FieldIndex, DbError]` | Acquire the named generation inside the immutable snapshot. An absent definition returns `db.unavailable`. |
| `Snapshot.field_indexes[T](self, family: Family[T]) -> Result[list[FieldIndexInfo], DbError]` | List the selected definitions. Each entry supplies `name: str`, `field: str`, `identity: bytes`, `key_type: str`, `profile: str`, and `unique: bool`. |
| `FieldIndex.profile(self) -> str` | Return `incan.db.binary-field-index/1` for a required binary field or `incan.db.ordered-field-index/1` for another checked type. |
| `FieldIndex.field_identity(self) -> bytes` | Return the selected field's identity. |
| `FieldIndex.find(self, value: bytes, limits: BatchLimits) -> Result[list[str], DbError]` | Return logical record identities whose typed bytes equal `value`. Each hash candidate counts as an examined record, and its encoded row size counts against `limits.bytes`. |
| `FieldIndex.between(self, lower: bytes, upper: bytes, limits: BatchLimits) -> Result[list[str], DbError]` | Return logical record identities in the half-open unsigned lexicographic range. Each addressed membership counts against the record and encoded key bounds. |
| `FieldIndex.find_key(self, key: IndexKey, limits: BatchLimits) -> Result[list[str], DbError]` | Return identities whose selected typed field equals `key`. Each hash candidate counts as an examined record, and its encoded row size counts against `limits.bytes`. |
| `FieldIndex.between_keys(self, lower: IndexKey, upper: IndexKey, limits: BatchLimits) -> Result[list[str], DbError]` | Return identities in the half-open range under the declared key order. Each addressed membership counts against the record and encoded key bounds. |

`IndexKey` is the Crumb `Value` type. Its `Value` and `IntegerValue` constructors are available from `std.primitives.crumb.values`. Queries admit keys against the field's declared type and return `db.codec` for a checked typed key mismatch. A binary lookup with a nonbinary candidate returns `db.schema`. The binary profile compares unsigned bytes lexicographically. The ordered profile uses Crumb object comparison. Booleans place false first, numeric keys compare numerically, and floats distinguish negative zero, positive zero and the canonical NaN, which follows positive infinity. Text compares exact UTF-8 bytes. Absent optionals precede present values and distinct absent depths sort from outermost to innermost. Collections, records, enums and unions compare using their Crumb field or member order.

Index limits require positive record and byte budgets. A request exceeding either returns `db.resource`. A family can have up to 16 maintained indexes per view. The encoded order key can contain up to 1,024 bytes. Create, rebuild, insert, replacement, deletion, and expiry publish complete membership with the corresponding record revisions. Retained snapshots continue to select their own index generations. New reads exclude due records before the expiry tombstone is published.

## History and compaction

| Signature | Contract |
| --- | --- |
| `Snapshot.revision(self) -> Result[int, DbError]` | Return the pinned view revision. Compaction preserves this identity. |
| `View.snapshot_at(self, revision: int) -> Result[Snapshot, DbError]` | Lease a readable revision of this view. A released revision returns `db.unavailable`. |
| `View.set_history(self, policy: HistoryPolicy) -> Result[None, DbError]` | Atomically apply the policy to existing and future history. Live handles retain their selections. Released revisions stay unavailable to new readers. |
| `View.history(self) -> Result[HistoryReport, DbError]` | Report the view's policy, availability and leases on released revisions. |
| `Store.compact(self, working_bytes: int = 67108864) -> Result[CompactionReport, DbError]` | Rewrite current selections, preserve values and tombstones, and reclaim layouts outside available history and live leases. A frame exceeding the working budget returns `db.busy`. Live leases can hold released revisions without preventing compaction. |

`HistoryPolicy` has `expire_after: Option[std.datetime.runtime.Duration] = Some(Duration.days(1))` and `keep_last: int = 0`. A superseded revision is readable while its age since replacement is below `expire_after` or it is among the `keep_last` most recently superseded revisions. Age uses monotonic elapsed time. A disk store carries its checkpoint across process restarts and resumes from the saved age after a host reboot. `expire_after=None` keeps revisions regardless of age. The current revision is always readable. Disk views default to `HistoryPolicy()`. Memory and spooled views default to `HistoryPolicy(expire_after=Some(Duration.seconds(0)))`. A fork uses the store's default.

Writes perform up to 128 steps of incremental collection. `Store.compact` also collects released layouts and reports retained holders and reclaimed space. A revision released by history policy is unavailable to new readers even before collection. Existing leases, grants and projections keep their selected data readable. Collection preserves data reachable through other views, readable history and live leases. See [Database storage and retention](../../explanation/database_storage.md) for the relationship between stored payloads and retained selections.

`HistoryReport` has `policy: HistoryPolicy`, `oldest_revision: int`, `oldest_expires_in: Option[Duration]`, `readable_revisions: int`, `bytes: int`, and `holders: list[HistoryHolder]`. The expiry is the remaining age allowance of the oldest readable revision if that revision can expire by age. Each holder has `view: str`, `revision: int`, and `lease: str`. `bytes` counts layout bytes held exclusively by this view's historical selections relative to the store's current roots.

`CompactionReport` has `files_reclaimed: int`, `bytes_reclaimed: int`, `working_bytes: int`, `peak_working_bytes: int`, `frames: int`, `segments: int`, `revisions: list[ReclaimedRevision]`, and `holders: list[HistoryHolder]`. Each reclaimed revision has `view: str` and `revision: int`. The peak reports the rewrite's accounted batch scratch. The frame and segment counts describe the rewrite.

## Record sets and streams

| Signature | Contract |
| --- | --- |
| `Snapshot.scan[T with (Reconstruct, Walk)](self, family: Family[T]) -> Result[RecordSet[T, Scan[T]], DbError]` | Select live family values in record-identity order. The set is finite and replayable. It keeps its lease independently of the snapshot handle. |
| `View.table[T with (Reconstruct, Walk)](self, family: Family[T]) -> Result[Table[T], DbError]` | Bind the declared family and the requested model to this view's head. |
| `Table[T].changes(self, after: ResumePosition) -> RecordStream[ChangeEvent[str, T], ChangeState[T]]` | Resume after the saved position for this table and model. The first advancement returns `DataError.HistoryGap` when its required revision is released. |
| `Table[T].snapshot_then_changes(self) -> Result[RecordStream[ChangeEvent[str, T], ChangeState[T]], DataError]` | Lease one selection and emit records live at acquisition as one group of insertions. An initial resume position preserves that selection's expiry cutoff. Subsequent expiry deletions arrive when published. |

The sequence types belong to `std.data`. Their second type argument identifies the concrete cursor state. Each `records()` acquisition opens an independent scan traversal. Database change streams advance through `poll()` or `poll_batch(limits)`. `SourceStatus.Waiting` and an empty batch with a `true` waiting flag indicate a temporary pause. Batch limits bound the delivered record count and encoded bytes. A record exceeding the applicable bound returns `DataError.Limit`. Changes deliver `ChangeDelivery.NetDifference` with `PreviousValues.Always`. A change group ends at `ends_transaction`, independently of batch size. `ResumePosition` belongs to the table and selected model. Its JSON and Crumb metadata encodings carry a versioned source and progress position. Saving a position does not retain history.

## Publication

A successful modifying operation on `Writer` publishes independently. `Transaction` groups operations against one base selection, including reads of its own staged values and tombstones. A changed base view returns `db.conflict` at commit. Publication attempts that reach the commit boundary close the transaction, including conflicts. Operations requiring an active transaction return `db.closed` after commit or abort. An unfinished transaction releases its unpublished changes on abort or scope exit.

The methods below use `T with (Reconstruct, Walk)`.

| Signature | Writer result | Transaction result |
| --- | --- | --- |
| `declare[T](family: Family[T])` | `Result[CommitReceipt, DbError]` | `Result[None, DbError]` |
| `insert[T](family: Family[T], value: T, expire_after: Option[Duration] = None)` | `Result[RecordId[T], DbError]` | `Result[RecordId[T], DbError]` |
| `put[T](family: Family[T], record: RecordId[T], value: T, expire_after: Option[Duration] = None)` | `Result[CommitReceipt, DbError]` | `Result[None, DbError]` |
| `delete[T](family: Family[T], record: RecordId[T])` | `Result[CommitReceipt, DbError]` | `Result[None, DbError]` |
| `set_retention[T](family: Family[T], policy: RecordRetention)` | `Result[CommitReceipt, DbError]` | `Result[None, DbError]` |

| Signature | Contract |
| --- | --- |
| `Writer.close(mut self) -> None` | Release the independent writer's view handle. Further writes return `db.closed`. |
| `Transaction.family[T with (Reconstruct, Walk)](self, name: str) -> Result[Family[T], DbError]` | Construct a handle for the named family in the transaction's store. |
| `Transaction.get[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T]) -> Result[RecordState[T], DbError]` | Read the latest staged state, then the base selection. |
| `Transaction.ticket(self) -> Result[CommitTicket, DbError]` | Return the transaction's stable identity before committing. |
| `Store.resolve(self, ticket: CommitTicket) -> Result[CommitOutcome, DbError]` | Resolve a ticket in its originating store through the current published manifest and its retained ancestry. |
| `Transaction.commit(mut self) -> Result[CommitReceipt, DbError]` | Publish the staged descriptor and record changes together. |
| `Transaction.abort(mut self) -> None` | Release unpublished changes and the base snapshot. |
| `CommitReceipt.snapshot(self) -> Snapshot` | Return a handle to the published selection. |

`CommitReceipt` exposes `transaction: str`, `base_generation: int`, `generation: int`, `reclaimed_steps: int`, and `placement: Placement`. `reclaimed_steps` counts the release entries examined by that publication.

`CommitTicket` exposes `store: str`, `transaction: str`, and `base_generation: int`. The transaction identifier matches the receipt and an indeterminate error's object. `CommitOutcome.Committed(generation: int)` identifies a published generation. `NotCommitted` means the checked ancestry through the base contains no matching publication, including a successful no-op. `Unknown` means reclamation removed required ancestry. Resolution does not replay the operation.

## Record retention

| API | Contract |
| --- | --- |
| `Snapshot.retention[T](self, family: Family[T]) -> Result[RecordRetention, DbError]` | Read the default age for the selected family's subsequent writes. |

`RecordRetention(expire_after: Option[Duration] = None)` defaults to unlimited retention. A successful write assigns its override or the selected family default to the new revision. The deadline uses the same elapsed clock as history. A policy change applies to subsequent writes. A later write replaces the record's previous schedule. Ages must be below 1,000,000,000 seconds and the elapsed nanosecond deadline must fit in an `int`.

Each commit examines up to 32 of the earliest scheduled deadlines and publishes tombstones for due rows unless it replaces or deletes those rows. A read scope captures an elapsed-time cutoff with its snapshot. A row due at that cutoff reads as `RecordState.Deleted` with `expired=true` and is omitted from projections and index results. Readers that acquired the row before its deadline retain their selection. The published tombstone has the same revision identity, and publication delivers the corresponding expiry `ChangeEvent`.

## Runtime receipt ledgers

`std.db.receipts.open(database: Database, retention: Option[Duration] = None) -> Result[ReceiptLedger, str]` selects the runtime receipt view of an acquired database. `std.db.open_receipts` names the same function. The initial family retention is 24 hours. An explicit `retention` value sets the policy for subsequent captures. Reopening without one preserves the selected policy. Opening returns a storage error if the installed provider cannot identify the record models.

| Method | Contract |
| --- | --- |
| `ReceiptLedger.capture(self) -> Result[ReceiptAnchor, str]` | Append up to 64 completed receipts from the current invocation in publication order. The transaction commits the records, chain head and invocation progress together. A repeated capture starts after the committed progress. A permissive invocation contributes no receipts. |
| `ReceiptLedger.changes(self, after: Option[ReceiptAnchor] = None) -> Result[RecordStream[ReceiptRecord, ReceiptStreamState], str]` | With no anchor, follow the retained suffix and subsequent publications. With an anchor, deliver only later receipts after validating it against its retained record, immediate successor or permanent head. A changed or unavailable anchor returns an error. |
| `ReceiptLedger.maintain(self) -> Result[None, str]` | Publish one bounded maintenance transaction. Due receipts follow the database's record-retention rules. |
| `ReceiptRecord.anchor(self) -> ReceiptAnchor` | Return the ordinal and digest suitable for a later `changes(after=...)` call. |
| `ReceiptRecord.verify(self) -> bool` | Check the stored record's content commitment. The stream additionally verifies each predecessor link. |

`ReceiptAnchor` fields are `ordinal: int` and `digest: str`. `ReceiptRecord` has `ordinal: int`, the string fields `receipt_id`, `capability`, `status`, `previous` and `digest`, and `evidence: ReceiptEvidence`. Evidence retains the original invocation and sequence, compiler operation and capability identities, authority decision and grants, source span, parent context, attributes and redaction commitments, replay classification, and execution commitments. The chain digest authenticates this typed Crumb evidence and its preceding link under the `incan-receipt-chain-v2` profile. A quiet stream returns `SourceStatus.Waiting`. Expiring a receipt leaves the subsequent link intact.

| Evidence model | Fields |
| --- | --- |
| `ReceiptEvidence` | `schema_version: int`, `invocation: str`, `sequence_id: int`, `operation: ReceiptSymbol`, `capability: ReceiptSymbol`, `operation_kind: str`, `authority: ReceiptAuthority`, `source_span: ReceiptSpan`, `parent_context: Option[int]`, `attributes: list[ReceiptAttribute]`, `replay: str`, `execution: ReceiptExecution` |
| `ReceiptSymbol` | `namespace: str`, `origin: ReceiptSymbolOrigin`, `declaration_name: str`, `kind: str`, `other_kind: Option[str]`, `scope_discriminant: Option[int]`, `declaration_span: ReceiptSpan` |
| `ReceiptSymbolOrigin` | `kind: str`, `path: list[str]`, `package: Option[str] = None` |
| `ReceiptSpan` | `start: int`, `end: int`, `expansion: Option[list[int]]` |
| `ReceiptAuthority` | `mode: str`, `denial_reason: Option[str]`, `requested_scope: list[ReceiptScope]`, `effective_grants: list[ReceiptSymbol]`, `ceiling: Option[list[ReceiptSymbol]]`, `requesting_operation: ReceiptSymbol`, `launch_policy: Option[str]` |
| `ReceiptScope` | `dimension: str`, `value: str` |
| `ReceiptAttribute` | `key: str`, `value: Option[str]`, `sensitivity: str`, `commitment: Option[ReceiptRedaction]` |
| `ReceiptRedaction` | `algorithm: str`, `key_id: str`, `tag: str` |
| `ReceiptExecution` | `classification: str`, `normalized_inputs_commitment: str`, `result_commitment: Option[str]`, `invoked: bool` |

## Typed referents

| API | Contract |
| --- | --- |
| `Snapshot.link[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T]) -> Result[LogicalRef, DbError]` | Encode the local store, declared family, model selector and logical record identity. |
| `Snapshot.follow[T with (Reconstruct, Walk)](self, family: Family[T], link: LogicalRef) -> Result[RecordState[T], DbError]` | Resolve within the selected snapshot. Foreign store, family and model coordinates return `db.scope`. |
| `Snapshot.observe_revision[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T]) -> Result[Option[ObservedRevision], DbError]` | Save the exact snapshot and binding revision of a present record. |
| `View.follow_observation[T with (Reconstruct, Walk)](self, family: Family[T], observation: ObservedRevision) -> Result[RecordVersion[T], DbError]` | Acquire the exact revision in its original view while its history is available. Released history or a changed revision identity returns `db.unavailable`. |

`LogicalRef` has `store: str`, `family: str`, `record: str`, and `selector: bytes`. `ObservedRevision` has `target: LogicalRef`, `view: str`, `snapshot: int`, and `revision: str`. Both models can be stored in typed fields, including as list elements. Reconstructing either model produces a claim with no store access or retention lease. Resolving a claim still requires its matching store, family and model. An observation also requires its exact view and readable revision.

| Signature | Contract |
| --- | --- |
| `LogicalRef.to_frame(self, mut budget: Budget) -> Result[bytes, CrumbError]` | Encode the coordinate in the `DBLR/1` frame profile. |
| `LogicalRef.from_frame(data: bytes, mut budget: Budget) -> Result[LogicalRef, CrumbError]` | Decode a complete `DBLR/1` coordinate. A wrong profile, empty scope or selector, malformed frame or exhausted budget returns a `CrumbError`. |
| `ObservedRevision.to_frame(self, mut budget: Budget) -> Result[bytes, CrumbError]` | Encode the observation in the `DBOR/1` frame profile. |
| `ObservedRevision.from_frame(data: bytes, mut budget: Budget) -> Result[ObservedRevision, CrumbError]` | Decode a complete `DBOR/1` observation. The target must be valid, the view and revision nonempty, and the snapshot positive. A malformed frame or exhausted budget returns a `CrumbError`. |

A family declared with byte-framed references retains its byte fields. Publishing equivalent values in typed fields requires migrating to the typed descriptor.

## Typed reference claims

| Signature | Contract |
| --- | --- |
| `Snapshot.grant[T with (Reconstruct, Walk)](self, family: Family[T], record: RecordId[T], mut budget: Budget) -> Result[RevisionRef[T], DbError]` | Grant a reference to the exact live revision in the pinned selection. |
| `RevisionRef[T].read(self, family: Family[T]) -> Result[RecordVersion[T], DbError]` | Read the exact revision under the reference's retained selection. |
| `RevisionRef[T].claim_bytes(self, mut budget: Budget) -> Result[bytes, CrumbError]` | Encode the typed coordinates as one complete claim frame. |
| `read_claim[T with (Reconstruct, Walk)](data: bytes, mut budget: Budget) -> Result[ReferenceClaim[T], DbError]` | Parse the claim and check its model selector and canonical framing without following any reference. |
| `ReferenceClaim[T].identity(self) -> str` | Return the claimed record identity. |
| `ReferenceClaim[T].revision_identity(self) -> str` | Return the claimed revision. |
| `RevisionRef[T].reconstruct(self, claim: ReferenceClaim[T], mut budget: Budget) -> Result[RevisionRef[T], DbError]` | Verify a claim against this grant and return the grant on a match. |
| `reconstruct_grant[T with (Reconstruct, Walk)](claim: ReferenceClaim[T], permitted: RevisionRef[T], mut budget: Budget) -> Result[RevisionRef[T], DbError]` | Require the claim's store, family, model, record and revision to match the supplied live grant. A mismatch returns `db.access`. |

`ReferenceClaim[T]` holds `selector: bytes`, `store: str`, `family: str`, `record: str`, and `revision: str`. Claim reads and grant reconstruction charge the supplied [Crumb budget](crumb.md#request-budget).

## Errors

`OperationError` is an alias of `DbError`. `DbError` has `kind: DbFailure`, `operation: str`, `object: str`, and `cause: Option[CrumbError] = None`.

| Kind | Code | Condition |
| --- | --- | --- |
| `Closed` | `db.closed` | The requested handle has been released. |
| `Scope` | `db.scope` | Empty required identifier or a foreign store or family. |
| `Schema` | `db.schema` | An absent or incompatible family descriptor. |
| `Format` | `db.format` | The opened directory, disk durability profile, or selected format is unsupported. |
| `Conflict` | `db.conflict` | Publication lost its base or a view name already exists. |
| `Busy` | `db.busy` | Store coordination deferred the operation. |
| `Corruption` | `db.corruption` | Required stored data failed integrity checks. |
| `Unavailable` | `db.unavailable` | The selected revision is unavailable. |
| `Io` | `db.io` | A host operation failed. |
| `Indeterminate` | `db.indeterminate` | Publication encountered an I/O failure and its outcome may be unknown. The error carries the transaction identity. |
| `Codec` | `db.codec` | Crumb refused encoding, decoding or request work. The error retains the typed cause. |
| `Resource` | `db.resource` | An explicit placement or transaction payload limit was exceeded or is invalid. |
| `Access` | `db.access` | A parsed claim fails to match the supplied grant, or a reference is read through the wrong family or model. |

## Examples

With `database: Database` and a scoped `Invoice` model with `customer: str` and `amount: int`, these operations publish one invoice with `amount == 37`.

```incan
--8<-- "project/storage/typed_db_reopen/src/main.incn:write"
```

With the same database, its written identity, and a compatible `Invoice` model declaring `buyer [renamed_from="customer"]: str` and `memo: Option[str]`, the read returns `buyer == "Ada"` and `memo is None`.

```incan
--8<-- "project/storage/typed_db_reopen/reader/src/main.incn:read"
```
