//! Lower one function: its body builder, frame parameters, locals, scopes, and entrypoint effects.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, Constant, EnumDeclaration, ExternalFunction, Function, GenericLoan, Local, NativeAttribute, Parameter,
    PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, EntrypointEffect};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, IncanType};

use crate::async_::{AsyncEvaluator, evaluator_name, is_future};
use crate::attributes::native_attributes;
use crate::call_arguments::{owned_collection, stored_parameter_type_for_frame};
use crate::checked_values::{builder_location, indexed_location, line_starts};
use crate::classes::{body_module_identity, body_type_bindings, frame_type, function_name, is_program_entry};
use crate::closure_evaluator::LiftedDeclaration;
use crate::closures::{function_pointer_storage, return_representation, validate_callable_representation};
use crate::computed_statics::{ModuleInitializationCall, enters_module_initialization};
use crate::decorator_caches::{DecoratorFrame, callable_name_profile, frame_name, validate_binding_policy};
use crate::entry_frames::IntegerEntry;
use crate::explicit_arguments::direct_view_access;
use crate::frame::{Builder, drop_all_owned, literal, read_place, temporary, text_literal};
use crate::frame_instances::{InstanceAbi, entry_result};
use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_storage_inputs::FrameStorageProjection;
use crate::generators::{generator_shape, producer_frame, producer_name};
use crate::layout_types::native_source_type;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::redo_counts::record_lowering;
use crate::result_requirements::validate_result_requirements;
use crate::signature_lifetimes::{NominalSignatureKey, SignatureLoans, signature_lifetimes};
use crate::statements::{is_nominal_type, is_owned_callable, lower_block};
use crate::traits::append_default_type_bindings;
use crate::type_parameters::{Instance, substitute};
use crate::unions::retain_body_unions;
use internal_models_native::namespace_nominal_records::FrameStorageFacts;

#[path = "frame_native_uses.rs"]
mod native_uses;

#[path = "function_frame_storage.rs"]
mod storage;
pub(crate) use storage::frame_parameter_type_for_frame;
use storage::{frame_local_storage, frame_parameters_at};
pub use storage::{frame_parameter_type, frame_parameters};

/// A lowered frame with the runtime externals it calls, the instances it requests and the functions it lifted.
pub type LoweredFrame = (Function, Vec<ExternalFunction>, Vec<Instance>, Vec<Function>);

/// The checked callable's native ABI, source location, and decorator role. It owns no executable storage.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct FrameDeclaration {
    #[serde(skip)]
    line_starts: Arc<[i64]>,
    module_identity: Result<String, String>,
    #[serde(with = "crate::receipt_fields::maybe_shared")]
    module_initializer: Option<Arc<ModuleInitializationCall>>,
    parameters: Vec<Parameter>,
    return_type: PlanType,
    producer: Result<Option<ProducerDeclaration>, String>,
    selected_name: String,
    cached_decorator: i64,
    initializing_decorator: Option<CanonicalSymbolId>,
    span: SourceSpan,
    is_async: bool,
    program_entry: bool,
    integer_entry: Option<IntegerEntry>,
    attributes: Vec<NativeAttribute>,
    retained_result_source: i64,
    signature_loans: Result<FrameSignatureLoans, String>,
    locals: Option<CheckedFrameLocals>,
    authored_storage: Option<FrameStorageFacts>,
    #[serde(with = "crate::receipt_fields::maybe_shared")]
    text_loops: Option<Arc<[internal_models_native::namespace_nominal_records::TextLoopFacts]>>,
    native_effects: Vec<Callee>,
    rust_items: Vec<String>,
    required_callables: Vec<crate::frame_method_arguments::CheckedCallableRequest>,
    helpers: Vec<LiftedDeclaration>,
    /// Native selections closed before this declaration's executable lease is opened.
    #[serde(skip)]
    pub(crate) operation_table: Option<incan_mir_plan_native::operation_recipe::FrameOperationTable>,
    /// Borrowed native helper declarations bound by the exact pending roster.
    #[serde(skip)]
    pub(crate) operation_helpers: BTreeMap<usize, Arc<LiftedDeclaration>>,
}

/// The entry setup calls one frame declaration selected, in the order its entry block makes them.
struct FramePrologue {
    /// The program entry loads its invocation's authority first.
    invocation: Option<ExternalFunction>,
    /// A linked module initializer the frame enters before its body.
    initializer: Option<ExternalFunction>,
    /// The program entry then installs its panic hook.
    panic_hook: Option<ExternalFunction>,
    /// Every `f32` parameter is validated finite on entry through this one call.
    float_ingress: Option<ExternalFunction>,
    /// Each retained entry effect materializes its text and prints it.
    effects: Vec<[ExternalFunction; 2]>,
}

impl FramePrologue {
    /// Lend every selected call to the frame's roster in entry order.
    fn externals(self) -> Vec<ExternalFunction> {
        let mut externals: Vec<_> = [self.invocation, self.initializer, self.panic_hook, self.float_ingress]
            .into_iter()
            .flatten()
            .collect();
        externals.extend(self.effects.into_iter().flatten());
        externals
    }
}

/// The generator's checked native symbol and hidden yield input, shared by frame storage and the native signature.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProducerDeclaration {
    name: String,
    yield_parameter: Parameter,
}

/// Native local carriers resolved from a checked declaration and its authenticated iteration facts.
#[derive(serde::Serialize, serde::Deserialize)]
struct CheckedFrameLocals {
    /// Return slot and source locals in checked order.
    types: Vec<PlanType>,
    /// Final carriers whose constructors still need their provisional type during lowering.
    final_carriers: BTreeMap<usize, PlanType>,
    /// The slots polled by this frame, in checked local numbering.
    iteration: Vec<i64>,
}

