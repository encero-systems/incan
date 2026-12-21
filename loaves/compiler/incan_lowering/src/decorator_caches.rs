//! Per-instantiation decorator bindings and their cached frames.

use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, ExternalFunction, Function, Local, Operand, PlanType, RvalueKind, SourceSpan,
    StaticCell, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{BodyIrModule, DecoratedBinding, DecoratedInitialization};
use incan_semantics_core::executable_representation::CheckedBodyRole;

use crate::classes::{body_module_identity, callable_binding_component};
use crate::frame::{Builder, literal, read_place, temporary, terminate_call};
use crate::nominal_records::RecordedLayouts;
use crate::plan_indices::table_position;
use crate::program_context::ProgramContext;
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::text_plan::owned_literal;

/// Checked decorator identity and storage policy shared by all native frames.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct DecoratorDeclaration {
    pub(crate) canonical: Option<CanonicalSymbolId>,
    pub(crate) binding_component: Option<String>,
    initialization: DecoratedInitialization,
    has_initializer: bool,
    is_async: bool,
    is_generator: bool,
}

impl DecoratorDeclaration {
    /// Retain the checked binding identity and the shape available before either executable is demanded.
    pub(crate) fn checked(binding: &DecoratedBinding, recorded: &RecordedLayouts) -> Result<Self, String> {
        let body = &binding.original_body;
        let is_generator = binding.initialization == DecoratedInitialization::PerInstantiation
            && !body.is_async
            && recorded.is_generator_for_role(body, CheckedBodyRole::OriginalCallable)?;
        Ok(Self {
            canonical: body.canonical.clone(),
            binding_component: body
                .canonical
                .as_ref()
                .map(|canonical| callable_binding_component(body, canonical)),
            initialization: binding.initialization,
            has_initializer: binding.initializer.is_some(),
            is_async: body.is_async,
            is_generator,
        })
    }

    /// Admit a closed wrapper's exact invocation policy without retaining source executable fields.
    pub(crate) fn validate_instance(&self) -> Result<(), String> {
        validate_instance_policy(self.initialization, self.has_initializer, self.is_async, || {
            self.is_generator
        })
    }
}

/// Admit a synchronous per-instantiation binding with its initializer; its frames check the closed signature.
pub fn validate_instance_binding(binding: &DecoratedBinding) -> Result<(), String> {
    validate_instance_policy(
        binding.initialization,
        binding.initializer.is_some(),
        binding.original_body.is_async,
        || binding.original_body.is_generator(),
    )
}

/// Check per-instantiation policy in the same order for source and retained declarations.
fn validate_instance_policy(
    initialization: DecoratedInitialization,
    has_initializer: bool,
    is_async: bool,
    generator: impl FnOnce() -> bool,
) -> Result<(), String> {
    if initialization != DecoratedInitialization::PerInstantiation {
        return Err("unsupported Body IR cached decorator outside per-instantiation policy".into());
    }
    if is_async || generator() {
        return Err("unsupported Body IR generic decorator on an async or generator callable".into());
    }
    if !has_initializer {
        return Err("unsupported Body IR generic decorator without a per-instantiation initializer".into());
    }
    Ok(())
}

/// Honor the kernel-validated lifetime and complete initializer field without inferring a replacement from storage.
pub fn validate_binding_policy(binding: &DecoratedBinding) -> Result<(), String> {
    match binding.initialization {
        DecoratedInitialization::PerInstantiation => validate_instance_binding(binding),
        DecoratedInitialization::PerInvocation => {
            Err("unsupported Body IR retired per-invocation decorator lifetime".into())
        }
        DecoratedInitialization::ModuleStorage => {
            if !binding.original_body.type_parameters.is_empty() || binding.initializer.is_some() {
                return Err("unsupported Body IR module decorator lifetime".into());
            }
            Ok(())
        }
    }
}

/// The source role of a frame: the normal callable, a decorated binding's original body, or its initializer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecoratorFrame {
    Normal,
    /// A computed cell's source role has its own checked local storage.
    StaticInitializer,
    /// A module-owned original keeps its source frame name when naming helpers.
    ModuleOriginal,
    Original,
    Initializer,
}

impl DecoratorFrame {
    /// Select the body's archive address independently of its closed specialization.
    pub(crate) fn checked_role(self) -> CheckedBodyRole {
        match self {
            Self::Normal => CheckedBodyRole::Callable,
            Self::StaticInitializer => CheckedBodyRole::StaticInitializer,
            Self::ModuleOriginal | Self::Original => CheckedBodyRole::OriginalCallable,
            Self::Initializer => CheckedBodyRole::DecoratorInitializer,
        }
    }

