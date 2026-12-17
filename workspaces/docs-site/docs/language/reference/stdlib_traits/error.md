# Error trait

`Error` is the standard-library trait for error types, declared in `std.traits.error` and re-exported by `std.traits`. The `E` of `Result[T, E]` is any type; it is not required to adopt `Error`.

## Methods

| Method | Returns | Required |
| --- | --- | --- |
| `message(self) -> str` | The error's message. | Yes |
| `source(self) -> Option[str]` | An optional legacy cause message. | The default returns `None`. |

```incan
trait Error:
    def message(self) -> str: ...

    def source(self) -> Option[str]:
        return None
```

## Authored error families

| Declaration | Result |
| --- | --- |
| `error InputError:` | Defines a closed family of immutable cases. |
| `error ReadError extends InputError:` | Includes the base family's cases with their defining identities and declares additional cases. |
| `error StartupError = ReadError \| ConfigurationError` | Names the union of the declared families' cases. |

A payload-free case is a value such as `InputError.Missing`. A case with fields takes those fields as constructor arguments, as in `InputError.Invalid(path)`. A qualified case name can also name a type or select the original payload in a pattern.

The case's `message` expression determines its human-readable text. A `caused_by` clause selects a field or an ordered tuple of fields that contain errors or optional errors. An absent optional field contributes no cause.

```incan
error InputError:
    Missing = "Input is missing."

error ReadError extends InputError:
    Failed(path: str, cause: InputError.Missing):
        message = f"Could not read {path}."
        caused_by = cause
```

When `?` propagates a case into a wider closed error family, the destination must include every defining case of the source. Propagation transfers the selected case with its original payload and causes. The `Ok` variant continues with its original value.

## Reading diagnostics

An authored case or closed error family provides `diagnostics() -> DiagnosticReport` and `caused_by() -> CauseView`. Both results borrow the original error. The report's `root` is a `DiagnosticNode`. The node's `message` is its own text, and its `upstream` yields immediate causes in declaration order. `caused_by()` yields the same direct causes.

A node's `members() -> AggregateView` yields separately registered failures in order. `retained[E]() -> Option[Borrowed[E]]` lends the stored value of a registered member when its concrete type is `E`. An unavailable value or a different type returns `None`.

`std.diagnostics.format_error` renders a single error, tuple, or list using their diagnostic graphs. Each level of causes and registered members is indented under its owning failure. An unhandled authored error returned from an application entry point uses the same rendering.

## Displaying an error

These values render their `message()` wherever a value is displayed, in an f-string `{value}` part, `str(value)`, and a `print` or `println` argument, unless the value's type has a `Display` of its own:

- a value of a `model`, `class`, `enum` or `newtype` that adopts `Error`, directly or through a trait that extends `Error`;
- a defining error case or a closed family of authored error cases;
- a value of a type parameter bounded by `Error`, or by a trait that extends it;
- `self` in a default method of a trait that extends `Error`, where the type is the adopter's.

A type has a `Display` of its own when it:

- defines `__str__`, declared on the type, inherited from a class it extends, or supplied by an adopted trait or one of its supertraits;
- is an enum that declares values, such as `enum Code(str)`: a variant displays its value;
- adopts `Display`, directly or through a supertrait;
- carries `@derive(Display)`, which displays it as its `{value:?}` structure;
- takes a Rust derive macro named `Display`, forwarded with `@rust.derive(...)` or imported from a Rust crate and named in `@derive(...)`.

A type parameter has a `Display` of its own when one of its bounds is `Display` or supplies `__str__`. `{value:?}` renders `Debug`.

```incan
from std.traits.error import Error

model ParseFailure with Error:
    field: str
    reason: str

    def message(self) -> str:
        return f"cannot parse {self.field}: {self.reason}"


enum Code(str) with Error:
    Missing = "missing"

    def message(self) -> str:
        return "a required value is missing"


def describe[E with Error](error: E) -> str:
    return f"failed: {error}"


def main() -> None:
    failure = ParseFailure(field="age", reason="not a number")
    println(f"error {failure}")
    println(str(failure))
    println(describe(failure))
    println(str(Code.Missing))
```

| Expression | Output |
| --- | --- |
| `f"error {failure}"` | `error cannot parse age: not a number` |
| `str(failure)` | `cannot parse age: not a number` |
| `describe(failure)` | `failed: cannot parse age: not a number` |
| `str(Code.Missing)` | `missing` |

## See also

- [Error handling](../../explanation/error_handling.md): how errors are propagated and handled.
- [Define an error type with `Error`](../../how-to/error_handling_recipes.md#pattern-define-an-error-type-with-error).
