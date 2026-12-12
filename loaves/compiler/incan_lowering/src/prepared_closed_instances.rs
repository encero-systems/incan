//! Declare direct generic applications discovered with the checked nominal layout closure.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::ExternalFunction;
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::semantic_digest;

use super::{OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::LoweringError;
use crate::checked_values::SourcePositions;
use crate::classes::body_module_identity;
use crate::decorator_caches::DecoratorFrame;
use crate::frame_instances::{InstanceSignature, merge_externals};
use crate::function_frames::{FrameDeclaration, FrameSelection, LoweredFrame};
use crate::generators::declare_generator_constructor;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_frames::ClosedCallable;
use crate::options::retain_instance_carriers;
use crate::plan_product_inputs::native_executable_input;
use crate::program_context::ProgramContext;
use crate::type_parameters::{Instance, instantiate_declaration};

/// A checked template's closed declaration and the exact slot that supplies its executable.
pub(super) struct ClosedInstanceFrame {
    template: usize,
    arguments: Arc<[IncanType]>,
    body: Body,
    pub(super) declaration: FrameDeclaration,
}

/// Stable instance authority, including applications whose executable has already been claimed.
#[derive(Default)]
pub(super) struct DeclaredInstances {
    applications: BTreeMap<usize, Vec<Arc<[IncanType]>>>,
    guarded_methods: BTreeSet<usize>,
}

impl DeclaredInstances {
    /// Admit the exact closed body whose ABI was registered for a static guard.
    pub(super) fn admit_guarded_method(&mut self, position: usize) {
        self.guarded_methods.insert(position);
    }

    /// Validate the complete checked template shape and storage role, independently of native symbol spelling.
    pub(super) fn contains(&self, module: &BodyIrModule, program: &ProgramContext, request: &Instance) -> bool {
        if request.original_callable || !request.owned_callable_slots.is_empty() {
            return false;
        }
        let Some(identity) = &request.body.canonical else {
            return false;
        };
        if request.arguments.is_empty()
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
        program.body_indices.positions(identity).iter().any(|position| {
            let template = &module.bodies[*position];
            request.body.direct_call_id == template.direct_call_id
                && request.body.locals == template.locals
                && request.body.nominal_instantiation == template.nominal_instantiation
                && request.body.trait_default_instantiation == template.trait_default_instantiation
                && self
                    .applications
                    .get(position)
                    .is_some_and(|arguments| arguments.iter().any(|entry| entry.as_ref() == request.arguments))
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
                source,
                locations[source].shared(),
                &sources[source],
                (templates, constructors),
                externals,
                positions,
                pending,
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
        source: usize,
        line_starts: Arc<[i64]>,
        source_text: &str,
        (templates, constructors): (&BodyIrModule, &ConstructorIndex),
        externals: &mut Vec<ExternalFunction>,
        positions: &mut BTreeMap<Arc<str>, usize>,
        pending: &mut Vec<PendingFrame>,
    ) -> Result<(), String> {
        if self
            .instances
            .applications
            .get(&template)
            .is_some_and(|applications| applications.iter().any(|admitted| admitted.as_ref() == arguments))
        {
            return Ok(());
        }
        let declaration = &self.context.bodies[template];
        let arguments: Arc<[_]> = arguments.into();
        let body = instantiate_declaration(declaration, &arguments, &[])?;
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
        let selection = self.instance_selection(&body, &arguments, source);
        let mut placed = selection.declare(line_starts, &self.intrinsics).map_err(String::from)?;
        let abi = InstanceSignature::new(templates, constructors, declaration, &arguments)?.place(
            &self.program,
            &self.context,
            (declaration, &arguments),
            &self.unions,
            &self.intrinsics,
        )?;
        placed.include_instance_abi(abi);
        let mut calls = placed.prologue_externals(&self.context, file);
        calls.extend(selection.declare_selected_inputs(&self.intrinsics, CheckedBodyRole::Callable, &mut placed)?);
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
        let name = Arc::from(placed.native_owner());
        self.instances
            .applications
            .entry(template)
            .or_default()
            .push(Arc::clone(&arguments));
        let helpers = placed.take_lifted_declarations();
        let owner = pending.len();
        let instance = ClosedInstanceFrame {
            template,
            arguments,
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

    /// Lend the already closed signature and checked native carriers for this instance's source owner.
    fn instance_selection<'a>(
        &'a self,
        body: &'a Body,
        arguments: &'a [IncanType],
        source: usize,
    ) -> FrameSelection<'a> {
        FrameSelection {
            module: &self.context,
            program: &self.program,
            body,
            unions: &self.unions,
            file: &self.files[source],
            type_arguments: arguments,
            role: DecoratorFrame::Normal,
        }
    }
}

impl ClosedInstanceFrame {
    /// Bind one instance to the template's executable and the exact arguments that close its declared storage.
    pub(super) fn input(&self, prepared: &PreparedOrdinaryFrames, source: usize) -> Result<Option<String>, String> {
        let template = &prepared.context.bodies[self.template];
        let witness = prepared
            .checked_witnesses
            .get(&template.direct_call_id)
            .map(String::as_str);
        let Some(input) =
            native_executable_input(&prepared.program.recorded, template, CheckedBodyRole::Callable, witness)?
        else {
            return Ok(None);
        };
        let digest = semantic_digest(&(
            "incan.checked-native-instance/2",
            &template.canonical,
            input,
            &*self.arguments,
            &prepared.files[source],
            prepared.program.overflow_checks,
        ))
        .map_err(|why| why.to_string())?;
        Ok(Some(digest))
    }

    /// Open the exact checked template only when its admitted native instance supplies MIR.
    pub(super) fn lower(self, prepared: &PreparedOrdinaryFrames, source: usize) -> Result<LoweredFrame, LoweringError> {
        let Self {
            template,
            arguments,
            mut body,
            declaration,
        } = self;
        if !prepared
            .program
            .recorded
            .is_deferred_role(&body, CheckedBodyRole::Callable)?
        {
            let authored = &prepared.context.bodies[template];
            body.block.stmts.clone_from(&authored.block.stmts);
            body.scopes.clone_from(&authored.scopes);
            body.panic_facts.clone_from(&authored.panic_facts);
        }
        let selected = prepared.instance_selection(&body, &arguments, source);
        let file = selected.file;
        selected
            .with_declaration(&prepared.intrinsics, Ok(declaration))
            .open(prepared.instances.demand(template))?
            .lower()
            .map_err(|refusal| refusal.in_frame(&body.name, file))
    }
}
