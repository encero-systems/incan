# std.collections reference

`std.collections` provides specialized collection types for cases where builtin `list`, `dict`, and `set` are too broad. Use these types when the collection semantics are part of the program contract.

```incan
from std.collections import ChainMap, Counter, DefaultDict, Deque, OrderedDict, OrderedSet, OrdinalMap, PriorityQueue, SortedDict, SortedSet
```

The module is imported explicitly and has no feature gate.

## Types

| Type | Purpose |
| --- | --- |
| `Deque[T]` | Double-ended queue with efficient front and back operations. |
| `Counter[T]` | Multiset that stores occurrence counts. |
| `DefaultDict[K, V]` | Mapping that materializes a configured default value for missing keys. |
| `OrderedDict[K, V]` | Mapping whose iteration order follows insertion order. |
| `OrderedSet[T]` | Set whose iteration order follows insertion order. |
| `SortedDict[K, V]` | Mapping whose iteration order follows sorted key order. |
| `SortedSet[T]` | Set whose iteration order follows sorted value order. |
| `ChainMap[K, V]` | Layered lookup across mapping and record-shaped layers. |
| `PriorityQueue[T]` | Heap-shaped queue for priority ordering. |
| `OrdinalMap[K]` | Immutable deterministic key-to-ordinal lookup for stable scalar keys. |

For task-oriented guidance, see [Choosing collection types](../../how-to/choosing_collections.md).

## OrdinalMap

`OrdinalMap[K]` is an immutable mapping from unique keys to non-negative integer ordinals. It supports exact lookup and deterministic serialization.

Keys must implement the `OrdinalKey` trait. `OrdinalKey` provides deterministic canonical bytes for each key value and a stable key-encoding identifier for serialized maps. For task-oriented examples, see [Choosing collection types](../../how-to/choosing_collections.md). For the design model, see [Why `OrdinalMap` exists](../../explanation/ordinal_map.md).

### API summary

| API | Returns | Description |
| --- | --- | --- |
| `OrdinalMap.from_keys(keys: list[K])` | `Result[OrdinalMap[K], OrdinalMapError]` | Construct a map where each key's ordinal is its zero-based position in `keys`. Rejects duplicate keys. |
| `OrdinalMap.from_pairs(pairs: list[tuple[K, int]])` | `Result[OrdinalMap[K], OrdinalMapError]` | Construct a map from explicit ordinals. Rejects duplicate keys, negative ordinals, and duplicate ordinals. |
| `map.get(key)` | `Option[int]` | Exact safe lookup; returns `None` when the key is absent. |
| `map.require(key)` | `Result[int, OrdinalMapError]` | Exact safe lookup; returns an error when the key is absent. |
| `map[key]` | `int` | Exact lookup. Raises `KeyError` when the key is absent. |
| `key in map` | `bool` | Exact membership check. |
| `map.get_many(keys: list[K])` | `list[Option[int]]` | Batch exact lookup that preserves input order. |
| `map.require_many(keys: list[K])` | `Result[list[int], OrdinalMapError]` | Batch exact lookup that fails if any key is absent. |
| `map.get_unchecked(key)` | `int` | Explicit non-default lookup for callers that have already proven the key is present. Missing-key behavior is implementation-specific. |
| `map.get_many_unchecked(keys: list[K])` | `list[int]` | Batch unchecked lookup. Preserves input order. |
| `map.keys()` | `list[K]` | Return stored keys in deterministic canonical order. |
| `map.keys_list()` | `list[K]` | Compatibility alias for `keys()`. |
| `map.key_count()` | `int` | Return the number of keys. Equivalent to `len(map)`. |
| `map.max_ordinal()` | `int` | Return the highest stored ordinal, or `-1` for an empty map. |
| `map.ordinal_width_bytes()` | `int` | Return the compact cell width selected for stored ordinals. |
| `map.slot_count()` | `int` | Return the number of open-addressing lookup slots. |
| `map.storage_bytes()` | `int` | Return compact payload bytes retained by key, offset, ordinal, lookup, and metadata sections. |
| `map.to_bytes()` | `bytes` | Deterministic serialized representation. |
| `OrdinalMap[K].from_bytes(data: bytes)` | `Result[OrdinalMap[K], OrdinalMapError]` | Parse and validate a serialized ordinal map. |
| `map.nbytes()` | `int` | Bytes retained by the compact ordinal-map payload sections, excluding ordinary object/header overhead and runtime lookup caches. |
| `map.serialized_size()` | `int` | Number of bytes `to_bytes()` would produce. |

