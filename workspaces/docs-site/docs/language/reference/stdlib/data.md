# `std.data`

## Record sources

`RecordSource[T]` supplies `pull(mut self, remaining: int) -> Result[SourceStep[T], DataError]` and `replay(self) -> Result[Self, DataError]`. `pull` advances while the next record fits the remaining byte allowance. `replay` opens independent source state and defaults to `Err(DataError.NotReplayable)`.

| Type | Fields or variants |
| --- | --- |
| `BatchLimits` | `records: int` and `bytes: int`, both required and positive when reading a batch. |
| `SourceCapabilities` | `replayable: bool`, `order: str`, `resumable: bool = false`, `direct_projection: bool = false`, `indexed_kinds: bool = false`, `prefetch: int = 0`, `delivery: Option[ChangeDelivery] = None`, `previous_values: Option[PreviousValues] = None`. |
| `SourceStatus` | `Item = "item"`, `Waiting = "waiting"`, `NeedsBytes = "needs-bytes"`, `End = "end"`. |
| `SourceStep[T]` | `status: SourceStatus`, `value: Option[T] = None`, `examined: int = 0`, `bytes: int = 0`, `position: Option[ResumePosition] = None`. `read(self) -> Result[T, DataError]` returns the value or a source error when it is absent. |
| `RecordBatch[T]` | `records: list[T]`, `record_count: int`, `examined_records: int`, `decoded_bytes: int`, `position: Option[ResumePosition]`. |

A waiting or byte-limited step preserves the unread position.

## Finite reads

`RecordSet[T, S with RecordSource[T]]` opens each traversal independently.

| Method | Contract |
| --- | --- |
| `from_source(source: S, capabilities: SourceCapabilities) -> Self` | Constructs a finite set over the source. |
| `capabilities(self) -> SourceCapabilities` | Returns the declared source guarantees. |
| `records(self) -> Result[RecordReader[T, S], DataError]` | Opens a fallible iterator over individual records. |
| `batches(self, limits: BatchLimits) -> Result[BatchReader[T, S], DataError]` | Opens a fallible iterator over bounded batches. |
| `stream(self) -> Result[RecordStream[T, S], DataError]` | Opens the finite source as a stream. |

Opening a traversal propagates the source's replay error. `RecordReader` and `BatchReader` return `Ok(None)` when exhausted. A source pause during a finite read returns an error.

## Streams

`RecordStream[T, S with RecordSource[T]]` advances one traversal.

| Method | Contract |
| --- | --- |
| `from_source(source: S, capabilities: SourceCapabilities, position: Option[ResumePosition] = None) -> Self` | Binds source state and optional starting position without reading. |
| `capabilities(self) -> SourceCapabilities` | Returns source guarantees. |
| `position(self) -> Option[ResumePosition]` | Returns the last delivered position, when supplied. |
| `poll(mut self) -> Result[SourceStep[T], DataError]` | Advances once without waiting. |
| `poll_batch(mut self, limits: BatchLimits) -> Result[tuple[Option[RecordBatch[T]], bool], DataError]` | Returns a batch when available. The Boolean distinguishes an empty temporary pause from exhaustion. |
| `async next(mut self) -> Result[Option[T], DataError]` | Waits through a temporary pause and returns the next record or `None` at exhaustion. |
| `async batches(mut self, limits: BatchLimits) -> Result[Option[RecordBatch[T]], DataError]` | Waits for a bounded batch. If a pause follows one or more records, returns the partial batch. |

## Changes and progress

| Type | Fields or variants |
| --- | --- |
| `ChangeDelivery` | `EveryChange = "every-change"`, `NetDifference = "net-difference"`. |
| `PreviousValues` | `Always = "always"`, `WhenRetained = "when-retained"`, `Never = "never"`. |
| `TransactionId` | A nominal newtype over `str`. |
| `Change[K, T]` | `Inserted(K, T)`, `Updated(K, T, Option[T])`, `Deleted(K, Option[T])`. Optional values hold the previous record when supplied. |
| `ChangeEvent[K, T]` | `change: Change[K, T]`, `position: ResumePosition`, `transaction: Option[TransactionId]`, `ends_transaction: bool`, `expired: bool = false`. |
| `ResumePosition` | `source: str`, `revision: int`, `base: int`, `event: int`. |

`ResumePosition.valid(self) -> bool` requires a nonempty source, `0 <= base <= revision`, nonnegative `event`, and `base == revision` when `event == 0`.

| Position method | Contract |
| --- | --- |
| `to_json(self) -> Result[str, JsonError]` | Writes the four coordinates and profile `incan.data.resume/1` as JSON. |
| `from_json(data: str) -> Result[Self, JsonError]` | Reads exactly those fields and validates the coordinates. |
| `to_crumb(self, mut budget: Budget) -> Result[bytes, CrumbError]` | Writes the coordinates as a Crumb metadata tree within the budget. |
| `from_crumb(data: bytes, mut budget: Budget) -> Result[Self, CrumbError]` | Reads and validates the position tree within the budget. |

## Errors

`DataCause` fields are `code: str`, `operation: str`, `object: str`, and `detail: str = ""`.

| `DataError` variant | Condition |
| --- | --- |
| `Source(DataCause)` | Source operation failed. |
| `Record(int, DataCause)` | An individual numbered record failed. |
| `Schema(str)` | The record kind is undeclared. |
| `Limit(BatchLimits)` | The limits are nonpositive or the next record cannot fit in an empty batch. |
| `ProjectionUnavailable(str)` | Direct projection is unavailable for the named field. |
| `HistoryGap(ResumePosition, Option[ResumePosition])` | The requested position falls outside retained history. |
| `NotReplayable` | The source cannot open an independent traversal. |
