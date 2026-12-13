//! Native views of stored collections, selected from the checked collection and its exact element layout.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{ExternalFunction, ListLeaf, PlanType, SourceSpan};
use incan_semantics_core::{IncanType, generic};

use crate::collections::{collection_arguments, collection_declaration, collection_reference};
use crate::layout_types::shared_receiver_type;
use crate::stored_sequence::StoredSequenceKind;

/// A borrowed slice of the exact baked element or key/value representation.
pub(super) struct FrozenStoredWalk<'a> {
    pub(super) kind: StoredSequenceKind,
    pub(super) arguments: &'a [IncanType],
    pub(super) element: PlanType,
    pub(super) view: ExternalFunction,
}

impl<'a> FrozenStoredWalk<'a> {
    /// Select the read-only frozen slice ABI that both records and lowering admit.
    pub(super) fn select(ty: &'a IncanType, native: &PlanType, span: &SourceSpan) -> Result<Self, String> {
        let IncanType::Generic { base, args } = ty else {
            return Err("stored frozen collection has no checked type arguments".into());
        };
        let PlanType::FrozenCollection(_, elements) = native else {
            return Err("stored frozen collection lost its native layout".into());
        };
        let id = collections::from_str(base).ok_or("stored frozen collection has no checked kind")?;
        let kind = StoredSequenceKind::collection(id)?;
        let (path, element) = match (id, args.as_slice(), elements.as_slice()) {
            (CollectionTypeId::FrozenList, [_], [element]) => {
                ("incan_std_primitives::frozen::FrozenList::as_slice", element.clone())
            }
            (CollectionTypeId::FrozenSet, [_], [element]) => {
                ("incan_std_primitives::frozen::FrozenSet::as_slice", element.clone())
            }
            (CollectionTypeId::FrozenDict, [key, value], [key_type, value_type]) => (
                "incan_std_primitives::frozen::FrozenDict::as_slice",
                PlanType::Tuple(vec![
                    crate::tuples::tuple_element(key_type, key)?,
                    crate::tuples::tuple_element(value_type, value)?,
                ]),
            ),
            _ => return Err("stored frozen collection has invalid kind or arity".into()),
        };
        let view = ExternalFunction {
            path: path.into(),
            type_arguments: elements.clone(),
            parameters: vec![shared_receiver_type(native.clone())?],
            return_type: PlanType::SliceRef(vec![element.clone()]),
            span: span.clone(),
        };
        Ok(Self {
            kind,
            arguments: args,
            element,
            view,
        })
    }
}

/// Native call signatures for a borrowed hashed iterator and its sole collection size observation.
pub(super) struct StoredHashWalk {
    pub(super) length: ExternalFunction,
    pub(super) start: ExternalFunction,
    pub(super) next: ExternalFunction,
}

impl StoredHashWalk {
    /// Choose the same checked borrowed item for the iterator input and its Option result.
    pub(super) fn item(kind: StoredSequenceKind, arguments: &[IncanType]) -> Result<(IncanType, IncanType), String> {
        let mut elements = arguments.iter().map(|ty| IncanType::Ref(Box::new(ty.clone())));
        let item = if kind == StoredSequenceKind::Dict {
            IncanType::Tuple(elements.collect())
        } else {
            elements.next().ok_or("stored set iterator lacks its element")?
        };
        let option = generic(collections::as_str(CollectionTypeId::Option).into(), vec![item.clone()]);
        Ok((item, option))
    }

    /// Build the length, iterator and poll declarations from the exact layout, preserving their generic ABI.
    pub(super) fn select(native: &PlanType, option: PlanType, span: &SourceSpan) -> Result<Self, String> {
        let reference = collection_reference(native, false);
        let iterator = PlanType::HashedIterator(collection_arguments(native));
        let length = collection_declaration(native, "length", vec![reference.clone()], PlanType::Int, span)?;
        let start = ExternalFunction {
            path: "core::iter::IntoIterator::into_iter".into(),
            type_arguments: vec![reference.clone()],
            parameters: vec![reference],
            return_type: iterator.clone(),
            span: span.clone(),
        };
        let next = ExternalFunction {
            path: "core::iter::Iterator::next".into(),
            type_arguments: vec![iterator.clone()],
            parameters: vec![PlanType::ScalarMutRef(vec![iterator])],
            span: span.clone(),
            return_type: option,
        };
        Ok(Self { length, start, next })
    }
}

/// Declare the same typed empty vector that reconstruction initializes before taking its first element.
pub(super) fn restore_list_start(leaf: &ListLeaf, depth: i64, span: &SourceSpan) -> ExternalFunction {
    let element = crate::lists::list_element(leaf, depth);
    let list = PlanType::List(leaf.clone(), depth);
    crate::builtins::list_declaration("empty_list", element, Vec::new(), list, span)
}

/// Walk only the generated receiver types that need a native Option carrier for their hash iterator.
pub(super) fn retain_walk_carriers(
    ty: &IncanType,
    retain: &mut impl FnMut(&IncanType) -> Result<(), String>,
) -> Result<(), String> {
    match ty {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => retain_walk_carriers(inner, retain),
        IncanType::Generic { args, .. } if ty.is_union() => {
            for member in args {
                retain_walk_carriers(member, retain)?;
            }
            Ok(())
        }
        IncanType::Generic { base, args } => {
            if let Some(id @ (CollectionTypeId::Set | CollectionTypeId::Dict)) = collections::from_str(base) {
                let kind = StoredSequenceKind::collection(id)?;
                let (_, option) = StoredHashWalk::item(kind, args)?;
                retain(&option)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
