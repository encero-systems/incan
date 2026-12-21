//! Forward runtime-owned arguments into their published Incan frame's borrowing contract.

use incan_mir_plan_native::{
    BasicBlock, Callee, CalleeKind, ExternalFunction, Function, Local, Operand, Parameter, Place, PlanType, RvalueKind,
    SourceSpan, Statement, TerminatorKind, Unwind, assign as plan_assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::{BodyIrModule, NominalDeclaration};

use crate::frame::read_place;
use crate::layout_types::{native_alias_boundary, shared_receiver_type};
use crate::plan_indices::plan_index;

/// A checked forwarding frame, including every conversion its runtime facade has authorized.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct RuntimeAdapter {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    target: ForwardedFrame,
    span: SourceSpan,
    arguments: Vec<RuntimeArgument>,
    result_alias: Option<PlanType>,
}

/// The frame an adapter forwards to: a compiled runtime frame, the one native call its header holds, or a closed
/// source instance.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum ForwardedFrame {
    Native(ExternalFunction),
    Instance(String),
}

/// One forwarded argument's storage operation, established independently of its executable operand.
#[derive(serde::Serialize, serde::Deserialize)]
enum RuntimeArgument {
    Move,
    Alias(PlanType),
    Shared {
        borrowed: PlanType,
        alias: Option<PlanType>,
    },
}

impl RuntimeAdapter {
    /// Choose the shared or aliased ABI from the exact declared runtime equation. Direct calls need no adapter.
    pub(crate) fn declare(
        module: &BodyIrModule,
        external: &ExternalFunction,
        parameters: &[PlanType],
        result: &PlanType,
        target: &str,
        forwarded: impl FnOnce() -> ForwardedFrame,
    ) -> Result<Option<Self>, String> {
        if parameters == external.parameters.as_slice() && *result == external.return_type {
            return Ok(None);
        }
        if parameters.len() != external.parameters.len() {
            return Err(format!("invalid governed runtime frame arity for {}", external.path));
        }
        let nominals = &module.nominal_declarations;
        let arguments = external
            .parameters
            .iter()
            .zip(parameters)
            .map(|(actual, expected)| RuntimeArgument::declare(nominals, &external.path, actual, expected))
            .collect::<Result<Vec<_>, _>>()?;
        let result_alias = if *result == external.return_type {
            None
        } else if native_alias_boundary(nominals, result, &external.return_type) {
            Some(result.clone())
        } else {
            return Err(format!(
                "unsupported governed runtime result alias for {}",
                external.path
            ));
        };
        let parameters = external
            .parameters
            .iter()
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("__incan_argument_{index}"),
                ty: ty.clone(),
                span: external.span.clone(),
            })
            .collect();
        Ok(Some(Self {
            name: format!("{target}__runtime_frame"),
            parameters,
            result: external.return_type.clone(),
            target: forwarded(),
            span: external.span.clone(),
            arguments,
            result_alias,
        }))
    }

    /// Lend the native helper's independently declared header and exact input order.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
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

    /// Lower the already declared adapter and release only the owners that it lends to the target.
    pub(crate) fn lower(self) -> Result<Function, String> {
        let Self {
            name,
            parameters,
            result,
            target,
            span,
            arguments,
            result_alias,
        } = self;
        let mut frame = AdapterBody::new(&span, &result, &parameters);
        for (index, (argument, parameter)) in arguments.into_iter().zip(&parameters).enumerate() {
            let source = plan_place(plan_index(index) + 1, &span);
            let operand = frame.argument(argument, source, &parameter.ty);
            frame.operands.push(operand);
        }
        let (locals, blocks) = frame.finish(&result, result_alias, target)?;
        Ok(Function::new(name, parameters, result, locals, blocks, span))
    }
}

impl RuntimeArgument {
    /// Resolve an exact alias or checked shared view without materializing any native locals.
    fn declare(
        nominals: &[NominalDeclaration],
        path: &str,
        actual: &PlanType,
        expected: &PlanType,
    ) -> Result<Self, String> {
        if actual == expected {
            return Ok(Self::Move);
        }
        if native_alias_boundary(nominals, actual, expected) {
            return Ok(Self::Alias(expected.clone()));
        }
        let borrowed = shared_receiver_type(actual.clone())?;
        let alias = if borrowed == *expected {
            None
        } else if native_alias_boundary(nominals, &borrowed, expected) {
            Some(expected.clone())
        } else {
            return Err(format!(
                "unsupported governed runtime frame argument {actual:?} to {expected:?} for {path}"
            ));
        };
        Ok(Self::Shared { borrowed, alias })
    }
}

/// Build one adapter's slots, argument conversions and cleanup at its previously selected source location.
struct AdapterBody<'a> {
    span: &'a SourceSpan,
    locals: Vec<Local>,
    statements: Vec<Statement>,
    operands: Vec<Operand>,
    owners: Vec<Place>,
}

