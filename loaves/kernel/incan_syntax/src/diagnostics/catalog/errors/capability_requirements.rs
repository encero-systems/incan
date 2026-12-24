//! Values and declarations whose type lacks a capability the program needs of it.
//!
//! Each diagnostic here refuses at check time a program that the checker used to accept and the generated program's
//! build then refused: a field whose type cannot satisfy its declaration's automatic derives (`INCAN-T0113`, #1754), a
//! set element or dict key whose type does not implement `Eq` and `Hash` (`INCAN-T0114`, #1758), an argument that is
//! not a task where a task is required (`INCAN-T0115`, #1772), a member whose type has no JSON form for the
//! `std.serde.json` trait its declaration provides (`INCAN-T0001`, #1886, #1867), and a `json_stringify` argument whose
//! type has no `Serialize` form (`INCAN-T0001`).

use crate::ast::Span;
use crate::diagnostics::CompileError;

/// Stable code of [`member_type_lacks_automatic_derives`].
pub const AUTOMATIC_DERIVE_FIELD_CODE: &str = "INCAN-T0113";
/// Stable code of [`collection_member_lacks_hash_derives`] and [`type_argument_lacks_hash_derives`].
pub const HASHED_COLLECTION_MEMBER_CODE: &str = "INCAN-T0114";
/// Stable code of [`argument_is_not_a_task`].
pub const TASK_ARGUMENT_CODE: &str = "INCAN-T0115";
/// Stable code of [`entry_error_lacks_debug`].
pub const ENTRY_ERROR_REPORT_CODE: &str = "INCAN-T0151";

/// The member of a nominal declaration whose type must support a derive the declaration carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedMember<'a> {
    /// A named field of a `model` or `class`.
    Field(&'a str),
    /// A payload of an `enum` variant, named by the variant.
    VariantPayload(&'a str),
    /// The underlying type of a newtype.
    Underlying,
}

/// Describe a member for a diagnostic: `Field 'x' of model 'M'`, or its variant payload or underlying type.
fn member_description(owner_kind: &str, owner_name: &str, member: DerivedMember<'_>) -> String {
    match member {
        DerivedMember::Field(field) => format!("Field '{field}' of {owner_kind} '{owner_name}'"),
        DerivedMember::VariantPayload(variant) => {
            format!("A payload of variant '{variant}' of {owner_kind} '{owner_name}'")
        }
        DerivedMember::Underlying => format!("The underlying value of {owner_kind} '{owner_name}'"),
    }
}

/// Render a list of derive names as prose: `Clone`, `Clone and Debug`, `Clone, Debug and Eq`.
fn derive_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Report a `model`, `class` or `enum` member whose type cannot satisfy the automatic `Clone` and `Debug` derives
/// (#1754).
///
/// A `model`, `class` or `enum` always derives `Clone` and `Debug`, and a derive holds only when every field type
/// supports it. `member_type` is the member's type as written and `holder_type` the type inside it that lacks the
/// derives (the same type for a direct field, `JoinHandle[int]` inside `list[JoinHandle[int]]`); `missing` names the
/// derives `holder_type` lacks.
pub fn member_type_lacks_automatic_derives(
    owner_kind: &str,
    owner_name: &str,
    member: DerivedMember<'_>,
    member_type: &str,
    holder_type: &str,
    missing: &[&str],
    span: Span,
) -> CompileError {
    let missing = derive_list(missing);
    let member_text = member_description(owner_kind, owner_name, member);
    let subject = if member_type == holder_type {
        "which".to_string()
    } else {
        format!("whose '{holder_type}'")
    };
    CompileError::type_error(
        format!(
            "{member_text} has type '{member_type}', {subject} does not support {missing}, the derives every \
             {owner_kind} carries automatically"
        ),
        span,
    )
    .with_stable_code(AUTOMATIC_DERIVE_FIELD_CODE)
    .with_hint(format!(
        "Keep the '{holder_type}' in a local variable or pass it as a parameter instead of storing it in '{owner_name}'"
    ))
    .with_note(
        "A model, class or enum always derives Clone and Debug, and a derive holds only when every field type supports it",
    )
}

/// Refuse a foreign field when its automatic Clone obligation has no retained owned implementation candidate.
/// This describes unavailable admission evidence, not a negative Rust trait implementation.
pub fn native_field_clone_not_retained(
    owner_kind: &str,
    owner_name: &str,
    member: DerivedMember<'_>,
    member_type: &str,
    span: Span,
) -> CompileError {
    let member_text = member_description(owner_kind, owner_name, member);
    CompileError::type_error(
        format!("{member_text} requires an owned Rust Clone implementation; none is retained for '{member_type}'"),
        span,
    )
    .with_stable_code(AUTOMATIC_DERIVE_FIELD_CODE)
    .with_note("Models, classes, and enums require Clone; a borrowed implementation does not clone the owned field")
    .with_hint("Keep the foreign owner in a local or parameter, or use a cloneable shared owner")
}

/// Refuse an owned tuple-field binding without Clone evidence, preserving explicit shared-reference bindings.
pub fn native_tuple_field_copy_not_retained(binding: &str, member_type: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!(
            "Owned binding '{binding}' of foreign tuple field type '{member_type}' requires retained Clone evidence"
        ),
        span,
    )
    .with_hint("Use a shared-reference binding (&T) or pass the field directly to a borrowing receiver")
}

