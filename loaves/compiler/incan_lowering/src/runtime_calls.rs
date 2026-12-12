//! Bind runtime operations to authenticated compiled frames or ordinary governed body instances.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use incan_lang::lang::builtins::BuiltinFnId;
use incan_mir_plan_native::{
    CalleeKind, EnumDeclaration, ExternalFunction, Function, FunctionSlot, PlanType, SourceSpan, TerminatorKind,
    source_span,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, CallableTarget, Callee as CheckedCallee, Constant, HelperOp, Operand,
    TypedNumericConstant,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SymbolOrigin};

use crate::body_index::BodyIndex;
use crate::classes::function_name;
use crate::frame_instances::merge_externals;
use crate::frame_runtime::{
    FrameRuntimeCall, MAKE_CODED_VALIDATION_ERROR, MAKE_VALIDATION_ERROR, PRINTLN_TEXT, ScalarFormatter,
    VALIDATE_NEWTYPE_CONSTRAINT, VALIDATE_RANGE,
};
use crate::function_frames::{frame_parameter_type, frame_parameter_type_for_frame};
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::{NominalInstance, retain_frame_nominals};
use crate::numerics::numeric_type;
use crate::options::retain_instance_carriers;
use crate::plan_indices::plan_index;
use crate::program_context::{ProgramContext, retain_nominal_tables};
use crate::runtime_arguments::{RuntimeTypes, runtime_argument};
use crate::runtime_frames::RuntimeAdapter;
use crate::runtime_futures::retain_runtime_future_instances;
use crate::runtime_requirements::RuntimeRequirement;
use crate::strings::CheckedTextHelper;
use crate::text_primitives::{checked_text_primitives, codec_literal_count};
use crate::type_parameters::{Instance, instantiate_declaration, request_instance};
use crate::types::primitive_type;
use crate::unions::collect_unions;

/// Runtime facade declarations captured before executable frames are opened.
#[derive(Clone, Debug, Default)]
pub(crate) struct RuntimeDeclarations {
    facades: BTreeMap<String, Result<usize, FacadeConflict>>,
    compiled: BTreeMap<CanonicalSymbolId, Vec<usize>>,
}

#[derive(Clone, Copy, Debug)]
enum FacadeConflict {
    Owner,
    Ambiguous,
}

impl RuntimeDeclarations {
    /// Index only declarations under an admitted runtime package. Defer a malformed binding's refusal
    /// until a checked operation selects its path.
    pub(crate) fn new(module: &BodyIrModule) -> Self {
        let mut facades: BTreeMap<String, Result<usize, FacadeConflict>> = BTreeMap::new();
        for (position, binding) in module.runtime_callable_bindings.iter().enumerate() {
            let Some(owner) = runtime_package(&binding.path) else {
                continue;
            };
            let owned = matches!(&binding.canonical.origin, SymbolOrigin::Package { library, .. } if library == owner);
            match facades.entry(binding.path.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(if owned {
                        Ok(position)
                    } else {
                        Err(FacadeConflict::Owner)
                    });
                }
                Entry::Occupied(mut slot) => {
                    if let Ok(previous) = *slot.get() {
                        if !owned {
                            slot.insert(Err(FacadeConflict::Owner));
                        } else if module.runtime_callable_bindings[previous].canonical != binding.canonical {
                            slot.insert(Err(FacadeConflict::Ambiguous));
                        }
                    }
                }
            }
        }
        let mut compiled = BTreeMap::<_, Vec<usize>>::new();
        if !facades.is_empty() {
            let identities: BTreeSet<_> = facades
                .values()
                .filter_map(|candidate| candidate.as_ref().ok())
                .map(|&position| &module.runtime_callable_bindings[position].canonical)
                .collect();
            for (position, declaration) in module.loaf_callables.iter().enumerate() {
                if identities.contains(&declaration.canonical) {
                    compiled
                        .entry(declaration.canonical.clone())
                        .or_default()
                        .push(position);
                }
            }
        }
        Self { facades, compiled }
    }

    /// Lend the exact canonical identity from the declaration scope indexed on construction.
    fn canonical<'a>(&self, module: &'a BodyIrModule, path: &str) -> Result<Option<&'a CanonicalSymbolId>, String> {
        match self.facades.get(path) {
            None => Ok(None),
            Some(Ok(position)) => Ok(Some(&module.runtime_callable_bindings[*position].canonical)),
            Some(Err(FacadeConflict::Owner)) => Err(format!("invalid runtime facade owner for {path}")),
            Some(Err(FacadeConflict::Ambiguous)) => Err(format!("ambiguous public runtime facade {path}")),
        }
    }

    /// Whether a checked body or an already compiled declaration answers this exact facade.
    fn contains(&self, bodies: &BodyIndex, identity: &CanonicalSymbolId) -> bool {
        !bodies.positions(identity).is_empty() || self.compiled.contains_key(identity)
    }

    /// Lend the single checked body declaration named by the selected public facade.
    pub(crate) fn body<'a>(
        &self,
        module: &'a BodyIrModule,
        bodies: &BodyIndex,
        path: &str,
    ) -> Result<Option<&'a Body>, String> {
        Ok(self
            .body_position(module, bodies, path)?
            .map(|position| &module.bodies[position]))
    }

    /// Keep the exact admitted position while neighboring nominal tables change during runtime registration.
    fn body_position(&self, module: &BodyIrModule, bodies: &BodyIndex, path: &str) -> Result<Option<usize>, String> {
        let Some(identity) = self.canonical(module, path)? else {
            return Ok(None);
        };
        let mut candidates = bodies
            .positions(identity)
            .iter()
            .copied()
            .filter(|&position| module.bodies[position].type_parameters.is_empty());
        let body = candidates.next();
        if candidates.next().is_some() {
            return Err(format!("ambiguous governed runtime declaration {path}"));
        }
        Ok(body)
    }

    /// Remember only facade selections with a compiled implementation in this declaration generation.
    pub(crate) fn compiled_inputs(&self, module: &BodyIrModule, externals: &[ExternalFunction]) -> Vec<CalleeKind> {
        if self.compiled.is_empty() {
            return Vec::new();
        }
        externals
            .iter()
            .filter(|external| {
                self.canonical(module, &external.path)
                    .is_ok_and(|identity| identity.is_some_and(|identity| self.compiled.contains_key(identity)))
            })
            .map(runtime_selection)
            .collect()
    }
}

