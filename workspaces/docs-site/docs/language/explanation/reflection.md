# Reflection contracts and use

Reflection separates a declaration's field descriptions from an instance's field values. A schema helper can inspect a model type without constructing a dummy value. A generic helper that already has an instance can ask for the same metadata through that instance. The [reflection reference](../reference/reflection.md) lists the exact operations, result types and visibility rules.

## Inspecting an instance

```incan
model User:
    name: str
    email: str


def reflected_field_count[T](value: T) -> int:
    return len(value.__fields__())


def main() -> None:
    user = User(name="Alice", email="alice@example.com")
    println(user.__class_name__())
    println(reflected_field_count(user))
    field_names = [field.name for field in user.__fields__()]
    has_email = any(field.name == "email" for field in user.__fields__())
    println(field_names)
    println(has_email)
```

The class-name call prints `User`; the field count is `2`. The two comprehensions collect the canonical field names and check whether the declaration exposes `email`. No explicit `FieldInfo` import is needed to inspect returned records; import the type when an annotation needs to name it.

The compiler retains a generic value's selected reflection operation until the receiver's concrete declaration is known. It then uses that declaration's metadata and visibility rules. This preserves immutable field descriptions instead of changing metadata into the string-valued result returned by generic field-value reflection. Named field overlays provide a stable view for collection and reflection protocols without dynamic attribute access; their returned lists do not mutate the original object.

Runtime reflection omits private fields. Checked API metadata and library manifests still retain those declarations and their visibility for compiler use. Inherited `type_name` values preserve the declaring package's Incan spelling even when native compilation uses a qualified provider-owned type. `FieldInfo.extra` holds additional metadata: its one entry, `stored_identity_absence`, is present when a nested source declaration has no persistent owning namespace.

## Selecting a type without an instance

An explicit type argument such as `schema_field_count[User]()` selects the schema without constructing a `User`. Use this form for serializers or schema descriptions that do not otherwise need a value. Primitive type arguments expose their source names through `T.__class_name__()`: `int`, `float`, `str` and `bool` each produce the corresponding name. They have no source fields, so `T.__fields__()` is unavailable for those arguments.

A `Type[T]` token serves a different purpose: it lets an ordinary argument select a typed overload. For example, a column library could define the following API. Here `ColumnExpr`, `IntColumnExpr`, `FloatColumnExpr`, `col`, the conversion functions and `mul` belong to that hypothetical library, not to the standard library.

```incan
def cast(expr: ColumnExpr, target: Type[int]) -> IntColumnExpr:
    return int_column_expr(expr)

def cast(expr: ColumnExpr, target: Type[float]) -> FloatColumnExpr:
    return float_column_expr(expr)

def cast(expr: ColumnExpr, target: str) -> ColumnExpr:
    return dynamic_cast(expr, target)

amount: IntColumnExpr = cast(col("amount"), int)
total: FloatColumnExpr = mul(cast(col("unit_price"), float), cast(col("qty"), float))
fallback: ColumnExpr = cast(col("amount"), "decimal(10,2)")
```

Each overload declares its result type. A symbol alias such as `safe_cast = alias cast` preserves that overload set without wrapper functions. By contrast, `cast[T](expr)` has one declared result type; explicit type arguments alone do not give it a different result declaration for each `T`. A broader union is possible where that is the intended API. A future type-level return mapping would be a separate capability, not a consequence of these tokens.

## Handwritten traversal and compiler-generated metadata

The typed `Walk` and `Reconstruct` protocols let a library use the adopter's own code to visit or restore its stored representation. They are distinct from public-field inspection. Scalars, containers, models, enums and newtypes provide the members automatically when every stored type they hold does; a class provides them only when its author writes them. The public [protocol reference](../reference/stdlib/reflection.md#typed-value-protocols) lists the API and its limits.

