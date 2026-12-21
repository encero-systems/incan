//! Taking, installing, finalizing and ordering a body's local check state.

use super::{
    AnchoredDiagnostic, Arc, BTreeMap, BodyCheckInput, BodyDiagnosticOrder, BodyLocal, CheckedBodyView, CompileError,
    DiagnosticPositions, DiagnosticValueFault, LocalOwnerKind, Span, TypeCheckInfo, TypeChecker, append_c_abi,
    append_calls, append_local_expressions, append_protocols, append_references, append_rust, append_traits,
};

use crate::typechecker::type_info::{CAbiInteropArtifacts, CallArtifacts, RustInteropArtifacts, TraitArtifacts};

/// Artifact families with declaration inputs temporarily lent to checked body scopes.
struct SharedInputTables<'a> {
    calls: &'a mut CallArtifacts,
    c_abi: &'a mut CAbiInteropArtifacts,
    rust: &'a mut RustInteropArtifacts,
    traits: &'a mut TraitArtifacts,
}

impl SharedInputTables<'_> {
    /// Transfer the exact shared leaf groups as a move, so installing and restoring a local agree on ownership.
    fn move_into(self, destination: Self) {
        destination.c_abi.enum_values = std::mem::take(&mut self.c_abi.enum_values);
        destination.c_abi.bindings = std::mem::take(&mut self.c_abi.bindings);
        destination.c_abi.verified_bindings = std::mem::take(&mut self.c_abi.verified_bindings);
        destination.calls.compiler_generated_member_identities =
            std::mem::take(&mut self.calls.compiler_generated_member_identities);
        destination.calls.closure_holding_params = std::mem::take(&mut self.calls.closure_holding_params);
        destination.calls.closure_returning_callables = std::mem::take(&mut self.calls.closure_returning_callables);
        destination.calls.error_message_display_types = std::mem::take(&mut self.calls.error_message_display_types);
        destination.rust.storage_types = std::mem::take(&mut self.rust.storage_types);
        destination.rust.owner_parameters = std::mem::take(&mut self.rust.owner_parameters);
        destination.rust.checked_layouts = std::mem::take(&mut self.rust.checked_layouts);
        destination.rust.checked_enums = std::mem::take(&mut self.rust.checked_enums);
        destination.rust.declared_conversions = std::mem::take(&mut self.rust.declared_conversions);
        destination.rust.validated_rusttype_edges = std::mem::take(&mut self.rust.validated_rusttype_edges);
        destination.rust.rusttype_canonical_paths = std::mem::take(&mut self.rust.rusttype_canonical_paths);
        destination.rust.item_public_paths = std::mem::take(&mut self.rust.item_public_paths);
        destination.rust.trait_imports = std::mem::take(&mut self.rust.trait_imports);
        destination.rust.rusttype_forwarded_trait_adoptions =
            std::mem::take(&mut self.rust.rusttype_forwarded_trait_adoptions);
        destination.rust.native_callable_parameters = std::mem::take(&mut self.rust.native_callable_parameters);
        destination.rust.function_param_type_displays = std::mem::take(&mut self.rust.function_param_type_displays);
        destination.rust.type_aliases = std::mem::take(&mut self.rust.type_aliases);
        destination.traits.direct_supertraits = std::mem::take(&mut self.traits.direct_supertraits);
        destination.traits.type_params = std::mem::take(&mut self.traits.type_params);
        destination.traits.method_identities = std::mem::take(&mut self.traits.method_identities);
        destination.traits.default_method_identities = std::mem::take(&mut self.traits.default_method_identities);
        destination.traits.standard_method_identities = std::mem::take(&mut self.traits.standard_method_identities);
        destination.traits.adoption_type_args = std::mem::take(&mut self.traits.adoption_type_args);
        destination.traits.body_ir_adoption_type_args = std::mem::take(&mut self.traits.body_ir_adoption_type_args);
    }
}

/// Move only the expression tables that carry facts used across distinct lexical expressions.
fn swap_expression_inputs(left: &mut super::ExpressionArtifacts, right: &mut super::ExpressionArtifacts) {
    std::mem::swap(&mut left.body_ir_binding_types, &mut right.body_ir_binding_types);
    std::mem::swap(&mut left.body_ir_open_calls, &mut right.body_ir_open_calls);
    std::mem::swap(&mut left.body_ir_open_values, &mut right.body_ir_open_values);
    std::mem::swap(&mut left.body_ir_open_bindings, &mut right.body_ir_open_bindings);
    std::mem::swap(
        &mut left.body_ir_parameter_requirements,
        &mut right.body_ir_parameter_requirements,
    );
    std::mem::swap(
        &mut left.body_ir_empty_collection_requirements,
        &mut right.body_ir_empty_collection_requirements,
    );
}

