//! Conversion helpers between manifest-level [`super::TypeRef`] values and frontend semantic types.

use incan_lang::lang::conventions;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::numerics::{self, NumericTypeId};
use incan_lang::lang::types::stringlike::{self, StringLikeId};

use super::{ParamKindExport, TypeRef};
use crate::ast::ParamKind;
use crate::symbols::{CallableParam, ResolvedType, split_module_qualified_nominal_name};

/// Convert a frontend semantic [`ResolvedType`] into the stable manifest-level [`TypeRef`] surface.
///
/// This keeps manifest type encoding in one place so producers write a deterministic type spelling regardless of where
/// the export originated.
pub fn type_ref_from_resolved(ty: &ResolvedType) -> TypeRef {
    match ty {
        // Rust's never type is compiler-internal until Incan exposes a source-level bottom type.
        ResolvedType::Never => TypeRef::Unknown,
        ResolvedType::Int => named_type_ref("int"),
        ResolvedType::Float => named_type_ref("float"),
        ResolvedType::Numeric(id) => named_type_ref(numerics::as_str(*id)),
        ResolvedType::Bool => named_type_ref(numerics::as_str(NumericTypeId::Bool)),
        ResolvedType::Str => named_type_ref(stringlike::as_str(StringLikeId::Str)),
        ResolvedType::Bytes => named_type_ref(stringlike::as_str(StringLikeId::Bytes)),
        // Keep existing surface spellings used by ResolvedType display for frozen string-like types.
        ResolvedType::FrozenStr => named_type_ref(ResolvedType::FrozenStr.to_string()),
        ResolvedType::FrozenBytes => named_type_ref(ResolvedType::FrozenBytes.to_string()),
        ResolvedType::FrozenList(inner) => TypeRef::Applied {
            origin: None,
            name: collections::as_str(CollectionTypeId::FrozenList).to_string(),
            args: vec![type_ref_from_resolved(inner)],
        },
        ResolvedType::FrozenDict(key, value) => TypeRef::Applied {
            origin: None,
            name: collections::as_str(CollectionTypeId::FrozenDict).to_string(),
            args: vec![type_ref_from_resolved(key), type_ref_from_resolved(value)],
        },
        ResolvedType::FrozenSet(inner) => TypeRef::Applied {
            origin: None,
            name: collections::as_str(CollectionTypeId::FrozenSet).to_string(),
            args: vec![type_ref_from_resolved(inner)],
        },
        ResolvedType::Unit => named_type_ref(conventions::UNIT_TYPE_NAME),
        // A module-qualified union member publishes under its declaration name, the name the publication binds to its
        // checked declaration (#1796).
        ResolvedType::Named(name) => named_type_ref(published_nominal_name(name)),
        ResolvedType::Trait(identity) => TypeRef::Trait {
            identity: (**identity).clone(),
        },
        ResolvedType::Generic(name, args) => TypeRef::Applied {
            origin: None,
            name: published_nominal_name(name),
            args: args.iter().map(type_ref_from_resolved).collect(),
        },
        ResolvedType::Function(params, return_type) => TypeRef::Function {
            params: params.iter().map(signature_parameter_ref).collect(),
            return_type: Box::new(type_ref_from_resolved(return_type)),
        },
        ResolvedType::TypeToken(inner) => TypeRef::TypeToken {
            inner: Box::new(type_ref_from_resolved(inner)),
        },
        ResolvedType::Tuple(elements) => TypeRef::Tuple {
            elements: elements.iter().map(type_ref_from_resolved).collect(),
        },
        ResolvedType::TypeVar(name) => TypeRef::TypeParam { name: name.clone() },
        ResolvedType::SelfType => TypeRef::SelfType,
        ResolvedType::Ref(inner) => TypeRef::Ref {
            inner: Box::new(type_ref_from_resolved(inner)),
        },
        // RFC 164: an exclusive borrow is published as a borrow of a `mut`-marked type, which a reader decodes back to
        // the exclusive borrow; a reader that does not know the marker still sees a borrow of the type.
        ResolvedType::RefMut(inner) => TypeRef::Ref {
            inner: Box::new(TypeRef::MutParam {
                inner: Box::new(type_ref_from_resolved(inner)),
            }),
        },
        ResolvedType::RustPath(path) => TypeRef::RustPath { path: path.clone() },
        ResolvedType::CallSiteInfer => TypeRef::Unknown,
        ResolvedType::Unknown => TypeRef::Unknown,
    }
}

