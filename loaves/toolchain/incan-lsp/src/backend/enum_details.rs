//! Completion and outline details of local enums and their variants, including RFC 032 backing metadata.

use incan_syntax::ast::{EnumDecl, ValueEnumLiteral, ValueEnumType, VariantDecl};

/// Format parsed value-enum backing metadata using Incan surface spellings.
fn value_enum_type_display(value_type: ValueEnumType) -> &'static str {
    match value_type {
        ValueEnumType::Str => "str",
        ValueEnumType::Int => "int",
    }
}

/// Format a parsed value-enum literal as source-like LSP metadata.
fn value_enum_literal_display(value: &ValueEnumLiteral) -> String {
    match value {
        ValueEnumLiteral::Str(value) => format!("{value:?}"),
        ValueEnumLiteral::Int(value) => value.value.to_string(),
    }
}

/// Format local enum completion detail, including RFC 032 backing metadata when present.
pub(super) fn enum_completion_detail(en: &EnumDecl) -> String {
    match en.value_type.as_ref() {
        Some(value_type) => format!("enum {}({})", en.name, value_enum_type_display(value_type.node)),
        None => format!("enum {}", en.name),
    }
}

/// Format local enum variant completion labels as qualified enum constructors.
pub(super) fn enum_variant_completion_label(en: &EnumDecl, variant: &VariantDecl) -> String {
    format!("{}.{}", en.name, variant.name)
}

/// Format local enum variant completion detail, including RFC 032 raw value metadata when present.
pub(super) fn enum_variant_completion_detail(en: &EnumDecl, variant: &VariantDecl) -> String {
    let mut detail = format!("variant {}.{}", en.name, variant.name);
    if let Some(value_type) = &en.value_type {
        detail.push_str(&format!(": {}", value_enum_type_display(value_type.node)));
    }
    if let Some(value) = &variant.value {
        detail.push_str(&format!(" = {}", value_enum_literal_display(&value.node)));
    }
    detail
}
