//! Members of imported nominals that a body record may name.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::{
    CanonicalSymbolId, Fields, NodeBindingError, Positions, SemanticSourceTargetKind, TypeChecker,
    stable_member_identity,
};
use crate::symbols::{MethodInfo, SymbolKind, TraitInfo, TypeInfo};
use incan_semantics_core::SymbolOrigin;

/// The same checked package inventory supplies exact type keys and qualified member owners.
#[derive(Default)]
pub(super) struct PackageRecordBindings {
    pub(super) stable_types: BTreeMap<String, CanonicalSymbolId>,
    qualified_names: HashMap<CanonicalSymbolId, Vec<String>>,
}

/// Each selected dependency inventory owns its revision. Contextual records borrow the resulting directories and
/// consult only the exact requested provider keys or same-leaf sibling layouts.
#[derive(Default)]
pub(in crate::typechecker) struct TransitiveMemberBindings {
    package: Option<(crate::nominal_inventory::InventoryRevision, Arc<PackageRecordBindings>)>,
    sibling: Option<(
        crate::nominal_inventory::InventoryRevision,
        HashMap<String, Vec<String>>,
    )>,
}

impl TransitiveMemberBindings {
    /// Share both reverse directories while the checked package type inventory still matches its revision.
    pub(super) fn package_bindings(&mut self, checker: &TypeChecker) -> &Arc<PackageRecordBindings> {
        let revision = checker.public_library_type_identities.revision();
        if self.package.as_ref().is_some_and(|(previous, _)| *previous != revision) {
            self.package = None;
        }
        let (_, bindings) = self.package.get_or_insert_with(|| {
            let mut bindings = PackageRecordBindings::default();
            for (name, identity) in &checker.public_library_type_identities {
                if let Some(owner) = &identity.canonical {
                    if let Some((key, owner)) = super::type_key(owner) {
                        bindings.stable_types.insert(key, owner);
                    }
                    if crate::typechecker::split_canonical_public_library_type_name(name).is_some() {
                        bindings
                            .qualified_names
                            .entry(owner.clone())
                            .or_default()
                            .push(name.clone());
                    }
                }
            }
            (revision, Arc::new(bindings))
        });
        bindings
    }

    /// Index the current sibling candidates without materializing any deferred layout.
    fn sibling_bindings(&mut self, checker: &TypeChecker) -> &HashMap<String, Vec<String>> {
        let revision = checker.transitive_pub_types.revision();
        if self.sibling.as_ref().is_some_and(|(previous, _)| *previous != revision) {
            self.sibling = None;
        }
        let (_, bindings) = self.sibling.get_or_insert_with(|| {
            let mut bindings: HashMap<_, Vec<_>> = HashMap::new();
            for name in checker.transitive_pub_types.keys() {
                let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
                bindings.entry(leaf.to_owned()).or_default().push(name.clone());
            }
            (revision, bindings)
        });
        bindings
    }
}

/// Keep the key supplied by the method's own checked module, including its overload signature.
pub(super) fn published_key(checker: &TypeChecker, member: &CanonicalSymbolId) -> Option<String> {
    checker.dependency_member_keys.get(member).cloned().or_else(|| {
        (member.kind == SemanticSourceTargetKind::Method)
            .then(|| checker.declaration_view().source_identity(member))
            .flatten()
            .map(|identity| identity.render_compact())
    })
}

#[derive(Clone, Copy)]
enum Nominal<'a> {
    Type(&'a TypeInfo),
    Trait(&'a TraitInfo),
}

/// Named members requested for each checked nominal owner. Only a matching stable key can bind a record.
#[derive(Default)]
pub(super) struct MemberRequests<'a>(BTreeMap<CanonicalSymbolId, BTreeMap<&'a str, BTreeSet<String>>>);

