//! Checked callable frames that contribute nominal layouts without adding executable bodies.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, CallableTarget, Callee, Constant, DecoratedBinding, DecoratedInitialization,
    LocalOrigin, MethodTarget, Operand, Place, PlaceElem, Statement, StaticInitializer,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
pub(crate) use internal_models_native::namespace_nominal_records::SelectedMember;
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, CloneCallFacts, CollectionCallFacts, CollectionCallKind, FrameFormatFacts, FrameMemberRead,
    FrameMemberReceiver, FrameStorageFacts, NativeCallFacts, NominalFrameFacts, OwnedCloneFacts, StaticMethodFacts,
};

use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_typed_runtime::TypedRuntimeCall;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_records::{RecordedLayouts, RecordedNominalFrame};
use crate::type_parameters::{
    UNBOUND_TYPE_PARAMETER, indexed_associated_type_arguments, instantiated_layout_types, substitute,
};

mod calls;
use calls::{GenericCall, visit_nominal_calls};

#[path = "nominal_frame_walk.rs"]
mod frame_walk;
use frame_walk::{ReachedSites, StatementSites, visit_block};

#[path = "closure_frame_facts.rs"]
pub(crate) mod closure_frames;

#[path = "nominal_frame_projection.rs"]
mod projection;
pub use projection::namespace_nominal_frames;
pub(crate) use projection::{evaluator_owner, model_default_owner, project_model_default};

/// The storage and selected-member inputs of a nominal frame. Closing a generic's types does not copy its statements.
pub enum NominalFrame<'a> {
    /// Checked storage available directly from a source or dependency that built executable Body IR.
    Authored(&'a Body),
    /// Checked declaration storage with the original statement-derived member demands.
    Projected(&'a Body, &'a NominalFrameFacts),
    /// The checked result of an in-request instantiation, with its template's executable statements still borrowed.
    Instantiated {
        template: &'a Body,
        locals: Vec<IncanType>,
        result: IncanType,
        facts: Option<&'a NominalFrameFacts>,
    },
}

impl<'a> NominalFrame<'a> {
    /// Select the authored body or its exact statement-derived planning record for this frame.
    pub fn checked(body: &'a Body, recorded: &'a RecordedLayouts) -> Result<Self, String> {
        Ok(recorded
            .namespace_frame(body)?
            .map_or(Self::Authored(body), |selection| Self::Projected(body, selection.facts)))
    }

    /// Close a checked generic frame's storage while borrowing the member calls from its original block.
    fn instantiated(
        body: &'a Body,
        role: CheckedBodyRole,
        arguments: &[IncanType],
        recorded: &'a RecordedLayouts,
    ) -> Result<Self, String> {
        let (locals, result) = instantiated_layout_types(body, arguments)?;
        Ok(Self::Instantiated {
            template: body,
            locals,
            result,
            facts: selected_role(recorded, body, role)?.map(|frame| frame.facts),
        })
    }

    /// Borrow one checked local's effective type for member selection.
    fn local_type(&self, index: usize) -> &IncanType {
        match self {
            Self::Authored(body) | Self::Projected(body, _) => &body.locals[index].ty,
            Self::Instantiated { locals, .. } => &locals[index],
        }
    }

    /// Borrow the type of the declaring receiver used for nominal ownership.
    pub fn receiver(&self) -> Option<&IncanType> {
        let has_receiver = match self {
            Self::Authored(body) | Self::Projected(body, _) | Self::Instantiated { template: body, .. } => body
                .locals
                .first()
                .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. })),
        };
        has_receiver.then(|| self.local_type(0))
    }

    /// Lend the instantiated result when one was closed, or the checked authored result otherwise.
    pub fn result(&self) -> &IncanType {
        match self {
            Self::Authored(body) | Self::Projected(body, _) => &body.return_type,
            Self::Instantiated { result, .. } => result,
        }
    }

    /// Lend each effective local type in stable slot order.
    pub fn local_types(&self) -> impl Iterator<Item = &IncanType> {
        let count = match self {
            Self::Authored(body) | Self::Projected(body, _) => body.locals.len(),
            Self::Instantiated { locals, .. } => locals.len(),
        };
        (0..count).map(|index| self.local_type(index))
    }

    /// Inventory selected member identities without admitting unused protocol defaults.
    pub fn retain_called_members(&self, types: &MemberReceiverTypes<'_>, selected: &mut Vec<SelectedMember>) {
        match self {
            Self::Projected(_, facts) | Self::Instantiated { facts: Some(facts), .. } => {
                for member in &facts.demands.members {
                    let receiver = match &member.receiver {
                        FrameMemberReceiver::Local(index) => Some(Cow::Borrowed(self.local_type(*index))),
                        FrameMemberReceiver::Fields { local, path } => {
                            types.fields(self.local_type(*local), path.iter().map(Some))
                        }
                        FrameMemberReceiver::Token(ty) => Some(Cow::Borrowed(ty)),
                    };
                    if let Some(receiver) = receiver {
                        retain_member(&member.target, &receiver, selected);
                    }
                }
            }
            Self::Authored(body) | Self::Instantiated { template: body, .. } => {
                let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, args, _| {
                    retain_member_call(self, callee, args, types, selected);
                    Ok(())
                });
            }
        }
    }
}

/// Resolve checked receiver fields before native storage slots exist, using the same nominal declarations as layout.
pub struct MemberReceiverTypes<'a> {
    /// The joined checked declarations, before nominal specialization removes their templates.
    pub module: &'a BodyIrModule,
    /// Constructor positions in those declarations.
    pub constructors: &'a ConstructorIndex,
}