/// Keep established lexical callable storage available when a candidate invokes a local or uses its read view.
fn swap_callable_inputs(left: &mut CallArtifacts, right: &mut CallArtifacts) {
    std::mem::swap(&mut left.stored_callable_places, &mut right.stored_callable_places);
    std::mem::swap(
        &mut left.stored_callable_result_bindings,
        &mut right.stored_callable_result_bindings,
    );
}

impl BodyLocal {
    /// Detach only body-owned artifact families and pending decisions; declaration, imported metadata and signature
    /// inputs are moved back into the active writer by the scope before any semantic operation runs. The exhaustive
    /// root inventory requires every added artifact to choose local, declaration or final-settlement ownership.
    pub(in crate::typechecker) fn take(checker: &mut TypeChecker) -> Self {
        let TypeCheckInfo {
            body_ir_baseline_inputs: _,
            reused_callable_bodies: _,
            reused_callable_contexts: _,
            reused_callable_scopes: _,
            traits,
            derivations: _,
            expressions,
            references,
            consts: _,
            rust,
            declarations: _,
            registry: _,
            calls,
            protocols,
            c_abi,
            import_bindings: _,
            body_ir_runtime_types: _,
            body_ir_newtypes: _,
            body_ir_iterator_sum_items,
            body_ir_identity_bases: _,
        } = &mut checker.type_info;
        Self {
            owner: Span::default(),
            kind: LocalOwnerKind::Body,
            order: BodyDiagnosticOrder::default(),
            nested: BTreeMap::new(),
            expressions: std::mem::take(expressions),
            references: std::mem::take(references),
            calls: std::mem::take(calls),
            protocols: std::mem::take(protocols),
            rust: std::mem::take(rust),
            rust_record_reads: std::mem::take(checker.native_queries.rust_record_reads.get_mut()),
            traits: std::mem::take(traits),
            c_abi: std::mem::take(c_abi),
            mutation: checker.mutation.take_body_local(),
            dictionary: std::mem::take(&mut checker.pending_uncopyable_dict_lookups),
            iterator_sum_items: std::mem::take(body_ir_iterator_sum_items),
            diagnostic_slots: Vec::new(),
            warning_slots: Vec::new(),
        }
    }

    /// Restore an enclosing writer without merging or changing its local group indices.
    pub(in crate::typechecker) fn install(self, checker: &mut TypeChecker) {
        checker.type_info.expressions = self.expressions;
        checker.type_info.references = self.references;
        checker.type_info.calls = self.calls;
        checker.type_info.protocols = self.protocols;
        checker.type_info.rust = self.rust;
        *checker.native_queries.rust_record_reads.get_mut() = self.rust_record_reads;
        checker.type_info.traits = self.traits;
        checker.type_info.c_abi = self.c_abi;
        checker.mutation.install_body_local(self.mutation);
        checker.pending_uncopyable_dict_lookups = self.dictionary;
        checker.type_info.body_ir_iterator_sum_items = self.iterator_sum_items;
    }

    /// Keep declaration and interprocedural inputs in the active compatibility writer; local checking never
    /// receives an empty replacement for a known signature or declaration-time native facts.
    pub(in crate::typechecker) fn install_shared_inputs(&mut self, checker: &mut TypeChecker) {
        let source = self.shared_input_tables();
        let target = &mut checker.type_info;
        source.move_into(SharedInputTables {
            calls: &mut target.calls,
            c_abi: &mut target.c_abi,
            rust: &mut target.rust,
            traits: &mut target.traits,
        });
    }

    /// Return shared inputs, including newly observed requirements, to their original authority before joining locals.
    pub(in crate::typechecker) fn restore_shared_inputs(&mut self, enclosing: &mut Self) {
        self.shared_input_tables().move_into(enclosing.shared_input_tables());
    }

    /// Keep each generated member this body reads in its own record. The shared table it was checked against went
    /// back to the enclosing writer, and a restored body must still prove that the member is its nominal's own.
    pub(super) fn retain_generated_member_reads(&mut self, enclosing: &Self) {
        let generated = &enclosing.calls.compiler_generated_member_identities;
        for member in self.references.resolved_identities.values() {
            if let Some(owner) = generated.get(member) {
                self.calls
                    .compiler_generated_member_identities
                    .insert(member.clone(), owner.clone());
            }
        }
    }