/// Compiler-owned runtime packages whose published facade declarations may implement generated operations.
fn runtime_package(path: &str) -> Option<&str> {
    let (package, _) = path.split_once("::")?;
    matches!(package, "incan_native_runtime" | "incan_stdlib_primitives").then_some(package)
}

/// One authenticated external signature and its selected compiled or governed implementation.
#[derive(Clone, Debug, serde::Serialize)]
pub struct RuntimeRedirect {
    pub selected: CalleeKind,
    pub replacement: CalleeKind,
    pub original: String,
    pub path: String,
}

/// Settled runtime signatures, indexed without repeatedly walking already-built function plans.
#[derive(Default)]
pub struct RuntimeRedirects {
    pub entries: BTreeMap<String, Vec<usize>>,
    pub bindings: Vec<RuntimeRedirect>,
    pub native: BTreeMap<String, bool>,
    pub deferred: BTreeMap<String, bool>,
    pub missing: Vec<RuntimeRequirement>,
    /// Ordered prefixes settled under the attempt's fixed runtime declaration scope.
    externals_checked: usize,
    futures_checked: usize,
}

/// An empty redirect index, before any runtime signature of the unit is settled.
pub fn runtime_redirects() -> RuntimeRedirects {
    RuntimeRedirects::default()
}

/// Collect only declarations demanded by the external calls and deferred coroutines already lowered for a unit.
pub fn selected_runtime_requirements(
    module: &BodyIrModule,
    program: &ProgramContext,
    externals: &[ExternalFunction],
    functions: &[FunctionSlot],
) -> Result<Vec<RuntimeRequirement>, String> {
    if module.runtime_binding_scopes.is_empty() && module.runtime_callable_bindings.is_empty() {
        return Ok(Vec::new());
    }
    let mut redirects = runtime_redirects();
    defer_missing_runtime(module, program, externals, functions, &mut redirects)?;
    Ok(redirects.missing)
}

/// Select runtime calls from the checked operation and its scalar formatting inputs in execution order.
pub(crate) fn visit_checked_call_facades(
    body: &Body,
    callee: &CheckedCallee,
    arguments: &[ArgumentElement],
    mut retain: impl FnMut(&'static str),
) {
    if visit_scalar_builtin(body, callee, arguments, &mut retain) {
        return;
    }
    if let Some(helper) = CheckedTextHelper::for_call(callee, arguments) {
        for value in arguments
            .iter()
            .take(helper.arity())
            .filter_map(ArgumentElement::as_one)
        {
            if matches!(value, Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_))) {
                retain(FrameRuntimeCall::ConcatText.path());
            }
        }
        retain(helper.path());
        return;
    }
    if crate::frame_text_reads::is_checked_slice(callee, arguments) {
        if matches!(
            arguments[0].as_one(),
            Some(Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_)))
        ) {
            retain(FrameRuntimeCall::ConcatText.path());
        }
        retain(crate::frame_text_reads::STRING_SLICE_BOUNDS);
        return;
    }
    let calls = checked_call_facades(callee, arguments);
    if calls == [PRINTLN_TEXT] {
        for value in arguments.iter().filter_map(ArgumentElement::as_one) {
            visit_display_facades(body, value, &mut retain);
        }
    }
    for _ in 0..codec_literal_count(calls, arguments) {
        retain(FrameRuntimeCall::ConcatText.path());
    }
    calls.iter().copied().for_each(retain);
}

/// Project the monomorphic scalar builtin and any text materialization it performs for checked direct inputs.
fn visit_scalar_builtin(
    body: &Body,
    callee: &CheckedCallee,
    arguments: &[ArgumentElement],
    retain: &mut impl FnMut(&'static str),
) -> bool {
    let CheckedCallee::Function(CallableTarget::Named(target)) = callee else {
        return false;
    };
    let Some(builtin) = target.builtin else { return false };
    if !matches!(
        builtin,
        BuiltinFnId::Str | BuiltinFnId::Abs | BuiltinFnId::Bool | BuiltinFnId::Int | BuiltinFnId::Float
    ) {
        return false;
    }
    if builtin == BuiltinFnId::Str {
        match arguments {
            [] => retain(FrameRuntimeCall::ConcatText.path()),
            [value] => {
                if let Some(value) = value.as_one() {
                    visit_display_facades(body, value, retain);
                }
            }
            _ => {}
        }
        return true;
    }
    if let [argument] = arguments
        && let Some(value) = argument.as_one()
    {
        let literal = matches!(value, Operand::Constant(Constant::Str(_)));
        let frozen_literal = matches!(value, Operand::Constant(Constant::FrozenStr(_)));
        let ty = scalar_builtin_input_type(body, value);
        let lends_text = literal || matches!(ty, Some(PlanType::String | PlanType::StringRef | PlanType::FrozenStr));
        if lends_text && !frozen_literal {
            if let Some(operation) = crate::builtins::ScalarBuiltin::select(builtin, &PlanType::StringRef) {
                if builtin == BuiltinFnId::Bool {
                    if literal {
                        retain(FrameRuntimeCall::ConcatText.path());
                    } else if ty == Some(PlanType::FrozenStr) {
                        visit_display_facades(body, value, retain);
                    }
                } else if ty == Some(PlanType::StringRef) {
                    retain(FrameRuntimeCall::CloneText.path());
                } else {
                    visit_display_facades(body, value, retain);
                }
                retain(operation.path());
            }
        } else if let Some(operation) = ty.and_then(|ty| crate::builtins::ScalarBuiltin::select(builtin, &ty)) {
            retain(operation.path());
        }
    }
    true
}

/// Close the direct text loan's storage before choosing a parser or selecting an ordinary scalar builtin.
fn scalar_builtin_input_type(body: &Body, value: &Operand) -> Option<PlanType> {
    let text = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str);
    if let Operand::Place(read) = value
        && read.place.projection.is_empty()
        && let Some(local) = read.place.local_id()
        && let Some(declaration) = body.locals.get(local.index())
    {
        if matches!(&declaration.ty, IncanType::Ref(inner) if **inner == text)
            || declaration.ty == text
                && body
                    .params
                    .iter()
                    .any(|parameter| parameter.local == local && parameter.input_access.is_shared())
        {
            return Some(PlanType::StringRef);
        }
    }
    scalar_display_type(body, value)
}

