//! Project resolved registry types from the same owner contract as the checked structural values.

use std::sync::Arc;

use incan_lang::lang::types::numerics::{self, NumericFamily, NumericTypeId};
use incan_semantics_core::registry_value_types::{RegistryValueField, RegistryValueType, RegistryValueTypes};

use super::{RegistryDefinitionInfo, ResolvedType, TypeChecker, TypeInfo, collection_type_id};
use incan_lang::lang::types::collections::CollectionTypeId;

impl TypeChecker {
    /// Retain the checked registry's two closed value types, including members of dependency-owned models.
    pub(super) fn registry_value_types(&self, definition: &RegistryDefinitionInfo) -> Option<Arc<RegistryValueTypes>> {
        Some(Arc::new(RegistryValueTypes {
            key: self.registry_value_type(&definition.key_type, 0)?,
            descriptor: self.registry_value_type(&definition.descriptor_type, 0)?,
        }))
    }

    /// Lower a resolved type. This reads provider-bound model and field facts, never the projected registry value.
    fn registry_value_type(&self, ty: &ResolvedType, depth: usize) -> Option<RegistryValueType> {
        use RegistryValueType as Shape;
        if depth > 64 {
            return None;
        }
        let nested = |ty: &ResolvedType| self.registry_value_type(ty, depth + 1).map(Box::new);
        Some(match ty {
            ResolvedType::Int => Shape::Integer("i64".into()),
            ResolvedType::Float => Shape::Float("fp64".into()),
            ResolvedType::Numeric(NumericTypeId::ISize) => Shape::PointerInteger(true),
            ResolvedType::Numeric(NumericTypeId::USize) => Shape::PointerInteger(false),
            ResolvedType::Numeric(id) => {
                let info = numerics::info_for(*id);
                match info.family {
                    NumericFamily::SignedInteger => Shape::Integer(format!("i{}", info.bit_width.unwrap_or(64))),
                    NumericFamily::UnsignedInteger => Shape::Integer(format!("u{}", info.bit_width.unwrap_or(64))),
                    NumericFamily::BinaryFloat => Shape::Float(format!("fp{}", info.bit_width?)),
                    NumericFamily::Bool => Shape::Boolean,
                }
            }
            ResolvedType::Bool => Shape::Boolean,
            ResolvedType::Str => Shape::Text,
            ResolvedType::FrozenStr => Shape::FrozenText,
            ResolvedType::Bytes => Shape::Bytes,
            ResolvedType::FrozenBytes => Shape::FrozenBytes,
            ResolvedType::Unit => Shape::Unit,
            ResolvedType::TypeToken(ty) => Shape::TypeToken(self.diagnostic_type(ty)),
            ResolvedType::FrozenList(item) => Shape::List(nested(item)?),
            ResolvedType::FrozenDict(key, value) => Shape::Dict(nested(key)?, nested(value)?),
            ResolvedType::Generic(name, args) => match (collection_type_id(name), args.as_slice()) {
                (Some(CollectionTypeId::Option), [item]) => Shape::Option(nested(item)?),
                (Some(CollectionTypeId::FrozenList), [item]) => Shape::List(nested(item)?),
                (Some(CollectionTypeId::FrozenDict), [key, value]) => Shape::Dict(nested(key)?, nested(value)?),
                _ => return None,
            },
            ResolvedType::Named(name) => self.registry_nominal_value_type(name, depth)?,
            _ => return None,
        })
    }

    /// Preserve the field identities and types of the resolved declaration, after any import alias has been resolved.
    fn registry_nominal_value_type(&self, name: &str, depth: usize) -> Option<RegistryValueType> {
        use RegistryValueType as Shape;
        let qualified = ResolvedType::Named(name.to_owned())
            .for_diagnostic(&self.type_info.declarations.named_type_identities, None)
            .to_string();
        Some(match self.lookup_semantic_type_info(name)? {
            TypeInfo::Model(model) => {
                let fields = model
                    .field_order
                    .iter()
                    .map(|name| {
                        let field = model.fields.get(name)?;
                        Some(RegistryValueField {
                            identity: field.record_identity.clone(),
                            name: name.clone(),
                            ty: self.registry_value_type(&field.ty, depth + 1)?,
                        })
                    })
                    .collect::<Option<_>>()?;
                Shape::Model(qualified, fields)
            }
            TypeInfo::Newtype(newtype) if !newtype.is_rusttype => Shape::Newtype(
                qualified,
                Box::new(self.registry_value_type(&newtype.underlying, depth + 1)?),
            ),
            TypeInfo::Enum(info) if info.variant_fields.values().all(Vec::is_empty) => Shape::Enum(qualified),
            _ => return None,
        })
    }
}
