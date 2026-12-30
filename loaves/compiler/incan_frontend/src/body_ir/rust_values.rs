//! Rust values a program holds (DD-0006).
//!
//! A checked Rust type with no Incan meaning (`std::sync::Arc<T>`, `core::str::error::Utf8Error`) becomes the opaque
//! nominal of its Rust item, generic over the arguments and metadata defaults retained by its accepting checker.
//! Instantiations close like
//! any generic nominal, and the driver stores each one as the item itself; the items a compilation holds are read from
//! its laid-out Body IR types (`incan_semantics_core::body_ir::held_rust_items`). Native types with an admitted Incan
//! meaning (collections, strings, options) already have that checked storage; copying it never reclassifies the type.

use super::{BodyBuilder, IncanType, TypeCheckInfo, ast, bir, hir_span};
use incan_lang::lang::derives::{self, DeriveId};
use std::collections::BTreeMap;

/// Retain selected native layouts using their checked field identities, visibility and type binders. The adapter
/// verifies the complete instantiated foreign layout; these facts never authorize a guessed partial field projection.
pub(super) fn declarations(facts: &TypeCheckInfo) -> Vec<bir::NominalDeclaration> {
    let mut layouts: Vec<_> = facts.rust.checked_layouts.iter().collect();
    layouts.sort_by_key(|(path, _)| *path);
    layouts
        .into_iter()
        .filter_map(|(path, layout)| {
            let identity = bir::rust_item_identity(path)?;
            let mut declaration = bir::native_opaque_nominal(&identity, layout.type_parameters.len())?;
            declaration.type_parameters = layout.type_parameters.clone();
            declaration.fields = layout.fields.iter().filter_map(|field| field.name.clone()).collect();
            declaration.field_identities = layout.field_identities.clone();
            declaration.field_types = layout
                .fields
                .iter()
                .map(|field| super::parameter_types::checked_parameter_type(&field.ty, facts, &layout.type_parameters))
                .collect();
            declaration.named_type_identities = layout_bindings(declaration.field_types.iter(), facts);
            declaration.field_public = layout.field_public.clone();
            if layout.is_copy {
                declaration.derives.push(derives::as_str(DeriveId::Copy).into());
            }
            Some(declaration)
        })
        .collect()
}

/// Project complete checked native enum templates through the native signature storage boundary, retaining their
/// unconditional Copy capability for by-value reads of borrowed enum storage.
pub(super) fn enum_declarations(facts: &TypeCheckInfo) -> Vec<bir::EnumDeclaration> {
    let mut layouts = facts.rust.checked_enums.iter().collect::<Vec<_>>();
    layouts.sort_by_key(|(path, _)| *path);
    layouts
        .into_iter()
        .filter_map(|(path, layout)| {
            let variants = layout
                .variants
                .iter()
                .map(|(name, fields, _)| {
                    (
                        name.clone(),
                        fields
                            .iter()
                            .map(|field| {
                                super::parameter_types::checked_parameter_type(field, facts, &layout.type_parameters)
                            })
                            .collect(),
                    )
                })
                .collect();
            let mut declaration = bir::native_enum_declaration(path, layout.type_parameters.clone(), variants)?;
            declaration.named_type_identities =
                layout_bindings(declaration.variants.iter().flat_map(|variant| &variant.fields), facts);
            if layout.is_copy {
                declaration.derives.push(derives::as_str(DeriveId::Copy).into());
            }
            Some(declaration)
        })
        .collect()
}

/// A native layout carries the Incan carrier owners its checked fields select. Rust item paths already identify
/// their field storage, and other source aliases do not enter a native layout's retained bindings.
fn layout_bindings<'a>(fields: impl Iterator<Item = &'a IncanType>, facts: &TypeCheckInfo) -> bir::SharedIdentities {
    let known = super::parameter_types::shared_retained_type_identities(facts);
    let mut selected = BTreeMap::new();
    for field in fields {
        field.visit_nominal_names(&mut |name| {
            if name.starts_with(bir::NOMINAL_CARRIER_KEY_PREFIX)
                && let Some(identity) = known.get(name)
                && !selected.contains_key(name)
            {
                selected.insert(name.to_owned(), identity.clone());
            }
        });
    }
    incan_semantics_core::body_ir::IdentityScope::share(selected)
}

/// Copy the accepting checker's structural storage. Bare native item paths already carry their complete identity;
/// displays with arguments or references require a retained checker fact and never start another parser.
pub(super) fn project(display: &str, facts: &TypeCheckInfo) -> Option<IncanType> {
    if let Some(checked) = facts
        .rust
        .storage_types
        .get(&IncanType::RustInteropPath(display.to_owned()))
    {
        return Some(checked.clone());
    }
    let path = facts
        .rust
        .item_public_paths
        .get(display)
        .map_or(display, String::as_str);
    let identity = bir::rust_item_identity(path)?;
    let name = bir::native_opaque_name(&identity)?;
    Some(IncanType::Named(name))
}

/// Whether checked storage is a native frozen collection, whose internal constructor keeps the element storage its
/// Rust owner holds (`FrozenList<String>` for a leaked `list[str]`). The checker's source frozen view of the same
/// collection freezes text and bytes instead, so that view cannot type a place holding this storage.
pub(super) fn native_frozen_storage(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Generic { base, .. } if crate::typechecker::native_frozen_constructor(base))
}

impl BodyBuilder<'_, '_> {
    /// Retain the checked native item and its ABI independently of the source expression's adapted result type. Only
    /// native text constants have a distinct ABI override; other constants already have their checked type. Borrow the
    /// path until its consumer selects a result or argument, so an unmatched destination copies no path.
    pub(super) fn native_constant(&self, span: ast::Span) -> Option<(&str, IncanType)> {
        let path = self.type_info.rust.checked_constants.get(&span)?;
        let native = self
            .type_info
            .expressions
            .body_ir_expr_types
            .get(&span)
            .map(|ty| self.checked_type(ty))
            .unwrap_or_else(|| self.resolve_ty(span));
        Some((path, native))
    }

    /// Forward a constant through a temporary at its exact checked native parameter ABI. Native argument borrowing
    /// reads a place, as for any other reference; retaining the native ABI avoids allocating a source text owner and
    /// preserves the constant's static backing. Grouping is transparent and the enclosed checked constant supplies the
    /// identity and type.
    pub(super) fn native_constant_argument(
        &mut self,
        mut expression: &ast::Spanned<ast::Expr>,
        destination: Option<&IncanType>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let destination = destination?;
        while let ast::Expr::Paren(inner) = &expression.node {
            expression = inner;
        }
        let (path, native) = self.native_constant(expression.span)?;
        if &native != destination {
            return None;
        }
        let constant = bir::Constant::RustItem(path.to_owned(), native.clone());
        Some(self.push_assign_temp(
            bir::Rvalue::Use(bir::Operand::Constant(constant)),
            native,
            scope,
            hir_span(expression.span),
            out,
        ))
    }
}
