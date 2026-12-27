# Incan language reference

!!! warning "Generated file"
    Do not edit this page by hand. If it looks wrong/outdated, regenerate it from source and commit the result.

    Regenerate with: `incan build loaves/kernel/incan_lang`, then `loaves/kernel/incan_lang/target/incan/rust/debug/bin/generate_lang_reference`

## Contents

- [Keywords](#keywords)
- [Soft keywords](#soft-keywords)
- [Standard library namespaces](#standard-library-namespaces)
- [Builtin exceptions](#builtin-exceptions)
- [Builtin functions](#builtin-functions)
- [Decorators](#decorators)
- [Derives](#derives)
- [Builtin traits](#builtin-traits)
- [Operators](#operators)
- [Punctuation](#punctuation)
- [Builtin types](#builtin-types)
- [Surface constructors](#surface-constructors)
- [Surface functions](#surface-functions)
- [Built-in collection helpers](#built-in-collection-helpers)
- [Surface string methods](#surface-string-methods)
- [Surface types](#surface-types)
- [Surface methods](#surface-methods)

## Keywords

Reservation describes how a spelling is reserved: `Hard` keywords are always reserved by the lexer, `Contextual` keywords are recognized only in parser-owned syntactic positions, and `Soft` keywords are reserved after importing their activating `std.*` namespace.

| Id | Canonical | Aliases | Reservation | Activation | Category | Usage | RFC | Since | Stability |
|----|---|---|---|---|---|---|---|---|---|
| If | `if` |  | Hard | - | ControlFlow | Statement, Expression | RFC 000 | 0.1 | Stable |
| Else | `else` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Elif | `elif` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Match | `match` |  | Hard | - | ControlFlow | Statement, Expression | RFC 000 | 0.1 | Stable |
| Case | `case` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Loop | `loop` |  | Hard | - | ControlFlow | Statement, Expression | RFC 016 | 0.3 | Stable |
| While | `while` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| For | `for` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Break | `break` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Continue | `continue` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Return | `return` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Yield | `yield` |  | Hard | - | ControlFlow | Statement, Expression | RFC 001 | 0.1 | Stable |
| Pass | `pass` |  | Hard | - | ControlFlow | Statement | RFC 000 | 0.1 | Stable |
| Assert | `assert` |  | Contextual | - | ControlFlow | Statement | RFC 018 | 0.3 | Draft |
| When | `when` |  | Contextual | - | ControlFlow | Statement | RFC 114 | 0.5 | Stable |
| Def | `def` | `fn` | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Async | `async` |  | Hard | - | Definition | Modifier | RFC 000 | 0.1 | Stable |
| Await | `await` |  | Hard | - | Definition | Expression | RFC 000 | 0.1 | Stable |
| Capability | `capability` |  | Contextual | - | Definition | Statement | RFC 104 | 0.6 | Draft |
| Class | `class` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Model | `model` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Trait | `trait` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Enum | `enum` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Type | `type` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| Newtype | `newtype` |  | Hard | - | Definition | Statement | RFC 000 | 0.1 | Stable |
| With | `with` |  | Hard | - | Definition | Modifier | RFC 000 | 0.1 | Stable |
| Extends | `extends` |  | Hard | - | Definition | Modifier | RFC 000 | 0.1 | Stable |
| Pub | `pub` |  | Hard | - | Definition | Modifier | RFC 000 | 0.1 | Stable |
| Alias | `alias` |  | Contextual | - | Definition | Modifier | RFC 083 | 0.3 | Stable |
| Import | `import` |  | Hard | - | Import | Statement | RFC 000 | 0.1 | Stable |
| From | `from` |  | Hard | - | Import | Statement | RFC 000 | 0.1 | Stable |
| As | `as` |  | Hard | - | Import | Modifier | RFC 000 | 0.1 | Stable |
| Rust | `rust` |  | Hard | - | Import | Modifier | RFC 005 | 0.1 | Stable |
| Python | `python` |  | Hard | - | Import | Modifier | RFC 000 | 0.1 | Stable |
| Super | `super` |  | Hard | - | Import | Expression | RFC 000 | 0.1 | Stable |
| Crate | `crate` |  | Hard | - | Import | Expression | RFC 005 | 0.1 | Stable |
| Const | `const` |  | Hard | - | Binding | Statement | RFC 008 | 0.1 | Stable |
| Static | `static` |  | Hard | - | Binding | Statement | RFC 052 | 0.2 | Stable |
| Let | `let` |  | Hard | - | Binding | Statement | RFC 000 | 0.1 | Stable |
| Mut | `mut` |  | Hard | - | Binding | Modifier | RFC 000 | 0.1 | Stable |
| SelfKw | `self` |  | Hard | - | Binding | ReceiverOnly | RFC 000 | 0.1 | Stable |
| Cls | `cls` |  | Contextual | - | Binding | ReceiverOnly | RFC 000 | 0.2 | Stable |
| True | `true` | `True` | Hard | - | Literal | Expression | RFC 000 | 0.1 | Stable |
| False | `false` | `False` | Hard | - | Literal | Expression | RFC 000 | 0.1 | Stable |
| None | `None` |  | Hard | - | Literal | Expression | RFC 000 | 0.1 | Stable |
| And | `and` |  | Hard | - | Operator | Operator | RFC 000 | 0.1 | Stable |
| Or | `or` |  | Hard | - | Operator | Operator | RFC 000 | 0.1 | Stable |
| Not | `not` |  | Hard | - | Operator | Operator | RFC 000 | 0.1 | Stable |
| In | `in` |  | Hard | - | Operator | Operator | RFC 000 | 0.1 | Stable |
| Is | `is` |  | Hard | - | Operator | Operator | RFC 000 | 0.1 | Stable |

`loaf` is a contextual import prefix. It selects the source root before `.` or `::` at the head of an import path. In all other positions it is an identifier. See [Module paths](imports_and_modules.md#module-paths).

## Soft keywords

Soft keywords are only reserved when one of their activating `std.*` namespaces is imported.

| Id | Canonical | Activated by | Category | Usage | RFC | Since | Stability |
|---|---|---|---|---|---|---|---|

## Standard library namespaces

| Namespace | Runtime facet | Submodules | Activates soft keywords |
|---|---|---|---|
| `std.web` | `incan_std_web` | `std.web.app`, `std.web.routing`, `std.web.request`, `std.web.response`, `std.web.macros`, `std.web.prelude` | - |
| `std.data` | `incan_std_data` | - | - |
| `std.db` | - | - | - |
| `std.testing` | `incan_std_testing` | - | - |
| `std.logging` | - | - | - |
| `std.registry` | - | - | - |
| `std.telemetry` | - | `std.telemetry.core` | - |
| `std.environ` | - | - | - |
| `std.async` | `incan_std_async` | `std.async.time`, `std.async.task`, `std.async.channel`, `std.async.race`, `std.async.sync`, `std.async.prelude` | - |
| `std.interop` | - | - | - |
| `std.serde` | `incan_std_data` | `std.serde.json` | - |
| `std.json` | `incan_std_data` | - | - |
| `std.mcp` | `incan_std_data` | - | - |
| `std.toml` | - | - | - |
| `std.reflection` | - | - | - |
| `std.result` | - | - | - |
| `std.derives` | - | `std.derives.string`, `std.derives.comparison`, `std.derives.copying`, `std.derives.collection` | - |
| `std.traits` | - | `std.traits.convert`, `std.traits.ops`, `std.traits.error`, `std.traits.indexing`, `std.traits.callable`, `std.traits.prelude` | - |
| `std.math` | - | - | - |
| `std.fs` | - | `std.fs.path`, `std.fs.file`, `std.fs.locking`, `std.fs.metadata`, `std.fs.glob`, `std.fs.prelude` | - |
| `std.datetime` | - | `std.datetime.runtime`, `std.datetime.civil`, `std.datetime.civil.intervals`, `std.datetime.civil.naive`, `std.datetime.civil.offset`, `std.datetime.error`, `std.datetime.prelude` | - |
| `std.runtime` | - | `std.runtime.prelude`, `std.runtime.host`, `std.runtime.host.clock`, `std.runtime.host.env`, `std.runtime.host.fs`, `std.runtime.host.http`, `std.runtime.host.model`, `std.runtime.host.process`, `std.runtime.host.tool` | - |
| `std.graph` | - | - | - |
| `std.uuid` | - | - | - |
| `std.regex` | - | `std.regex._core`, `std.regex._replacement`, `std.regex.types`, `std.regex.prelude` | - |
| `std.collections` | `incan_std_data` | - | - |
| `std.io` | - | - | - |
| `std.encoding` | - | `std.encoding._shared`, `std.encoding.prelude`, `std.encoding.hex`, `std.encoding.base32`, `std.encoding.base64`, `std.encoding.base85`, `std.encoding.base58`, `std.encoding.bech32` | - |
| `std.checksum` | - | - | - |
| `std.hash` | - | `std.hash._core`, `std.hash._hmac`, `std.hash._streaming`, `std.hash.prelude` | - |
| `std.compression` | - | `std.compression._core`, `std.compression._auto`, `std.compression.gzip`, `std.compression.zlib`, `std.compression.deflate`, `std.compression.zstd`, `std.compression.bz2`, `std.compression.lzma`, `std.compression.snappy`, `std.compression.snappy.raw`, `std.compression.brotli` | - |
| `std.tempfile` | - | - | - |
| `std.rust` | - | - | - |
| `std.builtins` | - | - | - |
| `std.features` | - | - | - |
| `std.prelude` | - | - | - |
| `std.this` | - | - | - |
| `std.vocab` | - | - | - |
| `std.primitives` | - | `std.primitives.async`, `std.primitives.async.channel`, `std.primitives.async.sync`, `std.primitives.async.task`, `std.primitives.async.time`, `std.primitives.vocab` | - |

## Builtin exceptions

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| AssertionError | `AssertionError` |  | Raised when a language assertion or std.testing assertion helper fails. | RFC 018 | 0.3 | Stable |
| ValueError | `ValueError` |  | Raised when an operation receives a value of the right type but an invalid value. | RFC 000 | 0.1 | Stable |
| TypeError | `TypeError` |  | Raised when an operation receives a value of an inappropriate type. | RFC 000 | 0.1 | Stable |
| ZeroDivisionError | `ZeroDivisionError` |  | Raised when dividing or taking modulo by zero. | RFC 000 | 0.1 | Stable |
| IndexError | `IndexError` |  | Raised when an index is out of bounds (e.g. string/list indexing) or when calling `list.pop()` on an empty list. | RFC 000 | 0.1 | Stable |
| KeyError | `KeyError` |  | Raised when a dict key is missing. | RFC 000 | 0.1 | Stable |
| JsonDecodeError | `JSONDecodeError` |  | Raised when parsing JSON fails. | RFC 000 | 0.1 | Stable |

### Examples

Only exceptions with examples are listed here.

#### `AssertionError`

```incan
def main() -> None:
    assert 1 == 2, "math broke"

```

Panics at runtime with `AssertionError: math broke`.

#### `ValueError`

```incan
def main() -> None:
    print("abc"[0:3:0])  # step 0

```

Panics at runtime with `ValueError: slice step cannot be zero`.

```incan
def main() -> None:
    _ = int("abc")

```

Panics at runtime with `ValueError: cannot convert 'abc' to int`.

```incan
def main() -> None:
    _ = float("abc")

```

Panics at runtime with `ValueError: cannot convert 'abc' to float`.

```incan
def main() -> None:
    assert int("1_000") == 1000
    assert float("1_000.50") == 1000.5

```

Numeric strings accept `_` only between digits. Invalid placement raises the canonical `ValueError` with the original input spelling.

```incan
def main() -> None:
    for i in range(0, 5, 0):
        print(i)

```

Panics at runtime with `ValueError: range() arg 3 must not be zero`.

#### `TypeError`

```incan
def main() -> None:
    _ = json_stringify(nan)

```

Panics at runtime with a `TypeError: ... is not JSON serializable` message.

#### `ZeroDivisionError`

```incan
def main() -> None:
    print(1 / 0)

```

Panics at runtime with `ZeroDivisionError: division by zero`.

#### `IndexError`

```incan
def main() -> None:
    print("a"[99])

```

Panics at runtime with `IndexError: ...`.

```incan
def main() -> None:
    xs: list[int] = [1, 2, 3]
    print(xs[99])

```

Panics at runtime with `IndexError: index 99 out of range for list of length 3`.

```incan
def main() -> None:
    mut xs: list[int] = []
    _ = xs.pop()

```

Panics at runtime with `IndexError: pop from empty list`.

#### `KeyError`

```incan
def main() -> None:
    d: Dict[str, int] = {"a": 1}
    print(d["b"])

```

Panics at runtime with `KeyError: 'b' not found in dict`.

#### `JsonDecodeError`

```incan
from std.serde.json import Deserialize

@derive(Deserialize)
model User:
    name: str

def main() -> None:
    bad: str = "{"
    match User.from_json(bad):
        case Ok(u): print(u.name)
        case Err(e): print(e)

```

`from_json` returns `Result[T, str]`; on failure the error string is prefixed with `JSONDecodeError: ...`.

## Builtin functions

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Print | `print` | `println` | Print values to stdout. | RFC 000 | 0.1 | Stable |
| Len | `len` |  | Return the length of a collection/string. | RFC 000 | 0.1 | Stable |
| Sum | `sum` |  | Sum a numeric iterable/collection. | RFC 000 | 0.1 | Stable |
| Min | `min` |  | Return the minimum element of a collection. | RFC 000 | 0.1 | Stable |
| Max | `max` |  | Return the maximum element of a collection. | RFC 000 | 0.1 | Stable |
| Str | `str` |  | Convert a value to a string. | RFC 000 | 0.1 | Stable |
| Int | `int` |  | Convert a value to an integer. | RFC 000 | 0.1 | Stable |
| Float | `float` |  | Convert a value to a float. | RFC 000 | 0.1 | Stable |
| Bool | `bool` |  | Convert a value to a boolean. | RFC 000 | 0.1 | Stable |
| Abs | `abs` |  | Absolute value (numeric). | RFC 000 | 0.1 | Stable |
| Range | `range` |  | Create a range of integers. | RFC 000 | 0.1 | Stable |
| Enumerate | `enumerate` |  | Enumerate an iterable into (index, value) pairs. | RFC 000 | 0.1 | Stable |
| Zip | `zip` |  | Zip iterables element-wise into tuples. | RFC 000 | 0.1 | Stable |
| Sorted | `sorted` |  | Return a sorted copy of a collection. | RFC 000 | 0.1 | Stable |
| ReadFile | `read_file` |  | Read a file from disk into a string/bytes. | RFC 000 | 0.1 | Stable |
| WriteFile | `write_file` |  | Write a string/bytes to a file on disk. | RFC 000 | 0.1 | Stable |
| JsonStringify | `json_stringify` |  | Serialize a value to JSON. | RFC 000 | 0.1 | Stable |
| IsInstance | `isinstance` |  | Test whether a value is an instance of a type and narrow union branches. | RFC 029 | 0.3 | Stable |

## Decorators

User-defined decorators are accepted on top-level `def` and `async def` declarations and on instance methods. A decorator is a callable value: it receives the decorated callable, and the declared name binds the callable it returns.

```incan
def parse(value: int) -> int:
    return value

def as_int(func: Callable[(int) -> str]) -> Callable[(int) -> int]:
    return parse

@as_int
def label(value: int) -> str:
    return "value"

def main() -> None:
    result = label(1)  # result: int
```

| Rule | Contract |
| --- | --- |
| Order | Stacked decorators apply bottom-up: the decorator nearest `def` receives the declared function, and each decorator above it receives the result of the one below. |
| Factories | `@name(args)` calls `name(args)` and applies the callable that call returns as the decorator. |
| Binding type | The declared name has the type the decorator returns for the decorated callable. Checked API metadata and imports see that type. |
| Initialization | A nongeneric function is decorated once during module initialization. A generic function is decorated on the first call to each closed instance, once per instance, including when its signature uses type parameters. Explicit and inferred type arguments select the same instance. Concurrent calls wait for initialization; recursive initialization of the same instance is refused, and failed initialization may be retried. |
| Generic decorators | A decorator or factory generic over the whole callable, `(F) -> F`, has `F` inferred from the decorated function, so the binding keeps the decorated function's signature. A factory call accepts explicit type arguments: `@registered[(str) -> ColumnExpr]("incql.functions.col")`. |
| `__name__` | The callable a decorator receives has `__name__: str`, the decorated declaration's source name. |
| Refusals | `INCAN-T0001`: a decorator that is not callable, a factory call that does not return a callable, a decorator result that is not callable, a decorated callable of a type the decorator does not accept, a type-valued factory argument such as `@name(int)`, and a user-defined decorator on a class, model, trait, enum, newtype, field, alias or module declaration. |

```incan
def registered[F](function_ref: str) -> Callable[(F) -> F]:
    return (func) => func

@registered("incql.functions.col")
pub def col(name: str) -> ColumnExpr:  # col: (str) -> ColumnExpr
    return ColumnExpr(name=name)
```

### Method decorators

A method decorator receives the method as a callable with the receiver first, spelled the way the method spells it. A function a decorator returns in the method's place declares the receiver the same way:

| Method                                  | Decorator shape         | Function returned in the method's place     |
| --------------------------------------- | ----------------------- | ------------------------------------------- |
| `def label(self, value: int) -> str`    | `(Box, int) -> str`     | `def parse(box: Box, value: int) -> int`    |
| `def bump(mut self, value: int) -> int` | `(mut Box, int) -> int` | `def grow(mut box: Box, value: int) -> int` |

- `mut` in a function type marks a parameter whose changes reach the caller: a `mut` parameter of any type except `int`, `float` or `bool` (also through a type alias), a Rust type, and `*args` or `**kwargs`. An `int`, `float` or `bool` parameter is the function's own copy and is not marked. See [`mut` parameters](functions.md#mut-parameters).
- The receiver's marker matches the method in every shape of the decorator chain and on the function returned in the method's place; a mismatch is refused with `INCAN-T0001`.
- A receiver written as a borrow, `Borrowed[Box]` or `BorrowedMut[Box]`, in those positions is refused with `INCAN-T0110`.
- The compiler decides how the receiver is passed to the decorator's shapes and to the function returned in the method's place.

A decorator of a `self` method whose shapes name the receiver is refused with `INCAN-T0116` unless all of these hold:

- the decorator, or the factory that produces it, is a function declared in the method's module and applied by name;
- the shapes that name the receiver are written as callable types, not through a type alias;
- each `return` of a factory returns a decorator declared in the module, by name, and each `return` of a decorator returns the callable it accepts or a function declared in the module, by name;
- a decorator uses the callable it accepts only to return it: it does not call it, store it or pass it on;
- none of those functions is declared `pub`, and none serves as more than one of factory, decorator and returned function;
- the decorator and the factory are used only as decorators of `self` methods, and a function returned in the method's place is used only by being returned there or called directly in its module.

A decorator generic over the whole callable, such as `(F) -> F`, and the decorator chain of a `mut self` method are not subject to these conditions.

Tasks: [Write decorators](../how-to/decorators.md). Rationale for the receiver spelling: [Decorated methods](../explanation/rust_shaped_confidence.md#decorated-methods).

### Compiler-owned decorators

Class, model, trait, enum, newtype, field, alias and module declarations accept only the compiler-owned decorators below. Each has the behavior its row describes.

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Derive | `@derive` |  | Derive common trait implementations. | RFC 000 | 0.1 | Stable |
| RustDerive | `@rust.derive` |  | Declare a Rust derive path required by a derivable Incan trait. | RFC 024 | 0.3 | Stable |
| Marker | `@marker` |  | Declare checked runner semantics for a std.testing marker. | RFC 171 | 0.6 | Stable |
| CBinding | `@c.binding` | `@std.interop.c.binding` | Declare a checked C ABI binding class. | RFC 116 | 0.5 | Stable |
| NoImplicitCoercion | `@no_implicit_coercion` |  | Disable RFC 017 implicit newtype coercion for this type. | RFC 017 | 0.3 | Stable |
| StaticMethod | `@staticmethod` |  | Mark a method as static (no self receiver). | RFC 000 | 0.1 | Stable |
| ClassMethod | `@classmethod` |  | Mark a method as a class method (no implicit self receiver). | RFC 000 | 0.2 | Stable |
| Requires | `@requires` |  | Declare required fields for trait default methods. | RFC 000 | 0.1 | Stable |
| Describe | `@std.registry.describe` |  | Attach a compiler-checked typed registry descriptor to a declaration. | RFC 113 | 0.5 | Stable |
| ProviderOperation | `@provider_operation` |  | Attach one checked RFC 104 capability requirement to a provider function. | RFC 104 | 0.6 | Stable |
| MadePrivate | `@made_private` |  | Describe the supported replacement for a declaration that used to be public. | RFC 150 | 0.6 | Stable |

## Derives

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Debug | `Debug` |  | Derive debug formatting. | RFC 000 | 0.1 | Stable |
| Display | `Display` |  | Derive user-facing string formatting. | RFC 000 | 0.1 | Stable |
| Eq | `Eq` |  | Derive equality comparisons. | RFC 000 | 0.1 | Stable |
| PartialEq | `PartialEq` |  | Derive partial equality comparisons. | RFC 000 | 0.1 | Stable |
| Ord | `Ord` |  | Derive ordering comparisons. | RFC 000 | 0.1 | Stable |
| PartialOrd | `PartialOrd` |  | Derive partial ordering comparisons. | RFC 000 | 0.1 | Stable |
| Hash | `Hash` |  | Derive hashing support (for map/set keys). | RFC 000 | 0.1 | Stable |
| Clone | `Clone` |  | Derive deep cloning. | RFC 000 | 0.1 | Stable |
| Copy | `Copy` |  | Derive copy semantics for simple value types. | RFC 000 | 0.1 | Stable |
| Default | `Default` |  | Derive a default value constructor. | RFC 000 | 0.1 | Stable |
| Validate | `Validate` |  | Enable validated construction via `TypeName.new(...)` and require a `validate(self) -> Result[Self, E]` method. | RFC 000 | 0.1 | Stable |
| Descriptor | `Descriptor` |  | Opt a model into compiler-checked structural registry descriptors. | RFC 113 | 0.5 | Stable |

## Builtin traits

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Debug | `Debug` |  | Trait for debug formatting output. | RFC 000 | 0.1 | Stable |
| Display | `Display` |  | Trait for user-facing string formatting. | RFC 000 | 0.1 | Stable |
| Eq | `Eq` |  | Trait for equality comparisons. | RFC 000 | 0.1 | Stable |
| PartialEq | `PartialEq` |  | Trait for partial equality comparisons. | RFC 000 | 0.1 | Stable |
| Ord | `Ord` |  | Trait for ordering comparisons. | RFC 000 | 0.1 | Stable |
| PartialOrd | `PartialOrd` |  | Trait for partial ordering comparisons. | RFC 000 | 0.1 | Stable |
| Hash | `Hash` |  | Trait for hashing support. | RFC 000 | 0.1 | Stable |
| Clone | `Clone` |  | Trait for cloning values. | RFC 000 | 0.1 | Stable |
| Default | `Default` |  | Trait for default value construction. | RFC 000 | 0.1 | Stable |
| From | `From` | `ConvertFrom` | Trait for conversions. | RFC 000 | 0.1 | Stable |
| Into | `Into` | `ConvertInto` | Trait for conversions. | RFC 000 | 0.1 | Stable |
| TryFrom | `TryFrom` | `ConvertTryFrom` | Trait for fallible conversions. | RFC 000 | 0.1 | Stable |
| TryInto | `TryInto` | `ConvertTryInto` | Trait for fallible conversions. | RFC 000 | 0.1 | Stable |
| Iterator | `Iterator` |  | Trait for iterator behavior. | RFC 000 | 0.1 | Stable |
| IntoIterator | `IntoIterator` |  | Trait for conversion into iterators. | RFC 000 | 0.1 | Stable |
| Error | `Error` |  | Trait for error-like values. | RFC 000 | 0.1 | Stable |
| Iterable | `Iterable` |  | Trait for values that produce iterators. | RFC 006 | 0.3 | Stable |
| Sum | `Sum` |  | Trait for values that can be produced by summing iterator items. | RFC 088 | 0.3 | Stable |
| Awaitable | `Awaitable` |  | Trait for values that can be awaited to produce a value. | RFC 039 | 0.3 | Stable |

## Operators

### Notes

- **Precedence**: Higher binds tighter (e.g. `*` > `+`). Values are relative: only their order is significant. From loosest to tightest, one level per `<`: `or` < `and` < `not` < comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `not in`, `is`, `is not`, `|>`, `<|`) < ranges (`..`, `..=`) < `|` < `^` < `&` < shifts (`<<`, `>>`) < `+`, `-` < `*`, `/`, `//`, `%`, `@` < prefix `-`, `~` < `**`.
- **Prefix operators**: `not` binds looser than the comparisons: `not a == b` is `not (a == b)`. `**` binds tighter than a prefix `-` or `~` on its left and looser than one on its right: `-x ** 2` is `-(x ** 2)`, `~x ** 2` is `~(x ** 2)`, and `2 ** -1` is `2 ** (-1)`. Prefix `-` binds like `~`.
- **Associativity**: How operators of the same precedence group (left-to-right vs right-to-left). A prefix operator is `Right`: `not not a` is `not (not a)`. `None` means the operator does not chain: `a..b..c` is refused with `INCAN-P0001`.
- **Fixity**: Whether the operator is used as a prefix unary operator or an infix binary operator.
- **KeywordSpelling**: Whether the operator token is spelled as a reserved word (e.g. `and`, `not`).

| Id | Spellings | Precedence | Associativity | Fixity | KeywordSpelling | RFC | Since | Stability |
|---|---|---:|---|---|---|---|---|---|
| Plus | `+` | 50 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Minus | `-` | 50 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Star | `*` | 60 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| StarStar | `**` | 70 | Right | Infix | false | RFC 000 | 0.1 | Stable |
| Slash | `/` | 60 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| SlashSlash | `//` | 60 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Percent | `%` | 60 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| MatMul | `@` | 60 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| PipeForward | `|>` | 40 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| PipeBackward | `<|` | 40 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Amp | `&` | 45 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Pipe | `|` | 43 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Caret | `^` | 44 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Shl | `<<` | 48 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Shr | `>>` | 48 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| Tilde | `~` | 65 | Right | Prefix | false | RFC 028 | 0.3 | Stable |
| EqEq | `==` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| NotEq | `!=` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Lt | `<` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| LtEq | `<=` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Gt | `>` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| GtEq | `>=` | 40 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| Eq | `=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| PlusEq | `+=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| MinusEq | `-=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| StarEq | `*=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| SlashEq | `/=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| SlashSlashEq | `//=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| PercentEq | `%=` | 10 | Left | Infix | false | RFC 000 | 0.1 | Stable |
| MatMulEq | `@=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| AmpEq | `&=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| PipeEq | `|=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| CaretEq | `^=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| ShlEq | `<<=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| ShrEq | `>>=` | 10 | Left | Infix | false | RFC 028 | 0.3 | Stable |
| DotDot | `..` | 42 | None | Infix | false | RFC 000 | 0.1 | Stable |
| DotDotEq | `..=` | 42 | None | Infix | false | RFC 000 | 0.1 | Stable |
| And | `and` | 25 | Left | Infix | true | RFC 000 | 0.1 | Stable |
| Or | `or` | 20 | Left | Infix | true | RFC 000 | 0.1 | Stable |
| Not | `not` | 30 | Right | Prefix | true | RFC 000 | 0.1 | Stable |
| In | `in` | 40 | Left | Infix | true | RFC 000 | 0.1 | Stable |
| Is | `is` | 40 | Left | Infix | true | RFC 000 | 0.1 | Stable |

## Punctuation

| Id | Canonical | Aliases | Category | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Comma | `,` |  | Separator | RFC 000 | 0.1 | Stable |
| Colon | `:` |  | Separator | RFC 000 | 0.1 | Stable |
| Question | `?` |  | Marker | RFC 000 | 0.1 | Stable |
| At | `@` |  | Marker | RFC 000 | 0.1 | Stable |
| Pipe | `|` |  | Marker | RFC 040 | 0.3 | Stable |
| Dot | `.` |  | Access | RFC 000 | 0.1 | Stable |
| ColonColon | `::` |  | Access | RFC 000 | 0.1 | Stable |
| Arrow | `->` |  | Arrow | RFC 000 | 0.1 | Stable |
| FatArrow | `=>` |  | Arrow | RFC 000 | 0.1 | Stable |
| Ellipsis | `...` |  | Marker | RFC 000 | 0.1 | Stable |
| LParen | `(` |  | Delimiter | RFC 000 | 0.1 | Stable |
| RParen | `)` |  | Delimiter | RFC 000 | 0.1 | Stable |
| LBracket | `[` |  | Delimiter | RFC 000 | 0.1 | Stable |
| RBracket | `]` |  | Delimiter | RFC 000 | 0.1 | Stable |
| LBrace | `{` |  | Delimiter | RFC 000 | 0.1 | Stable |
| RBrace | `}` |  | Delimiter | RFC 000 | 0.1 | Stable |

## Builtin types

### String-like

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Str | `str` | `String` | Builtin UTF-8 string type. | RFC 000 | 0.1 | Stable |
| Bytes | `bytes` |  | Builtin byte buffer type. | RFC 000 | 0.1 | Stable |
| FrozenStr | `frozenstr` | `FrozenStr` | Immutable/const-friendly string type. | RFC 009 | 0.1 | Stable |
| FrozenBytes | `frozenbytes` | `FrozenBytes` | Immutable/const-friendly bytes type. | RFC 009 | 0.1 | Stable |
| FString | `fstring` | `FString` | Formatted string result type. | RFC 000 | 0.1 | Stable |


### Numerics

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| I8 | `i8` |  | Signed 8-bit integer type. | RFC 009 | 0.3 | Stable |
| I16 | `i16` | `short`, `smallint` | Signed 16-bit integer type. | RFC 009 | 0.3 | Stable |
| I32 | `i32` | `integer` | Signed 32-bit integer type. | RFC 009 | 0.3 | Stable |
| I64 | `i64` | `int`, `bigint`, `long` | Signed 64-bit integer type. | RFC 009 | 0.3 | Stable |
| I128 | `i128` | `hugeint` | Signed 128-bit integer type. | RFC 009 | 0.3 | Stable |
| U8 | `u8` | `byte` | Unsigned 8-bit integer type. | RFC 009 | 0.3 | Stable |
| U16 | `u16` |  | Unsigned 16-bit integer type. | RFC 009 | 0.3 | Stable |
| U32 | `u32` |  | Unsigned 32-bit integer type. | RFC 009 | 0.3 | Stable |
| U64 | `u64` |  | Unsigned 64-bit integer type. | RFC 009 | 0.3 | Stable |
| U128 | `u128` |  | Unsigned 128-bit integer type. | RFC 009 | 0.3 | Stable |
| F32 | `f32` | `real`, `fp32` | 32-bit binary floating-point type. | RFC 009 | 0.3 | Stable |
| F64 | `f64` | `float`, `double`, `fp64` | 64-bit binary floating-point type. | RFC 009 | 0.3 | Stable |
| ISize | `isize` |  | Pointer-sized signed integer type. | RFC 009 | 0.3 | Stable |
| USize | `usize` |  | Pointer-sized unsigned integer type. | RFC 009 | 0.3 | Stable |
| Bool | `bool` |  | Builtin boolean type. | RFC 000 | 0.1 | Stable |


### Collections / generic bases

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| List | `List` | `list`, `Vec` | Growable list (generic sequence) type. | RFC 000 | 0.1 | Stable |
| Dict | `Dict` | `dict`, `HashMap` | Key/value map type. | RFC 000 | 0.1 | Stable |
| Set | `Set` | `set` | Unordered set type. | RFC 000 | 0.1 | Stable |
| Tuple | `Tuple` | `tuple` | Fixed-length heterogeneous tuple type. | RFC 000 | 0.1 | Stable |
| Option | `Option` | `option` | Optional value type (`Some`/`None`). | RFC 000 | 0.1 | Stable |
| Result | `Result` | `result` | Result type (`Ok`/`Err`). | RFC 000 | 0.1 | Stable |
| FrozenList | `FrozenList` | `frozenlist` | Immutable/const-friendly list type. | RFC 009 | 0.1 | Stable |
| FrozenDict | `FrozenDict` | `frozendict` | Immutable/const-friendly dict type. | RFC 009 | 0.1 | Stable |
| FrozenSet | `FrozenSet` | `frozenset` | Immutable/const-friendly set type. | RFC 009 | 0.1 | Stable |
| Generator | `Generator` | `generator` | Lazy resumable producer type. | RFC 006 | 0.3 | Stable |

## Surface constructors

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Ok | `Ok` |  | Construct an `Ok(T)` variant (Result success). | RFC 000 | 0.1 | Stable |
| Err | `Err` |  | Construct an `Err(E)` variant (Result failure). | RFC 000 | 0.1 | Stable |
| Some | `Some` |  | Construct a `Some(T)` variant (Option present). | RFC 000 | 0.1 | Stable |
| None | `None` |  | Construct a `None` variant (Option absent). | RFC 000 | 0.1 | Stable |

## Surface functions

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| SleepMs | `sleep_ms` |  | Sleep for N milliseconds. | RFC 000 | 0.1 | Stable |
| Timeout | `timeout` |  | Run an async operation with a timeout. | RFC 000 | 0.1 | Stable |
| TimeoutMs | `timeout_ms` |  | Run an async operation with a timeout in milliseconds. | RFC 000 | 0.1 | Stable |
| RaceTimeout | `race_timeout` |  | Race async work against a timeout. | RFC 000 | 0.1 | Stable |
| YieldNow | `yield_now` |  | Yield execution back to the async scheduler. | RFC 000 | 0.1 | Stable |
| Spawn | `spawn` |  | Spawn an async task. | RFC 000 | 0.1 | Stable |
| SpawnBlocking | `spawn_blocking` |  | Spawn a blocking task on a dedicated thread pool. | RFC 004 | 0.1 | Stable |
| Channel | `channel` |  | Create a bounded channel (sender, receiver). | RFC 000 | 0.1 | Stable |
| UnboundedChannel | `unbounded_channel` |  | Create an unbounded channel (sender, receiver). | RFC 000 | 0.1 | Stable |
| Oneshot | `oneshot` |  | Create a oneshot channel (sender, receiver). | RFC 000 | 0.1 | Stable |

## Built-in collection helpers

| Id | Receiver | Member | Signature | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|---|---|
| ListRepeat | `list` | `repeat` | `list.repeat[T](value: T, count: int) -> list[T]` |  | Create a list containing `count` clone-derived copies of `value`; negative counts raise `ValueError`. | RFC 069 | 0.3 | Stable |

## Surface string methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Upper | `upper` |  | Convert to uppercase. | RFC 009 | 0.1 | Stable |
| Lower | `lower` |  | Convert to lowercase. | RFC 009 | 0.1 | Stable |
| Strip | `strip` |  | Strip leading and trailing whitespace. | RFC 009 | 0.1 | Stable |
| Replace | `replace` |  | Replace occurrences of a substring. | RFC 009 | 0.1 | Stable |
| Join | `join` |  | Join an iterable/list of strings with this separator. | RFC 009 | 0.1 | Stable |
| ToString | `to_string` |  | Return a string representation (identity for strings). | RFC 009 | 0.1 | Stable |
| SplitWhitespace | `split_whitespace` |  | Split on Unicode whitespace. | RFC 009 | 0.1 | Stable |
| Split | `split` |  | Split on a separator substring. | RFC 009 | 0.1 | Stable |
| Contains | `contains` |  | Return true if the substring occurs within the string. | RFC 009 | 0.1 | Stable |
| StartsWith | `startswith` | `starts_with` | Return true if the string starts with a prefix. | RFC 009 | 0.1 | Stable |
| EndsWith | `endswith` | `ends_with` | Return true if the string ends with a suffix. | RFC 009 | 0.1 | Stable |
| Len | `len` |  | Return the length (in Unicode scalars). | RFC 009 | 0.1 | Stable |
| IsEmpty | `is_empty` |  | Return true if the length is zero. | RFC 009 | 0.1 | Stable |
| Encode | `encode` |  | Return the text encoded as bytes; only UTF-8 is supported (`encoding="utf-8"` is the default). | RFC 009 | 0.6 | Stable |

## Surface types

| Id | Canonical | Aliases | Kind | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|---|
| Mutex | `Mutex` |  | Generic | Async/runtime mutex. | RFC 000 | 0.1 | Stable |
| RwLock | `RwLock` |  | Generic | Async/runtime read-write lock. | RFC 000 | 0.1 | Stable |
| Semaphore | `Semaphore` |  | Named | Async/runtime semaphore. | RFC 000 | 0.1 | Stable |
| Barrier | `Barrier` |  | Named | Async/runtime barrier. | RFC 000 | 0.1 | Stable |
| JoinHandle | `JoinHandle` |  | Generic | Handle to a spawned task. | RFC 000 | 0.1 | Stable |
| TaskJoinError | `TaskJoinError` |  | Named | Error returned when a spawned task fails to join. | RFC 000 | 0.1 | Stable |
| RaceArm | `RaceArm` |  | Generic | Packaged async race branch. | RFC 039 | 0.3 | Stable |
| Sender | `Sender` |  | Generic | Bounded channel sender. | RFC 000 | 0.1 | Stable |
| Receiver | `Receiver` |  | Generic | Bounded channel receiver. | RFC 000 | 0.1 | Stable |
| OneshotSender | `OneshotSender` |  | Generic | Oneshot channel sender. | RFC 000 | 0.1 | Stable |
| OneshotReceiver | `OneshotReceiver` |  | Generic | Oneshot channel receiver. | RFC 000 | 0.1 | Stable |
| Vec | `Vec` |  | Generic | Rust interop `Vec<T>`. | RFC 005 | 0.1 | Stable |
| HashMap | `HashMap` |  | Generic | Rust interop `HashMap<K, V>`. | RFC 005 | 0.1 | Stable |
| App | `App` |  | Named | Web application handle for running an HTTP server. | RFC 000 | 0.1 | Stable |
| Response | `Response` |  | Named | HTTP response builder for web handlers. | RFC 000 | 0.1 | Stable |
| Html | `Html` |  | Named | HTML response wrapper for web handlers. | RFC 000 | 0.1 | Stable |
| Json | `Json` |  | Generic | JSON response/extractor wrapper for web handlers. | RFC 000 | 0.1 | Stable |
| Query | `Query` |  | Generic | Query-string extractor wrapper for web handlers. | RFC 000 | 0.1 | Stable |
| Path | `Path` |  | Generic | Path-parameter extractor wrapper for web handlers. | RFC 000 | 0.1 | Stable |
| Body | `Body` |  | Generic | Request body extractor wrapper for web handlers. | RFC 000 | 0.1 | Stable |
| Request | `Request` |  | Named | Full HTTP request access for web handlers. | RFC 000 | 0.1 | Stable |
| FieldInfo | `FieldInfo` |  | Named | Field metadata record returned by __fields__(). | RFC 021 | 0.1 | Stable |
| ValidationError | `ValidationError` |  | Named | Structured validation error used by validated newtypes. | RFC 017 | 0.3 | Stable |

## Surface methods

### float methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Sqrt | `sqrt` |  | Square root. | RFC 009 | 0.1 | Stable |
| Abs | `abs` |  | Absolute value. | RFC 009 | 0.1 | Stable |
| Floor | `floor` |  | Round down to the nearest integer (as float). | RFC 009 | 0.1 | Stable |
| Ceil | `ceil` |  | Round up to the nearest integer (as float). | RFC 009 | 0.1 | Stable |
| Round | `round` |  | Round to the nearest integer (as float). | RFC 009 | 0.1 | Stable |
| Sin | `sin` |  | Sine. | RFC 009 | 0.1 | Stable |
| Cos | `cos` |  | Cosine. | RFC 009 | 0.1 | Stable |
| Tan | `tan` |  | Tangent. | RFC 009 | 0.1 | Stable |
| Exp | `exp` |  | Exponentiation (e^x). | RFC 009 | 0.1 | Stable |
| Ln | `ln` |  | Natural logarithm. | RFC 009 | 0.1 | Stable |
| Log2 | `log2` |  | Base-2 logarithm. | RFC 009 | 0.1 | Stable |
| Log10 | `log10` |  | Base-10 logarithm. | RFC 009 | 0.1 | Stable |
| IsNan | `is_nan` |  | Return true if this value is NaN. | RFC 009 | 0.1 | Stable |
| IsInfinite | `is_infinite` |  | Return true if this value is ±infinity. | RFC 009 | 0.1 | Stable |
| IsFinite | `is_finite` |  | Return true if this value is finite. | RFC 009 | 0.1 | Stable |
| Powi | `powi` |  | Raise to an integer power. | RFC 009 | 0.1 | Stable |
| Powf | `powf` |  | Raise to a float power. | RFC 009 | 0.1 | Stable |


### List methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Append | `append` |  | Append an element to the end of the list. | RFC 009 | 0.1 | Stable |
| Extend | `extend` |  | Append all elements from another list. | RFC 009 | 0.2 | Stable |
| Clone | `clone` |  | Clone the list container and each element. | RFC 009 | 0.3 | Stable |
| Pop | `pop` |  | Remove and return the last element. On an empty list, panics with `IndexError: pop from empty list`. | RFC 009 | 0.1 | Stable |
| Contains | `contains` |  | Return true if the list contains a value. | RFC 009 | 0.1 | Stable |
| Swap | `swap` |  | Swap two elements by index. | RFC 009 | 0.1 | Stable |
| Reserve | `reserve` |  | Reserve capacity for at least N more elements. | RFC 009 | 0.1 | Stable |
| ReserveExact | `reserve_exact` |  | Reserve capacity for exactly N more elements. | RFC 009 | 0.1 | Stable |
| Remove | `remove` |  | `remove(index) -> None`: remove the element at the given index. | RFC 009 | 0.1 | Stable |
| Count | `count` |  | `items.count(value)` returns how many items equal `value`; `items.count()` with no argument is the iterator terminal and returns the number of items. Any other argument count is refused (`INCAN-T0001`). | RFC 009 | 0.1 | Stable |
| Index | `index` |  | Return the index of a value (or error if not found). | RFC 009 | 0.1 | Stable |
| Clear | `clear` |  | Remove all elements from the list in place. | RFC 129 | 0.6 | Stable |


### Dict methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Keys | `keys` |  | Return an iterable/list of keys. | RFC 009 | 0.1 | Stable |
| Values | `values` |  | Return an iterable/list of values. | RFC 009 | 0.1 | Stable |
| Get | `get` |  | `get(key)` returns `Some(value)` when the key is present and `None` otherwise; `get(key, default)` returns the value, or `default` when the key is absent. A kept lookup holds its own copy of the stored value, and one whose value type cannot be copied is refused with `INCAN-T0118`; see [Kept and in-place dict lookups](#kept-and-in-place-dict-lookups). | RFC 009 | 0.1 | Stable |
| Insert | `insert` |  | Insert or overwrite a key/value pair. | RFC 009 | 0.1 | Stable |
| ContainsKey | `contains_key` |  | Return true if the dict contains a key. | RFC 009 | 0.6 | Stable |
| Clear | `clear` |  | Remove all elements from the dict in place. | RFC 129 | 0.6 | Stable |
| Pop | `pop` |  | `pop(key)` removes the entry for `key` and returns `Some(value)`, or `None` when the key is absent; `pop(key, default)` returns the removed value, or `default` when the key is absent. The stored value moves out of the dict; nothing is copied. | RFC 009 | 0.6 | Stable |
| SetDefault | `setdefault` |  | `setdefault(key, default)` inserts `default` for `key` when the key is absent, and returns the value stored for `key`. The result is a writable view of the stored value: `counts.setdefault(word, []).append(line)` changes the list in the dict. The default is evaluated before the call, whether or not it is inserted, and the key is copied only when it is inserted. While the view lives it is the only access to the dict; another access to the dict in that time is refused with `INCAN-T0126`. Bound to a new local, the result stays that view while the local lives: after `mut count = counts.setdefault(word, 0)`, `count += 1` changes the stored count. A local not marked `mut` cannot change a value that is copied by assignment, such as an `int`, so `first = counts.setdefault(word, 0)` holds a copy and the dict is free again after the call. | RFC 009 | 0.6 | Stable |
| Items | `items` |  | Return the key and value of every entry as pairs, in the dict's iteration order, as `keys()` and `values()` give them. A `for key, value in table.items():` loop reads each entry where it is stored, without copying the key or the value, and a body that changes `value` changes the value stored in the dict, as a loop over `values()` does. Any other use of the result is a list of copied pairs. | RFC 009 | 0.6 | Stable |

#### Kept and in-place dict lookups

A `get` result refers to the stored value instead of holding its own copy whenever the statements after the lookup only read that value. The result can be named, matched, asked `is_some()` or `is_none()`, and opened with `unwrap` or `unwrap_or`; its value can be read, compared, printed and passed to a parameter that only reads it. The dict must stay in place and unchanged until the last read of the value; an arm that reads nothing of the value, such as the `None` arm that adds a missing key, can change it. Any other lookup, and every lookup in an `async` function or a generator, is kept: it holds its own copy of the stored value.

A value that cannot be copied, such as a `Generator`, a task handle or a Rust type without `Clone`, can only be read in place by a `get(key)` on a `dict` when all of these hold:

- the dict is not reached through a `static`, or through a local bound directly to a `static`;
- the lookup is the subject of a `match`, `if let` or `while let`;
- each binding its patterns introduce is unused, or is only passed to `len`, `print` or `println`, interpolated in an f-string, or used to call a Rust method with a shared receiver whose result is discarded, tested as a condition, compared, negated, or itself passed to `len`, `print` or `println` or interpolated;
- no closure captures a binding;
- the name the dict is reached through is not used from the arm's guard up to the last statement that reads a binding.

Any other lookup of such a value is refused with `INCAN-T0118`: a named result (`found = streams.get(key)`), `streams.get(key).is_some()`, a binding passed to a function, and `get(key, default)`. To ask whether the key is present, write `key in streams`; to take the value out of the dict, write `streams.pop(key)`.


### Set methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Add | `add` |  | Add a value to the set. | RFC 009 | 0.1 | Stable |
| Contains | `contains` |  | Return true if the set contains a value. | RFC 009 | 0.1 | Stable |
| Clear | `clear` |  | Remove all elements from the set in place. | RFC 129 | 0.6 | Stable |


### Option methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| AsMut | `as_mut` |  | Borrow the contained value mutably without consuming the option. | RFC 000 | 0.6 | Stable |
| Copied | `copied` |  | Copy from Option[&T] to Option[T] when T: Copy. | RFC 000 | 0.1 | Stable |
| UnwrapOr | `unwrap_or` |  | Return the contained value or a default. | RFC 000 | 0.1 | Stable |
| Unwrap | `unwrap` |  | Return the contained value or panic. | RFC 000 | 0.1 | Stable |
| IsSome | `is_some` |  | Return whether the option contains a payload. | RFC 000 | 0.1 | Stable |
| IsNone | `is_none` |  | Return whether the option contains no payload. | RFC 000 | 0.1 | Stable |
| Clone | `clone` |  | Clone the option and its present payload. | RFC 000 | 0.1 | Stable |


### Result methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Map | `map` |  | Transform an Ok payload while preserving Err. | RFC 070 | 0.3 | Stable |
| MapErr | `map_err` |  | Transform an Err payload while preserving Ok. | RFC 070 | 0.3 | Stable |
| AndThen | `and_then` |  | Chain a Result-returning operation from an Ok payload. | RFC 070 | 0.3 | Stable |
| OrElse | `or_else` |  | Recover or remap through a Result-returning operation from an Err payload. | RFC 070 | 0.3 | Stable |
| Inspect | `inspect` |  | Pass the Ok payload to a callback and return the original Result unchanged. | RFC 070 | 0.3 | Stable |
| InspectErr | `inspect_err` |  | Pass the Err payload to a callback and return the original Result unchanged. | RFC 070 | 0.3 | Stable |
| Unwrap | `unwrap` |  | Return the Ok payload or panic. | RFC 000 | 0.1 | Stable |
| UnwrapOr | `unwrap_or` |  | Return the Ok payload or a default value. | RFC 000 | 0.1 | Stable |
| IsOk | `is_ok` |  | Return whether the result contains an Ok payload. | RFC 000 | 0.1 | Stable |
| IsErr | `is_err` |  | Return whether the result contains an Err payload. | RFC 000 | 0.1 | Stable |


### Iterator methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Iter | `iter` |  | Create an iterator over an iterable. | RFC 088 | 0.3 | Stable |
| Map | `map` |  | Lazily transform iterator items. | RFC 088 | 0.3 | Stable |
| Filter | `filter` |  | Lazily keep items that match a predicate. | RFC 088 | 0.3 | Stable |
| Enumerate | `enumerate` |  | Yield each item with its zero-based index. | RFC 088 | 0.3 | Stable |
| Zip | `zip` |  | Pair items from two iterables. | RFC 088 | 0.3 | Stable |
| Take | `take` |  | Yield at most the requested number of items. | RFC 088 | 0.3 | Stable |
| Skip | `skip` |  | Discard at most the requested number of items. | RFC 088 | 0.3 | Stable |
| TakeWhile | `take_while` |  | Yield items until a predicate first returns false. | RFC 088 | 0.3 | Stable |
| SkipWhile | `skip_while` |  | Discard items while a predicate returns true. | RFC 088 | 0.3 | Stable |
| Chain | `chain` |  | Yield receiver items followed by another iterable. | RFC 088 | 0.3 | Stable |
| FlatMap | `flat_map` |  | Map items to iterables and flatten the result. | RFC 088 | 0.3 | Stable |
| Batch | `batch` |  | Yield fixed-size list batches. | RFC 088 | 0.3 | Stable |
| Collect | `collect` |  | Consume an iterator into a list. | RFC 088 | 0.3 | Stable |
| Count | `count` |  | Consume an iterator and return the item count. | RFC 088 | 0.3 | Stable |
| Reduce | `reduce` |  | Consume an iterator with an explicit accumulator. | RFC 088 | 0.3 | Stable |
| Fold | `fold` |  | Consume an iterator with an explicit accumulator. | RFC 088 | 0.3 | Stable |
| Any | `any` |  | Return whether any item satisfies a predicate. | RFC 088 | 0.3 | Stable |
| All | `all` |  | Return whether every item satisfies a predicate. | RFC 088 | 0.3 | Stable |
| Find | `find` |  | Return the first item satisfying a predicate. | RFC 088 | 0.3 | Stable |
| ForEach | `for_each` |  | Consume an iterator for side effects. | RFC 088 | 0.3 | Stable |
| Sum | `sum` |  | Consume an iterator and return the numeric sum. | RFC 088 | 0.3 | Stable |


### FrozenList methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Len | `len` |  | Return the number of elements. | RFC 009 | 0.1 | Stable |
| IsEmpty | `is_empty` |  | Return true if the list is empty. | RFC 009 | 0.1 | Stable |


### FrozenDict methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Len | `len` |  | Return the number of entries. | RFC 009 | 0.1 | Stable |
| IsEmpty | `is_empty` |  | Return true if the dict is empty. | RFC 009 | 0.1 | Stable |
| ContainsKey | `contains_key` |  | Return true if the dict contains a key. | RFC 009 | 0.1 | Stable |


### FrozenSet methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Len | `len` |  | Return the number of elements. | RFC 009 | 0.1 | Stable |
| IsEmpty | `is_empty` |  | Return true if the set is empty. | RFC 009 | 0.1 | Stable |
| Contains | `contains` |  | Return true if the set contains a value. | RFC 009 | 0.1 | Stable |


### Bytes methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Decode | `decode` |  | Return `Result[str, ValidationError]`: the bytes decoded as UTF-8 text, or an error whose `code` is `invalid-utf8` (under `errors="strict"`, the default), `unknown-encoding`, or `unknown-errors-policy`; `errors="replace"` substitutes U+FFFD and always succeeds. | RFC 009 | 0.6 | Stable |
| AsSlice | `as_slice` |  | Borrow the runtime byte buffer as an immutable native byte slice. | RFC 009 | 0.6 | Stable |
| Len | `len` |  | Return the number of bytes. | RFC 009 | 0.6 | Stable |


### FrozenBytes methods

| Id | Canonical | Aliases | Description | RFC | Since | Stability |
|---|---|---|---|---|---|---|
| Len | `len` |  | Return the number of bytes. | RFC 009 | 0.1 | Stable |
| IsEmpty | `is_empty` |  | Return true if the byte string is empty. | RFC 009 | 0.1 | Stable |
| Decode | `decode` |  | Return the frozen bytes decoded as UTF-8 text through the public codec result. | RFC 009 | 0.6 | Stable |