    /// Borrow the active body's artifact owners for the shared input transfer.
    fn shared_input_tables(&mut self) -> SharedInputTables<'_> {
        SharedInputTables {
            calls: &mut self.calls,
            c_abi: &mut self.c_abi,
            rust: &mut self.rust,
            traits: &mut self.traits,
        }
    }

    /// Let candidate arguments read the caller's exact bindings and groups while keeping new expression facts local.
    pub(in crate::typechecker) fn swap_candidate_expression_inputs(&mut self, checker: &mut TypeChecker) {
        swap_expression_inputs(&mut self.expressions, &mut checker.type_info.expressions);
        swap_callable_inputs(&mut self.calls, &mut checker.type_info.calls);
    }

    /// Return the caller's lexical input tables from the candidate output to its enclosing writer.
    pub(in crate::typechecker) fn swap_expression_inputs(&mut self, enclosing: &mut Self) {
        swap_expression_inputs(&mut self.expressions, &mut enclosing.expressions);
        swap_callable_inputs(&mut self.calls, &mut enclosing.calls);
    }

    /// Lend the already checked reads of a native binding that this candidate can refine.
    pub(in crate::typechecker) fn binding_reads<'a>(
        &'a self,
        identity: &'a incan_semantics_core::CanonicalSymbolId,
    ) -> impl Iterator<Item = (Span, bool, bool)> + 'a {
        self.references
            .resolved_identities
            .iter()
            .filter_map(move |(span, recorded)| {
                (recorded == identity).then(|| {
                    (
                        *span,
                        self.expressions.expr_types.contains_key(span),
                        self.expressions.body_ir_expr_types.contains_key(span),
                    )
                })
            })
    }

    /// Append a candidate's checked output through the ordinary body writer and preserve its native observations.
    pub(in crate::typechecker) fn append_candidate(mut self, checker: &mut TypeChecker) {
        checker
            .native_queries
            .rust_record_reads
            .get_mut()
            .extend(std::mem::take(&mut self.rust_record_reads));
        self.append(checker);
    }

    /// The enclosing mutable-parameter frame is a live input to an argument expression.
    pub(in crate::typechecker) fn lend_candidate_mutation(&mut self, checker: &mut TypeChecker) {
        self.mutation.lend_candidate_inputs(&mut checker.mutation);
    }

    /// Restore the enclosing mutable-parameter inputs before retaining the candidate's output.
    pub(in crate::typechecker) fn restore_candidate_mutation(&mut self, enclosing: &mut Self) {
        self.mutation.return_candidate_inputs(&mut enclosing.mutation);
    }

    /// Append one checked body's facts exactly once. Relocate only the local open-value indices; every map value and
    /// deferred decision otherwise reaches the original settlement owners unchanged. Diagnostics are not facts here:
    /// they already occupy their traversal positions in the writer and are published by settlement.
    pub(super) fn append(self, checker: &mut TypeChecker) {
        checker
            .type_info
            .declarations
            .nested_declaration_identities
            .extend(self.nested);
        append_local_expressions(&mut checker.type_info.expressions, self.expressions);
        append_references(&mut checker.type_info.references, self.references);
        append_calls(&mut checker.type_info.calls, self.calls);
        append_protocols(&mut checker.type_info.protocols, self.protocols);
        append_rust(&mut checker.type_info.rust, self.rust);
        append_traits(&mut checker.type_info.traits, self.traits);
        checker.mutation.append_body_local(self.mutation);
        checker.pending_uncopyable_dict_lookups.extend(self.dictionary);
        checker
            .type_info
            .body_ir_iterator_sum_items
            .extend(self.iterator_sum_items);
        append_c_abi(&mut checker.type_info.c_abi, self.c_abi);
    }
}

impl BodyLocal {
    /// Finalize one complete lexical owner using only its recorded uses, destinations and final callee effects.
    /// The temporary writer exposes the existing unifier, not a second inference implementation or a local check.
    /// The owner's diagnostics are captured as anchored values, and the writer publishes their renderings. A
    /// diagnostic that cannot be stored or published returns the compiler's own [`DiagnosticValueFault`].
    pub(in crate::typechecker) fn finalize(
        mut self,
        checker: &mut TypeChecker,
        effects: &super::mutation::MutationEffects,
        positions: &mut DiagnosticPositions<'_>,
    ) -> Result<CheckedBodyView, DiagnosticValueFault> {
        // ---- Complete lexical destinations ----
        let owner = self.owner;
        let kind = self.kind;
        let order = self.order;
        let nested = std::mem::take(&mut self.nested);
        let diagnostic_slots = std::mem::take(&mut self.diagnostic_slots);
        let warning_slots = std::mem::take(&mut self.warning_slots);
        let mut enclosing = Self::take(checker);
        self.install(checker);
        enclosing.install_shared_inputs(checker);
        let start = checker.errors.len();
        checker.settle_body_open_values();
        let open = checker.errors.split_off(start);
        let mut local = Self::take(checker);
        local.restore_shared_inputs(&mut enclosing);
        local.retain_generated_member_reads(&enclosing);
        enclosing.install(checker);
        local.owner = owner;
        local.kind = kind;
        local.order = order;
        local.nested = nested;

        // ---- Stored local diagnostics, published from their values ----
        let diagnostics = diagnostic_slots
            .into_iter()
            .map(|slot| publish_stored(&mut checker.errors[slot], positions))
            .collect::<Result<_, _>>()?;
        let warnings = warning_slots
            .into_iter()
            .map(|slot| publish_stored(&mut checker.warnings[slot], positions))
            .collect::<Result<_, _>>()?;
        let open = open
            .into_iter()
            .map(|error| positions.store(error))
            .collect::<Result<_, _>>()?;

        // ---- Recorded caller and dictionary decisions ----
        let mut mutation = Vec::new();
        local.mutation.finalize_arguments(effects, &mut mutation);
        let mutation = store_decisions(mutation, positions)?;
        let dictionary = local
            .dictionary
            .iter()
            .filter(|(_, span, _)| !local.expressions.read_only_dict_lookups.contains(span))
            .map(|(order, span, value)| {
                let refusal = crate::diagnostics::errors::kept_dict_lookup_value_cannot_be_copied(value, *span);
                Ok((*order, positions.store(refusal)?))
            })
            .collect::<Result<_, DiagnosticValueFault>>()?;
        if local.kind == LocalOwnerKind::Declaration {
            checker.check_work.declaration_finalizations += 1;
        } else {
            checker.check_work.body_finalizations += 1;
        }
        Ok(CheckedBodyView {
            effect_reads: local.mutation.effect_reads(effects),
            local: Arc::new(local),
            diagnostics,
            warnings,
            mutation,
            dictionary,
            open,
        })
    }
}