impl MemberReceiverTypes<'_> {
    /// Follow canonical source fields through the active frame's closed storage type.
    fn fields<'a, 'field>(
        &self,
        root: &'a IncanType,
        fields: impl Iterator<Item = Option<&'field CanonicalSymbolId>>,
    ) -> Option<Cow<'a, IncanType>> {
        let mut ty = Cow::Borrowed(root);
        for field in fields {
            ty = Cow::Owned(self.field_type(&ty, field?)?);
        }
        Some(ty)
    }

    /// Substitute the receiver layout's checked arguments into one authenticated field's declared type.
    fn field_type(&self, owner: &IncanType, field: &CanonicalSymbolId) -> Option<IncanType> {
        let mut owner = owner;
        while let IncanType::Ref(inner) | IncanType::RefMut(inner) = owner {
            owner = inner;
        }
        let (position, arguments) = match owner {
            IncanType::Named(name) => (self.constructors.owners.get(name)?, &[][..]),
            IncanType::Generic { base, args } => (self.constructors.generic_owners.get(base)?, args.as_slice()),
            _ => return None,
        };
        let declaration = self.module.nominal_declarations.get(*position)?;
        let slot = declaration
            .field_identities
            .iter()
            .position(|identity| identity == field)?;
        let ty = declaration.field_types.get(slot)?;
        substitute(ty, &declaration.type_parameters, arguments).ok()
    }
}

/// A checked stored-field step contributes its declaration identity to the receiver path.
fn receiver_field(step: &PlaceElem) -> Option<&CanonicalSymbolId> {
    match step {
        PlaceElem::Field { canonical, .. } => canonical.as_ref(),
        _ => None,
    }
}

/// Visit directly selected runtime calls while checked control flow fixes their order.
pub(crate) fn visit_runtime_calls<'a>(
    declarations: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    body: &'a Body,
    mut visit: impl FnMut(&str, usize),
) {
    visit_declared_inputs(
        declarations,
        (body, &body.block.stmts),
        None,
        &FrameStorageFacts::default(),
        None,
        |input, start| {
            if let DeclaredFrameInput::Runtime(path) | DeclaredFrameInput::TypedRuntime(path, _) = input {
                visit(path, start);
            }
        },
        None,
    )
}

