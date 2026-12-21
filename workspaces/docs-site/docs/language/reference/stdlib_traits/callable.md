# Callable objects (Reference)

`std.traits.callable` and the standard prelude export `Callable[S]`. `S` is one function signature. `Callable[() -> R]` takes zero arguments and `Callable[(A, B) -> R]` takes two. A signature can have any arity and can reference type parameters in scope.

## Signature parameters

| Spelling | Call surface |
| --- | --- |
| `T` | Unnamed positional parameter. |
| `name: T` | Parameter that accepts a position or the keyword `name`. |
| `name: T, /` | Positional-only parameter. A slash closes the positional-only group. |
| `*, name: T` | Keyword-only parameter. A positional rest parameter also opens this group. |
| `*values: T` | Additional positional arguments of type `T`. |
| `**options: T` | Additional keyword arguments with values of type `T`. |
| `name: T = ...` | The signature records that the implementation supplies a default. |

`Callable[(text: str, /, *, limit: int) -> str]` accepts a positional text and a keyword `limit`.

## Bounds and adoption

A type parameter bounded by `Callable[S]` accepts a compatible named function or closure, a type that adopts a compatible `Callable` contract, or a type parameter whose existing bound proves the contract. Closure parameter types come from the bound. A generic call keeps the supplied concrete type, including its state and other capabilities.

A model, class, enum, or newtype can adopt `Callable[S]`. A trait can list it as a supertrait. The adopting type must define a compatible `__call__` and may adopt the trait only once, including through supertraits. The value supplies the receiver. `__call__(self)` accepts shared access. `__call__(mut self)` requires mutable access and can update the same receiver on successive calls.

`value(args)` resolves through `__call__` even when the value's type declares no `Callable` adoption. Adoption is required to satisfy the bound.

## Annotations

Annotated callable values use `Callable[S]` or a transparent alias of that annotation. The rule applies to parameters, results, fields, and nested elements. A signature that takes or returns another callable uses `Callable` again, as in `Callable[(int) -> Callable[(str) -> bool]]`. An arrow remains part of the signature component and the result annotation of an ordinary `def`.

A stored `Callable[S]` field, element, or result holds a repeatable callable. A field or element that the declaring library always invokes through mutable access may hold a callable that changes its receiver. Read-only calls, or the absence of calls in that library, require a read-only repeatable callable. Consumers use the published guarantee. A result can require mutable access when any returned callable requires it. A generic owner can retain a consuming callable.

## Rust invocation markers

A function or method may bound a type parameter with `Fn[...]`, `FnMut[...]`, or `FnOnce[...]` from `std.rust`. The marker names the parameter types with no arity limit. The supplied callable determines the result type. A bare marker names zero parameters.

| Marker | Invocation guarantee |
| --- | --- |
| `Fn` | Read-only and repeatable |
| `FnMut` | Repeatable through mutable access |
| `FnOnce` | Consuming invocation |

Read-only repeatable callables also satisfy mutable and consuming requirements. Mutable repeatable callables satisfy consuming requirements. A type parameter with only a consuming guarantee cannot be called again after consumption.

## Signature reflection

`value.__signature__() -> SignatureInfo` takes no arguments and returns a read-only description of the value's callable signature. It does not invoke the callable or evaluate its defaults. The description includes the caller-facing parameters and result. A bound method's receiver appears separately from its parameter list.

A named function exposes its declared name, identity, and any parsed docstring. A closure has no declaration name. A value annotated with `Callable[S]` exposes the signature `S`. Passing a callable through this annotation can hide parameters and declaration metadata.

The method needs no import. An annotation naming a reflection carrier requires its type in scope. [Signature metadata types](../stdlib/reflection.md#signatureinfo)

## Refusals

| Refused | Code |
| --- | --- |
| Missing, extra, or non-signature arguments to `Callable` | `INCAN-T0146` |
| Removed fixed-arity trait names or the former two-argument shorthand | `INCAN-T0146` |
| A bare signature in a callable-value annotation | `INCAN-T0147` |
| A callable that cannot satisfy the signature or receiver contract | `INCAN-T0001` |
| A Rust invocation marker on a type parameter of a nominal declaration or type alias | `INCAN-T0106` |

For call syntax and argument binding, see [Functions and calls](../functions.md). For examples of generic use, see [Accept a function, a closure, or a callable object](../../how-to/decorators.md#task-accept-a-function-a-closure-or-a-callable-object).
