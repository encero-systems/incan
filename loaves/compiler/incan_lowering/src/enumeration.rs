//! Select and execute the checked builtin's indexed tuple ABI from the source carrier.

use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, PlanType, SourceSpan, TupleElement};
use incan_semantics_core::body_ir::{ArgumentElement, Place as SourcePlace};

use crate::builtins::{emit_list_declaration, list_declaration};
use crate::frame::{Builder, drop_owned, place_type};
use crate::list_methods::{argument_place, borrowed_list_argument, call_destination, shared_receiver_place};
use crate::list_values::{list_borrow, sequence_read_storage};
use crate::lists::list_element;
use crate::sequence_builtins::{argument_type, text_argument};
use crate::slice_inputs::require_viewed_list_shape;
use crate::tuple_iterators::enumerated_element;

/// The native sequence view selected for a checked enumeration.
pub(crate) enum Enumeration {
    Text,
    Bytes,
    List(ListLeaf, i64),
}

impl Enumeration {
    /// Distinguish borrowed text and bytes from a vector with native element carriers.
    pub(crate) fn for_source(source: &PlanType) -> Result<Self, String> {
        Ok(match source {
            PlanType::String | PlanType::StringRef | PlanType::FrozenStr => Self::Text,
            PlanType::FrozenBytes
            | PlanType::List(ListLeaf::U8, 1)
            | PlanType::ListRef(ListLeaf::U8, 1)
            | PlanType::ListMutRef(ListLeaf::U8, 1) => Self::Bytes,
            _ => {
                let (leaf, depth) =
                    require_viewed_list_shape(source, "unsupported Body IR enumerate non-list or text source")?;
                Self::List(leaf, depth)
            }
        })
    }

    /// Retain the checked element and its fixed index carrier in the output tuple list.
    pub(crate) fn declare(&self, span: &SourceSpan) -> Result<ExternalFunction, String> {
        let element = match self {
            Self::Text => PlanType::String,
            Self::Bytes => PlanType::Int,
            Self::List(leaf, depth) => list_element(leaf, *depth),
        };
        let item = enumerated_element(&element)?;
        let result = PlanType::List(ListLeaf::Tuple(vec![TupleElement::Int, item]), 1);
        let (path, parameter) = match self {
            Self::Text => ("incan_native_runtime::enumerate_text", PlanType::StringRef),
            Self::Bytes => (
                "incan_native_runtime::enumerate_bytes",
                PlanType::ListRef(ListLeaf::U8, 1),
            ),
            Self::List(leaf, depth) => {
                return Ok(list_declaration(
                    "enumerate_list",
                    element,
                    vec![PlanType::ListRef(leaf.clone(), *depth)],
                    result,
                    span,
                ));
            }
        };
        Ok(ExternalFunction {
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: vec![parameter],
            return_type: result,
            span: span.clone(),
        })
    }

    /// Prepare the borrowed sequence for the ABI selected from its checked carrier.
    fn operand(
        &self,
        builder: &mut Builder,
        arguments: &[ArgumentElement],
        source: &PlanType,
        span: &SourceSpan,
    ) -> Result<Operand, String> {
        match self {
            Self::Text => text_argument(builder, arguments, 0, span),
            Self::Bytes if *source == PlanType::FrozenBytes => {
                let source = argument_place(builder, arguments, 0, span)?;
                let snapshot = sequence_read_storage(builder, source, span)?;
                list_borrow(builder, snapshot, false, span)
            }
            Self::Bytes => borrowed_list_argument(builder, arguments, 0, false, span),
            Self::List(..) => {
                let receiver = shared_receiver_place(builder, arguments, 0, span)?;
                list_borrow(builder, receiver, false, span)
            }
        }
    }
}

/// Materialize the checked builtin's zero-based tuple list from the selected sequence input.
pub(crate) fn lower_enumerate_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR enumerate arity".into());
    }
    let source = argument_type(builder, arguments, 0, span)?;
    let selection = Enumeration::for_source(&source)?;
    let declaration = selection.declare(span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    if place_type(&builder.locals, &output) != declaration.return_type {
        return Err("unsupported Body IR enumerate checked destination".into());
    }
    drop_owned(builder, output.local, span);
    let operand = selection.operand(builder, arguments, &source, span)?;
    if matches!(selection, Enumeration::List(..)) {
        emit_list_declaration(builder, declaration, vec![operand], output, span)?;
    } else {
        let local = output.local;
        builder
            .claim_declared(declaration, span)?
            .emit(builder, vec![operand], output, span)?;
        builder.owned.push(local);
    }
    Ok(())
}