/// Exact checked effects that require independently injected native declarations.
pub(crate) enum FrameNativeUse<'a> {
    /// An admitted foreign ABI at its checked source position.
    Foreign(&'a incan_semantics_core::body_ir::CheckedForeignCall),
    /// A pure type-level field-table operation.
    FieldTable(&'a incan_semantics_core::body_ir::TypeMetadataTarget),
    /// A clone selected for a checked whole receiver.
    Clone(&'a CloneCallFacts),
    /// A native trait formatter selected by checked operand storage.
    Format(&'a FrameFormatFacts),
    /// An implicit nominal copy selected by a value boundary or pattern binding.
    OwnedClone(&'a OwnedCloneFacts),
    /// An actual native guard needed by a checked static method.
    StaticMethod(&'a StaticMethodFacts),
}

/// Select foreign declarations and metadata only from their exact checked operations.
pub(crate) fn checked_native_use<'a>(callee: &'a Callee, args: &[ArgumentElement]) -> Option<FrameNativeUse<'a>> {
    use incan_semantics_core::body_ir::TypeMetadataOperation;
    match callee {
        Callee::CheckedForeign(target) => Some(FrameNativeUse::Foreign(target)),
        Callee::TypeMetadata(target) if target.operation == TypeMetadataOperation::Fields && args.is_empty() => {
            Some(FrameNativeUse::FieldTable(target))
        }
        _ => None,
    }
}

/// The native linkage input selected by a reached checked statement.
pub(crate) enum DeclaredFrameInput<'a> {
    /// A fixed runtime signature shared by the declared and emitted operation.
    Runtime(&'static str),
    /// Runtime facade whose exact native signature reads one checked carrier slot.
    TypedRuntime(&'static str, usize),
    /// An exact checked call whose linkage can depend on its destination and argument contract.
    Call(&'a Callee, &'a [ArgumentElement], Option<&'a Place>),
    /// A canonical call whose checked operands and result have already been selected.
    SelectedCall(NativeCallFacts),
    /// Checked collection operation and the slot that determines its native declaration.
    Collection(CollectionCallFacts),
    /// Checked plain-local clone whose native carrier is selected after closing its receiver.
    Clone(CloneCallFacts),
    /// A formatting site belonging to this executable.
    Format(FrameFormatFacts),
    /// Stored authority for an implicit copy.
    OwnedClone(OwnedCloneFacts),
    /// Checked borrower of a whole static model's native guard.
    StaticMethod(StaticMethodFacts),
    /// Whole checked static snapshot read.
    StaticAccess(internal_models_native::namespace_nominal_records::StaticAccessFacts),
    /// A structural field written under the owning static cell's exclusive guard.
    StaticWrite(internal_models_native::namespace_nominal_records::StaticFieldWriteFacts),
    /// A shared guarded call on a dictionary or set retained by the static.
    StaticCollectionRead(internal_models_native::namespace_nominal_records::StaticCollectionReadFacts),
    /// Path of one directly selected, named Rust constant operand.
    RustItem(&'a str),
}

/// Project the native dependencies selected by checked statements, including their operand preparation.
pub(crate) fn visit_declared_inputs<'a, 'visit>(
    declarations: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    (body, statements): (&'a Body, &'a [Statement]),
    generator: Option<bool>,
    storage: &FrameStorageFacts,
    statics: Option<&[incan_semantics_core::body_ir::StaticDeclaration]>,
    mut visit: impl FnMut(DeclaredFrameInput<'a>, usize),
    reached: Option<&'visit mut StatementSites<'a, 'visit>>,
) {
    let generator = generator.map_or_else(std::cell::OnceCell::new, std::cell::OnceCell::from);
    let mut reached = reached.map(|visit| ReachedSites {
        branches: Vec::new(),
        text_loops: Vec::new(),
        visit,
    });
    let mut cursors = BTreeMap::new();
    visit_block(
        body,
        statements,
        Some(body.block.scope),
        false,
        &mut false,
        &mut |statement, site| {
            let start = statement.span.start;
            let active_loops = site
                .filter(|site| !site.inside_unsafe)
                .map_or(&[] as &[(usize, usize)], |site| site.text_loops);
            let text_loops = storage.text_loops.as_deref().unwrap_or(&[]);
            let cached = |slot| {
                crate::frame_text_reads::checked_string_root(body, slot)
                    && active_loops.iter().any(|&active| {
                        crate::text_positions::loop_roots(text_loops, active)
                            .binary_search(&slot)
                            .is_ok()
                    })
            };
            if let incan_semantics_core::body_ir::StatementKind::Loop { body } = &statement.kind {
                if site.is_some_and(|site| !site.inside_unsafe) {
                    for &slot in crate::text_positions::loop_roots(text_loops, (body.scope.0 as usize, start)) {
                        if !cached(slot) {
                            visit(
                                DeclaredFrameInput::TypedRuntime(crate::text_positions::CHECKPOINT_STORAGE_PATH, slot),
                                start,
                            );
                        }
                    }
                }
                return;
            }

            if site.is_some() {
                if let Some(path) = crate::patterns::match_text_use(statement) {
                    visit(DeclaredFrameInput::Runtime(path), start);
                }
                crate::frame_rust_items::visit_rust_items(&statement.kind, |path| {
                    visit(DeclaredFrameInput::RustItem(path), start);
                });
                crate::frame_format_uses::visit_format_uses(body, statement, |format| {
                    visit(DeclaredFrameInput::Format(format), start);
                });
                crate::frame_clone_uses::visit_owned_clones(body, statement, |clone| {
                    visit(DeclaredFrameInput::OwnedClone(clone), start);
                });
            }
            if let incan_semantics_core::body_ir::StatementKind::Assign {
                rvalue: incan_semantics_core::body_ir::Rvalue::Closure { body, .. },
                ..
            } = &statement.kind
                && crate::function_items::is_named_callable(body)
            {
                for path in crate::callable_values::callable_registration_paths() {
                    visit(DeclaredFrameInput::Runtime(path), start);
                }
            }
            if let Some(statics) = statics {
                crate::frame_static_access::visit_scalar_accesses(statement, statics, |path| {
                    visit(DeclaredFrameInput::Runtime(path), start);
                });
                crate::frame_static_access::visit_checked_accesses(statement, statics, |access| {
                    visit(DeclaredFrameInput::StaticAccess(access), start);
                });
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site {
                    if let Some(read) =
                        crate::frame_static_collections::checked_text_comparison(statement, statics, position, branches)
                            .or_else(|| {
                                crate::frame_static_collections::checked_dictionary_write(
                                    statement, statics, position, branches,
                                )
                            })
                    {
                        visit(DeclaredFrameInput::StaticCollectionRead(read), start);
                    }
                    crate::frame_static_collections::visit_value_reads(
                        body,
                        statement,
                        statics,
                        position,
                        branches,
                        |read| {
                            visit(DeclaredFrameInput::StaticCollectionRead(read), start);
                        },
                    );
                }
            }
            if let Some(method) = crate::frame_collection_methods::checked_collection_method(statement) {
                visit(DeclaredFrameInput::Collection(method), start);
            }
            if let Some(read) = crate::frame_carrier_methods::checked_carrier_read(statement) {
                visit(DeclaredFrameInput::Collection(read), start);
            }
            if let Some(write) = crate::frame_carrier_writes::checked_carrier_write(statement) {
                visit(DeclaredFrameInput::Collection(write), start);
            }
            if let Some(comparison) = crate::frame_comparisons::checked_comparison(body, statement) {
                visit(DeclaredFrameInput::Collection(comparison), start);
            }
            if let Some(builtin) = crate::frame_sequence_builtins::checked_sequence_builtin(statement)
                .or_else(|| crate::frame_sequence_builtins::checked_enumeration(statement))
            {
                visit(DeclaredFrameInput::Collection(builtin), start);
            }
            if let Some((path, local, finite)) = crate::frame_typed_runtime::checked_arithmetic(body, statement) {
                visit(DeclaredFrameInput::TypedRuntime(path, local), start);
                if finite {
                    visit(
                        DeclaredFrameInput::Runtime(FrameRuntimeCall::ValidateFloat.path()),
                        start,
                    );
                }
            }
            if let Some(comparison) = crate::frame_comparisons::checked_indexed_comparison(statement) {
                visit(DeclaredFrameInput::Collection(comparison), start);
            } else {
                crate::frame_indexed_fields::visit_materialized_operands(statement, |value| {
                    visit(DeclaredFrameInput::Collection(value), start);
                });
            }
            if let Some(value) = crate::frame_indexed_fields::checked_indexed_value(body, statement, &storage.polls) {
                visit(DeclaredFrameInput::Collection(value), start);
            }
            if let Some(write) = crate::frame_indexed_fields::checked_indexed_assignment(statement) {
                visit(DeclaredFrameInput::Collection(write), start);
            }
            if let Some(alias) = crate::frame_projected_aliases::checked_index_alias(body, statement) {
                visit(DeclaredFrameInput::Collection(alias), start);
            } else {
                crate::frame_sequence_reads::visit_sequence_reads(body, statement, |read| {
                    if cached(read.local)
                        && let CollectionCallKind::Read { fields, operation } = &read.kind
                        && fields.is_empty()
                        && let Some(runtime) = crate::frame_text_reads::TextRead::from_sequence_read(*operation)
                    {
                        visit(
                            DeclaredFrameInput::TypedRuntime(runtime.cached_path(), read.local),
                            start,
                        );
                    } else {
                        visit(DeclaredFrameInput::Collection(read), start);
                    }
                });
            }
            let typed_literal = crate::frame_literal_spreads::checked_typed_literal(body, statement);
            let has_typed_literal = typed_literal.is_some();
            if let Some(call) = typed_literal.or_else(|| crate::frame_collection_uses::checked_hash_literal(statement))
            {
                visit(DeclaredFrameInput::Collection(call), start);
            }
            if let Some(input) = crate::frame_source_operands::checked_projected_return(body, statement) {
                visit(DeclaredFrameInput::Collection(input), start);
            }
            crate::frame_source_operands::visit_tuple_inputs(body, statement, |input| {
                visit(DeclaredFrameInput::Collection(input), start);
            });
            if let Some(constructor) = crate::frame_source_operands::checked_constructor_inputs(body, statement)
                .or_else(|| crate::frame_source_operands::checked_variant_inputs(statement))
            {
                visit(DeclaredFrameInput::SelectedCall(constructor), start);
            }
            if !has_typed_literal
                && let Some(list) = crate::frame_collection_uses::checked_collection_call(
                    body,
                    statement,
                    &storage.taking,
                    &storage.polls,
                    &mut cursors,
                )
            {
                visit(DeclaredFrameInput::Collection(list), start);
            }
            if let incan_semantics_core::body_ir::StatementKind::Call {
                callee,
                args,
                destination,
                ..
            } = &statement.kind
            {
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
                    && let Some(method) =
                        crate::frame_static_methods::checked_static_method(callee, args, start, position, branches)
                {
                    visit(DeclaredFrameInput::StaticMethod(method), start);
                }
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
                    && let Some(statics) = statics
                    && let Some(read) = crate::frame_static_collections::checked_read(
                        callee,
                        args,
                        destination.as_ref(),
                        statics,
                        start,
                        position,
                        branches,
                    )
                {
                    visit(DeclaredFrameInput::StaticCollectionRead(read), start);
                }
                if let Some(join) =
                    crate::sequence_builtins::TextJoinInput::for_checked_call(body, callee, args, || {
                        *generator.get_or_init(|| body.is_generator())
                    })
                {
                    if matches!(
                        args.first().and_then(ArgumentElement::as_one),
                        Some(Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_)))
                    ) {
                        visit(
                            DeclaredFrameInput::Runtime(crate::frame_runtime::FrameRuntimeCall::ConcatText.path()),
                            start,
                        );
                    }
                    visit(DeclaredFrameInput::Runtime(join.path()), start);
                }
                if crate::call_arguments::local_call_owns_literal_text(&declarations, callee, args) {
                    visit(
                        DeclaredFrameInput::Runtime(crate::frame_runtime::FrameRuntimeCall::ConcatText.path()),
                        start,
                    );
                }
                if let Some((kind, local, literals)) = TypedRuntimeCall::checked(callee, args, destination.as_ref()) {
                    for _ in 0..literals {
                        visit(DeclaredFrameInput::Runtime(FrameRuntimeCall::ConcatText.path()), start);
                    }
                    visit(DeclaredFrameInput::TypedRuntime(kind.path(), local), start);
                }
                if let Some(call) = crate::frame_resize::checked_resize(body, callee, args, destination.as_ref(), start)
                    .or_else(|| {
                        crate::frame_sequence_builtins::checked_frozen_sequence(
                            callee,
                            args,
                            destination.as_ref(),
                            start,
                        )
                    })
                {
                    visit(DeclaredFrameInput::SelectedCall(call), start);
                }
                if let Some((read, local)) = crate::frame_text_reads::checked_call_checkpoint(callee, args)
                    && cached(local)
                {
                    visit(DeclaredFrameInput::TypedRuntime(read.cached_path(), local), start);
                } else {
                    crate::runtime_calls::visit_checked_call_facades(body, callee, args, |path| {
                        visit(DeclaredFrameInput::Runtime(path), start);
                    });
                }
                crate::provider_calls::visit_authority_calls(body, callee, args, |path| {
                    visit(DeclaredFrameInput::Runtime(path), start);
                });
                if let Some(clone) = crate::frame_clone_uses::checked_clone(callee, args, start) {
                    visit(DeclaredFrameInput::Clone(clone), start);
                }
                let future = site.filter(|_| {
                    destination
                        .as_ref()
                        .and_then(whole_slot)
                        .is_some_and(|slot| future_result_type(&body.locals[slot].ty))
                });
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = future
                    && let Some(mut call) = native_call(body, callee, args, destination.as_ref(), start)
                    && matches!(
                        call.target.kind,
                        SemanticSourceTargetKind::Function
                            | SemanticSourceTargetKind::Method
                            | SemanticSourceTargetKind::RustItem
                    )
                {
                    call.future_site = Some(internal_models_native::namespace_nominal_records::CheckedFutureSite {
                        statement: position,
                        branches: branches.to_vec(),
                    });
                    visit(DeclaredFrameInput::SelectedCall(call), start);
                } else {
                    visit(DeclaredFrameInput::Call(callee, args, destination.as_ref()), start);
                }
            } else {
                use incan_semantics_core::body_ir::{Rvalue, StatementKind};
                let input = match &statement.kind {
                    StatementKind::Assign {
                        rvalue: Rvalue::Use(input),
                        ..
                    }
                    | StatementKind::Return { value: Some(input) } => Some(input),
                    _ => None,
                };
                if let Some(copy) =
                    input.and_then(|source| crate::frame_collection_uses::checked_field_clone(source, start))
                {
                    visit(DeclaredFrameInput::Collection(copy), start);
                }
                if let incan_semantics_core::body_ir::StatementKind::Assign {
                    rvalue: incan_semantics_core::body_ir::Rvalue::ResultVariant(variant),
                    ..
                } = &statement.kind
                    && crate::result_carriers::result_owns_literal_text(variant)
                {
                    visit(
                        DeclaredFrameInput::Runtime(crate::frame_runtime::FrameRuntimeCall::ConcatText.path()),
                        start,
                    );
                }
                crate::runtime_calls::visit_checked_statement_facades(body, &statement.kind, &storage.polls, |path| {
                    visit(DeclaredFrameInput::Runtime(path), start);
                });
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
                    && let Some(statics) = statics
                    && let Some(write) =
                        crate::frame_static_writer::checked_field_write(statement, statics, position, branches)
                {
                    visit(DeclaredFrameInput::StaticWrite(write), start);
                }
            }
        },
        reached.as_mut(),
    );
}

/// Project the lifted evaluator's formatting uses from its own reached statements.
pub(crate) fn closure_format_uses(owner: &Body, statements: &[Statement]) -> Vec<FrameFormatFacts> {
    let mut formats = Vec::new();
    visit_block(
        owner,
        statements,
        None,
        false,
        &mut false,
        &mut |statement, site| {
            if site.is_some() {
                crate::frame_format_uses::visit_format_uses(owner, statement, |format| formats.push(format));
            }
        },
        None,
    );
    formats
}

/// Select the checked native dependency independently of its executable operands.
pub(crate) fn native_call(
    body: &Body,
    callee: &Callee,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    if let Callee::ProviderOperation(plan) = callee {
        let target = crate::provider_calls::operation_target(plan, args.len());
        return native_call(
            body,
            &Callee::Function(CallableTarget::Named(target)),
            args,
            destination,
            start,
        );
    }
    if let Some(probe) = crate::frozen_key_probes::checked_frozen_text_probe(body, callee, args, start) {
        return Some(probe);
    }
    if matches!(
        callee,
        Callee::Helper(incan_semantics_core::body_ir::HelperOp::RaiseValueError)
    ) {
        let [message] = args else { return None };
        if destination.is_some() {
            return None;
        }
        let message = message.as_one()?;
        return Some(NativeCallFacts {
            target: incan_semantics_core::body_ir::rust_item_identity(
                &crate::builtin_calls::value_error_path().join("::"),
            )?,
            arguments: Vec::new(),
            receiver: None,
            trait_arguments: None,
            future_site: None,
            result: None,
            operands: crate::frame_native_operands::checked_operand(0, message)
                .into_iter()
                .collect(),
            defaults: Vec::new(),
            native_constructor: false,
            start,
        });
    }
    if let Callee::Function(CallableTarget::Local(call)) = callee {
        return crate::frame_source_operands::checked_callable_input(body, call, args, destination, start);
    }
    if let Callee::Function(CallableTarget::Named(call)) = callee
        && crate::model_values::is_json_deserialize_method(call)
    {
        return crate::frame_model_deserialize::checked_call(call, args, destination, start);
    }
    let (target, arguments, receiver) = selected_native_call(callee, args)?;
    let mut operands = match callee {
        Callee::Function(CallableTarget::Named(call)) if matches!(target.origin, SymbolOrigin::RustCrate(_)) => {
            crate::frame_native_operands::checked_native_operands(body, &call.binding, args)
        }
        Callee::Function(CallableTarget::Named(call)) if direct_source_operands(call) => {
            let needs_literal_selection = crate::call_arguments::has_defaulted_slots(&call.binding)
                || !call.type_args.is_empty()
                || !associated_owner_arguments(call).is_empty()
                || call.direct_call_id.is_none();
            crate::frame_native_operands::checked_native_operands(body, &call.binding, args)
                .into_iter()
                .filter(|input| {
                    needs_literal_selection
                        || matches!(input.value, CheckedTextInput::Local { .. })
                        || matches!(
                            input.access,
                            internal_models_native::namespace_nominal_records::CheckedOperandAccess::BytesLiteral { .. }
                        )
                })
                .collect()
        }
        Callee::Method(call) if crate::derived_methods::comparison_dunder(call).is_some() && args.len() == 2 => {
            // The standard comparison consumes its one positional operand even in an older checked Loaf.
            crate::frame_native_operands::checked_operand(1, args[1].as_one()?)
                .into_iter()
                .collect()
        }
        Callee::Method(call) if checked_source_method_operands(call, args) => {
            crate::frame_native_operands::checked_native_operands(body, &call.binding, &args[1..])
                .into_iter()
                .map(|mut operand| {
                    operand.parameter += 1;
                    operand
                })
                .collect()
        }
        _ => Vec::new(),
    };
    if let Callee::Method(_) = callee
        && let Some(input) = checked_receiver_operand(args)
    {
        operands.insert(0, input);
    }
    let trait_arguments = match callee {
        Callee::Method(call) => call.trait_arguments.clone(),
        _ => None,
    };
    if matches!(target.origin, SymbolOrigin::Module(_))
        && operands.is_empty()
        && arguments.is_empty()
        && trait_arguments.is_none()
        && !future_call_result(body, destination)
    {
        return None;
    }
    let associated = match callee {
        Callee::Function(CallableTarget::Named(call)) => associated_owner_arguments(call),
        _ => &[],
    };
    Some(NativeCallFacts {
        target: target.clone(),
        arguments: associated.iter().chain(arguments).cloned().collect(),
        receiver,
        trait_arguments,
        future_site: None,
        result: destination.and_then(whole_slot),
        operands,
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Require the checked awaitable carrier at a call's ordinary destination.
fn future_call_result(body: &Body, destination: Option<&Place>) -> bool {
    destination
        .and_then(whole_slot)
        .and_then(|slot| body.locals.get(slot))
        .is_some_and(|local| future_result_type(&local.ty))
}

/// Check whether this result represents deferred native execution, using the language's trait registry.
fn future_result_type(ty: &IncanType) -> bool {
    let awaitable = incan_lang::lang::traits::as_str(incan_lang::lang::traits::TraitId::Awaitable);
    matches!(ty, IncanType::Generic { base, args } if base == awaitable && args.len() == 1)
}

/// Lend a directly selected native declaration and its call-site bindings without copying them during projection.
fn selected_native_call<'a>(
    callee: &'a Callee,
    args: &[ArgumentElement],
) -> Option<(&'a CanonicalSymbolId, &'a [IncanType], Option<usize>)> {
    let (target, arguments, receiver) = match callee {
        Callee::Function(CallableTarget::Named(call)) => {
            let target = call.canonical.as_ref()?;
            let metadata = matches!(target.origin, SymbolOrigin::RustCrate(_));
            let compiled = matches!(target.origin, SymbolOrigin::Package { .. })
                && call.type_args.is_empty()
                && (call.receiver_type.is_none() || call.trait_arguments.is_none());
            if !(direct_source_operands(call) || call.direct_call_id.is_none() && (metadata || compiled)) {
                return None;
            }
            (target, call.type_args.as_slice(), None)
        }
        Callee::Method(call) => (
            call.canonical.as_ref()?,
            call.type_args.as_slice(),
            Some(source_method_receiver(call, args)?),
        ),
        _ => return None,
    };
    Some((target, arguments, receiver))
}

/// Bind an ordinary associated owner's lexical arguments before the method's own binders.
fn associated_owner_arguments(call: &incan_semantics_core::body_ir::NamedCallableTarget) -> &[IncanType] {
    if call
        .canonical
        .as_ref()
        .is_some_and(|target| target.kind == SemanticSourceTargetKind::Method)
        && call.trait_arguments.is_none()
        && let Some(IncanType::Generic { args, .. }) = &call.receiver_type
    {
        return args;
    }
    &[]
}

/// Lend an ordinary source call's written slot selections, including calls with omitted inputs.
fn direct_source_operands(call: &incan_semantics_core::body_ir::NamedCallableTarget) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) {
            return false;
        }
        match identity.kind {
            SemanticSourceTargetKind::Function => call.receiver_type.is_none(),
            SemanticSourceTargetKind::Method => call.trait_arguments.is_none(),
            _ => false,
        }
    }) && call.builtin.is_none()
        && call.binding.slot_arguments().is_some()
}

/// Lend the receiver slot of an ordinary source or compiled method, including a reborrow of its stored referent.
fn source_method_receiver(call: &MethodTarget, args: &[ArgumentElement]) -> Option<usize> {
    let identity = call.canonical.as_ref()?;
    if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        || !matches!(
            call.operation,
            None | Some(incan_semantics_core::body_ir::ReflectionOperation::Builtin(_))
        )
        || call.intrinsic_carrier.is_some()
    {
        return None;
    }
    let Operand::Place(read) = args.first()?.as_one()? else {
        return None;
    };
    whole_slot(&read.place).or_else(|| {
        if !matches!(
            read.place.projection.as_slice(),
            [incan_semantics_core::body_ir::PlaceElem::Deref]
        ) {
            checked_receiver_operand(args)?;
        }
        read.place.local_id().map(|local| local.index())
    })
}

/// Retain canonical fields or narrowed payloads of a checked scalar method receiver.
fn checked_receiver_operand(
    args: &[ArgumentElement],
) -> Option<internal_models_native::namespace_nominal_records::NativeOperandFacts> {
    use internal_models_native::namespace_nominal_records::CheckedOperandAccess;
    let operand = args.first()?.as_one()?;
    if let Some(indexed) = crate::frame_indexed_fields::checked_indexed_method_receiver(operand) {
        return Some(indexed);
    }
    let input = crate::frame_native_operands::checked_operand(0, operand)?;
    match input.access {
        CheckedOperandAccess::Direct if !input.fields.is_empty() => Some(input),
        CheckedOperandAccess::Payload | CheckedOperandAccess::Index { .. } => Some(input),
        _ => None,
    }
}

/// Retain written ordinary arguments only when the exact checked method and its slot binding are available.
fn checked_source_method_operands(call: &MethodTarget, args: &[ArgumentElement]) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        identity.kind == SemanticSourceTargetKind::Method && identity.declaration_name == call.name
    }) && call
        .binding
        .slot_arguments()
        .is_some_and(|slots| args.len() == slots.len() + 1)
}