/// Project the fixed signatures selected by checked statements, including display and assertion effects.
pub(crate) fn visit_checked_statement_facades(
    body: &Body,
    statement: &incan_semantics_core::body_ir::StatementKind,
    polls: &[i64],
    mut retain: impl FnMut(&'static str),
) {
    use incan_semantics_core::IncanPrimitiveType;
    use incan_semantics_core::body_ir::{
        AssertionKind, FormatPart, FormatStyle, Rvalue, StatementKind, TryErrorRouting,
    };

    match statement {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand),
        } if crate::nominal_frames::whole_slot(place).is_some_and(|slot| {
            polls.contains(&(plan_index(slot) + 1)) && crate::frame_collection_uses::is_text_cursor(body, slot)
        }) =>
        {
            if matches!(operand, Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_))) {
                retain(FrameRuntimeCall::ConcatText.path());
            }
            retain(FrameRuntimeCall::TextItems.path());
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand),
        } if place.projection.is_empty()
            && place
                .local_id()
                .and_then(|local| body.locals.get(local.index()))
                .is_some_and(|local| local.ty == IncanType::Primitive(IncanPrimitiveType::Str)) =>
        {
            visit_display_facades(body, operand, &mut retain);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            for part in parts {
                if let FormatPart::Expr {
                    operand,
                    style: FormatStyle::Display,
                } = part
                {
                    visit_display_facades(body, operand, &mut retain);
                }
            }
            retain(FrameRuntimeCall::FormatText.path());
        }
        StatementKind::Return { value: Some(operand) }
            if body.return_type == IncanType::Primitive(IncanPrimitiveType::Str) && body.returned_view.is_none() =>
        {
            visit_display_facades(body, operand, &mut retain);
        }
        StatementKind::TryPropagate {
            error_routing:
                TryErrorRouting::ConversionRequired {
                    source_error_type: IncanType::Primitive(IncanPrimitiveType::FrozenStr),
                    destination_error_type: IncanType::Primitive(IncanPrimitiveType::Str),
                },
            ..
        } => {
            if let Some(formatter) = ScalarFormatter::for_type(&PlanType::FrozenStr) {
                retain(formatter.path());
            }
        }
        StatementKind::Assert {
            kind: AssertionKind::Condition { cond },
            message,
            ..
        } if !matches!(cond, Operand::Constant(Constant::Bool(true))) => {
            if let Some(message) = message {
                visit_display_facades(body, message, &mut retain);
            } else {
                retain(FrameRuntimeCall::ConcatText.path());
            }
            retain(FrameRuntimeCall::AssertFailure.path());
        }
        StatementKind::Assert { kind, message, .. } => {
            if let Some((path, needs_text)) = crate::assertions::checked_failure_runtime(kind, message.as_ref()) {
                if needs_text {
                    retain(FrameRuntimeCall::ConcatText.path());
                }
                retain(path);
            }
        }
        _ => {}
    }
}

/// Lend the fixed display ABI when the checked operand proves it without reading projected storage.
fn visit_display_facades(body: &Body, value: &Operand, retain: &mut impl FnMut(&'static str)) {
    use incan_semantics_core::body_ir::OwnershipFact;
    if matches!(value, Operand::Constant(Constant::Str(_))) {
        retain(FrameRuntimeCall::ConcatText.path());
        return;
    }
    let Some(ty) = scalar_display_type(body, value) else {
        return;
    };
    if ty == PlanType::String
        && matches!(value, Operand::Place(read) if matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Borrow))
    {
        retain(FrameRuntimeCall::CloneText.path());
    } else if let Some(formatter) = ScalarFormatter::for_type(&ty) {
        retain(formatter.path());
    }
}

/// Select the facade directly named by a checked operation.
fn checked_call_facades(callee: &CheckedCallee, arguments: &[ArgumentElement]) -> &'static [&'static str] {
    match (callee, arguments.len()) {
        (CheckedCallee::Function(CallableTarget::Named(target)), _)
            if target.builtin == Some(BuiltinFnId::Print)
                && target.type_args.is_empty()
                && arguments.iter().all(|argument| argument.as_one().is_some()) =>
        {
            &[PRINTLN_TEXT]
        }
        (CheckedCallee::Helper(HelperOp::RangeValidate), 3) => &[VALIDATE_RANGE],
        (CheckedCallee::Helper(HelperOp::NewtypeConstraintValidate), 3) => &[VALIDATE_NEWTYPE_CONSTRAINT],
        (CheckedCallee::Helper(HelperOp::ValidationErrorNew), 1) => &[MAKE_VALIDATION_ERROR],
        (CheckedCallee::Helper(HelperOp::ValidationErrorWithCode), 2) => &[MAKE_CODED_VALIDATION_ERROR],
        _ => checked_text_primitives(callee),
    }
}

/// Recover a scalar print ABI from a checked literal or whole local without reading its executable value.
fn scalar_display_type(body: &Body, value: &Operand) -> Option<PlanType> {
    match value {
        Operand::Constant(Constant::Int(_)) => Some(PlanType::Int),
        Operand::Constant(Constant::Float(_)) => Some(PlanType::Float),
        Operand::Constant(Constant::Bool(_)) => Some(PlanType::Bool),
        Operand::Constant(Constant::FrozenStr(_)) => Some(PlanType::FrozenStr),
        Operand::Constant(Constant::TypedNumeric(number)) => match number {
            TypedNumericConstant::Signed { kind, .. } | TypedNumericConstant::Unsigned { kind, .. } => {
                numeric_type(*kind).ok()
            }
            TypedNumericConstant::F32 { .. } => Some(PlanType::F32),
            TypedNumericConstant::F64 { .. } => Some(PlanType::F64),
            TypedNumericConstant::Decimal { .. } => Some(PlanType::Decimal),
        },
        Operand::Constant(Constant::RustItem(_, IncanType::Primitive(ty))) => primitive_type(ty).ok(),
        Operand::Place(read) if read.place.projection.is_empty() => {
            let local = read.place.local_id()?;
            if body
                .params
                .iter()
                .any(|parameter| parameter.local == local && !parameter.input_access.is_inferred())
            {
                return None;
            }
            let IncanType::Primitive(ty) = &body.locals.get(local.index())?.ty else {
                return None;
            };
            primitive_type(ty).ok()
        }
        _ => None,
    }
}

/// A checked runtime use and the first exact source position that selected it.
pub(crate) struct DeclaredRuntimeUse {
    path: String,
    span: SourceSpan,
}

#[path = "runtime_declaration_uses.rs"]
mod declaration_uses;
pub(crate) use declaration_uses::{module_original_positions, ordinary_runtime_uses};