/// Report a member whose type has no JSON form for the `std.serde.json` trait its declaration provides (#1886,
/// #1867).
///
/// A `model`, `class`, `enum` or newtype that derives or adopts `Serialize` (or `Deserialize`) serializes (or parses)
/// every field, variant payload or underlying value, so each of those types must provide the trait too. `member_type`
/// is the member's type as written and `holder_type` the type inside it that provides no JSON form: a `model` or
/// `class` that neither derives nor adopts the trait.
pub fn member_type_lacks_json_protocol(
    owner_kind: &str,
    owner_name: &str,
    member: DerivedMember<'_>,
    member_type: &str,
    holder_type: &str,
    protocol: &str,
    span: Span,
) -> CompileError {
    let member_text = member_description(owner_kind, owner_name, member);
    let subject = if member_type == holder_type {
        "which".to_string()
    } else {
        format!("whose '{holder_type}'")
    };
    CompileError::type_error(
        format!("{member_text} has type '{member_type}', {subject} does not provide '{protocol}'"),
        span,
    )
    .with_hint(format!(
        "Derive or adopt '{protocol}' on '{holder_type}', or give '{owner_name}' a {member_kind} of another type",
        member_kind = match member {
            DerivedMember::Field(_) => "field",
            DerivedMember::VariantPayload(_) => "payload",
            DerivedMember::Underlying => "underlying type",
        }
    ))
    .with_note(format!(
        "The {owner_kind} '{owner_name}' provides '{protocol}', which needs '{protocol}' of every field, variant payload and underlying value"
    ))
}

/// Refuse a member of a declaration that provides a `std.serde.json` trait whose type, or a type inside it, is a
/// builtin with no JSON form: `decimal`, a frozen type or an anonymous union (#1561).
///
/// `member_type` is the member's whole type and `holder_type` the builtin inside it; the rest is as for
/// [`member_type_lacks_json_protocol`]. `INCAN-T0001` is its code.
pub fn member_type_has_no_json_form(
    owner_kind: &str,
    owner_name: &str,
    member: DerivedMember<'_>,
    member_type: &str,
    holder_type: &str,
    protocol: &str,
    span: Span,
) -> CompileError {
    let member_text = member_description(owner_kind, owner_name, member);
    let subject = if member_type == holder_type {
        "which".to_string()
    } else {
        format!("whose '{holder_type}'")
    };
    CompileError::type_error(
        format!("{member_text} has type '{member_type}', {subject} has no JSON form"),
        span,
    )
    .with_hint(format!(
        "Give '{owner_name}' a {member_kind} of a type with a JSON form, such as 'str', 'float', 'list' or 'dict'",
        member_kind = match member {
            DerivedMember::Field(_) => "field",
            DerivedMember::VariantPayload(_) => "payload",
            DerivedMember::Underlying => "underlying type",
        }
    ))
    .with_note(format!(
        "The {owner_kind} '{owner_name}' provides '{protocol}', which needs '{protocol}' of every field, variant payload and underlying value; 'decimal', frozen types and anonymous unions have no JSON form"
    ))
}