/// Keep only a plain local's declaration index, independently of any projected storage.
pub(crate) fn whole_slot(place: &Place) -> Option<usize> {
    place
        .projection
        .is_empty()
        .then_some(place.local_id()?)
        .map(|local| local.index())
}

/// Capture the same selected receiver input in a form that can be resolved after specialization.
fn member_read(callee: &Callee, args: &[ArgumentElement]) -> Option<FrameMemberRead> {
    if let Some((target, receiver)) = crate::stored_members::checked_shape_receiver(callee, args) {
        return Some(FrameMemberRead {
            target: target.clone(),
            receiver: FrameMemberReceiver::Token(receiver.clone()),
        });
    }
    let Callee::Method(target) = callee else { return None };
    let ArgumentElement::One(operand) = args.first()? else {
        return None;
    };
    let receiver = match operand {
        Operand::Constant(Constant::TypeToken(ty)) => FrameMemberReceiver::Token(ty.clone()),
        Operand::Place(read) => {
            let local = read.place.local_id()?.index();
            if read.place.projection.is_empty() {
                FrameMemberReceiver::Local(local)
            } else {
                FrameMemberReceiver::Fields {
                    local,
                    path: read
                        .place
                        .projection
                        .iter()
                        .map(|step| receiver_field(step).cloned())
                        .collect::<Option<_>>()?,
                }
            }
        }
        _ => return None,
    };
    Some(FrameMemberRead {
        target: target.canonical.clone()?,
        receiver,
    })
}

