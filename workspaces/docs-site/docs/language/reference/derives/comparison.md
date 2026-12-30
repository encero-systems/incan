# Derives: Comparison (reference)

This page specifies `Eq`, `PartialEq`, `Ord`, `PartialOrd` and `Hash`, and the types a `set` element or `dict` key may have. The derive catalog and the automatic derives are in [Derives and traits](../derives_and_traits.md).

A comparison operator is available through a derive below, an adopted trait, or a dunder the left operand's type declares or inherits. A dunder accepts its declared operand type and yields its declared return type. In an inherited method, `Self` names the receiving class in parameters and results. The signatures below apply to trait implementations. An operator the type does not provide is refused (`INCAN-T0001`), and so is a derive on a type that does not meet its **Requires** entry. See [Custom behavior](custom_behavior.md#dunders) for operator signatures.

A type that declares or inherits `__eq__` or `__ne__` cannot derive `Eq`, `PartialEq`, or `Ord` (`INCAN-T0001`). A type that declares or inherits `__lt__`, `__le__`, `__gt__`, or `__ge__` cannot derive `Ord` or `PartialOrd` (`INCAN-T0001`). These rules also apply to `@rust.derive(...)`. A refusal for an inherited dunder names the class that declares it.

## Eq

- **Provides**: `==` and `!=`. A type that implements `Eq` and `Hash` can be a `set` element or `dict` key.
- **Provided by**: `@derive(Eq)` or `@derive(Ord)`; `Eq` or `Ord` in `@rust.derive(...)`; adopting `std.derives.comparison.Eq` and defining `__eq__`; adopting `std.derives.comparison.Ord` and defining `__eq__` and `__lt__`; a fieldless or value `enum` with automatic equality, or an `enum` whose payloads have the `Eq` shapes listed under [automatic derives](../derives_and_traits.md#automatic-derives). An `enum` with an operator-only `__eq__` does not get automatic equality.
- **Behavior**: derived equality holds when every field is equal. Authored equality uses `__eq__`.
- **Dunder**: `__eq__(self, other: Self) -> bool` defines `==`, and `__ne__(self, other: Self) -> bool` defines `!=`. Adopting `Eq` supplies `__ne__` as `not self.__eq__(other)`. With an operator-only `__eq__`, `!=` requires its own `__ne__`.
- **Requires**: every field type implements `Eq`.

## PartialEq

- **Provides**: `==` and `!=`.
- **Provided by**: `@derive(PartialEq)`; `PartialEq` in `@rust.derive(...)`; `Eq` and `Ord`, which imply it; a `__eq__(self, other: Self) -> bool` method; an `enum` with automatic equality whose payload types are numbers, `bool`, `str` or `bytes`, or a `list`, `set`, `dict`, `Option`, `Result` or tuple of those.
- **Behavior**: derived equality holds when every field is equal. Authored equality uses `__eq__`. List membership (`value in values` and `value not in values`) compares each tested stored element against `value`, as `values.count(value)` does. Each comparison supplies the searched value explicitly. When `__eq__` takes ownership of that operand, each comparison receives its own copy. Membership is refused for a searched value that cannot be copied in this case.
- **Dunder**: as for `Eq`.
- **Requires**: every field type implements `PartialEq`.

## Ord

- **Provides**: `<`, `<=`, `>` and `>=`, `sorted(values)` of any source a `for` loop walks whose items are the type, and what `Eq` provides.
- **Provided by**: `@derive(Ord)`; `Ord` in `@rust.derive(...)`; adopting `std.derives.comparison.Ord` and defining `__eq__` and `__lt__`.
- **Behavior**: derived ordering compares fields in declaration order. Authored ordering uses its declared comparison methods.
- **Dunder**: `__lt__`, `__le__`, `__gt__` and `__ge__`, each `(self, other: Self) -> bool`, define `<`, `<=`, `>` and `>=`. Adopting `Ord` supplies `__le__`, `__gt__` and `__ge__` from `__lt__` and `__eq__`.
- **Requires**: every field type implements `Ord`.
- **Refused**: `sorted(values)` over a source whose item type does not implement `Ord` (`INCAN-T0001`).

## PartialOrd

- **Provides**: `<`, `<=`, `>` and `>=`.
- **Provided by**: `@derive(PartialEq, PartialOrd)`; `PartialOrd` in `@rust.derive(...)`; `Ord`, which implies it.
- **Behavior**: derived ordering compares fields in declaration order.
- **Dunder**: as for `Ord`.
- **Requires**: `PartialEq`, through a derive or `__eq__(self, other: Self) -> bool`; every field type implements `PartialOrd`.

A comparison dunder with an operand type other than `Self` or a return type other than `bool` supplies only the named operator. Generic comparison bounds and derived comparisons of fields require their standard comparison traits. Membership in a list or frozen collection requires `PartialEq` of the element or key. List `contains(value)`, `count(value)`, and `index(value)` require `PartialEq` of the element.

## Hash

- **Provides**: with `Eq`, use as a `set` element or `dict` key.
- **Provided by**: `@derive(Hash)`; `Hash` in `@rust.derive(...)`.
- **Behavior**: hashes every field. Two values equal under a derived `Eq` have equal hashes.
- **Dunder**: none. A method named `__hash__` is an ordinary method, and a set or dict does not call it.
- **Requires**: every field type implements `Hash`.
- **Refused**: `value.__hash__()` on a value of a type parameter through its `Hash` bound (`INCAN-T0001`). Beside a `Hash` derive, a `__hash__` the type declares, inherits or gets from a trait's default body, and likewise an `__eq__` or `__ne__` with the signature `(self, other: Self) -> bool`, which compares two values of the type (`INCAN-T0001`). An operator-only `__eq__`, with another operand or result type, such as one that builds a query expression, supplies no `Eq` and stays accepted. A trait's default `__eq__` or `__ne__` is not authored equality where the type writes that derive itself: `@derive(Eq, Hash) model Key with Eq` is accepted, and the trait's default `!=` follows the derived equality.

## Set elements and dict keys

- The element type `T` of a `set[T]`, and the key type `K` of a `dict[K, V]` or `HashMap[K, V]`, implement `Eq` and `Hash`. A set or dict whose element or key type does not is refused (`INCAN-T0114`), whether it is written as a type or built by a literal, a comprehension or `set(source)`.
- A generic function or method that uses a value of its type parameter as a set element or dict key requires `Eq` and `Hash` of that type parameter's type argument; a type argument without them is refused (`INCAN-T0114`). See [Operations on a type parameter](../derives_and_traits.md#operations-on-a-type-parameter).
- A `FrozenSet` element and a `FrozenDict` key carry no requirement.

| Type | `Eq` | `Hash` |
| --- | --- | --- |
| `int`, `bool`, `str`, `bytes`, `decimal`, the exact-width integers, `FrozenStr`, `FrozenBytes` | Yes | Yes |
| `float`, `f32`, `f64` | No | No |
| A tuple, `list[T]`, `Option[T]` or `Result[T, E]` | When its type arguments do | When its type arguments do |
| `set[T]`, `dict[K, V]`, `FrozenList[T]`, `FrozenSet[T]`, `FrozenDict[K, V]` | When its type arguments do | No |
| A union | When every member does, subject to the member restrictions below | When every member does, subject to the member restrictions below |
| A `model`, `class`, `enum` or `newtype` | When it provides `Eq` (see [Eq](#eq)) | With `@derive(Hash)`, or `Hash` in `@rust.derive(...)` |

A union with a type parameter, an imported Rust type or a transparent `rusttype` as a member is refused as a set element or dict key (`INCAN-T0114`), even when that member implements `Eq` and `Hash`.

A generic `model`, `class`, `enum` or `newtype` implements `Eq` or `Hash` for an instantiation whose type arguments implement it too.

```incan
enum Tag:
    A
    B

@derive(Eq, Hash)
enum Label:
    A
    B

@derive(Eq, Hash)
model UserKey:
    id: int

def unique[T](items: list[T]) -> set[T]:
    return set(items)

def main() -> None:
    labels: set[Label] = {Label.A}        # accepted
    keys: set[UserKey] = {UserKey(id=1)}  # accepted
    tags: set[Tag] = {Tag.A}              # refused: Tag does not implement Hash (INCAN-T0114)
    seen = unique([Label.A])              # accepted
    kinds = unique([Tag.A])               # refused: unique uses T as a set element (INCAN-T0114)
```

## See also

- [Customize derived behavior (how-to)](../../how-to/customize_derived_behavior.md)
- [How derives work (explanation)](../../explanation/how_derives_work.md#how-derive-requirements-are-decided)
- [Operator traits](../stdlib_traits/operators.md#comparisons)