impl<'a> AdapterBody<'a> {
    /// Retain the output and all ABI inputs in their exact native positions.
    fn new(span: &'a SourceSpan, result: &PlanType, parameters: &[Parameter]) -> Self {
        let locals = std::iter::once(result)
            .chain(parameters.iter().map(|parameter| &parameter.ty))
            .map(|ty| Local {
                ty: ty.clone(),
                span: span.clone(),
            })
            .collect();
        Self {
            span,
            locals,
            statements: Vec::new(),
            operands: Vec::new(),
            owners: Vec::new(),
        }
    }

    /// Prepare one native slot under the adapter's source span before lending it to rustc.
    fn slot(&mut self, ty: PlanType) -> Place {
        let place = plan_place(plan_index(self.locals.len()), self.span);
        self.locals.push(Local {
            ty,
            span: self.span.clone(),
        });
        place
    }

    /// Emit one declared transfer, retaining an owned argument only when the target borrows it.
    fn argument(&mut self, argument: RuntimeArgument, source: Place, actual: &PlanType) -> Operand {
        match argument {
            RuntimeArgument::Move => read_place(source, true, self.span),
            RuntimeArgument::Alias(target) => {
                let aliased = self.slot(target.clone());
                let value = RvalueKind::NativeAlias(read_place(source, true, self.span), actual.clone(), target);
                self.statements.push(plan_assign(aliased.clone(), value, self.span));
                read_place(aliased, true, self.span)
            }
            RuntimeArgument::Shared { borrowed, alias } => {
                let reference = self.slot(borrowed.clone());
                self.statements.push(plan_assign(
                    reference.clone(),
                    RvalueKind::Borrow(source.clone()),
                    self.span,
                ));
                self.owners.push(source);
                let Some(alias) = alias else {
                    return read_place(reference, false, self.span);
                };
                let argument = self.slot(alias.clone());
                let value = RvalueKind::NativeAlias(read_place(reference, false, self.span), borrowed, alias);
                self.statements.push(plan_assign(argument.clone(), value, self.span));
                read_place(argument, false, self.span)
            }
        }
    }

    /// Complete the target call and its existing normal and unwind paths in their original order.
    fn finish(
        mut self,
        result: &PlanType,
        result_alias: Option<PlanType>,
        target: ForwardedFrame,
    ) -> Result<(Vec<Local>, Vec<BasicBlock>), String> {
        let span = self.span;
        let mut blocks = vec![plan_block(Vec::new(), TerminatorKind::Unreachable, span)];
        let mut normal = owner_cleanup(&mut blocks, &self.owners, false, span);
        let mut output = plan_place(0, span);
        if let Some(alias) = result_alias {
            output = self.slot(alias.clone());
            let convert = plan_assign(
                plan_place(0, span),
                RvalueKind::NativeAlias(read_place(output.clone(), true, span), alias, result.clone()),
                span,
            );
            let cleanup = normal;
            normal = plan_index(blocks.len());
            blocks.push(plan_block(vec![convert], TerminatorKind::Goto(cleanup), span));
        }
        let cleanup = owner_cleanup(&mut blocks, &self.owners, true, span);
        let unwind = Unwind::Cleanup(cleanup);
        let call = match target {
            ForwardedFrame::Native(declaration) => {
                let issued = crate::operation_cursor::OperationCursor::from_header(std::slice::from_ref(&declaration))?;
                let call = issued.claim_header(&declaration, span)?;
                call.terminator(self.operands, output, normal, unwind, span)?
            }
            ForwardedFrame::Instance(name) => {
                let callee = Callee {
                    kind: CalleeKind::Planned(name),
                    span: span.clone(),
                };
                TerminatorKind::Call(callee, self.operands, output, normal, unwind)
            }
        };
        blocks[0] = plan_block(self.statements, call, span);
        Ok((self.locals, blocks))
    }
}

/// Release only the owners borrowed by the forwarder; transferred arguments belong to the target frame.
fn owner_cleanup(blocks: &mut Vec<BasicBlock>, owners: &[Place], unwinding: bool, span: &SourceSpan) -> i64 {
    let first = plan_index(blocks.len());
    for owner in owners.iter().rev() {
        let unwind = if unwinding { Unwind::Terminate } else { Unwind::Continue };
        let next = plan_index(blocks.len()) + 1;
        let mut block = plan_block(Vec::new(), TerminatorKind::Drop(owner.clone(), next, unwind), span);
        block.cleanup = unwinding;
        blocks.push(block);
    }
    let finished = if unwinding {
        TerminatorKind::UnwindResume
    } else {
        TerminatorKind::Return
    };
    let mut block = plan_block(Vec::new(), finished, span);
    block.cleanup = unwinding;
    blocks.push(block);
    first
}