/// Keep each checked target and receiver pair once in first-use order.
fn retain_member(identity: &CanonicalSymbolId, receiver: &IncanType, selected: &mut Vec<SelectedMember>) {
    if !selected
        .iter()
        .any(|retained| retained.identity == *identity && retained.receiver == *receiver)
    {
        selected.push(SelectedMember {
            identity: identity.clone(),
            receiver: receiver.clone(),
        });
    }
}

/// Exclude planner-derived frames whose storage may differ from their checked source template.
fn records_nominal_frame(body: &Body) -> bool {
    body.canonical
        .as_ref()
        .is_some_and(|identity| matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }))
        && body.nominal_instantiation.is_empty()
        && body.trait_default_instantiation.is_none()
}

/// Retain the checked receiver and identity of a selected method call.
fn retain_member_call(
    body: &NominalFrame<'_>,
    callee: &Callee,
    args: &[ArgumentElement],
    types: &MemberReceiverTypes<'_>,
    selected: &mut Vec<SelectedMember>,
) {
    if let Callee::Method(target) = callee
        && let Some(ArgumentElement::One(first)) = args.first()
    {
        collect_member_target(body, target, first, types, selected);
    }
}

/// Record a method target's canonical identity with the receiver type its first argument proves, once per identity and
/// receiver; an unproven receiver or a target without an identity adds nothing.
fn collect_member_target(
    body: &NominalFrame<'_>,
    target: &MethodTarget,
    operand: &Operand,
    types: &MemberReceiverTypes<'_>,
    selected: &mut Vec<SelectedMember>,
) {
    if let Some(identity) = &target.canonical
        && let Some(receiver) = selected_operand_type(body, operand, types)
    {
        retain_member(identity, &receiver, selected);
    }
}