/// Resolve the stable ordinary demand roster against the runtime authority of this attempt.
pub(crate) fn ordinary_runtime_requirements(
    module: &BodyIrModule,
    program: &ProgramContext,
    uses: &[DeclaredRuntimeUse],
) -> Result<Vec<RuntimeRequirement>, String> {
    let mut redirects = runtime_redirects();
    for usage in uses {
        retain_runtime_requirement(module, program, &usage.path, &usage.span, &mut redirects)?;
    }
    Ok(redirects.missing)
}

/// Load generic-callable state layouts before any frame publishes combined enum indices.
///
/// Only a decorated binding's frames call `initialize_binding`, and runtime facades declare none, so a program whose
/// held modules retain no decorated binding never reads that state or its native layouts.
pub fn layout_runtime_requirements(modules: &[BodyIrModule], file: &str) -> Vec<RuntimeRequirement> {
    if !modules.iter().any(|module| !module.decorated_bindings.is_empty()) {
        return Vec::new();
    }
    let path = "incan_native_runtime::initialize_binding";
    for module in modules {
        for binding in &module.runtime_callable_bindings {
            if binding.path != path {
                continue;
            }
            if runtime_declaration_loaded(modules, &binding.canonical) {
                return Vec::new();
            }
            return vec![RuntimeRequirement {
                canonical: Some(binding.canonical.clone()),
                path: binding.path.clone(),
                span: source_span(file, 1, 1),
            }];
        }
        if sealed_runtime_path(module, path) {
            return vec![RuntimeRequirement {
                canonical: None,
                path: path.to_owned(),
                span: source_span(file, 1, 1),
            }];
        }
    }
    Vec::new()
}

/// Request this exact path once from its admitted package. A proven native path keeps its existing ABI.
pub fn sealed_runtime_path(module: &BodyIrModule, path: &str) -> bool {
    for (package, native_paths) in &module.runtime_binding_scopes {
        if path.starts_with(&format!("{package}::")) {
            return !native_paths.iter().any(|native| native == path);
        }
    }
    false
}

/// Whether the resolved project already retains a checked or compiled body for one runtime declaration.
fn runtime_declaration_loaded(modules: &[BodyIrModule], canonical: &CanonicalSymbolId) -> bool {
    modules.iter().any(|module| {
        module
            .bodies
            .iter()
            .any(|body| body.canonical.as_ref() == Some(canonical))
            || module
                .loaf_callables
                .iter()
                .any(|callable| callable.canonical == *canonical)
    })
}

/// Whether this exact signature already settled as native linkage; a signature with type arguments is reexamined.
fn settled_native(redirects: &RuntimeRedirects, external: &ExternalFunction) -> bool {
    external.type_arguments.is_empty() && redirects.native.contains_key(&external.path)
}

/// Demand only selected external calls and deferred coroutine callees, before mutating their frame inventories.
fn defer_missing_runtime(
    module: &BodyIrModule,
    program: &ProgramContext,
    externals: &[ExternalFunction],
    functions: &[FunctionSlot],
    redirects: &mut RuntimeRedirects,
) -> Result<(), String> {
    for external in externals {
        if settled_native(redirects, external) {
            continue;
        }
        retain_runtime_requirement(module, program, &external.path, &external.span, redirects)?;
    }
    for function in functions {
        if let Some(callee) = &function.future_callee
            && let CalleeKind::Instantiated(path, _) = &callee.kind
        {
            retain_runtime_requirement(module, program, path, &callee.span, redirects)?;
        }
    }
    Ok(())
}