/// Lifetime inputs of the frame's native declaration. They can be prepared from the checked signature alone.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct FrameSignatureLoans {
    lifetimes: SignatureLoans,
    generic: Vec<GenericLoan>,
}

/// Inputs moved or borrowed from a declaration to open an executable builder.
struct FrameStart<'a> {
    line_starts: Arc<[i64]>,
    module_identity: Result<String, String>,
    parameters: &'a [Parameter],
    return_type: &'a PlanType,
    generator: bool,
    selected_name: String,
    cached_decorator: i64,
    initializing_decorator: Option<CanonicalSymbolId>,
    locals: Option<CheckedFrameLocals>,
    authored_storage: Option<FrameStorageFacts>,
    text_loops: Option<Arc<[internal_models_native::namespace_nominal_records::TextLoopFacts]>>,
}

/// Build a concrete frame and retain its instance requests and lifted functions.
///
/// 1. Validate its decorator role and declared ABI.
/// 2. Initialize storage and lower the checked executable body.
/// 3. Retain producer and program entry wrappers with the completed frame.
#[allow(clippy::too_many_arguments)]
pub fn lower_function(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    source: &str,
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    type_arguments: &[IncanType],
    role: DecoratorFrame,
    callable_defaults: &[crate::generic_callable_defaults::GenericCallableDefault],
) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
    FrameSelection {
        module,
        program,
        body,
        unions,
        file,
        type_arguments,
        role,
    }
    .prepare_eager(line_starts(source).into(), intrinsics, callable_defaults)
    .open(NamespaceBodyDemand::GenericInstance)?
    .lower_with_defaults(callable_defaults)
}

/// Checked scope and placement of one ordinary frame or closed instance.
pub(crate) struct FrameSelection<'a> {
    pub(crate) module: &'a BodyIrModule,
    pub(crate) program: &'a ProgramContext,
    pub(crate) body: &'a Body,
    pub(crate) unions: &'a [IncanType],
    pub(crate) file: &'a str,
    pub(crate) type_arguments: &'a [IncanType],
    pub(crate) role: DecoratorFrame,
}

/// One selected owner after ABI preparation, with its executable still unopened.
pub(crate) struct PreparedFrame<'a> {
    frame: FrameSelection<'a>,
    intrinsics: &'a [EnumDeclaration],
    declaration: Result<FrameDeclaration, crate::method_refusals::FrameRefusal>,
}

/// The selected checked payload, lent by the current unit or restored by its record reader.
pub(crate) struct OpenFrame<'a> {
    frame: FrameSelection<'a>,
    intrinsics: &'a [EnumDeclaration],
    declaration: Result<ExecutableFrameDeclaration, crate::method_refusals::FrameRefusal>,
    executable: Cow<'a, Body>,
}

/// ABI and the operation authority required to enter a checked executable builder.
struct ExecutableFrameDeclaration {
    abi: FrameDeclaration,
    operations: incan_mir_plan_native::operation_recipe::FrameOperationTable,
}

impl<'a> FrameSelection<'a> {
    /// Prepare a single source frame and leave the body lease untouched.
    pub(crate) fn prepare(self, source: &str, intrinsics: &'a [EnumDeclaration]) -> PreparedFrame<'a> {
        self.prepare_at(line_starts(source).into(), intrinsics)
    }

    /// Prepare a checked frame using the position index shared by its source owner.
    pub(crate) fn prepare_at(self, starts: Arc<[i64]>, intrinsics: &'a [EnumDeclaration]) -> PreparedFrame<'a> {
        self.prepare_eager(starts, intrinsics, &[])
    }

    /// Close eager declarations through the same inputs as prepared frames before opening the executable.
    fn prepare_eager(
        self,
        starts: Arc<[i64]>,
        intrinsics: &'a [EnumDeclaration],
        defaults: &[crate::generic_callable_defaults::GenericCallableDefault],
    ) -> PreparedFrame<'a> {
        let declaration = self.declare(starts, intrinsics).and_then(|mut declaration| {
            self.declare_selected_inputs_with_defaults(
                intrinsics,
                self.role.checked_role(),
                &mut declaration,
                defaults,
            )?;
            Ok(declaration)
        });
        self.with_declaration(intrinsics, declaration)
    }

    /// Determine the declaration inputs independently of the executable reader.
    pub(crate) fn declare(
        &self,
        starts: Arc<[i64]>,
        intrinsics: &[EnumDeclaration],
    ) -> Result<FrameDeclaration, crate::method_refusals::FrameRefusal> {
        let generator = self
            .program
            .recorded
            .is_generator_for_role(self.body, self.role.checked_role())?;
        prepare_frame_declaration(
            self.module,
            self.program,
            self.body,
            self.unions,
            starts,
            self.file,
            intrinsics,
            self.type_arguments,
            self.role,
            generator,
        )
    }

    /// Rejoin the prepared declaration with this exact scope ahead of demand.
    pub(crate) fn with_declaration(
        self,
        intrinsics: &'a [EnumDeclaration],
        declaration: Result<FrameDeclaration, crate::method_refusals::FrameRefusal>,
    ) -> PreparedFrame<'a> {
        PreparedFrame {
            frame: self,
            intrinsics,
            declaration,
        }
    }
}

impl<'a> PreparedFrame<'a> {
    /// Include the checked instance's native loan facts in the ABI before either consumer sees it.
    pub(crate) fn with_instance_abi(mut self, abi: Option<InstanceAbi>) -> Self {
        if let Some(abi) = abi
            && let Ok(declaration) = &mut self.declaration
        {
            declaration.include_instance_abi(abi);
        }
        self
    }

