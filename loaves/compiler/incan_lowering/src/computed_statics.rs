//! Computed module statics (RFC 052): their initializer names, module initialization keys and frame entry.
//!
//! Legacy declares each computed static as lazily initialized storage and, on entry to every function of the module,
//! forces the module's statics once in declaration order; a computed storage read forces its own static first. A plan
//! keeps the same order: each module with computed statics gets one planned initializer, and every function of the
//! module calls it on entry.

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, ExternalFunction, Function, Local, Operand, OperandKind, PlanType, RvalueKind,
    SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::{
    Body, LinkedStaticAccessors, StaticDeclaration, StaticInitializer, loaf_crate_name,
};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin, canonical_module_identity};

use crate::decorator_caches::DecoratorDeclaration;
use crate::frame::{Builder, literal, temporary, terminate_call};
use crate::plan_indices::plan_index;

const BEGIN_MODULE_INITIALIZATION: &str = "incan_native_runtime::begin_unit_module_initialization";
const END_MODULE_INITIALIZATION: &str = "incan_native_runtime::end_unit_module_initialization";
const FAIL_MODULE_INITIALIZATION: &str = "incan_native_runtime::fail_unit_module_initialization";

/// Report whether a static participates in its declaring module's computed initialization.
pub fn is_computed_static(declaration: &StaticDeclaration) -> bool {
    matches!(declaration.initial, StaticInitializer::Computed(_))
        || linked_static(declaration).is_some_and(|accessors| accessors.initialize_module.is_some())
}

/// Read the producer bindings of this static, when it was supplied by a compiled Loaf publishing native storage.
pub(crate) fn linked_static(declaration: &StaticDeclaration) -> Option<&LinkedStaticAccessors> {
    match &declaration.initial {
        StaticInitializer::Linked(accessors) => Some(accessors),
        _ => None,
    }
}

/// Resolve a recorded crate-relative operation against the exact package that declares its storage.
pub(crate) fn linked_static_item(declaration: &StaticDeclaration, item: &str) -> Option<String> {
    let SymbolOrigin::Package { library, .. } = &declaration.canonical.origin else {
        return None;
    };
    Some(format!("{}::{item}", loaf_crate_name(library)))
}

/// Select the actual guard for a method and record that role directly for the enclosing declaration.
pub(crate) fn guarded_static_call(
    builder: &mut Builder,
    slot: usize,
    method: String,
    mutable: bool,
) -> Result<CalleeKind, String> {
    let callee = declared_static_guard(&builder.program.statics[slot], slot, method.clone(), mutable)?;
    builder.guarded_methods.insert(method);
    Ok(callee)
}

/// Select the cell's native guard with the checked mutability and exact method symbol.
pub(crate) fn declared_static_guard(
    declaration: &StaticDeclaration,
    slot: usize,
    method: String,
    mutable: bool,
) -> Result<CalleeKind, String> {
    let Some(accessors) = linked_static(declaration) else {
        return Ok(CalleeKind::StaticMethod(plan_index(slot), method));
    };
    let guard = accessors
        .guarded
        .as_ref()
        .ok_or("linked static has no producer guard")?;
    let accessor = if mutable {
        guard
            .with_mut
            .as_deref()
            .ok_or("linked static has no exclusive producer guard")?
    } else {
        guard.with_ref.as_str()
    };
    let item = linked_static_item(declaration, accessor).ok_or("linked static has no declaring Loaf")?;
    Ok(CalleeKind::LinkedStaticMethod(item, method))
}

/// The declaring module of a static, read from its canonical identity.
pub fn static_owner(declaration: &StaticDeclaration) -> String {
    canonical_module_identity(&declaration.canonical).unwrap_or_default()
}

/// Name the planned function initializing the statics of module `owner` by the module's stable identity, as other
/// generated names are. A static slot would shift whenever another module gains or loses a static, renaming this
/// initializer under every saved product whose frames enter it.
pub fn module_initializer_name(owner: &str) -> String {
    format!("__incan_init_module_statics_{}", hex::encode(owner.as_bytes()))
}

/// The unit operand of a runtime call that keys a process-wide cell by unit and slot.
///
/// Every unit (a Loaf, or the program) numbers its statics from 0, and the runtime keeps one cell table per carrier
/// for the whole process, so each cell is keyed by its unit and its slot in that unit. The unit is the compiled crate's
/// stable id, which only the native adapter knows: the plan carries 0 here, and the adapter supplies the crate's id as
/// the first argument of every call [`is_unit_keyed_runtime_call`] names.
pub fn unit_operand(span: &SourceSpan) -> Operand {
    literal(Constant::Numeric("0".into(), PlanType::U64), span)
}

