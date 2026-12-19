//! Declare a method forwarder that lends one projected field under its root's shared guard.

use incan_mir_plan_native::{
    Callee, CalleeKind, FieldProjection, Function, Local, Parameter, Place, PlanType, Projection, RvalueKind,
    SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::StaticDeclaration;

use crate::OrdinaryFrameSignature;
use crate::computed_statics::static_binding_suffix;
use crate::decorator_caches::DecoratorDeclaration;
use crate::frame::read_place;
use crate::plan_indices::plan_index;

/// The ABI of a checked field projection that forwards one call within a static guard.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StaticProjectionForwarder {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
}

impl StaticProjectionForwarder {
    /// Name the forwarder using the checked owner, cell identity and lexical statement.
    pub(crate) fn name(
        owner: &str,
        cell: &StaticDeclaration,
        decorated: &[DecoratorDeclaration],
        lexical_site: &str,
    ) -> String {
        let binding = static_binding_suffix(cell, decorated);
        format!("{owner}__incan_static_projection{binding}{lexical_site}")
    }

    /// Declare the guarded root followed by the ordinary arguments that the caller already evaluated.
    pub(crate) fn new(
        name: String,
        root: PlanType,
        inputs: Vec<PlanType>,
        result: PlanType,
        span: &SourceSpan,
    ) -> Self {
        let mut parameters = vec![Parameter {
            name: "__incan_root".into(),
            ty: root,
            span: span.clone(),
        }];
        parameters.extend(inputs.into_iter().enumerate().map(|(index, ty)| Parameter {
            name: format!("__incan_argument_{}", index + 1),
            ty,
            span: span.clone(),
        }));
        Self {
            name,
            parameters,
            result,
            span: span.clone(),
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

    /// Borrow the selected field only while the generated forwarder holds the checked root loan.
    pub(crate) fn lower(self, method: String, receiver: PlanType, fields: Vec<FieldProjection>) -> Function {
        let Self {
            name,
            parameters,
            result,
            span,
        } = self;
        let mut locals: Vec<_> = std::iter::once(&result)
            .chain(parameters.iter().map(|input| &input.ty))
            .map(|ty| Local {
                ty: ty.clone(),
                span: span.clone(),
            })
            .collect();
        let place = plan_place(plan_index(locals.len()), &span);
        locals.push(Local {
            ty: receiver,
            span: span.clone(),
        });
        let mut operands = vec![read_place(place.clone(), true, &span)];
        operands
            .extend((2..=parameters.len()).map(|slot| read_place(plan_place(plan_index(slot), &span), true, &span)));
        let field = Place {
            local: 1,
            projection: Projection::DerefFields(fields),
            span: span.clone(),
        };
        let borrow = plan_assign(place, RvalueKind::Borrow(field), &span);
        let invoke = TerminatorKind::Call(
            Callee {
                kind: CalleeKind::Planned(method),
                span: span.clone(),
            },
            operands,
            plan_place(0, &span),
            1,
            Unwind::Continue,
        );
        let blocks = vec![
            plan_block(vec![borrow], invoke, &span),
            plan_block(Vec::new(), TerminatorKind::Return, &span),
        ];
        Function::new(name, parameters, result, locals, blocks, span)
    }
}
