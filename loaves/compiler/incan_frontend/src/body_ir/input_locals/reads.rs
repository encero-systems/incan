//! Alias reads preserve their checked source owner instead of reusing inferred last-use ownership selection.

use incan_semantics_core::CanonicalSymbolId;

use super::super::{BodyBuilder, ast, bir, hir_span};
use crate::typechecker::CheckedInputSource;

/// Record one checked physical projection in the source proof's field and element representation.
fn extend_alias_source(
    projection: &bir::PlaceElem,
    fields: &mut Vec<CanonicalSymbolId>,
    elements: &mut Vec<(usize, Option<usize>)>,
) -> Result<(), &'static str> {
    let position = fields.len() + elements.len();
    match projection {
        bir::PlaceElem::Field {
            canonical: Some(identity),
            structural: false,
            ..
        } => fields.push(identity.clone()),
        bir::PlaceElem::Index(_) => elements.push((position, None)),
        bir::PlaceElem::Field {
            name,
            canonical: None,
            structural: true,
        } => {
            let slot = name
                .parse::<usize>()
                .map_err(|_| "invalid structural tuple projection")?;
            elements.push((position, Some(slot)));
        }
        _ => return Err("local alias source is not checked stored storage"),
    }
    Ok(())
}

impl BodyBuilder<'_, '_> {
    /// Retained operation dependencies cover direct borrowed parameters as well as local aliases. A parameter's
    /// native reference carrier alone is insufficient; the completed source proof must own the read relationship.
    pub(in super::super) fn checked_borrow_source(
        &self,
        expression: &ast::Spanned<ast::Expr>,
    ) -> Option<Result<CheckedInputSource, &'static str>> {
        if let Ok(Some(proof)) = &self.input_body {
            match proof.operation_operand_source(expression.span) {
                Ok(Some(source)) => return Some(Ok(source)),
                Err(reason) => return Some(Err(reason)),
                Ok(None) => {}
            }
        }
        self.input_alias_source(expression)
    }

    /// Resolve a canonical alias through stored fields and checked structural tuple slots. The selected layout
    /// authenticates each extension of the loan's physical place.
    pub(in super::super) fn input_alias_source(
        &self,
        expression: &ast::Spanned<ast::Expr>,
    ) -> Option<Result<CheckedInputSource, &'static str>> {
        match &expression.node {
            ast::Expr::Ident(_) => {
                let identity = self.type_info.resolved_identity(expression.span)?;
                let alias = self.input_alias(identity)?;
                Some((|| {
                    let place = self.indexed_alias_source(&alias.place);
                    let root = if let Some(global) = place.global() {
                        &global.identity
                    } else {
                        place
                            .local_id()
                            .and_then(|id| self.locals.get(id.index()))
                            .and_then(|local| local.identity.as_deref())
                            .ok_or("local alias has no canonical physical owner")?
                    };
                    let mut fields = Vec::new();
                    let mut elements = Vec::new();
                    // A whole native borrow's dereference is checked separately from its stored projections.
                    let dereference = usize::from(matches!(place.projection.first(), Some(bir::PlaceElem::Deref)));
                    for projection in place.projection.iter().skip(dereference) {
                        extend_alias_source(projection, &mut fields, &mut elements)?;
                    }
                    Ok(CheckedInputSource::Place {
                        root: root.clone(),
                        fields,
                        elements,
                    })
                })())
            }
            ast::Expr::Paren(inner) => self.input_alias_source(inner),
            ast::Expr::Field(base, member) => {
                let source = self.input_alias_source(base)?;
                Some((|| {
                    if self.type_info.computed_property_access(expression.span).is_some() {
                        return Err("local alias property needs its selected callable access");
                    }
                    let CheckedInputSource::Place {
                        root,
                        mut fields,
                        mut elements,
                    } = source?
                    else {
                        return Err("local alias cannot project an invocation temporary");
                    };
                    for projection in self.lower_checked_field_projections(base, member, expression.span) {
                        extend_alias_source(&projection, &mut fields, &mut elements)?;
                    }
                    Ok(CheckedInputSource::Place { root, fields, elements })
                })())
            }
            _ => None,
        }
    }

    /// Keep alias reads independent of the original owner's source-name countdown, while direct parameter reads
    /// consume their own occurrence. Copy referents produce values; non-Copy reads retain the checked source borrow.
    /// The source proof rejects consuming or escaping uses, so this cannot manufacture ownership from a loan. The one
    /// transfer it admits is a read-only local alias of a whole place consumed at its last use, which moves that place
    /// under its own permission. A field read at such a use keeps its checked borrow.
    pub(in super::super) fn lower_checked_borrow_value(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let source = self.checked_borrow_source(expression)?;
        let result = (|| {
            let source = source?;
            let place = self.lower_expr_to_place(expression, scope, out);
            if matches!(source, CheckedInputSource::CarriedLocal) {
                let ty = self.resolve_ty(expression.span);
                let fact = if ty.abi_v0_facts().ownership.is_trivially_copy() {
                    bir::OwnershipFact::Copy
                } else {
                    bir::OwnershipFact::Borrow
                };
                self.consume_place_read(&place);
                return Ok(bir::Operand::place(place, fact, false));
            }
            let CheckedInputSource::Place { root, fields, elements } = source else {
                return Err("local alias has no original source storage".to_owned());
            };
            self.authenticate_input_place(&place, &root, &fields, &elements)?;
            let ty = self.resolve_ty(expression.span);
            self.consume_input_source_read(expression, &place);
            if ty.abi_v0_facts().ownership.is_trivially_copy() {
                return Ok(bir::Operand::place(place, bir::OwnershipFact::Copy, false));
            }
            if place.projection.is_empty() && self.hands_over_alias_source(expression.span) {
                return Ok(bir::Operand::place(place, bir::OwnershipFact::Move, true));
            }
            Ok(bir::Operand::place(place, bir::OwnershipFact::Borrow, false))
        })();
        Some(match result {
            Ok(value) => value,
            Err(reason) => self.unsupported_operand(reason, scope, hir_span(expression.span), out),
        })
    }

    /// Only a direct source occurrence consumes the physical owner's name-based read budget. Alias uses were
    /// counted under another canonical binding and must not make the original owner appear to reach its last use.
    pub(in super::super) fn consume_input_source_read(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        place: &bir::Place,
    ) {
        if self.input_alias_source(expression).is_none() {
            self.consume_place_read(place);
        }
    }

    /// Whether this body's source proof hands an alias's source over at the use written at `span`.
    fn hands_over_alias_source(&self, span: ast::Span) -> bool {
        self.input_body.as_ref().is_ok_and(|proof| {
            proof
                .as_ref()
                .is_some_and(|body| body.hands_over_source(hir_span(span)))
        })
    }
}