    /// Bind an executable request to the selected decorator declaration.
    pub(crate) fn executable_demand(self, ordinary: crate::NamespaceBodyDemand) -> crate::NamespaceBodyDemand {
        match self {
            Self::Normal => ordinary,
            Self::StaticInitializer => crate::NamespaceBodyDemand::StaticInitializer,
            Self::ModuleOriginal | Self::Original => crate::NamespaceBodyDemand::DecoratorOriginal,
            Self::Initializer => crate::NamespaceBodyDemand::DecoratorInitializer,
        }
    }
}

/// Give authenticated hidden frames distinct symbols while retaining the normal closed instance's key.
pub fn frame_name(base: String, role: DecoratorFrame) -> String {
    match role {
        DecoratorFrame::Normal | DecoratorFrame::StaticInitializer | DecoratorFrame::ModuleOriginal => base,
        DecoratorFrame::Original => format!("{base}__incan_original"),
        DecoratorFrame::Initializer => format!("{base}__incan_initializer"),
    }
}

/// Bound dynamic name lookup to its registration module independently of signature and cache lifetime policy.
pub fn callable_name_profile(module: &BodyIrModule, owner: &str) -> Result<bool, String> {
    for binding in &module.decorated_bindings {
        if binding.initializer.is_some() && body_module_identity(&binding.original_body)? != owner {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Name the frame that publishes a closed instance once and returns its decorated callable.
pub fn binding_accessor_name(base: &str) -> String {
    format!("{base}__incan_binding")
}

/// The pointer signature of the frame being built, read from its parameter slots and then its return slot.
pub fn builder_signature(builder: &crate::frame::Builder) -> Vec<incan_mir_plan_native::PlanType> {
    let mut signature: Vec<_> = (1..=table_position(builder.parameter_count))
        .map(|index| builder.locals[index].ty.clone())
        .collect();
    signature.push(builder.locals[0].ty.clone());
    signature
}

/// Materialize an already authenticated planned item through the existing function-pointer coercion.
pub fn reified_pointer(builder: &mut Builder, name: &str, signature: &[PlanType], span: &SourceSpan) -> Operand {
    let item = temporary(
        builder,
        PlanType::FunctionItem(name.to_string(), signature.to_vec()),
        span,
    );
    let callee = Callee {
        kind: CalleeKind::Planned(name.to_string()),
        span: span.clone(),
    };
    builder.emit(plan_assign(item.clone(), RvalueKind::FunctionItem(callee), span));
    let pointer = temporary(builder, PlanType::FunctionPointer(signature.to_vec()), span);
    builder.emit(plan_assign(
        pointer.clone(),
        RvalueKind::ReifyFunction(read_place(item, false, span)),
        span,
    ));
    read_place(pointer, false, span)
}

/// One closed decorated instance's guarded storage and independently executable cache declarations.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CachedBinding {
    base: String,
    original: String,
    initializer: String,
    signature: Vec<PlanType>,
    module: String,
    declaration: String,
    slot: i64,
    span: SourceSpan,
}

/// The three distinct executable roles selected by the cache's declaration.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum BindingFrame {
    /// Seed the cell with the original without running user code.
    Seed,
    /// Execute the decorator initializer once and publish its result.
    Publish,
    /// Claim publication and return the resulting callable.
    Access,
}

impl BindingFrame {
    /// Preserve the source-derived names and order of all three native roles.
    pub(crate) const ORDER: [Self; 3] = [Self::Seed, Self::Publish, Self::Access];

    /// Name the selected helper by its closed callable and role.
    fn name(self, base: &str) -> String {
        match self {
            Self::Seed => format!("{base}__incan_binding_seed"),
            Self::Publish => format!("{base}__incan_binding_publish"),
            Self::Access => binding_accessor_name(base),
        }
    }
}

/// One declared operation of an independently demanded decorator cache.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CachedBindingFrame {
    #[serde(with = "crate::receipt_fields")]
    binding: Arc<CachedBinding>,
    role: BindingFrame,
    name: String,
    result: PlanType,
    effects: Vec<Callee>,
}

