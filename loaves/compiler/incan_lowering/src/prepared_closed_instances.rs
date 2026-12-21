//! Declare direct generic applications discovered with the checked nominal layout closure.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::{ExternalFunction, StaticCell};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::semantic_digest;

use super::{OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::LoweringError;
use crate::checked_values::SourcePositions;
use crate::classes::body_module_identity;
use crate::decorator_caches::{BindingFrame, CachedBinding, CachedBindingFrame, DecoratorFrame};
use crate::frame_instances::{InstanceSignature, merge_externals};
use crate::function_frames::{FrameDeclaration, FrameSelection, LoweredFrame};
use crate::generators::{GeneratorConstructor, declare_generator_constructor};
use crate::generic_callable_defaults::{GenericCallableDefault, name_default_instance};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_frames::ClosedCallable;
use crate::options::retain_instance_carriers;
use crate::plan_indices::plan_index;
use crate::plan_product_inputs::native_executable_input;
use crate::program_context::ProgramContext;
use crate::type_parameters::{Instance, callable_storage_arguments, instantiate_declaration};

/// A checked template's closed declaration and the exact slot that supplies its executable.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ClosedInstanceFrame {
    template: usize,
    role: InstanceRole,
    application: InstanceApplication,
    storage_arguments: Option<Vec<IncanType>>,
    #[serde(with = "crate::native_recipe_context::body")]
    body: Body,
    pub(super) declaration: FrameDeclaration,
}

/// One executable role of a closed instance and the binding that supplies its checked source.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) enum InstanceRole {
    Callable,
    Original(usize),
    Initializer(usize),
}

impl InstanceRole {
    /// Resolve the exact checked template whose shape will be specialized for this role.
    fn body(self, module: &BodyIrModule, template: usize) -> Result<&Body, String> {
        match self {
            Self::Callable => module.bodies.get(template),
            Self::Original(index) => module
                .decorated_bindings
                .get(index)
                .map(|binding| &binding.original_body),
            Self::Initializer(index) => module
                .decorated_bindings
                .get(index)
                .and_then(|binding| binding.initializer.as_deref()),
        }
        .ok_or_else(|| "checked instance lost its selected role".into())
    }

    /// Select the matching checked declaration, executable input, and native name.
    fn decorator_frame(self) -> DecoratorFrame {
        match self {
            Self::Callable => DecoratorFrame::Normal,
            Self::Original(_) => DecoratorFrame::Original,
            Self::Initializer(_) => DecoratorFrame::Initializer,
        }
    }
}

/// The complete generic application key shared by frame placement and executable admission.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct InstanceApplication {
    #[serde(with = "crate::receipt_fields")]
    arguments: Arc<[IncanType]>,
    #[serde(with = "crate::receipt_fields")]
    owned_callable_slots: Arc<[i64]>,
    callable_defaults: Vec<GenericCallableDefault>,
}

impl InstanceApplication {
    /// Require the declared concrete types and callable storage together.
    fn matches(
        &self,
        arguments: &[IncanType],
        owned_callable_slots: &[i64],
        defaults: &[GenericCallableDefault],
    ) -> bool {
        self.arguments.as_ref() == arguments
            && self.owned_callable_slots.as_ref() == owned_callable_slots
            && self
                .callable_defaults
                .iter()
                .filter(|binding| binding.demanded())
                .map(GenericCallableDefault::recipe_key)
                .eq(defaults
                    .iter()
                    .filter(|binding| binding.demanded())
                    .map(GenericCallableDefault::recipe_key))
    }
}

/// Stable instance authority, including applications whose executable has already been claimed.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct DeclaredInstances {
    applications: BTreeMap<usize, Vec<InstanceApplication>>,
    guarded_methods: BTreeSet<usize>,
}

impl DeclaredInstances {
    /// Admit the exact closed body whose ABI was registered for a static guard.
    pub(super) fn admit_guarded_method(&mut self, position: usize) {
        self.guarded_methods.insert(position);
    }

