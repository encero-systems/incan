//! Select and declare the forwarder that calls a standard library method on a computed static under its guard.
//!
//! Declaration preparation selects the forwarder here and places it in the frame's helper roster at the call's
//! operation address. Executable lowering claims that declared forwarder and emits it; it never selects one itself.

use incan_mir_plan_native::{
    Callee, CalleeKind, EnumDeclaration, ExternalFunction, Function, Local, Parameter, PlanType, SourceSpan,
    TerminatorKind, Unwind, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::{BodyIrModule, LoafCallable, StaticDeclaration};
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::OrdinaryFrameSignature;
use crate::call_arguments::{CallFrame, declare_call_parameter_type};
use crate::computed_statics::static_binding_suffix;
use crate::decorator_caches::DecoratorDeclaration;
use crate::frame::read_place;
use crate::layout_types::native_source_type;
use crate::nominal_instances::instance_arguments;
use crate::plan_indices::{plan_index, table_position};
use crate::program_context::ProgramContext;
use crate::type_parameters::substitute;
use crate::types::static_method_result_type;

/// The type tables a selection closes standard library signatures against, from either side.
#[derive(Clone, Copy)]
pub(crate) struct SdkTables<'a> {
    pub(crate) program: &'a ProgramContext,
    pub(crate) unions: &'a [IncanType],
    pub(crate) intrinsics: &'a [EnumDeclaration],
    /// The calling frame's source file, which closes a declaration frame's parameter representation.
    pub(crate) file: &'a str,
}

impl SdkTables<'_> {
    /// Close one checked type to its native carrier.
    fn carrier(&self, ty: &IncanType) -> Result<PlanType, String> {
        native_source_type(
            &self.program.constructors,
            &self.program.nominals,
            &self.program.enums,
            self.unions,
            ty,
            self.intrinsics,
            "",
        )
    }
}

/// The standard library method a call on a computed static of `owner` delegates to. A method whose slot the owner
/// fills with an executable body retained in this program is that body's call instead.
pub(crate) fn static_sdk_delegation<'m>(
    module: &'m BodyIrModule,
    owner: &PlanType,
    target: &CanonicalSymbolId,
) -> Result<Option<&'m LoafCallable>, String> {
    let Some(delegation) = module
        .loaf_callables
        .iter()
        .find(|callable| &callable.canonical == target)
    else {
        return Ok(None);
    };
    let identity = crate::method_calls::owner_identity(module, owner)?;
    let retained = module.trait_implementations.iter().any(|implementation| {
        implementation.owner == identity
            && &implementation.method == target
            && module
                .bodies
                .iter()
                .any(|body| body.canonical.as_ref() == Some(&implementation.implementation))
    });
    Ok((!retained).then_some(delegation))
}

/// The ABI of one forwarder: the guarded receiver, then the ordinary inputs the caller already evaluated.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StaticSdkForwarder {
    name: String,
    path: String,
    type_arguments: Vec<PlanType>,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
}

/// The checked call the forwarder serves: the frame that calls it, the static it reads, and the method.
pub(crate) struct StaticSdkCall<'a> {
    pub(crate) frame: &'a str,
    pub(crate) storage: &'a StaticDeclaration,
    pub(crate) decorated: &'a [DecoratorDeclaration],
    pub(crate) owner: &'a PlanType,
    pub(crate) member: &'a str,
}

