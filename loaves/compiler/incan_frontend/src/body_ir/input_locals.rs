//! Explicit local declarations project checked loans to existing storage and owned initializers to new owners.

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, IncanType};
use std::borrow::Cow;

use super::{BodyBuilder, ast, bir, hir_span};
use crate::typechecker::CheckedInputSource;

mod owned;
mod reads;

/// Physical place selected by a checked canonical alias. The source graph, not this map, owns lifetime analysis.
pub(super) struct LocalInputAlias {
    /// Existing storage or the dereference of an evaluated indexed loan.
    pub place: bir::Place,
    /// Binding-level write permission remains separate from having exclusive access.
    pub writable: bool,
}

impl BodyBuilder<'_, '_> {
    /// Lower a checked subscript loan directly as a place. A value conversion can materialize the selected entry
    /// and erase the loan before native lowering has a chance to borrow it.
    pub(super) fn lower_local_borrow_initializer(
        &mut self,
        assignment: &ast::AssignmentStmt,
        destination: &IncanType,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let initializer = &assignment.value;
        if assignment.ty.is_some()
            && matches!(destination, IncanType::Ref(_))
            && let Some(source) = self.type_info.local_element_borrow(initializer)
        {
            if source.is_err() {
                return self.unsupported_operand(
                    "local element borrow lacks a checked stored source".into(),
                    scope,
                    hir_span(initializer.span),
                    out,
                );
            }
            let place = self.lower_expr_to_place(initializer, scope, out);
            return bir::Operand::place(place, bir::OwnershipFact::Borrow, false);
        }
        self.lower_boundary_value(initializer, Some(destination), scope, out)
    }

    /// Nested evaluators without this body's proof cannot reuse its source aliases, even on a reused builder.
    pub(super) fn input_alias(&self, identity: &CanonicalSymbolId) -> Option<&LocalInputAlias> {
        self.input_body.as_ref().ok()?.as_ref()?;
        self.input_aliases.get(identity)
    }

    /// Materialize checked aliases in existing storage and owned initializers as independent destinations. The
    /// source graph authenticates each relationship; ordinary assignment never supplies a fallback repair clone.
    pub(super) fn lower_local_input_binding(
        &mut self,
        assignment: &ast::AssignmentStmt,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(), String>> {
        let identity = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)?
            .clone();
        if identity.declaration_span != assignment.name_span {
            return None;
        }
        if !self.type_info.has_local_input_annotation(&identity) {
            return self.lower_view_local(assignment, &identity, scope, span, out);
        }
        Some((|| {
            let proof = self
                .input_body
                .as_ref()
                .map_err(|reason| reason.to_string())?
                .as_ref()
                .ok_or("explicit local alias has no owning source body proof")?;
            let mode = proof
                .local_mode(&identity)
                .ok_or("explicit local alias has no checked annotation")?;
            if mode == OwnershipMode::Owned {
                self.retain_input_local_binding(assignment, &identity, IncanInputAccess::Owned);
                return self.lower_owned_input_binding(assignment, scope, span, out, &identity);
            }
            if !matches!(mode, OwnershipMode::Borrowed | OwnershipMode::BorrowedMut) {
                return Err("explicit returned local requires checked dependency materialization".into());
            }
            let loan = proof.local_loan(&identity, assignment.value.span)?;
            if !self.type_info.ordinary_place_body(proof.canonical_owner()) {
                self.retain_input_local_binding(assignment, &identity, loan.access);
            }
            let ty = self.checked_type(loan.value_type);
            if self.resolve_ty(assignment.value.span) != ty {
                return Err("explicit local loan cannot coerce or copy its source".into());
            }
            let CheckedInputSource::Place { root, fields, elements } = loan.source else {
                return Err("explicit local loan requires existing owner storage".into());
            };
            let destination = loan.destination.clone();
            let writable = loan.writable;
            if writable && loan.access != incan_semantics_core::IncanInputAccess::Exclusive {
                return Err("shared local loan cannot acquire write permission".into());
            }
            let access = loan.access;
            let place = self.lower_expr_to_place(&assignment.value, scope, out);
            self.authenticate_input_place(&place, &root, &fields, &elements)?;
            if self.identity_bindings.contains_key(&destination) || self.input_aliases.contains_key(&destination) {
                return Err("explicit local alias already has an owner or another source place".into());
            }
            // A declared `Borrowed[T]` or `BorrowedMut[T]` local is the reference itself (RFC 164): it names the
            // reference slot, read and passed as one, and writes go through it to the checked place. A local whose
            // loaned value is already a reference, such as an alias of a `Borrowed[T]` input, binds that value's own
            // type: it names the reference's place, as the input itself is named, and takes no second reference.
            let declared_reference = matches!(
                self.type_info.assignment_binding_type(span),
                Some(crate::symbols::ResolvedType::Ref(referent) | crate::symbols::ResolvedType::RefMut(referent))
                    if referent.as_ref() == loan.value_type
            );
            let place = if declared_reference {
                bir::Place::from_local(self.retain_alias_reference(place, ty, access, scope, span, out))
            } else {
                self.retain_indexed_alias(place, ty, access, scope, span, out)
            };
            self.input_aliases
                .insert(destination, LocalInputAlias { place, writable });
            Ok(())
        })())
    }