### Semantics

`from_keys` assigns ordinals from the input order. `from_pairs` keeps caller-supplied non-negative ordinals. Both constructors reject duplicate keys; `from_pairs` also rejects duplicate ordinals.

Safe lookup is exact. `get`, `require`, membership, indexing, `get_many`, and `require_many` verify that the queried key's canonical bytes match the stored key before returning an ordinal.

Unchecked lookup skips exact key-byte verification after the hash probe. It requires that the key be present. Missing-key behavior is implementation-specific.

### Supported key types

| Key family | Examples | Notes |
| --- | --- | --- |
| Text and bytes | `str`, `bytes` | Strings use UTF-8 canonical bytes; bytes use the byte payload directly. |
| Booleans | `bool` | Encoded as a stable one-byte domain. |
| Integers | `int`, `i8`, `i16`, `i32`, `i64`, `i128`, `u8`, `u16`, `u32`, `u64`, `u128`, and exact-width aliases | Ordinary `int` uses the `i64` encoding. Pointer-sized `isize` and `usize` are refused. |
| Decimals | `decimal[p, s]`, `numeric[p, s]`, `decimal128[p, s]` | Encoded through the deterministic `Decimal128` runtime representation: little-endian signed coefficient plus stored scale. Binary floating-point types are not accepted. |
| UUIDs | `std.uuid.UUID` | Uses the UUID's stable 128-bit value encoding. |
| Civil temporal values | `Date`, `Time`, `DateTime`, `DateTimeOffset` | Each value uses its type's canonical bytes. |
| Value enums | `enum Status(str): ...` or `enum Code(int): ...` | Stable scalar value enums are accepted. Payload enums are not accepted as ordinal keys. |
| User-defined keys | `model Key with OrdinalKey: ...` | Implement `ordinal_encoding`, `from_ordinal_bytes`, and `ordinal_bytes`. |

### OrdinalKey

```incan
pub trait OrdinalKey:
    @staticmethod
    def ordinal_encoding() -> str: ...

    @staticmethod
    def from_ordinal_bytes(data: bytes) -> Result[Self, OrdinalMapError]: ...

    def ordinal_bytes(self) -> bytes: ...

    def ordinal_hash(self) -> int: ...

    def ordinal_bytes_equal(self, data: bytes) -> bool: ...
```

`ordinal_bytes(self)` returns canonical bytes for a key value. `ordinal_encoding()` returns the stable type-level encoding identifier stored in serialized maps. `from_ordinal_bytes(data)` decodes one stored key record for `OrdinalMap[K].from_bytes(data)`.

Incompatible byte layouts require distinct encoding identifiers. `from_bytes` rejects any identifier that differs from the requested key type's identifier.

The default `ordinal_hash` and `ordinal_bytes_equal` methods derive their results from `ordinal_bytes`. A type only needs to supply `ordinal_encoding`, `from_ordinal_bytes`, and `ordinal_bytes`.

### Serialization and size

The serialized container uses the `INCAN_ORDMAP` magic value and records the format version, key encoding identifier, key count, ordinal width, lookup algorithm identifier, exact-verification mode, construction metadata, and lookup/value payload. Serialization is deterministic: equivalent canonical input under the same format version produces identical bytes.

`from_bytes` validates the container before returning a map. It rejects malformed payloads, unsupported versions, unsupported lookup modes, non-canonical ordinal widths, key encoding mismatches, and lookup payloads that do not match the stored keys and ordinals.

Compact ordinal width is selected from the maximum ordinal. Maps whose maximum ordinal fits in `u8`, `u16`, `u32`, or `u64` use that width internally and in the serialized payload. Public lookup still returns ordinary `int`.

`nbytes()` and `storage_bytes()` total the compact key bytes, key offsets, ordinal cells, lookup slots, and metadata. Object overhead and runtime lookup caches are outside both totals. `serialized_size()` returns the serialized payload length in bytes.

### OrdinalMapError

`OrdinalMapError` exposes typed and text accessors for branching and diagnostics:

| API | Meaning |
| --- | --- |
| `err.kind()` | `OrdinalMapErrorKind` category for source-level branching. |
| `err.kind_name()` | Stable category string for diagnostics and text compatibility. |
| `err.message()` | Human-readable explanation. |
| `err.index()` | Input or batch position when there is a meaningful position, otherwise `-1`. |

Common construction and lookup error kinds:

