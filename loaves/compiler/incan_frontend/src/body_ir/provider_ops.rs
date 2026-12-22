//! Lowering an admitted provider-service call into a checked [`bir::ProviderOperationPlan`] (#1213).
//!
//! Body IR does not decide what a provider operation *is*. It is told, by canonical identity, through a private
//! [`ProviderOperationCatalog`] projected from the compilation's Loaves. That direction is the point of this
//! module rather than an implementation convenience: a lowering pass that recognized provider operations by module
//! name, callee spelling, or native symbol name would be a second source-resolution mechanism competing with the one
//! that already resolved the call, and it would make ordinary package-defined providers impossible to express.
//!
//! What lowering does own is admission. An operation reaches [`bir::Callee::ProviderOperation`] only when its
//! provider is active in this compilation, its required capability identity really names a capability declaration,
//! and every declared input is present for evaluation at the call site. Anything else refuses at the original source
//! span through the ordinary [`bir::StatementKind::Unsupported`] node, so an operation that cannot be executed produces
//! no plan — and therefore nothing that could emit an execution receipt.
//!
//! Authority is deliberately absent here. Importing a provider module is ordinary source resolution and grants
//! nothing; the authority question is asked only when an admitted operation is invoked, and asking it is the
//! executing consumer's job through [`bir::ProviderOperationPlan::authority_request`] (#1156). This module produces
//! the plan that makes that question answerable without re-reading source.

use std::collections::{BTreeMap, BTreeSet};

use super::args::{DeclaredSlot, DirectCallDeclaration, fixed_elements, plan_declared_args};
use super::refusals::unsupported_provider_operation;
use super::{AbiV0RuntimeRequirement, BodyBuilder, CanonicalSymbolId, ast, bir, hir_span};
use crate::loaf_index::LoafIndex;
use crate::typechecker::TypeCheckInfo;
use incan_semantics_core::SymbolOrigin;

/// One checked provider operation the compiler will admit for execution, keyed elsewhere by canonical identity.
///
/// Every field is metadata this stage *consumes*. The provider and its activation come from the checked provider
/// catalog, and `required_capability` is an RFC 104 `capability` declaration's own canonical identity — not a grant
/// spelling and not a provider-local authority model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProviderOperationRecord {
    /// The checked provider owning the operation, and whether this compilation can execute against it.
    pub provider: bir::ProviderActivation,
    /// Canonical identity of the capability an invocation's authority must be decided against.
    pub required_capability: CanonicalSymbolId,
    /// Runtime requirements executing the operation imposes.
    pub runtime_requirements: Vec<AbiV0RuntimeRequirement>,
}

/// Why the Loaves of a compilation do not publish a consistent provider operation catalog.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderCatalogError {
    /// An operation descriptor has no module declaration identity.
    #[error("Loaf `{provider}` publishes an operation without a module declaration identity")]
    MissingModule {
        /// The stable key of the publishing Loaf.
        provider: String,
    },
    /// An operation descriptor names declaration kinds a provider operation cannot have.
    #[error("Loaf `{provider}` publishes an operation descriptor with unsupported declaration kinds")]
    UnsupportedKinds {
        /// The stable key of the publishing Loaf.
        provider: String,
    },
    /// Two descriptors publish the same canonical operation identity.
    #[error("duplicate provider operation identity `{operation}`")]
    DuplicateOperation {
        /// The declaration name of the repeated operation.
        operation: String,
    },
}

impl From<ProviderCatalogError> for String {
    /// Render a catalog refusal as the message a String-reporting driver stage carries.
    fn from(error: ProviderCatalogError) -> Self {
        error.to_string()
    }
}