    /// Lend the prepared native signature without opening this frame's executable role.
    pub(crate) fn signature(&self) -> Result<crate::OrdinaryFrameSignature<'_>, String> {
        self.declaration
            .as_ref()
            .map_err(ToString::to_string)?
            .ordinary_signature()
    }

    /// Lend the declared evaluator ABI so entry and export wrappers can be issued before body demand.
    pub(crate) fn async_evaluator(&self) -> Option<AsyncEvaluator<'_>> {
        self.declaration.as_ref().ok()?.async_evaluator()
    }

    /// Open exactly the selected checked frame. Admission keeps its existing priority over an ABI refusal.
    pub(crate) fn open(self, demand: NamespaceBodyDemand) -> Result<OpenFrame<'a>, String> {
        let declaration = match self.declaration {
            Ok(mut abi) => {
                let operations = abi
                    .operation_table
                    .take()
                    .ok_or_else(|| format!("checked frame {} has no native operation table", abi.native_owner()))?;
                Ok(ExecutableFrameDeclaration { abi, operations })
            }
            Err(refusal) => Err(refusal),
        };
        let demand = self.frame.role.executable_demand(demand);
        let executable = self.frame.program.recorded.executable(self.frame.body, demand)?;
        Ok(OpenFrame {
            frame: self.frame,
            intrinsics: self.intrinsics,
            declaration,
            executable,
        })
    }
}

impl OpenFrame<'_> {
    /// Consume the selected executable and its prepared ABI. Restored Body IR is released when lowering returns.
    pub(crate) fn lower(self) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
        self.lower_with_defaults(&[])
    }

    /// Apply the admitted omission authority after opening the exact checked template.
    pub(crate) fn lower_with_defaults(
        mut self,
        defaults: &[crate::generic_callable_defaults::GenericCallableDefault],
    ) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
        let frame = self.frame;
        if defaults
            .iter()
            .any(crate::generic_callable_defaults::GenericCallableDefault::demanded)
        {
            crate::generic_callable_defaults::specialize_default_calls(
                frame.module,
                frame.program,
                self.executable.to_mut(),
                defaults,
            )?;
        }
        lower_frame_body(
            frame.module,
            frame.program,
            &self.executable,
            frame.unions,
            frame.file,
            self.intrinsics,
            frame.type_arguments,
            defaults,
            self.declaration?,
        )
    }
}