    /// The checked place an alias names: its own place, or what its reference slot refers to.
    pub(super) fn alias_referent_place(&self, alias: &LocalInputAlias) -> bir::Place {
        let mut place = alias.place.clone();
        if self.alias_is_reference_slot(alias) {
            place.projection.push(bir::PlaceElem::Deref);
        }
        place
    }

    /// Whether an alias names its reference slot itself, as a declared `Borrowed[T]` or `BorrowedMut[T]` local does.
    pub(super) fn alias_is_reference_slot(&self, alias: &LocalInputAlias) -> bool {
        alias.place.projection.is_empty()
            && alias
                .place
                .local_id()
                .and_then(|id| self.locals.get(id.index()))
                .is_some_and(|local| matches!(local.ty, IncanType::Ref(_) | IncanType::RefMut(_)))
    }

    /// Evaluate an indexed loan when it is declared. Its key and bounds check execute once, regardless of which
    /// later path reads the alias. Direct fields and an already-evaluated alias need no reference slot.
    fn retain_indexed_alias(
        &mut self,
        place: bir::Place,
        ty: IncanType,
        access: IncanInputAccess,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Place {
        if !place
            .projection
            .iter()
            .any(|step| matches!(step, bir::PlaceElem::Index(_)))
        {
            return place;
        }
        let mut selected = bir::Place::from_local(self.retain_alias_reference(place, ty, access, scope, span, out));
        selected.projection.push(bir::PlaceElem::Deref);
        selected
    }

    /// Take the reference an alias holds to its checked place when it is declared, shared or exclusive as its access.
    fn retain_alias_reference(
        &mut self,
        place: bir::Place,
        ty: IncanType,
        access: IncanInputAccess,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::LocalId {
        let (reference, fact) = if access == IncanInputAccess::Exclusive {
            (IncanType::RefMut(Box::new(ty)), bir::OwnershipFact::MutBorrow)
        } else {
            (IncanType::Ref(Box::new(ty)), bir::OwnershipFact::Borrow)
        };
        let local = self.new_temp(reference, scope, span);
        let source = self.indexed_alias_source(&place).into_owned();
        self.indexed_alias_sources.insert(local, source);
        self.retained_statement_temporaries.insert(local);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(local),
                rvalue: bir::Rvalue::Use(bir::Operand::place(place, fact, false)),
            },
            span,
        });
        local
    }

    /// Resolve a retained reference or writable pattern local to its authenticated path for proof checks only.
    /// The executable place keeps its existing binding, so a derived alias never repeats the original selection.
    pub(super) fn indexed_alias_source<'place>(&'place self, place: &'place bir::Place) -> Cow<'place, bir::Place> {
        if let Some(source) = place.local_id().and_then(|id| self.indexed_alias_sources.get(&id)) {
            let tail = match place.projection.as_slice() {
                [bir::PlaceElem::Deref, tail @ ..] => tail,
                tail => tail,
            };
            if tail.is_empty() {
                return Cow::Borrowed(source);
            }
            let mut source = source.clone();
            source.projection.extend_from_slice(tail);
            return Cow::Owned(source);
        }
        Cow::Borrowed(place)
    }

    /// Bind an unannotated view local using the checked result storage. Direct aliases name the substituted
    /// place, and carriers retain the aggregate or builtin payload returned by the call.
    fn lower_view_local(
        &mut self,
        assignment: &ast::AssignmentStmt,
        identity: &CanonicalSymbolId,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Result<(), String>> {
        let proof = self.input_body.as_ref().ok()?.as_ref()?;
        let access = match proof.view_local(identity, &assignment.value) {
            Ok(Some(access)) => access,
            Ok(None) => match proof.aggregate_view_local(identity, &assignment.value) {
                Ok(Some(access)) => access,
                Ok(None) => return None,
                Err(reason) => return Some(Err(reason.into())),
            },
            Err(reason) => return Some(Err(reason.into())),
        };
        self.retain_input_local_binding(assignment, identity, access);
        // A local bound to a call that carries a view stores the carrier itself, typed as the call's own result; a
        // later match takes the view out of it at the call's substituted place.
        if let Some((call, payload)) = self.carried_view_call(&assignment.value) {
            self.carried_view_locals.insert(identity.clone(), call);
            return Some((|| {
                let ty = super::returned_views::reference_carrier(self.resolve_ty(call), access, payload);
                let value = self.lower_expr_to_operand(&assignment.value, scope, out);
                let place = self
                    .assignment_target_place(assignment, ty, scope, span, out)
                    .ok_or("carried view local has no checked storage")?;
                self.finish_assignment(assignment, place, value, false, span, out);
                Ok(())
            })());
        }
        // A user-defined aggregate carrying a view owns its carrier and stores the physical reference in the selected
        // component. Keep that storage local instead of turning the whole aggregate into an alias of its source.
        if let Some((call, component)) = self.aggregate_view_call(&assignment.value) {
            self.aggregate_view_locals.insert(identity.clone());
            return Some((|| {
                let ty = super::returned_views::reference_authored_component(self.resolve_ty(call), access, &component);
                let value = self.lower_expr_to_operand(&assignment.value, scope, out);
                self.retain_aggregate_view_temporary_dependencies(&value);
                let place = self
                    .assignment_target_place(assignment, ty, scope, span, out)
                    .ok_or("aggregate view local has no checked storage")?;
                self.finish_assignment(assignment, place, value, false, span, out);
                Ok(())
            })());
        }
        Some((|| {
            let bir::Operand::Place(read) = self.lower_expr_to_operand(&assignment.value, scope, out) else {
                return Err("returned view local has no substituted place".into());
            };
            if self.identity_bindings.contains_key(identity) || self.input_aliases.contains_key(identity) {
                return Err("returned view local already has an owner or another source place".into());
            }
            // A view reached through the reference its call returned, as `setdefault`'s entry is, keeps that reference
            // for as long as the local lives.
            if matches!(read.place.projection.first(), Some(bir::PlaceElem::Deref))
                && let Some(reference) = read.place.local_id()
            {
                self.retained_statement_temporaries.insert(reference);
            }
            let writable = access == IncanInputAccess::Exclusive && assignment.binding == ast::BindingKind::Mutable;
            self.input_aliases.insert(
                identity.clone(),
                LocalInputAlias {
                    place: read.place,
                    writable,
                },
            );
            Ok(())
        })())
    }

    /// Bind the arm of the variant holding the view (`Ok` or `Some`, or `Err` for a view carried in the error) of a
    /// match on a carried view's call to the call's substituted place, as `view = call()?` binds it. A pattern
    /// binding follows the place it binds, so an exclusive view writes through it. Returns the identity to unbind
    /// after the arm, or `None` when the arm binds an ordinary payload.
    pub(super) fn bind_carried_arm_view(
        &mut self,
        pattern: &ast::Spanned<ast::Pattern>,
        view: &(bir::Place, IncanInputAccess, usize),
    ) -> Option<CanonicalSymbolId> {
        let (place, access, payload) = view.clone();
        let (name, span) = crate::typechecker::carried_view_binding(pattern, payload)?;
        let identity = self.type_info.resolved_write_identity(span, name)?.clone();
        self.input_local_bindings.push(bir::ExplicitInputBinding {
            declaration: hir_span(span),
            identity: Some(identity.clone()),
            access,
        });
        let writable = access == IncanInputAccess::Exclusive;
        self.input_aliases
            .insert(identity.clone(), LocalInputAlias { place, writable });
        Some(identity)
    }

    /// Unpack a call that carries a view in one element of its tuple. The call's tuple is materialized once and every
    /// other name takes its element as `a, b = value` does; the view's name aliases the call's substituted place, as a
    /// local bound to a returned view does, and the tuple's own reference is never read.
    pub(super) fn lower_carried_unpack(
        &mut self,
        unpack: &ast::TupleUnpackStmt,
        payload: usize,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(), String> {
        let value = self.lower_expr_to_operand(&unpack.value, scope, out);
        let (place, access, carried) = self
            .carried_view_of(&unpack.value)
            .ok_or("unpacked carried view has no substituted place")?;
        let ty = self
            .retained_operand_type(&value)
            .ok_or("unpacked carried view has no tuple")?;
        if carried != payload || unpack.names.len() != unpack.name_spans.len() {
            return Err("unpacked carried view differs from its checked call".into());
        }
        let tuple = self.materialize_operand_to_place(value, ty.clone(), scope, span, out);
        let element_types = super::refusals::tuple_element_types(&ty, unpack.names.len());
        for (index, ((name, &target_span), element_ty)) in unpack
            .names
            .iter()
            .zip(&unpack.name_spans)
            .zip(element_types)
            .enumerate()
        {
            if index != payload {
                let mut element = tuple.clone();
                element
                    .projection
                    .push(bir::PlaceElem::structural_field(index.to_string()));
                let (fact, last_use) = if element_ty.abi_v0_facts().ownership.is_trivially_copy() {
                    self.ownership_fact_for_place(&element, &element_ty)
                } else {
                    (bir::OwnershipFact::Move, true)
                };
                let target = self.bind_multi_target_name(name, element_ty, unpack.binding, scope, target_span)?;
                out.push(bir::Statement {
                    kind: bir::StatementKind::Assign {
                        place: target,
                        rvalue: bir::Rvalue::Use(bir::Operand::place(element, fact, last_use)),
                    },
                    span,
                });
                continue;
            }
            let identity = self
                .type_info
                .resolved_write_identity(target_span, name)
                .ok_or("unpacked view has no checked identity")?
                .clone();
            let checked = self
                .input_body
                .as_ref()
                .map_err(|reason| reason.to_string())?
                .as_ref()
                .ok_or("unpacked view has no owning source body proof")?
                .view_local(&identity, &unpack.value)?;
            if checked != Some(access) {
                return Err("unpacked view differs from its checked loan".into());
            }
            if self.identity_bindings.contains_key(&identity) || self.input_aliases.contains_key(&identity) {
                return Err("unpacked view already has an owner or another source place".into());
            }
            self.input_local_bindings.push(bir::ExplicitInputBinding {
                declaration: hir_span(target_span),
                identity: Some(identity.clone()),
                access,
            });
            let writable = access == IncanInputAccess::Exclusive && unpack.binding == ast::BindingKind::Mutable;
            self.input_aliases.insert(
                identity,
                LocalInputAlias {
                    place: place.clone(),
                    writable,
                },
            );
        }
        Ok(())
    }

    /// Record the binding's obligation before lowering it, so a body that later refuses still names every explicit
    /// local it declared.
    fn retain_input_local_binding(
        &mut self,
        assignment: &ast::AssignmentStmt,
        identity: &CanonicalSymbolId,
        access: IncanInputAccess,
    ) {
        self.input_local_bindings.push(bir::ExplicitInputBinding {
            declaration: hir_span(assignment.name_span),
            identity: Some(identity.clone()),
            access,
        });
    }
}