/// Bind a demand through the checked public facade; a missing facade never acquires an invented identity.
fn retain_runtime_requirement(
    module: &BodyIrModule,
    program: &ProgramContext,
    path: &str,
    span: &SourceSpan,
    redirects: &mut RuntimeRedirects,
) -> Result<(), String> {
    if redirects.deferred.contains_key(path) {
        return Ok(());
    }
    match program.runtime.canonical(module, path)? {
        None => {
            if sealed_runtime_path(module, path) {
                redirects.deferred.insert(path.to_owned(), true);
                redirects.missing.push(RuntimeRequirement {
                    canonical: None,
                    path: path.to_owned(),
                    span: span.clone(),
                });
            }
            Ok(())
        }
        Some(identity) => {
            if program.runtime.contains(&program.body_indices, identity) {
                return Ok(());
            }
            redirects.deferred.insert(path.to_owned(), true);
            if redirects
                .missing
                .iter()
                .any(|request| request.canonical.as_ref() == Some(identity))
            {
                return Ok(());
            }
            redirects.missing.push(RuntimeRequirement {
                canonical: Some(identity.clone()),
                path: path.to_owned(),
                span: span.clone(),
            });
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use incan_mir_plan_native::{ExternalFunction, FunctionSlot, PlanType, source_span};
    use incan_semantics_core::body_ir::{
        ArgumentElement, Block, BodyIrModule, Callee, Constant, HelperOp, Operand, RuntimeCallableBinding, Statement,
        StatementKind,
    };
    use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, HirSourceSpan, SemanticSourceTargetKind};
    use std::sync::Arc;

    use super::{
        VALIDATE_RANGE, layout_runtime_requirements, ordinary_runtime_requirements, ordinary_runtime_uses,
        selected_runtime_requirements,
    };
    use crate::body_index::body_index;
    use crate::nominal_frames::namespace_nominal_frames;
    use crate::nominal_records::RecordedLayouts;
    use crate::program_context::synthetic_program_context;
    use crate::program_entries::no_emitted_frames;
    use crate::tests::bodies::empty_body;

    /// A retained ordinary roster selects its checked runtime declaration before any executable row is opened.
    #[test]
    fn projected_ordinary_frame_selects_runtime_without_statements() -> Result<(), String> {
        let mut entry = BodyIrModule::declarations_only("main".into());
        entry.runtime_binding_scopes = vec![("incan_native_runtime".into(), Vec::new())];
        let mut body = empty_body("compute");
        body.direct_call_id = CompilerNodeId::declaration_span("main", 0, 27);
        body.canonical = Some(CanonicalSymbolId::module_declaration(
            vec!["main".into()],
            "compute",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 59),
        ));
        let args = [0, 4, 1]
            .into_iter()
            .map(|value| ArgumentElement::One(Operand::Constant(Constant::Int(value))))
            .collect();
        body.block.stmts.push(Statement {
            kind: StatementKind::Call {
                destination: None,
                callee: Callee::Helper(HelperOp::RangeValidate),
                args,
                may_panic: true,
            },
            span: HirSourceSpan::new(19, 24),
        });
        body.block.stmts.push(Statement {
            kind: StatementKind::If {
                cond: Operand::Constant(Constant::Bool(false)),
                then_block: Block {
                    scope: body.block.scope,
                    stmts: vec![Statement {
                        kind: StatementKind::Call {
                            destination: None,
                            callee: Callee::Helper(HelperOp::ValidationErrorNew),
                            args: vec![ArgumentElement::One(Operand::Constant(Constant::Int(7)))],
                            may_panic: false,
                        },
                        span: HirSourceSpan::new(26, 27),
                    }],
                },
                else_block: Some(Block {
                    scope: body.block.scope,
                    stmts: vec![Statement {
                        kind: StatementKind::Call {
                            destination: None,
                            callee: Callee::Helper(HelperOp::ValidationErrorWithCode),
                            args: vec![
                                ArgumentElement::One(Operand::Constant(Constant::Str("invalid".into()))),
                                ArgumentElement::One(Operand::Constant(Constant::Str("code".into()))),
                            ],
                            may_panic: false,
                        },
                        span: HirSourceSpan::new(40, 45),
                    }],
                }),
            },
            span: HirSourceSpan::new(25, 59),
        });
        entry.bodies.push(body);
        let mut recorded = RecordedLayouts::default();
        let facts = namespace_nominal_frames(&entry);
        assert_eq!(
            facts[0]
                .demands
                .runtime_calls
                .iter()
                .map(|call| (call.path.as_str(), call.start, call.local))
                .collect::<Vec<_>>(),
            vec![
                (VALIDATE_RANGE, 19, None),
                (super::MAKE_CODED_VALIDATION_ERROR, 40, None)
            ],
        );
        recorded.record_plan_frames("main", Vec::new(), facts, "test".into())?;
        entry.bodies[0].block.stmts.clear();
        let mut program = synthetic_program_context(&entry, Arc::default());
        program.body_indices = body_index(&entry);
        program.recorded = Arc::new(recorded);
        let uses = ordinary_runtime_uses(
            &entry,
            &program,
            &["main".into()],
            &["def compute():\n    range(4)\n    if False: pass\n".into()],
            &["main.incn".into()],
            &no_emitted_frames(),
            "program",
        )?;
        let requirements = ordinary_runtime_requirements(&entry, &program, &uses)?;
        assert_eq!(requirements.len(), 2);
        assert_eq!(requirements[1].path, super::MAKE_CODED_VALIDATION_ERROR);
        assert_eq!(requirements[0].path, VALIDATE_RANGE);
        assert_eq!(requirements[0].span, source_span("main.incn", 2, 5));
        entry.runtime_binding_scopes[0].1.push(VALIDATE_RANGE.into());
        entry.runtime_binding_scopes[0]
            .1
            .push(super::MAKE_CODED_VALIDATION_ERROR.into());
        assert!(ordinary_runtime_requirements(&entry, &program, &uses)?.is_empty());
        Ok(())
    }

    /// The entry's runtime facade table names `initialize_binding`, but nothing in the program calls it.
    #[test]
    fn undecorated_program_reads_no_binding_state_layouts() {
        let mut entry = BodyIrModule::declarations_only("main".into());
        entry.runtime_callable_bindings.push(RuntimeCallableBinding {
            path: "incan_native_runtime::initialize_binding".into(),
            canonical: CanonicalSymbolId::module_declaration(
                vec!["generic_decorators".into()],
                "initialize_binding",
                SemanticSourceTargetKind::Function,
                HirSourceSpan::new(0, 0),
            ),
        });
        let requirements = layout_runtime_requirements(&[entry], "main.incn");
        assert!(
            requirements.is_empty(),
            "an undecorated program loaded the generic-decorator binding layouts"
        );
    }

    /// Unreached paths do no work. A selected native-only path is queried once and remains external on retry.
    #[test]
    fn planning_requests_the_one_selected_sealed_runtime_path() -> Result<(), String> {
        let mut entry = BodyIrModule::declarations_only("main".into());
        let used = "incan_native_runtime::used";
        let external = "incan_native_runtime::unpublished";
        let span = source_span("main.incn", 1, 1);
        let calls: Vec<ExternalFunction> = [used, used, external, "unrelated::external"]
            .iter()
            .map(|path| ExternalFunction {
                path: (*path).into(),
                type_arguments: Vec::new(),
                parameters: Vec::new(),
                return_type: PlanType::Unit,
                span: span.clone(),
            })
            .collect();
        entry.runtime_binding_scopes = vec![("incan_native_runtime".into(), Vec::new())];
        let program = synthetic_program_context(&entry, Arc::default());
        let first = selected_runtime_requirements(&entry, &program, &calls, &[])?;
        let paths: Vec<&str> = first.iter().map(|request| request.path.as_str()).collect();
        assert_eq!(paths, vec![used, external]);
        entry.runtime_binding_scopes = vec![("incan_native_runtime".into(), vec![external.into()])];
        let retry = selected_runtime_requirements(&entry, &program, &calls, &[])?;
        assert_eq!(retry.len(), 1);
        assert!(retry[0].path == used && retry[0].canonical.is_none());

        // A changed facade binds an exact declared owner. A malformed unselected declaration cannot refuse the unit.
        let identity = CanonicalSymbolId {
            origin: incan_semantics_core::SymbolOrigin::Package {
                library: "incan_native_runtime".into(),
                module_path: vec!["runtime".into()],
            },
            ..CanonicalSymbolId::module_declaration(
                vec![],
                "used",
                SemanticSourceTargetKind::Function,
                HirSourceSpan::new(0, 0),
            )
        };
        entry.runtime_callable_bindings.push(RuntimeCallableBinding {
            path: used.into(),
            canonical: identity.clone(),
        });
        entry.runtime_callable_bindings.push(RuntimeCallableBinding {
            path: "incan_native_runtime::unselected".into(),
            canonical: CanonicalSymbolId::module_declaration(
                vec!["unrelated".into()],
                "unselected",
                SemanticSourceTargetKind::Function,
                HirSourceSpan::new(0, 0),
            ),
        });
        let refreshed = synthetic_program_context(&entry, Arc::default());
        let exact = selected_runtime_requirements(&entry, &refreshed, &calls, &[])?;
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].canonical.as_ref(), Some(&identity));
        Ok(())
    }
}

/// The unit's retained inventories that runtime retention reads and extends.
pub struct RuntimeInventories<'a> {
    pub functions: &'a mut Vec<FunctionSlot>,
    pub externals: &'a mut Vec<ExternalFunction>,
    pub intrinsics: &'a mut Vec<EnumDeclaration>,
    pub unions: &'a mut Vec<IncanType>,
}