impl FrameDeclaration {
    /// Lend the checked effects that can be restored under this sealed operation owner.
    pub(crate) fn checked_header_effects(&self) -> Option<crate::NativeFrameEffects<'_>> {
        self.operation_table.as_ref().map(|_| self.effect_view())
    }

    /// Select the single ordered declaration view shared with the executable's typed targets.
    fn effect_view(&self) -> crate::NativeFrameEffects<'_> {
        crate::NativeFrameEffects {
            legacy: &self.native_effects,
            operations: self.operation_table.as_ref(),
        }
    }

    /// Remove each moved declaration effect after the existing closure and deferred ordering complete.
    pub(crate) fn compact_native_effects(&mut self) -> Result<(), String> {
        let Some(table) = self.operation_table.as_ref() else {
            return Ok(());
        };
        crate::operation_recipes::compact_native_effects(table, &mut self.native_effects)
    }

    /// Restore the checked table only when its shared declarations fit the paired control segment.
    pub(crate) fn attach_operations(
        &mut self,
        table: incan_mir_plan_native::operation_recipe::FrameOperationTable,
    ) -> Result<(), String> {
        crate::operation_recipes::verify_native_effects(&table, self.native_effects.len())?;
        self.operation_table = Some(table);
        Ok(())
    }

    /// Lend the line index once per source when encoding the body's prepared recipe.
    pub(crate) fn source_lines(&self) -> &Arc<[i64]> {
        &self.line_starts
    }

    /// Rejoin the source's shared line index after admitting the recipe receipt.
    pub(crate) fn attach_source_lines(&mut self, lines: &Arc<[i64]>) {
        self.line_starts = Arc::clone(lines);
    }

    /// Transfer each declared helper to the unit roster before granting the owning frame a body lease.
    pub(crate) fn take_lifted_declarations(&mut self) -> Vec<LiftedDeclaration> {
        std::mem::take(&mut self.helpers)
    }

    /// Apply checked generic loan provenance to the exact ABI shared by the declaration and body readers.
    pub(crate) fn include_instance_abi(&mut self, abi: InstanceAbi) {
        if let Ok(loans) = &mut self.signature_loans {
            if !abi.lifetimes.is_empty() {
                loans.lifetimes = abi.lifetimes;
            }
            loans.generic.extend(abi.loans);
        }
    }

    /// Lend the native owner symbol, using a generator's declared producer when it has one.
    pub(crate) fn native_owner(&self) -> &str {
        self.producer
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map_or(self.selected_name.as_str(), |producer| &producer.name)
    }

    /// Transfer the exact callable applications selected by this frame's declarations to the unit roster.
    pub(crate) fn take_required_callables(&mut self) -> Vec<crate::frame_method_arguments::CheckedCallableRequest> {
        std::mem::take(&mut self.required_callables)
    }

    /// Lend the checked callable declaration without coupling the consumer to its body.
    pub(crate) fn ordinary_signature(&self) -> Result<crate::OrdinaryFrameSignature<'_>, String> {
        let producer = self.producer.as_ref().map_err(Clone::clone)?;
        let loans = self.signature_loans.as_ref().map_err(Clone::clone)?;
        Ok(crate::OrdinaryFrameSignature {
            name: self.native_owner(),
            parameters: &self.parameters,
            yield_parameter: producer.as_ref().map(|producer| &producer.yield_parameter),
            return_type: &self.return_type,
            span: &self.span,
            is_async: self.is_async,
            attributes: &self.attributes,
            signature_lifetimes: &loans.lifetimes,
            generic_loans: &loans.generic,
            retained_result_source: self.retained_result_source,
            injected_call: None,
            native_effects: self.effect_view(),
            rust_items: &self.rust_items,
            future_callee: None,
        })
    }

    /// Whether this callable declares a separate producer and lazy wrapper.
    pub(crate) fn has_generator_constructor(&self) -> bool {
        self.producer.as_ref().is_ok_and(Option::is_some)
    }

    /// Transfer the separately selected process entry to the declaration roster before requesting the evaluator.
    pub(crate) fn take_integer_entry(&mut self) -> Option<IntegerEntry> {
        self.integer_entry.take()
    }

    /// Declare the entry setup and exact float ingress in their frame order, before any body is opened.
    pub(crate) fn prologue_externals(&self, module: &BodyIrModule, file: &str) -> Vec<ExternalFunction> {
        self.prologue(module, file).externals()
    }

    /// Select the entry setup calls once from this declaration. The roster lends them and the frame's entry block
    /// emits them, so lowering selects none of its own.
    fn prologue(&self, module: &BodyIrModule, file: &str) -> FramePrologue {
        let entry = |call: FrameRuntimeCall| self.program_entry.then(|| call.declare(&self.span));
        let effects = if self.program_entry && !self.is_async && !self.has_generator_constructor() {
            module
                .entrypoint_effects
                .iter()
                .map(|effect| {
                    let EntrypointEffect::PrintText { span, .. } = effect;
                    let span = indexed_location(&self.line_starts, span, file);
                    [
                        FrameRuntimeCall::ConcatText.declare(&span),
                        FrameRuntimeCall::PrintLine.declare(&span),
                    ]
                })
                .collect()
        } else {
            Vec::new()
        };
        FramePrologue {
            invocation: entry(FrameRuntimeCall::InitializeInvocation),
            initializer: self
                .module_initializer
                .as_ref()
                .and_then(|call| call.external(&self.span)),
            panic_hook: entry(FrameRuntimeCall::InitializePanicHook),
            float_ingress: self
                .parameters
                .iter()
                .any(|parameter| parameter.ty == PlanType::F32)
                .then(|| FrameRuntimeCall::ValidateFloat.declare(&self.span)),
            effects,
        }
    }

    /// Lend the declared native storage order, including callable bindings that settle when their site runs.
    pub(crate) fn local_types(&self) -> Option<impl Iterator<Item = &PlanType>> {
        let storage = self.locals.as_ref()?;
        let (output, authored) = storage.types.split_first()?;
        let yield_type = self
            .producer
            .as_ref()
            .ok()?
            .as_ref()
            .map(|producer| &producer.yield_parameter.ty);
        let authored = authored
            .iter()
            .enumerate()
            .map(|(position, ty)| storage.final_carriers.get(&(position + 1)).unwrap_or(ty));
        Some(std::iter::once(output).chain(yield_type).chain(authored))
    }

    /// Lend the checked location shared by a native frame and the storage it initializes.
    pub(crate) fn span(&self) -> &SourceSpan {
        &self.span
    }

    /// Lend the checked evaluator ABI, including the native symbol used by an entry wrapper.
    pub(crate) fn async_evaluator(&self) -> Option<AsyncEvaluator<'_>> {
        if !self.is_async {
            return None;
        }
        let producer = self.producer.as_ref().ok()?.as_ref();
        Some(AsyncEvaluator {
            name: producer.map_or(&self.selected_name, |producer| &producer.name),
            implicit_yield: producer.map(|producer| &producer.yield_parameter),
            parameters: &self.parameters,
            output: &self.return_type,
            span: &self.span,
        })
    }
}

/// Determine an ordinary or instantiated frame's ABI from the checked callable facts and shared layouts.
/// A generator producer's executable return slot is unit, independently of the declared generator type.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_frame_declaration(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    starts: Arc<[i64]>,
    file: &str,
    intrinsics: &[EnumDeclaration],
    type_arguments: &[IncanType],
    role: DecoratorFrame,
    generator: bool,
) -> Result<FrameDeclaration, crate::method_refusals::FrameRefusal> {
    let constructors: &ConstructorIndex = &program.constructors;
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    let span = indexed_location(&starts, &body.span, file);
    let selected_name = frame_name(evaluator_name(module, body), role);
    let (cached_decorator, initializing_decorator) = frame_decorator_role(module, body, role)?;
    validate_callable_representation(body)?;
    validate_result_requirements(body, nominals, enums)?;
    let declared_carrier = match native_source_type(
        constructors,
        nominals,
        enums,
        unions,
        &body.return_type,
        intrinsics,
        file,
    ) {
        Ok(carrier) => carrier,
        Err(reason) => {
            let mut frame = body.name.clone();
            if let Some(parameter) = body.params.first() {
                frame += &format!(" on {}", body.locals[parameter.local.index()].ty);
            }
            return Err(format!("{reason} in {frame} return ABI").into());
        }
    };
    let declared_type = return_representation(body, declared_carrier)?;
    let (return_type, producer) = if generator {
        validate_producer_parameters(constructors, module, body, intrinsics)?;
        (
            PlanType::Unit,
            producer_declaration(&selected_name, &declared_type, &span).map(Some),
        )
    } else {
        (declared_type, Ok(None))
    };
    let program_entry = is_program_entry(module, body);
    validate_entry_signature(module, body, &return_type, intrinsics, program_entry)?;
    let parameters = frame_parameters_at(constructors, module, body, &starts, file, intrinsics, generator)?;
    let integer_entry = (program_entry && return_type == PlanType::Int)
        .then(|| IntegerEntry::new(function_name(module, body), selected_name.clone(), span.clone()));
    let module_identity = body_module_identity(body);
    let module_initializer = if enters_module_initialization(body) {
        module_identity
            .as_ref()
            .ok()
            .and_then(|owner| program.initializers.entry(owner))
            .cloned()
    } else {
        None
    };
    let signature_loans = prepare_signature_loans(
        body,
        program,
        module,
        unions,
        intrinsics,
        file,
        type_arguments,
        (&return_type, parameters.len()),
    );
    Ok(FrameDeclaration {
        line_starts: starts,
        module_identity,
        module_initializer,
        parameters,
        return_type,
        producer,
        selected_name,
        cached_decorator,
        initializing_decorator,
        span,
        is_async: body.is_async,
        program_entry,
        integer_entry,
        attributes: native_attributes(body),
        retained_result_source: retained_result_source(body),
        signature_loans,
        locals: None,
        authored_storage: None,
        text_loops: None,
        native_effects: Vec::new(),
        rust_items: Vec::new(),
        required_callables: Vec::new(),
        helpers: Vec::new(),
        operation_table: None,
        operation_helpers: BTreeMap::new(),
    })
}