    /// Validate the complete checked template shape and storage role, independently of native symbol spelling.
    pub(super) fn contains(&self, module: &BodyIrModule, program: &ProgramContext, request: &Instance) -> bool {
        let Some(identity) = &request.body.canonical else {
            return false;
        };
        if !request.original_callable
            && request.arguments.is_empty()
            && request.owned_callable_slots.is_empty()
            && program.body_indices.positions(identity).iter().any(|position| {
                self.guarded_methods.contains(position)
                    && module.bodies.get(*position).is_some_and(|body| {
                        request.body.direct_call_id == body.direct_call_id
                            && request.body.locals == body.locals
                            && request.body.nominal_instantiation == body.nominal_instantiation
                            && request.body.trait_default_instantiation == body.trait_default_instantiation
                    })
            })
        {
            return true;
        }
        let role = if request.original_callable {
            let Some(index) = crate::nominal_frames::per_instantiation_binding_index(module, identity) else {
                return false;
            };
            InstanceRole::Original(index)
        } else {
            InstanceRole::Callable
        };
        program.body_indices.positions(identity).iter().any(|position| {
            let Ok(template) = role.body(module, *position) else {
                return false;
            };
            request.body.direct_call_id == template.direct_call_id
                && request.body.locals == template.locals
                && request.body.nominal_instantiation == template.nominal_instantiation
                && request.body.trait_default_instantiation == template.trait_default_instantiation
                && self.applications.get(position).is_some_and(|arguments| {
                    arguments.iter().any(|entry| {
                        entry.matches(
                            &request.arguments,
                            &request.owned_callable_slots,
                            &request.callable_defaults,
                        )
                    })
                })
        })
    }

    /// Keep a decoded generic template only when two distinct declared native instances can read it.
    fn demand(&self, template: usize) -> NamespaceBodyDemand {
        if self
            .applications
            .get(&template)
            .is_some_and(|arguments| arguments.len() > 1)
        {
            NamespaceBodyDemand::GenericInstance
        } else {
            NamespaceBodyDemand::OrdinaryFrame {
                page_miss: "native generic instance demand",
            }
        }
    }
}

/// Register the checked generator constructor after the owning instance and its lifted frames.
fn admit_instance_constructor(
    constructor: Option<Result<GeneratorConstructor, String>>,
    source: usize,
    positions: &mut BTreeMap<Arc<str>, usize>,
    pending: &mut Vec<PendingFrame>,
) -> Result<(), String> {
    if let Some(constructor) = constructor {
        let constructor = constructor?;
        PendingFrame {
            name: Arc::from(constructor.name()),
            source,
            runtime_inputs: Vec::new(),
            declaration: Some(OrdinaryRecipe::GeneratorConstructor(Ok(constructor))),
        }
        .admit(positions, pending)?;
    }
    Ok(())
}

