# Derives: Custom behavior (reference)

This page specifies the dunder methods that define behavior a derive would otherwise provide. The derive catalog is in [Derives and traits](../derives_and_traits.md); the dunders of the arithmetic, bitwise and indexing operators are in [Operator traits](../stdlib_traits/operators.md).

## Dunders

| Dunder | Signature | Defines | Matching derive |
| --- | --- | --- | --- |
| `__str__` | `(self) -> str` | `{value}`, `str(value)`, `print(value)` | `Display` |
| `__eq__` | `(self, other: Operand) -> Output` | `==` | `Eq` |
| `__ne__` | `(self, other: Operand) -> Output` | `!=` | `Eq` |
| `__lt__` | `(self, other: Operand) -> Output` | `<` | `Ord` |
| `__le__` | `(self, other: Operand) -> Output` | `<=` | `Ord` |
| `__gt__` | `(self, other: Operand) -> Output` | `>` | `Ord` |
| `__ge__` | `(self, other: Operand) -> Output` | `>=` | `Ord` |

- Each dunder takes the shared `self` receiver. A comparison takes one operand, whose type is the declared `Operand`. The operator calls the left operand's dunder with the right operand as its argument and yields the declared `Output`. Dispatch in the reverse operand order requires a comparison on that order's left operand.
- A comparison that implements a standard equality or ordering trait takes `other: Self` and returns `bool`. `Self` may be spelled as the declaring type with its own type parameters. A comparison with any other operand or result type supplies its operator alone.
- A comparison used directly as an `if`, `elif`, `while`, or `assert` condition must return `bool` (`INCAN-T0001`). The rule also applies inside parentheses and to result types that provide `__bool__`.
- Each dunder defines only its own operator. Adopting `std.derives.comparison.Eq` supplies `__ne__` from `__eq__`, and adopting `std.derives.comparison.Ord` supplies `__le__`, `__gt__` and `__ge__` from `__lt__` and `__eq__` (see [Comparison](comparison.md)).
- A type does not both define a dunder in the table and derive its matching derive; such a type is refused (`INCAN-T0001`). `PartialEq` matches as `Eq` does and `PartialOrd` as `Ord` does, and a derive matches whether it is written in `@derive(...)`, implied by another derive (`Ord` implies `Eq`) or spelled in `@rust.derive(...)`.
- `Debug`, `Clone`, `Copy`, `Default` and `Hash` have no dunder. A method named `__hash__` is an ordinary method: it does not provide `Hash`, a set or dict does not call it, and beside a `Hash` derive it is refused. An `__eq__` or `__ne__` that compares two values of the type, `(self, other: Self) -> bool`, is refused beside a `Hash` derive too: equal values must hash equally, so equality comes from `@derive(Eq)` with `Hash`.

## See also

- [Customize derived behavior (how-to)](../../how-to/customize_derived_behavior.md)
- [Reflection](../reflection.md), for `__fields__()` and `__class_name__()`
