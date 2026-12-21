//! Source coroutines: their identities, captures, boxed futures and async entries.

use incan_mir_plan_native::{
    Callee, CalleeKind, Carrier, EnumDeclaration, ExternalFunction, Function, Local, Operand, Parameter, Place,
    PlanType, Projection, SourceSpan, TerminatorKind, Unwind, block as plan_block, carrier_position,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParam};
use incan_semantics_core::{
    IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
};

use crate::call_arguments::{CallFrame, owned_collection, stored_parameter_type_for_frame};
use crate::classes::{frame_type, function_name, is_named_program_entry, is_program_entry};
use crate::entry_frames::AsyncRunner;
use crate::explicit_arguments::direct_view_access;
use crate::frame::{
    Builder, cleanup_exit, drop_all_owned, forget_moved_arguments, forget_owned, place_type, terminate_call,
};
use crate::layout_types::{mutable_receiver_type, native_source_type, shared_receiver_type};
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::table_position;
use crate::unions::collect_unions;

/// Validate source coroutine identities and captures before native storage is selected by rustc.
pub fn validate_futures(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    intrinsics: &[EnumDeclaration],
    recorded: &crate::RecordedLayouts,
) -> Result<(), String> {
    for body in &module.bodies {
        if !body.is_async {
            continue;
        }
        match &body.canonical {
            Some(identity) => {
                if identity.kind != SemanticSourceTargetKind::Function
                    && identity.kind != SemanticSourceTargetKind::Method
                {
                    return Err("unsupported Body IR async callable identity".into());
                }
            }
            None => return Err("unsupported Body IR async body without canonical identity".into()),
        }
        if body.type_parameters.is_empty() {
            capture_types(constructors, module, body, intrinsics, recorded.is_generator(body)?)?;
        }
    }
    Ok(())
}

/// Separate coroutine and integer main bodies from their process entry and construction shims.
pub fn evaluator_name(module: &BodyIrModule, body: &Body) -> String {
    evaluator_name_for(module, body, function_name(module, body))
}

/// Derive the evaluator from the exact declared native name already resolved by the caller.
pub(crate) fn evaluator_name_for(module: &BodyIrModule, body: &Body, name: String) -> String {
    use incan_lang::lang::stdlib::{RESTRICTED_COROUTINE_PREFIX, RESTRICTION_GUARD_TYPE};

    if body.is_async {
        if body
            .locals
            .iter()
            .any(|local| matches!(&local.ty, IncanType::RustInteropPath(path) if path == RESTRICTION_GUARD_TYPE))
        {
            return format!("{RESTRICTED_COROUTINE_PREFIX}{name}");
        }
        return format!("__incan_async_body_{name}");
    }
    if is_named_program_entry(module, body, &name) && body.return_type == IncanType::Primitive(IncanPrimitiveType::Int)
    {
        return format!("__incan_integer_{name}");
    }
    name
}

/// The synchronous function that drives one async test's coroutine for the native test harness.
pub fn async_test_name(native: &str) -> String {
    format!("__incan_test_{native}")
}