/// Declare the producer from the checked result carrier, before opening its lexical frame.
fn producer_declaration(
    name: &str,
    declared_type: &PlanType,
    span: &SourceSpan,
) -> Result<ProducerDeclaration, String> {
    let (leaf, depth) = generator_shape(declared_type).ok_or("unsupported Body IR generator return type")?;
    Ok(ProducerDeclaration {
        name: producer_name(name),
        yield_parameter: Parameter {
            name: "__incan_yield".into(),
            ty: PlanType::GeneratorYield(leaf, depth),
            span: span.clone(),
        },
    })
}

/// Emit one checked body against its prepared ABI. Source-order lowering still settles its helper and instance
/// requests, and signature loan checks retain their original refusal precedence.
#[allow(clippy::too_many_arguments)]
fn lower_frame_body(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    file: &str,
    intrinsics: &[EnumDeclaration],
    type_arguments: &[IncanType],
    callable_defaults: &[crate::generic_callable_defaults::GenericCallableDefault],
    ExecutableFrameDeclaration { abi, operations }: ExecutableFrameDeclaration,
) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
    let prologue = abi.prologue(module, file);
    let FrameDeclaration {
        line_starts,
        module_identity,
        module_initializer,
        parameters,
        return_type,
        producer,
        selected_name,
        cached_decorator,
        initializing_decorator,
        span,
        is_async,
        program_entry: _,
        integer_entry,
        attributes,
        retained_result_source,
        signature_loans,
        locals,
        authored_storage,
        text_loops,
        native_effects: _,
        rust_items: _,
        required_callables,
        helpers,
        operation_table: _,
        mut operation_helpers,
    } = abi;
    // ---- Executable locals and blocks ----
    record_lowering(program.observe_work, body, &selected_name, type_arguments, file);
    let generator = !matches!(&producer, Ok(None));
    let start = FrameStart {
        line_starts,
        module_identity,
        parameters: &parameters,
        return_type: &return_type,
        generator,
        selected_name,
        cached_decorator,
        initializing_decorator,
        locals,
        authored_storage,
        text_loops,
    };
    let mut builder = body_builder(module, program, body, unions, file, intrinsics, type_arguments, start)?;
    for application in required_callables
        .into_iter()
        .filter(|request| request.invocation_issued)
    {
        let callee = module
            .bodies
            .get(application.position)
            .ok_or("prepared instance lost its checked callable")?;
        crate::type_parameters::request_instance_with_defaults(
            &mut builder.instances,
            callee,
            application.arguments,
            application.owned_callable_slots,
            false,
            application.callable_defaults,
        );
    }
    if !helpers.is_empty() {
        crate::operation_recipes::lend_eager_helpers(&operations, helpers, &mut operation_helpers)?;
    }
    builder.operation_cursor = Some(
        crate::operation_cursor::OperationCursor::new(operations).map_err(|why| format!("{}: {why}", builder.name))?,
    );
    builder.operation_helpers = (!operation_helpers.is_empty()).then(|| Arc::new(operation_helpers));
    builder.forwarded_callable_defaults = callable_defaults
        .iter()
        .map(|authority| (body.params[authority.slot].local, authority.source.clone()))
        .collect();
    if let Some(access) = direct_view_access(body) {
        if generator {
            return Err("unsupported Body IR returned view in a generator frame".into());
        }
        // A carried view's carrier is an ordinary owned result whose carrying payload already holds the borrow.
        builder.returned_view = access;
    }
    if let Some(view) = body.explicit_result_dependency() {
        builder.carries_view =
            view.access != IncanInputAccess::Owned && (view.carried.is_some() || !view.component.is_empty());
    }
    // Keep storage and direct-view refusals ahead of the producer's shape refusal.
    let producer = producer?;
    initialize_body_frame(
        module,
        body,
        &mut builder,
        &parameters,
        producer.as_ref(),
        (module_initializer, prologue),
        &span,
    )?;
    lower_frame_block(module, &mut builder, body)?;
    finish_body_frame(&mut builder, &return_type, &span)?;
    // ---- Completed frame and entry wrappers ----
    crate::callable_optionals::retain_optional_adapters(module, &mut builder)?;
    let mut function = Function::new(
        std::mem::take(&mut builder.name),
        parameters,
        return_type,
        std::mem::take(&mut builder.locals),
        std::mem::take(&mut builder.blocks),
        span,
    );
    function.is_async = is_async;
    function.attributes = attributes;
    function.retained_result_source = retained_result_source;
    let loans = signature_loans?;
    function.signature_lifetimes = loans.lifetimes;
    function.generic_loans = loans.generic;
    if let Some(producer) = producer {
        producer_frame(&mut function, builder.generator_handle, producer.yield_parameter);
        function.name = producer.name;
    }
    if let Some(entry) = integer_entry {
        builder.synthesized.push(entry.lower());
    }
    Ok((function, builder.externals, builder.instances, builder.synthesized))
}