impl CachedBindingFrame {
    /// Close the cache operation's exact cell and callable dependencies before it can emit a body.
    pub(crate) fn declare(binding: Arc<CachedBinding>, role: BindingFrame) -> Self {
        let effects = match role {
            BindingFrame::Seed => vec![CalleeKind::Planned(binding.original.clone())],
            BindingFrame::Publish => vec![
                CalleeKind::Planned(binding.initializer.clone()),
                CalleeKind::StaticStore(binding.slot),
            ],
            BindingFrame::Access => vec![
                CalleeKind::Planned(BindingFrame::Publish.name(&binding.base)),
                CalleeKind::Planned(binding.original.clone()),
                CalleeKind::StaticLoad(binding.slot),
            ],
        };
        Self {
            name: role.name(&binding.base),
            result: binding.result(role),
            effects: effects
                .into_iter()
                .map(|kind| Callee {
                    kind,
                    span: binding.span.clone(),
                })
                .collect(),
            binding,
            role,
        }
    }

    /// Lend the synthetic function's already prepared callable ABI.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &[],
            yield_parameter: None,
            return_type: &self.result,
            span: &self.binding.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(&self.effects),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Declare only the runtime operations the selected cache owner can call.
    pub(crate) fn externals(&self) -> Vec<ExternalFunction> {
        self.binding.header(self.role)
    }

    /// Key one cache operation by its checked binding and callable ABI, before assigning the unit's cell slot.
    pub(crate) fn input(&self, overflow_checks: bool) -> Result<String, String> {
        let binding = &self.binding;
        incan_semantics_core::semantic_digest::semantic_digest(&(
            "incan.checked-decorator-cell/1",
            self.role,
            &binding.base,
            &binding.original,
            &binding.initializer,
            &binding.signature,
            &binding.module,
            &binding.declaration,
            &binding.span,
            overflow_checks,
        ))
        .map_err(|why| why.to_string())
    }

    /// Generate this cache operation through the same recipe used by a directly lowered instance.
    pub(crate) fn lower(&self, program: &ProgramContext) -> Result<(Function, Vec<ExternalFunction>), String> {
        self.binding.lower(self.role, program)
    }
}

impl CachedBinding {
    /// Resolve storage and helper identities from the checked original and initializer signatures.
    pub(crate) fn declare(
        binding: &DecoratedBinding,
        base: String,
        original: crate::OrdinaryFrameSignature<'_>,
        initializer: crate::OrdinaryFrameSignature<'_>,
        slot: i64,
        span: SourceSpan,
    ) -> Result<Self, String> {
        let signature = original
            .yield_parameter
            .into_iter()
            .chain(original.parameters)
            .map(|parameter| parameter.ty.clone())
            .chain(std::iter::once(original.return_type.clone()))
            .collect::<Vec<_>>();
        if !matches!(initializer.return_type, PlanType::FunctionPointer(types) if types == &signature) {
            return Err("unsupported Body IR generic decorator initializer outside its original's signature".into());
        }
        let module = body_module_identity(&binding.original_body)?;
        let Some(identity) = &binding.original_body.canonical else {
            return Err("unsupported Body IR generic decorator without a declaration identity".into());
        };
        Ok(Self {
            base,
            original: original.name.into(),
            initializer: initializer.name.into(),
            signature,
            module,
            declaration: identity.declaration_name.to_string(),
            slot,
            span,
        })
    }

    /// Issue the native cell before opening either source executable or any generated cache frame.
    pub(crate) fn cell(&self) -> StaticCell {
        StaticCell {
            slot: self.slot,
            ty: PlanType::FunctionPointer(self.signature.clone()),
            initializer: BindingFrame::Seed.name(&self.base),
            span: self.span.clone(),
            module_completion: false,
        }
    }

    /// The runtime operations the selected cache owner calls: only a reader registers the binding.
    fn header(&self, role: BindingFrame) -> Vec<ExternalFunction> {
        match role {
            BindingFrame::Access => vec![
                crate::frame_runtime::FrameRuntimeCall::CloneTextSlice.declare(&self.span),
                initialize_binding_declaration(&self.span),
            ],
            _ => Vec::new(),
        }
    }

    /// Emit only the selected synthetic frame from its closed checked declaration.
    pub(crate) fn lower(
        &self,
        role: BindingFrame,
        program: &ProgramContext,
    ) -> Result<(Function, Vec<ExternalFunction>), String> {
        let result = self.result(role);
        let span = &self.span;
        let mut frame = cache_frame(program, role.name(&self.base), result.clone(), &self.module, span);
        frame.native_claims = Some(crate::operation_cursor::OperationCursor::from_header(
            &self.header(role),
        )?);
        match role {
            BindingFrame::Seed => {
                let seeded = reified_pointer(&mut frame, &self.original, &self.signature, span);
                frame.emit(plan_assign(plan_place(0, span), RvalueKind::Use(seeded), span));
            }
            BindingFrame::Publish => self.lower_publication(&mut frame),
            BindingFrame::Access => {
                claim_binding(&mut frame, self, span)?;
                terminate_call(
                    &mut frame,
                    CalleeKind::StaticLoad(self.slot),
                    Vec::new(),
                    plan_place(0, span),
                    span,
                );
            }
        }
        frame.finish(TerminatorKind::Return, span);
        let externals = std::mem::take(&mut frame.externals);
        Ok((finished_frame(frame, result, span), externals))
    }