/// Retain owned captures, including declaration-owned rest packs, and at most one nominal loan. A borrowed input
/// is captured as its loan, which the future holds until it completes. A model or collection input left to inference
/// is captured at the storage its evaluator receives: a collection the frame consumes is owned, any other is its loan.
fn capture_types(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<Vec<PlanType>, String> {
    let mut fields = Vec::with_capacity(body.params.len());
    let mut loans = 0;
    for parameter in &body.params {
        let local = &body.locals[parameter.local.index()];
        let mut ty = frame_type(
            constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            local,
            intrinsics,
            "",
        )?;
        match parameter.input_access {
            IncanInputAccess::Shared | IncanInputAccess::InferredShared => ty = shared_receiver_type(ty)?,
            IncanInputAccess::Exclusive => ty = mutable_receiver_type(ty)?,
            // The ordinary caller and evaluator already agree on nominal and collection slot storage, including a
            // `mut` loan and an owned consumed collection.
            IncanInputAccess::Inferred if matches!(ty, PlanType::Model(..)) || owned_collection(&ty) => {
                ty = stored_parameter_type_for_frame(body, parameter, ty, generator)?;
            }
            _ => {}
        }
        validate_collection_capture(parameter, &ty)?;
        if matches!(ty, PlanType::ModelRef(..) | PlanType::ModelMutRef(..)) {
            loans += 1;
        }
        if parameter.mutable && ty == PlanType::String {
            return Err("unsupported Body IR async mutable string capture".into());
        }
        fields.push(ty);
    }
    if loans > 1 {
        return Err("unsupported Body IR async future with multiple borrowed captures".into());
    }
    Ok(fields)
}

/// Rest parameters own their checked packs and a consumed collection input is taken owned; any other collection
/// parameter retains the caller-owned borrow.
fn validate_collection_capture(parameter: &CallableParam, ty: &PlanType) -> Result<(), String> {
    let kind = parameter.kind;
    match ty {
        _ if parameter.native_owned => Ok(()),
        PlanType::List(..) if kind != IncanCallableParamKind::RestPositional => {
            Err("unsupported Body IR async borrowed list capture".into())
        }
        PlanType::Dict(..) if kind != IncanCallableParamKind::RestKeyword => {
            Err("unsupported Body IR async borrowed dictionary capture".into())
        }
        PlanType::Set(_) => Err("unsupported Body IR async borrowed set capture".into()),
        _ => Ok(()),
    }
}

/// Construct a source or SDK future now and pin it, preserving deferred body execution and native obligations.
pub fn construct_boxed_future(
    builder: &mut Builder,
    callee: CalleeKind,
    types: Vec<PlanType>,
    output: PlanType,
    arguments: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let name = future_constructor_name(&builder.name, &builder.helper_site_suffix());
    let constructor = boxed_future_constructor(name, callee, types, output, span.clone())?;
    construct_planned_future(builder, constructor, arguments, destination, span);
    Ok(())
}

/// Call the exact issued future constructor, moving already evaluated arguments into its boxed result.
pub(crate) fn construct_planned_future(
    builder: &mut Builder,
    constructor: Function,
    arguments: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) {
    let name = constructor.name.clone();
    builder.synthesized.push(constructor);
    forget_moved_arguments(builder, &arguments);
    let local = destination.local;
    terminate_call(builder, CalleeKind::Planned(name), arguments, destination, span);
    builder.owned.push(local);
}

/// Identify one boxed future through its executable owner and checked lexical position.
pub(crate) fn future_constructor_name(owner: &str, site: &str) -> String {
    format!("__incan_future_ctor_{owner}{site}")
}

/// Retain one exact boxed-future ABI for both call-site shims and a library's exported async constructor.
pub fn boxed_future_constructor(
    name: String,
    callee: CalleeKind,
    types: Vec<PlanType>,
    output: PlanType,
    span: SourceSpan,
) -> Result<Function, String> {
    Ok(BoxedFutureDeclaration::new(name, callee, types, output, span).lower())
}

/// A boxed future's native signature and the declared callee rustc invokes to create it.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BoxedFutureDeclaration {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    callee: Callee,
}

impl BoxedFutureDeclaration {
    /// Form the executable product of a constructor whose placed ABI is still shared by the frame roster.
    pub(crate) fn lower_borrowed(&self) -> Function {
        Self {
            name: self.name.clone(),
            parameters: self.parameters.clone(),
            result: self.result.clone(),
            callee: self.callee.clone(),
        }
        .lower()
    }