| Kind | When it happens |
| --- | --- |
| `duplicate_key` | Two input keys have the same canonical key bytes. |
| `duplicate_ordinal` | Two `from_pairs` entries use the same ordinal. |
| `negative_ordinal` | A `from_pairs` entry uses a negative ordinal. |
| `hash_collision` | Two stored keys collide in the stable lookup hash domain. |
| `missing_key` | `require` or `require_many` cannot find a key. |

Common decoding error kinds:

| Kind | When it happens |
| --- | --- |
| `truncated` or `invalid_length` | The byte payload ends early or declares an invalid section length. |
| `invalid_magic` | The byte payload is not an `INCAN_ORDMAP` container. |
| `unsupported_version` | The container format version is not supported by this runtime. |
| `key_encoding_mismatch` | The payload was built for a different key type or encoding version. |
| `invalid_lookup_payload` | The stored lookup section does not match the stored keys and ordinals. |

## Deque

`Deque[T]` stores values in front-to-back order. Paired operation names in the table are aliases. `n` is the number of values in the deque.

| API | Returns | Description |
| --- | --- | --- |
| `Deque[T]()` | `Deque[T]` | Construct an empty deque. |
| `len(deque)` | `int` | Number of elements, in O(1) time. |
| `deque.push_back(value)` / `deque.append(value)` | `None` | Add to the back in amortized O(1) time. |
| `deque.push_front(value)` / `deque.appendleft(value)` | `None` | Add to the front in amortized O(1) time. |
| `deque.pop_back()` / `deque.pop()` | `T` | Remove from the back in O(1) time. Raises `IndexError` on an empty deque. |
| `deque.pop_front()` / `deque.popleft()` | `T` | Remove from the front in O(1) time. Raises `IndexError` on an empty deque. |
| `deque.to_list()` | `list[T]` | Snapshot values in front-to-back order in O(n) time. |
| `deque.clear()` | `None` | Remove all values and release their storage. |

`deque[index]` reads one position in O(1) time; a negative index counts back from the back. `value in deque` compares values front to back in O(n) time, and iteration copies a front-to-back snapshot in O(n) time. A push that finds every slot in use doubles the storage, so pushes cost amortized O(1) each at either end.

## Counter

`Counter[T]` stores counts by element. Missing elements read as zero. Elements need equality and hashing (`T with (Eq, Hash)`), as `dict` keys do, so each lookup or update searches for the element once and hashes it once, in expected O(1) time. A count that reaches zero removes its element with a second search, moving each later element one place, in O(d - i) time for `d` distinct elements when the element is at position `i`, without searching for any of them; removing the newest element moves none.

| API | Returns | Description |
| --- | --- | --- |
| `Counter[T]()` | `Counter[T]` | Construct an empty counter. |
| `Counter.from_iter(items: list[T])` | `Counter[T]` | Count values from an iterable collection, with one lookup per value. |
| `counter.get(value)` | `int` | Count for one value, or zero when absent, with one lookup. |
| `counter.set(value, count: int)` | `None` | Set the count for one value with one lookup. |
| `counter.update(values: list[T])` | `None` | Add one count for each value, with one lookup per value. |
| `counter.subtract(values: list[T])` | `None` | Subtract one count for each value, with one lookup per value. |
| `counter.total()` | `int` | Sum of counts, in O(d) time. |
| `counter.most_common(n: int = -1)` | `list[tuple[T, int]]` | Returns up to `n` elements in descending count order, or all elements when `n` is negative. Ties follow first-seen order. All elements take one sort, O(d log d) time; a smaller `n` takes O(d log n) time, and `n = 0` returns at once. |
| `counter.elements()` | `list[T]` | Expand positive counts back into repeated elements, in time proportional to the total count. |

## DefaultDict

`DefaultDict[K, V]` makes missing-key defaulting explicit. Use it when default creation is part of the data model rather than a local convenience branch around an ordinary `dict`.

| API | Returns | Description |
| --- | --- | --- |
| `DefaultDict.with_default(value: V)` | `DefaultDict[K, V]` | Construct a map that clones `value` for missing keys. |
| `DefaultDict.with_factory(factory: () -> V)` | `DefaultDict[K, V]` | Construct a map that calls `factory` for missing keys. |
| `default_dict[key]` | `V` | Return the existing value or materialize the default. |
| `default_dict.get(key)` | `Option[V]` | Return the existing value without materializing. |
| `default_dict.set(key, value)` | `None` | Store a value. |
| `key in default_dict` | `bool` | Whether the key is present. |
| `default_dict.keys()` | `list[K]` | Current keys. |
| `default_dict.values()` | `list[V]` | Current values. |
| `default_dict.items()` | `list[tuple[K, V]]` | Current key/value pairs. |