/// The unit's program, templates and instance queues a governed generic runtime body closes into.
pub struct GovernedFrames<'a> {
    pub template_constructors: &'a ConstructorIndex,
    pub templates: &'a BodyIrModule,
    pub program: &'a mut ProgramContext,
    pub nominal_instances: &'a mut Vec<NominalInstance>,
    pub instances: &'a mut Vec<Instance>,
}

/// Retain runtime selections: 1. Retain coroutines. 2. Close frames and register implementations. 3. Retain native
/// calls.
///
/// A Rust runtime contributes no bodies and keeps its external ABI. A published Incan body has one implementation: its
/// closed frame joins the ordinary queue, and every call with that exact runtime signature names that frame. A call
/// whose runtime declaration this attempt has not loaded stays unbound: it is neither redirected nor settled as native
/// linkage, and its requirement waits in `redirects.missing` until the queue drains. A generic runtime function whose
/// runtime publishes no governed body is a native generic item, and its call keeps the instantiated external ABI.
pub fn retain_runtime_instances(
    module: &mut BodyIrModule,
    frames: GovernedFrames<'_>,
    inventories: RuntimeInventories<'_>,
    redirects: &mut RuntimeRedirects,
) -> Result<(), String> {
    let RuntimeInventories {
        functions,
        externals,
        intrinsics,
        unions,
    } = inventories;
    let external_start = redirects.externals_checked;
    let future_start = redirects.futures_checked;
    if external_start > externals.len() || future_start > functions.len() {
        return Err("runtime inventories changed before the checked prefix".into());
    }
    // Defer missing declarations first, so no step below binds a call to a declaration this attempt lacks.
    defer_missing_runtime(
        module,
        frames.program,
        &externals[external_start..],
        &functions[future_start..],
        redirects,
    )?;
    if !redirects.missing.is_empty() {
        return Ok(());
    }
    // 1. Retain coroutine instances before ordinary call frames.
    let constructors = frames.program.constructors.clone();
    retain_runtime_future_instances(
        &constructors,
        module,
        frames.program,
        &mut functions[future_start..],
        frames.instances,
        &intrinsics[..],
        &unions[..],
        redirects,
    )?;
    redirects.futures_checked = functions.len();
    // 2. Register each implementation; each exact signature settles once.
    let mut governed = GovernedRuntime {
        frames,
        intrinsics,
        unions,
    };
    let mut linked: Vec<ExternalFunction> = Vec::new();
    let pending = externals.split_off(external_start);
    for external in pending {
        if settled_native(redirects, &external) || redirects.deferred.contains_key(&external.path) {
            externals.push(external);
            continue;
        }
        if runtime_redirect(redirects, &runtime_selection(&external)).is_some() {
            continue;
        }
        if let Some(body) = governed.frames.program.runtime.body_position(
            module,
            &governed.frames.program.body_indices,
            &external.path,
        )? {
            retain_governed_body(module, &mut governed, functions, &external, body, redirects)?;
            continue;
        }
        let constructors = governed.frames.program.constructors.clone();
        let frame = RuntimeFrameCall {
            constructors: &constructors,
            module,
            program: governed.frames.program,
            intrinsics: governed.intrinsics,
            unions: governed.unions,
        };
        if retain_runtime_frame_call(&frame, functions, &mut linked, &external, redirects)? {
            continue;
        }
        settle_native(redirects, &external);
        externals.push(external);
    }
    // 3. Appended compiled callees remain eligible for the next turn. The checked prefix keeps its order and owner.
    redirects.externals_checked = externals.len();
    merge_externals(externals, linked)
}

/// The queues and inventories one governed generic runtime body closes into.
struct GovernedRuntime<'a, 'b> {
    frames: GovernedFrames<'a>,
    intrinsics: &'b mut Vec<EnumDeclaration>,
    unions: &'b mut Vec<IncanType>,
}

/// Close a selected generic runtime body, adapt its inputs and retain its canonical instance and final redirection.
fn retain_governed_body(
    module: &mut BodyIrModule,
    governed: &mut GovernedRuntime<'_, '_>,
    functions: &mut Vec<FunctionSlot>,
    external: &ExternalFunction,
    body_position: usize,
    redirects: &mut RuntimeRedirects,
) -> Result<(), String> {
    let body = &module.bodies[body_position];
    if body.type_parameters.len() != external.type_arguments.len() {
        return Err(format!(
            "invalid governed runtime type argument arity for {}",
            external.path
        ));
    }
    let mut arguments = Vec::with_capacity(external.type_arguments.len());
    for argument in &external.type_arguments {
        let types = RuntimeTypes {
            module,
            intrinsics: governed.intrinsics,
            unions: governed.unions,
        };
        match runtime_argument(&types, argument) {
            Ok(typed) => arguments.push(typed),
            Err(reason) => return Err(format!("{}: {reason}", external.path)),
        }
    }
    let owned = runtime_owned_slots(body, external)?;
    // 2. Close frame layouts before reading their parameter and result storage.
    let closed = instantiate_declaration(body, &arguments, &owned)?;
    let frames = &mut governed.frames;
    let added = retain_frame_nominals(
        frames.template_constructors,
        module,
        frames.templates,
        &closed,
        frames.nominal_instances,
    )?;
    let any_added = !added.is_empty();
    module.nominal_declarations.extend(added);
    retain_nominal_tables(frames.program, module)?;
    if any_added {
        *governed.unions = collect_unions(module);
    }
    let file = external.span.file.to_string();
    let constructors = frames.program.constructors.clone();
    let body = &module.bodies[body_position];
    retain_instance_carriers(
        &constructors,
        module,
        governed.intrinsics,
        &closed,
        body,
        &file,
        &frames.program.recorded,
        CheckedBodyRole::Callable,
    )?;
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    let symbol = function_name(module, &closed);
    let mut parameters = Vec::with_capacity(closed.params.len());
    let generator = !closed.params.is_empty() && frames.program.recorded.is_generator(body)?;
    for parameter in &closed.params {
        parameters.push(frame_parameter_type_for_frame(
            &constructors,
            nominals,
            enums,
            &closed,
            parameter,
            governed.intrinsics,
            &file,
            (generator, &body.block),
        )?);
    }
    let result = native_source_type(
        &constructors,
        nominals,
        enums,
        governed.unions,
        &closed.return_type,
        governed.intrinsics,
        "",
    )?;
    let mut called = symbol.clone();
    let callee = CalleeKind::Planned(symbol.clone());
    if let Some(adapter) = RuntimeAdapter::declare(module, external, &parameters, &result, &symbol, &callee)? {
        called = adapter.signature().name.to_owned();
        retain_runtime_adapter(functions, adapter)?;
    }
    // Register the checked call selection; the completed queue rewrites each block once.
    retain_runtime_redirect(redirects, external, CalleeKind::Planned(called), &symbol)?;
    request_instance(frames.instances, body, arguments, owned, false);
    Ok(())
}

