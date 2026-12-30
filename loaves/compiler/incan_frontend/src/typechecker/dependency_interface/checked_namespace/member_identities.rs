//! The member identities an editable namespace keeps beside its API rows, which carry a member's identity only for a
//! package origin.

use std::collections::{BTreeMap, HashMap};

use super::{CanonicalSymbolId, SymbolKind, TypeChecker, TypeInfo};
use crate::api_metadata::{ApiDeclaration, ApiMethod};
use crate::symbols::{FieldInfo, MethodInfo, PropertyInfo};

/// The canonical identities of one declaration's members, by member name, as the cold checker recorded them.
///
/// A consumer checked against the installed namespace records the same member identities a cold check of both
/// modules records, so its Body IR selects an imported enum variant, field or method by identity in a warm build too.
/// A method name keeps the identity of each of its overloads, in declaration order, and each method the key its
/// module's own check gave it, so a consumer names it in a body record as a cold check of its caller does.
#[derive(Clone, Debug, Default)]
pub(crate) struct NamespaceMemberIdentities {
    pub(super) variants: BTreeMap<String, CanonicalSymbolId>,
    pub(super) fields: BTreeMap<String, CanonicalSymbolId>,
    pub(super) properties: BTreeMap<String, CanonicalSymbolId>,
    pub(super) methods: BTreeMap<String, Vec<CanonicalSymbolId>>,
    pub(super) method_keys: Vec<(CanonicalSymbolId, String)>,
}

impl NamespaceMemberIdentities {
    /// Read the member identities a checked declaration's symbol carries, with the keys `keys` holds for its methods.
    pub(super) fn of(kind: &SymbolKind, keys: &BTreeMap<CanonicalSymbolId, String>) -> Self {
        let mut members = Self::default();
        match kind {
            SymbolKind::Type(TypeInfo::Enum(info)) => {
                members.variants = info
                    .variant_identities
                    .iter()
                    .map(|(name, identity)| (name.clone(), identity.clone()))
                    .collect();
                members.methods = method_identities(&info.methods, Some(&info.method_overloads));
            }
            SymbolKind::Type(TypeInfo::Model(info)) => {
                members.fields = field_identities(&info.fields);
                members.properties = property_identities(&info.properties);
                members.methods = method_identities(&info.methods, Some(&info.method_overloads));
            }
            SymbolKind::Type(TypeInfo::Class(info)) => {
                members.fields = field_identities(&info.fields);
                members.properties = property_identities(&info.properties);
                members.methods = method_identities(&info.methods, Some(&info.method_overloads));
            }
            SymbolKind::Type(TypeInfo::Newtype(info)) => {
                members.methods = method_identities(&info.methods, Some(&info.method_overloads));
            }
            SymbolKind::Trait(info) => {
                members.properties = property_identities(&info.properties);
                members.methods = method_identities(&info.methods, None);
            }
            _ => {}
        }
        members.method_keys = members
            .methods
            .values()
            .flatten()
            .filter_map(|method| Some((method.clone(), keys.get(method)?.clone())))
            .collect();
        members
    }

    /// Whether the declaration has no member identity to keep.
    pub(super) fn is_empty(&self) -> bool {
        self.variants.is_empty() && self.fields.is_empty() && self.properties.is_empty() && self.methods.is_empty()
    }

    /// The identity of the method declared at an API row's anchor.
    pub(crate) fn method(&self, row: &ApiMethod) -> Option<&CanonicalSymbolId> {
        self.methods
            .get(&row.name)?
            .iter()
            .find(|identity| identity.declaration_span == row.anchor.span)
    }

    /// Borrow the sole checked method of a spelling, as ordinary namespace installation does for an unanchored row.
    pub(crate) fn only_method(&self, name: &str) -> Option<&CanonicalSymbolId> {
        let [identity] = self.methods.get(name)?.as_slice() else {
            return None;
        };
        Some(identity)
    }

    /// Borrow a field's admitted declaration identity.
    pub(crate) fn field(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.fields.get(name)
    }

    /// Borrow a property's admitted declaration identity.
    pub(crate) fn property(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.properties.get(name)
    }

    /// Borrow an enum variant's admitted declaration identity.
    pub(crate) fn variant(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.variants.get(name)
    }

    /// Give an installed declaration's members the identities their API rows could not carry. A member the
    /// installed symbol does not have, or one that already has an identity, is left as it is.
    pub(super) fn restore(&self, kind: &mut SymbolKind, declaration: &ApiDeclaration) {
        let rows = declared_methods(declaration);
        match kind {
            SymbolKind::Type(TypeInfo::Enum(info)) => {
                for (name, identity) in &self.variants {
                    if info.variants.contains(name) || info.variant_aliases.contains_key(name) {
                        info.variant_identities
                            .entry(name.clone())
                            .or_insert_with(|| identity.clone());
                    }
                }
                self.restore_methods(rows, &mut info.methods, &mut info.method_overloads);
            }
            SymbolKind::Type(TypeInfo::Model(info)) => {
                restore_fields(&self.fields, &mut info.fields);
                restore_properties(&self.properties, &mut info.properties);
                self.restore_methods(rows, &mut info.methods, &mut info.method_overloads);
            }
            SymbolKind::Type(TypeInfo::Class(info)) => {
                restore_fields(&self.fields, &mut info.fields);
                restore_properties(&self.properties, &mut info.properties);
                self.restore_methods(rows, &mut info.methods, &mut info.method_overloads);
            }
            SymbolKind::Type(TypeInfo::Newtype(info)) => {
                self.restore_methods(rows, &mut info.methods, &mut info.method_overloads);
            }
            SymbolKind::Trait(info) => {
                restore_properties(&self.properties, &mut info.properties);
                let mut overloads = HashMap::new();
                self.restore_methods(rows, &mut info.methods, &mut overloads);
            }
            _ => {}
        }
    }