/// The position in a hashed collection whose type must implement `Eq` and `Hash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashedCollectionRole {
    /// An element of a `set`.
    SetElement,
    /// A key of a `dict` or an interop `HashMap`.
    DictKey,
}

/// Where a type gets the equality method a hint asks to replace, which decides where the replacement is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EqualityOwner {
    /// The type declares the method.
    Own,
    /// A class the type extends declares it, by that class's name.
    Base(String),
    /// The default body of a trait the type adopts supplies it, by the adopted trait's name.
    Trait(String),
}

/// Which remedy a set-element or dict-key refusal can offer for the type that lacks `Eq` or `Hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashRemedy {
    /// A declared type: add the missing derives to its declaration.
    AddDerives,
    /// A declared type whose `__eq__` or `__ne__` (`dunder`) compares two of its values: a derived `Hash` cannot
    /// follow that equality, so the method gives way to derived `Eq` and `Hash` where `owner` puts it, and so does a
    /// `__hash__` the type defines (`authored_hash`).
    AuthoredEquality {
        dunder: &'static str,
        owner: EqualityOwner,
        authored_hash: bool,
    },
    /// A declared type whose `__eq__` serves only its `==` operator: it provides no `Eq`, and blocks `@derive(Eq)`.
    OperatorEquality,
    /// A declared type that defines `__hash__`: a set or dict never calls it, and hashes only through the Hash derive.
    /// A `with Hash` adoption, which requires the method, goes with it (`adopts_hash`).
    AuthoredHash { adopts_hash: bool },
    /// A builtin such as `float` or `set[int]`, which cannot take derives.
    Builtin,
    /// A native tuple with more elements than the supported Eq and Hash arity.
    TupleArity(usize),
    /// A type parameter of the calling function: its declaration adds the bounds, which its own callers then meet.
    TypeParameter,
}

/// Render the remedy for the type that lacks `Eq` or `Hash`.
fn hash_remedy_hint(holder_type: &str, missing: &[&str], remedy: HashRemedy) -> String {
    match remedy {
        HashRemedy::AddDerives => format!(
            "Add the derives to the declaration of '{holder_type}': @derive({})",
            missing.join(", ")
        ),
        HashRemedy::AuthoredEquality {
            dunder,
            owner,
            authored_hash,
        } => {
            let hash = if authored_hash {
                ", remove its __hash__ method"
            } else {
                ""
            };
            match owner {
                EqualityOwner::Own => format!(
                    "'{holder_type}' compares with its own {dunder}, which a derived Hash cannot follow: replace its \
                     {dunder}{} with @derive(Eq, Hash), or key by one of its fields instead",
                    if authored_hash {
                        " and __hash__ methods"
                    } else {
                        " method"
                    }
                ),
                EqualityOwner::Base(base) => format!(
                    "'{holder_type}' compares with the {dunder} it inherits from '{base}', which a derived Hash cannot \
                     follow: remove {dunder} from '{base}'{hash} and add @derive(Eq, Hash) to '{holder_type}', or key \
                     by one of its fields instead"
                ),
                EqualityOwner::Trait(name) => format!(
                    "'{holder_type}' compares with the default {dunder} of trait '{name}', which a derived Hash cannot \
                     follow: stop adopting '{name}'{hash} and add @derive(Eq, Hash) to '{holder_type}', or key by one \
                     of its fields instead"
                ),
            }
        }
        HashRemedy::OperatorEquality => format!(
            "The __eq__ of '{holder_type}' serves only its == operator: it does not compare two '{holder_type}' \
             values, so it provides no Eq, and '{holder_type}' cannot derive Eq beside it; key by one of its fields \
             instead"
        ),
        HashRemedy::AuthoredHash { adopts_hash } => format!(
            "Add the derives to the declaration of '{holder_type}': @derive({}), and remove its __hash__ method{}: a \
             set or dict hashes through the Hash derive and never calls __hash__",
            missing.join(", "),
            if adopts_hash {
                " and the 'with Hash' adoption that requires it"
            } else {
                ""
            }
        ),
        HashRemedy::Builtin => {
            format!("'{holder_type}' cannot derive them; use a type that implements Eq and Hash, such as int or str")
        }
        HashRemedy::TupleArity(max) => format!(
            "Tuples implement Eq and Hash through {max} elements. Group the elements into smaller nested tuples"
        ),
        HashRemedy::TypeParameter => format!(
            "Bound the type parameter in its declaration: '{holder_type} with ({})'",
            missing.join(", ")
        ),
    }
}

