# Functions and Calls

This page defines function signatures, function types, ordinary call binding, rest parameters, call-site unpacking, and collection literal spread.

For a step-by-step introduction, see [Functions](../tutorials/book/03_functions.md). For the ideas behind rest parameters and defaults, see [Functions and calls explained](../explanation/functions_and_calls.md). For the `Callable` trait, see [Callable objects](stdlib_traits/callable.md). For derived callables, see [Symbol aliases](symbol_aliases.md) and [Callable presets](callable_presets.md).

## Function Signatures

Function parameters use `name: Type`, and return types use `-> Type`:

```incan
def add(a: int, b: int) -> int:
    return a + b
```

A function declared `-> None` returns no value:

```incan
def log(message: str) -> None:
    println(message)
```

A function declared to return a value gives it with `return`, or by ending its body with the value: an expression, an `if` with an `else` whose branches end in values, or a `match` with value arms. A path that can reach the end of the body without a value, past an `if` with no `else`, after a `for` or `while` loop, or at a statement that gives no value, is refused (`INCAN-T0155`), an `Option` or `Result` return type included. An `if` on the literal `true`, or on an `isinstance` test of a value already narrowed to the tested type, runs that branch only, so an `if` chain with no `else` whose `isinstance` tests cover every member of a union leaves no path past it. A path that ends in `loop` or `while true` with no `break`, in `assert false`, or in a call that never returns does not reach the end.

## Function Types

`Callable[(A, B) -> R]` annotates a value that takes an `A` and a `B` and returns an `R`. `Callable[() -> R]` takes zero arguments. A compatible named function, closure, or explicitly adopting object can fill the annotation. With `def double(x: int) -> int`:

```incan
f: Callable[(int) -> int] = double          # accepted
g: Callable[(int) -> int] = (x) => x + 1    # accepted
h: Callable[(str) -> int] = double          # refused: INCAN-T0001
```

A closure's parameters take their types from the function type the closure is checked against: the annotated type of the binding, field, element or return it is assigned to; the function type of the parameter it is passed to, with the callee's type parameters that the other arguments fix substituted; and the callback of an `Iterator[T]` method, whose parameter is `T`, a `fold` or `reduce` callback also taking the type of the first argument as its accumulator. An operation on a parameter that its type does not provide is refused (`INCAN-T0001`).

```incan
def apply_twice[T](f: Callable[(T) -> T], value: T) -> T:
    return f(f(value))

def main() -> None:
    names = ["ada", "lin"]
    shouted = names.iter().map((name) => name.upper()).collect()   # accepted: name is str
    total = names.iter().fold(0, (acc, name) => acc + len(name))   # accepted: acc is int, name is str
    four = apply_twice((x) => x + 1, 2)                              # accepted: x is int
    bad = names.iter().map((name) => name + 1).collect()           # refused: str + int (INCAN-T0001)
```

### Expressions that never return

A call to `rust::std::process::exit` has the inferred type `Never`, and control does not return from it to its caller. An expression that must evaluate a `Never` operand before performing its operation also has type `Never`. For a call, arguments are evaluated in written order until evaluation reaches a diverging argument. The remaining arguments and the call body are unreachable.

An inferred slot of type `Never` can appear in a callable signature, binding or aggregate layout. Such a slot holds no value. An empty collection can still exist and be used when its inferred element or value type is `Never`.

Writing `Never` in a type annotation reports an unknown symbol.

### Callable annotations

`Callable[S]` or a transparent alias is a callable value annotation for parameters, results, fields, and container elements. A bare arrow in a value annotation is refused with `INCAN-T0147`. The diagnostic shows the wrapper with the written signature. A callable result within a signature has its own annotation, as in `Callable[(int) -> Callable[(int) -> int]]`.

A `Callable` application takes one signature argument. An invalid argument list, including the former `Callable[Params, R]` spelling, is refused with `INCAN-T0146`.

`value.__signature__() -> SignatureInfo` returns the signature visible through the value's checked type. See [Signature reflection](stdlib_traits/callable.md#signature-reflection).

### Closure captures

A closure reads each ordinary captured value as it was when the closure was constructed. A later change to the outer binding does not change that captured value. A closure that captures a writable alias borrows the original field through the closure's last call, including calls inside a qualifying function that receives it as an argument. Each write through the alias changes the original field. See [Closures](../explanation/closures.md#how-a-closure-captures-outer-locals).

