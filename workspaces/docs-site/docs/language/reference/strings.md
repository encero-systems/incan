# Strings and bytes

| Type | Holds |
| --- | --- |
| `str` | Unicode text |
| `bytes` | A sequence of bytes |

Both have frozen forms for constants, `FrozenStr` and `FrozenBytes`. `FrozenStr` has every `str` method and also `is_empty() -> bool`; `FrozenBytes` has `decode` and `len() -> int`, and also `is_empty() -> bool`.

A bytes literal (`b"..."`) is a `bytes`. Where `FrozenBytes` is expected it is a `FrozenBytes`, and so it is at a union or `Option` destination whose only bytes type is `FrozenBytes` (`FrozenBytes | int`, `Option[FrozenBytes]`).

## `str` and `FrozenStr` destinations

| Value | Accepted where this is expected | Value at the destination |
| --- | --- | --- |
| A `FrozenStr` | `str`, `FrozenStr` | The same text, as the destination's type. |
| A `const` declared `str` | `str`, `FrozenStr` | The same text; the constant is a `FrozenStr`. |
| A string literal (`"text"`) | `str`, `FrozenStr` | The literal's text, as the destination's type. |
| Any other `str` value, such as a parameter | `str` | Refused at a `FrozenStr` destination (`INCAN-T0001`). |

A destination is a return value, an argument, an annotated binding, a field, a collection element, the matching member of a union (`FrozenStr | int`, `str | int`), and the payload of `Some(...)` where an `Option` of the type is expected. `isinstance(value, str)` is `true` for a `str` and for a `FrozenStr`.

```incan
const NAME: str = "policy"
const LABEL: FrozenStr = "label"

def frozen_or_int() -> FrozenStr | int:
    return NAME             # accepted

def maybe_frozen() -> Option[FrozenStr]:
    return Some(NAME)       # accepted

def maybe_text() -> Option[str]:
    return Some(LABEL)      # accepted

def frozen(value: str) -> FrozenStr:
    return value            # refused: a str parameter is not a FrozenStr (INCAN-T0001)
```

## Literals