/// Whether a runtime call keys a process-wide cell by its first argument, the unit, and its second, a unit-local
/// static slot or module key.
pub fn is_unit_keyed_runtime_call(path: &str) -> bool {
    matches!(
        path,
        BEGIN_MODULE_INITIALIZATION
            | END_MODULE_INITIALIZATION
            | FAIL_MODULE_INITIALIZATION
            | "incan_native_runtime::read_static_bool_in_unit"
            | "incan_native_runtime::write_static_bool_in_unit"
            | "incan_native_runtime::read_static_float_in_unit"
            | "incan_native_runtime::write_static_float_in_unit"
            | "incan_native_runtime::read_static_int_in_unit"
            | "incan_native_runtime::write_static_int_in_unit"
            | "incan_native_runtime::read_static_int_set_in_unit"
            | "incan_native_runtime::write_static_int_set_in_unit"
            | "incan_native_runtime::read_static_text_in_unit"
            | "incan_native_runtime::write_static_text_in_unit"
            | "incan_native_runtime::read_static_text_int_dict_in_unit"
            | "incan_native_runtime::write_static_text_int_dict_in_unit"
    )
}

#[cfg(test)]
mod unit_key_tests {
    use super::is_unit_keyed_runtime_call;

    /// The adapter injects a unit ID only when a call names a candidate runtime entry point.
    #[test]
    fn only_unit_keyed_runtime_calls_take_the_unit() {
        assert!(is_unit_keyed_runtime_call(
            "incan_native_runtime::read_static_int_in_unit"
        ));
        assert!(is_unit_keyed_runtime_call(
            "incan_native_runtime::write_static_text_int_dict_in_unit"
        ));
        assert!(is_unit_keyed_runtime_call(
            "incan_native_runtime::begin_unit_module_initialization"
        ));
        assert!(is_unit_keyed_runtime_call(
            "incan_native_runtime::end_unit_module_initialization"
        ));
        assert!(is_unit_keyed_runtime_call(super::FAIL_MODULE_INITIALIZATION));
        assert!(!is_unit_keyed_runtime_call("incan_native_runtime::read_static_int"));
        assert!(!is_unit_keyed_runtime_call(
            "incan_native_runtime::begin_module_initialization"
        ));
        assert!(!is_unit_keyed_runtime_call("incan_native_runtime::read_line"));
        assert!(!is_unit_keyed_runtime_call("caselib::read_static_int_in_unit"));
    }
}

#[cfg(test)]
mod initializer_tests {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind, Unwind, source_span};

    use super::{BEGIN_MODULE_INITIALIZATION, FAIL_MODULE_INITIALIZATION, ModuleInitializer};

    /// Each forced static of the claimed frame unwinds into one cleanup block that releases the claim and resumes.
    #[test]
    fn a_claimed_initializer_releases_its_claim_when_a_static_unwinds() {
        let function = ModuleInitializer::checked("beta", 7, &[3, 4], &source_span("beta.incn", 1, 1))
            .lower()
            .expect("the initializer claims its header protocol");
        let call = |index: usize| match &function.blocks[index].terminator.kind {
            TerminatorKind::Call(callee, _, _, target, unwind) => Some((callee.kind.clone(), *target, unwind.clone())),
            _ => None,
        };
        let release = function.blocks.len() - 2;
        let release_at = i64::try_from(release).unwrap_or(i64::MAX);
        for index in [4, 5] {
            assert!(matches!(
                call(index),
                Some((CalleeKind::StaticForce(_), _, Unwind::Cleanup(cleanup))) if cleanup == release_at
            ));
        }
        assert!(matches!(
            call(2),
            Some((CalleeKind::External(path), 3, Unwind::Continue)) if path == BEGIN_MODULE_INITIALIZATION
        ));
        assert!(matches!(
            call(release),
            Some((CalleeKind::External(path), resume, Unwind::Terminate))
                if path == FAIL_MODULE_INITIALIZATION && resume == release_at + 1
        ));
        assert!(function.blocks[release].cleanup && function.blocks[release + 1].cleanup);
        assert!(function.blocks[release + 1].terminator.kind == TerminatorKind::UnwindResume);
    }

    /// The initializer body calls the claim protocol its header declared, never a path chosen while lowering.
    #[test]
    fn the_initializer_calls_the_protocol_its_header_declares() {
        let mut initializer = ModuleInitializer::checked("gamma", 3, &[], &source_span("gamma.incn", 1, 1));
        for (position, declaration) in initializer.protocol.iter_mut().enumerate() {
            declaration.path = format!("selected::claim_{position}");
        }
        let function = initializer.lower().expect("the initializer claims its header protocol");
        let paths: Vec<_> = function
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call(callee, ..) => match &callee.kind {
                    CalleeKind::External(path) => Some(path.as_str()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(paths, ["selected::claim_0", "selected::claim_1", "selected::claim_2"]);
    }
}

/// A checked module enters its own initializer or the one published by its declaring Loaf.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum ModuleInitializationCall {
    Local(String),
    Linked(String),
}