/// Keep environment ownership for original generic value slots selected by the exact runtime call ABI.
pub fn runtime_owned_slots(body: &Body, external: &ExternalFunction) -> Result<Vec<i64>, String> {
    if body.params.len() != external.parameters.len() {
        return Err(format!(
            "invalid governed runtime parameter arity for {}",
            external.path
        ));
    }
    let mut owned = Vec::new();
    for (slot, (parameter, ty)) in body.params.iter().zip(&external.parameters).enumerate() {
        if let incan_mir_plan_native::PlanType::Closure(_) = ty {
            match parameter.ty {
                IncanType::TypeVar(_) => {
                    if parameter.mutable {
                        return Err("unsupported governed runtime mutable captured callable parameter".into());
                    }
                    owned.push(plan_index(slot));
                }
                _ => return Err("invalid governed runtime captured callable outside a generic value slot".into()),
            }
        }
    }
    Ok(owned)
}

/// The callee kind a call with this exact external signature names, as its redirect binding selects it.
pub(crate) fn runtime_selection(external: &ExternalFunction) -> CalleeKind {
    if external.type_arguments.is_empty() {
        return CalleeKind::External(external.path.clone());
    }
    CalleeKind::Instantiated(external.path.clone(), external.type_arguments.clone())
}

/// Record a signature that needs native linkage, so later queue requests keep it without examining it.
fn settle_native(redirects: &mut RuntimeRedirects, external: &ExternalFunction) {
    if external.type_arguments.is_empty() {
        redirects.native.insert(external.path.clone(), true);
    }
}

/// The checked tables a runtime frame call reads its declared storage from.
struct RuntimeFrameCall<'a> {
    constructors: &'a ConstructorIndex,
    module: &'a BodyIrModule,
    program: &'a ProgramContext,
    intrinsics: &'a [EnumDeclaration],
    unions: &'a [IncanType],
}

/// A compiled runtime implementation selected entirely from its declaration and permitted external ABI.
struct CompiledRuntimeBinding {
    symbol: String,
    target: CalleeKind,
    adapter: Option<RuntimeAdapter>,
    external: Option<ExternalFunction>,
}

/// Attach one compiled runtime implementation and share the same declaration with either body publisher.
fn retain_runtime_frame_call(
    tables: &RuntimeFrameCall<'_>,
    functions: &mut Vec<FunctionSlot>,
    externals: &mut Vec<ExternalFunction>,
    external: &ExternalFunction,
    redirects: &mut RuntimeRedirects,
) -> Result<bool, String> {
    let Some(binding) = declare_runtime_frame_call(tables, external)? else {
        return Ok(false);
    };
    if let Some(adapter) = binding.adapter {
        retain_runtime_adapter(functions, adapter)?;
    }
    retain_runtime_redirect(redirects, external, binding.target, &binding.symbol)?;
    if let Some(compiled) = binding.external {
        merge_externals(externals, vec![compiled])?;
    }
    Ok(true)
}

/// Resolve the public facade, forwarding ABI and compiled callee without materializing a body.
fn declare_runtime_frame_call(
    tables: &RuntimeFrameCall<'_>,
    external: &ExternalFunction,
) -> Result<Option<CompiledRuntimeBinding>, String> {
    // 1. Read the governed frame selected by the public facade's canonical identity.
    let module = tables.module;
    let Some((frame, callee)) = runtime_callable_frame(module, tables.program, &external.path)? else {
        return Ok(None);
    };
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    let file = external.span.file.to_string();
    let mut parameters = Vec::with_capacity(frame.params.len());
    for parameter in &frame.params {
        parameters.push(frame_parameter_type(
            tables.constructors,
            nominals,
            enums,
            frame,
            parameter,
            tables.intrinsics,
            &file,
        )?);
    }
    let result = native_source_type(
        tables.constructors,
        nominals,
        enums,
        tables.unions,
        &frame.return_type,
        tables.intrinsics,
        "",
    )?;
    let symbol = function_name(module, frame);
    // 2. Adapt declared storage; an exact ABI calls the compiled item directly.
    let adapter = RuntimeAdapter::declare(module, external, &parameters, &result, &symbol, &callee)?;
    let target = adapter.as_ref().map_or_else(
        || callee.clone(),
        |adapter| CalleeKind::Planned(adapter.signature().name.to_owned()),
    );
    // 3. The compiled callee itself owns the checked ABI rustc must verify.
    let external = match callee {
        CalleeKind::External(path) => Some(ExternalFunction {
            path,
            type_arguments: Vec::new(),
            parameters,
            return_type: result,
            span: external.span.clone(),
        }),
        _ => None,
    };
    Ok(Some(CompiledRuntimeBinding {
        symbol,
        target,
        adapter,
        external,
    }))
}

/// Settle compiled facades in selected external order, producing adapter recipes and the actual native ABI table.
pub(crate) fn declare_compiled_runtime_frames(
    module: &BodyIrModule,
    program: &ProgramContext,
    intrinsics: &[EnumDeclaration],
    unions: &[IncanType],
    externals: &mut Vec<ExternalFunction>,
) -> Result<(RuntimeRedirects, Vec<RuntimeAdapter>), String> {
    let mut redirects = runtime_redirects();
    let mut adapters = Vec::new();
    if program.runtime.compiled.is_empty() {
        return Ok((redirects, adapters));
    }
    let tables = RuntimeFrameCall {
        constructors: &program.constructors,
        module,
        program,
        intrinsics,
        unions,
    };
    let mut linked = Vec::new();
    let mut positions = BTreeMap::<String, usize>::new();
    for external in std::mem::take(externals) {
        if program
            .runtime
            .body_position(module, &program.body_indices, &external.path)?
            .is_some()
        {
            externals.push(external);
            continue;
        }
        if runtime_redirect(&redirects, &runtime_selection(&external)).is_some() {
            continue;
        }
        let Some(binding) = declare_runtime_frame_call(&tables, &external)? else {
            externals.push(external);
            continue;
        };
        if let Some(adapter) = binding.adapter {
            let signature = adapter.signature();
            if let Some(&previous) = positions.get(signature.name) {
                let previous: &RuntimeAdapter = &adapters[previous];
                let previous = previous.signature();
                verify_runtime_adapter(previous.parameters, previous.return_type, signature)?;
            } else {
                positions.insert(signature.name.to_owned(), adapters.len());
                adapters.push(adapter);
            }
        }
        retain_runtime_redirect(&mut redirects, &external, binding.target, &binding.symbol)?;
        linked.extend(binding.external);
    }
    merge_externals(externals, linked)?;
    Ok((redirects, adapters))
}

