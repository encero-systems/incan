//! Close the generic applications a unit's products request, and identify each one's exact template.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::semantic_digest;

use super::settling::{FrameScope, UnitScope};
use crate::LoweringError;
use crate::decorator_caches::DecoratorFrame;
use crate::frame_instances::{InstanceAbi, InstanceSignature};
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::generic_callable_defaults::{GenericCallableDefault, name_default_instance};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::options::retain_instance_carriers;
use crate::plan_product_inputs::NativeExecutableInput;
use crate::program_context::ProgramContext;
use crate::type_parameters::{Instance, callable_storage_arguments, instantiate_declaration};

/// A checked template closed for one exact application, and the ABI its arguments select.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ClosedInstanceFrame {
    template: usize,
    role: InstanceRole,
    application: InstanceApplication,
    storage_arguments: Option<Vec<IncanType>>,
    #[serde(with = "crate::native_recipe_context::body")]
    body: Body,
    abi: Option<InstanceAbi>,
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

impl From<Instance> for InstanceApplication {
    /// Keep one request's closed arguments and let its template go.
    fn from(request: Instance) -> Self {
        Self {
            arguments: request.arguments.into(),
            owned_callable_slots: request.owned_callable_slots.into(),
            callable_defaults: request.callable_defaults,
        }
    }
}

impl InstanceApplication {
    /// Require the declared concrete types and callable storage together.
    fn matches(&self, arguments: &[IncanType], slots: &[i64], defaults: &[GenericCallableDefault]) -> bool {
        self.arguments.as_ref() == arguments
            && self.owned_callable_slots.as_ref() == slots
            && demanded(&self.callable_defaults).eq(demanded(defaults))
    }

    /// Whether the application moves a callable argument into the instance.
    pub(super) fn owns_callables(&self) -> bool {
        !self.owned_callable_slots.is_empty()
    }
}

/// Lend the keys of the callable defaults an application really invokes.
fn demanded(defaults: &[GenericCallableDefault]) -> impl Iterator<Item = impl PartialEq + serde::Serialize + '_> {
    defaults
        .iter()
        .filter(|binding| binding.demanded())
        .map(GenericCallableDefault::recipe_key)
}

/// Whether a request names its body as declared, with no argument, owned callable or default to close it for.
pub(super) fn closes_nothing(request: &Instance) -> bool {
    request.arguments.is_empty()
        && request.owned_callable_slots.is_empty()
        && demanded(&request.callable_defaults).next().is_none()
}

/// Stable instance authority, including applications whose executable has already been claimed.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct DeclaredInstances {
    applications: BTreeMap<usize, Vec<InstanceApplication>>,
    /// Ordinary callables that another product also requests as they stand.
    callables: BTreeSet<usize>,
}

impl DeclaredInstances {
    /// Record an application once. A repeated request declares nothing new.
    pub(super) fn admit(&mut self, template: usize, application: &InstanceApplication) -> bool {
        let applications = self.applications.entry(template).or_default();
        let declared = applications.iter().any(|admitted| {
            admitted.matches(
                &application.arguments,
                &application.owned_callable_slots,
                &application.callable_defaults,
            )
        });
        if !declared {
            applications.push(application.clone());
        }
        !declared
    }

    /// Record an ordinary callable that a product requests without closing it further.
    pub(super) fn admit_callable(&mut self, position: usize) {
        self.callables.insert(position);
    }

    /// Find the one checked body a request closes. Two specializations of one receiver share a declaration
    /// identity, so its locals and its receiver and adoption bindings select between them.
    pub(super) fn template(module: &BodyIrModule, program: &ProgramContext, request: &Instance) -> Option<usize> {
        let identity = request.body.canonical.as_ref()?;
        program
            .body_indices
            .positions(identity)
            .iter()
            .copied()
            .find(|&position| {
                module.bodies.get(position).is_some_and(|body| {
                    request.body.direct_call_id == body.direct_call_id
                        && request.body.locals == body.locals
                        && request.body.nominal_instantiation == body.nominal_instantiation
                        && request.body.trait_default_instantiation == body.trait_default_instantiation
                })
            })
    }

    /// Validate the complete checked template shape and storage role, independently of native symbol spelling.
    pub(super) fn contains(&self, module: &BodyIrModule, program: &ProgramContext, request: &Instance) -> bool {
        let Some(template) = Self::template(module, program, request).filter(|_| !request.original_callable) else {
            return false;
        };
        let declared = self.applications.get(&template).is_some_and(|applications| {
            applications.iter().any(|entry| {
                entry.matches(
                    &request.arguments,
                    &request.owned_callable_slots,
                    &request.callable_defaults,
                )
            })
        });
        declared || (closes_nothing(request) && self.callables.contains(&template))
    }
}