impl ModuleInitializationCall {
    /// Lend the linked initializer's ABI before any body that enters it opens.
    pub(crate) fn external(&self, span: &SourceSpan) -> Option<ExternalFunction> {
        let Self::Linked(path) = self else { return None };
        Some(linked_initializer(path, span))
    }

    /// Invoke the already selected initializer once at this entry or guarded storage operation, through the same
    /// declaration the entering frame's linkage roster holds.
    pub(crate) fn emit(&self, builder: &mut Builder, span: &SourceSpan) -> Result<(), String> {
        let output = temporary(builder, PlanType::Unit, span);
        match self {
            Self::Local(name) => {
                terminate_call(builder, CalleeKind::Planned(name.clone()), Vec::new(), output, span);
                Ok(())
            }
            Self::Linked(path) => {
                let initializer = builder.claim_declared(linked_initializer(path, span), span)?;
                initializer.emit(builder, Vec::new(), output, span)
            }
        }
    }
}

/// The producer's published module initializer, entered with no inputs.
fn linked_initializer(path: &str, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: path.to_owned(),
        type_arguments: Vec::new(),
        parameters: Vec::new(),
        return_type: PlanType::Unit,
        span: span.clone(),
    }
}

/// Enter the declaring module's initialization before accessing its guarded statics.
pub fn initialize_module_statics(builder: &mut Builder, owner: &str, span: &SourceSpan) -> Result<(), String> {
    match builder.program.initializers.entry(owner).cloned() {
        Some(initializer) => initializer.emit(builder, span),
        None => Ok(()),
    }
}

/// Report whether a body initializes its module's statics on entry: every function and method does, as in legacy,
/// but a computed static's or constant's own initializer does not, because the module's initialization is what runs
/// it.
pub fn enters_module_initialization(body: &Body) -> bool {
    match &body.canonical {
        Some(identity) => {
            identity.kind != SemanticSourceTargetKind::Static && identity.kind != SemanticSourceTargetKind::Const
        }
        None => true,
    }
}

/// Keep computed values and literal collections in guarded cells without making literals effectful.
pub fn has_native_static_cell(declaration: &StaticDeclaration) -> bool {
    declaration.initial.is_literal_collection()
        || matches!(declaration.initial, StaticInitializer::Computed(_))
        || linked_static(declaration).is_some_and(|accessors| accessors.guarded.is_some())
}

/// Identify a checked static binding without a source offset or a position in the joined storage table.
pub(crate) fn static_binding_suffix(declaration: &StaticDeclaration, decorated: &[DecoratorDeclaration]) -> String {
    let owner = hex::encode(static_owner(declaration));
    let binding = hex::encode(&declaration.canonical.declaration_name);
    let mut name = format!("_{owner}_{binding}");
    if matches!(
        declaration.canonical.kind,
        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property
    ) && let Some(component) = decorated
        .iter()
        .find(|bound| bound.canonical.as_ref() == Some(&declaration.canonical))
        .and_then(|bound| bound.binding_component.as_deref())
    {
        name.push_str(component);
    }
    name
}

/// Name the planned function computing a checked static's first value, independently of cell placement.
pub(crate) fn static_initializer_name(declaration: &StaticDeclaration, decorated: &[DecoratorDeclaration]) -> String {
    format!("__incan_static_init{}", static_binding_suffix(declaration, decorated))
}

/// The native claims that guard ordered initialization and settle its success or unwind, in that order.
fn module_initialization_externals(span: &SourceSpan) -> [ExternalFunction; 3] {
    [
        (BEGIN_MODULE_INITIALIZATION, PlanType::Bool),
        (END_MODULE_INITIALIZATION, PlanType::Unit),
        (FAIL_MODULE_INITIALIZATION, PlanType::Unit),
    ]
    .map(|(path, return_type)| ExternalFunction {
        path: path.into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::U64, PlanType::Int],
        return_type,
        span: span.clone(),
    })
}

/// One initializer call, with the unwind edge determined by whether this frame holds the module claim.
fn initializer_call(
    kind: CalleeKind,
    operands: Vec<Operand>,
    destination: i64,
    target: i64,
    unwind: Unwind,
    span: &SourceSpan,
) -> TerminatorKind {
    TerminatorKind::Call(
        Callee {
            kind,
            span: span.clone(),
        },
        operands,
        plan_place(destination, span),
        target,
        unwind,
    )
}