/// Report a `json_stringify` argument whose type has no `Serialize` form: a model or class that neither derives nor
/// adopts `Serialize`, or a type parameter or trait whose bounds do not provide it, at the top level or inside a
/// collection, `Option` or tuple.
pub fn json_stringify_value_lacks_serialize(value_type: &str, holder_type: &str, span: Span) -> CompileError {
    let subject = if value_type == holder_type {
        "which".to_string()
    } else {
        format!("whose '{holder_type}'")
    };
    CompileError::type_error(
        format!("json_stringify cannot write a value of type '{value_type}', {subject} does not provide 'Serialize'"),
        span,
    )
    .with_hint(format!(
        "Derive or adopt 'Serialize' on '{holder_type}', or bound a type parameter by 'Serialize'"
    ))
}

/// Report a set element or dict key type that does not implement `Eq` and `Hash` (#1758).
///
/// A set's elements and a dict's keys are compared and hashed. `member_type` is the element or key type as written and
/// `holder_type` the type inside it that lacks the derives (the same type, or `Tag` inside `tuple[Tag, int]`);
/// `missing` names the derives it lacks, and `remedy` what can be done about it.
pub fn collection_member_lacks_hash_derives(
    role: HashedCollectionRole,
    member_type: &str,
    holder_type: &str,
    missing: &[&str],
    remedy: HashRemedy,
    span: Span,
) -> CompileError {
    let role_text = match role {
        HashedCollectionRole::SetElement => "a set element",
        HashedCollectionRole::DictKey => "a dict key",
    };
    let subject = if member_type == holder_type {
        "it".to_string()
    } else {
        format!("its '{holder_type}'")
    };
    let missing_list = derive_list(missing);
    CompileError::type_error(
        format!("'{member_type}' cannot be {role_text}: {subject} does not implement {missing_list}"),
        span,
    )
    .with_stable_code(HASHED_COLLECTION_MEMBER_CODE)
    .with_hint(hash_remedy_hint(holder_type, missing, remedy))
    .with_note("A set's elements and a dict's keys are compared and hashed, so their type must implement Eq and Hash")
}

/// A union member that a hashed key cannot hold yet, whatever it implements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnhashedUnionMember {
    /// A type parameter: the union's carrier cannot carry the parameter's Eq and Hash bounds.
    TypeParameter,
    /// An imported Rust type: the union's carrier cannot derive through the Rust type's own Eq and Hash.
    RustType,
}

/// Report a set element or dict key whose union holds a type parameter or an imported Rust type, which a union key
/// cannot hash yet, even where the member itself implements `Eq` and `Hash`.
pub fn union_key_member_not_hashed_yet(
    role: HashedCollectionRole,
    member_type: &str,
    holder_type: &str,
    kind: UnhashedUnionMember,
    span: Span,
) -> CompileError {
    let role_text = match role {
        HashedCollectionRole::SetElement => "a set element",
        HashedCollectionRole::DictKey => "a dict key",
    };
    let kind_text = match kind {
        UnhashedUnionMember::TypeParameter => "a type parameter",
        UnhashedUnionMember::RustType => "an imported Rust type",
    };
    CompileError::type_error(
        format!(
            "'{member_type}' cannot be {role_text}: its union member '{holder_type}' is {kind_text}, and a union key \
             cannot hash {kind_text} yet"
        ),
        span,
    )
    .with_stable_code(HASHED_COLLECTION_MEMBER_CODE)
    .with_hint(format!(
        "Put a model or enum that derives Eq and Hash in the union in place of '{holder_type}', or key by a type \
         without the union"
    ))
    .with_note(
        "A union key hashes through its own carrier, which derives Eq and Hash only from members it can see whole: it \
         cannot carry a type parameter's bounds or derive through a Rust type's implementations",
    )
}