/// The provider operations this compilation knows about, keyed by the operation's canonical identity.
///
/// Keying on [`CanonicalSymbolId`] is what keeps the lookup free of source spellings: a local call, an import, and
/// an alias of one operation all present the same key, and no provider name, module spelling, or native symbol name
/// participates. An empty catalog is the ordinary case — a compilation with no provider operations lowers exactly
/// as it did before, because no call can match an entry that does not exist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderOperationCatalog {
    operations: BTreeMap<CanonicalSymbolId, ProviderOperationRecord>,
    scope_dimensions: BTreeMap<CanonicalSymbolId, BTreeSet<String>>,
}

impl ProviderOperationCatalog {
    /// Build an empty catalog, which admits no call as a provider operation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the lowering catalog from the operations the compilation's Loaves publish.
    ///
    /// Loaf manifests are the only producer of these entries, and every indexed Loaf is active: the index holds only
    /// the Loaves this compilation links.
    pub fn from_loaves(loaves: &LoafIndex) -> Result<Self, ProviderCatalogError> {
        let mut catalog = Self::new();
        for entry in loaves.provider_operation_entries() {
            let provider_key = entry.artifact.identity.stable_key();
            for descriptor in &entry.artifact.manifest.contract_metadata.provider.operation_descriptors {
                let module_path = match &descriptor.operation.origin {
                    SymbolOrigin::Package { library, module_path } if library == &entry.artifact.manifest.name => {
                        module_path
                    }
                    SymbolOrigin::Module(module_path) => module_path,
                    _ => return Err(ProviderCatalogError::MissingModule { provider: provider_key }),
                };
                if !descriptor.has_expected_kinds() {
                    return Err(ProviderCatalogError::UnsupportedKinds { provider: provider_key });
                }
                catalog.retain_imported_scope(loaves, &descriptor.required_capability);
                catalog.try_insert(
                    descriptor.operation.clone(),
                    ProviderOperationRecord {
                        provider: bir::ProviderActivation {
                            provider_key: provider_key.clone(),
                            module_path: module_path.to_vec(),
                            state: bir::ProviderActivationState::Active,
                        },
                        required_capability: descriptor.required_capability.clone(),
                        runtime_requirements: descriptor.runtime_requirements.clone(),
                    },
                )?;
            }
        }
        Ok(catalog)
    }

    /// Include checked source declarations in the same catalog used for imported operations.
    pub fn add_source_operations(
        &mut self,
        checked: &TypeCheckInfo,
        loaves: &LoafIndex,
    ) -> Result<(), ProviderCatalogError> {
        for checked in checked.declarations.capabilities.values() {
            self.scope_dimensions
                .entry(checked.capability.clone())
                .or_insert_with(|| checked.scope.iter().map(|(name, _)| name.clone()).collect());
        }
        for descriptor in checked.declarations.provider_operations.values() {
            self.retain_imported_scope(loaves, &descriptor.required_capability);
            let module_path = match &descriptor.operation.origin {
                SymbolOrigin::Module(path) | SymbolOrigin::Package { module_path: path, .. } => path,
                _ => {
                    return Err(ProviderCatalogError::MissingModule {
                        provider: descriptor.operation.declaration_path(),
                    });
                }
            };
            self.try_insert(
                descriptor.operation.clone(),
                ProviderOperationRecord {
                    provider: bir::ProviderActivation {
                        provider_key: module_path.join("."),
                        module_path: module_path.to_vec(),
                        state: bir::ProviderActivationState::Active,
                    },
                    required_capability: descriptor.required_capability.clone(),
                    runtime_requirements: descriptor.runtime_requirements.clone(),
                },
            )?;
        }
        Ok(())
    }

    /// Retain the checked scope of a required capability once, following its declaring package.
    fn retain_imported_scope(&mut self, loaves: &LoafIndex, capability: &CanonicalSymbolId) {
        if !self.scope_dimensions.contains_key(capability)
            && let Some(declaration) = loaves.capability_declaration(capability)
        {
            self.scope_dimensions
                .insert(capability.clone(), declaration.scope.keys().cloned().collect());
        }
    }