/// A module's once-only initialization order, fixed by its checked static declarations, and the runtime claim
/// protocol selected with it: begin, end and fail, in that order.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ModuleInitializer {
    name: String,
    key: i64,
    forced: Vec<i64>,
    span: SourceSpan,
    protocol: [ExternalFunction; 3],
}

impl ModuleInitializer {
    /// Claim the already selected guarded cells in the module's checked declaration order.
    pub(crate) fn checked(owner: &str, key: i64, forced: &[i64], span: &SourceSpan) -> Self {
        Self {
            name: module_initializer_name(owner),
            key,
            forced: forced.to_vec(),
            span: span.clone(),
            protocol: module_initialization_externals(span),
        }
    }

    /// Lend the runtime claim declarations this initializer's body calls, for its unit's linkage roster.
    pub(crate) fn externals(&self) -> &[ExternalFunction] {
        &self.protocol
    }

    /// Lend the initializer's entry ABI without opening any storage computation.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &[],
            yield_parameter: None,
            return_type: &PlanType::Unit,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Emit the module initializer from its checked cell order and reentrant claim protocol.
    ///
    /// 1. Fast-path completed modules and wait for an owner from another thread.
    /// 2. Use the runtime claim to force computed statics once in declaration order.
    /// 3. Publish completion after the last cell, or release waiters before resuming the original panic.
    pub(crate) fn lower(self) -> Result<Function, String> {
        let Self {
            name,
            key,
            forced,
            span,
            protocol,
        } = self;
        let span = &span;
        let issued = crate::operation_cursor::OperationCursor::from_header(&protocol)?;
        let [begin, end, fail] = &protocol;
        let runtime = |declaration, destination, target, unwind| {
            let operands = vec![unit_operand(span), literal(Constant::Int(key), span)];
            issued.claim_header(declaration, span)?.terminator(
                operands,
                plan_place(destination, span),
                target,
                unwind,
                span,
            )
        };
        // 1. Completed modules return after a single native atomic load.
        let done = 4 + plan_index(forced.len()) + 2;
        let failed = done + 1;
        let probe = initializer_call(
            CalleeKind::ModuleInitialized(key),
            Vec::new(),
            1,
            1,
            Unwind::Continue,
            span,
        );
        let claim = runtime(begin, 1, 3, Unwind::Continue)?;
        let claimed = || Operand {
            kind: OperandKind::Copy(plan_place(1, span)),
            span: span.clone(),
        };
        let mut blocks = vec![
            plan_block(Vec::new(), probe, span),
            plan_block(Vec::new(), TerminatorKind::SwitchBool(claimed(), 2, done), span),
            plan_block(Vec::new(), claim, span),
            plan_block(Vec::new(), TerminatorKind::SwitchBool(claimed(), done, 4), span),
        ];
        // 2. The claimed frame forces each cell in declaration order.
        for (index, slot) in forced.iter().enumerate() {
            let force = initializer_call(
                CalleeKind::StaticForce(*slot),
                Vec::new(),
                2,
                5 + plan_index(index),
                Unwind::Cleanup(failed),
                span,
            );
            blocks.push(plan_block(Vec::new(), force, span));
        }
        let complete = runtime(end, 2, done - 1, Unwind::Continue)?;
        blocks.push(plan_block(Vec::new(), complete, span));
        // 3. Publish completion only after every static and the runtime completion record succeed.
        let publish = initializer_call(
            CalleeKind::ModuleComplete(key),
            Vec::new(),
            2,
            done,
            Unwind::Continue,
            span,
        );
        blocks.push(plan_block(Vec::new(), publish, span));
        let unit = plan_assign(
            plan_place(0, span),
            RvalueKind::Use(literal(Constant::Unit, span)),
            span,
        );
        blocks.push(plan_block(vec![unit], TerminatorKind::Return, span));
        let failure = runtime(fail, 2, failed + 1, Unwind::Terminate)?;
        let mut failure = plan_block(Vec::new(), failure, span);
        failure.cleanup = true;
        blocks.push(failure);
        let mut resume = plan_block(Vec::new(), TerminatorKind::UnwindResume, span);
        resume.cleanup = true;
        blocks.push(resume);
        let local = |ty: PlanType| Local { ty, span: span.clone() };
        Ok(Function::new(
            name,
            Vec::new(),
            PlanType::Unit,
            vec![local(PlanType::Unit), local(PlanType::Bool), local(PlanType::Unit)],
            blocks,
            span.clone(),
        ))
    }
}