/// Report a generic call whose type argument lacks `Eq` or `Hash` where the callee uses that type parameter as a set
/// element or dict key (#1758).
///
/// `callee` names the called function, `type_param` the parameter its body hashes, and `argument_type` what the call
/// binds it to; `holder_type` and `missing` are as in [`collection_member_lacks_hash_derives`].
pub fn type_argument_lacks_hash_derives(
    callee: &str,
    type_param: &str,
    argument_type: &str,
    holder_type: &str,
    missing: &[&str],
    remedy: HashRemedy,
    span: Span,
) -> CompileError {
    let subject = if argument_type == holder_type {
        "it".to_string()
    } else {
        format!("its '{holder_type}'")
    };
    let missing_list = derive_list(missing);
    CompileError::type_error(
        format!(
            "'{callee}' uses its type parameter '{type_param}' as a set element or dict key, so '{argument_type}' \
             cannot be its type argument: {subject} does not implement {missing_list}"
        ),
        span,
    )
    .with_stable_code(HASHED_COLLECTION_MEMBER_CODE)
    .with_hint(hash_remedy_hint(holder_type, missing, remedy))
    .with_note("A set's elements and a dict's keys are compared and hashed, so their type must implement Eq and Hash")
}

/// What was passed where a task is required, for [`argument_is_not_a_task`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskArgument<'a> {
    /// An `async def` named without being called, as the source wrote it (`work`, `self.work`).
    AsyncFunction(&'a str),
    /// A function that is not `async def`, named as the source wrote it.
    SyncFunction(&'a str),
    /// A function value the source spelled some other way, such as a closure.
    FunctionValue,
    /// A value of a type that is neither a task nor awaitable, rendered as a type.
    Value(&'a str),
}

/// Report an argument that is not a task where a task is required, such as `spawn(work)` (#1772).
///
/// `callee` is the called function. A task is a direct call of an `async def` written as the argument, a
/// `JoinHandle[T]`, or another awaitable value; the hint rewrites only the offending argument.
pub fn argument_is_not_a_task(callee: &str, argument: TaskArgument<'_>, span: Span) -> CompileError {
    let (message, hint) = match argument {
        TaskArgument::AsyncFunction(value) => (
            format!("'{callee}' needs a task to run, but '{value}' is a function, not a task"),
            format!("Call the function to create the task: write '{value}()' in place of '{value}'"),
        ),
        TaskArgument::SyncFunction(value) => (
            format!("'{callee}' needs a task to run, but '{value}' is a function that is not `async def`"),
            format!("Declare '{value}' with `async def` and write '{value}()' in place of '{value}'"),
        ),
        TaskArgument::FunctionValue => (
            format!("'{callee}' needs a task to run, but this argument is a function, not a task"),
            "Write a direct call of an `async def` in place of the function".to_string(),
        ),
        TaskArgument::Value(ty) => (
            format!("'{callee}' needs a task to run, but this argument has type '{ty}', which is not a task"),
            format!(
                "Write the call of the `async def` directly as the argument, such as '{callee}(work())', or pass a \
                 JoinHandle; a name bound to the call's result is not a task"
            ),
        ),
    };
    CompileError::type_error(message, span)
        .with_stable_code(TASK_ARGUMENT_CODE)
        .with_hint(hint)
        .with_note(
            "A task is a direct call of an `async def` written as the argument, a JoinHandle, or another awaitable value",
        )
}

/// Refuse a program entry whose `Result` error type has no `Debug`: the entry reports an `Err` by printing that form.
/// `holder_type` is the type inside the error that lacks it, the error itself when they are the same. `derivable` says
/// whether the holder is a declared type that can derive Debug; a callable or a foreign type cannot, and the hint then
/// names only the other way out.
pub fn entry_error_lacks_debug(error_type: &str, holder_type: &str, derivable: bool, span: Span) -> CompileError {
    let subject = if error_type == holder_type {
        "which".to_string()
    } else {
        format!("whose '{holder_type}'")
    };
    let hint = if derivable {
        format!(
            "Derive Debug for '{holder_type}' with `@derive(Debug)`, or return an error type that supports it, such as \
             `str`"
        )
    } else {
        format!("'{holder_type}' cannot derive Debug: return an error type that supports it, such as `str`")
    };
    CompileError::type_error(
        format!(
            "`main` returns errors of type '{error_type}', {subject} does not support Debug, the form a program entry \
             reports an error in"
        ),
        span,
    )
    .with_stable_code(ENTRY_ERROR_REPORT_CODE)
    .with_hint(hint)
    .with_note("A program entry that returns `Err` prints the error's Debug form and exits with a failure status")
}