impl PreparedOrdinaryFrames {
    /// Admit each plain generic application under the same template and argument authority used for its layouts.
    #[allow(clippy::too_many_arguments)] // Preserve the unit's source, layout and output owners while adding recipes.
    pub(super) fn declare_instances(
        &mut self,
        callables: Vec<ClosedCallable>,
        owners: &[String],
        locations: &[SourcePositions<'_>],
        sources: &[String],
        (templates, constructors): (&BodyIrModule, &ConstructorIndex),
        externals: &mut Vec<ExternalFunction>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
        cells: &mut Vec<StaticCell>,
    ) -> Result<(), String> {
        if callables.is_empty() {
            return Ok(());
        }
        let provenance: BTreeMap<_, _> = owners.iter().map(String::as_str).zip(0..).collect();
        for callable in callables {
            let template = self
                .program
                .body_indices
                .unique(&callable.template)
                .ok_or("checked instance does not have a unique selected declaration")?;
            let declaration = &self.context.bodies[template];
            let owner = body_module_identity(declaration)?;
            let &source = provenance
                .get(owner.as_str())
                .ok_or("unsupported Body IR instance without source provenance")?;
            self.declare_instance(
                template,
                callable.arguments,
                Vec::new(),
                Vec::new(),
                source,
                locations[source].shared(),
                &sources[source],
                (templates, constructors),
                externals,
                positions,
                pending,
                cells,
            )?;
        }
        Ok(())
    }

    /// Place one closed instance from either the layout schedule or an exact selected call.
    #[allow(clippy::too_many_arguments)] // The provisional inventory has one owner for each table it extends.
    pub(super) fn declare_instance(
        &mut self,
        template: usize,
        arguments: Vec<IncanType>,
        owned_callable_slots: Vec<i64>,
        callable_defaults: Vec<GenericCallableDefault>,
        source: usize,
        line_starts: Arc<[i64]>,
        source_text: &str,
        (templates, constructors): (&BodyIrModule, &ConstructorIndex),
        externals: &mut Vec<ExternalFunction>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
        cells: &mut Vec<StaticCell>,
    ) -> Result<(), String> {
        if self.instances.applications.get(&template).is_some_and(|applications| {
            applications
                .iter()
                .any(|admitted| admitted.matches(&arguments, &owned_callable_slots, &callable_defaults))
        }) {
            return Ok(());
        }
        let declaration = &self.context.bodies[template];
        let application = InstanceApplication {
            arguments: arguments.into(),
            owned_callable_slots: owned_callable_slots.into(),
            callable_defaults,
        };
        let arguments = application.arguments.as_ref();
        let owned_callable_slots = application.owned_callable_slots.as_ref();
        let mut body = instantiate_declaration(declaration, arguments, owned_callable_slots)?;
        name_default_instance(&mut body, &application.callable_defaults)?;
        let storage_arguments = (!owned_callable_slots.is_empty())
            .then(|| callable_storage_arguments(declaration, arguments, owned_callable_slots))
            .transpose()?;
        let storage = storage_arguments.as_deref().unwrap_or(arguments);
        let file = &self.files[source];
        retain_instance_carriers(
            &self.program.constructors,
            &self.context,
            &mut self.intrinsics,
            &body,
            declaration,
            file,
            &self.program.recorded,
            CheckedBodyRole::Callable,
        )?;
        let selection = self.instance_selection(&body, storage, source, InstanceRole::Callable);
        let mut placed = selection.declare(line_starts, &self.intrinsics).map_err(String::from)?;
        let abi = InstanceSignature::new(templates, constructors, declaration, arguments)?.place(
            &self.program,
            &self.context,
            (declaration, arguments),
            &self.unions,
            &self.intrinsics,
        )?;
        placed.include_instance_abi(abi);
        let mut calls = placed.prologue_externals(&self.context, file);
        calls.extend(selection.declare_selected_inputs_with_defaults(
            &self.intrinsics,
            CheckedBodyRole::Callable,
            &mut placed,
            &application.callable_defaults,
        )?);
        let runtime_inputs = self.runtime_inputs(&calls);
        merge_externals(externals, calls)?;
        let constructor = placed.has_generator_constructor().then(|| {
            declare_generator_constructor(
                &self.program.constructors,
                &self.context,
                &body,
                source_text,
                file,
                &self.intrinsics,
            )
        });
        if let Some(binding) = declaration
            .canonical
            .as_ref()
            .and_then(|identity| crate::nominal_frames::per_instantiation_binding_index(&self.context, identity))
        {
            self.declare_decorator_instance(
                template,
                binding,
                &application,
                (&placed, source),
                externals,
                positions,
                pending,
                cells,
            )?;
        }
        let name = Arc::from(placed.native_owner());
        self.instances
            .applications
            .entry(template)
            .or_default()
            .push(application.clone());
        let helpers = placed.take_lifted_declarations();
        let owner = pending.len();
        let instance = ClosedInstanceFrame {
            template,
            role: InstanceRole::Callable,
            application,
            storage_arguments,
            body,
            declaration: placed,
        };
        PendingFrame {
            name,
            source,
            runtime_inputs,
            declaration: Some(OrdinaryRecipe::Instance(Box::new(instance))),
        }
        .admit(positions, pending)?;
        self.lifted.declare(owner, source, helpers, positions, pending)?;
        admit_instance_constructor(constructor, source, positions, pending)
    }

    /// Lend the already closed signature and checked native carriers for this instance's source owner.
    fn instance_selection<'a>(
        &'a self,
        body: &'a Body,
        arguments: &'a [IncanType],
        source: usize,
        role: InstanceRole,
    ) -> FrameSelection<'a> {
        FrameSelection {
            module: &self.context,
            program: &self.program,
            body,
            unions: &self.unions,
            file: &self.files[source],
            type_arguments: arguments,
            role: role.decorator_frame(),
        }
    }

    /// Reserve the original, initializer and cached cell of one checked decorated application.
    #[allow(clippy::too_many_arguments)] // The active placement owns each distinct declaration and output table.
    fn declare_decorator_instance(
        &mut self,
        template: usize,
        binding: usize,
        application: &InstanceApplication,
        (wrapper, source): (&FrameDeclaration, usize),
        externals: &mut Vec<ExternalFunction>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
        cells: &mut Vec<StaticCell>,
    ) -> Result<(), String> {
        if !application.owned_callable_slots.is_empty() {
            return Err("unsupported Body IR generic decorated wrapper with owned closure parameters".into());
        }
        let original =
            self.prepare_decorator_role(template, InstanceRole::Original(binding), application, wrapper, source)?;
        let initializer = self.prepare_decorator_role(
            template,
            InstanceRole::Initializer(binding),
            application,
            wrapper,
            source,
        )?;
        let checked = &self.context.decorated_bindings[binding];
        let authored_slots = plan_index(self.program.statics.len());
        let slot = cells
            .last()
            .map_or(authored_slots, |cell| authored_slots.max(cell.slot + 1));
        let cache = Arc::new(CachedBinding::declare(
            checked,
            wrapper.native_owner().to_owned(),
            original.declaration.ordinary_signature()?,
            initializer.declaration.ordinary_signature()?,
            slot,
            wrapper.span().clone(),
        )?);
        cells.push(cache.cell());
        for mut instance in [original, initializer] {
            let selected =
                self.instance_selection(&instance.body, application.arguments.as_ref(), source, instance.role);
            let role = instance.role.decorator_frame().checked_role();
            let mut calls = instance.declaration.prologue_externals(&self.context, selected.file);
            calls.extend(selected.declare_selected_inputs(&self.intrinsics, role, &mut instance.declaration)?);
            let runtime_inputs = self.runtime_inputs(&calls);
            merge_externals(externals, calls)?;
            let name = Arc::from(instance.declaration.native_owner());
            let helpers = instance.declaration.take_lifted_declarations();
            let owner = pending.len();
            PendingFrame {
                name,
                source,
                runtime_inputs,
                declaration: Some(OrdinaryRecipe::Instance(Box::new(instance))),
            }
            .admit(positions, pending)?;
            self.lifted.declare(owner, source, helpers, positions, pending)?;
        }
        for role in BindingFrame::ORDER {
            let frame = CachedBindingFrame::declare(Arc::clone(&cache), role);
            let calls = frame.externals();
            let runtime_inputs = self.runtime_inputs(&calls);
            merge_externals(externals, calls)?;
            PendingFrame {
                name: Arc::from(frame.signature().name),
                source,
                runtime_inputs,
                declaration: Some(OrdinaryRecipe::CachedBinding(Box::new(frame))),
            }
            .admit(positions, pending)?;
        }
        Ok(())
    }

    /// Close a decorator's necessary role headers while leaving their source executable unopened.
    fn prepare_decorator_role(
        &mut self,
        template: usize,
        role: InstanceRole,
        application: &InstanceApplication,
        wrapper: &FrameDeclaration,
        source: usize,
    ) -> Result<ClosedInstanceFrame, String> {
        let authored = role.body(&self.context, template)?;
        let arguments = application.arguments.as_ref();
        let body = instantiate_declaration(authored, arguments, &[])?;
        retain_instance_carriers(
            &self.program.constructors,
            &self.context,
            &mut self.intrinsics,
            &body,
            authored,
            &self.files[source],
            &self.program.recorded,
            role.decorator_frame().checked_role(),
        )?;
        let declaration = self
            .instance_selection(&body, arguments, source, role)
            .declare(Arc::clone(wrapper.source_lines()), &self.intrinsics)
            .map_err(String::from)?;
        Ok(ClosedInstanceFrame {
            template,
            role,
            application: application.clone(),
            storage_arguments: None,
            body,
            declaration,
        })
    }
}

