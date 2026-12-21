//! Checked model slots shared by stored declaration selection and demand lowering.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::SharedShape;
use incan_semantics_core::body_ir::{Body, CallableParamDefault, EnumDeclaration, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::plan_indices::{plan_index, table_position};
use crate::stored_operation::{invalid_value, malformed_value};
use crate::stored_types::stored_variant_payload;

/// A checked callback slot and the concrete types selected by the operation.
pub(super) struct StoredCallback<'a> {
    pub(super) member: &'static str,
    pub(super) arguments: &'a [IncanType],
}

impl<'a> StoredCallback<'a> {
    /// Select a nongeneric protocol slot.
    pub(super) const fn plain(member: &'static str) -> Self {
        Self { member, arguments: &[] }
    }

    /// Select the protocol slot instantiated with one stored value's exact declared type.
    pub(super) fn typed(member: &'static str, declared: &'a IncanType) -> Self {
        Self {
            member,
            arguments: std::slice::from_ref(declared),
        }
    }
}

/// Begin and end the same checked model for either direction of the codec.
pub(super) struct StoredModel<'a> {
    pub(super) begin: StoredCallback<'a>,
    pub(super) end: StoredCallback<'a>,
    shape: SharedShape,
    declaration: &'a NominalDeclaration,
}

impl<'a> StoredModel<'a> {
    /// Bind the admission shape to the concrete native layout used for field projection and construction.
    pub(super) fn new(shape: SharedShape, declaration: &'a NominalDeclaration) -> Self {
        Self {
            begin: StoredCallback::plain(slots::BEGIN_MODEL),
            end: StoredCallback::plain(slots::END_MODEL),
            shape,
            declaration,
        }
    }

    /// Lend the checked physical declaration together with each field's index in the immutable metadata table.
    pub(super) fn fields(&self) -> impl Iterator<Item = Result<StoredField<'a>, String>> + '_ {
        self.shape.root.fields.iter().enumerate().map(|(index, metadata)| {
            let position = table_position(metadata.position);
            let declared = self
                .declaration
                .field_types
                .get(position)
                .ok_or("stored model field is outside the checked layout")?;
            Ok(StoredField::new(declared, metadata.position, plan_index(index)))
        })
    }

    /// Reuse the model's existing final-state validator and the source callback for a rejected state.
    pub(super) fn validation(&self) -> Option<(&CanonicalSymbolId, StoredCallback<'_>)> {
        self.declaration
            .validated_constructor
            .as_ref()
            .map(|contract| (&contract.validator, invalid_value()))
    }

    /// Identify the final callbacks emitted by reconstruction when field errors were collected.
    pub(super) fn completion(&self) -> RestoreCompletion<'_> {
        RestoreCompletion::new()
    }
}

/// One physical field and its typed codec slot. Metadata order is independent of native field order.
pub(super) struct StoredField<'a> {
    pub(super) declared: &'a IncanType,
    pub(super) position: i64,
    pub(super) metadata_index: i64,
    pub(super) callback: StoredCallback<'a>,
}

impl<'a> StoredField<'a> {
    /// Select the exact callback specialization from a model field or enum payload.
    pub(super) fn new(declared: &'a IncanType, position: i64, metadata_index: i64) -> Self {
        Self {
            declared,
            position,
            metadata_index,
            callback: StoredCallback::typed(slots::FIELD, declared),
        }
    }

    /// Choose the absent-value branches from the same field type and checked default owner in both phases.
    pub(super) fn restoration(&self, owner: Option<&'a NominalDeclaration>) -> RestoreField<'a> {
        let optional = self.declared.collection_arguments(CollectionTypeId::Option).is_some();
        let position = table_position(self.position);
        let fallback = owner
            .filter(|_| !optional)
            .and_then(|owner| owner.field_default_body.as_deref())
            .filter(|frame| {
                matches!(
                    frame.params.get(position).map(|param| &param.default),
                    Some(CallableParamDefault::Source(_))
                )
            })
            .map(|frame| RestoreDefault {
                callback: StoredCallback::plain(slots::TAKES_DEFAULT),
                frame,
                position,
            });
        RestoreField {
            collect: StoredCallback::plain(slots::COLLECTS),
            missing: (!optional).then(|| StoredCallback::plain(slots::MISSING)),
            fallback,
        }
    }
}

/// A missing required field may evaluate its checked default after the source approves.
pub(super) struct RestoreDefault<'a> {
    pub(super) callback: StoredCallback<'a>,
    pub(super) frame: &'a Body,
    pub(super) position: usize,
}

/// The native choices needed after reading a field, including every possible error branch.
pub(super) struct RestoreField<'a> {
    pub(super) collect: StoredCallback<'a>,
    pub(super) missing: Option<StoredCallback<'a>>,
    pub(super) fallback: Option<RestoreDefault<'a>>,
}

/// The source may report its collected errors, or it receives a structural failure.
pub(super) struct RestoreCompletion<'a> {
    pub(super) collected: StoredCallback<'a>,
    pub(super) malformed: StoredCallback<'a>,
}

impl RestoreCompletion<'_> {
    /// Select the same completion protocol for a model and an enum.
    pub(super) fn new() -> Self {
        Self {
            collected: StoredCallback::plain(slots::COLLECTED),
            malformed: malformed_value(),
        }
    }
}

/// Checked enum alternatives use the same immutable identities and physical layout in both directions.
pub(super) struct StoredEnumeration<'a> {
    pub(super) begin: StoredCallback<'a>,
    pub(super) end: StoredCallback<'a>,
    shape: SharedShape,
    declaration: &'a IncanType,
    enums: &'a [EnumDeclaration],
    owner: i64,
}

impl<'a> StoredEnumeration<'a> {
    /// Bind the native enum layout and metadata to one selected stored operation.
    pub(super) fn new(
        shape: SharedShape,
        declaration: &'a IncanType,
        enums: &'a [EnumDeclaration],
        owner: i64,
    ) -> Self {
        Self {
            begin: StoredCallback::plain(slots::BEGIN_VARIANT),
            end: StoredCallback::plain(slots::END_VARIANT),
            shape,
            declaration,
            enums,
            owner,
        }
    }

    /// Traverse alternatives in metadata order, carrying the exact native slot and typed payloads.
    pub(super) fn variants(&self) -> impl Iterator<Item = Result<StoredVariant, String>> + '_ {
        self.shape.root.variants.iter().enumerate().map(|(index, variant)| {
            let (position, payloads) = stored_variant_payload(self.declaration, self.enums, self.owner, &variant.name)?;
            Ok(StoredVariant {
                metadata_index: plan_index(index),
                position,
                payloads,
            })
        })
    }
}

/// One enum alternative and the checked types of its persistent payload slots.
pub(super) struct StoredVariant {
    pub(super) metadata_index: i64,
    pub(super) position: i64,
    payloads: Vec<IncanType>,
}

impl StoredVariant {
    /// Lend the same field callback selector as a model uses for its persistent fields.
    pub(super) fn fields(&self) -> impl Iterator<Item = StoredField<'_>> {
        self.payloads.iter().enumerate().map(|(index, ty)| {
            let position = plan_index(index);
            StoredField::new(ty, position, position)
        })
    }
}
