//! Region arguments of checked native values, kept for trait applicability within the owning body.

use std::borrow::Cow;

use incan_lang::interop::RustItemKind;

use super::{ResolvedType, TypeChecker};
use crate::ast::{Expr, Spanned};
use crate::symbols::SymbolKind;

impl TypeChecker {
    /// Keep a native carrier's region arguments on an immutable binding. Lifetime names are local to the
    /// producing signature and are compared only inside the same value.
    pub(super) fn retain_native_trait_regions(&mut self, name: &str, value: &Spanned<Expr>) {
        let Some(symbol) = self.symbols.lookup(name) else {
            return;
        };
        if !matches!(self.symbols.get(symbol).map(|symbol| &symbol.kind), Some(SymbolKind::Variable(info)) if !info.is_mutable)
        {
            return;
        }
        let Some(identity) = self.symbols.identity_of(symbol) else {
            return;
        };
        if let Some(regions) = self.native_value_regions(value).map(Cow::into_owned) {
            self.native_queries.local_rust_regions.insert(identity.clone(), regions);
        }
    }

    /// Read region slots from the checked call's selected Rust result declaration or an immutable local alias.
    pub(super) fn native_value_regions(&self, value: &Spanned<Expr>) -> Option<Cow<'_, [String]>> {
        match &value.node {
            Expr::Paren(inner) => return self.native_value_regions(inner),
            Expr::Ident(name) => {
                let identity = self.symbols.identity_of(self.symbols.lookup(name)?)?;
                return self
                    .native_queries
                    .local_rust_regions
                    .get(identity)
                    .map(|regions| Cow::Borrowed(regions.as_slice()));
            }
            _ => {}
        }
        let checked = self.type_info.rust.checked_calls.get(&value.span)?;
        let item = self.rust_item_metadata_for_path(&checked.path)?;
        let RustItemKind::Function(signature) = &item.kind else {
            return None;
        };
        region_arguments(&signature.return_type).map(Cow::Owned)
    }
}

/// Recover a region-bearing native display when it survives source projection as a Rust path.
pub(super) fn regions_in_native_type(ty: &ResolvedType) -> Option<Vec<String>> {
    let ResolvedType::RustPath(display) = ty else {
        return None;
    };
    region_arguments(display)
}

/// Read the outer reference or nominal's lifetime arguments in their native declaration order. Inner generic
/// arguments have separate structural positions and are outside the top-level region template.
fn region_arguments(display: &str) -> Option<Vec<String>> {
    if !display.contains('\'') {
        return None;
    }
    let regions = match syn::parse_str::<syn::Type>(display).ok()? {
        syn::Type::Path(ty) if ty.qself.is_none() => {
            let syn::PathArguments::AngleBracketed(arguments) = &ty.path.segments.last()?.arguments else {
                return None;
            };
            arguments
                .args
                .iter()
                .filter_map(|argument| match argument {
                    syn::GenericArgument::Lifetime(region) => Some(region.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        }
        syn::Type::Reference(reference) => vec![reference.lifetime?.to_string()],
        _ => return None,
    };
    (!regions.is_empty()).then_some(regions)
}