An ordinary snapshot capture cannot be mutated. Mutating methods, writes to fields or elements, and loops, comprehensions or patterns that change captured items are refused with `INCAN-T0001`. Passing a snapshot to a `mut` parameter that the call changes is refused with `INCAN-T0117`. An ordinary snapshot of a local bound to a static follows the same rule. A closure changes a static through the static's own name.

```incan
def main() -> None:
    mut items: list[int] = []
    add = () => items.append(1)         # refused: the closure changes a local it reads (INCAN-T0001)
    count = () => len(items)            # accepted
```

### Closures that capture local values

A closure that reads a local or parameter of an enclosing function or reads `self` captures that value. A local partial keeps its presets. The stored callable's receiver and borrow requirements apply to the closure. A closure that holds a loan can be used only while that loan remains valid.

Owned closure results use the same value forms as named function results, including tuples, nested `Option` and `Result` payloads, nominal values, callable values, generators, bytes and frozen values. Transferring a captured non-`Copy` value, or a non-`Copy` field of a capture, makes the closure consuming: it can be called only once. The capture transfers when the closure is constructed. Using it again in the enclosing body is refused with `INCAN-T0126`, which identifies the capture, the closure and the later use. An explicit `.clone()` on a captured value or field inside the closure body supplies an independent owned value at that use, without transferring the captured original. The copy runs only when the closure runs. A stored `Callable[S]` still requires its declared repeatable invocation guarantee.