/// Close the implicit unit return and release its owned locals when the source has no terminal statement.
fn finish_body_frame(
    builder: &mut Builder,
    return_type: &PlanType,
    span: &SourceSpan,
) -> Result<(), crate::method_refusals::FrameRefusal> {
    if builder.closed[builder.current] {
        return Ok(());
    }
    if *return_type != PlanType::Unit {
        return Err("Body IR non-unit body has no retained Return".into());
    }
    builder.emit(plan_assign(
        plan_place(0, span),
        RvalueKind::Use(literal(Constant::Unit, span)),
        span,
    ));
    drop_all_owned(builder, span);
    builder.finish(TerminatorKind::Return, span);
    Ok(())
}

/// Resolve checked return and nominal loans before body demand. Preserve the refusal until body emission finishes.
fn prepare_signature_loans(
    body: &Body,
    program: &ProgramContext,
    module: &BodyIrModule,
    unions: &[IncanType],
    intrinsics: &[EnumDeclaration],
    file: &str,
    type_arguments: &[IncanType],
    (result, parameter_count): (&PlanType, usize),
) -> Result<FrameSignatureLoans, String> {
    let mut loans = FrameSignatureLoans::default();
    if matches!(result, PlanType::BorrowingClosure(_)) {
        let source = crate::generic_callables::borrowed_callable_return_slot(body)
            .filter(|&source| source < parameter_count)
            .ok_or("borrowed callable result has no exact captured parameter")?;
        loans.lifetimes = vec![Vec::new(); parameter_count + 1];
        loans.lifetimes[source].push("callable".into());
        loans.lifetimes[parameter_count].push("callable".into());
    }
    if let Some(view) = body.explicit_result_dependency()
        && view.access != IncanInputAccess::Owned
    {
        loans.lifetimes = signature_lifetimes(body, type_arguments)?;
    }
    if let Some(key) = NominalSignatureKey::for_body(body)
        && let Some(signature) = program.nominal_signatures.get(&key)
    {
        if !signature.lifetimes.is_empty() {
            loans.lifetimes.clone_from(&signature.lifetimes);
        }
        if !signature.linked.is_empty() {
            loans.generic = crate::signature_lifetimes::plan_signature_loans(signature.linked.iter(), |slot| {
                let binding = body
                    .nominal_instantiation
                    .get(slot)
                    .ok_or("missing nominal signature argument")?;
                native_source_type(
                    &program.constructors,
                    &module.nominal_declarations,
                    &module.enum_declarations,
                    unions,
                    &binding.argument,
                    intrinsics,
                    file,
                )
            })?;
        }
    }
    Ok(loans)
}

/// Keep the innermost refusing statement's original offset through the native-frame boundary.
fn lower_frame_block(
    module: &BodyIrModule,
    builder: &mut Builder,
    body: &Body,
) -> Result<(), crate::method_refusals::FrameRefusal> {
    lower_block(module, builder, &body.block).map_err(|reason| {
        let authored = builder.refusal_span.unwrap_or(body.span);
        let site = builder_location(builder, &authored);
        crate::method_refusals::FrameRefusal::at(reason, authored, site)
    })
}

/// A program entry returns unit, an integer exit status or a supported entry result, and an entry with a result or an
/// async entry takes no parameters.
fn validate_entry_signature(
    module: &BodyIrModule,
    body: &Body,
    return_type: &PlanType,
    intrinsics: &[EnumDeclaration],
    program_entry: bool,
) -> Result<(), String> {
    if program_entry && *return_type != PlanType::Unit {
        if (body.is_async || *return_type != PlanType::Int) && !entry_result(module, return_type, intrinsics) {
            return Err("unsupported Body IR non-unit native main".into());
        }
        if !body.params.is_empty() {
            return Err("unsupported Body IR non-unit native main parameters".into());
        }
    }
    if body.is_async && program_entry && !body.params.is_empty() {
        return Err("unsupported Body IR async entry signature".into());
    }
    Ok(())
}

/// Retain the checked parameter slot for an owned or aggregate result whose native storage carries its loan.
fn retained_result_source(body: &Body) -> i64 {
    match &body.returned_view {
        Some(source) if source.access == IncanInputAccess::Owned || !source.component.is_empty() => {
            plan_index(source.slot)
        }
        _ => -1,
    }
}

/// Validate matching decorator bindings and select the cached wrapper or initializer for this source role.
fn frame_decorator_role(
    module: &BodyIrModule,
    body: &Body,
    role: DecoratorFrame,
) -> Result<(i64, Option<CanonicalSymbolId>), String> {
    let mut cached_decorator = -1;
    let mut initializing_decorator = None;
    for (slot, binding) in module.decorated_bindings.iter().enumerate() {
        if binding.original_body.canonical != body.canonical {
            continue;
        }
        validate_binding_policy(binding)?;
        if binding.initializer.is_some() {
            if role == DecoratorFrame::Normal {
                cached_decorator = plan_index(slot);
            } else if role == DecoratorFrame::Initializer {
                initializing_decorator = body.canonical.clone();
            }
        }
    }
    Ok((cached_decorator, initializing_decorator))
}