/// Capture one writer entry as its stored value and replace the entry with that value's rendering, so the published
/// diagnostic is the stored one bound to the current revision. A value that cannot be stored or published returns
/// its [`DiagnosticValueFault`] and leaves the entry unchanged.
pub(super) fn publish_stored(
    slot: &mut CompileError,
    positions: &mut DiagnosticPositions<'_>,
) -> Result<AnchoredDiagnostic, DiagnosticValueFault> {
    let value = positions.store(slot.clone())?;
    *slot = positions.publish(&value)?;
    Ok(value)
}

/// Store ordered deferred decisions as anchored values, keeping their traversal ordinals. The first decision that
/// cannot be stored returns its [`DiagnosticValueFault`].
pub(super) fn store_decisions(
    decisions: Vec<(usize, CompileError)>,
    positions: &mut DiagnosticPositions<'_>,
) -> Result<Vec<(usize, AnchoredDiagnostic)>, DiagnosticValueFault> {
    decisions
        .into_iter()
        .map(|(order, error)| Ok((order, positions.store(error)?)))
        .collect()
}

impl BodyCheckInput {
    /// Read the recorded local effect contribution without running checking or finalization.
    pub(super) fn local(&self) -> &BodyLocal {
        match self {
            Self::Local(local) => local,
            Self::Reuse { checked, .. } => &checked.local,
        }
    }

    /// Reuse an equal completed value or re-finalize only the callee projections this caller subscribed to. A
    /// diagnostic that cannot be stored or published returns the compiler's own [`DiagnosticValueFault`].
    pub(super) fn finalize(
        self,
        checker: &mut TypeChecker,
        effects: &super::mutation::MutationEffects,
        positions: &mut DiagnosticPositions<'_>,
    ) -> Result<Arc<CheckedBodyView>, DiagnosticValueFault> {
        match self {
            Self::Local(local) => Ok(Arc::new(local.finalize(checker, effects, positions)?)),
            Self::Reuse { checked, .. } => {
                let reads = checked.local.mutation.effect_reads(effects);
                if reads == checked.effect_reads {
                    if checked.local.kind == LocalOwnerKind::Declaration {
                        checker.check_work.declaration_view_reuses += 1;
                    } else {
                        checker.check_work.body_view_reuses += 1;
                    }
                    return Ok(checked);
                }
                let mut mutation = Vec::new();
                checked.local.mutation.finalize_arguments(effects, &mut mutation);
                if checked.local.kind == LocalOwnerKind::Declaration {
                    checker.check_work.declaration_finalizations += 1;
                } else {
                    checker.check_work.body_finalizations += 1;
                }
                Ok(Arc::new(CheckedBodyView {
                    local: Arc::clone(&checked.local),
                    effect_reads: reads,
                    diagnostics: checked.diagnostics.clone(),
                    warnings: checked.warnings.clone(),
                    mutation: store_decisions(mutation, positions)?,
                    dictionary: checked.dictionary.clone(),
                    open: checked.open.clone(),
                }))
            }
        }
    }
}

impl BodyCheckInput {
    /// Read the current traversal binding without changing the reusable checked value.
    pub(super) fn order(&self) -> BodyDiagnosticOrder {
        match self {
            Self::Local(local) => local.order,
            Self::Reuse { order, .. } => *order,
        }
    }
}