The compiler supplies checked `FieldInfo` for public field inspection. A nominal field's `stored_type` includes the referenced model or enum's selector when its package declares a scoped name and a registry identity. Scripts and packages without a canonical identity have no nominal selector. A handwritten shape describes the representation its callbacks visit. Its declaration identity stays stable across generic instantiations, while its selector includes the concrete arguments. The structural spelling describes the stored fields and types that a format can use to compute a schema hash. `DecimalValue` preserves the exact coefficient and declared scale.

## Authorizing restored records

An `Account` restored from Crumb might have `name = "Ana"` and a private stored field `is_admin = true`. Reconstruction checks the account's stored state, including private fields. Checking that state can establish that it is a valid account. The application separately decides whether the writer was allowed to grant administrator privileges.

Before using a restored account to make an access decision, verify its provenance using a signature from a trusted writer, a digest held in a trusted location, or the store's own records. Then check that the authenticated writer had authority to grant the role. The model selector identifies the expected stored type and can be copied into other bytes. For an incoming request to create an account, accept a request model with the allowed fields, such as `name`, and apply the application's authorization policy when producing stored account state.

## Metadata ownership

The primitive reflection package owns the Incan declarations of `FieldInfo`, `ShapeInfo`, `VariantInfo`, `LifecycleInfo` and `DecimalValue`. The convenient `std.reflection` imports re-export those declarations. Generated field metadata uses the same `FieldInfo` layout as an explicit constructor or a record returned from another Loaf; the native support library does not define a second carrier.

This ownership change preserves the public inspection view: `__fields__()` still omits private fields, retains declaration order and does not run constructors or default factories. It does not itself implement the complete stored shapes or automatic traversal hooks.

## Reading retained Crumb envelopes

The [Crumb reference](../reference/stdlib/crumb.md) states the typed conversion, finite row and finite column contracts. Pass the same mutable budget through a request and its children. Failed operations retain work already charged. Independent `Budget.snapshot()` values provide separate allowances; repeatedly taking snapshots is not a way to enforce one cumulative request limit.

A row field selection binary-searches identity order, counts preceding present eligible bits and reads two directly addressed offsets. The offset lookup does not scan preceding offsets; bitmap rank still scans preceding bitmap bytes. This is not a constant-time lookup claim for arbitrarily wide records. A `RowSet` retains its backing and row indexes, not all decoded records. Admission may temporarily materialize one row's format-value tree for validation, ordering and sealing. Selection does not reconstruct neighboring fields.

A returned `MappedView` independently retains the complete backing, even when the original owner or `RowSet` leaves scope. A small view can keep a much larger backing alive. A mapped file's stable contents remain the caller/store's responsibility; retaining a handle does not prevent another process from changing a file. Use immutable owned backing when that guarantee cannot be made.

The finite column writer transposes groups in memory under the shared request budget. Column group lookup binary-searches logical prefixes; a column selects its 256-position block directly. Packed values use addressed bits. Delta values replay at most the selected block's preceding deltas; runs scan only the selected block. Dictionary lookup begins at the selected 16-key restart. These are bounded accesses, not a constant-time claim for all representations. Root-enum columns contain complete enum cells, so selecting one payload field can decode that one enum value.

Packed values do not necessarily occupy an independent byte slice. `ColumnField` therefore provides explicit decoding rather than a native-array borrow or an encoded row-cell view. It retains the complete underlying allocation and can keep a large envelope alive. The set retains indexes and encoded backing rather than all decoded records. Admission temporarily materializes bounded blocks, and seal checking may revisit selected values within a block. Byte/work allowances account for protocol work and materialization rather than exact allocator overhead or total process memory.

Callers that begin with COMIC bytes use `read_comic` so UTF-8 validation and the input-byte charge remain part of the operation. `read_comic_text` starts from already decoded text.

Structural adaptation is only one part of record admission. Description-digest verification, full metadata admission, display-name rename hints, logical hash projections, codecs and generated-model reconstruction have their own boundaries. Structural success alone must not be advertised as complete-description or record admission.

A missing nominal model identity can come from a standalone script, an unscoped package name, or a missing `registry-id` on a toolchain without a default registry ID. These causes explain a refusal; the stored selector remains the type-binding contract.