    /// The publishing role returns unit. Readers and the seed expose the closed callable pointer.
    fn result(&self, role: BindingFrame) -> PlanType {
        match role {
            BindingFrame::Publish => PlanType::Unit,
            BindingFrame::Seed | BindingFrame::Access => PlanType::FunctionPointer(self.signature.clone()),
        }
    }

    /// Store the checked initializer's result after every decorator has returned.
    fn lower_publication(&self, frame: &mut Builder) {
        let span = &self.span;
        let decorated = temporary(frame, PlanType::FunctionPointer(self.signature.clone()), span);
        terminate_call(
            frame,
            CalleeKind::Planned(self.initializer.clone()),
            Vec::new(),
            decorated.clone(),
            span,
        );
        let stored = temporary(frame, PlanType::Unit, span);
        terminate_call(
            frame,
            CalleeKind::StaticStore(self.slot),
            vec![read_place(decorated, false, span)],
            stored,
            span,
        );
        frame.emit(plan_assign(
            plan_place(0, span),
            RvalueKind::Use(literal(Constant::Unit, span)),
            span,
        ));
    }
}

/// Ask the runtime to publish this instance once, keyed by its publisher's and original's addresses.
fn claim_binding(access: &mut Builder, cached: &CachedBinding, span: &SourceSpan) -> Result<(), String> {
    let module_text = owned_literal(access, &cached.module, span)?;
    let instance_text = owned_literal(access, &cached.base, span)?;
    let name_text = owned_literal(access, &cached.declaration, span)?;
    let publisher = reified_pointer(
        access,
        &BindingFrame::Publish.name(&cached.base),
        &[PlanType::Unit],
        span,
    );
    let publisher_address = function_address(access, publisher.clone(), span);
    let original = reified_pointer(access, &cached.original, &cached.signature, span);
    let original_address = function_address(access, original, span);
    let claimed = temporary(access, PlanType::Unit, span);
    access
        .claim_declared(initialize_binding_declaration(span), span)?
        .emit(
            access,
            vec![
                read_place(module_text, true, span),
                read_place(instance_text, true, span),
                publisher,
                publisher_address,
                original_address,
                read_place(name_text, true, span),
            ],
            claimed,
            span,
        )?;
    Ok(())
}

/// The guarded cache claim's exact publisher, address, and naming inputs.
fn initialize_binding_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_native_runtime::initialize_binding".into(),
        type_arguments: Vec::new(),
        parameters: vec![
            PlanType::String,
            PlanType::String,
            PlanType::FunctionPointer(vec![PlanType::Unit]),
            PlanType::USize,
            PlanType::USize,
            PlanType::String,
        ],
        return_type: PlanType::Unit,
        span: span.clone(),
    }
}

/// Expose a reified pointer's address, which keys the runtime's per-unit claim and callable-name registry.
fn function_address(builder: &mut Builder, pointer: Operand, span: &SourceSpan) -> Operand {
    let address = temporary(builder, PlanType::USize, span);
    builder.emit(plan_assign(address.clone(), RvalueKind::FunctionAddress(pointer), span));
    read_place(address, false, span)
}

/// Open a parameterless synthetic frame in the declaring module; it has no source dispatch and no owners.
fn cache_frame(
    program: &ProgramContext,
    name: String,
    result: PlanType,
    module_identity: &str,
    span: &SourceSpan,
) -> Builder {
    let frame = SyntheticFrame {
        locals: vec![Local {
            ty: result,
            span: span.clone(),
        }],
        parameter_count: 0,
        file: span.file.to_string(),
        module_identity: module_identity.to_string(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name,
        owned: Vec::new(),
    };
    let mut builder = synthetic_builder(program.clone(), frame);
    builder.new_block(span);
    builder
}

/// Retain a completed synthetic frame's storage and blocks as a planned function without parameters.
fn finished_frame(builder: Builder, result: PlanType, span: &SourceSpan) -> Function {
    Function::new(
        builder.name,
        Vec::new(),
        result,
        builder.locals,
        builder.blocks,
        span.clone(),
    )
}
