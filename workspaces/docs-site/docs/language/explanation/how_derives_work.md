# How derives work (Explanation)

This page explains what Incan “derives” mean at compile time, without requiring you to read compiler source.

For the derive catalog and exact user-facing rules, see:

- [Derives & traits (Reference)](../reference/derives_and_traits.md)

---

## The intent

Incan’s derive system exists to give you **out-of-the-box behavior** (Debug, Display, Eq, Ord, Hash, Clone, Default, serde derives, etc.) without boilerplate.

At a high level:

- you write `@derive(...)` on a `model`/`class`/`enum`/`newtype`
- the compiler selects the corresponding native implementations

---

## Where the “derive vocabulary” lives

Incan’s stdlib contains trait definitions that act as **documentation vocabulary** for derive names and dunder hooks.

Rust-backed derive macros enter through inspected `rust::` imports. The import names the concrete macro authority; the stdlib remains the stable vocabulary and signature registry for source-owned derive traits.

A module derive follows the same pattern. `@derive(json)` adopts each trait the `std.serde.json` module lists in its `__derives__`, `json.Serialize` and `json.Deserialize`, and those traits carry the Rust derives (`serde::Serialize`, `serde::Deserialize`) the compiled type needs. The adopted traits then work like any `with` adoption: `to_json()` is found on the type, and the type satisfies a `T with json.Serialize` bound.

---

## Derives vs dunders

Incan separates two cases:

- **Derives**: default, structural behavior (field-based)
- **Dunder hooks**: custom behavior (`__str__`, `__eq__`, `__lt__`)

Hashing has only the derive: a set or dict hashes through `@derive(Hash)` or `Hash` in `@rust.derive(...)`, and a method named `__hash__` is an ordinary method that does not provide it. Beside a `Hash` derive, an authored `__hash__` is refused, since it would never run, and so is an authored `__eq__` or `__ne__` that compares two values of the type (`(self, other: Self) -> bool`), since it could call two values equal that hash differently.

If you try to do *both* for the same capability, that’s a **conflict** and should be treated as an error: the compiler must not have to guess which implementation “wins”.

Example conflicts:

```incan
@derive(Eq)
model User:
    id: int

    def __eq__(self, other: User) -> bool:
        return self.id == other.id
```

The authoritative rule set (including the full conflict list) lives in:

- [Derives & traits (Reference)](../reference/derives_and_traits.md)

---

## How derive requirements are decided

Models, classes and enums require their field and payload types to implement their automatic derives, with the private-class exception described under [Automatic derives](../reference/derives_and_traits.md#automatic-derives). A set compares and hashes its elements, and a dict its keys, so their types must implement `Eq` and `Hash` ([Comparison → Hash](../reference/derives/comparison.md#set-elements-and-dict-keys)). For both requirements the checker refuses a type only when it knows the type lacks the derive. Builtin types and complete authored declarations provide that evidence, whether the declaration is local, imported from source or read from a compiled library. Incomplete derive evidence, including derives supplied by `@rust.derive(...)` whose result is not recorded, leaves the answer unknown and the Rust build makes the final check. A union has an additional restriction: a type-parameter member or a member with Rust identity, including a transparent `rusttype`, prevents its carrier from deriving `Eq` and `Hash`.

A generic function or method hashes its type parameter `T` when its body uses a value of type `T` as a set literal element, a dict literal key or a dict comprehension key, calls `set(...)` on a collection of `T`, or passes `T` on to a function or method that hashes it. That requirement is part of the callable's signature, so it is known before any body is checked and whatever order the declarations come in. A compiled library records it in its manifest as `Eq` and `Hash` bounds on the type parameter, marked as inferred, and a consumer applies them using the same rules for complete or unknown derive evidence described above.

The type argument checked is the one the call instantiates the parameter with, including the element type of a literal argument: `unique([Tag.A])` instantiates `T` as `Tag`. A type parameter declared `with (Eq, Hash)` is checked by those bounds instead.

When a generic function passes its own type parameter on to a callee that hashes it, what happens depends on where the callee lives:

- A callee from the same module or an imported source module moves the requirement onto the calling function: the caller now hashes that parameter too, and its own calls are checked.
- A compiled library's callee cannot do that, because the caller's generated signature carries only the bounds its declaration spells. So the forwarded type parameter is refused with `INCAN-T0114` unless it is declared `with (Eq, Hash)`.

```incan
from pub::hashing import unique  # a compiled library

def mine[T](items: list[T]) -> set[T]:
    return unique(items)  # refused: INCAN-T0114, T is not declared with (Eq, Hash)

def bounded[T with (Eq, Hash)](items: list[T]) -> set[T]:
    return unique(items)  # accepted
```

---

## Non-goals (deliberate omissions)

Some Python/Rust features are intentionally not part of Incan’s trait/derive surface area:

- **Context managers** (`__enter__` / `__exit__`): prefer scope-based cleanup RAII (Resource Acquisition Is  Initialization) style
- **Destructors** (`__del__` / `Drop` as a user feature): cleanup is automatic; exposing destruction hooks adds complexity
- **`__format__`**: `Display` (`__str__`) + f-strings cover most needs

### Resource management without context managers

Incan’s default approach is: allocate the resource, use it, and let scope end handle cleanup.

```incan
def process_file() -> Result[str, str]:
    file = File.open("data.txt")?
    content = file.read_all()?
    return Ok(content)
```

## Equality and hashing

Equal values must hash equally. A derived hash covers every field, so combining it with independently authored equality could give equal values different hashes. The [comparison contract](../reference/derives/comparison.md#hash) therefore states which equality declarations a hash derive refuses. Derive `Eq` together with `Hash` when field equality is the intended behavior. To retain independently authored equality, drop the `Hash` derive and do not use the type as a set element or dict key.