/// Construct frame storage and its checked lookup context before any executable block is emitted.
#[allow(clippy::too_many_arguments)]
fn body_builder(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    file: &str,
    intrinsics: &[EnumDeclaration],
    type_arguments: &[IncanType],
    start: FrameStart<'_>,
) -> Result<Builder, String> {
    let (names, bindings) = frame_type_bindings(module, program, body, type_arguments, start.parameters)?;
    let mut selected_unions = unions.to_vec();
    retain_body_unions(&mut selected_unions, &program.union_types, body);
    let (scoped_locals, scope_parents) = frame_scopes(body);
    let place_local = |ty, span: &HirSourceSpan| Local {
        ty,
        span: indexed_location(&start.line_starts, span, file),
    };
    let mut text_loops = start.text_loops;
    let (locals, iteration_locals) = if let Some(CheckedFrameLocals { types, iteration, .. }) = start.locals {
        let spans = std::iter::once(&body.span).chain(body.locals.iter().map(|local| &local.span));
        (
            types
                .into_iter()
                .zip(spans)
                .map(|(ty, span)| place_local(ty, span))
                .collect(),
            iteration,
        )
    } else {
        let storage = start
            .authored_storage
            .unwrap_or_else(|| FrameStorageProjection::for_body(body));
        let locals = frame_local_storage(
            &program.constructors,
            module,
            body,
            start.return_type,
            file,
            intrinsics,
            start.generator,
            &storage,
            place_local,
        )?;
        if text_loops.is_none() {
            text_loops = storage.text_loops;
        }
        (locals, storage.polls)
    };
    let module_identity = start.module_identity?;
    let reference_values = reference_value_storage(body, &names, &bindings)?;
    let callable_name_dynamic_profile = callable_name_profile(module, &module_identity)?;
    Ok(Builder {
        program: program.clone(),
        locals,
        parameter_count: plan_index(start.parameters.len()),
        blocks: Vec::new(),
        current: 0,
        file: file.to_string(),
        line_starts: Some(start.line_starts),
        refusal_span: None,
        module_identity,
        callable_identity: body.canonical.clone(),
        loops: Vec::new(),
        loop_owners: Vec::new(),
        text_positions: Vec::new(),
        checked_text_loops: text_loops,
        in_unsafe_region: false,
        externals: Vec::new(),
        owned: Vec::new(),
        cleanup_chains: Vec::new(),
        closed: Vec::new(),
        iterators: Vec::new(),
        borrowed_items: Vec::new(),
        in_place_items: Vec::new(),
        partial_callables: Vec::new(),
        item_defaults: std::collections::BTreeMap::new(),
        forwarded_callable_defaults: Vec::new(),
        optional_adapters: Vec::new(),
        scalar_closures: Vec::new(),
        unproven_closures: Vec::new(),
        closure_drop: Vec::new(),
        unions: selected_unions,
        local_offset: 0,
        consuming_closure_frame: false,
        intrinsics: intrinsics.to_vec(),
        generator_handle: -1,
        instances: Vec::new(),
        type_parameters: names,
        type_arguments: bindings,
        callable_type_arguments: type_arguments.to_vec(),
        trait_environment: body.trait_default_instantiation.clone(),
        function_pointer_locals: function_pointer_storage(body),
        name: start.selected_name,
        synthesized: Vec::new(),
        helper_sites: Vec::new(),
        operation_cursor: None,
        native_claims: None,
        operation_helpers: None,
        guarded_methods: Default::default(),
        materialized_closures: Vec::new(),
        step_element: None,
        anchor: None,
        iteration_locals,
        step_bindings: Vec::new(),
        step_clauses: Vec::new(),
        scoped_locals,
        scope_parents,
        loop_scopes: Vec::new(),
        loop_exit_blocks: Vec::new(),
        loop_exit_owners: Vec::new(),
        forbidden_reads: Vec::new(),
        moved_tuple_fields: Vec::new(),
        body_identity: body.canonical.clone(),
        checked_local_types: body.locals.iter().map(|local| local.ty.clone()).collect(),
        declared_scalar_lists: crate::frame_sequence_reads::declared_scalar_lists(module, program, body),
        initializing_decorator: start.initializing_decorator,
        cached_decorator: start.cached_decorator,
        callable_name_dynamic_profile,
        reference_values,
        returned_view: IncanInputAccess::Inferred,
        carries_view: false,
        invocation_storage: Vec::new(),
        released: Vec::new(),
    })
}

/// Bind a frame's checked type arguments, or resolve its defining open binders for native library publication.
fn frame_type_bindings(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    type_arguments: &[IncanType],
    parameters: &[Parameter],
) -> Result<(Vec<String>, Vec<IncanType>), String> {
    if program.constructors.binders.is_empty() {
        let (mut names, mut bindings) = body_type_bindings(module, body, type_arguments)?;
        if let Some(first) = parameters.first()
            && program.constructors.open_primitive_receiver.is_none()
        {
            append_default_type_bindings(module, body, &first.ty, &mut names, &mut bindings)?;
        }
        Ok((names, bindings))
    } else {
        let names = program.constructors.binders.to_vec();
        let bindings = names.iter().cloned().map(IncanType::TypeVar).collect();
        Ok((names, bindings))
    }
}

