//! Parser and lexer diagnostics.
//!
//! Syntax-level errors raised during lexing and parsing, before type checking begins. These typically use
//! [`ErrorKind::Syntax`](crate::diagnostics::ErrorKind::Syntax).

use crate::ast::Span;

use crate::diagnostics::CompileError;
use crate::diagnostics::stable::BIDIRECTIONAL_CONTROL_IN_SOURCE_CODE;
use crate::source_security::{bidirectional_control_name, unicode_scalar_escape};

/// Lexical context containing a refused bidirectional control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BidirectionalControlContext {
    /// Ordinary Incan code, including an f-string expression.
    Code,
    /// A line comment.
    Comment,
    /// A string, f-string literal part or docstring.
    String,
}

/// Refuse a raw Unicode bidirectional control without rendering the control itself.
pub fn bidirectional_control_in_source(
    character: char,
    context: BidirectionalControlContext,
    span: Span,
) -> CompileError {
    let name = bidirectional_control_name(character).unwrap_or("BIDIRECTIONAL CONTROL");
    let escape = unicode_scalar_escape(character);
    let hint = match context {
        BidirectionalControlContext::String => format!("Write `{escape}` to place this character in the string value"),
        BidirectionalControlContext::Code => "Delete the bidirectional control from the code".to_string(),
        BidirectionalControlContext::Comment => "Delete the bidirectional control from the comment".to_string(),
    };
    CompileError::syntax(
        format!("Bidirectional control U+{:04X} {name} in source", u32::from(character)),
        span,
    )
    .with_primary_label(format!("{escape} ({name})"))
    .with_hint(hint)
    .with_stable_code(BIDIRECTIONAL_CONTROL_IN_SOURCE_CODE)
}

/// Whether a lexer refusal applies to all authored source, including claimed foreign fragments.
pub(crate) fn applies_in_embedded_fragments(error: &CompileError) -> bool {
    error.stable_code() == Some(BIDIRECTIONAL_CONTROL_IN_SOURCE_CODE)
}

/// Refuse one malformed `\u{...}` scalar escape at its complete authored spelling.
pub fn malformed_unicode_scalar_escape(spelling: &str, reason: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Malformed Unicode scalar escape `{spelling}`: {reason}"), span)
        .with_hint("Write `\\u{` followed by one to six hexadecimal digits and `}`")
        .with_stable_code("INCAN-P0102")
}

/// Refuse a carriage return without a line feed where more text follows it.
pub fn stray_carriage_return(span: Span) -> CompileError {
    CompileError::syntax("Carriage return without a line feed in source".to_string(), span)
        .with_primary_label("an editor may show the text after this on a line of its own")
        .with_hint("Save the file with line breaks of one kind, LF or CRLF")
        .with_stable_code("INCAN-P0103")
}

/// Refuse a control character in code, naming it by the escape that a string may hold instead.
pub fn control_character_in_code(character: char, span: Span) -> CompileError {
    let escape = unicode_scalar_escape(character);
    CompileError::syntax(format!("Control character `{escape}` in code"), span)
        .with_primary_label("most editors do not show this character")
        .with_hint(format!(
            "Delete it; only a comment or a string may hold one, and a string can spell it `{escape}`"
        ))
        .with_stable_code("INCAN-P0104")
}

// -- Token-level -------------------------------------------------------------

pub fn expected_token(expected: &str, found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected {}, found {}", expected, found), span)
}

pub fn expected_token_message(message: &str, found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("{message}, found {found}"), span)
}

pub fn unexpected_token(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Unexpected token: {}", found), span)
}

pub fn expected_identifier(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected identifier, found {found}"), span)
}

/// Report an always-reserved keyword where source would otherwise declare or bind a name.
pub fn reserved_keyword_name(keyword: &str, span: Span) -> CompileError {
    CompileError::syntax(
        format!("`{keyword}` is a reserved word and cannot be declared as a name"),
        span,
    )
    .with_hint("Choose a different name")
}

pub fn expected_string_literal(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected string literal, found {found}"), span)
}

pub fn expected_declaration(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected declaration, found {found}"), span)
}

pub fn expected_expression(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected expression, found {found}"), span)
}