impl<'a> MemberRequests<'a> {
    /// Group the selected owner's reference rows by nominal and member spelling, retaining their exact keys.
    pub(super) fn from_requests(requests: impl IntoIterator<Item = (CanonicalSymbolId, &'a str, String)>) -> Self {
        let mut result = Self::default();
        for (owner, name, key) in requests {
            if matches!(owner.origin, SymbolOrigin::Package { .. } | SymbolOrigin::Module(_)) {
                result.0.entry(owner).or_default().entry(name).or_default().insert(key);
            }
        }
        result
    }
}

/// Include only imported nominal members named in this owner's decoded references.
pub(super) fn bind_transitive(
    checker: &TypeChecker,
    positions: &mut Positions,
    fields: &Fields,
) -> Result<(), NodeBindingError> {
    let requested = fields
        .iter()
        .filter(|row| row.len() == 8 && row[0] == "identity-context")
        .filter_map(|row| {
            let owner = positions.canonical_type(&row[4]).ok()?;
            Some((owner, row[7].as_str(), row[3].clone()))
        });
    let requested = MemberRequests::from_requests(requested);
    bind_transitive_owners(checker, positions, requested)
}

/// Bind the same exact nominal owners on production and restore so call artifacts can name a transitively imported
/// member without requiring a redundant lexical import of its type.
pub(super) fn bind_transitive_owners(
    checker: &TypeChecker,
    positions: &mut Positions,
    mut requested: MemberRequests<'_>,
) -> Result<(), NodeBindingError> {
    if requested.0.is_empty() {
        return Ok(());
    }
    let mut members = Vec::new();
    requested.0.retain(|owner, requests| {
        let start = members.len();
        for symbol in checker.symbols.record_member_owners(owner) {
            let nominal = match &symbol.kind {
                SymbolKind::Type(info) => Nominal::Type(info),
                SymbolKind::Trait(info) => Nominal::Trait(info),
                _ => continue,
            };
            collect(checker, owner, nominal, requests, &mut members);
        }
        // A lexical import can carry only a partial nominal. Query retained providers for the remaining keys.
        for (key, member) in &members[start..] {
            if let Some(keys) = requests.get_mut(member.declaration_name.as_str()) {
                keys.remove(key);
            }
        }
        requests.retain(|_, keys| !keys.is_empty());
        !requests.is_empty()
    });
    if !requested.0.is_empty() {
        let mut bindings = checker.transitive_member_bindings.borrow_mut();
        bind_sibling_members(checker, &mut bindings, &requested, &mut members);
        bind_package_members(checker, &mut bindings, &requested, &mut members);
    }
    for (key, member) in members {
        if let Some(prior) = positions.identities.insert(key, member.clone())
            && prior != member
        {
            return Err(NodeBindingError::InvalidField(
                "conflicting package member declaration".into(),
            ));
        }
    }
    Ok(())
}

/// Resolve package-owned nominal members through the exact authenticated provider keys.
fn bind_package_members(
    checker: &TypeChecker,
    bindings: &mut TransitiveMemberBindings,
    requested: &MemberRequests<'_>,
    members: &mut Vec<(String, CanonicalSymbolId)>,
) {
    let bindings = &bindings.package_bindings(checker).qualified_names;
    for (owner, requests) in &requested.0 {
        for binding in bindings.get(owner).into_iter().flatten() {
            if let Some(types) = checker.transitive_pub_types.get(binding) {
                for info in types.iter().filter_map(|layout| layout.get(checker)) {
                    collect(checker, owner, Nominal::Type(info), requests, members);
                }
            }
            if let Some(traits) = checker.transitive_pub_traits.get(binding) {
                for info in traits.iter().filter_map(|layout| layout.get(checker)) {
                    collect(checker, owner, Nominal::Trait(info), requests, members);
                }
            }
        }
    }
}

/// Bind the members of each requested sibling-module nominal that the checker reaches only transitively, as a
/// call's return type, to the declarations its current layout carries. A layout counts only when its members carry
/// the owner's own module origin, so a same-named nominal of another module never stands in for it.
fn bind_sibling_members(
    checker: &TypeChecker,
    bindings: &mut TransitiveMemberBindings,
    requested: &MemberRequests<'_>,
    members: &mut Vec<(String, CanonicalSymbolId)>,
) {
    let mut siblings = requested
        .0
        .iter()
        .filter(|(owner, _)| matches!(owner.origin, SymbolOrigin::Module(_)))
        .peekable();
    if siblings.peek().is_none() {
        return;
    }
    let bindings = bindings.sibling_bindings(checker);
    for (owner, requests) in siblings {
        for name in bindings.get(&owner.declaration_name).into_iter().flatten() {
            for info in checker
                .transitive_pub_types
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|layout| layout.get(checker))
            {
                if declares_members_of(info, owner) {
                    collect(checker, owner, Nominal::Type(info), requests, members);
                }
            }
        }
    }
}