| Literal | Value |
| --- | --- |
| `"text"`, `'text'` | A `str`; the quote style does not change the value. The literal ends on its line. |
| `"""text"""`, `'''text'''` | A `str` that may span lines; line breaks inside the quotes are part of the value, each as one `\n`, also in a file with CRLF line breaks. |
| `f"…{expr}…"`, `f'…{expr}…'` | An f-string: a `str` with each `{expr}` replaced by the formatted value of `expr` (see [F-strings](#f-strings)). `{{` and `}}` are a literal `{` and `}`. The literal ends on its line. |
| `b"…"`, `b'…'` | A `bytes` literal of ASCII characters and the escapes below. The literal ends on its line. |

Escape sequences:

| Escape | In `str` literals and f-strings | In `bytes` literals |
| --- | --- | --- |
| `\n` | U+000A | 0x0A |
| `\t` | U+0009 | 0x09 |
| `\r` | U+000D | 0x0D |
| `\\` | `\` | 0x5C |
| `\"` or `\'`, the literal's own quote | The quote | The quote's byte |
| `\u{H}` through `\u{HHHHHH}` | The Unicode scalar whose value is the one to six hexadecimal digits | Not an escape |
| `\0` | Not an escape | 0x00 |
| `\xNN` | Not an escape | The byte with hexadecimal value `NN` |

A Unicode scalar escape accepts uppercase or lowercase hexadecimal digits and must name a scalar from U+0000 through U+10FFFF other than the surrogate range U+D800 through U+DFFF. It is available in ordinary strings, f-string literal parts and docstrings. A malformed scalar escape is refused with `INCAN-P0102`.

A backslash followed by any other character is not an escape: the value holds the backslash and the character. In particular, `\u` without an opening `{` is ordinary text.

Refused (`INCAN-P0001`): a line break inside a `"…"` or `'…'` string, an f-string or a `bytes` literal; a literal without its closing quote; a non-ASCII character in a `bytes` literal; a `\x` in a `bytes` literal that is not followed by two hexadecimal digits; a `}` in an f-string that neither closes an `{expr}` nor is part of `}}`.

See [Source security](source_security.md) for the controls that must be written with a visible scalar escape rather than copied literally into source.

## Indexing and slicing

| Form | Result |
| --- | --- |
| `s[i]` | A `str` holding the Unicode scalar at position `i`; negative `i` counts from the end. An index out of range raises `IndexError`. |
| `s[start:end:step]` | A new `str` of the scalars from `start` up to but not including `end`, taking every `step`-th; a negative index counts from the end, each part is optional, and `step` defaults to `1`. A negative `step` walks backwards (`s[::-1]` reverses). `step == 0` fails with `ValueError`. |

Positions and lengths count Unicode scalars, not bytes. The same forms apply to `list[T]`, over its elements.

Refused (`INCAN-T0001`): an index or slice part that is not an `int`, and an assignment to `s[i]`.

## `str` methods

| Signature | Contract |
| --- | --- |
| `upper() -> str` | Uppercase copy. |
| `lower() -> str` | Lowercase copy. |
| `strip() -> str` | Copy without leading and trailing whitespace. |
| `replace(old: str, new: str) -> str` | Copy with every occurrence of `old` replaced by `new`. |
| `split(separator: str) -> list[str]` | Pieces between occurrences of `separator`, in order. |
| `split() -> list[str]` | A one-item list holding the receiver. |
| `split_whitespace() -> list[str]` | Pieces separated by runs of Unicode whitespace; no empty pieces. |
| `join(parts: list[str]) -> str` | `parts` concatenated with the receiver between each pair: `", ".join(names)`. |
| `contains(needle: str) -> bool` | Whether `needle` occurs in the receiver. |
| `startswith(prefix: str) -> bool`, `starts_with(prefix: str) -> bool` | Whether the receiver starts with `prefix`. |
| `endswith(suffix: str) -> bool`, `ends_with(suffix: str) -> bool` | Whether the receiver ends with `suffix`. |
| `len() -> int` | The number of Unicode scalars; `len(s)` is the same value. |
| `to_string() -> str` | The receiver itself. |
| `encode(encoding: str = "utf-8") -> bytes` | The text's UTF-8 bytes. `encoding` accepts `"utf-8"` and `"utf8"`, compared case-insensitively with `_` read as `-`. A literal label naming any other codec is refused (`INCAN-T0001`); a run-time label naming another codec raises `ValueError`. |

Each method takes its arguments by position; `encoding` may also be passed by name: `s.encode(encoding="utf-8")`. Refused (`INCAN-T0001`): any other named argument, and an unpacked argument, on a `str` or `FrozenStr` receiver.

`encode` evaluates and validates its encoding label before evaluating the receiver. An invalid run-time label raises `ValueError` without evaluating the receiver.

```incan
def main() -> None:
    text = "a,b"
    println(text.replace("a", "b"))              # accepted
    data = text.encode(encoding="utf-8")         # accepted
    println(text.replace(old="a", new="b"))      # refused: named argument (INCAN-T0001)
```

## `str` operators

| Expression | Operands | Result |
| --- | --- | --- |
| `a + b` | Two `str` or `FrozenStr` values | A new `str`: `a` followed by `b` |
| `a == b`, `a != b`, `a < b`, `a <= b`, `a > b`, `a >= b` | Two `str` or `FrozenStr` values | `bool`; ordering compares the texts by Unicode scalar value, scalar by scalar |
| `needle in s`, `needle not in s` | A `str` or `FrozenStr` needle and receiver | `bool`: whether `needle` occurs in `s`, as `s.contains(needle)` |
| `s += t` | A `str` target and a `str` or `FrozenStr` value | Writes `s + t` to the target (see [Compound assignment](numeric_semantics.md#compound-assignment)) |

Refused (`INCAN-T0001`): `+` with one `str` operand and one of another type, `*` with a `str` operand, and `in` or `not in` with a `str` receiver and a needle of another type.

```incan
def main() -> None:
    sentence = "the quick fox"
    found: bool = "quick" in sentence       # accepted
    missing: bool = "slow" not in sentence  # accepted
    mut line = "a"
    line += "b"                             # accepted
    first: str = sentence[0]                # accepted
    count = 1 in sentence                   # refused: the needle is not a str
    twice = line * 2                        # refused: no * on str
```

## `bytes` methods

`len(b)` is the number of bytes.

| Signature | Contract |
| --- | --- |
| `len() -> int` | The number of bytes; `len(b)` is the same value. |
| `decode(encoding: str = "utf-8", errors: str = "strict") -> Result[str, ValidationError]` | `Ok` of the bytes read as UTF-8 text. `encoding` follows the same rule as `str.encode`, except that a run-time label naming another codec returns `Err` with `code` `unknown-encoding`. `errors` is `"strict"`, which returns `Err` with `code` `invalid-utf8` at the first malformed sequence (the message names its byte offset), or `"replace"`, which substitutes U+FFFD for each malformed sequence and always returns `Ok`; any other literal policy is refused (`INCAN-T0001`), and any other run-time policy returns `Err` with `code` `unknown-errors-policy`. |

`encoding` and `errors` may be passed by position or by name.

`decode` evaluates and validates the encoding label first, then the error policy, then the receiver, regardless of the written order of named arguments. Each expression runs once. A rejected encoding skips the policy and receiver; a rejected policy skips the receiver. These rules also apply to `FrozenBytes`.

## `bytes` operators

| Expression | Operands | Result |
| --- | --- | --- |
| `a + b` | Two `bytes` or `FrozenBytes` values | A new `bytes`: `a` followed by `b`; in a `const`, a `FrozenBytes` |
| `a == b`, `a != b`, `a < b`, `a <= b`, `a > b`, `a >= b` | Two `bytes` or `FrozenBytes` values | `bool`; ordering compares the bytes by value, byte by byte |
| `needle in b`, `needle not in b` | A `bytes` or `FrozenBytes` needle and receiver | `bool`: whether `needle` occurs in `b` as one contiguous run of bytes; the empty needle occurs in every value |
| `b += c` | A `bytes` target and a `bytes` or `FrozenBytes` value | Writes `b + c` to the target (see [Compound assignment](numeric_semantics.md#compound-assignment)) |

Bytes and text never convert into each other implicitly. Refused (`INCAN-T0001`): `+`, `+=`, a comparison, `in` or `not in` with one bytes operand and one text operand, in either order, with a hint to encode the text with `encode()` or decode the bytes with `decode()`; `+` with one bytes operand and one of another type; `*` with a bytes operand; and `in` or `not in` with a bytes receiver and a needle of another type, an `int` included, as text has no single-scalar probe either.

```incan
const MAGIC: FrozenBytes = b"\x89PNG"

def main() -> None:
    header = MAGIC + b"\r\n"                # accepted: a new bytes
    mut packet = header + b"body"           # accepted
    packet += MAGIC                         # accepted
    found = MAGIC in packet                 # accepted: true
    ordered = header < packet               # accepted: true
    labeled = packet + "end"                # refused: encode the text with "end".encode()
    same = packet == "body"                 # refused: encode the text or decode the bytes
```

## F-strings

An f-string interpolates any expression between `{` and `}`; the value is formatted through `Display`. The only supported format spec is `?`, which selects `Debug`. Any other format spec is refused with `INCAN-T0001`.

The braces hold exactly one expression, optionally followed by `:` and a format spec. Spaces around the expression are allowed, and a string literal or a nested f-string in it may hold `{` and `}`. A line break inside an interpolation is allowed only within an open bracket of its expression, as in a call wrapped over several lines.

Refused (`INCAN-P0001`), at the first token that does not belong: empty braces; text that is not an expression, such as `{a +}` or `{g(a}`; anything after the expression, such as a second expression (`{a b}`, `{a, b}`), a keyword (`{1 if c else 0}`), `=` or a comment; and text after the `?` spec. Incan has no conditional expression of the form `a if condition else b`: choose the value with a [`match` expression](match_patterns.md#match-values) before the f-string and interpolate its name.

| Spec | Formatting |
| --- | --- |
| `{value}` | The value's display text (see [Display](#display)) |
| `{value:?}` | `Debug`: the value's structure, for example `Point(x=10, y=20)` |

Refused in a `{value:?}` part (`INCAN-T0103`): a `Generator`, a function, and a value whose type, or a type inside it, implements no `Debug`, such as a `JoinHandle[T]`.

```incan
def numbers() -> Generator[int]:
    yield 1

def main() -> None:
    items = [1, 2]
    println(f"{items:?}")         # accepted
    gen = numbers()
    println(f"{gen:?}")           # refused: a generator has no Debug form (INCAN-T0103)
```

See [String representation](./derives/string_representation.md) for how a type provides `Display` and `Debug`.

## Display

`print(value)`, `println(value)`, `str(value)` and an f-string `{value}` part render the same text for the same value. `print` and `println` with several arguments render each argument and separate them with one space.

| Value | Displayed text |
| --- | --- |
| `str`, `FrozenStr` | The text itself, unquoted |
| `int` and the exact-width integers | Decimal digits |
| `bool` | `true` or `false` |
| `float` (`f64`) | Decimal digits with a decimal point or an exponent, below |
| `f32` | The shortest digits that round-trip, below |
| A `model`, `class`, `enum` or `newtype` that defines `__str__`, inherits it from a class it extends, or takes it from an adopted trait such as `Display` (`with Display`) | What `__str__` returns |
| A `model`, `class`, `enum` or `newtype` that takes `Display` from a Rust derive macro named `Display`, written in `@rust.derive(...)` or imported from a Rust crate and named in `@derive(...)` | The text that derive writes |
| An enum that declares values | The variant's value |
| A `model`, `class`, `enum` or `newtype` that derives `Display` | Its `{value:?}` structure: `Point(x=1, y=2)` |
| A type that adopts `Error` and has no `Display` by the rows above | What `message()` returns (see [Displaying an error](./stdlib_traits/error.md#displaying-an-error)) |
| A value of a type parameter bounded by `Display`, by `Error`, or by a trait that declares `__str__` | The display text of the type argument's value |
| Tuple | `(10, 20)` |
| `list` | `[1, 2, 3]` |
| `dict` | `{"a": 1}` |
| `set` | `{1, 2}` |
| `Option` | `Some(1)` or `None` |
| `Result` | `Ok(2)` or `Err("bad")` |
| `FrozenList`, `FrozenSet`, `FrozenDict` | As `list`, `set` and `dict`: `[1, 2, 3]`, `{1, 2}`, `{"a": 1}` |

- Inside a tuple, list, dict, set, frozen collection, `Option` or `Result`, every element or payload displays as its `{value:?}` structure: a `str` is quoted (`["a", "b"]`), a `float` keeps its decimal point and uses an unsigned exponent from `1e16` up and below `1e-4` (`[100.0, 1e16]`), a model or class shows its fields even when its type defines `__str__` (`[Point(x=1, y=2)]`), an enum value shows its variant (`[Red]`), and a union value shows its member's structure. The entry order of a set or a dict is unspecified.
- A `float` always shows a decimal point or an exponent. An integral value keeps its decimal point (`100.0`); the shortest digits that round-trip are used (`1.5`, `0.30000000000000004`); positional notation holds while the magnitude is at least `1e-4` and below `1e16` (`10000000000.0`), and outside that range the value uses an exponent with an explicit sign and at least two digits (`1e+16`, `1.5e-07`); the non-finite values are `inf`, `-inf` and `nan`.
- An `f32` displays the shortest digits that round-trip in positional notation, with no forced decimal point (`100`, `1.5`). An `f64` is a `float` and displays as one.

Refused in every display position (`INCAN-T0103`):

- a union value (`int | str`); a member bound by narrowing displays as its own type (see [Union types](./union_types.md#narrowing));
- a `Generator`;
- a function;
- `bytes`, `FrozenBytes`;
- a value of type `None`;
- a `model`, `class`, `enum` or `newtype` value whose type provides no `Display` by a row above: it has no `__str__`, takes no `Display` from a Rust derive macro, is not an enum that declares values, does not derive `Display`, and does not adopt `Error`;
- a tuple, list, dict, set, frozen collection, `Option` or `Result` that holds a `Generator`, a function, `bytes` or `FrozenBytes` at any depth;
- a value of a type parameter that has no bound on `Display`, on `Error`, or on a trait that declares `__str__`.

```incan
model Point:
    x: int
    y: int

enum Color:
    Red

enum Level(str):
    WARN = "warn"

def main() -> None:
    items: list[int] = [1, 2, 3]
    print(items)              # accepted
    println(str(items))       # accepted
    println(f"{Level.WARN}")  # accepted
    point = Point(x=1, y=2)
    println(f"{point:?}")     # accepted
    println(point)            # refused: Point defines no __str__ (INCAN-T0103)
    println(str(Color.Red))   # refused: Color declares no values (INCAN-T0103)
```

| Expression | Output |
| --- | --- |
| `print(items)`, `str(items)`, `f"{items}"` | `[1, 2, 3]` |
| `f"{Level.WARN}"` | `warn` |
| `f"{point:?}"` | `Point(x=1, y=2)` |

### `Display` bounds

A type argument for a type parameter bounded by `Display` (`def show[T with Display](value: T)`) satisfies the bound when it provides `Display` by the rule above. `int`, `float`, the exact-width numeric types, `bool`, `str` and `FrozenStr` satisfy it.

- Refused (`INCAN-T0103`): a type argument whose values have no printed form, as listed above.
- Refused (`INCAN-T0001`): a tuple, list, dict, set, `Option` or `Result` type argument. Each displays its structure in a display position but does not provide `Display`.

```incan
model Point:
    x: int

enum Level(str):
    WARN = "warn"

def show[T with Display](value: T) -> str:
    return f"{value}"

def main() -> None:
    a = show(1)               # accepted
    b = show(Level.WARN)      # accepted
    c = show(Point(x=1))      # refused: Point defines no __str__ (INCAN-T0103)
    d = show([1, 2])          # refused: list does not provide Display (INCAN-T0001)
```

## See also

- [String processing](../how-to/string_processing.md) — recipes for splitting, joining, cleaning and encoding text.
- [Displaying a value with no printed form](../how-to/error_messages.md#displaying-a-value-with-no-printed-form) — what to display instead when a value is refused with `INCAN-T0103`.
- [Binary-text encoding](../how-to/binary_text_encoding.md) — moving bytes through text formats and decoding at boundaries.
- [Rust types for Python developers](../how-to/rust_types_for_python_devs.md)
- [Strings and formatting (tutorial)](../tutorials/book/07_strings_and_formatting.md)