    /// Declare the capture ABI and exact boxed evaluator without constructing the placeholder function.
    pub(crate) fn new(
        name: String,
        kind: CalleeKind,
        types: Vec<PlanType>,
        output: PlanType,
        span: SourceSpan,
    ) -> Self {
        let parameters = types
            .into_iter()
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("capture{index}"),
                ty,
                span: span.clone(),
            })
            .collect();
        Self {
            name,
            parameters,
            result: PlanType::Future(vec![output]),
            callee: Callee { kind, span },
        }
    }

    /// Lend the callable metadata from which rustc constructs the boxed future.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.callee.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: Some(&self.callee),
        }
    }

    /// Produce the canonical Plan record for the constructor. Rustc builds its execution from the declaration.
    pub(crate) fn lower(self) -> Function {
        let Self {
            name,
            parameters,
            result,
            callee,
        } = self;
        let span = &callee.span;
        let mut locals = Vec::with_capacity(parameters.len() + 1);
        locals.push(Local {
            ty: result.clone(),
            span: span.clone(),
        });
        locals.extend(parameters.iter().map(|parameter| Local {
            ty: parameter.ty.clone(),
            span: span.clone(),
        }));
        let blocks = vec![plan_block(Vec::new(), TerminatorKind::Unreachable, span)];
        let mut function = Function::new(name, parameters, result, locals, blocks, span.clone());
        function.future_callee = Some(callee);
        function
    }
}

/// Capture evaluated arguments by value and return a native coroutine with its physical output ABI.
pub(crate) fn construct_future(
    module: &BodyIrModule,
    builder: &mut Builder,
    frame: CallFrame<'_>,
    arguments: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let body = frame.signature;
    let (fields, output) = source_future_storage(
        builder.constructors(),
        module,
        body,
        &builder.intrinsics,
        &collect_unions(module),
        frame.is_generator(&builder.program.recorded)?,
    )?;
    if direct_view_access(body).is_some() {
        if destination.projection != Projection::Whole {
            return Err("unsupported Body IR projected async returned view carrier".into());
        }
        builder.locals[table_position(destination.local)].ty = PlanType::Future(vec![output.clone()]);
    }
    construct_boxed_future(
        builder,
        CalleeKind::Planned(evaluator_name(module, body)),
        fields,
        output,
        arguments,
        destination,
        span,
    )
}

/// Close capture and output storage identically for an authored call and its future helper declaration.
pub(crate) fn source_future_storage(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    intrinsics: &[EnumDeclaration],
    unions: &[IncanType],
    generator: bool,
) -> Result<(Vec<PlanType>, PlanType), String> {
    if is_program_entry(module, body) {
        return Err("unsupported Body IR calling async main".into());
    }
    let captures = capture_types(constructors, module, body, intrinsics, generator)?;
    let output = native_source_type(
        constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        unions,
        &body.return_type,
        intrinsics,
        "",
    )?;
    let output = match direct_view_access(body) {
        Some(IncanInputAccess::Shared) => shared_receiver_type(output)?,
        Some(IncanInputAccess::Exclusive) => mutable_receiver_type(output)?,
        Some(_) => return Err("invalid Body IR returned view access".into()),
        None => output,
    };
    Ok((captures, output))
}

/// Retain a native suspension and an explicit cancellation edge; the adapter emits only the pinned poll plumbing.
pub fn await_future(builder: &mut Builder, future: Place, destination: Place, span: &SourceSpan) -> Result<(), String> {
    // The checked suspension already retains its output. Rustc validates the native Future obligation and exact poll
    // output.
    let incoming = builder.owned.clone();
    let current = builder.current;
    let cancelled = builder.new_block(span);
    builder.select(cancelled);
    drop_all_owned(builder, span);
    builder.finish(TerminatorKind::CoroutineDrop, span);
    builder.current = current;
    builder.owned = incoming;
    let after = builder.new_block(span);
    let unwind = Unwind::Cleanup(cleanup_exit(builder, span));
    forget_owned(builder, future.local);
    if matches!(
        place_type(&builder.locals, &destination),
        PlanType::String
            | PlanType::Future(_)
            | PlanType::Enum(..)
            | PlanType::Model(..)
            | PlanType::List(..)
            | PlanType::Set(_)
            | PlanType::Dict(..)
    ) {
        builder.owned.push(destination.local);
    }
    let drop_unwind = Unwind::Cleanup(cleanup_exit(builder, span));
    builder.finish(
        TerminatorKind::Await(future, destination, after, cancelled, unwind, drop_unwind),
        span,
    );
    builder.select(after);
    Ok(())
}

