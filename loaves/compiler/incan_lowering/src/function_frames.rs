//! Lower one function: its body builder, frame parameters, locals, scopes, and entrypoint effects.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, EnumDeclaration, ExternalFunction, Function, GenericLoan, Local, NativeAttribute,
    Parameter, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParam, EntrypointEffect, EnumDeclaration as SourceEnumDeclaration, LocalDecl,
    NominalDeclaration,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, IncanType};
use internal_models_native::namespace_nominal_records::CallableArgumentFacts;

use crate::async_::{AsyncEvaluator, evaluator_name, future_type, is_future};
use crate::attributes::native_attributes;
use crate::call_arguments::{
    declare_call_parameter_type, lacks_exclusive_parameter, owned_collection, stored_parameter_type_for_frame,
};
use crate::callable_values::CallableView;
use crate::checked_values::{builder_location, indexed_location, line_starts};
use crate::classes::{body_module_identity, body_type_bindings, frame_type, function_name, is_program_entry};
use crate::closure_evaluator::{BorrowedArgumentFrame, LiftedDeclaration};
use crate::closures::{
    callable_signature, function_pointer_storage, local_representation, parameter_representation,
    return_representation, validate_callable_representation,
};
use crate::computed_statics::{ModuleInitializationCall, enters_module_initialization};
use crate::decorator_caches::{DecoratorFrame, callable_name_profile, frame_name, validate_binding_policy};
use crate::entry_frames::IntegerEntry;
use crate::explicit_arguments::direct_view_access;
use crate::frame::{Builder, drop_all_owned, literal, read_place, temporary};
use crate::frame_instances::{InstanceAbi, entry_result};
use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_storage_inputs::FrameStorageProjection;
use crate::generators::{generator_shape, producer_frame, producer_name};
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::list_iteration::frozen_list_snapshot_type;
use crate::lists::list_parameter_type;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::pair_generators::pair_generator_type;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::redo_counts::record_lowering;
use crate::result_requirements::validate_result_requirements;
use crate::signature_lifetimes::{NominalSignatureKey, SignatureLoans, signature_lifetimes};
use crate::statements::{is_nominal_type, is_owned_callable, lower_block};
use crate::text_plan::owned_literal;
use crate::traits::append_default_type_bindings;
use crate::tuple_iterators::zip_shape;
use crate::type_parameters::{Instance, substitute};
use crate::unions::retain_body_unions;
use internal_models_native::namespace_nominal_records::FrameStorageFacts;

#[path = "frame_native_uses.rs"]
mod native_uses;

/// A lowered frame with the runtime externals it calls, the instances it requests and the functions it lifted.
pub type LoweredFrame = (Function, Vec<ExternalFunction>, Vec<Instance>, Vec<Function>);

/// The checked callable's native ABI, source location, and decorator role. It owns no executable storage.
pub(crate) struct FrameDeclaration {
    line_starts: Arc<[i64]>,
    module_identity: Result<String, String>,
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
    native_effects: Vec<Callee>,
    rust_items: Vec<String>,
    helpers: Vec<LiftedDeclaration>,
}

/// The generator's checked native symbol and hidden yield input, shared by frame storage and the native signature.
struct ProducerDeclaration {
    name: String,
    yield_parameter: Parameter,
}

/// Native local carriers resolved from a checked declaration and its authenticated iteration facts.
struct CheckedFrameLocals {
    /// Return slot and source locals in checked order.
    types: Vec<PlanType>,
    /// Final carriers whose constructors still need their provisional type during lowering.
    final_carriers: BTreeMap<usize, PlanType>,
    /// The slots polled by this frame, in checked local numbering.
    iteration: Vec<i64>,
}

