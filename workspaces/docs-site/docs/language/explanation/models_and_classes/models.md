# Models

A `model` is Incan's **data-first** type: you declare typed fields, and you get a predictable data shape that works well for configs, DTOs, and serialization.

If you're deciding between `model` and `class`, start with the [Models & classes overview](index.md). This page focuses on how models behave once you've chosen them.

## Quick start

```incan
from std.serde import json

@derive(json)
model Account:
    type_ [description="Account tier"] as "type": str  # (1)
    is_admin: bool = false  # (2)

def main() -> None:
    a = Account(type="premium")  # (3)
    println(a.type)              # (4)
    println(json_stringify(a))   # (5)
```

1. Per-field schema metadata/aliases are model-only. See [Field metadata and schema-safe aliases](#field-metadata-and-schema-safe-aliases).
2. Defaults make a field optional at construction sites. See [Defining fields and defaults](#defining-fields-and-defaults).
3. Construction is keyword-only, and alias keys may be used. See [Constructing models (keyword-only)](#constructing-models-keyword-only).
4. Member access may use aliases when they are identifier/keyword-shaped. See [Field access](#field-access).
5. Serialization uses aliases as JSON keys. See [Serialization](#serialization).

**The key ideas**:

- **A `model` is field-defined**: fields are the data shape, and each field is public only when explicitly marked `pub`.
- **Construction is keyword-only**: model constructors use named arguments.
- **Defaults are part of the type**: a default makes a field optional at construction sites.
- **Schema mapping is model-only**: models support field aliases/metadata for wire formats.
- **No inheritance**: use composition instead of `extends`.

!!! info "Glossary"
    - **DTO (Data Transfer Object)**: a type whose job is to carry data between layers or systems (e.g., API payloads)
    - **wire format**: how data looks when sent over the network (e.g., JSON keys)
    - **schema**: the expected shape/structure of data (field names, types)
    - **alias**: an alternate name for a field used in wire formats (e.g., `"type"` instead of `type_`)
    - **metadata**: additional information about a field (e.g., a description or an alias)

??? info "Coming from Rust?"
    In the current backend, both `model` and `class` lower to Rust `struct`s + `impl`s. A `model` is semantically "this is data"; a `class` is "this is an object with behavior".

    - `def m(self)` corresponds to an immutable receiver (roughly like `&self`)
    - `def m(mut self)` corresponds to a mutable receiver (roughly like `&mut self`)
    - Models can have methods, but they're typically pure helpers (no mutation)

??? info "Coming from Python (pydantic / dataclasses)?"
    - A `model` is like a pydantic `BaseModel` or a `@dataclass`: you declare fields, and construction is keyword-based.
    - You don't write `__init__`; the declared fields define the constructor keys.
    - Field aliases (`as "type"`) work like pydantic's `Field(alias="type")`.
    - `@derive(Validate)` is the Incan equivalent of pydantic validators / `model_validator`.

??? info "Coming from TypeScript / JavaScript?"
    - A `model` is like a TypeScript `interface` or `type`, but with runtime presence (it lowers to a concrete value type).
    - Use models for API request/response payloads (DTOs).
    - Field aliases let you keep code-safe names (`type_`) while matching JSON keys (`"type"`).

## Defining fields and defaults

A model is a list of fields with types, optionally with defaults:

```incan
model Config:
    host: str = "localhost"
    port: int = 8080
```

Rules:

- **Required vs optional**:
    - A field **without** a default is required at construction time.
    - A field **with** a default may be omitted (the default is used).
- **Type checking**: default expressions must be compatible with the field type.
- **Names in a default**: fields are not names in scope, in a default or in a method; a method reads them through `self`. A name in a default means what it means in the declaring module, so `stamp: str = stamp("default")` calls the module's `stamp` function.
- **Declaration order**: a field type or a method signature may name a model, class, enum, trait or type alias declared further down the same module; a method returning a model declared after its owner gives callers that model's fields like any other.

### Field visibility on a public model

`pub model` exports the model type; it does not implicitly export every field. Fields use the same visibility rule as other declarations: add `pub` to expose a field, and omit it to keep the field private to the declaring model:

```incan
pub model SealedEnvelope:
    body: str = ""
    pub envelope_id: str

    @staticmethod
    pub def create(body: str, envelope_id: str) -> SealedEnvelope:
        return SealedEnvelope(body=body, envelope_id=envelope_id)

    pub def size(self) -> int:
        return len(self.body)
```

Privacy is type-private. Methods declared on `SealedEnvelope` may read, construct, or pattern-match its private fields. Top-level functions, sibling modules, other model/class methods, re-export consumers, and compiled-library consumers may not.

Incan 0.4 promoted every field of a `pub model` to public. When migrating a DTO-style public model to 0.5, add `pub` to each field that forms part of its public constructor, member-access, pattern, or reflection surface. Leaving a field unmodified now intentionally seals it behind methods on the owning model.

### Method visibility

Methods follow the same rule as fields. On a `pub model`, an unmarked method is private to the model: `create` and `size` above are marked `pub` because they are the model's surface, and a call to an unmarked method from a top-level function, another type or another module is refused with "Method 'size' on 'SealedEnvelope' is private". On a model without `pub`, unmarked fields and methods alike are visible wherever the model is, which is its own module. A method that implements a trait's method takes the trait's visibility, and a language hook such as `__eq__`, `__str__` or a derived model's `validate` is callable wherever the model is, so neither is marked `pub`. See [Method visibility (Reference)](../../reference/functions.md#method-visibility).

Earlier releases made every method public. When migrating, add `pub` to each method of a `pub model` that code outside the model calls, as 0.5 asked for its fields.

## Field metadata and schema-safe aliases

Models support per-field metadata for schema/wire formats:

- `alias="..."`: wire/schema name
- `description="..."`: documentation string
- **sugar**: `name as "wire"` is equivalent to `name [alias="wire"]`

Fields can also retain rename continuity without changing their current source or wire spelling. `renamed_from` lists earlier declared names in chronological order, and `canonical=false` records that a field does not participate in a canonical stored hash:

```incan
model Customer:
    email_address [renamed_from="email"] as "email": str
    display_name [renamed_from=["name", "full_name"], canonical=false]: str
```

The earlier names are history, not additional constructor or decoder keys. See the [field metadata reference](../../reference/field_metadata.md) for the complete key and refusal contract.

```incan
from std.serde import json

@derive(json)
model Account:
    type_ [description="Account tier"] as "type": str
```

??? tip "When would I use an alias?"
    Use an alias when:

    - The wire format uses a **keyword** (like `"type"`, `"from"`, `"class"`) that you can't use as an identifier.
    - The wire format uses a **non-identifier** (like `"1"`, `"my-field"`, `"@id"`).
    - You want a **shorter/clearer name in code** while matching an external schema (like "created_at" instead of "createdAt").

### Using aliases in code

When a field has an alias, you may use that alias in three places:

- member access: `a.type`
- constructor keys: `Account(type="premium")`
- destructuring patterns: `Account(type="premium") => ...`

This lets you keep a safe canonical identifier (`type_`) while still matching external schemas (`"type"`). Only aliases that are identifier/keyword-shaped can be used in code.

### Aliases are strings, not identifiers

Aliases are **wire keys**, so they can be any string (including non-identifier values like `"1"`). Aliases participate in wire mapping (e.g. JSON) and reflection.

In **code**, only identifier/keyword tokens are accepted in these three positions:

- member access: `obj.<name>`
- constructor named arguments: `Type(<name>=...)`
- destructuring pattern keys: `Type(<name>=pat)`

So non-identifier aliases can't be written in code. In those cases, use the **canonical field name** in code and keep the alias for wire mapping and reflection.

```incan
from std.serde import json

@derive(json)
model WeirdWireKeys:
    one [alias="1"]: int

def demo(w: WeirdWireKeys) -> int:
    return w.one  # canonical name in code

# Wire I/O (conceptually):
#   Deserialize: {"1": 7} -> WeirdWireKeys(one=7)
#   Serialize: WeirdWireKeys(one=7) -> {"1": 7}
```

??? info "What counts as a code-spellable alias?"
    A code-spellable alias is one you can write in the three code positions above because it *looks like* an identifier (e.g. `"todays_date"`) or a keyword that Incan allows in those positions (e.g. `"type"`).

    Other aliases are valid wire keys but not valid code names (e.g. `"1"`, `"created at"`). Use the canonical field name in code; the alias is used for wire mapping and reflection.

### Alias constraints (to avoid ambiguity)

Within a model:

- aliases must be **non-empty** and contain at least one non-whitespace character
- aliases must be **unique**
- aliases must not collide with any canonical field name
- aliases must not collide with any **visible member name** on the model (fields/methods, including built-in helpers and members introduced by derives/traits)
- aliases are matched by **exact string equality** (no Unicode normalization, no case-folding)
- leading/trailing whitespace is allowed and **significant** (so `"id"` and `" id "` are different wire keys)

## Constructing models (keyword-only)

Model construction uses **named arguments**:

```incan
model Point:
    x: int
    y: int

def main() -> None:
    p = Point(x=10, y=20)
```

Rules:

- **No positional args**: `Point(10, 20)` is not supported.
- **Unknown fields are errors**: `Point(z=1)` is a type error.
- **Duplicates are errors**: `Point(x=1, x=2)` is a type error.
- **Missing required fields are errors**: if a field has no default, you must pass it.
- **Private keys are owner-only**: code outside the declaring model cannot provide a private field by its canonical name or alias.

A private field therefore needs a default when callers should use the ordinary public constructor. If it has no default, expose a static factory method on the declaring model so construction remains inside the model's trusted boundary.

## Field access

Access a field with dot syntax:

```incan
def area(p: Point) -> int:
    return p.x * p.y
```

If a field has an alias, you may use either the canonical name or the alias for member access (when the alias is identifier/keyword-shaped). The canonical name always works.

Aliases do not weaken privacy. Neither `value.secret` nor `value.wire_secret` is permitted outside the declaring model when `secret [alias="wire_secret"]` is private.

If you need behavior, you can still define methods on a model (often pure helpers):

```incan
model Point:
    x: int
    y: int

    def area(self) -> int:
        return self.x * self.y
```

For derived field-like values, use a computed property instead of a zero-argument method:

```incan
model Point:
    x: int
    y: int

    property area -> int:
        return self.x * self.y

def demo(p: Point) -> int:
    return p.area
```

Use `property` for an argument-free projection that reads like an attribute. Use `def` when the caller supplies arguments or when the call should make options, external effects, or expensive computation visible. Each property read runs its body, so store or cache a value explicitly if it should be reused. The compiler implements the read as a zero-argument call.

See [Computed properties](../../reference/computed_properties.md).

Models also support `@staticmethod` for methods that belong to the type rather than an instance:

```incan
model Point:
    x: int
    y: int

    @staticmethod
    def origin() -> Point:
        return Point(x=0, y=0)
```

See: [Classes: Static methods](classes.md#static-methods-staticmethod) for full details.

## Serialization

With `@derive(json)`, a model serializes/deserializes as a JSON object.

If a field has an alias, that alias is used as the JSON key (wire name). This lets you keep schema-safe canonical field names in code while still matching external payloads.

`private` controls Incan source access; it is not a secrecy, redaction, or wire-omission marker. Serialization and other explicitly adopted derives still operate over the model's complete data shape. Use a redacting value such as `SecretStr`, or a dedicated public wire model, when a field must not be disclosed.

`@derive(json)` gives a model both directions through one import, `from std.serde import json`, which also names the traits for bounds such as `T with json.Serialize`. When a model only needs one side, such as a response that is written but never read back, import `Serialize` or `Deserialize` from `std.serde.json` and derive just that one.

See: [Derives: Serialization (Reference)](../../reference/derives/serialization.md).

## Validation (`@derive(Validate)`)

If you derive `Validate` on a model, you opt into validated construction:

- you must implement `validate(self) -> Result[Self, E]`
- you construct via `TypeName.new(...) -> Result[TypeName, E]`
- raw construction via `TypeName(...)` is a compile-time error

This is the "data shape + invariant" pattern: the type stays easy to pass around, but construction becomes explicit and fallible so invariants can't be bypassed by accident.

Additional constructors are helper functions or static methods on the model that call `TypeName.new(...)`. They go through validation like any other caller: direct construction is refused inside the model's own methods too.

```incan
@derive(Validate)
model EmailUser:
    email: str

    def validate(self) -> Result[EmailUser, str]:
        if "@" not in self.email:
            return Err("invalid email")
        return Ok(self)

    @staticmethod
    def for_name(name: str) -> Result[EmailUser, str]:
        return EmailUser.new(email=f"{name}@example.com")
```

See: [Derives: Validation (Reference)](../../reference/derives/validation.md).

## Pattern matching and destructuring

Models can be destructured by field name in `match` patterns:

```incan
def describe(a: Account) -> str:
    match a:
        Account(type="premium") => return "Premium"
        Account(type="basic") => return "Basic"
        _ => return "Other"
```

You can use canonical field names or aliases in destructuring keys (when aliases are identifier/keyword-shaped).

Private fields may only appear in a destructuring pattern inside methods declared on the owning model. External patterns cannot use either the canonical name or an alias to expose them.

An external pattern names public fields only, and the fields it leaves unnamed, private ones included, match whatever they hold. Over the `SealedEnvelope` model above, `SealedEnvelope(envelope_id="a1") =>` selects its arm for an envelope with that id and any `body`, both in the declaring module and in a module that imports the model.

## Reflection helpers

Models (and classes) provide:

- `__class_name__() -> str`
- `__fields__() -> FrozenList[FieldInfo]`

For models, `FieldInfo` includes schema-relevant information like `alias`, `description`, and `wire_name`.

Runtime reflection returns public fields only. Private declarations remain available to compiler-owned checked API and compiled-library metadata so typechecking, code generation, documentation, and external package consumers preserve the same access boundary.

See: [Reflection (Reference)](../../reference/reflection.md)

## Common pitfalls

- **Expecting positional construction**: model constructors are keyword-only.
- **Using `class` for schema mapping**: field metadata/aliases are model-only.
- **Expecting aliases to rename fields everywhere**: aliases are for specific key positions and wire mapping; the canonical name remains the stable identifier in code.
- **Treating `private` as redaction**: private fields still participate in explicitly adopted serialization and derive behavior.