/// Read a type token, local or checked stored-field receiver without materializing its executable place.
fn selected_operand_type<'a>(
    body: &'a NominalFrame<'_>,
    value: &'a Operand,
    types: &MemberReceiverTypes<'_>,
) -> Option<Cow<'a, IncanType>> {
    match value {
        Operand::Constant(Constant::TypeToken(ty)) => Some(Cow::Borrowed(ty)),
        Operand::Constant(_) => None,
        Operand::Place(read) => {
            let root = body.local_type(read.place.local_id()?.index());
            types.fields(root, read.place.projection.iter().map(receiver_field))
        }
    }
}

/// One canonical source callable and the checked arguments closing its frame, with its call ancestry.
struct ScheduledFrame<'a> {
    body: &'a Body,
    arguments: Vec<IncanType>,
    ancestors: Vec<String>,
    decoration: Option<&'a DecoratedBinding>,
}

/// A checked callable application that needs no separate receiver or callable-storage selection.
pub(crate) struct ClosedCallable {
    /// The positioned template declaration selected by the checked call.
    pub(crate) template: CanonicalSymbolId,
    /// Arguments closed against all enclosing binders.
    pub(crate) arguments: Vec<IncanType>,
}

impl<'a> ScheduledFrame<'a> {
    /// A closed decorated wrapper materializes its original and one initializer under separate checked roles.
    fn roles(&self) -> impl Iterator<Item = (&'a Body, CheckedBodyRole)> {
        std::iter::once((self.body, CheckedBodyRole::Callable)).chain(self.decoration.into_iter().flat_map(|binding| {
            std::iter::once((&binding.original_body, CheckedBodyRole::OriginalCallable)).chain(
                binding
                    .initializer
                    .as_deref()
                    .map(|body| (body, CheckedBodyRole::DecoratorInitializer)),
            )
        }))
    }
}

