//! The program check pipeline from declaration collection to the finished result.

use std::collections::{HashMap, HashSet};

use super::{
    CheckWork, CompileError, Declaration, ErrorKind, Program, Span, Spanned, SurfaceContext, TypeCheckInfo,
    TypeChecker, VisibilityPoint, declaration_name, is_public_decl, native_newtype_facts,
};

impl TypeChecker {
    /// Make the current module's written bindings available before native imports are settled. Signature
    /// inference and body checking run in the ordinary program pipeline once both languages have declared
    /// their items.
    pub fn collect_written_declarations(&mut self, program: &Program) {
        self.collect_declarations_for_check(&program.declarations);
        self.resolve_forward_type_references(&program.declarations);
        self.record_source_declaration_identities(program);
    }

    /// Collect concrete declarations before resolving projections in dependency order. Forward class parents
    /// are collected before the class that needs their layout.
    pub(super) fn collect_declarations_for_check(&mut self, declarations: &[Spanned<Declaration>]) {
        let mut classes = None;
        let mut collected_forward = HashSet::new();
        for decl in declarations {
            if matches!(decl.node, Declaration::Alias(_) | Declaration::Partial(_))
                || collected_forward.contains(&decl.span)
            {
                continue;
            }
            if let Declaration::Class(class) = &decl.node
                && let Some(parent) = class.extends.as_deref()
                && self.lookup_type_info(parent).is_none()
            {
                let classes = classes.get_or_insert_with(|| {
                    declarations
                        .iter()
                        .filter_map(|decl| match &decl.node {
                            Declaration::Class(class) => Some((class.name.as_str(), decl)),
                            _ => None,
                        })
                        .collect()
                });
                self.collect_forward_class_parents(decl, parent, classes, &mut collected_forward);
            }
            self.collect_declaration(decl);
        }

        self.collect_projection_declarations(declarations);
    }

