//! Members of imported nominals that a body record may name.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{
    CanonicalSymbolId, Fields, NodeBindingError, Positions, SemanticSourceTargetKind, TypeChecker,
    stable_member_identity,
};
use crate::symbols::{MethodInfo, SymbolKind, TraitInfo, TypeInfo};
use incan_semantics_core::SymbolOrigin;

/// Bind each method's key, and each member of a module or package nominal, to the declaration it names now. Return
/// the keys by method: a body record names a method by the key its module's own check gave it, this module's or one
/// a dependency's interface published, so overloads of one name stay apart.
pub(super) fn bind(
    checker: &TypeChecker,
    identities: &mut BTreeMap<String, CanonicalSymbolId>,
) -> HashMap<CanonicalSymbolId, String> {
    let keys = checker
        .own_method_keys()
        .map(|(method, key)| (method.clone(), key))
        .chain(
            checker
                .dependency_member_keys
                .iter()
                .map(|(method, key)| (method.clone(), key.clone())),
        )
        .collect::<HashMap<_, _>>();
    identities.extend(keys.iter().map(|(method, key)| (key.clone(), method.clone())));
    identities.extend(members(checker, &keys));
    keys
}

/// Resolve recorded member references to the current declaration anchors carried by their imported nominal.
/// Package methods and variants have their own executable anchors, distinct from the enclosing nominal.
fn members(checker: &TypeChecker, keys: &HashMap<CanonicalSymbolId, String>) -> Vec<(String, CanonicalSymbolId)> {
    let mut identities = Vec::new();
    for (index, symbol) in checker.symbols.all_symbols().iter().enumerate() {
        let Some(owner) = checker.symbols.identity_of(index) else {
            continue;
        };
        if !matches!(owner.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) {
            continue;
        }
        let nominal = match &symbol.kind {
            SymbolKind::Type(info) => Nominal::Type(info),
            SymbolKind::Trait(info) => Nominal::Trait(info),
            _ => continue,
        };
        collect(owner, nominal, keys, &mut identities);
    }
    identities
}

