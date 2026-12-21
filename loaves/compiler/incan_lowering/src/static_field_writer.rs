//! Declare a checked field replacement under its computed static's exclusive guard.

use incan_mir_plan_native::{
    Callee, CalleeKind, Constant, ExternalFunction, FieldProjection, Function, Local, Parameter, Place, PlanType,
    Projection, RvalueKind, SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block,
    place as plan_place,
};

use crate::OrdinaryFrameSignature;
use crate::frame::{literal, read_place};
use crate::layout_types::mutable_receiver_type;

const REPLACE: &str = "core::mem::replace";

/// The exact native header and field layout of a guarded replacement.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StaticFieldWriter {
    name: String,
    parameters: [Parameter; 2],
    reference: PlanType,
    span: SourceSpan,
}

impl StaticFieldWriter {
    /// Name the helper from its checked owner and the cell's canonical lexical suffix.
    pub(crate) fn name(owner: &str, suffix: &str) -> String {
        format!("{owner}__incan_static_write{suffix}")
    }

    /// Check the exclusive root and field loans before the helper receives its owned replacement.
    pub(crate) fn new(name: String, root: PlanType, field: PlanType, span: &SourceSpan) -> Result<Self, String> {
        let reference = mutable_receiver_type(field.clone())?;
        let parameter = |name: &str, ty: PlanType| Parameter {
            name: name.into(),
            ty,
            span: span.clone(),
        };
        let parameters = [
            parameter("__incan_root", mutable_receiver_type(root)?),
            parameter("__incan_value", field),
        ];
        Ok(Self {
            name,
            parameters,
            reference,
            span: span.clone(),
        })
    }

    /// Lend the writer ABI before the enclosing frame opens its executable.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &PlanType::Unit,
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

    /// Lend the exact Rust replacement operation for this field and its exclusive reference.
    pub(crate) fn replacement(&self) -> ExternalFunction {
        let field = &self.parameters[1].ty;
        ExternalFunction {
            path: REPLACE.into(),
            type_arguments: vec![field.clone()],
            parameters: vec![self.reference.clone(), field.clone()],
            return_type: field.clone(),
            span: self.span.clone(),
        }
    }

    /// Replace the selected field before dropping its old value, keeping the cell initialized if a destructor unwinds.
    /// `replace` is the claimed callee of `replacement`.
    pub(crate) fn lower(self, fields: Vec<FieldProjection>, replace: CalleeKind) -> Function {
        let Self {
            name,
            parameters,
            reference,
            span,
        } = self;
        let field = Place {
            local: 1,
            projection: Projection::DerefFields(fields),
            span: span.clone(),
        };
        let place = |slot| plan_place(slot, &span);
        let replace = TerminatorKind::Call(
            Callee {
                kind: replace,
                span: span.clone(),
            },
            vec![read_place(place(3), true, &span), read_place(place(2), true, &span)],
            place(4),
            1,
            Unwind::Continue,
        );
        let finished = plan_assign(place(0), RvalueKind::Use(literal(Constant::Unit, &span)), &span);
        let local = |ty: &PlanType| Local {
            ty: ty.clone(),
            span: span.clone(),
        };
        let locals = vec![
            local(&PlanType::Unit),
            local(&parameters[0].ty),
            local(&parameters[1].ty),
            local(&reference),
            local(&parameters[1].ty),
        ];
        Function::new(
            name,
            parameters.into(),
            PlanType::Unit,
            locals,
            vec![
                plan_block(
                    vec![plan_assign(place(3), RvalueKind::MutBorrow(field), &span)],
                    replace,
                    &span,
                ),
                plan_block(Vec::new(), TerminatorKind::Drop(place(4), 2, Unwind::Continue), &span),
                plan_block(vec![finished], TerminatorKind::Return, &span),
            ],
            span,
        )
    }
}