impl ClosedInstanceFrame {
    /// Identify the selected template position paired with this exact pending closed instance.
    pub(super) fn operation_origin(&self) -> incan_mir_plan_native::operation_recipe::OperationFrameOrigin {
        incan_mir_plan_native::operation_recipe::OperationFrameOrigin::ClosedInstance(self.template)
    }

    /// Bind one instance to the template's executable and the exact arguments that close its declared storage.
    pub(super) fn input(&self, prepared: &PreparedOrdinaryFrames, source: usize) -> Result<Option<String>, String> {
        let template = self.role.body(&prepared.context, self.template)?;
        let role = self.role.decorator_frame().checked_role();
        let owner = role.record_node(&template.direct_call_id);
        let witness = prepared.checked_witnesses.get(owner.as_ref()).map(String::as_str);
        let Some(input) = native_executable_input(
            &prepared.program.recorded,
            template,
            role,
            witness,
            &prepared.files[source],
        )?
        else {
            return Ok(None);
        };
        let input = (
            "incan.checked-native-instance/2",
            &template.canonical,
            input,
            self.application.arguments.as_ref(),
            &prepared.files[source],
            prepared.program.overflow_checks,
        );
        let slots = self.application.owned_callable_slots.as_ref();
        let defaults = self
            .application
            .callable_defaults
            .iter()
            .filter(|binding| binding.demanded())
            .map(GenericCallableDefault::recipe_key)
            .collect::<Vec<_>>();
        let digest = if !defaults.is_empty() {
            semantic_digest(&("incan.checked-native-instance/4", input, slots, defaults))
        } else if slots.is_empty() {
            semantic_digest(&input)
        } else {
            semantic_digest(&("incan.checked-native-instance/3", input, slots))
        }
        .map_err(|why| why.to_string())?;
        let digest = if role == CheckedBodyRole::Callable {
            digest
        } else {
            semantic_digest(&("incan.checked-decorated-instance/1", role, digest)).map_err(|why| why.to_string())?
        };
        Ok(Some(digest))
    }

    /// Open the exact checked template only when its admitted native instance supplies MIR.
    pub(super) fn lower(
        self,
        prepared: &PreparedOrdinaryFrames,
        position: usize,
        source: usize,
    ) -> Result<LoweredFrame, LoweringError> {
        let Self {
            template,
            role,
            application,
            storage_arguments,
            mut body,
            mut declaration,
        } = self;
        prepared.borrow_operation_helpers(position, &mut declaration)?;
        if !prepared
            .program
            .recorded
            .is_deferred_role(&body, role.decorator_frame().checked_role())?
        {
            let authored = role.body(&prepared.context, template)?;
            body.block = Arc::clone(&authored.block);
            body.scopes.clone_from(&authored.scopes);
            body.panic_facts.clone_from(&authored.panic_facts);
        }
        let arguments = storage_arguments.as_deref().unwrap_or(application.arguments.as_ref());
        let selected = prepared.instance_selection(&body, arguments, source, role);
        let file = selected.file;
        selected
            .with_declaration(&prepared.intrinsics, Ok(declaration))
            .open(prepared.instances.demand(template))?
            .lower_with_defaults(&application.callable_defaults)
            .map_err(|refusal| refusal.in_frame(&body.name, file))
    }
}