pub fn expected_pattern(found: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Expected pattern, found {found}"), span)
}

pub fn expected_variant_name_after_dot(span: Span) -> CompileError {
    CompileError::syntax("Expected variant name after '.'".to_string(), span)
}

// -- Receivers & closures ----------------------------------------------------

pub fn invalid_receiver(span: Span) -> CompileError {
    CompileError::syntax("Invalid receiver - expected 'self' or 'mut self'".to_string(), span)
}

pub fn closure_params_must_be_identifiers(span: Span) -> CompileError {
    CompileError::syntax("Closure parameters must be identifiers".to_string(), span)
}

// -- Assignments -------------------------------------------------------------

pub fn invalid_assignment_target(span: Span) -> CompileError {
    CompileError::syntax("Invalid assignment target".to_string(), span)
}

pub fn invalid_compound_assignment_target(span: Span) -> CompileError {
    CompileError::syntax("Invalid compound assignment target".to_string(), span)
}

/// Report a type annotation on a chained assignment, `x: T = y = value` (#1806).
///
/// An annotation declares the type of one binding, so an annotated assignment has one target; the chain's other
/// targets would take the value without the declared type.
pub fn annotated_chained_assignment(span: Span) -> CompileError {
    CompileError::syntax(
        "A type annotation applies to one assignment target; `x: T = y = value` is not allowed".to_string(),
        span,
    )
    .with_hint("Annotate the target in its own statement, `x: T = value`, and assign the other targets from it")
}

pub fn invalid_tuple_assignment_target(span: Span) -> CompileError {
    CompileError::syntax("Invalid assignment target in tuple assignment".to_string(), span)
}

// -- Indexing -----------------------------------------------------------------

pub fn empty_index_not_allowed(span: Span) -> CompileError {
    CompileError::syntax("Empty index is not allowed".to_string(), span)
}

// -- Collection literal spread markers ---------------------------------------

/// Report `**expr` in a list literal, where only positional `*expr` spread is valid.
pub fn invalid_list_spread_marker(span: Span) -> CompileError {
    CompileError::syntax("Invalid list spread marker `**`".to_string(), span)
        .with_hint("Use `*expr` to spread a list inside a list literal")
}

/// Report `*expr` in a dictionary literal, where mapping spread must use `**expr`.
pub fn invalid_dict_spread_marker(span: Span) -> CompileError {
    CompileError::syntax("Invalid dictionary spread marker `*`".to_string(), span)
        .with_hint("Use `**expr` to spread a dictionary inside a dictionary literal")
}

/// Report attempted set literal spread, which RFC 038 intentionally leaves out of scope.
pub fn set_literal_spread_not_supported(span: Span) -> CompileError {
    CompileError::syntax("Set literal spread is not supported".to_string(), span)
        .with_hint("Use a list or dictionary literal spread, or build the set with methods")
}

// -- Imports & decorators ----------------------------------------------------

pub fn pub_modifier_not_allowed_on_import(span: Span) -> CompileError {
    CompileError::syntax(
        "The 'pub' modifier is only supported on `from ... import ...` re-exports".to_string(),
        span,
    )
    .with_hint("Use `pub from module import Name` in `src/`, or remove `pub`")
}

pub fn pub_reexport_only_allowed_in_src_modules(span: Span) -> CompileError {
    CompileError::syntax(
        "`pub from ... import ...` is only valid in modules under `src/`".to_string(),
        span,
    )
    .with_hint("Move this re-export into `src/`, or remove `pub` for an internal import")
}

pub fn decorator_path_expected(span: Span) -> CompileError {
    CompileError::syntax("Expected decorator path after '@'".to_string(), span)
}

/// Refuse the retired Incan import root and spell the source-root path the author can use instead.
pub fn retired_source_import_root(span: Span, path: Option<&str>) -> CompileError {
    use incan_lang::lang::keywords::LOAF_IMPORT_ROOT;

    let replacement = path.map_or_else(
        || format!("{LOAF_IMPORT_ROOT}."),
        |path| format!("{LOAF_IMPORT_ROOT}.{path}"),
    );
    CompileError::syntax("`crate` is no longer an Incan import root".to_owned(), span)
        .with_hint(format!("Use `{replacement}` to import from the source root"))
}

