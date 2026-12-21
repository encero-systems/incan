//! Native fail-fast extraction of source-local checked newtype construction results.

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Constant, HelperOp, Operand, Place as SourcePlace};

use crate::builtin_calls::fixed_arguments;
use crate::calls::emit_instantiated_external;
use crate::checked_values::scalar_place;
use crate::frame::{Builder, place_type, read_place};
use crate::frame_runtime::FrameRuntimeCall;
use crate::list_methods::call_destination;
use crate::list_values::value_operand;
use crate::options::result_layout;
use crate::sequence_builtins::argument_type;
use crate::text_plan::owned_literal;

/// Attach the native source location to the checked constraint target before entering runtime validation.
pub fn lower_newtype_constraint_validation(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let [
        ArgumentElement::One(valid),
        ArgumentElement::One(Operand::Constant(Constant::Str(target))),
        ArgumentElement::One(constraint),
    ] = arguments
    else {
        return Err("invalid Body IR NewtypeConstraintValidate arguments".into());
    };
    let output = call_destination(builder, destination, PlanType::Unit, span)?;
    let valid = value_operand(builder, valid, span)?;
    let target = format!("{target} at {}:{}:{}", span.file, span.line, span.column);
    let target = owned_literal(builder, &target, span)?;
    let constraint = value_operand(builder, constraint, span)?;
    FrameRuntimeCall::ValidateNewtype.emit(
        builder,
        vec![valid, read_place(target, true, span), constraint],
        output,
        span,
    )?;
    Ok(())
}

const CHECKED_NEWTYPE_FIELD_RESULT: &str = "incan_native_runtime::checked_newtype_field_result";
const CHECKED_NEWTYPE_RESULT: &str = "incan_native_runtime::checked_newtype_result";
const CHECKED_SUM_RESULT: &str = "incan_native_runtime::checked_sum_result";

/// Checked Result consumers that differ in their failure context and label arity.
#[derive(Clone, Copy)]
pub(crate) enum NewtypeExtract {
    Construction,
    Field,
    Sum,
}

impl NewtypeExtract {
    /// Identify the extraction from its compiler-selected operation.
    pub(crate) fn for_helper(helper: HelperOp) -> Option<Self> {
        Some(match helper {
            HelperOp::NewtypeHookExtract => Self::Construction,
            HelperOp::NewtypeFieldHookExtract => Self::Field,
            HelperOp::NewtypeSumExtract => Self::Sum,
            _ => return None,
        })
    }

    /// Resolve the native identity already retained by the declaration-side producer.
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        Some(match path {
            CHECKED_NEWTYPE_RESULT => Self::Construction,
            CHECKED_NEWTYPE_FIELD_RESULT => Self::Field,
            CHECKED_SUM_RESULT => Self::Sum,
            _ => return None,
        })
    }

    /// The linkage identity of the checked operation.
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Construction => CHECKED_NEWTYPE_RESULT,
            Self::Field => CHECKED_NEWTYPE_FIELD_RESULT,
            Self::Sum => CHECKED_SUM_RESULT,
        }
    }

    /// The checked Result followed by the failure context operands.
    pub(crate) fn arity(self) -> usize {
        if matches!(self, Self::Sum) { 2 } else { 3 }
    }

    /// Declare the exact carrier ABI without depending on the extraction's executable values.
    pub(crate) fn declare(
        self,
        input: PlanType,
        result: &EnumDeclaration,
        span: &SourceSpan,
    ) -> Result<ExternalFunction, String> {
        let [success, failure] = result.variants.as_slice() else {
            return Err("unsupported Body IR checked-newtype extraction carrier".into());
        };
        let ([target], [error]) = (success.fields.as_slice(), failure.fields.as_slice()) else {
            return Err("unsupported Body IR checked-newtype extraction payload".into());
        };
        let mut parameters = vec![PlanType::String; self.arity()];
        parameters[0] = input;
        Ok(ExternalFunction {
            path: self.path().into(),
            type_arguments: vec![target.clone(), error.clone()],
            parameters,
            return_type: target.clone(),
            span: span.clone(),
        })
    }
}

/// Validate the retained Result and dispatch the chosen fail-fast or sole-field extraction contract.
pub fn lower_newtype_hook_result(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    extract: NewtypeExtract,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != extract.arity() {
        return Err("invalid Body IR NewtypeHookExtract arity".into());
    }
    let Some(place) = destination else {
        return Err("unsupported Body IR checked-newtype extraction without a destination".into());
    };
    let output = scalar_place(builder, place, span)?;
    let target = place_type(&builder.locals, &output);
    let input = argument_type(builder, arguments, 0, span)?;
    let (_, declaration) = result_layout(builder, &input)?;
    let signature = extract.declare(input, &declaration, span)?;
    if signature.return_type != target {
        return Err("unsupported Body IR checked-newtype extraction payload".into());
    }
    for label in 1..arguments.len() {
        if argument_type(builder, arguments, label, span)? != PlanType::String {
            return Err("unsupported Body IR checked-newtype extraction labels".into());
        }
    }
    let operands = fixed_arguments(builder, arguments, span)?;
    emit_instantiated_external(builder, signature, operands, output)
}