    /// Give each installed method without an identity the one declared at its row's anchor. A name's rows install in
    /// order as its overload set, and its last row as the name's method. A name with a single method keeps that one
    /// even when no row anchors it.
    fn restore_methods(
        &self,
        rows: &[ApiMethod],
        methods: &mut HashMap<String, MethodInfo>,
        overloads: &mut HashMap<String, Vec<MethodInfo>>,
    ) {
        let mut positions = HashMap::<&str, usize>::new();
        let mut last = HashMap::<&str, Option<&CanonicalSymbolId>>::new();
        for row in rows {
            let position = positions.entry(row.name.as_str()).or_default();
            let index = *position;
            *position += 1;
            let identity = self.method(row);
            last.insert(row.name.as_str(), identity);
            if let Some(identity) = identity
                && let Some(method) = overloads.get_mut(&row.name).and_then(|group| group.get_mut(index))
                && method.identity.is_none()
            {
                method.identity = Some(identity.clone());
            }
        }
        for (name, identity) in last {
            if let Some(identity) = identity
                && let Some(method) = methods.get_mut(name)
                && method.identity.is_none()
            {
                method.identity = Some(identity.clone());
            }
        }
        for (name, declared) in &self.methods {
            let [identity] = declared.as_slice() else {
                continue;
            };
            if let Some(method) = methods.get_mut(name)
                && method.identity.is_none()
            {
                method.identity = Some(identity.clone());
            }
            if let Some(group) = overloads.get_mut(name)
                && let [method] = group.as_mut_slice()
                && method.identity.is_none()
            {
                method.identity = Some(identity.clone());
            }
        }
    }
}

/// The key `checker`'s own check gave each of its module's methods. Each key names one method, so two methods with
/// one key are an internal error naming both.
pub(super) fn published_method_keys(checker: &TypeChecker) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
    let mut named = BTreeMap::<String, &CanonicalSymbolId>::new();
    let mut keys = BTreeMap::new();
    for (method, key) in checker.own_method_keys() {
        if let Some(other) = named.insert(key.clone(), method) {
            return Err(format!(
                "two methods have the key `{key}`: {} and {}",
                other.render_compact(),
                method.render_compact()
            ));
        }
        keys.insert(method.clone(), key);
    }
    Ok(keys)
}

/// The method rows an API declaration publishes, in the order its installed symbol takes them.
fn declared_methods(declaration: &ApiDeclaration) -> &[ApiMethod] {
    match declaration {
        ApiDeclaration::Model(value) => &value.methods,
        ApiDeclaration::Class(value) => &value.methods,
        ApiDeclaration::Enum(value) => &value.methods,
        ApiDeclaration::Trait(value) => &value.methods,
        ApiDeclaration::Newtype(value) => &value.methods,
        _ => &[],
    }
}

/// Each field's identity, by field name.
fn field_identities(fields: &HashMap<String, FieldInfo>) -> BTreeMap<String, CanonicalSymbolId> {
    fields
        .iter()
        .filter_map(|(name, field)| Some((name.clone(), field.identity.clone()?)))
        .collect()
}

/// Each property's identity, by property name.
fn property_identities(properties: &HashMap<String, PropertyInfo>) -> BTreeMap<String, CanonicalSymbolId> {
    properties
        .iter()
        .filter_map(|(name, property)| Some((name.clone(), property.identity.clone()?)))
        .collect()
}

/// Each method name's identities: the name's method and every overload of it, in declaration order.
fn method_identities(
    methods: &HashMap<String, MethodInfo>,
    overloads: Option<&HashMap<String, Vec<MethodInfo>>>,
) -> BTreeMap<String, Vec<CanonicalSymbolId>> {
    let mut identities = BTreeMap::new();
    for (name, method) in methods {
        let group = overloads
            .and_then(|groups| groups.get(name))
            .map_or(&[][..], Vec::as_slice);
        let mut declared: Vec<CanonicalSymbolId> = Vec::new();
        for identity in group.iter().chain([method]).filter_map(|info| info.identity.as_ref()) {
            if !declared.contains(identity) {
                declared.push(identity.clone());
            }
        }
        declared.sort_by_key(|identity| identity.declaration_span);
        if !declared.is_empty() {
            identities.insert(name.clone(), declared);
        }
    }
    identities
}

/// Give each installed field without an identity its kept one.
fn restore_fields(identities: &BTreeMap<String, CanonicalSymbolId>, fields: &mut HashMap<String, FieldInfo>) {
    for (name, identity) in identities {
        if let Some(field) = fields.get_mut(name)
            && field.identity.is_none()
        {
            field.identity = Some(identity.clone());
        }
    }
}

/// Give each installed property without an identity its kept one.
fn restore_properties(
    identities: &BTreeMap<String, CanonicalSymbolId>,
    properties: &mut HashMap<String, PropertyInfo>,
) {
    for (name, identity) in identities {
        if let Some(property) = properties.get_mut(name)
            && property.identity.is_none()
        {
            property.identity = Some(identity.clone());
        }
    }
}