A closure result that retains a borrow is refused with `INCAN-T0126` at the result expression. Named functions can declare a result source. See [returning captured values](../explanation/closures.md#returning-captured-values).

### `mut` parameters

`mut` on a parameter makes it a mutable binding in the function's body. A parameter of type `int`, `float` or `bool`, under any spelling of the type (`i64`, `long` and `bigint` are `int`; `f64`, `double` and `fp64` are `float`) and also through a type alias, is the function's own copy: the body may change and rebind it, its changes stay local, and it is not marked in the function type. A parameter of any other type, except a Rust type and `*args` or `**kwargs`, is marked: the function's changes to it reach the caller, and the function type marks it, `(mut T, ...) -> R`.

| Declaration                                     | Function type                  |
| ----------------------------------------------- | ------------------------------ |
| `def grow(mut counter: Counter) -> int`         | `(mut Counter) -> int`         |
| `def append(mut xs: list[int], x: int) -> None` | `(mut list[int], int) -> None` |
| `def bump(mut n: int) -> int`                   | `(int) -> int`                 |

| Rule                | Contract |
| ------------------- | -------- |
| Where it is written | On a parameter of the signature inside `Callable[...]`. A tuple or grouped type cannot contain the marker (`INCAN-P0001`). |
| Copied scalars      | On an `int`, `float` or `bool` parameter of a function type, also through a type alias, the marker is refused with `INCAN-T0001`. |
| Type identity       | The marker is part of the function type. Two function types match only when they mark the same parameters; a mismatch in either direction is refused with `INCAN-T0001`. |
| `def` parameters    | A `def` parameter declared `mut` is marked, except a parameter of type `int`, `float` or `bool`, a parameter of a Rust type, and `*args` or `**kwargs`. |
| Parameters without `mut` | The body does not change a parameter declared without `mut`: a field or element write through it, a call of a method that changes it, and a change through the variable of a `for` loop over it are refused with `INCAN-T0001` (see [Assignments](assignments.md#rules)). |
| Whole-value assignment | Assigning a new value to a marked parameter replaces the value at the caller's argument. For example, `items = [0]` writes the new list to that argument. |
| Holding             | The body does not hold a marked parameter in another name or value. Each form in the table below is refused with `INCAN-T0001`. Passing the parameter as an argument to any other call is accepted, `rows.append(items)` included. |
| Changing calls      | A call changes a marked parameter in the cases that [Changing calls](#changing-calls) lists. |
| Arguments           | For a marked parameter that the call changes, the argument is a `mut` binding or parameter, `self` in a `mut self` method, a field of one of those, or a temporary such as a literal or a call result. An immutable binding or a field of one, an element of a list or a value of a dict, a static, and the variable of a `for` loop are refused with `INCAN-T0117`. For a marked parameter that the call does not change, any argument is accepted, except one of those whose type cannot be copied, such as a `Generator`, which is refused with `INCAN-T0117`. |
| Libraries           | A published function keeps its marked parameters: a consumer sees the function type the producer checked. |
| Closures            | A closure checked against a function type has each parameter that type marks marked in its own type. |

A marked parameter is held, and refused with `INCAN-T0001`, by each of these:

| Form | Example |
| --- | --- |
| A new binding, or an assignment to an existing name | `other = items`, `let other = items`, `mut other: list[int] = items` |
| A tuple, list, set or dict literal, or a comprehension | `(items, 1)`, `[items]`, `{"k": items}`, `[items for _ in rows]` |
| A field or element store | `holder.items = items`, `table["k"] = items` |
| An argument of a model, class, newtype or enum-variant construction, of `Some`, `Ok` or `Err`, or a `partial` preset | `Holder(items=items)`, `Wrap.Held(items)`, `Some(items)`, `partial extend(items=items)` |
| The value of a `match` arm, an `if` branch, a `break` or a `yield` | `0 => items`, `break items`, `yield items` |
| A `match` arm pattern that binds the whole value to a name | `match items: xs => ...` |
| A closure that returns it, changes it, or passes it to a parameter that a call may change | `() => items`, `() => items.append(1)` |

#### Changing calls

A call changes a marked parameter when:

- the body that runs assigns to the parameter, its elements or its fields, passes it to a marked parameter that a call it makes changes, or calls on it a method that takes `mut self` (declared by the parameter's type, named through a method alias, or provided by a trait the type adopts), a `list` method other than `clone`, `contains`, `count` and `index`, a `dict` method other than `keys`, `values`, `get` and `contains_key`, or a `set` method other than `contains`;
- the parameter is a `Generator`, and the body that runs uses it: iterating it, calling one of its methods and passing it to a call each advance it;
- the body that runs changes an element through the variable of a `for` loop over the parameter, over a field of it, or over the variable of an enclosing such loop, for a list whose elements are not `int`, `float` or `bool` (`for row in items: row.append(3)`);
- the body that runs changes a value through a name that a `match`, `if let` or `while let` pattern binds from the parameter, from a field of it, or from such a loop variable or name (`match box: Some(xs) => xs.append(1)`);
- the call is a method call through a type parameter's bound, on `self` in a trait's default method, or on a trait-typed value;
- the callee is known only by a function type that marks the parameter, such as a parameter of function type or a function of a compiled library;
- the call goes through a local bound to a function, and the local is reassigned in the module.

```incan
def extend(mut items: list[int]) -> None:
    items.append(9)

def reset(mut items: list[int]) -> None:
    items = [0]                         # accepted

def keep(mut items: list[int]) -> int:
    other = items                       # refused: holds a marked parameter in another name (INCAN-T0001)
    return len(other)

def main() -> None:
    mut kept: list[int] = [1]
    fixed: list[int] = [1]
    extend(kept)                        # accepted
    reset(kept)                         # accepted
    extend([1])                         # accepted
    extend(fixed)                       # refused: fixed is not declared mut (INCAN-T0117)
```

```incan
step: Callable[(mut Counter) -> int] = grow   # accepted
step: Callable[(Counter) -> int] = grow       # refused: the function type does not mark the parameter (INCAN-T0001)
twice: Callable[(mut int) -> int] = bump      # refused: `mut` cannot mark the `int` parameter (INCAN-T0001)
```

A `mut self` method's decorators spell the receiver with this marker; see [Method decorators](language.md#method-decorators). A worked program: [Pass a function that changes its argument](../how-to/decorators.md#task-pass-a-function-that-changes-its-argument). The `mut` parameters of trait methods are in [Derives and traits](derives_and_traits.md#mut-parameters-of-trait-methods).

### Rest-aware function values

A function value keeps the rest parameters of the function it names.

| Rule              | Contract                                                                                                                                                                                                               |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `*args: T`        | Through the value, the call accepts extra positional arguments of type `T` and `*list_value` unpacking; inside the function, `args` is a `List[T]`.                                                                     |
| `**kwargs: T`     | Through the value, the call accepts extra keyword arguments of type `T` and `**dict_value` unpacking; inside the function, `kwargs` is a `Dict[str, T]`.                                                                |
| Fixed-arity types | A function type written with a trailing `List[T]` or `Dict[str, T]` parameter has no rest parameter: that parameter takes one list or dictionary argument, and extra arguments are refused with `INCAN-T0001`. |
| Errors            | A call through the value binds like a direct call and is refused in the cases [Type Errors](#type-errors) lists.                                                                                                       |

With `def collect(prefix: str, *items: int, **labels: str) -> int` and `f = collect`:

```incan
f("event", 0, *[1, 2], **{"kind": "demo"})   # accepted
```

## Ordinary Call Binding

An ordinary checked call written with a free function’s unqualified name evaluates supplied argument expressions in parameter declaration order when it uses fixed positional or named arguments. This rule excludes spread and rest arguments, module-qualified calls, calls through local callable values, provider operations, partial preset capture and iterator method arguments; those retain their existing written-order evaluation policies. Positional argument evaluation remains left to right.

Arguments bind to normal parameters in this order:

1. Positional arguments bind left to right.
2. Named arguments bind by exact parameter name.
3. Binding a parameter twice is error `INCAN-T0001`.
4. A required parameter that remains unbound is error `INCAN-T0001`.
5. A named argument that names no parameter is error `INCAN-T0001`, unless the callee declares `**kwargs`.
6. A positional argument beyond the positional parameters is error `INCAN-T0001`, unless the callee declares `*args`.
7. A defaulted parameter that remains unbound takes its declared default. A default whose type is incompatible with its parameter's type is a type mismatch reported at the default. A default cannot read `self`, its fields or another parameter of the callable: those names are unknown in a default. A name in a default resolves in the module that declares the callable, whichever module the call is written in: a name that module declares resolves to that declaration, private or public, and a name it imports resolves to the declaration the import names. The same holds for the presets of a method partial.
8. A call in another package may leave a parameter unbound when the public callable declares that parameter defaulted. The default’s names resolve in the provider’s module as in rule 7. The same applies through a public alias or partial. A default may construct a private provider type, call a builtin, read a provider static or contain another checked computation; the consumer does not resolve those names in its own module. A package-private member-partial preset does not supply a public parameter default. A call through its method alias must supply a parameter that the target declares required (`INCAN-T0001`); the diagnostic names the parameter and explains that no public default can be used from another Loaf.

```incan
def connect(host: str, port: int) -> str:
    return f"{host}:{port}"

def connection_examples() -> str:
    a = connect("localhost", 5432)             # accepted
    b = connect(host="localhost", port=5432)   # accepted
    c = connect("localhost", host="db")        # refused: INCAN-T0001, host is bound twice
    return connect("localhost")                # refused: INCAN-T0001, port is unbound
```

Defaults that name a private const and call a private function of their module, called from another module. `describe()` in `main.incn` passes `CHUNK` and `_unit()` of `helpers.incn`:

```incan
# helpers.incn
const CHUNK: int = 4

def _unit() -> str:
    return "bytes"

pub def describe(n: int = CHUNK, unit: str = _unit()) -> str:
    return f"{n} {unit}"
```

```incan
# main.incn
from helpers import describe

def main() -> None:
    println(describe())   # accepted
    println(describe(8))  # accepted
```

A default that names an imported const, called from a module that declares a const of the same name. `box_size()` in `main.incn` passes the `SIZE` of `sizes.incn`, which `boxes.incn` imports:

```incan
# sizes.incn
pub const SIZE: int = 3
```

```incan
# boxes.incn
from sizes import SIZE

pub def box_size(n: int = SIZE) -> int:
    return n
```

```incan
# main.incn
from boxes import box_size

const SIZE: int = 9

def main() -> None:
    println(box_size())  # accepted
```

## Rest Positional Parameters

A parameter `*name: T` captures the positional arguments beyond the ordinary parameters. Inside the function, `name` has type `List[T]`.

```incan
def sum_all(label: str, *values: int) -> int:
    mut total: int = 0
    for value in values:
        total = total + value
    return total

def main() -> int:
    return sum_all("scores", 10, 20, 30)
```

The annotation is the element type: `*values: int` captures `List[int]`.

A call with no extra positional arguments binds an empty list:

```incan
def count(*items: str) -> int:
    return len(items)

def main() -> int:
    return count()
```

## Rest Keyword Parameters

A parameter `**name: T` captures the named arguments that name no other parameter. Inside the function, `name` has type `Dict[str, T]`.

```incan
def request(path: str, **headers: str) -> int:
    return len(headers)

def main() -> int:
    return request("/status", accept="json", trace="enabled")
```

The keys are the argument names. The annotation is the value type: `**headers: str` captures `Dict[str, str]`.

A call with no extra named arguments binds an empty dictionary:

```incan
def request(path: str, **headers: str) -> int:
    return len(headers)

def main() -> int:
    return request("/status")
```

## Combining `*args` and `**kwargs`

A function may declare both rest forms:

```incan
def record(event: str, *values: int, **tags: str) -> int:
    return len(values) + len(tags)

def main() -> int:
    return record("startup", 1, 2, source="cli", mode="debug")
```

The rest values are independent:

- `values` is `List[int]`
- `tags` is `Dict[str, str]`

## Placement Rules

Within one parameter list:

- At most one `*name: T` parameter is allowed.
- At most one `**name: T` parameter is allowed.
- Every normal parameter comes before the rest parameters.
- `**name: T`, when present, is the last parameter.
- Rest parameters cannot have default values.

Breaking one of these rules is error `INCAN-T0001`.

```incan
def ok(a: int, b: int, *rest: int, **opts: str) -> int:   # accepted
    return a + b + len(rest) + len(opts)

def bad_order(*rest: int, value: int) -> int:             # refused: INCAN-T0001
    return value

def also_bad(**opts: str, *rest: int) -> int:             # refused: INCAN-T0001
    return len(rest) + len(opts)
```

## Call-Site Unpacking

`*expr` at a call site extends the callee's positional rest parameter with the elements of a list:

```incan
def sum_all(*values: int) -> int:
    mut total: int = 0
    for value in values:
        total = total + value
    return total

def main() -> int:
    extra = [2, 3]
    return sum_all(1, *extra, 4)
```

For the callee's `*name: T` parameter, the unpacked expression has type `List[T]`.

`**expr` extends the callee's keyword rest parameter with the entries of a dictionary:

```incan
def request(path: str, **headers: str) -> int:
    return len(headers)

def main() -> int:
    defaults = {"accept": "json"}
    return request("/status", **defaults, trace="enabled")
```

For the callee's `**name: T` parameter, the unpacked expression has type `Dict[str, T]`.

Unpacking also binds ordinary fixed parameters when the unpacked expression's length or key set is known from the expression itself:

```incan
def fixed(x: int, y: int) -> int:
    return x + y

def needs_rest(*values: int) -> int:
    return len(values)

def main() -> int:
    ok_fixed = fixed(*[1, 2])
    ok_rest = needs_rest(*[3, 4])
    return ok_fixed + ok_rest
```

For fixed positional parameters, the unpacked expression is a tuple expression or an inline list literal. A value of type `List[T]` binds only a positional rest parameter.

For fixed keyword parameters, the unpacked expression is an inline dictionary literal with string literal keys:

```incan
def route(path: str, method: str) -> str:
    return f"{method} {path}"

def request() -> str:
    return route(**{"path": "/status", "method": "GET"})
```

A value of type `Dict[str, T]` binds only a keyword rest parameter.

## List and Dictionary Literal Spread

`*expr` inside a list literal inserts the elements of a list:

```incan
def numbers() -> List[int]:
    middle = [2, 3]
    return [1, *middle, 4]
```

List spread preserves source order. Direct elements and spread elements must all be compatible with the resulting list element type.

`**expr` inside a dictionary literal inserts the entries of a dictionary:

```incan
def configuration() -> Dict[str, str]:
    defaults = {"trace": "off"}
    return {**defaults, "trace": "enabled"}
```

Dictionary spread preserves source order, and a later key replaces an earlier one. That example returns a dictionary whose `"trace"` value is `"enabled"`.

- `[*xs]` and `{**xs}` are accepted.
- `[**xs]` in a list literal and `{*xs}` in a braced literal are syntax error `INCAN-P0001`.
- A spread in a const initializer is error `INCAN-T0001`.

## Source Order and Duplicate Keys

Positional unpacking preserves source order. This call:

```incan
sum_all(1, *extra, 4)
```

builds a rest list equivalent to:

```incan
[1] + extra + [4]
```

Keyword rest values and dictionary spread entries are inserted into a dictionary in source order. A named argument written twice is error `INCAN-T0001`; a key that arrives again through `**dict_value` replaces the earlier entry.

```incan
def request(path: str, **headers: str) -> int:
    return len(headers)

def main() -> int:
    overrides = {"trace": "off"}
    return request("/status", trace="on", **overrides)
```

In that example, the captured `headers["trace"]` value is `"off"`.

## Methods

Methods support the same rest syntax. The receiver is not part of the rest capture:

```incan
class Collector:
    pub def collect(self, *items: int, **labels: str) -> int:
        return len(items) + len(labels)

def main() -> int:
    collector = Collector()
    xs = [1, 2]
    labels = {"kind": "demo"}
    return collector.collect(0, *xs, **labels)
```

### Method visibility

Methods and fields follow one member rule. An unmarked member of a class, or of a model, enum or newtype marked `pub`, is private to its type. An unmarked member of a model, enum or newtype without `pub` is visible wherever the type is, which is the module that declares it.

- A `pub def` method is callable wherever its type is visible, including from other modules and from consumers of a compiled library.
- A method private to its type is callable only from the methods and computed properties of the type that declares it, in the module that declares it. A subclass's methods do not see the private methods it inherits.
- A method declared in a trait takes the trait's visibility. A method that implements a method of an adopted trait, by its name or through a `for Trait` target, takes the visibility of the trait that declares that method; this includes the traits a class's ancestors adopt. A method of a `pub` trait is callable wherever its type is visible. A method of a trait without `pub` is callable anywhere in the trait's module.
- A language hook is callable wherever its type is visible: a method spelled `__name__`, such as `__eq__`, `__str__`, `__add__` or `__iter__`; the constructor hook `__incan_new`; `from_underlying` on a newtype; and `validate` on a type that derives `Validate`.
- A method alias or method partial has the visibility of the method it targets.
- Compiled library metadata records each method's visibility. A library whose metadata records none exposes every method.

```incan
pub class Ledger:
    pub total: int

    pub def report(self) -> str:
        return f"checksum {self.checksum()}"

    def checksum(self) -> int:
        return self.total * 31


def main() -> None:
    ledger = Ledger(total=4)
    println(ledger.report())
    println(ledger.checksum())  # refused: checksum is private to Ledger
```

Refused (`INCAN-T0001`):

- a call to a method private to its type from outside the methods of that type;
- a call, from another module, to a method that takes the visibility of a trait without `pub`;
- `pub` on a method that implements a trait method, and `pub` on a language hook.

Refused (`INCAN-P0001`): `pub` on a method declared in a trait.

Refused (`INCAN-T0135`): a direct construction of a class, outside the class's own methods, that names one of its private fields. A function of the same module, another module and a subclass are all outside.

### Method overloads

Ordinary methods of one type may share a name when their positional argument counts or parameter types let every call select exactly one of them. A method that overlaps an earlier one of the same name is refused with `INCAN-T0001`, which also points at the earlier method.

## Function Values

Named functions are first-class values of a [function type](#function-types); a value of a rest-aware function keeps its rest parameters ([Rest-aware function values](#rest-aware-function-values)).

Reading an unambiguous synchronous instance method from an existing receiver binding creates a callable whose parameters exclude `self`. The bound value borrows the receiver. Reading a `mut self` method requires a writable receiver, and the callable keeps its exclusive loan through its last use. Accessing storage that overlaps that loan, or returning a callable that borrows storage local to the function, is error `INCAN-T0126`.

## Type Errors

Each of these is error `INCAN-T0001`:

- Extra positional arguments without `*args`.
- Unknown named arguments without `**kwargs`.
- `*expr` when the callee has no positional rest parameter and the value cannot bind fixed positional parameters.
- `**expr` when the callee has no keyword rest parameter and the value cannot bind fixed keyword parameters.
- `*expr` for fixed parameters when the value's length is not statically known.
- `**expr` for fixed parameters when the value's string-key set is not statically known.
- A direct rest argument whose type is incompatible with the rest element type.
- A `*expr` argument whose type is incompatible with `List[T]`.
- A direct keyword rest value whose type is incompatible with the rest value type.
- A `**expr` argument whose type is incompatible with `Dict[str, T]`.
- Duplicate direct named arguments.
- Duplicate fixed bindings across direct and unpacked arguments.
- Missing required normal parameters.

An explicit type-argument list on a call of a function or method that declares no type parameters is error `INCAN-T0129`.

## Unreachable Code

Statements after a `return` in the same block never run and produce the warning `INCAN-T0101`, which points at the `return`. The check is local to the block: it does not follow `if`, `match` or loop divergence, and the program still compiles.

## Program Entry

A program's `main`, and a selected additional program entry, takes no parameters or type parameters and returns `None`, `int`, `Result[None, E]` or `Result[int, E]`; it may be `async def`. The error type `E` must support `Debug`, including a union whose members each support `Debug`. An error type without `Debug` is refused with `INCAN-T0151`; the diagnostic identifies the unsupported type. Any other signature is refused during checking. A returned integer, directly or in `Ok`, is the program's exit status. `None` and `Ok(None)` exit `0`. When an entry returns `Err(error)`, the error's `Debug` form is written to standard error, prefixed with `Error: `, after everything the program printed, and the program exits with status `1`.

See [Report errors from main](../how-to/error_handling_recipes.md#report-errors-from-main) for handling an entry error type without `Debug`.

An integer status must fit a signed or unsigned 32-bit value (`-2147483648` through `4294967295`). A returned literal outside that range is refused during checking; a dynamic value outside it ends the program with a panic that names the value. The integer's bits go directly to the host's process-exit operation: Unix reports the low 8 bits, and Windows reports the whole 32-bit value. An entry returning an integer finishes its ordinary owned-value cleanup and async execution and flushes standard output and standard error before exiting. The rule applies to built executables, both run commands, selected additional entries and program processes started by the test hosts.

## Rust Interop

A function imported from a Rust crate has no rest parameters.

A named function, bound method, closure or stored `Callable` can be passed to a Rust generic parameter bounded by `Fn`, `FnMut` or `FnOnce`, including an anonymous `impl Fn…` parameter. The callback's parameter and result types must match the Rust bound; the result may be a `Result`, an ordinary value or `None`. A read-only repeatable callback satisfies all three bounds. A callback that changes its captures or receiver requires `FnMut` or `FnOnce`; a callback that consumes its captures requires `FnOnce`. An incompatible invocation guarantee is refused during checking (`INCAN-T0001`), with the Rust bound and a suggested callable form. The call preserves the callback's checked ownership and environment storage. Passing a consuming closure transfers its environment and owned captures; a later use is refused with `INCAN-T0126`, naming the transferred place and the pass. This applies to a bound closure and to an inline closure.

Rust generic calls retain callable values nested in typed containers. `HashMap.entry` on `dict[str, Option[Callable[() -> int]]]` permits reading and calling a present value, and `HashMap.len` on `dict[str, Callable[() -> int]]` returns its entry count.

A closure passed to a Rust parameter whose bounds require `Send` or `Sync`, such as the closure `spawn` from `rust::std::thread` takes, captures its values by move, and each captured value must have that property:

- `int`, `float`, `bool`, `str`, `bytes` and the sized numeric types have both.
- A `list`, `dict`, `set`, `Option`, `Result`, frozen collection or tuple has it when each of its type arguments or elements has it.
- A model or class has it when every field has it, an enum when every variant payload has it, and a newtype when its underlying type has it.
- A `rusttype` uses the thread-safety evidence for its Rust backing type.
- For a Rust type, an explicit implementation decides whether it has the property. When Rust derives the property from the type’s storage, every stored part must have it, including private fields and enum payloads. A shared Rust reference requires `Sync` on its referent for either property. A mutable reference requires the same property on its referent. Rust function pointers have both properties and raw pointers have neither.
- A borrowed capture never has it.

A capture without the property is refused with `INCAN-T0001`; the diagnostic identifies the capture, its type and the required property.

Checking also refuses these Rust calls and types:

- `INCAN-T0122`: a Rust method call whose arguments check but for which no single native callee can be selected; the diagnostic names the callee and why.
- `INCAN-T0105`: a Rust associated call that leaves its owner's type arguments open when nothing later fixes them. A local bound to such a call, as in `mut table = HashMap.new()`, takes them from its first use that depends on them.
- `INCAN-T0120`: a return or field type that names a Rust type borrowing data. A parameter type may name one.
- A call of an unsafe Rust function (`INCAN-T0001`).
- An owned use of a Rust value whose type has no retained `Clone` implementation.
