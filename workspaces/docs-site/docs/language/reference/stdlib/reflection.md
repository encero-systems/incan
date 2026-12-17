# std.reflection (reference)

`std.reflection` exposes declaration metadata and typed stored-value protocols.

!!! info "Related pages"
    - [Language → Reference → Reflection] specifies type and instance reflection.
    - [Reflection contracts and use](../../explanation/reflection.md) explains inspection and traversal.

<!-- References -->
[Language → Reference → Reflection]:../reflection.md

## Importing the reflection API

The metadata carrier is imported as:

```incan
from std.reflection import FieldInfo
```

`obj.__fields__()` and `T.__fields__()` require no `FieldInfo` import. An annotation naming `FieldInfo` requires that type in scope.

Primitive type-argument names such as `T.__class_name__()` for `T=int`, `T=float`, `T=str`, or `T=bool` are compiler-backed and also do not require a `std.reflection` import. Type-token parameters such as `Type[int]`, model, enum and trait tokens, and constrained generic overloads are part of the language type system rather than the `std.reflection` import surface. They do not grant the field metadata APIs on the token value. See the [language reflection reference](../reflection.md#type-tokens) for their expected-context, overload, storage, and operation contracts.

## Types

### Callable type operations

```incan
from std.reflection import ArgumentsOf, ReturnOf, SignatureOf
```

| Operation | Checked result |
| --- | --- |
| `SignatureOf[F]` | The caller-facing signature, including parameter types, names, kinds, omission and access. Use `Callable[SignatureOf[F]]` for a callable value. |
| `ReturnOf[F]` | The declared result type of that signature. |
| `ArgumentsOf[F]` | A model of the caller-facing parameters, in declaration order. |

`F` must identify one function signature or `Callable[S]` contract. A generic projection resolves when that signature is known. These operations produce compile-time types. `__signature__()` returns a metadata value, and `Type[T]` provides type-token dispatch.

An `ArgumentsOf[F]` field has the parameter's name and type. Positional variadics use `list[T]` and keyword variadics use `dict[str, T]`. An omittable parameter uses `Option[T]`, with `None` for omission. The bound receiver is excluded. Unnamed and `mut` parameters are refused.

Each callable declaration has a distinct argument model. Its `__fields__()` reports parameter descriptions and `has_default`. A standalone `Callable[S]` contract has no parameter descriptions. A `with` obligation on an argument model derives the requested trait when every field supports that derive. JSON uses the [argument-model mapping](../derives/serialization.md#argument-models).

`handler(**args)` forwards a checked argument model to a callable that accepts its source signature. Omitted fields leave the default to the called implementation. A declaration using `**args: ArgumentsOf[F]` as its sole caller-facing parameter has the parameter list of `F` and collects supplied inputs into `args`. It keeps `F`'s descriptions unless the wrapper documents those parameters.

### `SignatureInfo`

`value.__signature__()` returns this read-only record. The reflection types are available from `std.reflection` by explicit import.

| Field | Type | Contract |
| --- | --- | --- |
| `parameters` | `ParameterListInfo` | A read-only sequence of `ParameterInfo` entries in caller-facing order |
| `returns` | `TypeInfo` | Declared result type |
| `receiver` | `Option[ReceiverInfo]` | Bound receiver and invocation access, when present |
| `type_parameters` | `SignatureList[TypeInfo]` | The signature's type parameters in declaration order |
| `name` | `Option[str]` | Declared name, when the signature identifies a declaration |
| `identity` | `Option[str]` | Canonical declaration identity, when present |
| `contract` | `Option[ContractInfo]` | Declared invocation contract, when present |
| `doc` | `Option[DocInfo]` | Parsed declaration docstring, when present |

`TypeInfo.name: FrozenStr` gives the type's display name. Each `ParameterInfo` has `name: Option[str]`, `value_type: TypeInfo`, `type_name: FrozenStr`, `kind: str`, `required: bool`, `is_mut: bool`, and `parent: Option[str]`. `kind` is one of `positional_only`, `positional_or_keyword`, `keyword_only`, `variadic_positional`, or `variadic_keyword`. A fixed parameter is required unless its declaration supports omission. A variadic parameter describes the element type. `parent` carries the signature's declaration identity when present.

`ReceiverInfo` has `source: str` and `access: str`. The source is `bound` for a bound method and `value` for a callable object. The access is `read`, `mutate`, or `consume`. `ContractInfo` has `requires: FrozenList[str]` and `ensures: FrozenList[str]`.

`ParameterListInfo` is `SignatureList[ParameterInfo]`. A `SignatureList[T]` supports `len(entries)`, signed integer indexing, and iteration from the first entry to the last.

`DocInfo` has `summary: Option[str]` for the first paragraph, `description: Option[str]` for the remaining prose, `parameters: SignatureList[DocParameterInfo]`, and `returns: Option[DocReturnInfo]`. Each documented parameter has `name: str` and `description: str`. Documented returns have `type_name: Option[str]` and `description: str`.

### `FieldInfo`

An Incan model returned in the frozen list from `__fields__()`. `std.primitives.reflection.FieldInfo` and `std.reflection.FieldInfo` name the same type. Explicit construction supplies every field below; `==` and `!=` compare all stored fields.

| Field | Type | Description |
| --- | --- | --- |
| `name` | `FrozenStr` | Current declared Incan field identifier |
| `identity` | `FrozenBytes` | Six-byte compiler-derived identity from the earliest declared name |
| `canonical` | `bool` | Whether the field participates in the canonical stored hash; `true` when absent |
| `renamed_from` | `FrozenList[FrozenStr]` | Earlier declared names in chronological order, earliest first |
| `alias` | `Option[FrozenStr]` | Wire name, if set via `[alias="..."]` |
| `description` | `Option[FrozenStr]` | Documentation string, if set via `[description="..."]` |
| `wire_name` | `FrozenStr` | Effective wire name (alias if present, else declared name) |
| `type_name` | `FrozenStr` | Incan type display (e.g. `"str"`, `"int"`, `"Option[str]"`) |
| `stored_type` | `Option[FrozenStr]` | Canonical stored-type selector from the checked field type; absent when a nested type has no persistent representation |
| `has_default` | `bool` | Whether the field has a default value |
| `default_is_empty` | `bool` | Whether the source default is a literal empty list, dictionary, tuple or set; strings, bytes, missing defaults and unevaluated expressions are false |
| `position` | `int` | Zero-based slot before the public view removes private fields; class slots follow the checked parent-first layout |
| `renamed_from_lifecycle` | `Option[LifecycleInfo]` | The rename block's descriptive labels; absent when no lifecycle labels are declared |
| `extra` | `FrozenDict[FrozenStr, FrozenStr]` | Contains `stored_identity_absence` when a nested source declaration has no persistent owning namespace |

Notes:

- Field metadata like `[alias="..."]` and `[description="..."]` is model-only.
- For a `class`, `FieldInfo.alias` and `FieldInfo.description` are always `None`, `FieldInfo.wire_name == FieldInfo.name`, `FieldInfo.canonical` is `true`, and `FieldInfo.renamed_from` is empty.

### Stored-type selectors

`stored_type` describes the declared type, independently of a value. For example, `int` is `Some("i64")`, `str` is `Some("string")`, and `dict[str, Option[int]]` is `Some("map<string,option<i64>>")`. Fixed-width numeric declarations retain their width. Aliases, transparent newtypes and frozen collections use their underlying stored type. `type_name` remains the human-readable Incan spelling.

| Declared type | Selector |
| --- | --- |
| `bool` | `boolean` |
| `int`, fixed signed widths | `i64`, or the declared `i8` through `i128` |
| Fixed unsigned widths | The declared `u8` through `u128` |
| `float`, `f64`, `f32` | `fp64`, `fp64`, `fp32` |
| `str`, `FrozenStr`, `bytes`, `FrozenBytes` | `string`, `string`, `binary`, `binary` |
| `decimal[P, S]` | `decimal<P,S>` |
| `None` | `tuple<>` |
| `list[T]`, `set[T]`, `dict[K, V]`, `tuple[A, B]`, `Option[T]` | `list<T>`, `set<T>`, `map<K,V>`, `tuple<A,B>`, `option<T>` with each argument replaced by its selector |
| `A \| B` | `union<A,B>` with members ordered by the SHA-256 of their UTF-8 selector, then by selector on a digest collision |
| Model or enum with a persistent package namespace | `record@HEX` or `enum@HEX`, followed by `<...>` for concrete generic arguments |

`HEX` is the first 12 lowercase hexadecimal digits of SHA-256 over the registry identity, scoped package name and canonical declaration path, in that order. Each component is UTF-8 followed by one zero byte; declaration path segments are dot-separated. An open type argument has no selector. Callable types, references, Rust-owned types and builtin `Result` have no stored selector.

A nested model or enum uses its declaring package's persistent identity and closed type arguments. Its package must declare both a scoped `name` and a valid [`registry-id`](../../../tooling/reference/project_configuration.md#registry-id) in `[project]`. Import aliases do not change it. A script-local model, a class, a declaration without a persistent package namespace, or a target-dependent `isize` or `usize` has no stored selector. That absence propagates through containing types: `list[LocalModel]` has `stored_type=None` when `LocalModel` has no persistent identity. A missing selector does not change ordinary field access or construction. It is not a promise that the type can be serialized, and a selector grants no authority to reconstruct untrusted data.

## Compiler-generated field value views

Model and class values expose `__field_value__(name: str) -> Option[T]` and `__field_items__() -> list[tuple[str, T]]` directly; no `std.reflection` import is required. `T` is the common field type when all exposed fields share one type, otherwise a union of the exposed field types. These views are read-only and use the same field ordering as `__fields__()`.

## Typed-value protocols

`std.primitives.reflection` and `std.reflection` expose the same declarations. Models, enums and newtypes provide automatic traversal, shape and reconstruction when their complete stored types meet the corresponding trait bounds. A class provides its stored representation by adopting the corresponding traits and writing the members.

### `Walk` and `Reconstruct`

`Walk.__walk__[E, W with Walker[E]](self, mut walker: W) -> Result[None, E]` visits the adopter's stored representation. Its static `__shape__() -> ShapeInfo` supplies the corresponding description without constructing a value. `Reconstruct` extends `Walk` and requires static `__reconstruct__[E, S with Source[E]](mut source: S) -> Result[Self, E]`.

Reconstruction restores complete stored state and keeps the source's error context. A constrained newtype checks its restored value against its declared predicates. A newtype declaring `from_underlying` supplies a written `__reconstruct__` to provide reconstruction.

### `Walker[E]`

All members return `Result[None, E]` and take `mut self`. Scalar and begin/end defaults return `Ok(None)`; the structural defaults below recurse through this same mutable walker, preserving state and accounting.

| Method | Parameters | Default behavior |
| --- | --- | --- |
| `bool`, `str`, `bytes` | `value: bool`, `value: TextView`, `value: ByteView`, respectively | No observation |
| `integer`, `unsigned`, `float` | `value: i128`, `value: u128`, `value: f64`, respectively | No observation |
| `decimal` | `value: DecimalValue` | No observation |
| `none` | None | No observation |
| `some[V with Walk]`, `element[V with Walk]` | `value: V` | Call `value.__walk__(self)` |
| `begin_sequence` | `kind: SequenceKind, length: int` | No observation |
| `end_sequence`, `end_dict`, `end_model`, `end_variant` | None | No observation |
| `begin_dict` | `length: int` | No observation |
| `entry[K with Walk, V with Walk]` | `key: K, value: V` | Walk key, then value; propagate the first error |
| `begin_model` | `shape: ShapeInfo` | No observation |
| `field[V with Walk]` | `info: FieldInfo, value: V` | Call `value.__walk__(self)` |
| `begin_variant` | `info: VariantInfo` | No observation |
| `member` | `spelling: FrozenStr` | No observation |
| `reference` | `kind: FrozenStr, identity: FrozenBytes` | No observation; never fetch the referenced value |

`text_view(value: Borrowed[str]) -> Owned[TextView] from value` lends UTF-8 text. `byte_view(value: Borrowed[bytes]) -> Owned[ByteView] from value` lends bytes. `TextView.as_str()` and `ByteView.as_slice()` lend the view's remaining contents. Walker callbacks for owned and baked scalars receive these same view types.

`SequenceKind` has `List`, `Set` and `Tuple` and derives `Eq`. Frozen collections use their corresponding collection kind. A reference identity is format/type-owned data; it is not constrained to the six-byte field identity width.

### `Source[E]`

Reads take `mut self` and return the stated `Result`. Sources implement all members; an unsupported read must fail through the source's own error type. No default silently converts a decoding failure to an absent field.

| Method | Parameters | Result payload |
| --- | --- | --- |
| `bool`, `str`, `bytes` | None | `bool`, `str`, `bytes` |
| `integer`, `unsigned`, `float`, `decimal`, `none` | None | `i128`, `u128`, `f64`, `DecimalValue`, `None` |
| `some[V with Reconstruct]` | None | `Option[V]` |
| `begin_sequence` | `kind: SequenceKind` | `None` |
| `element[V with Reconstruct]` | None | `Option[V]`; outer None is end of sequence |
| `begin_dict` | None | `None` |
| `entry[K with Reconstruct, V with Reconstruct]` | None | `Option[tuple[K, V]]`; outer None is end of dictionary |
| `begin_model` | `shape: ShapeInfo` | `None` |
| `field[V with Reconstruct]` | `info: FieldInfo` | `Option[V]`; outer None means absent field |
| `begin_variant` | `shape: ShapeInfo` | `VariantInfo` |
| `end_sequence`, `end_dict`, `end_model`, `end_variant` | None | `None`; validate complete consumption of the selected container |
| `member` | None | `FrozenStr`; selected union member's stored-type spelling |
| `reference` | `kind: FrozenStr` | `FrozenBytes`; no implicit fetch |

The policy/failure members return values directly rather than Result:

| Method | Receiver and parameters | Return |
| --- | --- | --- |
| `missing` | `mut self, info: FieldInfo` | `E` |
| `takes_default` | `self, info: FieldInfo` | `bool` |
| `invalid` | `mut self, error: ValidationError` | `E` |
| `collects` | `self` | `bool` |
| `collected` | `self` | `Option[E]` |
| `malformed` | `mut self, reason: str` | `E` |
| `numeric_range` | `mut self, requested_type: FrozenStr` | `E` |
| `shape_mismatch` | `mut self, expected: FrozenStr, actual: FrozenStr` | `E` |

A present optional field is `Some(None)` when `V=Option[T]`; a missing field is outer None; a read failure is Err. Implementations retain each located failure once. `takes_default` is an explicit format policy, not permission to execute a constructor factory during shape inspection. End operations reject trailing container data according to the format. Collection cannot return a partially reconstructed model. Depth, size and allocation budgets belong to the source and persist across nested calls.

### Shape carriers

| `ShapeInfo` field | Type | Contract |
|---|---|---|
| `name` | `FrozenStr` | Type name for diagnostics |
| `identity` | `Option[FrozenBytes]` | Six-byte declaration identity for a stored model or enum with a canonical package identity, otherwise `None` |
| `renamed_from` | `FrozenList[FrozenStr]` | Earlier declaration names in chronological order |
| `renamed_from_lifecycle` | `Option[LifecycleInfo]` | Lifecycle labels attached to the declaration's rename |
| `selector` | `Option[FrozenStr]` | Stored-type selector including any concrete type arguments, when the closed type has a persistent selector |
| `spelling` | `Option[FrozenStr]` | Structural spelling when the type has one |
| `fields` | `FrozenList[FieldInfo]` | Stored fields in ascending identity order |
| `variants` | `FrozenList[VariantInfo]` | Enum variants in ascending identity order |
| `declarations` | `FrozenList[ShapeInfo]` | Other model and enum shapes named by reachable stored selectors, once each in selector order. Entries have empty `declarations`. Defaults to an empty list |
| `identity_absence` | `Option[FrozenStr]` | Cause of an absent selector when known. Defaults to `None` |

Static `ShapeInfo.of[T with Walk]() -> ShapeInfo` calls the adopter's `__shape__()`.

`VariantInfo` fields are `name: FrozenStr`, `identity: FrozenBytes`, `description: Option[FrozenStr]`, `fields: FrozenList[FieldInfo]`, `extra: FrozenDict[FrozenStr, FrozenStr]`, `renamed_from: FrozenList[FrozenStr]` and `renamed_from_lifecycle: Option[LifecycleInfo]`. All are supplied explicitly.

`LifecycleInfo` has `since`, `retire_in`, `message`, `by` and `issue`, each `Option[FrozenStr]`, defaulting to `None`. Its derived equality compares all five fields. Field, shape and variant records use this same carrier. An explicitly empty label stays `Some("")`.

### `DecimalValue`

`DecimalValue.new(coefficient: i128, precision: u8, scale: u8) -> Result[DecimalValue, DecimalValueError]` is checked construction using `@derive(Validate)`. Direct `DecimalValue(...)` construction is refused. The public fields retain these same three types. Validation requires precision in 1..38, scale in 0..precision, and `-10**precision < coefficient < 10**precision`. It uses integer arithmetic, including for i128 minimum, and never rounds through floating point.

The coefficient is value times `10**scale`; `1990, 10, 2` represents `19.90` declared at precision 10 and scale 2. A failed construction returns a `DecimalValueError` model with `kind: DecimalValueErrorKind`, `coefficient: i128`, `precision: u8` and `scale: u8`. The numeric fields retain all supplied inputs. `DecimalValueErrorKind(str)` has `Precision = "precision"`, `Scale = "scale"` and `Coefficient = "coefficient"`; callers can inspect the category and read the inputs directly without unpacking variant payloads. The kind and error model derive `Eq`; error equality compares the category and all three input fields. `validate(self) -> Result[DecimalValue, DecimalValueError]` applies the same checks. This constructor validates at construction; ordinary mutation follows the language's existing rules.

The carrier preserves exact value and declared scale. It provides no conversion to or from `decimal[P, S]`. Codec conversion must preserve the exact value or return the source's numeric-range failure; compatibility between declared decimal types is format policy.
