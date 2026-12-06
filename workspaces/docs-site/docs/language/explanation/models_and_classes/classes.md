# Classes

A `class` is Incan’s **behavior-first** type: it models an object with methods, mutable state, and inheritance.

If you’re deciding between `model` and `class`, start with the [Models & classes overview](index.md). This page focuses on how classes behave once you’ve chosen them.

## Quick start

```incan
class Counter:
    value: int  # (1)

    pub def get(self) -> int:  # (2)
        return self.value

    pub def increment(mut self) -> None:  # (3)
        self.value += 1

def main() -> None:
    mut c = Counter(value=0)  # (4)
    c.increment()
    println(c.get()) # (5)
    println(c.value) # (6)
```

1. Fields define object state. See [Defining fields](#defining-fields).
2. Read-only methods take `self`. See [Methods and receivers (`self` vs `mut self`)](#methods-and-receivers-self-vs-mut-self).
3. Mutating methods take `mut self`. See [Methods and receivers (`self` vs `mut self`)](#methods-and-receivers-self-vs-mut-self).
4. Construction is keyword-only (named arguments). See [Constructing a class](#constructing-a-class).
5. Running a method on an object returns the result of the method. See [Methods and receivers (`self` vs `mut self`)](#methods-and-receivers-self-vs-mut-self).
6. Member access uses canonical field names. See [Field access](#field-access).

The key ideas:

- **A `class` is behavior-first**: methods are the primary API.
- **A `class` can be stateful**: use `mut self` for methods that modify fields.
- **A `class` can inherit**: single inheritance with `extends` for behavior reuse and method overrides.
- **Schema mapping is not a class feature**: classes don’t support field aliases/metadata; use a model for wire mapping.

!!! info "Glossary"
    - **field**: a named piece of state stored on the object (e.g. `value: int`)
    - **method**: a function defined on the class (e.g. `def increment(...)`)
    - **receiver**: the first parameter of a method (`self` or `mut self`)
    - **override**: redefining a method in a child class so the child version is used
    - **composition**: building larger types by putting one value inside another (e.g. a class holding a model)

??? info "Coming from Rust?"
    In the current backend, Incan `class`es lower to Rust `struct`s + `impl`s, but the surface syntax is closer to Python.

    - `def m(self)` corresponds to an immutable receiver (roughly like `&self`)
    - `def m(mut self)` corresponds to a mutable receiver (roughly like `&mut self`)
    - `extends` is compile-time reuse + explicit overrides; it does **not** introduce subtyping

??? info "Coming from Python?"
    - `self` works like Python’s `self`.
    - `mut self` is explicit: methods that modify fields must take `mut self`.
    - If you’re looking for Pydantic-like “data models” (DTOs, wire formats, schema mapping), prefer `model`.

??? info "Coming from TypeScript / JavaScript?"
    - `self` is the object (roughly like JS/TS `this`).
    - Construction is keyword-only (`Point(x=..., y=...)`); there is no `constructor(...)` method.
    - `extends` does **not** introduce subtyping (a child value can’t be used where the parent type is required); use traits/enums for polymorphism.

## Defining fields

A `class` declares object state as typed fields.

- Syntax: `name: Type`
- Public field syntax: `pub name: Type`
- Optional defaults: `name: Type = expr`

Fields are private by default, even when the class itself is `pub`. A private field may be accessed from methods on the declaring class, but external code and child classes must use `pub` fields or methods.

Field metadata and aliases (`[alias="..."]`, `[description="..."]`, or `as "..."`) are **not supported** on classes.

```incan
pub class UserService:
    repo: UserRepository
    pub logger_name: str

    def repository(self) -> UserRepository:
        return self.repo
```

## Constructing a class

Class construction is **keyword-only** (named arguments).

```incan
class Point:
    x: int
    y: int

def main() -> None:
    p = Point(x=10, y=20)
```

This keeps call sites explicit and stable as you add/reorder fields.

Constructor keys are the declared field names (including inherited fields).

??? tip "Coming from Python?"
    In Incan you don’t write an `__init__`/init method for classes; the declared fields (including inherited fields) define the constructor keys.

Rules:

- **No positional args**: `Point(10, 20)` is not supported.
- **Unknown fields are errors**: `Point(z=1)` is a type error.
- **Duplicates are errors**: `Point(x=1, x=2)` is a type error.
- **Missing required fields are errors**: if a field has no default, you must pass it.
- **Private fields are not external constructor keys**: code outside the declaring class, including a child class, must call a `pub` constructor method or use fields declared `pub`.

Importing a public class does not make its private fields constructor keys or readable fields. Private defaults are still applied by the declaring provider when external code omits those fields, including through direct imports, aliases, and multi-hop public facade re-exports. A later `value.private_field` access remains a type error outside methods on the declaring class.

## Field access

Access a field with dot syntax:

```incan hl_lines="3"
def main() -> None:
    c = Counter(value=0)
    println(c.value)
```

Because classes don’t support field aliases/metadata (the way a `model` would), member access always uses the canonical field name. Private fields can only be read or written from methods on the declaring class; use `pub` for fields that are part of the public object surface.

For derived field-like values, use a computed property:

```incan
class Counter:
    value: int

    property doubled -> int:
        return self.value * 2

def demo(c: Counter) -> int:
    return c.doubled
```

Computed properties read like fields but execute a body on each read. See: [Computed properties](../../reference/computed_properties.md).

## Methods and receivers (`self` vs `mut self`)

Use `self` for read-only methods and `mut self` for methods that modify the object.

```incan
class Counter:
    value: int

    pub def get(self) -> int:
        return self.value

    pub def increment(mut self) -> None:
        self.value += 1
```

## Method visibility

Methods follow the same rule as fields: a method is private to its class unless it is marked `pub`, whether or not the class itself is `pub`. `pub def` makes a method part of the class's surface, callable from functions, other types, other modules and consumers of a compiled library. An unmarked method is a helper that only the class's own methods may call; a child class's methods may not call the unmarked methods it inherits.

```incan
pub class Ledger:
    pub total: int

    pub def report(self) -> str:
        return f"checksum {self.checksum()}"

    def checksum(self) -> int:
        return self.total * 31
```

`Ledger(total=4).report()` works anywhere; `Ledger(total=4).checksum()` outside `Ledger`'s methods is refused with "Method 'checksum' on 'Ledger' is private".

A method that implements a trait's method takes the trait's visibility instead, so it carries no `pub` of its own; neither does a language hook such as `__eq__` or `__str__`, which the language calls by name. See [Method visibility (Reference)](../../reference/functions.md#method-visibility).

## Static methods (`@staticmethod`)

--8<-- "_snippets/language/decorators/staticmethod.md"

Another example — a utility method that doesn't need instance state:

```incan
class MathUtils:
    precision: int = 2

    @staticmethod
    pub def clamp(value: int, low: int, high: int) -> int:
        if value < low:
            return low
        if value > high:
            return high
        return value

def main() -> None:
    println(MathUtils.clamp(15, 0, 10))  # 10
```

See also: [Decorators reference](../../reference/derives_and_traits.md#decorators-staticmethod-requires)

## Class methods (`@classmethod`)

Use `@classmethod` for a method that is called on the type rather than on an instance, but still belongs to that type. Its most common use is a constructor-style API: a named way to build a value from some other input.

```incan
model UserId:
    value: int

    @classmethod
    def parse(cls, text: str) -> Self:
        return cls(value=int(text))

def main() -> None:
    user_id = UserId.parse("42")
```

Unlike an instance method, a class method does not take `self`. Its first parameter, `cls`, stands for the declaring type and is called like its constructor. Unlike a static method, which names its type explicitly (`Temperature(celsius=...)`), a class method builds through `cls` and returns `Self`, so it reads as a hook on the type itself. For a generic type, `Self` and `cls` keep the call site's type arguments: `Box[int].make(1)` builds a `Box[int]`.

See also: [`@classmethod` reference](../../reference/derives_and_traits.md#classmethod)

## Inheritance (`extends`) and overrides

Classes support single inheritance:

```incan
class Animal:
    name: str

    pub def speak(self) -> str:
        return "..."

class Dog extends Animal:
    breed: str

    pub def speak(self) -> str:
        return "Woof!"
```

A child class constructor includes inherited fields:

```incan
def main() -> None:
    d = Dog(name="Rex", breed="Labrador")  # `name` comes from `Animal`
    println(d.speak())
```

Notes:

- Inheritance is for behavior reuse and method overrides.
- `extends` does **not** introduce subtyping: you cannot use a `Dog` value where an `Animal` value is required.
- A bare generic parent takes the child's type parameters in declaration order. The two classes must declare the same number of type parameters. For example, `class Child[A, B] extends Parent` binds the first parameter of `Parent` to `A` and the second to `B`.
- Inherited fields keep their original names and storage slots. Declaring a field with the same name in the child is a type error.
- A method that passes `self` to a parameter requiring its declaring class cannot be inherited as written. Change the parameter to a trait both classes adopt or override the method in the child.
- Overrides are explicit: if you define a method with the same name in a child class, it overrides the parent method.

If you only need a larger data shape, prefer composition with models. See [Using models inside classes](#using-models-inside-classes-common-pattern).

## Trait composition (`with ...`)

Both a `class` and a `model` can implement traits:

```incan
trait Loggable:
    def log(self, msg: str) -> None: ...

class Service with Loggable:
    name: str

    def log(self, msg: str) -> None:
        println(f"[{self.name}] {msg}")
```

Traits are behavior-only (no storage). A trait default method may assume certain fields exist on the adopter; use `@requires(...)` to declare that contract in a trait.

See:

- [Traits as language hooks (Explanation)](../traits_as_language_hooks.md)
- [Derives & traits (Reference)](../../reference/derives_and_traits.md)

## Using models inside classes (common pattern)

This is composition: it’s common to use models for data and classes for behavior.

A simple example:

```incan
model AnimalData:
    name: str
    species: str

class AnimalService:
    data: AnimalData

    def describe(self) -> str:
        return f"{self.data.name} ({self.data.species})"
```

A more complex example:

```incan
from std.serde import json

@derive(json)
model User:
    id: int
    email: str

class UserService:
    users: list[User]

    pub def get_emails(self) -> list[str]:
        return [u.email for u in self.users]

def main() -> None:
    # defining the users (models)
    alice = User(id=1, email="alice@example.com")
    bob = User(id=2, email="bob@example.com")
    zephod = User(id=42, email="zephod@example.com")

    # defining the service (class)
    service = UserService(users=[alice, bob, zephod])
    
    println(service.get_emails())  # ["alice@example.com", "bob@example.com", "zephod@example.com"]
```

## Reflection helpers

Classes provide:

- `__class_name__() -> str`
- `__fields__() -> FrozenList[FieldInfo]`

Unlike models, classes do not support per-field aliases/metadata, so `FieldInfo.alias` and `FieldInfo.description` are always `None` and `FieldInfo.wire_name == FieldInfo.name`.

See: [Reflection (Reference)](../../reference/reflection.md)

## Common pitfalls

- **Using a class for schema mapping**: if you need wire keys/aliases, use a model (and embed it in a class if needed).
- **Forgetting `mut self`**: if a method assigns to `self.field`, it must take `mut self`.
- **Forgetting `mut` on the binding**: a `mut self` method is called through a binding declared `mut`, such as `mut c = Counter(value=0)`; through `c = Counter(value=0)` the call is refused.
- **Using inheritance for data reuse**: prefer composition for data shapes; use `extends` for behavior reuse and overrides.