/// Reuse one canonical forwarder across call-site spans, refusing conflicting parameter or result storage.
fn retain_runtime_adapter(functions: &mut Vec<FunctionSlot>, adapter: RuntimeAdapter) -> Result<(), String> {
    let signature = adapter.signature();
    for function in functions.iter() {
        if function.name != signature.name {
            continue;
        }
        return verify_runtime_adapter(&function.parameters, &function.return_type, signature);
    }
    functions.push(adapter.lower().into());
    Ok(())
}

/// Permit reuse only when the canonical adapter's parameter and result carriers agree.
fn verify_runtime_adapter(
    parameters: &[incan_mir_plan_native::Parameter],
    result: &incan_mir_plan_native::PlanType,
    signature: crate::OrdinaryFrameSignature<'_>,
) -> Result<(), String> {
    if parameters.len() != signature.parameters.len() || result != signature.return_type {
        return Err(format!(
            "invalid governed runtime adapter signature for {}",
            signature.name
        ));
    }
    for (retained, added) in parameters.iter().zip(signature.parameters) {
        if retained.ty != added.ty {
            return Err(format!(
                "invalid governed runtime adapter parameter for {}",
                signature.name
            ));
        }
    }
    Ok(())
}

/// Select an authenticated compiled frame after the caller has ruled out a checked body in this unit.
fn runtime_callable_frame<'a>(
    module: &'a BodyIrModule,
    program: &ProgramContext,
    path: &str,
) -> Result<Option<(&'a Body, CalleeKind)>, String> {
    let Some(identity) = program.runtime.canonical(module, path)? else {
        return Ok(None);
    };
    let Some(positions) = program.runtime.compiled.get(identity) else {
        return Ok(None);
    };
    let mut found: Option<(&Body, String)> = None;
    for &position in positions {
        let declaration = &module.loaf_callables[position];
        if !declaration.type_parameters.is_empty() {
            continue;
        }
        let (Some(native), Some(candidate)) = (declaration.rust_path(), declaration.declaration_frame()) else {
            continue;
        };
        match &found {
            Some((previous, selected)) => {
                if *previous != candidate || *selected != native {
                    return Err(format!("ambiguous compiled runtime frame for {path}"));
                }
            }
            None => found = Some((candidate, native)),
        }
    }
    Ok(found.map(|(frame, native)| (frame, CalleeKind::External(native))))
}

/// Settle each exact external signature once; contradictory implementation selections remain refused.
fn retain_runtime_redirect(
    redirects: &mut RuntimeRedirects,
    external: &ExternalFunction,
    replacement: CalleeKind,
    original: &str,
) -> Result<(), String> {
    let selected = runtime_selection(external);
    if let Some(index) = runtime_redirect(redirects, &selected) {
        let retained = &redirects.bindings[index];
        if retained.replacement != replacement || retained.original != original {
            return Err(format!(
                "conflicting governed runtime implementation for {}",
                external.path
            ));
        }
        return Ok(());
    }
    let index = redirects.bindings.len();
    redirects.entries.entry(external.path.clone()).or_default().push(index);
    redirects.bindings.push(RuntimeRedirect {
        selected,
        replacement,
        original: original.to_string(),
        path: external.path.clone(),
    });
    Ok(())
}

/// Rewrite every redirected runtime call, preserving operands and edges and refusing reentry.
pub fn redirect_runtime_calls(functions: &mut [FunctionSlot], redirects: &RuntimeRedirects) -> Result<(), String> {
    if redirects.entries.is_empty() {
        return Ok(());
    }
    functions
        .iter_mut()
        .try_for_each(|function| redirect_runtime_frame(function, redirects))
}

/// Apply resolved runtime bindings to one product at its stable native placement.
fn redirect_runtime_frame(function: &mut FunctionSlot, redirects: &RuntimeRedirects) -> Result<(), String> {
    for position in 0..function.blocks.len() {
        let TerminatorKind::Call(callee, ..) = &function.blocks[position].terminator.kind else {
            continue;
        };
        let Some(binding) = redirects.binding(&callee.kind) else {
            continue;
        };
        binding.verify_owner(&function.name)?;
        if let TerminatorKind::Call(callee, ..) = &mut function.make_mut().blocks[position].terminator.kind {
            callee.kind = binding.replacement.clone();
        }
    }
    Ok(())
}

impl RuntimeRedirect {
    /// Keep a governed facade from calling itself through its primitive entry.
    fn verify_owner(&self, owner: &str) -> Result<(), String> {
        if owner == self.original {
            return Err(format!(
                "unsupported governed runtime body reenters {}; its primitive must use Rust interop",
                self.path
            ));
        }
        Ok(())
    }
}

impl RuntimeRedirects {
    /// Lend the exact callable replacement within its declaration settlement.
    pub(crate) fn binding(&self, selected: &CalleeKind) -> Option<&RuntimeRedirect> {
        runtime_redirect(self, selected).map(|position| &self.bindings[position])
    }

    /// Rewrite calls in an owned frame before it transfers to rustc, without cloning its blocks.
    pub(crate) fn redirect_owned(&self, function: &mut Function) -> Result<(), String> {
        for block in &mut function.blocks {
            if let TerminatorKind::Call(callee, ..) = &mut block.terminator.kind
                && let Some(binding) = self.binding(&callee.kind)
            {
                binding.verify_owner(&function.name)?;
                callee.kind = binding.replacement.clone();
            }
        }
        Ok(())
    }
}

/// Use the path index; exact native type arguments still select the binding.
fn runtime_redirect(redirects: &RuntimeRedirects, selected: &CalleeKind) -> Option<usize> {
    let path = match selected {
        CalleeKind::External(name) | CalleeKind::Instantiated(name, _) => name,
        _ => return None,
    };
    let indices = redirects.entries.get(path)?;
    indices
        .iter()
        .copied()
        .find(|position| redirects.bindings[*position].selected == *selected)
}
