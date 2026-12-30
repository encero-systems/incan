//! Select the eager indexed-tuple ABI without materializing an intermediate source snapshot.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{ExternalFunction, ListLeaf, Operand, PlanType, SourceSpan, TupleElement};
use incan_semantics_core::body_ir::{ArgumentElement, Place as SourcePlace};

use crate::collections::{borrow_collection, collection_arguments, collection_owned, collection_reference};
use crate::frame::{Builder, drop_owned, place_type};
use crate::list_methods::{
    argument_place, argument_value, borrowed_list_argument, call_destination, shared_receiver_place,
};
use crate::sequence_builtins::{argument_type, text_argument};
use crate::slice_inputs::{require_viewed_list_shape, shared_list_view, slice_argument};
use crate::tuple_iterators::enumerated_element;

/// The runtime entry of a list or slice enumeration.
const ENUMERATE_SLICE: &str = "enumerate_slice";
/// The runtime entry of a set enumeration.
const ENUMERATE_SET: &str = "enumerate_set";
/// The runtime entry of a dictionary's key enumeration.
const ENUMERATE_DICT: &str = "enumerate_dict";
/// The runtime entry of a baked list enumeration.
const ENUMERATE_FROZEN_LIST: &str = "enumerate_frozen_list";
/// The runtime entry of a baked set enumeration.
const ENUMERATE_FROZEN_SET: &str = "enumerate_frozen_set";
/// The runtime entry of a baked dictionary's key enumeration.
const ENUMERATE_FROZEN_DICT: &str = "enumerate_frozen_dict";

/// The runtime entries that copy each item out of a borrowed source. Each requires `Clone` of its first type argument,
/// the stored item or key, and of nothing else: a dictionary's values stay in place.
pub(crate) const COPIED_ITEM_ENTRIES: [&str; 6] = [
    ENUMERATE_SLICE,
    ENUMERATE_SET,
    ENUMERATE_DICT,
    ENUMERATE_FROZEN_LIST,
    ENUMERATE_FROZEN_SET,
    ENUMERATE_FROZEN_DICT,
];

/// The source owner or view retained for one eager enumeration.
pub(crate) enum Enumeration {
    Text,
    Bytes,
    List(ListLeaf, i64),
    Hashed(PlanType),
    Frozen(PlanType),
    Generator(ListLeaf, i64),
}

impl Enumeration {
    /// Keep byte strings' integer items distinct from a list whose checked item really is u8.
    pub(crate) fn for_source(source: &PlanType, wanted: Option<&PlanType>) -> Result<Self, String> {
        let u8_items = matches!(wanted, Some(PlanType::List(ListLeaf::Tuple(fields), 1))
            if fields.as_slice() == [TupleElement::Int, TupleElement::Numeric(incan_mir_plan_native::SizedNumeric::U8)]);
        Ok(match source {
            PlanType::String | PlanType::StringRef | PlanType::StringMutRef => Self::Text,
            PlanType::FrozenStr | PlanType::FrozenBytes | PlanType::FrozenCollection(..) => {
                Self::Frozen(source.clone())
            }
            PlanType::FrozenCollectionRef(name, fields) => {
                Self::Frozen(PlanType::FrozenCollection(name.clone(), fields.clone()))
            }
            PlanType::ScalarRef(fields) | PlanType::ScalarMutRef(fields) if fields.len() == 1 => {
                return Self::for_source(&fields[0], wanted);
            }
            PlanType::List(ListLeaf::U8, 1)
            | PlanType::ListRef(ListLeaf::U8, 1)
            | PlanType::ListMutRef(ListLeaf::U8, 1)
                if !u8_items =>
            {
                Self::Bytes
            }
            PlanType::Set(..)
            | PlanType::SetRef(..)
            | PlanType::SetMutRef(..)
            | PlanType::Dict(..)
            | PlanType::DictRef(..)
            | PlanType::DictMutRef(..) => Self::Hashed(collection_owned(source)),
            PlanType::Generator(leaf, depth) | PlanType::GeneratorMutRef(leaf, depth) => {
                Self::Generator(leaf.clone(), *depth)
            }
            _ => {
                let (leaf, depth) = require_viewed_list_shape(source, "unsupported Body IR enumerate source protocol")?;
                Self::List(leaf, depth)
            }
        })
    }