/// Drain layout requests in discovery order while retaining only exact checked keys after processing.
#[derive(Default)]
struct ScheduledFrames<'a> {
    pending: VecDeque<ScheduledFrame<'a>>,
    seen: BTreeSet<(CanonicalSymbolId, Vec<IncanType>)>,
    declarations: Option<HashMap<&'a CanonicalSymbolId, Option<&'a Body>>>,
}

/// Visit checked return, parameter and local types at their owning declarations in published order.
pub fn declaration_storage(module: &BodyIrModule) -> impl Iterator<Item = &IncanType> {
    module
        .loaf_callables
        .iter()
        .filter_map(|callable| callable.declaration_frame())
        .flat_map(|body| {
            std::iter::once(&body.return_type)
                .chain(body.params.iter().map(|parameter| &parameter.ty))
                .chain(body.locals.iter().map(|local| &local.ty))
        })
}

/// Borrow the executable bodies of computed statics in declaration order.
pub(crate) fn computed_static_frames(module: &BodyIrModule) -> impl Iterator<Item = &Body> {
    module
        .static_declarations
        .iter()
        .filter_map(|declaration| match &declaration.initial {
            StaticInitializer::Computed(body) => Some(body.as_ref()),
            _ => None,
        })
}

/// Prepare only newly closed callable frames. Complete scheduling before the caller consumes the layout inputs.
pub(crate) fn instantiated_nominal_frames<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    recorded: &'a RecordedLayouts,
    mut callables: Option<&mut Vec<ClosedCallable>>,
) -> Result<Vec<NominalFrame<'a>>, String> {
    let mut frames = Vec::new();
    let mut pending = ScheduledFrames::default();
    for (body, role) in module.executable_roles() {
        if role == CheckedBodyRole::StaticInitializer || body.type_parameters.is_empty() {
            schedule_frame(
                constructors,
                module,
                body,
                selected_role(recorded, body, role)?,
                (&[], &[]),
                &mut pending,
                &[],
            )?;
        }
    }
    while let Some(request) = pending.pending.pop_front() {
        let Some(identity) = &request.body.canonical else {
            return Err("unsupported Body IR nominal frame without canonical identity".into());
        };
        let mut ancestry = request.ancestors.clone();
        ancestry.push(identity.render_compact());
        if let Some(callables) = callables.as_deref_mut()
            && matches!(
                identity.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
            )
            && request.decoration.is_none()
            && !request
                .arguments
                .iter()
                .any(|ty| matches!(ty, IncanType::Function { .. }))
        {
            callables.push(ClosedCallable {
                template: identity.clone(),
                arguments: request.arguments.clone(),
            });
        }
        for (body, role) in request.roles() {
            // An unresolved owner binder contributes no layout. Every other instantiation failure is refused.
            match NominalFrame::instantiated(body, role, &request.arguments, recorded) {
                Ok(frame) => frames.push(frame),
                Err(error) if owner_dependent(body) && error.starts_with(UNBOUND_TYPE_PARAMETER) => continue,
                Err(error) => return Err(error),
            }
            schedule_frame(
                constructors,
                module,
                body,
                selected_role(recorded, body, role)?,
                (&body.type_parameters, &request.arguments),
                &mut pending,
                &ancestry,
            )?;
        }
    }
    Ok(frames)
}