Keys need equality and hashing (`K with (Eq, Hash)`), as `dict` keys do, so `default_dict[key]`, `get()`, `set()` and `key in default_dict` each search for the key once and hash it once, in expected O(1) time. A key that `default_dict[key]` or `set()` adds is copied once, for the hashed index. A default that cannot be made leaves the map unchanged. `keys()`, `values()` and `items()` copy in O(n) time for n keys.

## Ordered Collections

`OrderedDict[K, V]` and `OrderedSet[T]` preserve insertion order for iteration, display, and order-sensitive serialization.

| API | Returns | Description |
| --- | --- | --- |
| `OrderedDict[K, V]()` | `OrderedDict[K, V]` | Construct an empty ordered map. |
| `ordered_dict.set(key, value)` | `None` | Insert or replace a key without duplicating its position. |
| `ordered_dict.get(key)` | `Option[V]` | Lookup by key. |
| `ordered_dict.remove(key)` | `V` | Remove one key. Raises `KeyError` when the key is absent. |
| `ordered_dict.keys()` | `list[K]` | Keys in insertion order. |
| `ordered_dict.values()` | `list[V]` | Values in key insertion order. |
| `ordered_dict.items()` | `list[tuple[K, V]]` | Items in key insertion order. |
| `ordered_dict.key_at(index)` | `K` | Key at an insertion position, in O(1) time. A negative index counts back from the last key; an index out of range raises `IndexError`. |
| `ordered_dict.value_at(index)` | `V` | Value at an insertion position, in O(1) time. A negative index counts back from the last key; an index out of range raises `IndexError`. |
| `OrderedSet[T]()` | `OrderedSet[T]` | Construct an empty ordered set. |
| `ordered_set.add(value)` | `None` | Add a value if it is absent. |
| `ordered_set.remove(value)` | `None` | Remove a value when present. |
| `ordered_set.contains(value)` | `bool` | Membership check. |
| `ordered_set.to_list()` | `list[T]` | Values in insertion order. |

`OrderedDict` keys and `OrderedSet` values need equality and hashing (`with (Eq, Hash)`), as `dict` keys and `set` values do. Each keeps a hashed index beside its entries, so `set()`, `get()`, `add()`, `contains()` and membership each search for the key once and hash it once, in expected O(1) time, and a key that `set()` or `add()` adds is copied once, for the hashed index. `remove()` finds the key the same way, then moves each later entry one place, in O(n - i) time for n entries when the key is at position i, without searching for any other key, so removing the last key moves none; `ordered_dict.remove(key)` moves the removed value out without copying it. `OrderedDict.from_items(items)` and `OrderedSet.from_iter(items)` reserve room for every item once, then search once per item. `keys()`, `values()`, `items()` and `to_list()` copy in O(n) time.

## Sorted Collections

`SortedDict[K, V]` and `SortedSet[T]` preserve sorted order for iteration and range-oriented work. Keys or values must support the ordinary ordering protocol. `n` is the number of keys or values stored, and `k` the number a range returns.

| API | Returns | Description |
| --- | --- | --- |
| `SortedDict[K, V]()` | `SortedDict[K, V]` | Construct an empty sorted map. |
| `sorted_dict.set(key, value)` | `None` | Insert or replace a key with O(log n) comparisons. An insert moves the later entries, O(n) time. |
| `sorted_dict.get(key)` | `Option[V]` | Lookup by key with O(log n) comparisons. |
| `sorted_dict.remove(key)` | `V` | Remove one key with O(log n) comparisons and O(n) moves. Raises `KeyError` when the key is absent. |
| `sorted_dict.keys()` | `list[K]` | Keys in sorted order, copied in O(n) time. |
| `sorted_dict.values()` | `list[V]` | Values in sorted-key order, copied in O(n) time. |
| `sorted_dict.items()` | `list[tuple[K, V]]` | Items in sorted-key order, copied in O(n) time. |
| `SortedSet[T]()` | `SortedSet[T]` | Construct an empty sorted set. |
| `sorted_set.add(value)` | `None` | Add a value if it is absent, with O(log n) comparisons. An insert moves the later values, O(n) time. |
| `sorted_set.remove(value)` | `None` | Remove a value when present, with O(log n) comparisons and O(n) moves. |
| `sorted_set.contains(value)` | `bool` | Membership check with O(log n) comparisons. |
| `sorted_set.range(start, end)` | `list[T]` | Values where `start <= value < end`, in O(log n + k) time. |
| `sorted_set.to_list()` | `list[T]` | Values in sorted order, copied in O(n) time. |