enum Nominal<'a> {
    Type(&'a TypeInfo),
    Trait(&'a TraitInfo),
}

/// Include only transitively imported nominals actually named by this owner's decoded references.
/// An imported callable's return type may carry a package member, or a sibling module's member, without introducing
/// a lexical name.
pub(super) fn bind_transitive(
    checker: &TypeChecker,
    positions: &mut Positions,
    fields: &Fields,
) -> Result<(), NodeBindingError> {
    let requested = fields
        .iter()
        .filter(|row| row.len() == 8 && row[0] == "identity-context")
        .filter_map(|row| positions.canonical_type(&row[4]).ok())
        .collect::<BTreeSet<_>>();
    bind_transitive_owners(checker, positions, requested)
}

/// Bind the same exact nominal owners on production and restore so call artifacts can name a transitively imported
/// member without requiring a redundant lexical import of its type.
pub(super) fn bind_transitive_owners(
    checker: &TypeChecker,
    positions: &mut Positions,
    mut requested: BTreeSet<CanonicalSymbolId>,
) -> Result<(), NodeBindingError> {
    requested.retain(|owner| matches!(owner.origin, SymbolOrigin::Package { .. } | SymbolOrigin::Module(_)));
    if requested.is_empty() {
        return Ok(());
    }
    let mut members = Vec::new();
    bind_sibling_members(checker, &requested, &positions.member_keys, &mut members);
    for (binding, export) in checker.public_library_type_identities.iter() {
        let Some(owner) = export.canonical.as_ref().filter(|owner| requested.contains(owner)) else {
            continue;
        };
        // The same exported nominal can have several visible aliases. Only its qualified provider binding
        // selects the semantic carrier; the bare-name cache may contain candidates from several packages.
        if crate::typechecker::split_canonical_public_library_type_name(binding).is_none() {
            continue;
        }
        if let Some(types) = checker.transitive_pub_types.get(binding) {
            for info in types.iter().filter_map(|layout| layout.get(checker)) {
                collect(owner, Nominal::Type(info), &positions.member_keys, &mut members);
            }
        }
        if let Some(traits) = checker.transitive_pub_traits.get(binding) {
            for info in traits.iter().filter_map(|layout| layout.get(checker)) {
                collect(owner, Nominal::Trait(info), &positions.member_keys, &mut members);
            }
        }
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

/// Bind the members of each requested sibling-module nominal that the checker reaches only transitively, as a
/// call's return type, to the declarations its current layout carries. A layout counts only when its members carry
/// the owner's own module origin, so a same-named nominal of another module never stands in for it.
fn bind_sibling_members(
    checker: &TypeChecker,
    requested: &BTreeSet<CanonicalSymbolId>,
    keys: &HashMap<CanonicalSymbolId, String>,
    members: &mut Vec<(String, CanonicalSymbolId)>,
) {
    let siblings = requested
        .iter()
        .filter(|owner| matches!(owner.origin, SymbolOrigin::Module(_)))
        .collect::<Vec<_>>();
    if siblings.is_empty() {
        return;
    }
    for (name, layouts) in checker.transitive_pub_types.iter() {
        let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
        for owner in siblings.iter().filter(|owner| owner.declaration_name == leaf) {
            for info in layouts.iter().filter_map(|layout| layout.get(checker)) {
                if declares_members_of(info, owner) {
                    collect(owner, Nominal::Type(info), keys, members);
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

/// Append the stable identity of each field, property, method and variant `nominal` declares for `owner`, skipping a
/// member whose identity kind does not match its slot or whose identity cannot be formed. A method is bound under its
/// key in `keys`; a method without one is bound under its name within `owner` only while no other method shares it.
fn collect(
    owner: &CanonicalSymbolId,
    nominal: Nominal<'_>,
    keys: &HashMap<CanonicalSymbolId, String>,
    identities: &mut Vec<(String, CanonicalSymbolId)>,
) {
    let mut record = |member: &CanonicalSymbolId, kind: SemanticSourceTargetKind| {
        if member.kind == kind
            && let Ok(identity) = stable_member_identity(member, owner, 0)
        {
            identities.push((identity, member.clone()));
        }
    };
    let (fields, properties, methods, overloads) = match nominal {
        Nominal::Type(TypeInfo::Model(info)) => (
            Some(&info.fields),
            Some(&info.properties),
            &info.methods,
            Some(&info.method_overloads),
        ),
        Nominal::Type(TypeInfo::Class(info)) => (
            Some(&info.fields),
            Some(&info.properties),
            &info.methods,
            Some(&info.method_overloads),
        ),
        Nominal::Type(TypeInfo::Newtype(info)) => (None, None, &info.methods, Some(&info.method_overloads)),
        Nominal::Trait(info) => (None, Some(&info.properties), &info.methods, None),
        Nominal::Type(TypeInfo::Enum(info)) => {
            for variant in info.variant_identities.values() {
                record(variant, SemanticSourceTargetKind::Variant);
            }
            (None, None, &info.methods, Some(&info.method_overloads))
        }
        _ => return,
    };
    for field in fields
        .into_iter()
        .flat_map(|fields| fields.values())
        .filter_map(|field| field.identity.as_ref())
    {
        record(field, SemanticSourceTargetKind::Field);
    }
    for property in properties
        .into_iter()
        .flat_map(|properties| properties.values())
        .filter_map(|property| property.identity.as_ref())
    {
        record(property, SemanticSourceTargetKind::Property);
    }
    identities.extend(method_keys(owner, methods, overloads, keys));
}

/// Each method of a nominal by the key a body record names it by. A name two methods share without a key of their
/// own binds neither, so a record naming it is checked afresh rather than bound to one of them.
fn method_keys(
    owner: &CanonicalSymbolId,
    methods: &HashMap<String, MethodInfo>,
    overloads: Option<&HashMap<String, Vec<MethodInfo>>>,
    keys: &HashMap<CanonicalSymbolId, String>,
) -> Vec<(String, CanonicalSymbolId)> {
    let mut named = BTreeMap::<String, Option<&CanonicalSymbolId>>::new();
    for method in methods
        .values()
        .chain(overloads.into_iter().flat_map(|groups| groups.values().flatten()))
        .filter_map(|method| method.identity.as_ref())
        .filter(|method| method.kind == SemanticSourceTargetKind::Method)
    {
        let key = match keys.get(method) {
            Some(key) => key.clone(),
            None => match stable_member_identity(method, owner, 0) {
                Ok(key) => key,
                Err(_) => continue,
            },
        };
        named
            .entry(key)
            .and_modify(|bound| {
                if *bound != Some(method) {
                    *bound = None;
                }
            })
            .or_insert(Some(method));
    }
    named
        .into_iter()
        .filter_map(|(key, method)| Some((key, method?.clone())))
        .collect()
}
