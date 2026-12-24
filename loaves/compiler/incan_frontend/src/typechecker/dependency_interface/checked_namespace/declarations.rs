//! What one checked namespace reads from each public API declaration: its name, identity key, source span, symbol and
//! exports.

use std::collections::HashMap;

use incan_semantics_core::SemanticRegistryValue;

use super::{
    CanonicalSymbolId, ExportedSymbol, SemanticSourceTargetKind, Symbol, SymbolKind, SymbolOrigin, TypeChecker,
};
use crate::typechecker::PUBLIC_LIBRARY_NAMESPACE;

/// Project a provider's evaluated numeric constant into the existing structural const table.
pub(super) fn namespace_numeric_const(
    declaration: &crate::api_metadata::ApiDeclaration,
) -> Option<SemanticRegistryValue> {
    use crate::api_metadata::{ApiDeclaration, SafeMetadataValue};
    let ApiDeclaration::Const(item) = declaration else {
        return None;
    };
    match item.value.as_ref()? {
        SafeMetadataValue::Int(value) => crate::typechecker::ConstValue::Int(*value).registry_numeric_value(),
        SafeMetadataValue::Float(value) => crate::typechecker::ConstValue::Float(*value).registry_numeric_value(),
        _ => None,
    }
}

/// Return the declaration spelling shared by the frozen API row, symbol table and stable identity map.
pub(super) fn namespace_declaration_name(declaration: &crate::api_metadata::ApiDeclaration) -> Option<&str> {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Model(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Class(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Trait(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Enum(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Newtype(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Const(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Static(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Alias(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Partial(item) => Some(&item.name),
    }
}

/// Separates an overload's name from its position among its set in an identity key; no declaration name contains it.
pub(super) const OVERLOAD_KEY_SEPARATOR: char = '#';

/// The identity key of each API declaration, in declaration order: its name, or for each function of a spelling two
/// or more functions declare, the name and the function's position among them.
pub(super) fn declaration_identity_keys(declarations: &[crate::api_metadata::ApiDeclaration]) -> Vec<String> {
    use crate::api_metadata::ApiDeclaration;
    let mut functions = HashMap::<&str, usize>::new();
    for declaration in declarations {
        if let ApiDeclaration::Function(function) = declaration {
            *functions.entry(function.name.as_str()).or_default() += 1;
        }
    }
    let mut positions = HashMap::<&str, usize>::new();
    declarations
        .iter()
        .map(|declaration| match declaration {
            ApiDeclaration::Function(function)
                if functions.get(function.name.as_str()).is_some_and(|count| *count > 1) =>
            {
                let position = positions.entry(function.name.as_str()).or_default();
                let key = format!("{}{OVERLOAD_KEY_SEPARATOR}{position}", function.name);
                *position += 1;
                key
            }
            _ => declaration.name().to_owned(),
        })
        .collect()
}

/// The canonical identity the checker declared for one API declaration under its identity `key`: the symbol's own,
/// or for a member of an overload set, the overload declared at the declaration's span. An imported overload keeps no
/// span here, so its position in the set finds it, and a re-export of the whole set is named by its first member. A
/// member without an identity is refused.
pub(super) fn declared_identity(
    checker: &TypeChecker,
    symbol_id: crate::symbols::SymbolId,
    declaration: &crate::api_metadata::ApiDeclaration,
    key: &str,
) -> Result<CanonicalSymbolId, String> {
    let name = declaration.name();
    if let Some(Symbol {
        kind: SymbolKind::FunctionOverloads(overloads),
        ..
    }) = checker.symbols.get(symbol_id)
    {
        let span = namespace_declaration_span(declaration);
        let position = key
            .rsplit_once(OVERLOAD_KEY_SEPARATOR)
            .and_then(|(_, position)| position.parse::<usize>().ok());
        let reexport = matches!(declaration, crate::api_metadata::ApiDeclaration::Alias(_));
        let overload = overloads
            .iter()
            .find(|overload| overload.span == span)
            .or_else(|| position.and_then(|position| overloads.get(position)))
            .or_else(|| if reexport { overloads.first() } else { None })
            .ok_or_else(|| format!("checked namespace overload `{name}` has no checked member at its declaration"))?;
        return overload
            .identity
            .clone()
            .ok_or_else(|| format!("checked namespace overload `{name}` has no canonical identity"));
    }
    checker
        .symbols
        .identity_of(symbol_id)
        .cloned()
        .ok_or_else(|| format!("checked namespace declaration `{name}` has no canonical identity"))
}

/// Return the checked source anchor shared by every currently supported namespace declaration.
pub(super) fn namespace_declaration_span(declaration: &crate::api_metadata::ApiDeclaration) -> crate::ast::Span {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Model(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Class(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Trait(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Enum(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Newtype(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Const(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Static(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Alias(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Partial(item) => item.anchor.span,
    }
}

/// Materialize declarations owned by this namespace. A Loaf callable alias keeps its checked link so consumers
/// bind the current publication using the same dependency member resolver as source collection.
pub(super) fn namespace_declaration_symbol(
    converter: &mut TypeChecker,
    declaration: &crate::api_metadata::ApiDeclaration,
    identity: &CanonicalSymbolId,
) -> Option<SymbolKind> {
    if let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration
        && identity.kind == SemanticSourceTargetKind::Function
        && alias
            .target_path
            .first()
            .is_some_and(|root| root == PUBLIC_LIBRARY_NAMESPACE)
    {
        return None;
    }
    namespace_rust_import(declaration, identity)
        .or_else(|| converter.symbol_kind_from_api_declaration(None, declaration))
}

/// Restore a public Rust import from its checked alias and existing canonical item identity.
/// The consumer's Rust metadata remains the authority for the item's callable and layout contracts.
fn namespace_rust_import(
    declaration: &crate::api_metadata::ApiDeclaration,
    identity: &CanonicalSymbolId,
) -> Option<SymbolKind> {
    let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration else {
        return None;
    };
    if !alias.is_public
        || alias.target_path.first().map(String::as_str) != Some(incan_lang::lang::decorators::RUST_NAMESPACE)
        || identity.kind != SemanticSourceTargetKind::RustItem
    {
        return None;
    }
    let SymbolOrigin::RustCrate(path) = &identity.origin else {
        return None;
    };
    let crate_name = path.first()?.clone();
    Some(SymbolKind::RustItem(crate::symbols::RustItemInfo {
        crate_name,
        path: path.join("::"),
        binding: crate::symbols::RustImportBindingKind::FromImport,
        metadata: None,
    }))
}

/// Project one supported frozen API row into the source module's public export table.
pub(super) fn namespace_exports(declaration: &crate::api_metadata::ApiDeclaration) -> Vec<ExportedSymbol> {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => vec![ExportedSymbol::Function(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Model(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Class(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Trait(item) => vec![ExportedSymbol::Trait(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Enum(item) => std::iter::once(ExportedSymbol::Type(item.name.clone()))
            .chain(item.variants.iter().map(|variant| ExportedSymbol::Variant {
                enum_name: item.name.clone(),
                variant_name: variant.name.clone(),
            }))
            .collect(),
        crate::api_metadata::ApiDeclaration::Newtype(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Const(item) => vec![ExportedSymbol::Const(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Static(item) => vec![ExportedSymbol::Static(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Alias(item) => vec![ExportedSymbol::Reexported(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Partial(item) => vec![ExportedSymbol::Function(item.name.clone())],
    }
}

/// Require a complete representable declaration surface. A capability's checked source contract is supplied only
/// by a library publication capsule; ordinary editable namespaces retain their existing supported forms.
pub(super) fn supports_namespace(program: &crate::ast::Program, publication: bool) -> bool {
    use crate::ast::Declaration;
    program.declarations.iter().all(|declaration| {
        matches!(
            declaration.node,
            Declaration::Function(_)
                | Declaration::Model(_)
                | Declaration::Class(_)
                | Declaration::Trait(_)
                | Declaration::Enum(_)
                | Declaration::Newtype(_)
                | Declaration::TypeAlias(_)
                | Declaration::Const(_)
                | Declaration::Static(_)
                | Declaration::Alias(_)
                | Declaration::Partial(_)
                | Declaration::Import(_)
                | Declaration::Docstring(_)
        ) || publication && matches!(declaration.node, Declaration::Capability(_))
    })
}
