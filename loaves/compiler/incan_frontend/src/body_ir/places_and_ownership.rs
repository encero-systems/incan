//! Places, globals, ownership read candidates, scope drops, and temporaries.

use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CanonicalSymbolId, CollectionTypeId, DeriveId, HirSourceSpan,
    IncanPrimitiveType, IncanType, SemanticSourceTargetKind, ast, bir, carrier_projection, derives, hir_span,
    parameter_types,
};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Resolve one source reference from the canonical identity recorded by typechecking.
    ///
    /// A proven local identity must select a frame local with that same identity. Proven `const`/`static` references
    /// become canonical global places. Any other proven identity that has no Body IR value representation returns
    /// `None`, so the caller emits an explicit unsupported node instead of silently changing meaning through a
    /// spelling lookup. Checked union member reads carry an explicit payload projection while the local retains its
    /// storage type. Only a genuinely unproven reference may use the legacy `External` recovery local.
    /// A synthetic truthiness call shares this span with its receiver, whose separate Body IR identity selects the
    /// value here while the unchanged legacy reference still selects the method.
    /// Checked static decorator factories likewise retain their receiver's canonical identity and carrier separately
    /// from their selected method at a shared synthetic span.
    pub(super) fn place_for_name(&mut self, name: &str, span: ast::Span, ty: &IncanType) -> Option<bir::Place> {
        if let Some(receiver) = self
            .type_info
            .declarations
            .body_ir_decorator_static_receivers
            .get(&span)
            .filter(|receiver| {
                receiver.binding_name == name && receiver.identity.kind != SemanticSourceTargetKind::Module
            })
        {
            return self
                .global_place(receiver.identity.clone(), self.checked_type(&receiver.ty))
                .map(bir::Place::from_global);
        }
        if let Some(identity) = self
            .type_info
            .protocols
            .body_ir_truthiness_receivers
            .get(&span)
            .or_else(|| self.type_info.resolved_identity(span))
            .or_else(|| self.type_info.calls.body_ir_native_argument_identities.get(&span))
            .cloned()
        {
            if let Some(alias) = self.input_alias(&identity) {
                return Some(alias.place.clone());
            }
            if let Some(&id) = self.identity_bindings.get(&identity) {
                if let Some(global) = self.static_aliases.get(&id) {
                    return Some(bir::Place::from_global(global.clone()));
                }
                let mut place = bir::Place::from_local(id);
                // The local keeps its storage type; a read keeps the checker's narrower member as an explicit
                // projection.
                if let Some(local) = self.locals.get(id.index()) {
                    carrier_projection::retain_checked_narrowing(&mut place, &local.ty, ty);
                }
                return Some(place);
            }
            return self.global_place(identity, ty.clone()).map(bir::Place::from_global);
        }

        Some(bir::Place::from_local(
            self.external_local_for_name(name, hir_span(span)),
        ))
    }

    /// The storage a `module.NAME` member access reads, when its base is a module binding and the checker resolved the
    /// member to a `const` or `static` (`math.PI`, `helpers.DEFAULT_LABEL`).
    ///
    /// A module binding is a namespace, not a value, so the access is not a field of anything: it is the member's own
    /// canonical global place, the same one a bare imported name would read.
    pub(super) fn module_member_place(
        &self,
        base: &ast::Spanned<ast::Expr>,
        access_span: ast::Span,
    ) -> Option<bir::Place> {
        if !self.is_module_namespace_span(base.span) {
            return None;
        }
        let identity = self.type_info.resolved_identity(access_span)?.clone();
        self.global_place(identity, self.resolve_ty(access_span))
            .map(bir::Place::from_global)
    }

    /// Return whether one checked expression span denotes a module namespace, including a qualified decorator's
    /// synthetic receiver span whose ordinary identity slot belongs to the selected member.
    pub(super) fn is_module_namespace_span(&self, span: ast::Span) -> bool {
        self.type_info
            .resolved_identity(span)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Module)
            || self
                .type_info
                .declarations
                .body_ir_decorator_static_receivers
                .get(&span)
                .is_some_and(|receiver| receiver.identity.kind == SemanticSourceTargetKind::Module)
            || (self
                .type_info
                .declarations
                .body_ir_decorator_applications
                .contains_key(&span)
                && self
                    .type_info
                    .resolved_identity(span)
                    .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function))
    }

    /// Select a canonical module-storage root when `identity` denotes a `const` or `static`. Only a declaration in
    /// the checker's exact source-owned inventory grants rebinding permission, including a package compilation;
    /// imported storage keeps projection-only writes regardless of its spelling or package name.
    /// Project profiles retain an imported storage type from its exact owning context declaration; conflicting copies
    /// cannot authorize a global place.
    pub(super) fn global_place(&self, identity: CanonicalSymbolId, ty: IncanType) -> Option<bir::GlobalPlace> {
        let ty = if self.retain_nominal_carriers {
            match self.declarations.storage(&identity) {
                Some(Some(retained)) => retained.clone(),
                Some(None) => return None,
                None => ty,
            }
        } else {
            ty
        };
        let write_policy = match identity.kind {
            SemanticSourceTargetKind::Const => bir::GlobalWritePolicy::ReadOnly,
            SemanticSourceTargetKind::Static => {
                let declared_here = self
                    .type_info
                    .declarations
                    .declaration_identities
                    .values()
                    .any(|declared| declared == &identity);
                if declared_here {
                    bir::GlobalWritePolicy::Rebindable
                } else {
                    bir::GlobalWritePolicy::ProjectionOnly
                }
            }
            _ => return None,
        };
        Some(bir::GlobalPlace {
            identity,
            ty,
            write_policy,
        })
    }

    /// Allocate the explicit recovery local for a reference whose resolver supplied no identity.
    pub(super) fn external_local_for_name(&mut self, name: &str, span: HirSourceSpan) -> bir::LocalId {
        if let Some(&id) = self.external_locals.get(name) {
            return id;
        }
        let id = bir::LocalId(self.next_local);
        self.next_local += 1;
        self.locals.push(bir::LocalDecl {
            id,
            name: Some(name.to_string()),
            identity: None,
            ty: IncanType::Unknown,
            inferred_loan: false,
            origin: bir::LocalOrigin::External,
            scope: bir::ScopeId(0),
            span,
        });
        self.external_locals.insert(name.to_string(), id);
        id
    }

    // ---- Ownership facts ----

    /// Read a checked source place and retain which selected field may leave its owning model at last use.
    pub(super) fn source_place_operand(
        &mut self,
        place: bir::Place,
        ty: &IncanType,
        span: HirSourceSpan,
    ) -> bir::Operand {
        if place.projection.is_empty()
            && self
                .input_body
                .as_ref()
                .is_ok_and(|proof| proof.as_ref().is_some_and(|body| body.preserves_aliased_place(span)))
            && !matches!(ty, IncanType::Ref(_))
            && !self.reads_as_copy(ty)
        {
            return bir::Operand::place(place, bir::OwnershipFact::Clone, false);
        }
        if self.field_may_leave_owner(&place, ty) {
            self.record_field_transfer_candidate(&place);
        }
        let (fact, last_use) = self.ownership_fact_for_place(&place, ty);
        bir::Operand::place(place, fact, last_use)
    }

    /// Record the owner and field of a copied read the liveness pass may turn into a transfer.
    pub(super) fn record_field_transfer_candidate(&mut self, place: &bir::Place) {
        if let Some(local) = place.local_id()
            && let [
                bir::PlaceElem::Field {
                    canonical: Some(field), ..
                },
            ] = place.projection.as_slice()
        {
            self.field_transfer_candidates.insert((local, field.clone()));
        }
    }

    /// Whether an owner's last read may take one field out of it instead of copying that field.
    ///
    /// The owner is a model, or an instance of a generic model, the frame holds by value: a binding the source declared
    /// or a temporary, never a parameter, a receiver or a borrowed iteration item. The field is one stored field
    /// holding a source model or enum, an instance of one, a list, set or dictionary, text or bytes, or a type
    /// parameter. Direct aliases name the same place, so liveness sees their later reads. The owner keeps its
    /// scope-exit drop, which rustc elaborates to the fields this read leaves behind (DD-0018). Tuples keep their copy,
    /// because lowering tracks a tuple whose fields move separately; lowering also copies a type parameter's field its
    /// instance makes a tuple. Whether the read is the owner's last is the caller's question.
    pub(super) fn field_may_leave_owner(&self, place: &bir::Place, ty: &IncanType) -> bool {
        let [
            bir::PlaceElem::Field {
                canonical: Some(_),
                structural: false,
                ..
            },
        ] = place.projection.as_slice()
        else {
            return false;
        };
        let Some(local) = place.local_id() else {
            return false;
        };
        let Some(owner) = self.locals.get(local.index()) else {
            return false;
        };
        let declared = |ty: &IncanType, kinds: &[SemanticSourceTargetKind]| {
            let (IncanType::Named(name) | IncanType::Generic { base: name, .. }) = ty else {
                return false;
            };
            parameter_types::retained_nominal_identity(name, self.type_info)
                .is_some_and(|identity| kinds.contains(&identity.kind))
        };
        let movable_field = matches!(
            ty,
            IncanType::TypeVar(_) | IncanType::Primitive(IncanPrimitiveType::Str | IncanPrimitiveType::Bytes)
        ) || matches!(
            ty.collection(),
            Some((
                CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                _
            ))
        ) || declared(ty, &[SemanticSourceTargetKind::Model, SemanticSourceTargetKind::Enum]);
        matches!(
            owner.origin,
            bir::LocalOrigin::UserBinding | bir::LocalOrigin::Temporary
        ) && !self.borrowed_iteration_items.contains(&local)
            && declared(&owner.ty, &[SemanticSourceTargetKind::Model])
            && movable_field
            && !self.reads_as_copy(ty)
    }

    /// Whether reading a value of `ty` copies it: a scalar, or a model, class, newtype or enum whose checked derives
    /// include `Copy`.
    ///
    /// The declaration is selected by the type's retained identity, never by its spelling, from the declarations this
    /// module lowers and the enum layouts it links; the checker accepts the derive only when every field copies, and
    /// the plan validator admits a copy operand of exactly such a nominal. A generic instance and a type whose
    /// declaration is not retained here keep the scalar rule.
    pub(super) fn reads_as_copy(&self, ty: &IncanType) -> bool {
        if ty.abi_v0_facts().ownership.is_trivially_copy() {
            return true;
        }
        let IncanType::Named(name) = ty else {
            return false;
        };
        let Some(identity) = parameter_types::retained_nominal_identity(name, self.type_info) else {
            return false;
        };
        self.declarations
            .nominal(identity)
            .is_some_and(|declaration| derives_copy(&declaration.derives))
            || self
                .declarations
                .enumeration(identity)
                .is_some_and(|declaration| derives_copy(&declaration.derives))
    }

    /// Classify a place read before the body is available. Non-Copy whole owners supply copy candidates for liveness.
    /// Projections retain their checked borrow or clone representation, and unresolved locals remain unknown.
    pub(super) fn ownership_fact_for_place(&self, place: &bir::Place, ty: &IncanType) -> (bir::OwnershipFact, bool) {
        use bir::OwnershipFact::{Borrow, Clone, Copy, Unknown};
        if matches!(ty, IncanType::Ref(_)) || self.reads_as_copy(ty) {
            return (Copy, false);
        }
        let fact = if place
            .local_id()
            .and_then(|local| self.locals.get(local.index()))
            .is_some_and(|local| local.origin == bir::LocalOrigin::External)
        {
            Unknown
        } else if place.projection.is_empty() || self.is_checked_enum_value(ty) {
            Clone
        } else {
            Borrow
        };
        (fact, false)
    }
    /// Whether `local` is a method's `self`/`mut self` receiver, per its recorded [`bir::LocalOrigin`].
    pub(super) fn is_receiver_local(&self, local: bir::LocalId) -> bool {
        self.locals
            .get(local.index())
            .is_some_and(|decl| matches!(decl.origin, bir::LocalOrigin::Receiver { .. }))
    }

    /// Identify caller-owned parameter storage, including shared collection bindings (RFC 129).
    ///
    /// An ordinary source list, set, or dictionary parameter borrows caller storage. Rest packs and checked native
    /// collection value parameters own their storage, so last-use reads may move it and scope exit drops it.
    pub(super) fn is_borrowed_parameter(&self, local: bir::LocalId) -> bool {
        if self.owned_parameters.contains(&local) {
            return false;
        }
        self.borrowed_parameters.contains(&local)
            || self.locals.get(local.index()).is_some_and(|decl| {
                matches!(decl.origin, bir::LocalOrigin::Parameter)
                    && matches!(
                        decl.ty.collection(),
                        Some((
                            CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                            _
                        ))
                    )
            })
    }

    /// Build the operand for a freshly created temporary's single, immediate use.
    pub(super) fn temp_operand(&self, local: bir::LocalId, ty: &IncanType) -> bir::Operand {
        let fact = if ty.abi_v0_facts().ownership.is_trivially_copy() {
            bir::OwnershipFact::Copy
        } else {
            bir::OwnershipFact::Move
        };
        bir::Operand::place(bir::Place::from_local(local), fact, true)
    }

    /// Record a runtime/helper requirement for this body, deduplicated and kept in first-seen order (see
    /// [`bir::Body::runtime_requirements`] for why lowering relies on traversal order rather than sorting).
    pub(super) fn record_runtime_requirement(&mut self, requirement: AbiV0RuntimeRequirement) {
        if !self.runtime_requirements.contains(&requirement) {
            self.runtime_requirements.push(requirement);
        }
    }

    /// Emit explicit `Drop` statements in reverse declaration order for every non-Copy owned binding, parameter or
    /// temporary declared directly in `scope` that was never moved out. A native borrow guard must be released before
    /// an earlier owner binding, rather than waiting for the final temporary cleanup after that owner's explicit drop.
    /// This is scoped to locals declared *directly* in
    /// this block — it does not attempt cross-branch or early-return/break drop-obligation dataflow, which needs
    /// full control-flow analysis out of scope for v0 (see [`incan_semantics_core::body_ir`] module docs).
    pub(super) fn insert_scope_drops(&mut self, stmts: &mut Vec<bir::Statement>, scope: bir::ScopeId) {
        let span = self.scope_span(scope);
        let candidates: Vec<bir::LocalId> = self
            .locals
            .iter()
            .rev()
            .filter(|local| local.scope == scope)
            .filter(|local| {
                matches!(
                    local.origin,
                    bir::LocalOrigin::UserBinding | bir::LocalOrigin::Parameter | bir::LocalOrigin::Temporary
                )
            })
            .filter(|local| !self.reads_as_copy(&local.ty))
            .map(|local| local.id)
            .collect();
        for id in candidates {
            if self.moved_out.contains(&id) || self.is_borrowed_parameter(id) {
                continue;
            }
            stmts.push(bir::Statement {
                kind: bir::StatementKind::Drop { local: id },
                span,
            });
        }
    }

    /// Select both lifetime views by the same exact callable owner, keeping source-only release authority separate
    /// from executable argument and local-mode contracts.
    pub(super) fn set_input_owner(&mut self, owner: &CanonicalSymbolId) {
        self.input_body = self.type_info.checked_input_body(owner);
        self.static_storage = self.type_info.checked_static_storage(owner);
    }

    /// Release initialized source storage at the checked end of its dependent uses. Scope drops still cover
    /// paths that leave before this boundary. A non-owning alias has no independent storage to release.
    pub(super) fn insert_dependent_storage_drops(
        &self,
        stmts: &mut Vec<bir::Statement>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        before: bool,
    ) {
        let ending = self
            .input_body
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .into_iter()
            .flat_map(|proof| proof.storage_ends(span, before))
            .chain(
                self.static_storage
                    .as_ref()
                    .into_iter()
                    .flat_map(|proof| proof.storage_ends(span, before)),
            )
            .into_iter()
            .filter_map(|identity| self.identity_bindings.get(identity).copied())
            .filter(|local| {
                let declared = self.locals[local.index()].scope;
                std::iter::successors(Some(scope), |scope| {
                    self.scopes.iter().find(|info| info.id == *scope)?.parent
                })
                .any(|scope| scope == declared)
            })
            .collect::<std::collections::BTreeSet<_>>();
        stmts.extend(ending.into_iter().rev().map(|local| bir::Statement {
            kind: bir::StatementKind::Drop { local },
            span,
        }));
    }

    /// Push a [`bir::StatementKind::Unsupported`] statement carrying a short diagnostic `description`, so an
    /// unmodeled source construct still leaves a total, structurally valid statement rather than being dropped.
    pub(super) fn push_unsupported_stmt(
        &self,
        description: String,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        out.push(bir::Statement {
            kind: bir::StatementKind::Unsupported { description },
            span,
        });
    }

    /// Emit an `Unsupported` marker statement and return a handle operand for it, so callers evaluating an
    /// unsupported expression in value position still get a structurally valid [`bir::Operand`] to thread onward.
    pub(super) fn unsupported_operand(
        &mut self,
        description: String,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        self.unsupported_typed_operand(description, IncanType::Unknown, scope, span, out)
    }

    /// Preserve a known expression carrier on a refusal placeholder, so frame admission cannot mask the named marker.
    /// The marker must abort execution before this uninitialized operand is consumed; its ownership remains unknown.
    pub(super) fn unsupported_typed_operand(
        &mut self,
        description: String,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let temp = self.new_temp(ty, scope, span);
        self.push_unsupported_stmt(description, span, out);
        bir::Operand::place(bir::Place::from_local(temp), bir::OwnershipFact::Unknown, true)
    }

    // ---- Rvalue / call helpers ----

    /// Allocate a fresh temporary, push an `Assign` statement giving it `rvalue`'s value, and return an operand for
    /// that temporary's single, immediate use (see [`Self::temp_operand`]). The common tail shared by every
    /// expression-lowering path that needs to flatten a computed value into a place before it can be read again.
    pub(super) fn push_assign_temp(
        &mut self,
        rvalue: bir::Rvalue,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let temp = self.new_temp(ty.clone(), scope, span);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(temp),
                rvalue,
            },
            span,
        });
        self.temp_operand(temp, &ty)
    }

    /// Allocate a fresh temporary, push a `Call` statement storing its result there, and return an operand for that
    /// temporary's single, immediate use — the call-lowering counterpart to [`Self::push_assign_temp`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_call_temp(
        &mut self,
        callee: bir::Callee,
        args: Vec<bir::ArgumentElement>,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        may_panic: bool,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let temp = self.new_temp(ty.clone(), scope, span);
        out.push(bir::Statement {
            kind: bir::StatementKind::Call {
                destination: Some(bir::Place::from_local(temp)),
                callee,
                args,
                may_panic,
            },
            span,
        });
        self.temp_operand(temp, &ty)
    }

    /// Build the boolean negation of `operand` as a fresh temporary (`not operand`), used to turn a loop's
    /// continuation condition into its complementary exit condition for the leading conditional `Break`.
    pub(super) fn negate_operand(
        &mut self,
        operand: bir::Operand,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        self.push_assign_temp(
            bir::Rvalue::UnaryOp(bir::UnOp::Not, operand),
            IncanType::Primitive(IncanPrimitiveType::Bool),
            scope,
            span,
            out,
        )
    }

    // ---- Statements ----
}

/// Whether a checked derive selection includes `Copy`.
pub(super) fn derives_copy(selected: &[String]) -> bool {
    selected
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Copy))
}