pub fn import_path_expected_separator_after_super(span: Span) -> CompileError {
    CompileError::syntax("Expected '::' or '.' after 'super'".to_string(), span)
}

pub fn import_list_empty(span: Span) -> CompileError {
    CompileError::syntax("Import list cannot be empty".to_string(), span)
        .with_hint("Add at least one name to import, e.g. `from module import (Name)`")
}

pub fn rust_import_features_require_version(span: Span) -> CompileError {
    CompileError::syntax("Rust import features require a version annotation".to_string(), span)
        .with_hint("Use `@ \"version\" with [\"feature\"]` on the rust import")
}

/// Which surface form of `pub` import triggered a namespace-separator diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PubImportForm {
    /// `from pub... import Item`
    From,
    /// `import pub...`
    Import,
}

pub fn pub_import_expected_namespace_separator(span: Span, form: PubImportForm) -> CompileError {
    let hint = match form {
        PubImportForm::From => "Use `from pub::library import Item`",
        PubImportForm::Import => "Use `import pub::library`",
    };
    CompileError::syntax("Expected `::` after `pub` in library import".to_string(), span).with_hint(hint)
}

/// Which surface form of `rust` import triggered a dot-notation warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RustImportForm {
    /// `from rust.crate import Item`
    From,
    /// `import rust.crate`
    Import,
}

/// Dot-notation used for a `rust` import instead of `::` (e.g. `from rust.crate import Item`).
///
/// This is a non-fatal warning: the parser recovers by treating `.` as `::` so the import still resolves correctly.
/// Use this to nudge authors toward the canonical `::` style (RFC 005).
///
/// The `form` parameter selects the hint that matches what the user actually wrote.
pub fn rust_import_dot_notation(span: Span, form: RustImportForm) -> CompileError {
    let hint = match form {
        RustImportForm::From => "Change `from rust.crate import Item` to `from rust::crate import Item`",
        RustImportForm::Import => "Change `import rust.crate` to `import rust::crate`",
    };
    CompileError::warning(
        "Dot-notation used for a `rust` import — prefer `::` notation".to_string(),
        span,
    )
    .with_hint(hint)
}

// -- Enum variants -----------------------------------------------------------

pub fn enum_variant_mapped_values(span: Span) -> CompileError {
    CompileError::syntax("Enum variants cannot have mapped values".to_string(), span)
        .with_note("Enum bodies only accept variant identifiers, optionally with payload types")
        .with_hint(
            "To model a lookup table, use a function that returns records instead:\n\n  \
                 def all_categories() -> list[Category]:\n      \
                 return [Category(\"Groceries\"), Category(\"Utilities\")]",
        )
}

pub fn enum_variant_contains_dots(span: Span) -> CompileError {
    CompileError::syntax("Enum variants cannot contain dots".to_string(), span)
        .with_note("Enum bodies only accept simple identifiers, optionally with payload types")
        .with_hint("Use plain variant names: e.g. `Inflow` instead of `Cash.Inflow`")
}

pub fn enum_variant_assigned_values(span: Span) -> CompileError {
    CompileError::syntax("Enum variants cannot have assigned values".to_string(), span)
        .with_note("Incan enums are algebraic types, not integer-valued enums")
        .with_hint(
            "If you need key-value data, use a model instead:\n\n  \
                 model Color:\n      \
                 name: str\n      \
                 value: int",
        )
}

pub fn enum_variant_type_annotations(span: Span) -> CompileError {
    CompileError::syntax("Enum variants cannot have type annotations".to_string(), span)
        .with_note("Enum variants use parenthesized payloads, not field-style declarations")
        .with_hint(
            "If you need typed fields, use a model instead:\n\n  \
                 model MyRecord:\n      \
                 name: str\n\n  \
                 Or use a payload: `MyVariant(str)`",
        )
}

// -- Method & field declarations ---------------------------------------------

/// Report a method declaration that omitted the colon required before a concrete method body.
pub fn method_decl_expected_body(span: Span) -> CompileError {
    CompileError::syntax("Expected ':' after method return type".to_string(), span)
}