    /// Collect unvisited local bases from oldest to nearest before collecting their derived class. A cycle provides
    /// no usable layout here and remains subject to ordinary declaration checking.
    fn collect_forward_class_parents<'source>(
        &mut self,
        child: &Spanned<Declaration>,
        mut parent: &'source str,
        classes: &HashMap<&str, &'source Spanned<Declaration>>,
        collected: &mut HashSet<Span>,
    ) {
        let mut chain = Vec::new();
        let mut seen = HashSet::from([child.span]);
        while let Some(decl) = classes.get(parent) {
            if !seen.insert(decl.span) {
                return;
            }
            if self.lookup_type_info(parent).is_some() {
                break;
            }
            chain.push(*decl);
            let Declaration::Class(class) = &decl.node else { break };
            let Some(base) = class.extends.as_deref() else { break };
            parent = base;
        }
        for decl in chain.into_iter().rev() {
            self.collect_declaration(decl);
            collected.insert(decl.span);
        }
    }

    /// Return whether the program last checked declares `name` itself and marks that declaration `pub`.
    pub fn declares_public(&self, name: &str) -> bool {
        self.current_module_public_declarations.contains(name)
    }

    /// Check a parsed program and publish its verified lowering inputs.
    ///
    /// Collect declarations and prepare their checked signatures, then check bodies against those declarations.
    /// Settle cross-body obligations and diagnostics before publishing nominal and native storage facts. A successful
    /// check completes the owner graph frames, then settles stored callable contracts at this entry point.
    ///
    /// ## Parameters
    ///
    /// - `program`: the parsed AST to validate.
    ///
    /// ## Returns
    ///
    /// - `Ok(())` if type checking succeeds.
    /// - `Err(Vec<CompileError>)` containing all accumulated errors.
    ///
    /// ## Notes
    ///
    /// For multi-module projects, call [`import_module`](Self::import_module) first to populate dependency symbols,
    /// or use [`check_with_imports`](Self::check_with_imports) to import dependencies first.
    pub fn check_program(&mut self, program: &Program) -> Result<(), Vec<CompileError>> {
        let preserve_dependency_semantics = std::mem::take(&mut self.dependency_semantics_pending);
        let result = self.check_program_internal(program, preserve_dependency_semantics);
        self.clear_nominal_identity_cache();
        result?;
        let (_, diagnostics) =
            super::StoredCallableContracts::settle([(self.type_info.stored_callable_evidence(), true)]);
        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(diagnostics.into_iter().map(|(_, error)| error).collect())
        }
    }

    /// Return the actual entries performed by the most recent program activation. The observation does not retain
    /// checker facts and never decides cache reuse, checking scope or publication readiness.
    pub fn check_work(&self) -> CheckWork {
        self.check_work
    }

    /// Check one program while retaining semantic-only type metadata collected from its dependency imports.
    pub(super) fn check_program_with_dependency_semantics(
        &mut self,
        program: &Program,
    ) -> Result<(), Vec<CompileError>> {
        self.dependency_semantics_pending = false;
        let result = self.check_program_internal(program, true);
        self.clear_nominal_identity_cache();
        result
    }

    /// Check one program in declaration, body and publication order, preserving dependency-only semantic caches
    /// only when the caller has collected them for this program. Accumulated fatal diagnostics prevent nominal
    /// snapshot publication.
    pub(super) fn check_program_internal(
        &mut self,
        program: &Program,
        preserve_dependency_semantics: bool,
    ) -> Result<(), Vec<CompileError>> {
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::reset_program_check",
            )
            .entered();
            self.reset_program_check(program, preserve_dependency_semantics);
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::collect_program_declarations",
                declarations = program.declarations.len(),
            )
            .entered();
            self.collect_program_check_declarations(program);
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::record_program_header_facts",
            )
            .entered();
            self.record_program_header_facts();
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::record_source_declaration_identities",
            )
            .entered();
            self.record_source_declaration_identities(program);
            self.check_declaration_rename_facts(program);
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::record_type_param_declaration_spans",
            )
            .entered();
            self.record_type_param_declaration_spans(program);
        }
        self.visibility_point = VisibilityPoint::Collected;
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::prepare_program_body_facts",
            )
            .entered();
            self.prepare_program_body_facts();
        }
        if let Some(reuse) = self.callable_body_reuse.take() {
            reuse.install(program, self);
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::check_program_declaration_bodies",
                declarations = program.declarations.len(),
            )
            .entered();
            self.check_program_declaration_bodies(program);
        }
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::record_program_lowering_facts",
            )
            .entered();
            self.record_program_lowering_facts(program);
        }
        self.type_info.declarations.invalid_exit_status =
            super::program_entry_literals::capture(program, &self.type_info);
        let result = {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::finish_program_check",
            )
            .entered();
            self.finish_program_check(program)
        };
        self.visibility_point = VisibilityPoint::Finished;
        if result.is_ok() {
            self.finish_graph_body_frames(program);
        }
        result
    }

    /// Clear per-program observations before collecting declarations. Dependency semantic inventories survive only
    /// for an explicitly prepared imported program; symbol registration and alias validation keep their prior order.
    pub(super) fn reset_program_check(&mut self, program: &Program, preserve_dependency_semantics: bool) {
        #[cfg(test)]
        self.body_local_observations.clear();
        #[cfg(test)]
        self.body_enclosing_observations.clear();
        self.check_work = CheckWork::default();
        self.type_info.protocols.static_reader_flows.clear();
        self.body_checks.clear();
        self.record_positions.pending.clear();
        self.record_positions.types.clear();
        self.record_positions.source.clear();
        self.record_positions.module_members.clear();
        self.checked_bodies.clear();
        self.checked_declarations.clear();
        self.produced_declaration_records.clear();
        self.declaration_record_refusals.clear();
        self.selected_declaration_records.clear();
        self.produced_local_records.clear();
        self.callable_scope_layouts.clear();
        self.callable_source_positions.take();
        self.local_record_refusals.clear();
        self.selected_local_records.clear();
        self.selected_final_records.clear();
        self.pending_graph_frames.clear();
        self.completed_graph_body_digests.clear();
        self.produced_final_records.clear();
        self.final_record_refusals.clear();
        self.callable_declaration_reuse.clear();
        self.callable_final_record_reuse.clear();
        self.body_check_traces.clear();
        self.refused_ownership_authorities.clear();
        self.diagnostic_owner_ranges.clear();
        self.body_open_diagnostics.clear();
        self.open_match_values.clear();
        self.uninhabited_option_observations.clear();
        self.visibility_point = VisibilityPoint::Collecting;
        self.checking_nominal_scope.get_mut().take();
        self.validate_source_type_names = false;
        self.unknown_source_type_names_emitted.clear();
        self.checked_declaration_type_param_bounds.clear();
        self.callable_signature_bounds.clear();
        self.source_type_declaration_names = Self::collect_source_type_declaration_names(&program.declarations);
        self.source_type_alias_names = Self::collect_source_type_alias_names(&program.declarations);
        self.const_decls.clear();
        self.frozen_spelled_consts.clear();
        self.local_static_declarations.clear();
        self.local_function_decls.clear();
        self.receiver_plan_inputs = Default::default();
        self.current_module_function_symbols.clear();
        self.rejected_member_bindings.clear();
        self.warned_public_c_abi_raw_call_owners.clear();
        self.const_eval_state.clear();
        self.const_eval_cache.clear();
        self.type_info = TypeCheckInfo::default();
        *self.view_type_cache.get_mut() = Default::default();
        *self.rust_public_path_inventory.get_mut() = Default::default();
        if preserve_dependency_semantics {
            self.type_info
                .declarations
                .ownership_contracts
                .clone_from(&self.dependency_input_contracts);
            self.type_info
                .consts
                .dependency_const_witnesses
                .clone_from(&self.dependency_const_witnesses);
        } else {
            self.constructor_defaults.clear();
            self.private_storage.clear_dependencies();
            self.dependency_input_contracts.clear();
        }
        self.type_info.declarations.record_package_identity = self.record_package_identity.clone();
        self.type_info.declarations.record_identity_absence = self.record_identity_absence;
        self.warnings.clear();
        self.errors.clear();
        self.pending_uncopyable_dict_lookups.clear();
        self.mutable_bindings.clear();
        self.static_alias_bindings.clear();
        self.read_only_binding_spans.clear();
        self.closure_bindings.clear();
        self.closure_depth = 0;
        self.scoped_c_string_view_receivers.clear();
        self.unbound_scoped_c_string_views.clear();
        self.scoped_c_string_view_bindings.clear();
        self.testing_marker_import_bindings.clear();
        self.surface_function_import_bindings.clear();
        self.surface_type_import_bindings.clear();
        self.module_declared_type_names = Self::collect_module_declared_type_names(program);
        self.testing_fixture_names.clear();
        self.testing_marker_semantics = None;
        self.testing_marker_module = None;
        self.local_rust_derive_paths.clear();
        self.local_derive_facts.clear();
        self.hash_key_inference.local_requirements.clear();
        self.hash_key_inference.function_bounds.clear();
        self.source_import_targets.clear();
        self.surface_context = SurfaceContext::from_program(program);
        self.supertrait_closure.clear();
        self.source_iterator_initializers.clear();
        self.enter_nominal_declaring_module(program);
        if !preserve_dependency_semantics {
            self.clear_nominal_declaring_modules();
            self.hash_key_inference.type_params.clear();
            self.transitive_pub_types.clear();
            self.public_library_type_identities.clear();
            self.transitive_pub_traits.clear();
            self.cached_pub_libraries.clear();
            self.registered_libraries.forget();
            self.foreign_pub_type_remappings.clear();
            self.pub_library_declaration_scopes.clear();
        }
    }

    /// Validate alias and reserved declaration spellings, then retain public names before signature collection.
    pub(super) fn prepare_program_declaration_names(&mut self, program: &Program) {
        self.validate_alias_declarations(program);
        self.report_source_name_diagnostics(program);
        self.current_module_public_declarations = program
            .declarations
            .iter()
            .filter(|decl| is_public_decl(decl))
            .filter_map(declaration_name)
            .map(str::to_string)
            .collect();
    }

    /// Collect signatures and settle inherited trait requirements before checking any body or call. Dependency
    /// supertraits resolve first, and callable capture planning uses the complete current declaration inventory.
    pub(super) fn collect_program_check_declarations(&mut self, program: &Program) {
        self.prepare_program_declaration_names(program);
        // `check_with_imports` / `import_module` can queue supertrait bounds while collecting dependency ASTs.
        // Resolve those queued bounds into trait symbols before we collect and resolve the current program.
        if !self.pending_trait_supertraits.is_empty() {
            self.resolve_pending_trait_supertraits();
        }

        // First pass: collect concrete declarations, then aliases and partials after their possible targets are
        // available. Signatures that named a type declared further down the module now resolve to it (#1780).
        self.collect_written_declarations(program);
        self.record_local_nominal_type_param_bounds(&program.declarations);
        // Every declaration is collected, so the signatures' hashed type parameters can be inferred before any body
        // or call is checked (#1758).
        self.infer_hash_key_type_params(&program.declarations, true);

        self.resolve_pending_trait_supertraits();
        self.finalize_supertrait_graph();
        self.merge_supertrait_requires_into_traits();
        self.settle_method_scopes(&program.declarations);
        self.settle_stored_borrows(&program.declarations);
        self.settle_newtype_derives(&program.declarations);
        self.collect_testing_fixture_names(program);
        // Every signature is collected, so the function-typed parameters and returns that hold capturing closures
        // can be decided before any call or body is checked (#1561).
        self.plan_closure_holding_callables(program);
        self.collect_function_ownership_headers(program);
    }

    /// Publish declaration-owned identity, import and alias bindings once collection has settled them. Body checking
    /// may add lexical identities, but it does not own or republish the module's header binding inventory.
    pub(super) fn record_program_header_facts(&mut self) {
        self.export_module_declaration_bindings();
        self.export_checked_import_bindings();
        self.export_type_alias_targets();
    }

    /// Retain private declaration-time native and nominal facts for body checking, reusing only matching mutation
    /// revisions. Finalization publishes the current inventory only after accumulated fatal diagnostics are absent.
    pub(super) fn prepare_program_body_facts(&mut self) {
        // Direct-route call and pattern facts need the already collected native owners and their public paths while
        // checking arguments and results. Keep this snapshot private; ordinary nominal tables retain their final
        // successful-check timing.
        self.type_info.declarations.body_ir_native_type_identities = self.checked_native_nominal_type_identities();
        self.type_info.rust.item_public_paths = self.checked_rust_item_public_paths();
        // Internal carrier identities must survive per-module fact resets before Result payloads are checked. Source
        // alias entries still publish only after successful checking.
        let nominal_scope = self.checked_nominal_type_identities();
        self.type_info.declarations.named_type_identities = nominal_scope
            .iter()
            .filter(|(name, identity)| {
                incan_semantics_core::body_ir::nominal_carrier_key(identity).as_deref() == Some(name.as_str())
            })
            .map(|(name, identity)| (name.clone(), identity.clone()))
            .collect();
        self.index_record_type_keys();
    }

    /// Check constants before other declarations, then settle argument ownership and deferred dictionary refusals.
    /// Source-name validation is active across both passes and remains active until native declarations are checked.
    /// A settled diagnostic that cannot be stored or published fails the check with an internal compiler error.
    pub(super) fn check_program_declaration_bodies(&mut self, program: &Program) {
        let mut positions =
            super::diagnostic_values::DiagnosticPositions::new(program, self.symbols.declaration_origin());
        // Second pass: check consts first so their resolved types are available to later checks.
        self.validate_source_type_names = true;
        self.borrow_spellings_examined.clear();
        for decl in &program.declarations {
            if matches!(decl.node, Declaration::Const(_)) {
                self.check_environment_declaration(decl);
            }
        }
        for decl in &program.declarations {
            if !matches!(decl.node, Declaration::Const(_)) {
                if self.has_declaration_record(decl.span) {
                    let Declaration::Function(function) = &decl.node else {
                        self.check_environment_declaration(decl);
                        continue;
                    };
                    self.visibility_point = VisibilityPoint::BeforeDeclaration(decl.span);
                    self.check_reused_function(&mut positions, function, decl.span);
                    self.visibility_point = VisibilityPoint::AfterDeclaration(decl.span);
                } else {
                    self.check_environment_record_declaration(&mut positions, decl);
                }
            }
        }
        #[cfg(test)]
        let settled = if self.legacy_body_checking {
            self.legacy_resolve_mut_arguments();
            self.refuse_copying_dict_lookups_of_uncopyable_values();
            Ok(super::ownership_contracts::flow::MutationEffects::default())
        } else {
            self.settle_body_checks(&mut positions)
        };
        #[cfg(not(test))]
        let settled = self.settle_body_checks(&mut positions);
        // A diagnostic that cannot be stored or published is the compiler's own inconsistency, never the program's,
        // so it fails the check as an internal compiler error instead of a source diagnostic.
        if let Err(fault) = settled {
            self.errors.push(
                CompileError::new(format!("internal compiler error: {fault}"), Span::default())
                    .with_note("this is a defect in the compiler, not an error in the program"),
            );
        } else if let Ok(effects) = settled {
            self.validate_static_readers(program, &effects);
        }
    }

    /// Keep a retained scalar body only at its original physical lexical scope. Earlier unsupported bodies may
    /// introduce different scopes after an edit; that invalidates this product rather than renumbering identities.
    pub(in crate::typechecker) fn callable_body_matches_current_scope(&mut self, span: Span) -> bool {
        let Some(scope) = self.type_info.reused_callable_scopes.get(&span) else {
            return false;
        };
        if scope.is_none_or(|scope| scope == self.symbols.next_scope_index()) {
            return self.type_info.reused_callable_bodies.contains_key(&span);
        }
        self.discard_callable_body(span);
        false
    }

    /// Drop a refused scalar replay before checking the current body under the validated declaration.
    pub(in crate::typechecker) fn discard_callable_body(&mut self, span: Span) {
        self.callable_final_record_reuse.remove(&span);
        self.selected_local_records.remove(&span);
        self.type_info.reused_callable_scopes.remove(&span);
        if let Some(body) = self.type_info.reused_callable_bodies.remove(&span) {
            self.type_info
                .reused_callable_contexts
                .retain(|(_, owner, _)| Some(owner) != body.body.canonical.as_ref());
        }
    }

    /// Retain layout and trait facts after body checking without publishing a nominal snapshot yet. Native module
    /// validation precedes inferred-bound and nested-identity export; module header bindings have already been
    /// published.
    pub(super) fn record_program_lowering_facts(&mut self, program: &Program) {
        self.type_info
            .c_abi
            .resolve_checked_facades(self.current_module_path.as_deref());
        self.record_trait_metadata_for_lowering();
        self.record_standard_registry_types();
        self.record_trait_adoption_arguments_for_lowering(program);
        self.record_body_ir_bare_adoption_arguments(program);
        self.record_model_field_visibilities_for_lowering(program);
        self.record_class_layouts_for_lowering(program);
        self.record_body_ir_class_inheritance(program);
        self.record_method_decorator_receiver_slots(program);

        self.validate_source_type_names = false;
        // The module is checked; its inferred hashed type parameters now join its exported signatures (#1758).
        self.export_inferred_hash_key_bounds();

        self.export_nested_declaration_identities();
        self.record_binding_collision_diagnostics();
    }

    /// Resolve final destination and artifact demands, retain warnings, and publish only after fatal diagnostics are
    /// absent. Publication's own demands are validated again before the checked result is accepted.
    pub(super) fn finish_program_check(&mut self, program: &Program) -> Result<(), Vec<CompileError>> {
        self.validate_static_dependencies(program);
        if self.loaves.keys().next().is_some() {
            for (name, identity) in self.public_library_type_identities.iter() {
                if identity.selected_provider.is_none()
                    && matches!(
                        identity.canonical.as_ref().map(|identity| &identity.origin),
                        Some(incan_semantics_core::SymbolOrigin::Package { .. })
                    )
                {
                    self.errors.push(CompileError::type_error(
                        format!(
                            "compiled nominal `{}` has no unique admitted declaring artifact",
                            self.diagnostic_nominal_name(name)
                        ),
                        Span::default(),
                    ));
                }
            }
        }
        self.settle_open_value_destinations();
        self.errors.append(&mut self.body_open_diagnostics);
        if let Err(error) = self.loaves.validate_demands() {
            self.errors
                .push(CompileError::type_error(error.to_string(), Span::default()));
        }
        self.refuse_untyped_values();
        self.finish_async_call_uses(0);
        self.note_shadowed_adoption_refusals();
        // Split fatal errors from non-fatal diagnostics.
        let all = std::mem::take(&mut self.errors);
        let (fatal, non_fatal): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|e| !matches!(e.kind, ErrorKind::Warning | ErrorKind::Lint));
        self.warnings.extend(non_fatal);

        if fatal.is_empty() {
            self.publish_checked_nominal_scope();
            self.publish_rust_storage_types(program);
            self.type_info.body_ir_newtypes = native_newtype_facts::project(program, &self.type_info);
            self.checking_nominal_scope.get_mut().take();
            if let Err(error) = self.loaves.validate_demands() {
                return Err(vec![CompileError::type_error(error.to_string(), Span::default())]);
            }
            Ok(())
        } else {
            self.checking_nominal_scope.get_mut().take();
            Err(fatal)
        }
    }

    /// Publish the checked module-scope nominal and native identity tables Body IR reads, once the module is checked.
    pub(super) fn publish_checked_nominal_scope(&mut self) {
        self.type_info.declarations.named_type_identities = self.take_checked_nominal_type_identities();
        self.type_info.publish_adopted_defaults();
        self.type_info.declarations.body_ir_native_type_identities = self.checked_native_nominal_type_identities();
        self.type_info.body_ir_runtime_types = self.checked_body_ir_runtime_types();
        self.type_info.rust.item_public_paths = self.checked_rust_item_public_paths();
        self.type_info.rust.owner_parameters = self.checked_rust_owner_parameters();
        self.index_record_type_keys();
    }
}