Both types find positions by binary search, so membership, `index_of()` and `sorted_dict[key]` also take O(log n) comparisons, and `sorted_dict.range_keys(start, end)` and `range_items(start, end)` take O(log n + k) time. `SortedDict.from_items(items)` and `SortedSet.from_iter(items)` sort their input once, with O(n log n) comparisons; for equal keys a `SortedDict` keeps the last value given and a `SortedSet` keeps the first value given.

## ChainMap

`ChainMap[K, V]` performs layered lookup from first layer to last. Earlier layers override later layers.

| API | Returns | Description |
| --- | --- | --- |
| `ChainMap.from_layers(layers: list[OrderedDict[K, V]])` | `ChainMap[K, V]` | Construct a layered map. |
| `chain[key]` | `V` | Return the first matching value, asking the layers in precedence order. Raises `KeyError` when no layer holds the key. |
| `chain.set(key, value)` | `None` | Write to the first writable mapping layer, changing that layer in place. |
| `chain.contains(key)` | `bool` | Whether any layer contains the key, asking the layers in precedence order. |
| `chain.keys()` | `list[K]` | Distinct visible keys, in one pass over the layers. |
| `chain.items()` | `list[tuple[K, V]]` | Distinct visible key/value pairs, in one pass over the layers that copies only visible values. |
| `chain.push_layer(layer)` | `None` | Add a highest-precedence mapping layer in amortized O(1) time. |
| `ChainMap.from_field_layers(layers: list[list[tuple[K, V]]])` | `ChainMap[K, V]` | Construct from read-only field snapshots such as `model.__field_items__()`. |
| `chain.push_field_layer(layer)` | `None` | Add a highest-precedence read-only field snapshot. |
| `chain.pop_layer()` | `OrderedDict[K, V]` | Remove the highest-precedence mapping layer in O(1) time. |

Keys need equality and hashing (`K with (Eq, Hash)`), as `dict` keys do. `chain[key]` and `chain.contains(key)` make one expected O(1) lookup per layer they ask. `keys()`, `items()`, iteration and `len()` look each entry's key up among the keys higher layers showed, so with m entries across all layers they take expected O(m) time, and they copy no shadowed key or value.

Model and class field overlays use compiler-generated `__field_value__(name: str) -> Option[T]` and `__field_items__() -> list[tuple[str, T]]` views, where `T` is either the common field type or a union of the exposed field types. `ChainMap` accepts `__field_items__()` snapshots through `from_field_layers()` and `push_field_layer()`; these layers are read-only snapshots and preserve the field ordering reported by `__fields__()`.

## PriorityQueue

`PriorityQueue[T]` pops the smallest value first by default. With `PriorityOrder.MaxFirst`, it pops the largest value first. Values of equal priority pop in insertion order under either policy. `n` is the number of values in the queue, or the input size for `from_iter`.

| API | Returns | Description |
| --- | --- | --- |
| `PriorityQueue[T]()` | `PriorityQueue[T]` | Construct an empty priority queue. |
| `PriorityQueue.with_order(order: PriorityOrder)` | `PriorityQueue[T]` | Construct an empty queue with an explicit ordering policy. |
| `PriorityQueue.max_first()` | `PriorityQueue[T]` | Construct an empty max-first queue. |
| `PriorityQueue.from_iter(items: list[T], order: PriorityOrder = PriorityOrder.MinFirst)` | `PriorityQueue[T]` | Construct a queue from values and an ordering policy in O(n) time. |
| `queue.push(value: T)` | `None` | Add a value in amortized O(log n) time. |
| `queue.peek()` | `Option[T]` | Read the next value in O(1) time without removing it. Returns `None` if empty. |
| `queue.pop()` | `T` | Remove and return the next value in O(log n) time. Raises `IndexError` on an empty queue. |
| `len(queue)` | `int` | Number of queued values. |
| `queue.is_empty()` | `bool` | Whether the queue is empty. |
| `queue.to_list()` | `list[T]` | Copy the values in pop order in O(n log n) time. |

Iteration yields values from an independent snapshot in pop order. A full traversal takes O(n log n) time. Iteration and `to_list()` leave the queue unchanged. Values must support `Clone` and `Ord`.