/// Whether a nominal layout's own members were declared in `owner`'s module.
fn declares_members_of(info: &TypeInfo, owner: &CanonicalSymbolId) -> bool {
    let same_origin = |identity: &CanonicalSymbolId| identity.origin == owner.origin;
    match info {
        TypeInfo::Model(model) => {
            model
                .fields
                .values()
                .filter_map(|field| field.identity.as_ref())
                .any(same_origin)
                || model
                    .methods
                    .values()
                    .filter_map(|method| method.identity.as_ref())
                    .any(same_origin)
        }
        TypeInfo::Class(class) => {
            class
                .fields
                .values()
                .filter_map(|field| field.identity.as_ref())
                .any(same_origin)
                || class
                    .methods
                    .values()
                    .filter_map(|method| method.identity.as_ref())
                    .any(same_origin)
        }
        TypeInfo::Enum(info) => info.variant_identities.values().any(same_origin),
        TypeInfo::Newtype(info) => info
            .methods
            .values()
            .filter_map(|method| method.identity.as_ref())
            .any(same_origin),
        _ => false,
    }
}

/// Select requested member names through the checked layout and admit only matching stable keys.
fn collect(
    checker: &TypeChecker,
    owner: &CanonicalSymbolId,
    nominal: Nominal<'_>,
    requests: &BTreeMap<&str, BTreeSet<String>>,
    identities: &mut Vec<(String, CanonicalSymbolId)>,
) {
    for (&name, keys) in requests {
        let mut record = |member: Option<&CanonicalSymbolId>, kind| {
            if let Some(member) = member
                && member.kind == kind
                && let Ok(key) = stable_member_identity(member, owner, 0)
                && keys.contains(&key)
            {
                identities.push((key, member.clone()));
            }
        };
        let (methods, overloads) = match nominal {
            Nominal::Type(TypeInfo::Model(info)) => {
                record(
                    info.fields.get(name).and_then(|field| field.identity.as_ref()),
                    SemanticSourceTargetKind::Field,
                );
                record(
                    info.properties
                        .get(name)
                        .and_then(|property| property.identity.as_ref()),
                    SemanticSourceTargetKind::Property,
                );
                (&info.methods, Some(&info.method_overloads))
            }
            Nominal::Type(TypeInfo::Class(info)) => {
                record(
                    info.fields.get(name).and_then(|field| field.identity.as_ref()),
                    SemanticSourceTargetKind::Field,
                );
                record(
                    info.properties
                        .get(name)
                        .and_then(|property| property.identity.as_ref()),
                    SemanticSourceTargetKind::Property,
                );
                (&info.methods, Some(&info.method_overloads))
            }
            Nominal::Type(TypeInfo::Newtype(info)) => (&info.methods, Some(&info.method_overloads)),
            Nominal::Trait(info) => {
                record(
                    info.properties
                        .get(name)
                        .and_then(|property| property.identity.as_ref()),
                    SemanticSourceTargetKind::Property,
                );
                (&info.methods, None)
            }
            Nominal::Type(TypeInfo::Enum(info)) => {
                record(info.variant_identities.get(name), SemanticSourceTargetKind::Variant);
                (&info.methods, Some(&info.method_overloads))
            }
            _ => continue,
        };
        let methods = methods
            .get(name)
            .into_iter()
            .chain(overloads.and_then(|groups| groups.get(name)).into_iter().flatten());
        identities.extend(method_keys(checker, owner, methods, keys));
    }
}

/// Bind overloads through their published signatures and leave an ambiguous unsigned method key unbound.
fn method_keys<'a>(
    checker: &TypeChecker,
    owner: &CanonicalSymbolId,
    methods: impl Iterator<Item = &'a MethodInfo>,
    keys: &BTreeSet<String>,
) -> impl Iterator<Item = (String, CanonicalSymbolId)> {
    let mut named = BTreeMap::<String, Option<&CanonicalSymbolId>>::new();
    for method in methods
        .filter_map(|method| method.identity.as_ref())
        .filter(|method| method.kind == SemanticSourceTargetKind::Method)
    {
        let key = match published_key(checker, method) {
            Some(key) => key,
            None => match stable_member_identity(method, owner, 0) {
                Ok(key) => key,
                Err(_) => continue,
            },
        };
        if keys.contains(&key) {
            named
                .entry(key)
                .and_modify(|bound| {
                    if *bound != Some(method) {
                        *bound = None;
                    }
                })
                .or_insert(Some(method));
        }
    }
    named
        .into_iter()
        .filter_map(|(key, method)| Some((key, method?.clone())))
}