/// The part of an evaluator declaration needed by its constructor or executor wrapper.
#[derive(Clone, Copy)]
pub(crate) struct AsyncEvaluator<'a> {
    pub(crate) name: &'a str,
    pub(crate) implicit_yield: Option<&'a Parameter>,
    pub(crate) parameters: &'a [Parameter],
    pub(crate) output: &'a PlanType,
    pub(crate) span: &'a SourceSpan,
}

impl<'a> From<&'a Function> for AsyncEvaluator<'a> {
    /// Lend the signature of an authenticated, already lowered record.
    fn from(function: &'a Function) -> Self {
        Self {
            name: &function.name,
            implicit_yield: None,
            parameters: &function.parameters,
            output: &function.return_type,
            span: &function.span,
        }
    }
}

impl AsyncEvaluator<'_> {
    /// Export the boxed-future ABI under the checked public name.
    pub(crate) fn exported_constructor(self, name: String) -> BoxedFutureDeclaration {
        BoxedFutureDeclaration::new(
            name,
            CalleeKind::Planned(self.name.to_owned()),
            self.implicit_yield
                .into_iter()
                .chain(self.parameters)
                .map(|parameter| parameter.ty.clone())
                .collect(),
            self.output.clone(),
            self.span.clone(),
        )
    }
}

/// Declare an async program or test entry from the checked output and the selected Result carrier.
pub(crate) fn declare_async_entry(
    evaluator: AsyncEvaluator<'_>,
    intrinsics: &[EnumDeclaration],
    entry_name: &str,
) -> Result<(AsyncRunner, BoxedFutureDeclaration), String> {
    let span = evaluator.span;
    let future = PlanType::Future(vec![evaluator.output.clone()]);
    let constructor_name = format!("__incan_{entry_name}_future");
    let constructor = BoxedFutureDeclaration::new(
        constructor_name.clone(),
        CalleeKind::Planned(evaluator.name.to_owned()),
        Vec::new(),
        evaluator.output.clone(),
        span.clone(),
    );
    let mut path = "incan_native_runtime::run_future_entry";
    let mut arguments = vec![future.clone()];
    if *evaluator.output != PlanType::Unit {
        let PlanType::Enum(owner, _) = evaluator.output else {
            return Err("unsupported Body IR async main output".into());
        };
        let index = carrier_position(*owner);
        let Some(declaration) = usize::try_from(index).ok().and_then(|slot| intrinsics.get(slot)) else {
            return Err("unsupported Body IR async main outside a standard Result".into());
        };
        if declaration.carrier != Carrier::Result || declaration.variants.len() != 2 {
            return Err("unsupported Body IR async main outside a standard Result".into());
        }
        let errors = &declaration.variants[1].fields;
        if errors.len() != 1 {
            return Err("unsupported Body IR async main error arity".into());
        }
        arguments = vec![errors[0].clone(), future.clone()];
        path = "incan_native_runtime::run_result_future_entry";
    }
    let external = ExternalFunction {
        path: path.into(),
        type_arguments: arguments,
        parameters: vec![future],
        return_type: evaluator.output.clone(),
        span: span.clone(),
    };
    Ok((
        AsyncRunner::new(entry_name.to_owned(), constructor_name, external),
        constructor,
    ))
}

/// Use the same retained output ABI for source and SDK futures; construction identity stays with the call.
pub fn future_type(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    ty: &IncanType,
    intrinsics: &[EnumDeclaration],
) -> Result<Option<PlanType>, String> {
    let IncanType::Generic { base, args } = ty else {
        return Ok(None);
    };
    if base != "Awaitable" {
        return Ok(None);
    }
    if args.len() != 1 {
        return Err("unsupported Body IR async future output arity".into());
    }
    let unions = collect_unions(module);
    let carrier = native_source_type(
        constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        &unions,
        ty,
        intrinsics,
        "",
    )?;
    Ok(Some(carrier))
}

/// Identify owned pinned future storage independently of its retained output layout.
pub fn is_future(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Future(_))
}