/// Lifetime inputs of the frame's native declaration. They can be prepared from the checked signature alone.
#[derive(Default)]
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
) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
    if role != DecoratorFrame::Normal {
        return FrameSelection {
            module,
            program,
            body,
            unions,
            file,
            type_arguments,
            role,
        }
        .prepare(source, intrinsics)
        .open(NamespaceBodyDemand::GenericInstance)?
        .lower();
    }
    let declaration = prepare_frame_declaration(
        module,
        program,
        body,
        unions,
        line_starts(source).into(),
        file,
        intrinsics,
        type_arguments,
        role,
        body.is_generator(),
    )?;
    lower_frame_body(
        module,
        program,
        body,
        unions,
        file,
        intrinsics,
        type_arguments,
        declaration,
    )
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
    prepared: PreparedFrame<'a>,
    executable: Cow<'a, Body>,
}

impl<'a> FrameSelection<'a> {
    /// Prepare a single source frame and leave the body lease untouched.
    pub(crate) fn prepare(self, source: &str, intrinsics: &'a [EnumDeclaration]) -> PreparedFrame<'a> {
        self.prepare_at(line_starts(source).into(), intrinsics)
    }

    /// Prepare a checked frame using the position index shared by its source owner.
    pub(crate) fn prepare_at(self, starts: Arc<[i64]>, intrinsics: &'a [EnumDeclaration]) -> PreparedFrame<'a> {
        let declaration = self.declare(starts, intrinsics);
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

    /// Settle checked storage and native call obligations for the selected executable role.
    /// A storage refusal stays with the body so it can quote the exact checked input.
    pub(crate) fn declare_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        role: CheckedBodyRole,
        declaration: &mut FrameDeclaration,
    ) -> Result<Vec<ExternalFunction>, String> {
        if !self.body.nominal_instantiation.is_empty() || self.body.trait_default_instantiation.is_some() {
            return Ok(Vec::new());
        }
        let recorded = if role == CheckedBodyRole::Callable {
            self.program.recorded.namespace_frame(self.body)?
        } else {
            self.program.recorded.namespace_role(self.body, role)?
        };
        let demands = recorded.as_ref().map(|record| &record.facts.demands);
        let authored_storage = demands.is_none().then(|| FrameStorageProjection::for_body(self.body));
        let storage = demands
            .map(|facts| &facts.storage)
            .or(authored_storage.as_ref())
            .ok_or("checked frame has no storage declaration")?;
        let (effects, externals, rust_items) =
            self.declared_native_inputs(intrinsics, &declaration.line_starts, demands, storage)?;
        declaration.authored_storage = authored_storage;
        declaration.native_effects = effects;
        declaration.rust_items = rust_items;
        let Some(recorded) = recorded else {
            return Ok(externals);
        };
        let storage = &recorded.facts.demands.storage;
        if let Ok(types) = frame_local_storage(
            &self.program.constructors,
            self.module,
            self.body,
            &declaration.return_type,
            self.file,
            intrinsics,
            !matches!(&declaration.producer, Ok(None)),
            storage,
            |ty, _| ty,
        ) {
            let mut final_carriers = BTreeMap::new();
            let demands = &recorded.facts.demands;
            let sites = &demands.closures;
            let mut arguments = demands.callable_arguments.iter().peekable();
            let pointer_storage = if sites.is_empty() {
                Vec::new()
            } else {
                function_pointer_storage(self.body)
            };
            for (position, site) in sites.iter().enumerate() {
                let slot = site.destination + 1;
                let mut native_effects = Vec::new();
                for format in &site.formats {
                    if let Some(kind) = crate::frame_format_uses::declare_format_use(self, format, intrinsics)? {
                        native_effects.push(Callee {
                            kind,
                            span: crate::checked_values::indexed_location(
                                &declaration.line_starts,
                                &incan_semantics_core::HirSourceSpan::new(format.start, format.start),
                                self.file,
                            ),
                        });
                    }
                }
                let (helpers, carrier) = LiftedDeclaration::for_site(
                    declaration.native_owner(),
                    &types,
                    site,
                    pointer_storage.contains(&plan_index(slot)),
                    self.file,
                    &declaration.line_starts,
                    native_effects,
                )?;
                declaration.helpers.extend(helpers);
                final_carriers.insert(slot, carrier);
                while arguments.peek().is_some_and(|argument| {
                    sites
                        .get(position + 1)
                        .is_none_or(|next| argument.statement < next.root_statement())
                }) {
                    let Some(argument) = arguments.next() else { break };
                    let source = sites
                        .binary_search_by_key(&argument.source, |source| source.root_statement())
                        .ok()
                        .and_then(|position| sites.get(position))
                        .filter(|source| source.branches.is_empty());
                    if let Some(carrier) = source.and_then(|source| final_carriers.get(&(source.destination + 1))) {
                        self.declare_callable_argument(declaration, argument, carrier, intrinsics)?;
                    }
                }
            }
            declaration.locals = Some(CheckedFrameLocals {
                types,
                final_carriers,
                iteration: storage.polls.clone(),
            });
        }
        Ok(externals)
    }

    /// Declare the borrowed envelope only when the exact checked target requires a call-owned callable input.
    fn declare_callable_argument(
        &self,
        declaration: &mut FrameDeclaration,
        argument: &CallableArgumentFacts,
        carrier: &PlanType,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(), String> {
        let Some(position) = self.program.body_indices.unique(&argument.target) else {
            return Ok(());
        };
        let target = &self.module.bodies[position];
        let Some(parameter) = target.params.get(argument.slot) else {
            return Ok(());
        };
        if !target.type_parameters.is_empty() || parameter.input_access != IncanInputAccess::Inferred {
            return Ok(());
        }
        let expected = declare_call_parameter_type(
            self.program,
            target.into(),
            parameter,
            self.unions,
            intrinsics,
            self.file,
        )?;
        let PlanType::ExclusiveClosure(signature) = expected else {
            return Ok(());
        };
        if !matches!(
            carrier,
            PlanType::Closure(_) | PlanType::ExclusiveClosure(_) | PlanType::BorrowingClosure(_)
        ) || callable_signature(carrier)? != signature
        {
            return Ok(());
        }
        let view = CallableView::declare(carrier.clone(), &signature)?;
        let span = indexed_location(
            &declaration.line_starts,
            &HirSourceSpan::new(argument.start, argument.start),
            self.file,
        );
        let site = format!(
            "{}{}",
            HelperSite::Statement(argument.statement).suffix(),
            HelperSite::Input(argument.slot).suffix(),
        );
        let borrowed = BorrowedArgumentFrame::declare(
            declaration.native_owner(),
            &site,
            view.carrier().clone(),
            &signature,
            &span,
        )?;
        declaration.helpers.extend([
            LiftedDeclaration::BorrowedArgument(borrowed.evaluator),
            LiftedDeclaration::Constructor(borrowed.constructor),
        ]);
        Ok(())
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
        let demand = self.frame.role.executable_demand(demand);
        let executable = self.frame.program.recorded.executable(self.frame.body, demand)?;
        Ok(OpenFrame {
            prepared: self,
            executable,
        })
    }
}

impl OpenFrame<'_> {
    /// Consume the selected executable and its prepared ABI. Restored Body IR is released when lowering returns.
    pub(crate) fn lower(self) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
        let frame = self.prepared.frame;
        lower_frame_body(
            frame.module,
            frame.program,
            &self.executable,
            frame.unions,
            frame.file,
            self.prepared.intrinsics,
            frame.type_arguments,
            self.prepared.declaration?,
        )
    }
}

impl FrameDeclaration {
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
            native_effects: &self.native_effects,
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
        let mut externals = Vec::new();
        if let Some(external) = self
            .module_initializer
            .as_ref()
            .and_then(|call| call.external(&self.span))
        {
            externals.push(external);
        }
        if self.program_entry {
            externals.push(FrameRuntimeCall::InitializePanicHook.declare(&self.span));
        }
        if self.parameters.iter().any(|parameter| parameter.ty == PlanType::F32) {
            externals.push(FrameRuntimeCall::ValidateFloat.declare(&self.span));
        }
        if self.program_entry
            && !self.is_async
            && !self.has_generator_constructor()
            && !module.entrypoint_effects.is_empty()
        {
            for effect in &module.entrypoint_effects {
                let EntrypointEffect::PrintText { span, .. } = effect;
                let span = indexed_location(&self.line_starts, span, file);
                externals.push(FrameRuntimeCall::ConcatText.declare(&span));
                externals.push(FrameRuntimeCall::PrintLine.declare(&span));
            }
        }
        externals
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
    record_lowering(program.observe_work, body, &selected_name, type_arguments, file);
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
        signature_loans: prepare_signature_loans(body, program, module, unions, intrinsics, file, type_arguments),
        locals: None,
        authored_storage: None,
        native_effects: Vec::new(),
        rust_items: Vec::new(),
        helpers: Vec::new(),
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
pub(crate) fn lower_frame_body(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    file: &str,
    intrinsics: &[EnumDeclaration],
    type_arguments: &[IncanType],
    declaration: FrameDeclaration,
) -> Result<LoweredFrame, crate::method_refusals::FrameRefusal> {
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
        program_entry,
        integer_entry,
        attributes,
        retained_result_source,
        signature_loans,
        locals,
        authored_storage,
        native_effects: _,
        rust_items: _,
        helpers: _,
    } = declaration;
    // ---- Executable locals and blocks ----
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
    };
    let mut builder = body_builder(module, program, body, unions, file, intrinsics, type_arguments, start)?;
    if let Some(access) = direct_view_access(body) {
        if generator {
            return Err("unsupported Body IR returned view in a generator frame".into());
        }
        // A carried view's carrier is an ordinary owned result whose carrying payload already holds the borrow.
        builder.returned_view = access;
    }
    if let Some(view) = &body.returned_view {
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
        (module_initializer, program_entry),
        &span,
    )?;
    lower_frame_block(module, &mut builder, body)?;
    finish_body_frame(&mut builder, &return_type, &span)?;
    // ---- Completed frame and entry wrappers ----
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
) -> Result<FrameSignatureLoans, String> {
    let mut loans = FrameSignatureLoans::default();
    if let Some(view) = &body.returned_view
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
            let arguments = body
                .nominal_instantiation
                .iter()
                .map(|binding| {
                    native_source_type(
                        &program.constructors,
                        &module.nominal_declarations,
                        &module.enum_declarations,
                        unions,
                        &binding.argument,
                        intrinsics,
                        file,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            loans.generic = signature.linked.iter().map(|loan| loan.plan(&arguments)).collect();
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
    let (mut names, mut bindings) = body_type_bindings(module, body, type_arguments)?;
    if let Some(first) = start.parameters.first() {
        append_default_type_bindings(module, body, &first.ty, &mut names, &mut bindings)?;
    }
    let mut selected_unions = unions.to_vec();
    retain_body_unions(&mut selected_unions, &program.union_types, body);
    let (scoped_locals, scope_parents) = frame_scopes(body);
    let place_local = |ty, span: &HirSourceSpan| Local {
        ty,
        span: indexed_location(&start.line_starts, span, file),
    };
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
        in_unsafe_region: false,
        externals: Vec::new(),
        owned: Vec::new(),
        cleanup_chains: Vec::new(),
        closed: Vec::new(),
        iterators: Vec::new(),
        borrowed_items: Vec::new(),
        in_place_items: Vec::new(),
        partial_callables: Vec::new(),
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

/// Initialize producer storage, parameter ownership and entry effects before lowering the checked body.
fn initialize_body_frame(
    module: &BodyIrModule,
    body: &Body,
    builder: &mut Builder,
    parameters: &[Parameter],
    producer: Option<&ProducerDeclaration>,
    (module_initializer, program_entry): (Option<Arc<ModuleInitializationCall>>, bool),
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
        if *ty == PlanType::String
            || is_nominal_type(ty)
            || is_owned_callable(ty)
            || is_future(ty)
            || owned_collection(ty)
        {
            builder.owned.push(plan_index(index) + 1);
        }
    }
    // Computed statics initialize on module entry (RFC 052), before a program entry installs the panic hook.
    if let Some(initializer) = module_initializer {
        initializer.emit(builder, span);
    }
    // Only the checked program entry requests panic initialization; other functions named main remain ordinary calls.
    if program_entry {
        let initialized = temporary(builder, PlanType::Unit, span);
        FrameRuntimeCall::InitializePanicHook.emit(builder, Vec::new(), initialized, span);
    }
    for (index, parameter) in parameters.iter().enumerate() {
        if parameter.ty == PlanType::F32 {
            let input = plan_place(plan_index(index) + 1, span);
            let operand = read_place(input.clone(), false, span);
            FrameRuntimeCall::ValidateFloat.emit(builder, vec![operand], input, span);
        }
    }
    if program_entry {
        if !module.entrypoint_effects.is_empty() && (body.is_async || producer.is_some()) {
            return Err("unsupported Body IR producer entrypoint setup effects".into());
        }
        lower_entrypoint_effects(module, builder);
    }
    Ok(())
}

/// Print the entry module's retained setup before its body; project assembly does not merge dependency effects.
fn lower_entrypoint_effects(module: &BodyIrModule, builder: &mut Builder) {
    for effect in &module.entrypoint_effects {
        let EntrypointEffect::PrintText {
            text,
            span: source_span,
        } = effect;
        let span = builder_location(builder, source_span);
        let value = owned_literal(builder, text, &span);
        let output = temporary(builder, PlanType::Unit, &span);
        FrameRuntimeCall::PrintLine.emit(builder, vec![read_place(value, true, &span)], output, &span);
    }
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

/// The frame's checked local carriers in slot order, excluding the native generator handle and later temporaries.
#[allow(clippy::too_many_arguments)]
fn frame_local_storage<T>(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    return_type: &PlanType,
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
    storage: &FrameStorageFacts,
    mut finish: impl FnMut(PlanType, &HirSourceSpan) -> T,
) -> Result<Vec<T>, String> {
    let FrameStorageFacts {
        polls: iterators,
        taking,
        pairs,
    } = storage;
    let mut locals = Vec::with_capacity(body.locals.len() + 1);
    locals.push(finish(return_type.clone(), &body.span));
    // Borrow each local and parameter: every frame types every local, so copied declarations cost per frame.
    for local in &body.locals {
        if local.id.index() + 1 != locals.len() {
            return Err("Body IR local order disagrees with LocalId".into());
        }
        let index = i64::from(local.id.0) + 1;
        let checked = match future_type(constructors, module, &local.ty, intrinsics)? {
            Some(carrier) => carrier,
            None => body_frame_type(
                constructors,
                &module.nominal_declarations,
                &module.enum_declarations,
                (body, &body.block),
                local,
                intrinsics,
                file,
            )?,
        };
        let mut ty = local_representation(body, local.id.index(), checked);
        for parameter in &body.params {
            if parameter.local == local.id
                && parameter.input_access != IncanInputAccess::Inferred
                && (taking.contains(&index) || iterators.contains(&index) || pairs.contains(&index))
            {
                return Err("unsupported Body IR explicit input iteration storage".into());
            }
        }
        if pairs.contains(&index) {
            ty = pair_generator_type(ty);
        }
        if taking.contains(&index) {
            // A checked move preserves an admitted generator or zip carrier's existing ownership. Only an owned list
            // needs the consuming list cursor representation; borrowed or unsupported carriers cannot supply it.
            ty = match ty {
                PlanType::List(leaf, depth) => PlanType::ListIntoIter(leaf, depth),
                PlanType::Generator(..) | PlanType::ZipIterator(..) => ty,
                _ => return Err("unsupported Body IR consuming iteration outside an owned list".into()),
            };
        } else if iterators.contains(&index) {
            ty = iterator_storage(ty)?;
        }
        for parameter in &body.params {
            if parameter.local == local.id {
                let represented = parameter_representation(body, local.id.index(), ty)?;
                ty = stored_parameter_type_for_frame(body, parameter, represented, generator)?;
            }
        }
        locals.push(finish(ty, &local.span));
    }
    Ok(locals)
}

/// A builtin iterator's cursor storage: a frozen snapshot, a zip or generator poll reference, or a list view.
fn iterator_storage(ty: PlanType) -> Result<PlanType, String> {
    let mut ty = ty;
    if let PlanType::FrozenCollection(..) = ty {
        ty = frozen_list_snapshot_type(&ty)?;
    }
    if let Some((left, right)) = zip_shape(&ty) {
        ty = PlanType::ZipIteratorMutRef(left, right);
    }
    match generator_shape(&ty) {
        Some((leaf, depth)) => Ok(PlanType::GeneratorMutRef(leaf, depth)),
        None => Ok(list_parameter_type(&ty, false)),
    }
}

/// Resolve a frame local, retaining its location and Body IR's own unsupported-construct explanation on failure.
fn body_frame_type(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    (body, executable): (&Body, &Block),
    local: &LocalDecl,
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<PlanType, String> {
    match frame_type(constructors, nominals, enums, local, intrinsics, file) {
        Ok(ty) => Ok(ty),
        Err(reason) => {
            let mut context = format!("{reason} in {} frame local {} in {file}", body.name, local.id.index());
            if let Some((gap, _)) = body.first_representation_gap_with(executable) {
                context = format!("{context}; unsupported source construct: {gap}");
            }
            Err(format!(
                "{context} at source bytes {}..{}",
                local.span.start, local.span.end
            ))
        }
    }
}

/// Read a declared frame slot's checked representation for its definition and generated runtime forwarders.
pub fn frame_parameter_type(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    body: &Body,
    parameter: &CallableParam,
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<PlanType, String> {
    frame_parameter_type_for_frame(
        constructors,
        nominals,
        enums,
        body,
        parameter,
        intrinsics,
        file,
        (body.is_generator(), &body.block),
    )
}

/// Convert an exact checked parameter using the selected callable's deferred flag. Statement diagnostics can
/// borrow the original template even when the effective declaration owns no executable fields.
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_parameter_type_for_frame(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    body: &Body,
    parameter: &CallableParam,
    intrinsics: &[EnumDeclaration],
    file: &str,
    (generator, executable): (bool, &Block),
) -> Result<PlanType, String> {
    let local = &body.locals[parameter.local.index()];
    let ty = parameter_representation(
        body,
        parameter.local.index(),
        body_frame_type(
            constructors,
            nominals,
            enums,
            (body, executable),
            local,
            intrinsics,
            file,
        )?,
    )?;
    if parameter.input_access == IncanInputAccess::Inferred && parameter.mutable && lacks_exclusive_parameter(&ty) {
        return Err("unsupported Body IR mutable tuple or iterator parameter".into());
    }
    if parameter.input_access == IncanInputAccess::Inferred && ty == PlanType::FrozenStr && parameter.mutable {
        return Err("unsupported Body IR mutable FrozenStr parameter: mutable scalar parameter representation".into());
    }
    crate::call_arguments::stored_parameter_type_for_frame(body, parameter, ty, generator)
}

/// Build declaration-ordered parameters from their checked frame storage and source locations.
pub fn frame_parameters(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    source: &str,
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<Vec<Parameter>, String> {
    frame_parameters_at(
        constructors,
        module,
        body,
        &line_starts(source),
        file,
        intrinsics,
        generator,
    )
}

/// Build parameters and their positions using the checked frame's existing line offsets.
fn frame_parameters_at(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    starts: &[i64],
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<Vec<Parameter>, String> {
    let mut parameters: Vec<Parameter> = Vec::new();
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    for parameter in &body.params {
        let ty = frame_parameter_type_for_frame(
            constructors,
            nominals,
            enums,
            body,
            parameter,
            intrinsics,
            file,
            (generator, &body.block),
        )?;
        if parameter.local.index() != parameters.len() {
            return Err("Body IR parameter order disagrees with scalar frame".into());
        }
        let name = if parameter.name == "self" {
            "__incan_self".to_string()
        } else {
            parameter.name.clone()
        };
        parameters.push(Parameter {
            name,
            ty,
            span: indexed_location(starts, &parameter.span, file),
        });
    }
    Ok(parameters)
}
