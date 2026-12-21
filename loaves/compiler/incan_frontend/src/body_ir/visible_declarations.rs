//! The declarations that one module's bodies select: those of its context, and its own.

use std::collections::HashSet;

use super::collect::{PublishedNewtypeReturn, declared_newtype_return_owner};
use super::declaration_index::ContextIndex;
use super::published_methods::BorrowedMethod;
use super::{CanonicalSymbolId, IncanType, bir};
use crate::typechecker::TypeCheckInfo;
use incan_semantics_core::{RuntimeBuiltinType, SemanticSourceTargetKind, SymbolNamespace};

/// One module's view of the declarations it can name.
#[derive(Default)]
pub(super) struct VisibleDeclarations<'a> {
    context: ContextIndex<'a>,
    /// The module's own layouts, before defaults are attached to them, and its own constants.
    own: ContextIndex<'a>,
    /// The newtype constructor hooks that this module's coercions call.
    hooks: HashSet<&'a CanonicalSymbolId>,
}

impl<'a> VisibleDeclarations<'a> {
    /// Join a module's own declarations with its context.
    pub(super) fn new(context: ContextIndex<'a>, own: ContextIndex<'a>, info: &'a TypeCheckInfo) -> Self {
        let hooks = info
            .expressions
            .validated_newtype_coercions
            .values()
            .flat_map(|coercion| &coercion.steps)
            .filter_map(|step| step.ctor_identity.as_ref())
            .collect();
        Self { context, own, hooks }
    }

    /// The layout of a nominal type.
    pub(super) fn nominal(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        self.context.nominal(identity).or_else(|| self.own.nominal(identity))
    }

    /// The layout of a nominal type that another module declares.
    pub(super) fn published_nominal(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        self.context.nominal(identity)
    }

    /// The layout of an enum.
    pub(super) fn enumeration(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::EnumDeclaration> {
        self.context
            .enumeration(identity)
            .or_else(|| self.own.enumeration(identity))
    }

    /// The layout of an enum whose variants have no fields.
    pub(super) fn fieldless_enum(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::FieldlessEnumDeclaration> {
        self.context
            .fieldless_enum(identity)
            .or_else(|| self.own.fieldless_enum(identity))
    }

    /// The layout of an enum whose variants have a scalar value.
    pub(super) fn value_enum(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::ValueEnumDeclaration> {
        self.context
            .value_enum(identity)
            .or_else(|| self.own.value_enum(identity))
    }

    /// The nominal types that have a field.
    pub(super) fn field_owners(&self, field: &CanonicalSymbolId) -> impl Iterator<Item = &'a bir::NominalDeclaration> {
        self.context.field_owners(field).chain(self.own.field_owners(field))
    }

    /// The enum that has a variant.
    pub(super) fn variant_owner(&self, variant: &CanonicalSymbolId) -> Option<&'a bir::EnumDeclaration> {
        self.context
            .variant_owner(variant)
            .or_else(|| self.own.variant_owner(variant))
    }

    /// The enum without payloads that has a variant.
    pub(super) fn fieldless_variant_owner(
        &self,
        variant: &CanonicalSymbolId,
    ) -> Option<&'a bir::FieldlessEnumDeclaration> {
        self.context
            .fieldless_variant_owner(variant)
            .or_else(|| self.own.fieldless_variant_owner(variant))
    }

    /// A nominal type that the runtime provides under a declared name.
    pub(super) fn native_nominal(&self, name: &str) -> Option<&'a bir::NominalDeclaration> {
        self.context
            .native_nominals(name)
            .chain(self.own.native_nominals(name))
            .next()
    }

    /// The value of a constant.
    pub(super) fn constant(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::Constant> {
        self.own.constant(identity).or_else(|| self.context.constant(identity))
    }

    /// The parameters of a callable that another module declares, from its last frame.
    pub(super) fn published_parameters(&self, callable: &CanonicalSymbolId) -> Option<&'a [bir::CallableParam]> {
        let frame = self.context.frames(callable).next_back()?;
        Some(&frame.params)
    }

    /// The result of a function or selected newtype hook that another module declares, when it is closed.
    pub(super) fn published_return(&self, callable: &CanonicalSymbolId) -> Option<&'a IncanType> {
        if callable.kind != SemanticSourceTargetKind::Function && !self.hooks.contains(callable) {
            return None;
        }
        self.context.frames(callable).rev().find_map(|frame| {
            let open = !frame.type_parameters.is_empty()
                || matches!(
                    frame.return_type,
                    IncanType::Unknown | IncanType::Infer | IncanType::SelfType | IncanType::TypeVar(_)
                );
            (!open).then_some(&frame.return_type)
        })
    }

    /// The storage type of another module's static. An absent one leaves inference in charge; copies that disagree
    /// deny the imported place.
    pub(super) fn storage(&self, identity: &CanonicalSymbolId) -> Option<Option<&'a IncanType>> {
        self.context.storage(identity)
    }

    /// The newtype that another module's method returns: `None` when it returns none, `Some(None)` when its frames or
    /// the newtype's copies disagree.
    pub(super) fn newtype_return(&self, method: &CanonicalSymbolId) -> Option<Option<PublishedNewtypeReturn<'a>>> {
        if method.kind != SemanticSourceTargetKind::Method || method.namespace != SymbolNamespace::Member {
            return None;
        }
        let mut seen_owner = false;
        let mut selected = None;
        let mut denied = false;
        for frame in self.context.frames(method) {
            let returned = declared_newtype_return_owner(frame).and_then(|owner| {
                seen_owner = true;
                Some(PublishedNewtypeReturn {
                    ty: &frame.return_type,
                    declaration: self.context.newtype_layout(owner)?,
                })
            });
            match returned {
                Some(returned) if selected.as_ref().is_none_or(|prior| prior == &returned) => selected = Some(returned),
                _ => denied = true,
            }
        }
        seen_owner.then(|| if denied { None } else { selected })
    }

    /// The immutable methods of another module's type that take only their receiver.
    pub(super) fn receiver_methods(&self, owner: &CanonicalSymbolId) -> impl Iterator<Item = BorrowedMethod<'a>> {
        self.context.receiver_methods(owner)
    }

    /// Whether a module of the context declares a type with the name of the runtime type `name`.
    pub(super) fn runtime_name_conflicts(&self, name: &str) -> bool {
        name == RuntimeBuiltinType::ValidationError.binding_name() && self.context.conflicts_with_runtime_name()
    }
}