    /// Declare the exact source view and item layout, sharing the existing per-item frozen read conversion.
    pub(crate) fn declare(&self, span: &SourceSpan) -> Result<ExternalFunction, String> {
        let (name, types, parameters, element) = match self {
            Self::Text => (
                "enumerate_text",
                Vec::new(),
                vec![PlanType::StringRef],
                PlanType::String,
            ),
            Self::Bytes => (
                "enumerate_bytes",
                Vec::new(),
                vec![PlanType::ListRef(ListLeaf::U8, 1)],
                PlanType::Int,
            ),
            Self::List(leaf, depth) => {
                let element = crate::lists::list_element(leaf, *depth);
                (
                    ENUMERATE_SLICE,
                    vec![element.clone()],
                    vec![PlanType::SliceRef(vec![element.clone()])],
                    element,
                )
            }
            Self::Hashed(source) => {
                let types = collection_arguments(source);
                let element = types.first().cloned().ok_or("invalid enumeration collection layout")?;
                let name = if matches!(source, PlanType::Dict(..)) {
                    ENUMERATE_DICT
                } else {
                    ENUMERATE_SET
                };
                (name, types, vec![collection_reference(source, false)], element)
            }
            Self::Generator(leaf, depth) => {
                let element = crate::generators::generator_element(leaf, *depth);
                (
                    "enumerate_generator_values",
                    vec![element.clone()],
                    vec![PlanType::GeneratorMutRef(leaf.clone(), *depth)],
                    element,
                )
            }
            Self::Frozen(PlanType::FrozenStr) => (
                "enumerate_frozen_text",
                Vec::new(),
                vec![PlanType::FrozenStr],
                PlanType::String,
            ),
            Self::Frozen(PlanType::FrozenBytes) => (
                "enumerate_frozen_bytes",
                Vec::new(),
                vec![PlanType::FrozenBytes],
                PlanType::Int,
            ),
            Self::Frozen(source @ PlanType::FrozenCollection(name, fields)) => {
                let name = match (collections::from_str(name), fields.len()) {
                    (Some(CollectionTypeId::FrozenList), 1) => ENUMERATE_FROZEN_LIST,
                    (Some(CollectionTypeId::FrozenSet), 1) => ENUMERATE_FROZEN_SET,
                    (Some(CollectionTypeId::FrozenDict), 2) => ENUMERATE_FROZEN_DICT,
                    _ => return Err("invalid enumeration frozen collection layout".into()),
                };
                let element = crate::frozen_plan::frozen_read_type(&fields[0]);
                let reader = PlanType::FunctionPointer(vec![fields[0].clone(), element.clone()]);
                let mut types = fields.clone();
                types.extend([element.clone(), reader.clone()]);
                (name, types, vec![source.clone(), reader], element)
            }
            Self::Frozen(_) => return Err("invalid enumeration frozen scalar layout".into()),
        };
        let item = enumerated_element(&element)?;
        Ok(ExternalFunction {
            loan_contract: Default::default(),
            path: format!("incan_native_runtime::{name}"),
            type_arguments: types,
            parameters,
            return_type: PlanType::List(ListLeaf::Tuple(vec![TupleElement::Int, item]), 1),
            span: span.clone(),
        })
    }

    /// Borrow collection payloads and cursors in place; frozen values copy only their static handle.
    fn operands(
        &self,
        builder: &mut Builder,
        arguments: &[ArgumentElement],
        declaration: &ExternalFunction,
        span: &SourceSpan,
    ) -> Result<Vec<Operand>, String> {
        let value = match self {
            Self::Text => text_argument(builder, arguments, 0, span)?,
            Self::Bytes => borrowed_list_argument(builder, arguments, 0, false, span)?,
            Self::List(..) => {
                let receiver = match slice_argument(builder, arguments, 0, span)? {
                    Some(slice) => slice,
                    None => shared_receiver_place(builder, arguments, 0, span)?,
                };
                shared_list_view(builder, receiver, span)?.0
            }
            Self::Hashed(_) => {
                let receiver = shared_receiver_place(builder, arguments, 0, span)?;
                borrow_collection(builder, &receiver, false, span)?
            }
            Self::Generator(..) => {
                let receiver = argument_place(builder, arguments, 0, span)?;
                crate::generators::generator_reference(builder, receiver, span)?
            }
            Self::Frozen(source) => {
                let value = argument_value(builder, arguments, 0, span)?;
                let value = if matches!(
                    crate::frame::value_type(builder, &value)?,
                    PlanType::FrozenCollectionRef(..)
                ) {
                    let (incan_mir_plan_native::OperandKind::Copy(place)
                    | incan_mir_plan_native::OperandKind::Move(place)) = &value.kind
                    else {
                        return Err("invalid frozen enumeration reference operand".into());
                    };
                    crate::frame::read_place(
                        crate::list_values::collection_read_storage(builder, place.clone(), span)?,
                        false,
                        span,
                    )
                } else {
                    value
                };
                crate::carrier_operands::element_plan_operand(builder, value, source, span)?
            }
        };
        let mut values = vec![value];
        if let Some(reader) = declaration.parameters.get(1) {
            values.push(crate::generator_frozen_reads::reader(builder, reader, span)?);
        }
        Ok(values)
    }
}

/// Materialize the checked builtin's zero-based pairs directly from the selected source view.
pub(crate) fn lower_enumerate_builtin(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR enumerate arity".into());
    }
    let wanted = destination
        .as_ref()
        .map(|place| crate::checked_values::scalar_place(builder, place, span))
        .transpose()?
        .map(|place| place_type(&builder.locals, &place));
    let source = argument_type(builder, arguments, 0, span)?;
    let selection = Enumeration::for_source(&source, wanted.as_ref())?;
    let declaration = selection.declare(span)?;
    let output = call_destination(builder, destination, declaration.return_type.clone(), span)?;
    if place_type(&builder.locals, &output) != declaration.return_type {
        return Err("unsupported Body IR enumerate checked destination".into());
    }
    drop_owned(builder, output.local, span);
    let values = selection.operands(builder, arguments, &declaration, span)?;
    builder
        .claim_declared(declaration, span)?
        .emit_owning(builder, values, output, span)
}
