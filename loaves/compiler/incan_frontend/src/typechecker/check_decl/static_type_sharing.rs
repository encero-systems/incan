//! Validate the type stored in a module's shared cell.

use std::collections::{HashMap, HashSet};

use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::{ResolvedType, Span, TypeChecker, TypeInfo, errors};
use crate::symbols::FieldInfo;

impl TypeChecker {
    /// Report a component that cannot meet the shared cell's storage requirement at the written annotation.
    pub(super) fn check_shared_static_type(&mut self, ty: &ResolvedType, span: Span) {
        let mut storage = SharedStaticType {
            checker: self,
            visited: HashSet::new(),
        };
        if let Some(component) = storage.unshareable_component(ty) {
            self.errors.push(errors::static_type_cannot_be_shared(&component, span));
        }
    }
}

/// One traversal of a static's declared type and the nominal declarations it reaches.
struct SharedStaticType<'a> {
    checker: &'a TypeChecker,
    visited: HashSet<String>,
}

impl SharedStaticType<'_> {
    /// Find a stored component whose carrier lacks Send or Sync, rendering its type only for a refusal.
    fn unshareable_component(&mut self, ty: &ResolvedType) -> Option<String> {
        match ty {
            ResolvedType::Generic(name, args) => match collections::from_str(name) {
                Some(CollectionTypeId::Generator) => self.reject_carrier(ty, ThreadTraits::default()),
                Some(_) => self.unshareable_argument(args),
                None => {
                    let source = self.checker.lookup_semantic_type_info(name);
                    if source.is_none()
                        && let Some(carrier) = Self::erased_protocol_traits(name)
                    {
                        return self.reject_carrier(ty, carrier);
                    }
                    match source {
                        Some(info) => self
                            .unshareable_argument(args)
                            .or_else(|| self.unshareable_nominal_component(name, info)),
                        None => self.reject_native_owner(ty),
                    }
                }
            },
            ResolvedType::Tuple(elements) => self.unshareable_argument(elements),
            ResolvedType::FrozenDict(key, value) => self
                .unshareable_component(key)
                .or_else(|| self.unshareable_component(value)),
            ResolvedType::FrozenList(element)
            | ResolvedType::FrozenSet(element)
            | ResolvedType::Ref(element)
            | ResolvedType::RefMut(element) => self.unshareable_component(element),
            ResolvedType::Named(name) => self
                .checker
                .lookup_semantic_type_info(name)
                .and_then(|info| self.unshareable_nominal_component(name, info)),
            ResolvedType::RustPath(_) => self.reject_native_owner(ty),
            // A function pointer does not store its inputs or output. A type token does not store a value of its
            // represented type. Unresolved annotations have their own diagnostics.
            _ => None,
        }
    }

    /// The Iterator protocol value uses the generator carrier. The erased future carries Send alone.
    fn erased_protocol_traits(name: &str) -> Option<ThreadTraits> {
        match traits::from_qualified_str(name)? {
            TraitId::Iterator => Some(ThreadTraits::default()),
            TraitId::Awaitable => Some(ThreadTraits {
                send: true,
                sync: false,
            }),
            _ => None,
        }
    }

    /// The native cell is a LazyLock<RwLock<T>>, so it requires both Send and Sync from its payload.
    fn reject_carrier(&self, ty: &ResolvedType, traits: ThreadTraits) -> Option<String> {
        (!(traits.send && traits.sync)).then(|| self.checker.diagnostic_type(ty))
    }

    /// Check applied type arguments even when the owner has no field whose type directly names the argument.
    fn unshareable_argument(&mut self, arguments: &[ResolvedType]) -> Option<String> {
        arguments.iter().find_map(|ty| self.unshareable_component(ty))
    }

    /// Visit each nominal declaration once. Arguments have already been checked at their application, so a field
    /// naming a parameter cannot introduce a new invalid component. Following the fields handles recursive types
    /// and finds components introduced by the declaration itself.
    fn unshareable_nominal_component(&mut self, name: &str, info: &TypeInfo) -> Option<String> {
        if self.visited.contains(name) {
            return None;
        }
        self.visited.insert(name.to_owned());
        match info {
            TypeInfo::Model(model) => self.unshareable_field(&model.field_order, &model.fields),
            TypeInfo::Class(class) => self.unshareable_field(&class.field_order, &class.fields),
            TypeInfo::Enum(en) => en
                .variants
                .iter()
                .filter_map(|name| en.variant_fields.get(name))
                .find_map(|fields| self.unshareable_argument(fields)),
            TypeInfo::Newtype(newtype) => self.unshareable_component(&newtype.underlying),
            TypeInfo::Builtin | TypeInfo::TypeAlias => None,
        }
    }

    /// Visit stored fields in declaration order so a refusal always identifies the same component.
    fn unshareable_field(&mut self, order: &[String], fields: &HashMap<String, FieldInfo>) -> Option<String> {
        order
            .iter()
            .filter_map(|name| fields.get(name))
            .find_map(|field| self.unshareable_component(&field.ty))
    }

    /// Refuse a Rust carrier only when its shared marker proof identifies a negative result.
    fn reject_native_owner(&self, ty: &ResolvedType) -> Option<String> {
        ["Send", "Sync"]
            .into_iter()
            .any(|marker| self.checker.native_thread_safety(ty, marker) == Some(false))
            .then(|| self.checker.diagnostic_type(ty))
    }
}

/// Auto traits carried by the value itself. The boxed dynamic iterator carries neither marker.
#[derive(Default)]
struct ThreadTraits {
    send: bool,
    sync: bool,
}
