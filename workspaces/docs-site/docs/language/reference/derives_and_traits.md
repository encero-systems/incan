# Derives and traits (reference)

This page specifies derives (the automatic derives, the derive catalog and `@derive(...)`), the method decorators `@staticmethod` and `@classmethod`, generic methods, bounds, the operations a generic body applies to a type parameter, call-site type arguments, and trait authoring: adoption, several instantiations of one generic trait, method-level trait targets, `@requires(...)` and the `mut` parameters of trait methods. Each derive's own contract is on its derive page, listed in the [derive catalog](#derive-catalog).

## Automatic derives

These derives belong to every declaration of the kind, without `@derive(...)`:

| Construct | Automatic derives |
| --- | --- |
| `model` | `Debug`, `Clone` |
| `class` | `Debug`, `Clone` |
| `enum` | `Debug`, `Clone`; `Eq` for fieldless and value enums, and when every payload is a non-floating-point number, `bool`, `str` or `bytes`, or a `list`, `set`, `dict`, `Option`, `Result` or tuple of those; `PartialEq` for the same shapes including floating point |
| `newtype` | `Debug` when the underlying type implements it; `Clone` as listed below; `Copy` as listed under [Copy](derives/copying_default.md#copy) |

- An automatic derive satisfies a generic bound on the same trait.
- An enum's authored `__eq__` supplies equality through `PartialEq` and through `Eq` when the enum has the automatic `Eq` shape. A type's authored `clone` supplies the implementation called under `Clone`. It runs only where the source calls `.clone()`, directly or through a `with Clone` bound; a copy the compiler makes, such as reading an element by index or passing a value that is still needed afterward, copies field by field and does not call it, so duckborrowing stays free to avoid that copy.
- Writing an automatic derive in `@derive(...)` is accepted and adds nothing.
- A class whose name starts with `_` and whose fields contain a directly imported Rust type omits automatic `Debug`. An explicit or implied `Debug` derive still applies and requires the fields to implement it. A private class with only source fields keeps automatic `Debug`.
- A newtype carries `Clone` when its underlying type implements `Clone` or is `Copy`. The newtype's own type parameters count as implementing `Clone`, and the newtype is then `Clone` for the type arguments that are. A newtype over a `rust::` type or a `rusttype` carries `Clone` only through `@derive(Clone)` or `@rust.derive(Clone)`.
- A `model` or `class` field, or an `enum` payload, whose type does not implement its declaration's automatic derives is refused at the declaration (`INCAN-T0113`). Those are `Clone` and `Debug`, except for the private class exception above, which requires `Clone` alone. `JoinHandle[T]` and `RaceArm[R]` implement neither; `Receiver[T]`, `OneshotSender[T]` and `OneshotReceiver[T]` lack `Clone`; a newtype lacks what its underlying type lacks, and deriving it on the newtype is refused (`INCAN-T0001`); a `list`, `dict`, `set`, `Option`, `Result`, tuple or generic declaration lacks what a type argument lacks.
- For a directly imported Rust field type, an unmet derive bound can instead report a Rust trait-bound diagnostic, such as `E0277`.

```incan
import std.async
from std.async.task import JoinHandle

type Handle = newtype JoinHandle[int]   # accepted: a newtype carries only the derives its underlying type has

model Pending:
    handle: JoinHandle[int]   # refused: JoinHandle[int] implements neither Clone nor Debug (INCAN-T0113)

model Wrapped:
    handle: Handle            # refused: Handle carries neither Clone nor Debug (INCAN-T0113)
```

## Derive catalog

| Derive | Provides | Dunder | Reference |
| --- | --- | --- | --- |
| `Debug` | `{value:?}` | — | [String representation](derives/string_representation.md#debug) |
| `Display` | `{value}`, `str(value)`, `print(value)`, each showing the value's `{value:?}` structure; implies `Debug` | `__str__` | [String representation](derives/string_representation.md#display) |
| `Eq` | `==`, `!=`; with `Hash`, use as a `set` element or `dict` key | `__eq__`, `__ne__` | [Comparison](derives/comparison.md#eq) |
| `PartialEq` | `==`, `!=` | `__eq__`, `__ne__` | [Comparison](derives/comparison.md#partialeq) |
| `Ord` | `<`, `<=`, `>`, `>=`, `sorted(values)` | `__lt__`, `__le__`, `__gt__`, `__ge__` | [Comparison](derives/comparison.md#ord) |
| `PartialOrd` | `<`, `<=`, `>`, `>=` | `__lt__`, `__le__`, `__gt__`, `__ge__` | [Comparison](derives/comparison.md#partialord) |
| `Hash` | with `Eq`, use as a `set` element or `dict` key | — | [Comparison](derives/comparison.md#hash) |
| `Clone` | `.clone()` | — | [Copying and Default](derives/copying_default.md#clone) |
| `Copy` | copying on assignment and argument passing | — | [Copying and Default](derives/copying_default.md#copy) |
| `Default` | `Type.default()` | — | [Copying and Default](derives/copying_default.md#default) |
| `json`, `Serialize`, `Deserialize` | JSON serialization | — | [Serialization](derives/serialization.md) |
| `Validate` | `Type.new(...)`, validated construction | — | [Validation](derives/validation.md) |
| `Descriptor` | registry descriptors | — | [Registry](stdlib/registry.md#descriptor-contract) |

`Debug`, `Display`, `Eq`, `Ord`, `Hash`, `Clone`, `Copy` and `Default` are also traits under `std.derives.*` (see [`std.derives`](stdlib/derives.md)). A model or class also provides `__class_name__()` and `__fields__()` without a derive (see [Reflection](reflection.md)).

## `@derive(...)`

- `@derive(...)` names derives from the catalog. `json` needs `from std.serde import json`, and `Serialize` and `Deserialize` need their import from `std.serde.json`.
- `@derive(...)` also names a trait imported by name that its module lists in `__derives__` (`from codec import Encode`, then `@derive(Encode)`), or a module that declares `__derives__` (`import codec`, then `@derive(codec)`, which names each trait in the module's `__derives__` list). A model or class adopts each such trait as a `with` clause adopts it: the trait's methods, default methods included, are called on the type (`item.tag()`), and the type satisfies a bound on the trait.
- A module's `__derives__` entries may refer to imported traits, including renamed imports. The adopting type implements the original trait; the bundle does not create a new trait identity. Importing the bundle under another name or combining it with another bundle that names the same trait does not create a second adoption. A distinct user trait with the same name does not satisfy the original trait's bounds.
- An `enum` or `newtype` adopts such a trait in the same way.
- `@derive(...)` also names a derive imported from a Rust crate (`from rust::serde import Serialize`, then `@derive(Serialize)`); it applies to the type as the same name in `@rust.derive(...)` does.
- A derive on a generic declaration holds for each instantiation whose type arguments implement it. A field, payload or underlying type that is one of the declaration's type parameters meets the derive's **Requires** entry.
- `Eq` implies `PartialEq`, `Ord` implies `PartialOrd`, `Eq` and `PartialEq`, and `Display` implies `Debug`.
- `@rust.derive(...)` names Rust derives (see [Decorators](language.md#decorators)).
- The dunders that define what a derive provides, and the pairs that conflict, are in [Custom behavior](derives/custom_behavior.md).

```incan
@derive(Eq, Hash)
model Key[T]:
    value: T

def main() -> None:
    a: set[Key[int]] = {Key(value=1)}        # accepted
    b: set[Key[float]] = {Key(value=1.0)}    # refused: float does not implement Eq and Hash (INCAN-T0114)
```

Each of these is refused (`INCAN-T0001`):

| Declaration | Rule |
| --- | --- |
| `@derive(Debg)` | The name is not a derive. |
| `@derive(User)` where `User` is a model, class, enum or function | The name is not a derive. |
| `@derive(module)` for a module that declares no `__derives__` | The module provides no derives. |
| `@derive(Encode)` for an imported trait its module's `__derives__` does not list | The name is not a derive. |
| `@derive(Eq)` on a type that defines `__eq__` | See [Custom behavior](derives/custom_behavior.md). |
| `@derive(Copy)` on a type with a field that is not `Copy` | See [Copy](derives/copying_default.md#copy). |
| `@derive(Eq)`, or any derive, on a type with a field, payload or underlying type that does not meet the derive's **Requires** entry, such as a `float` field | See the derive's page in the [catalog](#derive-catalog). A derive's requirements include those of the derives it implies. |
| `@derive(PartialOrd)` on a type that provides no `PartialEq` | See [PartialOrd](derives/comparison.md#partialord). |
| `@derive(Default)` on an enum | See [Default](derives/copying_default.md#default). |
| `@derive(Validate)` on a class, enum or newtype | See [Validate](derives/validation.md#validate). |

## Decorators (`@staticmethod`, `@classmethod`, `@requires`) {#decorators-staticmethod-requires}

`@derive(...)` is specified [above](#derive), and `@requires(...)` under [Traits](#requires-adopter-contract). User-defined decorators are in [Decorators](language.md#decorators); removed Rust facade forms and their migrations are in [Rust interop](../how-to/rust_interop.md#migrate-retired-rust-facades).

### `@staticmethod`

- Applies to methods of `class`, `model`, `enum` and `newtype` declarations.
- The method has no `self` or `mut self` parameter; one is refused (`INCAN-T0001`).
- Its first declared parameter is an ordinary parameter and may use `mut`.
- It is called on the type, `TypeName.method(...)`. A call through an instance is refused (`INCAN-T0001`).
- A static method and a field may share a name: `TimeDelta.days(7)` calls the method and `delta.days` reads the field.
- A generic static method may return `Self`; `Box[int].make(1)` fixes the owner's type arguments.
- `Self` is a call head wherever it is a type: in a type's own methods, `Self.make(...)` calls that type's static method, and in a trait's default method it calls the adopter's member, as in `Self.__reconstruct__(source)`.
- A Rust-backed static method has an ordinary Incan body that calls a directly imported Rust function.

```incan
class Temperature:
    pub celsius: float

    @staticmethod
    pub def from_fahrenheit(f: float) -> Temperature:
        return Temperature(celsius=(f - 32.0) / 1.8)

def main() -> None:
    t = Temperature.from_fahrenheit(98.6)
    println(t.celsius)
```

### `@classmethod`

- Applies to methods of `class`, `model`, `enum` and `newtype` declarations.
- Form: `def name(cls, params) -> Return:` under `@classmethod`. The leading `cls` parameter may be left out.
- It is called on the type, `TypeName.method(...)`. A call through an instance is refused (`INCAN-T0001`).
- In a class method of a `model` or `class`, `cls` is the declaring type, and `cls(field=value, ...)` constructs it. In a class method of an `enum` or `newtype`, a use of `cls` is refused (`INCAN-T0001`).
- `Self` in its signature, and the type `cls(...)` constructs, is the declaring type with the call site's type arguments.

```incan
class Box[T with Clone]:
    pub value: T

    @classmethod
    pub def make(cls, value: T) -> Self:
        return cls(value=value)

def main() -> None:
    boxed = Box[int].make(1)   # accepted: Self is Box[int]
    println(str(boxed.value))
    again = boxed.make(2)      # refused: a class method is called on the type (INCAN-T0001)
```

## Generic instance methods

- A method of a `class`, `model`, `trait`, `enum` or `newtype` may declare type parameters after its name: `def name[T, U with Trait](...)`.
- A method's type parameters are scoped to that method. The enclosing type's parameters and the method's own may appear in the same signature.
- A trait method may be generic, whether it is required or has a default body.

```incan
model Shelf[U]:
    item: U

    def swap[T with Clone](self, value: T) -> T:   # accepted: T is scoped to swap
        return value

trait Echo:
    def echo[T with Clone](self, value: T) -> T:
        return value
```

### Bounds of instantiated types

A bound on a type parameter of a model, class, enum or newtype (`model Stream[R with Clone]`) applies to every instantiation of that type. A function, method, model, class, enum or newtype that instantiates it with one of its own type parameters (in a parameter, return, field, payload or underlying type, or in the type of an expression in a body) must declare the same bound on that type parameter, or a bound that implies it (`Copy` implies `Clone`). Otherwise the declaration is refused with `INCAN-T0001`.

```incan
model Stream[R with Clone]:
    item: R

def consume[T with Clone](stream: Stream[T]) -> int:   # accepted
    return 1

def consume_any[T](stream: Stream[T]) -> int:          # refused: T does not declare Clone (INCAN-T0001)
    return 1

def wrap[T](value: T) -> int:                           # refused: Stream(item=value) needs T with Clone (INCAN-T0001)
    stream = Stream(item=value)
    return 1
```

A function or method acquires the bounds required by a trait in its parameter or return type when the trait is instantiated with the callable's own type parameter. The bounds hold in the body and apply to the type argument at each call.

```incan
trait DataSet[T with Clone]:
    def item(self) -> T: ...

trait BoundedDataSet[T with Clone] with DataSet[T]:
    def bound(self) -> T: ...

def upcast[T](value: BoundedDataSet[T]) -> DataSet[T]:
    return value
```

### Operations on a type parameter

- A function or method body applies these to values of its own type parameter `T` without a declared bound: `==`, `!=`, `<`, `<=`, `>`, `>=`, `+`, `-` and `*`; `{value:?}`; `.clone()`; copying a `T` into a `list[T]` with `append`; reading a `T` out of a `list[T]` by index or slice, or out of a `dict[K, T]` by key; testing membership in a `list[T]` with `in` or `not in`; using a `T` as a `set` element or `dict` key; and passing a `T` to a generic function or method that does one of these. A default trait method can also infer `Clone` on an enclosing trait parameter. A type that adopts the trait and uses the default must supply a cloneable argument. A transfer does not require `Clone`, and an override does not inherit the default body's requirement.
- Passing a callable's own type parameter to a function or method of the same project supplies the callee's `Clone` and `Debug` requirements and its declared `PartialEq`, `PartialOrd`, `Eq`, and `Hash` bounds. The same applies to the standard arithmetic bounds `Add[T, T]`, `Sub[T, T]`, and `Mul[T, T]`, where both arguments of the trait are the callee's type parameter. The supplied bound applies when a call binds that parameter to a concrete type. A caller in another package declares the bound on its own type parameter.
- A comprehension, `sorted()` call or spread that keeps its source collection and copies elements of a type parameter needs a `Clone` bound on that parameter; without one it is refused with a message naming the parameter.
- A call's type argument provides each operation the body applies to its type parameter. A type argument that does not implement `Eq` and `Hash`, for a type parameter used as a set element or dict key, is refused (`INCAN-T0114`, see [Set elements and dict keys](derives/comparison.md#set-elements-and-dict-keys)).
- A call whose type argument supplies the element type of a list membership test requires [`PartialEq`](derives/comparison.md#partialeq) for that argument. A type argument without it is refused at the call. The requirement follows the type parameter through generic calls, including a call to a compiled library.
- A built-in number satisfies `Add[T, T]`, `Sub[T, T]`, or `Mul[T, T]` when the corresponding operation on two values of `T` produces `T`. The bound and the expression use the same numeric type rules.
- Inside the function, method, model, class, enum or newtype that declares it, a type parameter `T` is one type the declaration does not choose. Where a `T` is expected, as a returned, bound, assigned, appended, yielded or passed value, alone or inside a `list[T]`, `dict[K, T]`, `Option[T]` or `Result[T, E]`, a value of a concrete type (`0`, `"s"`) or of another type parameter is refused (`INCAN-T0001`). A value of `T` and a `&T` are accepted. A call binds its callee's own type parameters from its arguments, so `ident(0)` for `def ident[U](x: U) -> U` is accepted in such a body.
- In the same declaration, a value of `T` is not a value of a concrete type. Where an `int`, a `str`, a model, a collection of another element type, a function type or a union with no `T` member is expected, a value of `T` is refused (`INCAN-T0001`): `return x` for an `int` result of `def f[T](x: T)`. Where a trait is expected, a value of `T` is accepted when a bound of `T` names that trait or a subtrait of it, and refused otherwise (`INCAN-T0001`). A `Callable[S]` bound preserves the concrete type of each supplied value.
- A method call on a value of `T` calls a method that the trait of one of its bounds, or a supertrait of that trait, declares, or `.clone()`. Any other method call is refused (`INCAN-T0001`), under a builtin trait's bound too: `x.to_string()` for `T with Display`. Under a bound on a Rust trait, a method call is accepted, and the Rust trait decides whether it builds.
- Static lookup through a Rust-bounded type parameter, such as `T.default()` for `T with Default`, is refused at the call (`INCAN-T0158`). Name the declaring Rust trait and provide an expected result type, such as `value: T = Default.default()`, or name a concrete native type. This restriction does not apply to a method call on a value of `T`.
- Displaying a value of a type parameter (`{value}`, `str(value)`, `print(value)`) needs a `Display` bound, an `Error` bound, or a bound whose trait supplies `__str__`. Without one it is refused (`INCAN-T0103`, see [Display](strings.md#display)).
- `/`, `//`, `%` and `**` on values of a type parameter are specified in [Numeric semantics](numeric_semantics.md#operators).
- A generic function or method of a compiled library needs of its type arguments the bounds it declares, and `Eq` and `Hash` of a type parameter its body uses as a set element or dict key. A caller in another package that passes its own type parameter to it declares on that parameter what the library function's body needs of it: `def head[T with Clone](items: list[T]) -> T: return first(items)` for a library `first` that returns `items[0]`. A type parameter passed where the library function uses it as a set element or dict key, without `with (Eq, Hash)`, is refused (`INCAN-T0114`).

```incan
def first[K](items: list[K]) -> K:                   # accepted
    return items[0]

def rest[K](items: list[K]) -> list[K]:              # accepted
    return items[1:]

def lookup[V](table: dict[str, V], key: str) -> V:   # accepted
    return table[key]

def head[T](items: list[T]) -> T:                    # accepted
    return first(items)

def same[T](a: T, b: T) -> bool:                     # accepted
    return a == b

def unique[T](items: list[T]) -> set[T]:             # accepted
    return set(items)

def show[T](value: T) -> str:
    return f"{value}"                                # refused: T has no Display bound (INCAN-T0103)

model Plain:
    x: int

def main() -> None:
    kinds = unique([Plain(x=1)])                     # refused: Plain does not implement Eq and Hash (INCAN-T0114)
```

### Call-site type arguments

Type arguments may be written at the call site, in square brackets after the function or method name:

- Function: `callee[type_args](value_args...)`
- Method: `receiver.method[type_args](value_args...)`

Rules:

- `type_args` is comma-separated. Each entry is a type or `_`.
- With brackets, the number of entries equals the callee's number of type parameters; `_` entries count. `decode_rows[Order](...)` is refused for a two-parameter callee; `decode_rows[Order, _](...)` is accepted.
- An explicit entry fixes its type parameter. A `_` entry is inferred from the value arguments. A type parameter that stays unresolved is refused (`INCAN-T0001`).
- Without brackets, every type parameter is inferred.
- A call written as a statement, on its own line or as an arm of a `match` written as one, discards its value: a type parameter that no parameter names and nothing else fixes takes `None` there, so `fail_t("bad")` on its own line is `fail_t[None]("bad")`. Where the value is used, such a call is refused (`INCAN-T0001`).
- The arguments that bind one type parameter bind it to one type. Arguments of numeric types bind it to the type the others widen to (see [Assignment between numeric types](numeric_semantics.md#assignment-between-numeric-types)), in any order, and the narrower values are widened to it: `pick(small, wide)` for an `i8` value `small` and an `int` value `wide` binds `T` to `int`. Arguments of types that do not widen to one are refused (`INCAN-T0001`): `take(1, "s")` for `def take[T](x: T, y: T)`. The fields of a generic model's or class's constructor follow the same rule.
- A type parameter that an `Ok(...)` or `Err(...)` argument leaves open, and no other argument fixes, is settled as for a constructor bound to a local: the enclosing function's `Result` side, or `None`. The type parameter's bounds hold of the settled type: `first(Err(3))` for `def first[T with Display](r: Result[T, int])` in a function that returns no `Result` is refused (`INCAN-T0103`).
- Every type parameter is fixed by an explicit type argument, a value argument, the expected type, the `Result` side above, or a contextual use of the call result, such as a decorator factory applied to a function. An argument can fix another parameter through a unique instantiation of its declared trait bound. A call with a parameter still unresolved is refused (`INCAN-T0001`). Write the type argument or annotate the result when its type depends on that parameter.
- When every argument that names an open type parameter is `None` or a payload-free variant of a generic enum, and the expected type does not fix that parameter, the call is refused (`INCAN-T0001`). A type parameter with a bound on a source or standard-library trait is also refused when its arguments are built from literals that leave it open and the expected type does not fix it.
- A generic model's or class's constructor fields and a generic enum variant's payloads fix the type's parameters as arguments do, and a type argument written on the type fixes its parameter. A construction with no expected type that names the type, whose fields or payloads leave one of the type's parameters unfixed, is refused (`INCAN-T0001`).
- Refused under these rules, each with no expected type: `show(None)` for `def show[T with Display](o: Option[T])`; `maybe(None)` for `def maybe[T](value: Option[T])`; `make()` for `def make[T with Display]() -> list[T]`; `label(Slot.Vacant)` for `def label[T](slot: Slot[T])`, where `Vacant` is a payload-free variant of `enum Slot[T]`; `RecordId(serial=1)` for `model RecordId[T]` whose only field is `serial: int`; and `RecordState.Deleted(Tombstone(serial=1))` for `enum RecordState[T]` whose `Deleted` payload is a `Tombstone`.
- Brackets are accepted on direct calls of Incan functions and methods, and on a type-associated Rust call `Type.method[T](...)` whose receiver declares only type parameters. They are refused (`INCAN-T0001`) on builtin calls such as `len[int](...)`, on functions imported from Rust, on a callee reached through a variable (`read = session.read_csv; read[Order](...)`), and on a Rust receiver with const parameters.

```incan
def pair[A, B](first: A, second: B) -> tuple[A, B]:
    return (first, second)

def main() -> None:
    a = pair(1, "x")              # accepted: A and B inferred
    b = pair[int, str](1, "x")    # accepted
    c = pair[int, _](1, "x")      # accepted: B inferred
    d = pair[int](1, "x")         # refused: pair has two type parameters (INCAN-T0001)
    e = len[int]([1])             # refused: brackets on a builtin call (INCAN-T0001)
```

### Bounds that name a prelude trait

A trait the standard prelude exports, such as `Add`, bounds a type parameter without an import: `def total[T with Add[T, T]](a: T, b: T) -> T` checks as written. A local or imported declaration of the same name takes precedence over the prelude's trait.

### Bounds that name a type

- A `with` bound may name a type instead of a trait: a builtin type in either spelling (`int` or `Int`), or a model, class, enum, newtype or type alias, declared or imported. Only that type satisfies the bound; an alias of a type satisfies a bound on its target. Any other type argument is refused (`INCAN-T0001`).
- Overloads that differ only in such a bound are selected by the explicit type argument, directly or through an alias of the function.
- A name that is a trait keeps its trait meaning, so a type never stands in for a trait of the same name.

```incan
model Col:
    name: str

model IntCol:
    src: str

model FloatCol:
    src: str

def cast[T with Int](expr: Col) -> IntCol:
    return IntCol(src=expr.name)

def cast[T with Float](expr: Col) -> FloatCol:
    return FloatCol(src=expr.name)

safe_cast = alias cast

def main() -> None:
    a = cast[Int](Col(name="a"))          # accepted: a is IntCol
    b = safe_cast[float](Col(name="b"))   # accepted: b is FloatCol
    c = cast[str](Col(name="c"))          # refused: no overload is bound to str (INCAN-T0001)
```

## Traits (authoring)

- A trait declares methods. A required method is a signature with no body (`def render(self) -> str`, or with `: ...`); a default method has a body.
- A `model`, `class`, `enum`, `newtype` or `rusttype` adopts a trait with `with TraitName`, and declares in its body each required method that no default method supplies. An adopter without one is refused (`INCAN-T0001`).
- A trait adopts other traits the same way, and adoption is transitive: an adopter of `OrderedCollection[T]` also adopts `Collection[T]`.
- A trait is never constructed: `TraitName(...)` is refused (`INCAN-T0001`).
- A trait used as a type (`values: Collection[int]`) accepts any adopter of that trait instantiation.
- A bound `T with Trait[...]` is satisfied by a type that adopts that trait instantiation, directly or through a supertrait.
- A default method's body resolves the names it uses in the trait's module: a type, an enum variant or a function that the trait's module declares or imports, private functions included, whether or not the adopting module imports it.
- A trait imported through a module that re-exports it (`pub from shapes import Measured` in `geometry`, then `from geometry import Measured`) is the trait its declaring module declares: `with Measured` adopts `shapes.Measured`, its default methods included.
- A subtrait may give a compatible default body to a method its supertrait requires. An adopter of the subtrait satisfies the supertrait requirement with that default, and has one method of that name.
- An adopter of a trait that a `pub::` package declares, in another package, declares each method the trait gives a default body: a package publishes its traits' method signatures, not their default bodies. An adopter without one is refused (`INCAN-T0001`).

```incan
trait Describable:
    def describe(self) -> str:
        return "An object"

class Product with Describable:
    name: str

trait Collection[T]:
    def first(self) -> T

trait OrderedCollection[T] with Collection[T]:
    def sorted(self) -> Self

def first_item(values: Collection[int]) -> int:
    return values.first()

def require_ordering[T with OrderedCollection[int]](values: T) -> T:
    return values
```

### Multiple instantiations of one generic trait

- A type may adopt one generic trait several times with different type arguments: `with Convert[int], Convert[float]`.
- Each method that shares a name satisfies a different instantiation.
- Two identical instantiations are refused (`INCAN-T0001`).
- Two methods with the same name are refused (`INCAN-T0001`) unless each satisfies a distinct instantiation of one generic trait, or names its trait with `for TraitName`.

```incan
trait Convert[T]:
    def convert(self) -> T: ...

model Reading with Convert[int], Convert[float]:   # accepted
    value: int

    def convert(self) -> int:
        return self.value

    def convert(self) -> float:
        return 1.0
```

#### Dispatch from argument types

A call selects the instantiation whose method parameter types match the argument types, named arguments included.

```incan
trait Reader[T]:
    def read(self, key: T) -> str: ...

model Source with Reader[str], Reader[int]:
    name: str

    def read(self, key: str) -> str:
        return key

    def read(self, key: int) -> str:
        return str(key)

def main() -> None:
    source = Source(name="events")
    by_name = source.read("latest")   # accepted: selects Reader[str]
    by_index = source.read(0)         # accepted: selects Reader[int]
    by_key = source.read(key=0)       # accepted: selects Reader[int]
```

#### Dispatch from an expected return type

When the arguments do not select one instantiation, the expected result type does: an annotated binding, a parameter the result is passed to, or an annotated return. With no expected type, the call is refused as ambiguous (`INCAN-T0001`).

```incan
def main() -> None:
    reading = Reading(value=1)
    as_float: float = reading.convert()   # accepted: selects Convert[float]
    as_int: int = reading.convert()       # accepted: selects Convert[int]
    value = reading.convert()             # refused: no expected result type (INCAN-T0001)
```

#### Generic bounds with trait type arguments

A bound may carry trait type arguments. `T with Serializable[F]` requires `T` to adopt `Serializable` instantiated with `F`.

```incan
trait Serializable[F]:
    def serialize(self, format: F) -> bytes: ...

model JsonFormat:
    name: str

model Event with Serializable[JsonFormat]:
    message: str

    def serialize(self, format: JsonFormat) -> bytes:
        return b"{}"

def encode[F, T with Serializable[F]](value: T, format: F) -> bytes:
    return value.serialize(format)

def main() -> None:
    encoded = encode[JsonFormat, Event](Event(message="created"), JsonFormat(name="json"))   # accepted
```

#### Enum adopters

An enum adopts generic traits under the same rules as a model or class.

```incan
trait Label[T]:
    def label(self) -> T: ...

enum Token with Label[str], Label[int]:
    Identifier(str)
    Number(int)

    def label(self) -> str:
        return "token"

    def label(self) -> int:
        return 1

def main() -> None:
    token: Token = Token.Number(1)
    text: str = token.label()   # accepted
    code: int = token.label()   # accepted
```

#### Method-level trait targets

`def name(params) for TraitName -> Return:` declares which adopted trait the method satisfies. The target is not part of the return type.

```incan
trait ToInt:
    def convert(self) -> int: ...

trait ToStr:
    def convert(self) -> str: ...

type Value = newtype int with ToInt, ToStr:
    def convert(self) for ToInt -> int:
        return self.0

    def convert(self) for ToStr -> str:
        return str(self.0)
```

#### Rejected cases

```incan
model BadReading with Convert[int], Convert[int]:   # refused: identical instantiations (INCAN-T0001)
    value: int

model Parser:
    def parse(self, value: str) -> str:
        return value

    def parse(self, value: int) -> str:              # refused: same name without distinct instantiations (INCAN-T0001)
        return str(value)

trait ReadsInt:
    def read(self, value: int) -> int: ...

trait ReadsStr:
    def read(self, value: str) -> str: ...

model Source with ReadsInt, ReadsStr:
    def read(self, value: int) -> int:
        return value

    def read(self, value: str) -> str:               # refused: unrelated traits share the name without `for` targets (INCAN-T0001)
        return value
```

### Rust traits on a class

A `class` adopts a trait imported with `from rust::...` the same way: `class Hooks with Callbacks`.

- The class and the trait are concrete: neither has type parameters, and the trait declares only methods, no associated types or constants. Otherwise the adoption is refused (`INCAN-T0001`).
- Each class method named like a trait method implements it. It is an instance method with a body and without type parameters; another method of that name is refused (`INCAN-T0001`). A method with a `for` target naming another trait implements only that trait.
- A trait method the class does not declare keeps the trait's default.
- Rust checks the implementation when the program is built. A missing required method (`E0046`) or a method whose receiver or signature differs from the trait's (`E0053`) refuses the build.
- A class value passes to a Rust parameter that takes a reference to a trait object (`&dyn Trait`, `&mut (dyn Trait + Send)`) by a borrow of the value. A mutable borrow needs a `mut` binding; another binding is refused (`INCAN-T0001`). A Rust value passes the same way when its type implements the trait.
- Every bound of the trait object holds: implementing the principal trait does not make a class `Send` or `Sync`. A build where the value cannot convert to the object, for example a class holding an `Rc`, is refused.

A native struct field whose type a program cannot hold stays opaque: reading or writing it, or constructing the struct, is refused when the program is built. The struct's other fields stay usable.

The host API used below declares `trait Callbacks { fn config(&mut self, _config: &mut Config) {} }`, `struct Config { pub flags: Vec<String> }` and `fn run(callbacks: &mut (dyn Callbacks + Send))`.

```incan
from rust::host import Callbacks, Config, run

class Hooks with Callbacks:
    calls: int = 0
    flag: str

    def config(mut self, mut config: BorrowedMut[Config]) -> None:
        self.calls += 1
        config.flags.append(self.flag)

def main() -> None:
    mut hooks = Hooks(flag="first")
    run(hooks)        # accepted: lends hooks as &mut (dyn Callbacks + Send)
    shared = Hooks(flag="second")
    run(shared)       # refused: needs a mutable borrow (INCAN-T0001)
```

### `@requires(...)` (adopter contract)

`@requires(field_a: TypeA, field_b: TypeB)` on a trait names fields that every model or class adopter declares, with compatible types.

- An adopter that lacks a required field, or declares it with an incompatible type, is refused (`INCAN-T0001`).
- An `enum` or `newtype` that adopts a trait with `@requires(...)` is refused (`INCAN-T0001`).
- A default method of the trait reads `self.field` only for a field named in `@requires(...)`; another field is refused (`INCAN-T0001`). Changing a field needs `mut self`; a change through `self` is refused (`INCAN-T0102`).
- An adopter of a subtrait meets the `@requires(...)` of every supertrait.

```incan
@requires(name: str)
trait Loggable:
    def log(self, msg: str) -> None:
        println(f"[{self.name}] {msg}")

class Service with Loggable:   # accepted: declares name: str
    name: str

@requires(count: int)
trait Counter:
    def bump(mut self) -> None:
        self.count += 1
```

### `mut` parameters of trait methods

A `mut` parameter of a trait method, required or default, and of each method that implements it, follows the rules of [`mut` parameters](functions.md#mut-parameters):

- A parameter of type `int`, `float` or `bool`, or an alias of one, is the method's own copy.
- A parameter of any other type, except a Rust type, `*args` and `**kwargs`, shows the method's changes to the caller. Assignment through the parameter replaces the caller's value. Holding the parameter in another name or value is refused (`INCAN-T0001`). The argument of a call that changes it is a `mut` binding or parameter, `self` in a `mut self` method, a field of one of those, or a temporary; another argument is refused (`INCAN-T0117`).
- A method call through a type parameter's bound, on `self` in a default method, or on a trait-typed value changes such a parameter, whichever method runs.

```incan
trait Grower:
    def grow(self, mut items: list[int]) -> int:
        items.append(1)
        return len(items)

    def size(self, mut items: list[int]) -> int:
        return len(items)

model Plant with Grower:
    id: int

def run[T with Grower](grower: T, items: list[int]) -> int:
    return grower.size(items)            # refused: a call through a bound changes the parameter (INCAN-T0117)

def main() -> None:
    plant = Plant(id=1)
    mut kept: list[int] = [1, 2]
    fixed: list[int] = [1, 2]
    println(plant.grow(kept))            # accepted
    println(plant.grow([5]))             # accepted
    println(plant.grow(fixed))           # refused: fixed is not declared mut (INCAN-T0117)
    println(plant.size(fixed))           # accepted: size does not change the parameter
```

## See also

- [The Incan Book: Traits and derives](../tutorials/book/11_traits_and_derives.md)
- [Derives and traits (explanation)](../explanation/derives_and_traits.md)
- [How derives work](../explanation/how_derives_work.md)
- [Classes: Class methods](../explanation/models_and_classes/classes.md#class-methods-classmethod)
- [Trait dispatch and overloading](../explanation/derives_and_traits.md#trait-dispatch-and-overloading)
- [Why call-site type arguments exist](../explanation/call_site_type_arguments.md)
- [Error handling (explanation)](../explanation/error_handling.md)