    /// Insert one checked descriptor, refusing duplicate canonical operation identities.
    ///
    /// A duplicate cannot be resolved by choosing whichever provider happened to be visited last. That would turn a
    /// checked provider plan into a mutable, order-dependent authority source, so callers receive an error before
    /// any Body IR is built.
    fn try_insert(
        &mut self,
        operation: CanonicalSymbolId,
        record: ProviderOperationRecord,
    ) -> Result<(), ProviderCatalogError> {
        if self.operations.contains_key(&operation) {
            return Err(ProviderCatalogError::DuplicateOperation {
                operation: operation.declaration_name,
            });
        }
        self.operations.insert(operation, record);
        Ok(())
    }

    /// Return the record for `operation`, or `None` when this compilation knows no such provider operation.
    pub(super) fn get(&self, operation: &CanonicalSymbolId) -> Option<&ProviderOperationRecord> {
        self.operations.get(operation)
    }
}

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Return the provider-operation record a resolved call selected, when the catalog admits one.
    ///
    /// The borrow is taken from the catalog's own `'source` lifetime rather than from `&self`, so a caller can keep
    /// the record while lowering argument expressions through `&mut self`.
    ///
    /// A caller with no proven canonical identity never reaches here at all. That is fail-closed on purpose: an
    /// unresolved, trait-dispatched, or ambiguously overloaded callee has no identity to look up, and guessing one
    /// from the call-site spelling is precisely the source-resolution duplication this slice exists to avoid.
    pub(super) fn provider_operation_record(
        &self,
        operation: &CanonicalSymbolId,
    ) -> Option<&'source ProviderOperationRecord> {
        self.provider_operations.get(operation)
    }

    /// Lower an admitted provider-operation call into a [`bir::Callee::ProviderOperation`] statement.
    ///
    /// The admission checks run *before* any argument expression is lowered, matching the "check before partially
    /// lowering" precedent this module's siblings already follow: a refusal must not leave the operands of a call
    /// that never happens sitting in the emitted statement list.
    ///
    /// `operation` is the canonical identity the call resolved to, so the emitted plan names the same declaration
    /// the typechecker selected rather than the spelling written here. `name` is used only for refusal text.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_provider_operation(
        &mut self,
        name: &str,
        operation: &CanonicalSymbolId,
        record: &ProviderOperationRecord,
        declaration: DirectCallDeclaration,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        if let Some(description) = unsupported_provider_operation(operation, record) {
            return self.unsupported_operand(description, scope, hir_span_value, out);
        }

        // A provider operation must arrive with a fully resolved declared surface. Without one there is no slot
        // space for its inputs to be described against, so there is nothing a consumer could bind a scope value to.
        let Some(slots) = declaration.slots else {
            return self.unsupported_operand(
                format!("provider operation `{name}` whose declared parameters were not resolved"),
                scope,
                hir_span_value,
                out,
            );
        };
        let callee_label = format!("provider operation `{name}`");
        let planned = match plan_declared_args(&callee_label, &slots, args) {
            Ok(planned) => planned,
            Err(description) => {
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };

        // Every declared slot must carry an evaluated input. An omitted default is legal for an ordinary call, whose
        // default computation stays owned by the declaration, but a provider operation's plan claims to describe the
        // values its execution will actually see -- and a default this stage never evaluated is not one of them.
        if planned.len() != slots.len() {
            return self.unsupported_operand(
                format!("provider operation `{name}` called with an omitted parameter whose default this stage cannot evaluate"),
                scope,
                hir_span_value,
                out,
            );
        }

        let inputs = self.provider_operation_inputs(&planned, &slots, &record.required_capability);
        let mut_slots = slots.iter().map(|slot| slot.is_mut).collect::<Vec<_>>();
        let slot_types = slots.into_iter().map(|slot| slot.ty).collect::<Vec<_>>();
        let (operands, _binding) =
            match self.lower_planned_args(&planned, slot_types.len(), &mut_slots, &slot_types, scope, out) {
                Ok(bound) => bound,
                Err(description) => {
                    return self.unsupported_operand(
                        format!("{callee_label}: {description}"),
                        scope,
                        hir_span_value,
                        out,
                    );
                }
            };

        let callee = self.provider_callee(operation, record, inputs, hir_span_value);
        let ty = self.resolve_ty(span);
        self.push_call_temp(callee, fixed_elements(operands), ty, scope, hir_span_value, false, out)
    }

    /// Keep a detached or partially applied provider behind the same guard as a direct call.
    pub(super) fn guard_provider_forwarding(
        &mut self,
        callee: bir::Callee,
        parameters: &[bir::CallableParam],
        span: incan_semantics_core::HirSourceSpan,
    ) -> Result<bir::Callee, String> {
        let bir::Callee::Function(bir::CallableTarget::Named(target)) = &callee else {
            return Ok(callee);
        };
        let Some(operation) = &target.canonical else {
            return Ok(callee);
        };
        let Some(record) = self.provider_operation_record(operation) else {
            return Ok(callee);
        };
        if let Some(reason) = unsupported_provider_operation(operation, record) {
            return Err(reason);
        }
        if !target.type_args.is_empty() {
            return Err(format!(
                "provider operation `{}` requires a concrete function",
                target.name
            ));
        }
        let inputs = parameters
            .iter()
            .enumerate()
            .map(|(slot, param)| bir::ProviderOperationInput {
                slot,
                written_position: slot,
                ty: param.ty.clone(),
                span: param.span,
                scope_dimension: self.scope_dimension(&record.required_capability, &param.name),
            })
            .collect();
        Ok(self.provider_callee(operation, record, inputs, span))
    }

    /// Share checked scope lookup between argument evaluation and declaration-owned forwarding frames.
    fn scope_dimension(&self, capability: &CanonicalSymbolId, name: &str) -> Option<String> {
        self.provider_operations
            .scope_dimensions
            .get(capability)
            .and_then(|dimensions| dimensions.get(name))
            .cloned()
    }

    /// Make the same checked native call plan for every resolved form of provider invocation.
    fn provider_callee(
        &mut self,
        operation: &CanonicalSymbolId,
        record: &ProviderOperationRecord,
        inputs: Vec<bir::ProviderOperationInput>,
        call_span: incan_semantics_core::HirSourceSpan,
    ) -> bir::Callee {
        for requirement in &record.runtime_requirements {
            self.record_runtime_requirement(requirement.clone());
        }
        bir::Callee::ProviderOperation(Box::new(bir::ProviderOperationPlan {
            operation: operation.clone(),
            provider: record.provider.clone(),
            required_capability: record.required_capability.clone(),
            runtime_requirements: record.runtime_requirements.clone(),
            inputs,
            call_span,
        }))
    }

    /// Describe each planned argument as an evaluated input fact, in written source order.
    ///
    /// The written position is the index into `planned`, which [`Self::lower_planned_args`] also uses as its
    /// evaluation order, so an input's recorded position really is when its value was computed. Types come from the
    /// typechecker's own decision for the argument expression rather than from the declared parameter, because what
    /// an authority check needs to see is the value that was actually passed.
    fn provider_operation_inputs(
        &self,
        planned: &[(usize, &ast::Spanned<ast::Expr>)],
        slots: &[DeclaredSlot],
        capability: &CanonicalSymbolId,
    ) -> Vec<bir::ProviderOperationInput> {
        planned
            .iter()
            .enumerate()
            .map(|(written_position, (slot, expr))| bir::ProviderOperationInput {
                slot: *slot,
                written_position,
                ty: self.resolve_ty(expr.span),
                span: hir_span(expr.span),
                scope_dimension: slots[*slot]
                    .name
                    .as_deref()
                    .and_then(|name| self.scope_dimension(capability, name)),
            })
            .collect()
    }
}
