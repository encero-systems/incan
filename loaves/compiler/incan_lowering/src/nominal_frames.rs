//! Checked callable frames that contribute nominal layouts without adding executable bodies.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    ArgumentElement, Block, Body, BodyIrModule, CallableTarget, Callee, Constant, DecoratedBinding,
    DecoratedInitialization, LocalOrigin, MethodTarget, Operand, Place, ScopeId, Statement, StaticInitializer,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin};
pub(crate) use internal_models_native::namespace_nominal_records::SelectedMember;
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, CloneCallFacts, ClosureBranch, CollectionCallFacts, ExternalUseOrder, FrameFormatFacts,
    FrameMemberRead, FrameMemberReceiver, FrameStorageFacts, NativeCallFacts, NominalFrameFacts, OwnedCloneFacts,
    StaticMethodFacts,
};

use crate::frame_storage_inputs::{FrameStorageProjection, visit_frame_statements};
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_records::{RecordedLayouts, RecordedNominalFrame};
use crate::type_parameters::{
    UNBOUND_TYPE_PARAMETER, indexed_associated_type_arguments, instantiated_layout_types, substitute,
};

mod calls;
use calls::{GenericCall, visit_nominal_calls};

#[path = "closure_frame_facts.rs"]
mod closure_frames;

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
    pub fn retain_called_members(&self, selected: &mut Vec<SelectedMember>) {
        match self {
            Self::Projected(_, facts) | Self::Instantiated { facts: Some(facts), .. } => {
                for member in &facts.demands.members {
                    let receiver = match &member.receiver {
                        FrameMemberReceiver::Local(index) => self.local_type(*index),
                        FrameMemberReceiver::Token(ty) => ty,
                    };
                    retain_member(&member.target, receiver, selected);
                }
            }
            Self::Authored(body) | Self::Instantiated { template: body, .. } => {
                let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, args, _| {
                    retain_member_call(self, callee, args, selected);
                    Ok(())
                });
            }
        }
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
        body,
        None,
        &FrameStorageFacts::default(),
        |input, start| {
            if let DeclaredFrameInput::Runtime(path) = input {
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
    /// An exact checked call whose linkage can depend on its destination and argument contract.
    Call(&'a Callee, &'a [ArgumentElement], Option<&'a Place>),
    /// Checked inputs assigned to a canonical constructor's fields.
    Constructor(NativeCallFacts),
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
    /// Path of one directly selected, named Rust constant operand.
    RustItem(&'a str),
}

/// A checked source visitor whose conditional path lends helper identity without retaining the block.
type StatementSites<'body, 'visit> = dyn FnMut(usize, &'body Statement, &[ClosureBranch]) + 'visit;

/// The conditional path shared by reached statements in one checked callable.
struct ReachedSites<'body, 'visit> {
    branches: Vec<ClosureBranch>,
    visit: &'visit mut StatementSites<'body, 'visit>,
}

/// Project the native dependencies selected by checked statements, including their operand preparation.
pub(crate) fn visit_declared_inputs<'a, 'visit>(
    declarations: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    body: &'a Body,
    generator: Option<bool>,
    storage: &FrameStorageFacts,
    mut visit: impl FnMut(DeclaredFrameInput<'a>, usize),
    reached: Option<&'visit mut StatementSites<'a, 'visit>>,
) {
    let generator = generator.map_or_else(std::cell::OnceCell::new, std::cell::OnceCell::from);
    let mut reached = reached.map(|visit| ReachedSites {
        branches: Vec::new(),
        visit,
    });
    let mut cursors = BTreeMap::new();
    visit_block(
        body,
        &body.block.stmts,
        Some(body.block.scope),
        false,
        &mut false,
        &mut |statement, nested_callable| {
            let start = statement.span.start;
            if !nested_callable {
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
            if let Some(method) = crate::frame_collection_methods::checked_collection_method(statement) {
                visit(DeclaredFrameInput::Collection(method), start);
            }
            if let Some(read) = crate::frame_carrier_methods::checked_carrier_read(statement) {
                visit(DeclaredFrameInput::Collection(read), start);
            }
            if let Some(comparison) = crate::frame_comparisons::checked_comparison(body, statement) {
                visit(DeclaredFrameInput::Collection(comparison), start);
            }
            if let Some(builtin) = crate::frame_sequence_builtins::checked_sequence_builtin(statement) {
                visit(DeclaredFrameInput::Collection(builtin), start);
            }
            if let Some(snapshot) =
                crate::frame_sequence_builtins::checked_frozen_cursor(body, statement, &storage.polls)
            {
                visit(DeclaredFrameInput::Collection(snapshot), start);
            }
            crate::frame_sequence_reads::visit_sequence_reads(body, statement, |read| {
                visit(DeclaredFrameInput::Collection(read), start);
            });
            if let Some(call) = crate::frame_collection_uses::checked_hash_literal(statement) {
                visit(DeclaredFrameInput::Collection(call), start);
            }
            if let Some(constructor) = crate::frame_source_operands::checked_constructor_inputs(statement) {
                visit(DeclaredFrameInput::Constructor(constructor), start);
            }
            if let Some(list) =
                crate::frame_collection_uses::checked_collection_call(body, statement, &storage.taking, &mut cursors)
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
                if !nested_callable
                    && let Some(method) = crate::frame_static_methods::checked_static_method(callee, args, start)
                {
                    visit(DeclaredFrameInput::StaticMethod(method), start);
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
                crate::runtime_calls::visit_checked_call_facades(body, callee, args, |path| {
                    visit(DeclaredFrameInput::Runtime(path), start);
                });
                if let Some(clone) = crate::frame_clone_uses::checked_clone(callee, args, start) {
                    visit(DeclaredFrameInput::Clone(clone), start);
                }
                visit(DeclaredFrameInput::Call(callee, args, destination.as_ref()), start);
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
                crate::runtime_calls::visit_checked_text_facades(body, &statement.kind, &storage.polls, |path| {
                    visit(DeclaredFrameInput::Runtime(path), start);
                });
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
        &mut |statement, nested_callable| {
            if !nested_callable {
                crate::frame_format_uses::visit_format_uses(owner, statement, |format| formats.push(format));
            }
        },
        None,
    );
    formats
}

/// Project literal branches, runtime branches and authorized unsafe regions before opening another executable.
/// A stopped branch contributes no following statements. A region whose lowering is not yet projected stops here.
fn visit_block<'a>(
    frame: &Body,
    statements: &'a [Statement],
    scope: Option<ScopeId>,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut dyn FnMut(&'a Statement, bool),
    mut reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    use incan_semantics_core::body_ir::{AssertionKind, Rvalue, StatementKind, TryErrorRouting};

    for (position, statement) in statements.iter().enumerate() {
        if let Some(sites) = reached.as_deref_mut() {
            (sites.visit)(position, statement, &sites.branches);
        }
        match &statement.kind {
            StatementKind::Call {
                callee: Callee::CheckedForeign(_),
                ..
            } if !inside_unsafe => return false,
            StatementKind::If {
                cond: Operand::Constant(Constant::Bool(taken)),
                then_block,
                else_block,
            } => {
                let selected = if *taken { Some(then_block) } else { else_block.as_ref() };
                let branch = ClosureBranch {
                    statement: position,
                    is_else: !*taken,
                };
                if selected.is_some_and(|body| {
                    !visit_conditional_branch(
                        frame,
                        body,
                        inside_unsafe,
                        loop_exit,
                        visit,
                        reached.as_deref_mut(),
                        branch,
                    )
                }) {
                    return false;
                }
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                let then_falls_through = visit_conditional_branch(
                    frame,
                    then_block,
                    inside_unsafe,
                    loop_exit,
                    visit,
                    reached.as_deref_mut(),
                    ClosureBranch {
                        statement: position,
                        is_else: false,
                    },
                );
                let else_falls_through = else_block.as_ref().is_none_or(|body| {
                    visit_conditional_branch(
                        frame,
                        body,
                        inside_unsafe,
                        loop_exit,
                        visit,
                        reached.as_deref_mut(),
                        ClosureBranch {
                            statement: position,
                            is_else: true,
                        },
                    )
                });
                if !then_falls_through && !else_falls_through {
                    return false;
                }
            }
            StatementKind::UnsafeRegion { acknowledgment, body } => {
                let Ok(owner) = crate::classes::body_module_identity(frame) else {
                    return false;
                };
                if Some(body.scope) != scope
                    || !acknowledgment.matches_region(&owner, &statement.span, body.scope)
                    || !visit_region(frame, body, true, loop_exit, visit)
                {
                    return false;
                }
            }
            StatementKind::Loop { body } => {
                let mut exits = false;
                visit_region(frame, body, inside_unsafe, &mut exits, visit);
                if !exits {
                    return false;
                }
            }
            StatementKind::Break { value: None } => {
                *loop_exit = true;
                return false;
            }
            StatementKind::IterNext { .. } => {
                // Polling falls through on a value and selects the enclosing loop's exit on exhaustion.
                *loop_exit = true;
                visit(statement, false);
            }
            StatementKind::Assign {
                rvalue: Rvalue::Closure { body, .. },
                ..
            } => {
                // A lifted closure owns its control flow and keeps the containing frame's checked local IDs.
                // Its direct native selections must be declared before the lifted evaluator is opened.
                visit_block(
                    frame,
                    &body.stmts,
                    None,
                    false,
                    &mut false,
                    &mut |statement, _| match &statement.kind {
                        StatementKind::Call { callee, args, .. }
                            if selected_native_call(callee, args).is_some()
                                || crate::strings::CheckedTextHelper::for_call(callee, args).is_some() =>
                        {
                            visit(statement, true);
                        }
                        StatementKind::Assign {
                            rvalue: Rvalue::Format(_) | Rvalue::Use(_),
                            ..
                        } => visit(statement, true),
                        _ => {}
                    },
                    None,
                );
            }
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                visit(statement, false);
                if !visit_match_arms(frame, arms, scope, inside_unsafe, loop_exit, visit) {
                    return false;
                }
            }
            StatementKind::Assign {
                rvalue: Rvalue::Generator { .. },
                ..
            } => return false,
            StatementKind::Call { .. }
            | StatementKind::Assign { .. }
            | StatementKind::Drop { .. }
            | StatementKind::Expr { .. } => visit(statement, false),
            StatementKind::TryPropagate {
                error_routing:
                    TryErrorRouting::SameType { .. }
                    | TryErrorRouting::ConversionRequired {
                        source_error_type: IncanType::Primitive(IncanPrimitiveType::FrozenStr),
                        destination_error_type: IncanType::Primitive(IncanPrimitiveType::Str),
                    },
                ..
            } => {
                visit(statement, false);
            }
            StatementKind::Assert {
                kind: AssertionKind::Condition { cond },
                ..
            } => {
                visit(statement, false);
                if matches!(cond, Operand::Constant(Constant::Bool(false))) {
                    return false;
                }
            }
            StatementKind::Return { .. } => {
                visit(statement, false);
                return false;
            }
            _ => return false,
        }
    }
    true
}

/// Visit each emitted arm's guard before its body and continue only if an arm reaches the join.
fn visit_match_arms<'a>(
    frame: &Body,
    arms: &'a [incan_semantics_core::body_ir::MatchArm],
    scope: Option<ScopeId>,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut dyn FnMut(&'a Statement, bool),
) -> bool {
    let mut reaches_join = false;
    for arm in arms {
        if arm.guard.is_some() && !visit_block(frame, &arm.guard_stmts, scope, inside_unsafe, loop_exit, visit, None) {
            return false;
        }
        reaches_join |= visit_block(frame, &arm.body_stmts, scope, inside_unsafe, loop_exit, visit, None);
    }
    reaches_join
}

/// Carry the declaring statement and arm through a branch in the same order used to emit its bodies.
fn visit_conditional_branch<'a>(
    frame: &Body,
    block: &'a Block,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut dyn FnMut(&'a Statement, bool),
    reached: Option<&mut ReachedSites<'a, '_>>,
    branch: ClosureBranch,
) -> bool {
    let Some(sites) = reached else {
        return visit_region(frame, block, inside_unsafe, loop_exit, visit);
    };
    sites.branches.push(branch);
    let falls_through = visit_block(
        frame,
        &block.stmts,
        Some(block.scope),
        inside_unsafe,
        loop_exit,
        visit,
        Some(&mut *sites),
    );
    sites.branches.pop();
    falls_through
}

/// Lend each normalized branch or authorized region its own checked lexical scope.
fn visit_region<'a>(
    frame: &Body,
    block: &'a Block,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut dyn FnMut(&'a Statement, bool),
) -> bool {
    visit_block(
        frame,
        &block.stmts,
        Some(block.scope),
        inside_unsafe,
        loop_exit,
        visit,
        None,
    )
}

/// Select the checked native dependency independently of its executable operands.
pub(crate) fn native_call(
    callee: &Callee,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let (target, arguments, receiver) = selected_native_call(callee, args)?;
    let operands = match callee {
        Callee::Function(CallableTarget::Named(call)) if matches!(target.origin, SymbolOrigin::RustCrate(_)) => {
            crate::frame_native_operands::checked_native_operands(&call.binding, args)
        }
        Callee::Function(CallableTarget::Named(call)) if direct_source_operands(call) => {
            crate::frame_native_operands::checked_native_operands(&call.binding, args)
                .into_iter()
                .filter(|input| {
                    matches!(input.value, CheckedTextInput::Local { .. })
                        || matches!(
                            input.access,
                            internal_models_native::namespace_nominal_records::CheckedOperandAccess::BytesLiteral { .. }
                        )
                })
                .collect()
        }
        _ => Vec::new(),
    };
    if matches!(target.origin, SymbolOrigin::Module(_)) && operands.is_empty() {
        return None;
    }
    Some(NativeCallFacts {
        target: target.clone(),
        arguments: arguments.to_vec(),
        receiver,
        result: destination.and_then(whole_slot),
        operands,
        start,
    })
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
        Callee::Method(call) => (call.canonical.as_ref()?, &[][..], Some(compiled_receiver(call, args)?)),
        _ => return None,
    };
    Some((target, arguments, receiver))
}

/// Lend checked positional storage for an ordinary source call with every input supplied.
fn direct_source_operands(call: &incan_semantics_core::body_ir::NamedCallableTarget) -> bool {
    call.canonical.as_ref().is_some_and(|identity| {
        matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
            && identity.kind == SemanticSourceTargetKind::Function
    }) && call.builtin.is_none()
        && call.receiver_type.is_none()
        && call.binding.slot_arguments().is_some()
        && !crate::call_arguments::has_defaulted_slots(&call.binding)
}

/// Lend the whole receiver eligible to call a compiled method with its original declaration ABI.
fn compiled_receiver(call: &MethodTarget, args: &[ArgumentElement]) -> Option<usize> {
    let identity = call.canonical.as_ref()?;
    if !matches!(identity.origin, SymbolOrigin::Package { .. })
        || call.operation.is_some()
        || call.intrinsic_carrier.is_some()
        || call.loaf_trait.is_some()
        || call.native_trait_delegation.is_some()
        || !call.type_args.is_empty()
    {
        return None;
    }
    let Operand::Place(read) = args.first()?.as_one()? else {
        return None;
    };
    whole_slot(&read.place)
}

/// Keep only a plain local's declaration index, independently of any projected storage.
pub(crate) fn whole_slot(place: &Place) -> Option<usize> {
    place
        .projection
        .is_empty()
        .then_some(place.local_id()?)
        .map(|local| local.index())
}

/// Keep one positioned source fact per unambiguous owner above the executable frame's statement boundary.
pub fn namespace_nominal_frames(module: &BodyIrModule) -> Vec<NominalFrameFacts> {
    let mut declarations = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (body, role) in module.executable_roles() {
        if role == CheckedBodyRole::Callable
            && let Some(identity) = &body.canonical
        {
            declarations
                .entry(identity)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
        if records_nominal_frame(body) {
            owners
                .entry(role.record_owner(&body.direct_call_id))
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
    }
    owners
        .into_iter()
        .filter_map(|(owner, body)| {
            let body = body?;
            let mut generic_calls = Vec::new();
            let mut member_reads = Vec::new();
            let mut runtime_calls = Vec::new();
            let mut foreign_calls = Vec::new();
            let mut field_tables = Vec::new();
            let mut native_calls = Vec::new();
            let mut collection_calls = Vec::new();
            let mut clone_calls = Vec::new();
            let mut formats = Vec::new();
            let mut owned_clones = Vec::new();
            let mut static_methods = Vec::new();
            let mut rust_items = Vec::new();
            let mut external_order = Vec::new();
            let mut last_external_start = None;
            let mut nonlexical_external_order = false;
            let mut order_external = |order, start| {
                if last_external_start.is_some_and(|last| last > start) {
                    nonlexical_external_order = true;
                }
                last_external_start = Some(start);
                external_order.push(order);
            };
            let mut callables = closure_frames::Projection::default();
            let mut storage = FrameStorageProjection::default();
            let generator = body.is_generator();
            let mut project_statement = |statement: &incan_semantics_core::body_ir::Statement| {
                storage.observe(body, &statement.kind);
                if let incan_semantics_core::body_ir::StatementKind::Call { callee, args, .. } = &statement.kind {
                    if let Some(read) = member_read(callee, args) {
                        member_reads.push(read);
                    }
                    if let Some(call) = GenericCall::from_callee(callee) {
                        generic_calls.push(call.record());
                    }
                }
                Ok::<_, Infallible>(())
            };
            let _ = visit_frame_statements(&body.block.stmts, &mut project_statement);
            let storage = storage.finish();
            let mut visit_statement = |position, statement: &Statement, branches: &[ClosureBranch]| {
                if !generator && !body.is_async {
                    callables.observe(body, statement, position, branches);
                }
            };
            visit_declared_inputs(
                |identity| declarations.get(identity).copied().flatten(),
                body,
                Some(generator),
                &storage,
                |input, start| match input {
                    DeclaredFrameInput::Runtime(path) => {
                        runtime_calls.push((path.to_owned(), start));
                        order_external(ExternalUseOrder::Runtime, start);
                    }
                    DeclaredFrameInput::Collection(call) => {
                        collection_calls.push(call);
                        order_external(ExternalUseOrder::Collection, start);
                    }
                    DeclaredFrameInput::Clone(call) => clone_calls.push(call),
                    DeclaredFrameInput::Format(format) => formats.push(format),
                    DeclaredFrameInput::OwnedClone(clone) => {
                        order_external(ExternalUseOrder::OwnedClone, start);
                        owned_clones.push(clone);
                    }
                    DeclaredFrameInput::StaticMethod(call) => static_methods.push(call),
                    DeclaredFrameInput::RustItem(path) => {
                        if !rust_items.iter().any(|item| item == path) {
                            rust_items.push(path.to_owned());
                        }
                    }
                    DeclaredFrameInput::Constructor(call) => {
                        order_external(ExternalUseOrder::Native, start);
                        native_calls.push(call);
                    }
                    DeclaredFrameInput::Call(callee, args, destination) => {
                        match checked_native_use(callee, args) {
                            Some(FrameNativeUse::Foreign(target)) => foreign_calls.push((target.clone(), start)),
                            Some(FrameNativeUse::FieldTable(target)) => field_tables.push((target.clone(), start)),
                            Some(
                                FrameNativeUse::Clone(_)
                                | FrameNativeUse::Format(_)
                                | FrameNativeUse::OwnedClone(_)
                                | FrameNativeUse::StaticMethod(_),
                            )
                            | None => {}
                        }
                        if let Some(call) = native_call(callee, args, destination, start) {
                            native_calls.push(call);
                            order_external(ExternalUseOrder::Native, start);
                        }
                    }
                },
                Some(&mut visit_statement),
            );
            if collection_calls.is_empty() && owned_clones.is_empty() && !nonlexical_external_order {
                external_order.clear();
            }
            Some(NominalFrameFacts {
                owner: owner.into_owned(),
                canonical: body.canonical.clone()?,
                local_count: body.locals.len(),
                generic_calls,
                demands: internal_models_native::namespace_nominal_records::FrameDemandFacts {
                    generator,
                    receiver_aliases: crate::class_inheritance::receiver_alias_edges(body),
                    carriers: crate::carrier_reads::record_carrier_reads(body, &storage.taking),
                    members: member_reads,
                    runtime_calls,
                    foreign_calls,
                    field_tables,
                    closures: callables.closures,
                    callable_arguments: callables.arguments,
                    native_calls,
                    collection_calls,
                    clone_calls,
                    formats,
                    owned_clones,
                    static_methods,
                    rust_items,
                    external_order,
                    storage,
                },
            })
        })
        .collect()
}

/// Capture the same selected receiver input in a form that can be resolved after specialization.
fn member_read(callee: &Callee, args: &[ArgumentElement]) -> Option<FrameMemberRead> {
    let Callee::Method(target) = callee else { return None };
    let ArgumentElement::One(operand) = args.first()? else {
        return None;
    };
    let receiver = match operand {
        Operand::Constant(Constant::TypeToken(ty)) => FrameMemberReceiver::Token(ty.clone()),
        Operand::Place(read) if read.place.projection.is_empty() => {
            FrameMemberReceiver::Local(read.place.local_id()?.index())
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
    selected: &mut Vec<SelectedMember>,
) {
    if let Callee::Method(target) = callee
        && let Some(first) = args.first()
    {
        collect_member_target(body, target, first, selected);
    }
}

/// Record a method target's canonical identity with the receiver type its first argument proves, once per identity and
/// receiver; an unproven receiver or a target without an identity adds nothing.
fn collect_member_target(
    body: &NominalFrame<'_>,
    target: &MethodTarget,
    argument: &ArgumentElement,
    selected: &mut Vec<SelectedMember>,
) {
    let Some(receiver) = selected_receiver_type(body, argument) else {
        return;
    };
    if let Some(identity) = &target.canonical {
        retain_member(identity, &receiver, selected);
    }
}

/// A checked local receiver or static type token; projected receivers grant no unproven owner.
fn selected_receiver_type(body: &NominalFrame<'_>, argument: &ArgumentElement) -> Option<IncanType> {
    match argument {
        ArgumentElement::One(value) => selected_operand_type(body, value),
        _ => None,
    }
}

/// The type an operand proves: a type token's represented type or an unprojected local's checked type; other constants
/// and projected places prove none.
fn selected_operand_type(body: &NominalFrame<'_>, value: &Operand) -> Option<IncanType> {
    match value {
        Operand::Constant(Constant::TypeToken(ty)) => Some(ty.clone()),
        Operand::Constant(_) => None,
        Operand::Place(read) => {
            if !read.place.projection.is_empty() {
                return None;
            }
            read.place
                .local_id()
                .map(|local| body.local_type(local.index()).clone())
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

/// A checked direct function application that needs no separate callable-storage selection.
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
            && identity.kind == SemanticSourceTargetKind::Function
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
        decoration: module.decorated_bindings.iter().find(|binding| {
            binding.initialization == DecoratedInitialization::PerInstantiation
                && binding.original_body.canonical.as_ref() == Some(identity)
        }),
    });
    Ok(())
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