/// Publish the caller-facing arity, roles, and omission permission alongside the checked parameter type.
fn signature_parameter_ref(parameter: &CallableParam) -> TypeRef {
    let ty = type_ref_from_resolved(&parameter.ty);
    if parameter.name.is_some() || parameter.kind != ParamKind::Normal || parameter.has_default {
        return TypeRef::SignatureParam {
            name: parameter.name.clone(),
            kind: ParamKindExport::from(parameter.kind),
            has_default: parameter.has_default,
            is_mut: parameter.is_mut,
            inner: Box::new(ty),
        };
    }
    if parameter.is_mut {
        TypeRef::MutParam { inner: Box::new(ty) }
    } else {
        ty
    }
}

/// Recover the exact caller-facing shape, accepting the positional slot emitted by older manifests.
fn resolved_signature_parameter(ty: &TypeRef) -> CallableParam {
    match ty {
        TypeRef::SignatureParam {
            name,
            kind,
            has_default,
            is_mut,
            inner,
        } => {
            let mut parameter =
                CallableParam::positional(resolved_type_from_manifest_type_ref(inner)).with_mut(*is_mut);
            parameter.name = name.clone();
            parameter.kind = (*kind).into();
            parameter.has_default = *has_default;
            parameter
        }
        TypeRef::MutParam { inner } => {
            CallableParam::positional(resolved_type_from_manifest_type_ref(inner)).with_mut(true)
        }
        other => CallableParam::positional(resolved_type_from_manifest_type_ref(other)),
    }
}

/// Return the name a nominal type publishes under: its declaration name when the checker spelled it by its module.
fn published_nominal_name(name: &str) -> String {
    split_module_qualified_nominal_name(name)
        .map_or(name, |(_, declaration_name)| declaration_name)
        .to_string()
}

/// Convert a manifest-level [`TypeRef`] into frontend semantic [`ResolvedType`].
///
/// This keeps manifest type decoding in one place so both compiler consumers (typechecker, LSP, etc.) follow the same
/// mapping contract.
pub fn resolved_type_from_manifest_type_ref(ty: &TypeRef) -> ResolvedType {
    match ty {
        TypeRef::Ownership { mode, inner } => ResolvedType::Generic(
            mode.as_str().to_owned(),
            vec![resolved_type_from_manifest_type_ref(inner)],
        ),
        TypeRef::Named { name, origin } => origin.as_ref().map_or_else(
            || ResolvedType::builtin_simple(name).unwrap_or_else(|| ResolvedType::Named(name.clone())),
            |origin| ResolvedType::Named(origin.binding_key()),
        ),
        TypeRef::Applied { name, args, origin } => {
            let resolved_args: Vec<ResolvedType> = args.iter().map(resolved_type_from_manifest_type_ref).collect();
            if let Some(origin) = origin {
                return ResolvedType::Generic(origin.binding_key(), resolved_args);
            }
            match collections::from_str(name.as_str()) {
                Some(id) => ResolvedType::builtin_generic(id, resolved_args),
                None => ResolvedType::Generic(name.clone(), resolved_args),
            }
        }
        TypeRef::Function { params, return_type } => ResolvedType::Function(
            params.iter().map(resolved_signature_parameter).collect(),
            Box::new(resolved_type_from_manifest_type_ref(return_type)),
        ),
        TypeRef::TypeToken { inner } => ResolvedType::TypeToken(Box::new(resolved_type_from_manifest_type_ref(inner))),
        TypeRef::Trait { identity } => ResolvedType::Trait(identity.clone().into()),
        TypeRef::Tuple { elements } => {
            ResolvedType::Tuple(elements.iter().map(resolved_type_from_manifest_type_ref).collect())
        }
        TypeRef::TypeParam { name } => ResolvedType::TypeVar(name.clone()),
        TypeRef::SelfType => ResolvedType::SelfType,
        TypeRef::Ref { inner } => match inner.as_ref() {
            TypeRef::MutParam { inner } => ResolvedType::RefMut(Box::new(resolved_type_from_manifest_type_ref(inner))),
            inner => ResolvedType::Ref(Box::new(resolved_type_from_manifest_type_ref(inner))),
        },
        // The marker belongs to a function type's parameter, decoded above; anywhere else it names its type.
        TypeRef::MutParam { inner } | TypeRef::SignatureParam { inner, .. } => {
            resolved_type_from_manifest_type_ref(inner)
        }
        TypeRef::RustPath { path } => ResolvedType::RustPath(path.clone()),
        TypeRef::Unknown => ResolvedType::Unknown,
        TypeRef::NativeUnion(native) => ResolvedType::Generic(
            incan_lang::lang::types::UNION_TYPE_NAME.to_string(),
            native
                .members
                .iter()
                .map(resolved_type_from_manifest_type_ref)
                .collect(),
        ),
    }
}

/// Construct a legacy/local named type without claiming a foreign artifact origin.
fn named_type_ref(name: impl Into<String>) -> TypeRef {
    TypeRef::Named {
        origin: None,
        name: name.into(),
    }
}