impl StaticSdkForwarder {
    /// Close the delegation's receiver, inputs and result against the static's own type arguments. The name holds
    /// the calling frame, the static and the method, so each call of the same method shares one forwarder.
    pub(crate) fn declare(
        tables: SdkTables<'_>,
        delegation: &LoafCallable,
        call: &StaticSdkCall<'_>,
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let PlanType::Model(index, _) = call.owner else {
            return Err("this standard library static method requires a model receiver".into());
        };
        let names = &delegation.type_parameters;
        let declaration = tables
            .program
            .nominals
            .get(table_position(*index))
            .ok_or("standard library static method owner has no nominal declaration")?;
        let closed = instance_arguments(declaration)?;
        if closed.len() != names.len() {
            return Err(format!(
                "standard library static method owner type parameters differ for {} on {}: declared={names:?}, retained={closed:?}",
                delegation.canonical.declaration_name, declaration.name
            ));
        }
        let receiver = receiver_type(tables, &delegation.parameters[0], names, &closed, call.owner)?;
        let returned = substitute(&delegation.return_type, names, &closed)?;
        let result = tables.carrier(&returned)?;
        if !static_method_result_type(&result) {
            return Err("the standard library static method result is borrowed or has no proven type".into());
        }
        let Some(path) = delegation.rust_path() else {
            return Err("the standard library static method has no checked native identity".into());
        };
        let type_arguments = closed
            .iter()
            .map(|argument| tables.carrier(argument))
            .collect::<Result<_, _>>()?;
        let mut inputs = vec![receiver];
        inputs.extend(ordinary_types(tables, delegation, names, &closed)?);
        let parameters = inputs
            .into_iter()
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("__incan_argument_{index}"),
                ty,
                span: span.clone(),
            })
            .collect();
        let name = format!(
            "{}__incan_static_sdk{}_{}",
            call.frame,
            static_binding_suffix(call.storage, call.decorated),
            hex::encode(call.member)
        );
        Ok(Self {
            name,
            path,
            type_arguments,
            parameters,
            result,
            span: span.clone(),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn result(&self) -> &PlanType {
        &self.result
    }

    /// The ordinary inputs after the guarded receiver, in declaration order.
    pub(crate) fn ordinary_types(&self) -> Vec<PlanType> {
        self.parameters[1..]
            .iter()
            .map(|parameter| parameter.ty.clone())
            .collect()
    }

    /// The receiver's passing mode: a mutable loan only for an exclusive receiver.
    pub(crate) fn receiver(&self) -> &PlanType {
        &self.parameters[0].ty
    }

    /// The native method this forwarder calls, with its closed ABI.
    pub(crate) fn external(&self) -> ExternalFunction {
        ExternalFunction {
            path: self.path.clone(),
            type_arguments: self.type_arguments.clone(),
            parameters: self.parameters.iter().map(|parameter| parameter.ty.clone()).collect(),
            return_type: self.result.clone(),
            span: self.span.clone(),
        }
    }

    /// Lend the prepared ABI while its enclosing frame still owns the executable.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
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

    /// Forward the receiver loan and move each ordinary input into the native method.
    pub(crate) fn lower(&self) -> Function {
        let span = &self.span;
        let callee = if self.type_arguments.is_empty() {
            CalleeKind::External(self.path.clone())
        } else {
            CalleeKind::Instantiated(self.path.clone(), self.type_arguments.clone())
        };
        let mut locals = vec![local(&self.result, span)];
        let mut arguments = Vec::with_capacity(self.parameters.len());
        for (index, parameter) in self.parameters.iter().enumerate() {
            locals.push(local(&parameter.ty, span));
            let moved = index != 0 || matches!(parameter.ty, PlanType::ModelMutRef(..));
            arguments.push(read_place(plan_place(plan_index(index) + 1, span), moved, span));
        }
        let invocation = TerminatorKind::Call(
            Callee {
                kind: callee,
                span: span.clone(),
            },
            arguments,
            plan_place(0, span),
            1,
            Unwind::Continue,
        );
        Function::new(
            self.name.clone(),
            self.parameters.clone(),
            self.result.clone(),
            locals,
            vec![
                plan_block(Vec::new(), invocation, span),
                plan_block(Vec::new(), TerminatorKind::Return, span),
            ],
            span.clone(),
        )
    }
}

/// One local of the forwarder.
fn local(ty: &PlanType, span: &SourceSpan) -> Local {
    Local {
        ty: ty.clone(),
        span: span.clone(),
    }
}

/// Close the receiver's referent and require the static's exact carrier before preserving its borrow mode.
fn receiver_type(
    tables: SdkTables<'_>,
    declared: &IncanType,
    names: &[String],
    arguments: &[IncanType],
    owner: &PlanType,
) -> Result<PlanType, String> {
    let (mutable, referent) = match declared {
        IncanType::Ref(inner) => (false, substitute(inner, names, arguments)?),
        IncanType::RefMut(inner) => (true, substitute(inner, names, arguments)?),
        _ => return Err("a standard library static method cannot consume its receiver".into()),
    };
    let concrete = tables.carrier(&referent)?;
    if concrete != *owner {
        return Err("the standard library static method receiver storage differs from its checked type".into());
    }
    match concrete {
        PlanType::Model(index, name) => Ok(if mutable {
            PlanType::ModelMutRef(index, name)
        } else {
            PlanType::ModelRef(index, name)
        }),
        _ => Err("the standard library static method receiver requires a nominal type".into()),
    }
}

/// Close the ordinary parameters, keeping the declaration frame's passing representation when it has one.
fn ordinary_types(
    tables: SdkTables<'_>,
    delegation: &LoafCallable,
    names: &[String],
    closed: &[IncanType],
) -> Result<Vec<PlanType>, String> {
    let mut types = Vec::with_capacity(delegation.parameters.len().saturating_sub(1));
    for position in 1..delegation.parameters.len() {
        let declared = substitute(&delegation.parameters[position], names, closed)?;
        let mut parameter = tables.carrier(&declared)?;
        if let Some(frame) = delegation.declaration_frame() {
            parameter = declare_call_parameter_type(
                tables.program,
                CallFrame::from(frame),
                &frame.params[position],
                tables.unions,
                tables.intrinsics,
                tables.file,
            )?;
        }
        types.push(parameter);
    }
    Ok(types)
}
