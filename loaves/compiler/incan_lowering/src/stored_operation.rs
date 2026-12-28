//! Classify the generated operation from the same checked owner before declaration and emission.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};

use crate::plan_indices::table_position;
use crate::program_context::ProgramContext;
use crate::stored_model::StoredCallback;
use crate::stored_types::result_variants;

/// The generated operation selected from a closed logical type and its concrete native carrier.
pub(super) enum StoredOperation {
    Model(i64),
    Newtype(i64),
    Enumeration(i64),
    Union(i64),
    Optional,
    Tuple,
    List,
    Hashed,
    Frozen,
    Scalar,
}

impl StoredOperation {
    /// Identify the stored shape without reading an executable body or testing the runtime value.
    pub(super) fn select(program: &ProgramContext, ty: &IncanType, native: &PlanType) -> Self {
        match native {
            PlanType::Model(owner, _) => {
                if program.nominals[table_position(*owner)].canonical.kind == SemanticSourceTargetKind::Newtype {
                    Self::Newtype(*owner)
                } else {
                    Self::Model(*owner)
                }
            }
            PlanType::Enum(owner, _) if ty.is_union() => Self::Union(*owner),
            PlanType::Enum(owner, _)
                if table_position(*owner) < program.enums.len() || result_variants(ty).is_some() =>
            {
                Self::Enumeration(*owner)
            }
            PlanType::Enum(..) if ty.collection_arguments(CollectionTypeId::Option).is_some() => Self::Optional,
            PlanType::Tuple(_) => Self::Tuple,
            PlanType::List(..) | PlanType::SliceRef(_) if ty.collection_arguments(CollectionTypeId::List).is_some() => {
                Self::List
            }
            PlanType::Set(..) | PlanType::SetRef(..) | PlanType::Dict(..) | PlanType::DictRef(..) => Self::Hashed,
            PlanType::FrozenCollection(..) => Self::Frozen,
            _ => Self::Scalar,
        }
    }
}

/// Select the protocol slot used to identify a checked union alternative.
pub(super) fn union_member() -> StoredCallback<'static> {
    StoredCallback::plain(slots::MEMBER)
}

/// Select the protocol slot that accepts a checked failed validation.
pub(super) fn invalid_value() -> StoredCallback<'static> {
    StoredCallback::plain(slots::INVALID)
}

/// Select the structural failure callback after the source reports an inadmissible shape.
pub(super) fn malformed_value() -> StoredCallback<'static> {
    StoredCallback::plain(slots::MALFORMED)
}

/// Compare the exact baked carrier used for enum identities or union member spellings.
pub(super) fn metadata_comparison(ty: PlanType, span: &SourceSpan) -> ExternalFunction {
    let reference = PlanType::ScalarRef(vec![ty.clone()]);
    ExternalFunction {
        loan_contract: Default::default(),
        path: "core::cmp::PartialEq::eq".into(),
        type_arguments: vec![ty.clone(), ty],
        parameters: vec![reference.clone(), reference],
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}