impl ClosedInstanceFrame {
    /// Close one role of a template and retain its carriers. An ABI refusal is returned beside the closed frame, so
    /// that the body's own refusal comes first.
    pub(super) fn close(
        unit: &mut UnitScope<'_>,
        template: usize,
        role: InstanceRole,
        application: InstanceApplication,
        source: usize,
    ) -> Result<(Self, Option<String>), String> {
        let (context, program) = (unit.context, unit.program);
        let authored = role.body(context, template)?;
        let arguments = application.arguments.as_ref();
        let slots = application.owned_callable_slots.as_ref();
        let mut body = instantiate_declaration(authored, arguments, slots)?;
        if let InstanceRole::Callable = role {
            name_default_instance(&mut body, &application.callable_defaults)?;
        }
        let storage_arguments = application
            .owns_callables()
            .then(|| callable_storage_arguments(authored, arguments, slots))
            .transpose()?;
        retain_instance_carriers(
            &program.constructors,
            context,
            unit.intrinsics,
            &body,
            authored,
            &unit.files[source],
            &program.recorded,
            role.decorator_frame().checked_role(),
        )?;
        let abi = match role {
            InstanceRole::Callable => {
                let (templates, constructors) = unit.templates;
                InstanceSignature::new(templates, constructors, authored, arguments)?
                    .place(program, context, (authored, arguments), unit.unions, unit.intrinsics)
                    .map(Some)
            }
            InstanceRole::Original(_) | InstanceRole::Initializer(_) => Ok(None),
        };
        let (abi, refusal) = match abi {
            Ok(abi) => (abi, None),
            Err(refusal) => (None, Some(refusal)),
        };
        let closed = Self {
            template,
            role,
            application,
            storage_arguments,
            body,
            abi,
        };
        Ok((closed, refusal))
    }

    /// Lend the closed declaration when its evaluator runs as a generator's producer.
    pub(super) fn generator(&self, scope: FrameScope<'_>) -> Result<Option<&Body>, String> {
        let InstanceRole::Callable = self.role else {
            return Ok(None);
        };
        let template = self.role.body(scope.context, self.template)?;
        let generator = scope
            .program
            .recorded
            .is_generator_for_role(template, CheckedBodyRole::Callable)?;
        Ok(generator.then_some(&self.body))
    }

    /// Lend the declaration this instance closes.
    pub(super) fn declaration(&self) -> &Body {
        &self.body
    }

    /// Prove which executable the instance's template lowers from, without opening it.
    pub(super) fn executable<'a>(
        &self,
        scope: FrameScope<'a>,
        source: usize,
    ) -> Result<Option<NativeExecutableInput<'a>>, String> {
        let template = self.role.body(scope.context, self.template)?;
        scope.executable_input(template, self.role.decorator_frame().checked_role(), source)
    }

    /// Bind one instance to the template's executable, the receiver it specializes and the exact arguments that
    /// close its declared storage.
    pub(super) fn digest(
        &self,
        scope: FrameScope<'_>,
        source: usize,
        input: NativeExecutableInput<'_>,
    ) -> Result<String, String> {
        let template = self.role.body(scope.context, self.template)?;
        let role = self.role.decorator_frame().checked_role();
        let input = (
            "incan.checked-native-instance/2",
            &template.canonical,
            input,
            self.application.arguments.as_ref(),
            &scope.files[source],
            scope.program.overflow_checks,
        );
        let slots = self.application.owned_callable_slots.as_ref();
        let defaults = demanded(&self.application.callable_defaults).collect::<Vec<_>>();
        let mut digest = if !defaults.is_empty() {
            semantic_digest(&("incan.checked-native-instance/4", input, slots, defaults))
        } else if slots.is_empty() {
            semantic_digest(&input)
        } else {
            semantic_digest(&("incan.checked-native-instance/3", input, slots))
        }
        .map_err(|why| why.to_string())?;
        let receiver = (&template.nominal_instantiation, &template.trait_default_instantiation);
        if !receiver.0.is_empty() || receiver.1.is_some() {
            digest = semantic_digest(&("incan.checked-native-owner-instance/1", digest, receiver))
                .map_err(|why| why.to_string())?;
        }
        if role != CheckedBodyRole::Callable {
            digest = semantic_digest(&("incan.checked-decorated-instance/1", role, digest))
                .map_err(|why| why.to_string())?;
        }
        Ok(digest)
    }

    /// Lower the template's executable under this instance's declaration and ABI.
    pub(super) fn lower(
        &self,
        scope: FrameScope<'_>,
        source: usize,
        lines: Arc<[i64]>,
    ) -> Result<LoweredFrame, LoweringError> {
        let role = self.role.decorator_frame();
        let file = scope.files[source].as_str();
        let mut live = None;
        if !scope
            .program
            .recorded
            .is_deferred_role(&self.body, role.checked_role())?
        {
            let authored = self.role.body(scope.context, self.template)?;
            let mut body = self.body.clone();
            body.block = Arc::clone(&authored.block);
            body.scopes.clone_from(&authored.scopes);
            body.panic_facts.clone_from(&authored.panic_facts);
            live = Some(body);
        }
        let defaults = &self.application.callable_defaults;
        FrameSelection {
            module: scope.context,
            program: scope.program,
            body: live.as_ref().unwrap_or(&self.body),
            unions: scope.unions,
            file,
            type_arguments: self.storage_arguments.as_deref().unwrap_or(&self.application.arguments),
            role,
        }
        .prepare_at(lines, scope.intrinsics)
        .with_instance_abi(self.abi.clone())
        .open(NamespaceBodyDemand::GenericInstance)?
        .lower_with_defaults(defaults)
        .map_err(|refusal| refusal.in_frame(&self.body.name, file))
    }
}