/// Report `for Trait` after the return type, where method trait targets must appear before `->`.
pub fn method_trait_target_after_return_type(span: Span) -> CompileError {
    CompileError::syntax(
        "Method trait target must appear before the return type".to_string(),
        span,
    )
    .with_hint("Write `def name(self) for Trait -> ReturnType:`")
}

/// Report `pub` on a method declared in a trait, which takes the trait's visibility (#2570).
pub fn pub_modifier_not_allowed_on_trait_method(span: Span) -> CompileError {
    CompileError::syntax(
        "A method declared in a trait takes the trait's visibility and cannot be marked `pub`".to_string(),
        span,
    )
    .with_hint("Remove `pub`; mark the trait `pub` to make its methods public")
}

pub fn static_only_allowed_at_module_scope(span: Span) -> CompileError {
    CompileError::syntax(
        "`static` declarations are only allowed at module scope".to_string(),
        span,
    )
    .with_hint("Move this declaration to the top level of the module")
}

pub fn static_missing_type_annotation(name: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Static '{}' requires an explicit type annotation", name), span)
        .with_hint(format!("Declare it as `static {}: Type = ...`", name))
}

pub fn static_missing_initializer(name: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Static '{}' requires an initializer", name), span)
        .with_hint(format!("Declare it as `static {}: Type = value`", name))
}

pub fn decorators_on_fields_not_supported(span: Span) -> CompileError {
    CompileError::syntax("Decorators on fields are not supported".to_string(), span)
}

/// Report decorators on a computed property declaration.
pub fn decorators_on_properties_not_supported(span: Span) -> CompileError {
    CompileError::syntax("Decorators on properties are not supported".to_string(), span)
        .with_hint("Remove the decorator or use a `def` method")
}

/// Report declaration modifiers such as `async` or `static` before a computed property.
pub fn property_modifiers_not_supported(span: Span) -> CompileError {
    CompileError::syntax(
        "Declaration modifiers are not supported on properties".to_string(),
        span,
    )
    .with_hint("Declare the property as `property name -> Type:`")
}

/// Report a parameter list on a computed property declaration.
pub fn property_parameters_not_supported(span: Span) -> CompileError {
    CompileError::syntax("Computed properties do not accept parameter lists".to_string(), span)
        .with_hint("Declare the property as `property name -> Type:`")
}

/// Report a concrete computed property declaration that is missing its body marker.
pub fn property_decl_expected_body(span: Span) -> CompileError {
    CompileError::syntax(
        "Expected ':' after property return type or ': ...' for abstract property".to_string(),
        span,
    )
}

pub fn unknown_field_metadata_key(key: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Unknown field metadata key '{key}'"), span)
}

pub fn duplicate_field_metadata_key(key: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Duplicate '{}' metadata key", key), span)
}

/// Report a safe metadata value whose shape does not match its compiler-known key.
pub fn invalid_field_metadata_value(key: &str, expected: &str, field: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("Field metadata '{key}' on '{field}' expects {expected}"), span)
        .with_hint(format!("Write {expected} for '{key}'"))
}

pub fn field_alias_as_conflict(span: Span) -> CompileError {
    CompileError::syntax("Cannot combine 'alias=\"...\"' with 'as \"...\"'".to_string(), span)
}

// -- String / literal lexer errors -------------------------------------------

pub fn unterminated_string(span: Span) -> CompileError {
    CompileError::new("Unterminated string".to_string(), span)
}

pub fn unterminated_string_newline(span: Span) -> CompileError {
    CompileError::new(
        "Unterminated string (newline in single-quoted string)".to_string(),
        span,
    )
}

pub fn unterminated_escape_sequence(span: Span) -> CompileError {
    CompileError::new("Unterminated escape sequence".to_string(), span)
}

pub fn unterminated_byte_string(span: Span) -> CompileError {
    CompileError::new("Unterminated byte string".to_string(), span)
}

pub fn unterminated_byte_string_newline(span: Span) -> CompileError {
    CompileError::new("Unterminated byte string (newline in string)".to_string(), span)
}

pub fn invalid_hex_escape(hex: &str, span: Span) -> CompileError {
    CompileError::new(format!("Invalid hex escape: \\x{}", hex), span)
}