/// Initialize producer storage, parameter ownership and entry effects before lowering the checked body.
fn initialize_body_frame(
    module: &BodyIrModule,
    body: &Body,
    builder: &mut Builder,
    parameters: &[Parameter],
    producer: Option<&ProducerDeclaration>,
    (module_initializer, prologue): (Option<Arc<ModuleInitializationCall>>, FramePrologue),
    span: &SourceSpan,
) -> Result<(), String> {
    builder.new_block(span);
    if let Some(producer) = producer {
        let handle = temporary(builder, producer.yield_parameter.ty.clone(), span);
        builder.generator_handle = handle.local;
        builder.owned.push(handle.local);
    }
    for (index, parameter) in parameters.iter().enumerate() {
        let ty = &parameter.ty;
        if matches!(ty, PlanType::String | PlanType::Parameter(..) | PlanType::Applied(..))
            || is_nominal_type(ty)
            || is_owned_callable(ty)
            || is_future(ty)
            || owned_collection(ty)
        {
            builder.owned.push(plan_index(index) + 1);
        }
    }
    let program_entry = prologue.invocation.is_some();
    if let Some(invocation) = prologue.invocation {
        let initialized = temporary(builder, PlanType::Unit, span);
        let invocation = builder.claim_declared(invocation, span)?;
        invocation.emit(builder, Vec::new(), initialized, span)?;
    }
    // Computed statics initialize on module entry (RFC 052), before a program entry installs the panic hook.
    if let Some(initializer) = module_initializer {
        initializer.emit(builder, span)?;
    }
    // Only the checked program entry requests panic initialization; other functions named main remain ordinary calls.
    if let Some(panic_hook) = prologue.panic_hook {
        let initialized = temporary(builder, PlanType::Unit, span);
        let panic_hook = builder.claim_declared(panic_hook, span)?;
        panic_hook.emit(builder, Vec::new(), initialized, span)?;
    }
    if let Some(validation) = prologue.float_ingress {
        for (index, parameter) in parameters.iter().enumerate() {
            if parameter.ty == PlanType::F32 {
                let input = plan_place(plan_index(index) + 1, span);
                let operand = read_place(input.clone(), false, span);
                let validate = builder.claim_declared(validation.clone(), span)?;
                validate.emit(builder, vec![operand], input, span)?;
            }
        }
    }
    if program_entry && !module.entrypoint_effects.is_empty() && (body.is_async || producer.is_some()) {
        return Err("unsupported Body IR producer entrypoint setup effects".into());
    }
    lower_entrypoint_effects(module, builder, prologue.effects)
}

/// Print the entry module's retained setup before its body through the text and print calls its prologue declared;
/// project assembly does not merge dependency effects.
fn lower_entrypoint_effects(
    module: &BodyIrModule,
    builder: &mut Builder,
    calls: Vec<[ExternalFunction; 2]>,
) -> Result<(), String> {
    for (effect, [text_call, print]) in module.entrypoint_effects.iter().zip(calls) {
        let EntrypointEffect::PrintText {
            text,
            span: source_span,
        } = effect;
        let span = builder_location(builder, source_span);
        let value = temporary(builder, PlanType::String, &span);
        let parts = vec![text_literal(text, &span), text_literal("", &span)];
        let concat = builder.claim_declared(text_call, &span)?;
        concat.emit(builder, parts, value.clone(), &span)?;
        let output = temporary(builder, PlanType::Unit, &span);
        let print = builder.claim_declared(print, &span)?;
        print.emit(builder, vec![read_place(value, true, &span)], output, &span)?;
    }
    Ok(())
}

/// Generator producer frames own the captured parameters that their constructor transfers into them.
fn validate_producer_parameters(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    intrinsics: &[EnumDeclaration],
) -> Result<(), String> {
    for parameter in &body.params {
        let capture = frame_type(
            constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            &body.locals[parameter.local.index()],
            intrinsics,
            "",
        )?;
        if stored_parameter_type_for_frame(body, parameter, capture.clone(), true)? != capture {
            return Err(format!(
                "unsupported Body IR borrowed generator parameter in {}",
                body.name
            ));
        }
        if let PlanType::ModelRef(..) | PlanType::ModelMutRef(..) = capture {
            return Err("unsupported Body IR borrowed generator receiver".into());
        }
    }
    Ok(())
}

/// Retain the checked reference-value slots after ordinary type substitution. Receiver origins and borrowed
/// parameter representations do not change a source value's logical type and therefore add no slot here.
fn reference_value_storage(body: &Body, names: &[String], arguments: &[IncanType]) -> Result<Vec<i64>, String> {
    let mut slots = Vec::new();
    for local in &body.locals {
        let closed = substitute(&local.ty, names, arguments)
            .map_err(|reason| format!("{reason} in reference storage of {}", body.name))?;
        if let IncanType::Ref(_) | IncanType::RefMut(_) = closed {
            slots.push(i64::from(local.id.0) + 1);
        }
    }
    Ok(slots)
}

/// Retain the checked scope IDs and parent links in Copy tables; a negative parent denotes the root scope.
#[allow(clippy::type_complexity)]
fn frame_scopes(body: &Body) -> (Vec<(i64, i64)>, Vec<(i64, i64)>) {
    let scoped_locals = body
        .locals
        .iter()
        .map(|local| (i64::from(local.id.0) + 1, i64::from(local.scope.0)))
        .collect();
    let scope_parents = body
        .scopes
        .iter()
        .map(|scope| {
            (
                i64::from(scope.id.0),
                scope.parent.map_or(-1, |parent| i64::from(parent.0)),
            )
        })
        .collect();
    (scoped_locals, scope_parents)
}
