//! The stable path of a package declaration a checker reached: the top-level declaration as its library's declaration
//! row is keyed, and the owner a member was reached through.

use std::collections::HashMap;

use incan_semantics_core::stable_identity::package_path::{PackageDeclarationPath, PackagePathStep};
use incan_semantics_core::{CanonicalSymbolId, SymbolNamespace, SymbolOrigin};

use super::PackagePathRefusal;
use crate::symbols::{MethodInfo, SymbolKind, TypeInfo};
use crate::typechecker::TypeChecker;

/// Names the package declarations one checker reached, with each package member's owner read once from its symbols.
pub struct PackagePathWriter<'a> {
    checker: &'a TypeChecker,
    owners: HashMap<&'a CanonicalSymbolId, &'a CanonicalSymbolId>,
}

impl TypeChecker {
    /// A writer of the stable paths of the package declarations this checker reached.
    pub fn package_path_writer(&self) -> PackagePathWriter<'_> {
        let mut owners = HashMap::new();
        for (id, symbol) in self.symbols.all_symbols().iter().enumerate() {
            let Some(owner) = self.symbols.identity_of(id) else {
                continue;
            };
            if !matches!(owner.origin, SymbolOrigin::Package { .. }) {
                continue;
            }
            for member in declared_members(&symbol.kind) {
                owners.entry(member).or_insert(owner);
            }
        }
        PackagePathWriter { checker: self, owners }
    }
}

impl PackagePathWriter<'_> {
    /// Name a package declaration by its stable path. A member is named below the type or trait that declares it; a
    /// scoped binding has no path.
    pub fn path(&self, identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
        if !matches!(identity.origin, SymbolOrigin::Package { .. }) {
            return Err(PackagePathRefusal::NotPackage);
        }
        if identity.scope_discriminant.is_some() {
            return Err(PackagePathRefusal::Binder);
        }
        if identity.namespace != SymbolNamespace::Member {
            let signature = self
                .checker
                .imported_function_source_signature(identity)
                .map_err(|()| PackagePathRefusal::Ambiguous)?;
            return PackageDeclarationPath::top_level(identity, signature).ok_or(PackagePathRefusal::NotPackage);
        }
        let generated = self
            .checker
            .type_info()
            .calls
            .compiler_generated_member_identities
            .get(identity);
        let owner = generated
            .or_else(|| self.owners.get(identity).copied())
            .ok_or(PackagePathRefusal::NoOwner)?;
        let owner = self.path(owner)?;
        if !owner.steps().is_empty() {
            return Err(PackagePathRefusal::Nested);
        }
        Ok(owner.member(PackagePathStep {
            namespace: identity.namespace,
            name: identity.declaration_name.clone(),
            kind: identity.kind.clone(),
            signature: None,
            generated: generated.is_some(),
        }))
    }
}

/// The identities of the fields, properties, enum variants and methods, overloads included, a type or trait declares.
pub(super) fn declared_members(kind: &SymbolKind) -> Vec<&CanonicalSymbolId> {
    let mut members = Vec::new();
    match kind {
        SymbolKind::Type(TypeInfo::Model(info)) => {
            members.extend(info.fields.values().filter_map(|field| field.identity.as_ref()));
            members.extend(
                info.properties
                    .values()
                    .filter_map(|property| property.identity.as_ref()),
            );
            members.extend(method_identities(
                &info.methods,
                info.method_overloads.values().flatten(),
            ));
        }
        SymbolKind::Type(TypeInfo::Class(info)) => {
            members.extend(info.fields.values().filter_map(|field| field.identity.as_ref()));
            members.extend(
                info.properties
                    .values()
                    .filter_map(|property| property.identity.as_ref()),
            );
            members.extend(method_identities(
                &info.methods,
                info.method_overloads.values().flatten(),
            ));
        }
        SymbolKind::Type(TypeInfo::Enum(info)) => {
            members.extend(info.variant_identities.values());
            members.extend(method_identities(
                &info.methods,
                info.method_overloads.values().flatten(),
            ));
        }
        SymbolKind::Type(TypeInfo::Newtype(info)) => {
            members.extend(method_identities(
                &info.methods,
                info.method_overloads.values().flatten(),
            ));
        }
        SymbolKind::Trait(info) => {
            members.extend(
                info.properties
                    .values()
                    .filter_map(|property| property.identity.as_ref()),
            );
            members.extend(method_identities(&info.methods, std::iter::empty()));
        }
        _ => {}
    }
    members
}

/// The identities of `methods` and of their `overloads`.
fn method_identities<'a>(
    methods: &'a HashMap<String, MethodInfo>,
    overloads: impl Iterator<Item = &'a MethodInfo>,
) -> impl Iterator<Item = &'a CanonicalSymbolId> {
    methods
        .values()
        .chain(overloads)
        .filter_map(|method| method.identity.as_ref())
}