pub fn non_ascii_in_byte_string(ch: char, span: Span) -> CompileError {
    CompileError::new(format!("Non-ASCII character in byte string: '{}'", ch), span)
}

pub fn unterminated_fstring(span: Span) -> CompileError {
    CompileError::new("Unterminated f-string".to_string(), span)
}

pub fn unmatched_right_brace_in_fstring(span: Span) -> CompileError {
    CompileError::new("Unmatched '}' in f-string".to_string(), span)
}

pub fn unterminated_fstring_escape(span: Span) -> CompileError {
    CompileError::new("Unterminated escape in f-string".to_string(), span)
}

/// The form an f-string interpolation's braces hold, named in the hints of its refusals.
const FSTRING_INTERPOLATION_FORM: &str = "An f-string interpolation holds one expression, optionally followed by `:?`";

/// Refuse an f-string interpolation whose braces hold no expression.
pub fn empty_fstring_interpolation(span: Span) -> CompileError {
    CompileError::syntax(
        "Expected an expression in the f-string interpolation, found `}`".to_string(),
        span,
    )
    .with_hint(FSTRING_INTERPOLATION_FORM)
    .with_hint("Write `{{` for a literal `{`")
}

/// Refuse the first token after the one expression of an f-string interpolation.
pub fn fstring_interpolation_trailing_token(found: &str, span: Span) -> CompileError {
    CompileError::syntax(
        format!("Expected '}}' after the expression of the f-string interpolation, found `{found}`"),
        span,
    )
    .with_hint(FSTRING_INTERPOLATION_FORM)
}

/// Refuse `if` after the expression of an f-string interpolation: Incan has no `a if condition else b` expression.
pub fn conditional_expression_in_fstring_interpolation(span: Span) -> CompileError {
    CompileError::syntax(
        "Expected '}' after the expression of the f-string interpolation, found `if`".to_string(),
        span,
    )
    .with_note("Incan has no conditional expression of the form `a if condition else b`")
    .with_hint("Bind the value with a `match` expression before the f-string, and interpolate that name")
}

/// Refuse text after the `:?` format spec of an f-string interpolation.
pub fn fstring_format_spec_trailing_text(found: &str, span: Span) -> CompileError {
    CompileError::syntax(
        format!("Expected '}}' after the ':?' format spec, found `{found}`"),
        span,
    )
    .with_hint(FSTRING_INTERPOLATION_FORM)
}

/// Refuse an f-string format specifier other than `:?`, the one specifier an interpolation accepts.
pub fn unsupported_fstring_format_specifier(spec: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("Unsupported f-string format specifier '{spec}'; only ':?' is supported"),
        span,
    )
}

pub fn invalid_float_literal(value: &str, span: Span) -> CompileError {
    CompileError::new(format!("Invalid float literal: {}", value), span)
}

/// Report a decimal source literal that cannot satisfy the lexical numeric contract.
pub fn invalid_decimal_literal(value: &str, span: Span) -> CompileError {
    CompileError::new(format!("Invalid decimal literal: {}", value), span)
}

pub fn invalid_integer_literal(value: &str, span: Span) -> CompileError {
    CompileError::new(format!("Invalid integer literal: {}", value), span)
}

pub fn unexpected_character(ch: char, span: Span) -> CompileError {
    CompileError::new(format!("Unexpected character '{}'", ch), span)
}

pub fn unexpected_bang(span: Span) -> CompileError {
    CompileError::new("Unexpected character '!'".to_string(), span)
}

pub fn unmatched_closing_bracket(span: Span) -> CompileError {
    CompileError::new("Unmatched closing bracket".to_string(), span)
}

pub fn inconsistent_indentation(expected: usize, found: usize, span: Span) -> CompileError {
    CompileError::new(
        format!("Inconsistent indentation: expected {} spaces, got {}", expected, found),
        span,
    )
}

/// A binding declared with a type and no value: `mut cell: Cell` on its own line (#2949).
pub fn declaration_without_value(name: &str, span: Span) -> CompileError {
    CompileError::syntax(format!("`{name}` is declared without a value"), span)
        .with_hint(format!(
            "Give `{name}` its first value where it is declared: `{name}: T = ...`"
        ))
        .with_note("A binding needs a value where it is declared; there is no declaration without one")
}