/// Read layout demands under the same exact executable role used for this frame's checked body lease.
fn selected_role<'a>(
    recorded: &'a RecordedLayouts,
    body: &Body,
    role: CheckedBodyRole,
) -> Result<Option<RecordedNominalFrame<'a>>, String> {
    if role == CheckedBodyRole::Callable {
        recorded.namespace_frame(body)
    } else {
        recorded.namespace_role(body, role)
    }
}

/// Methods and properties close their owner's placeholders through the receiver; plain functions never do.
fn owner_dependent(body: &Body) -> bool {
    body.canonical
        .as_ref()
        .is_some_and(|identity| identity.kind != SemanticSourceTargetKind::Function)
}

/// Schedule generic layout demands from the selected nominal facts or an executable frame authored in this request.
fn schedule_frame<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    body: &Body,
    facts: Option<RecordedNominalFrame<'_>>,
    (names, arguments): (&[String], &[IncanType]),
    pending: &mut ScheduledFrames<'a>,
    ancestors: &[String],
) -> Result<(), String> {
    let mut schedule = |call: GenericCall<'_>, rebound: Option<&BTreeMap<_, _>>| {
        let target = call.target.map(|target| {
            if call.rebindable {
                rebound.and_then(|moved| moved.get(target)).unwrap_or(target)
            } else {
                target
            }
        });
        let associated;
        let type_args = if call.receiver.is_some() {
            associated = indexed_associated_type_arguments(constructors, call.receiver, call.arguments)?;
            associated.as_slice()
        } else {
            call.arguments
        };
        schedule_call(module, target, type_args, names, arguments, pending, ancestors)
    };
    if let Some(frame) = facts {
        for call in &frame.facts.generic_calls {
            schedule(GenericCall::from_record(call), frame.rebound_calls)?;
        }
        return Ok(());
    }
    visit_nominal_calls(&body.block.stmts, &mut |callee, _, _| {
        if let Some(call) = GenericCall::from_callee(callee) {
            schedule(call, None)?;
        }
        Ok(())
    })
}

/// Queue a unique closed source call; unresolved binders and recursive ancestry contribute no layout.
fn schedule_call<'a>(
    module: &'a BodyIrModule,
    canonical: Option<&CanonicalSymbolId>,
    type_args: &[IncanType],
    names: &[String],
    arguments: &[IncanType],
    pending: &mut ScheduledFrames<'a>,
    ancestors: &[String],
) -> Result<(), String> {
    if type_args.is_empty() {
        return Ok(());
    }
    let Some(identity) = canonical else {
        return Ok(());
    };
    if identity.kind != SemanticSourceTargetKind::Function
        && identity.kind != SemanticSourceTargetKind::Method
        && identity.kind != SemanticSourceTargetKind::Property
    {
        return Ok(());
    }
    if ancestors.contains(&identity.render_compact()) {
        return Ok(());
    }
    let Some(body) = pending.checked_callable_body(module, identity)? else {
        return Ok(());
    };
    if body.type_parameters.is_empty() || body.type_parameters.len() != type_args.len() {
        return Ok(());
    }
    let mut closed = Vec::with_capacity(type_args.len());
    for argument in type_args {
        match substitute(argument, names, arguments) {
            Ok(value) => closed.push(value),
            // The only refusal is an unresolved binder, which contributes no layout.
            Err(_) => return Ok(()),
        }
    }
    if !closed_arguments(&closed) {
        return Ok(());
    }
    let key = (identity.clone(), closed.clone());
    if !pending.seen.insert(key) {
        return Ok(());
    }
    pending.pending.push_back(ScheduledFrame {
        body,
        arguments: closed,
        ancestors: ancestors.to_vec(),
        decoration: per_instantiation_binding(module, identity),
    });
    Ok(())
}

/// Lend the per-instance decorator that owns the application's additional checked roles.
pub(crate) fn per_instantiation_binding<'a>(
    module: &'a BodyIrModule,
    identity: &CanonicalSymbolId,
) -> Option<&'a DecoratedBinding> {
    module.decorated_bindings.iter().find(|binding| {
        binding.initialization == DecoratedInitialization::PerInstantiation
            && binding.original_body.canonical.as_ref() == Some(identity)
    })
}

/// Require closed argument trees; native carrier admission validates the remaining type forms.
pub fn closed_arguments(arguments: &[IncanType]) -> bool {
    arguments.iter().all(closed_type)
}

/// Require every structural component to be closed, including borrowed referents and callable inputs and output.
pub fn closed_type(ty: &IncanType) -> bool {
    match ty {
        IncanType::TypeVar(_) | IncanType::SelfType | IncanType::Infer | IncanType::Unknown => false,
        IncanType::Generic { args, .. } => args.iter().all(closed_type),
        IncanType::Tuple(elements) => elements.iter().all(closed_type),
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => closed_type(inner),
        IncanType::NativeArray { element, .. } => closed_type(element),
        IncanType::Function { params, return_type } => {
            params.iter().all(|parameter| closed_type(&parameter.ty)) && closed_type(return_type)
        }
        _ => true,
    }
}

impl<'a> ScheduledFrames<'a> {
    /// Index borrowed declarations on the first generic call and preserve the existing ambiguity rules.
    fn checked_callable_body(
        &mut self,
        module: &'a BodyIrModule,
        identity: &CanonicalSymbolId,
    ) -> Result<Option<&'a Body>, String> {
        let declarations = self.declarations.get_or_insert_with(|| {
            let mut declarations = HashMap::new();
            for body in &module.bodies {
                if let Some(canonical) = &body.canonical {
                    declarations
                        .entry(canonical)
                        .and_modify(|candidate| *candidate = None)
                        .or_insert(Some(body));
                }
            }
            declarations
        });
        match declarations.get(identity) {
            Some(Some(body)) => Ok(Some(body)),
            Some(None) if identity.kind == SemanticSourceTargetKind::Function => {
                Err("unsupported Body IR ambiguous canonical nominal frame".into())
            }
            _ => Ok(None),
        }
    }
}
