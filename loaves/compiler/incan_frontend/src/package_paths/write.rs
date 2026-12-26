//! The stable path of a package declaration a checker reached: the top-level declaration as its library's declaration
//! row is keyed, and the owner a member was reached through.
//!
//! A path is written from member rows: which owner a package member was reached through, whether the compiler
//! generated it, and whether it is one of several methods of its name. A checker holds them in its symbols while it
//! is alive. A [`PackagePathBook`] keeps the rows of the members a compilation's checkers named, so a record encoded
//! after its checker is gone is written by the same rule. Everything else a path needs is read from the Loaves.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use incan_semantics_core::stable_identity::DeclarationSignature;
use incan_semantics_core::stable_identity::package_path::{PackageDeclarationPath, PackagePathStep};
use incan_semantics_core::{CanonicalSymbolId, SymbolNamespace, SymbolOrigin};

use super::PackagePathRefusal;
use crate::loaf_index::LoafIndex;
use crate::symbols::{MethodInfo, SymbolKind, TypeInfo};
use crate::typechecker::TypeChecker;

/// One package member's row: the owner it was reached through, and whether the compiler generated it from that owner.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MemberRow {
    owner: CanonicalSymbolId,
    generated: bool,
}

/// The overload signatures already read from a Loaf's layout of an owner, by method.
type Signatures = RefCell<HashMap<CanonicalSymbolId, Result<Option<DeclarationSignature>, PackagePathRefusal>>>;

/// Names the package declarations one checker reached, with each package member's owner read once from its symbols.
/// An overloaded method's owner is read once more, as its Loaf lays it out, for the signatures of its overloads.
pub struct PackagePathWriter<'a> {
    checker: &'a TypeChecker,
    rows: HashMap<&'a CanonicalSymbolId, MemberRow>,
    overloaded: HashSet<&'a CanonicalSymbolId>,
    signatures: Signatures,
}

impl TypeChecker {
    /// A writer of the stable paths of the package declarations this checker reached.
    pub fn package_path_writer(&self) -> PackagePathWriter<'_> {
        let mut rows = HashMap::new();
        let mut overloaded = HashSet::new();
        for (id, symbol) in self.symbols.all_symbols().iter().enumerate() {
            let Some(owner) = self.symbols.identity_of(id) else {
                continue;
            };
            if !matches!(owner.origin, SymbolOrigin::Package { .. }) {
                continue;
            }
            for member in declared_members(&symbol.kind) {
                rows.entry(member).or_insert_with(|| MemberRow {
                    owner: owner.clone(),
                    generated: false,
                });
            }
            overloaded.extend(overloaded_methods(&symbol.kind));
        }
        for (member, owner) in &self.type_info().calls.compiler_generated_member_identities {
            rows.insert(
                member,
                MemberRow {
                    owner: owner.clone(),
                    generated: true,
                },
            );
        }
        PackagePathWriter {
            checker: self,
            rows,
            overloaded,
            signatures: RefCell::default(),
        }
    }
}

impl PackagePathWriter<'_> {
    /// Name a package declaration by its stable path. A member is named below the type or trait that declares it; a
    /// scoped binding has no path.
    pub fn path(&self, identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
        write_path(
            self.checker,
            identity,
            &|member| self.rows.get(member).cloned(),
            &|member| self.overloaded.contains(member),
            &self.signatures,
        )
    }

    /// Keep in `book` the member rows of the identities in `named`, so their paths can be written after this checker is
    /// gone. An identity this checker holds no row for keeps none.
    pub fn record<'n>(&self, book: &mut PackagePathBook, named: impl IntoIterator<Item = &'n CanonicalSymbolId>) {
        for identity in named {
            if identity.namespace != SymbolNamespace::Member || book.rows.contains_key(identity) {
                continue;
            }
            if let Some(row) = self.rows.get(identity) {
                book.rows.insert(identity.clone(), row.clone());
                if self.overloaded.contains(identity) {
                    book.overloaded.insert(identity.clone());
                }
            }
        }
    }
}

impl PackagePathWriter<'_> {
    /// Keep in `book` the member row of every package member this checker reached, so a Body IR value encoded after
    /// the checker is gone names each member it holds by its path. A member another checker recorded first keeps that
    /// row; reads once per member this checker holds.
    pub fn record_all(&self, book: &mut PackagePathBook) {
        self.record(book, self.rows.keys().copied());
    }
}

/// The member rows of the package members a compilation's checkers named, kept after the checkers are gone, with a
/// checker that holds nothing but the Loaves to read what else a path needs. It writes the same paths the checkers'
/// own writers would.
pub struct PackagePathBook {
    loaves: TypeChecker,
    rows: HashMap<CanonicalSymbolId, MemberRow>,
    overloaded: HashSet<CanonicalSymbolId>,
    signatures: Signatures,
}

impl std::fmt::Debug for PackagePathBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackagePathBook")
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl PackagePathBook {
    /// An empty book whose paths are read against `loaves`.
    pub fn new(loaves: Arc<LoafIndex>) -> Self {
        let mut checker = TypeChecker::new();
        checker.set_loaves(loaves);
        Self {
            loaves: checker,
            rows: HashMap::new(),
            overloaded: HashSet::new(),
            signatures: RefCell::default(),
        }
    }

    /// The number of member rows kept.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether no member row is kept.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Name a package declaration by its stable path, as the writer of the checker that named it would. A member no
    /// checker recorded a row for has no owner, and so no path.
    pub fn path(&self, identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
        write_path(
            &self.loaves,
            identity,
            &|member| self.rows.get(member).cloned(),
            &|member| self.overloaded.contains(member),
            &self.signatures,
        )
    }
}

/// Name `identity` by its stable path from its member rows; `checker` reads what else the path needs from the Loaves.
fn write_path(
    checker: &TypeChecker,
    identity: &CanonicalSymbolId,
    row: &dyn Fn(&CanonicalSymbolId) -> Option<MemberRow>,
    overloaded: &dyn Fn(&CanonicalSymbolId) -> bool,
    signatures: &Signatures,
) -> Result<PackageDeclarationPath, PackagePathRefusal> {
    if !matches!(identity.origin, SymbolOrigin::Package { .. }) {
        return Err(PackagePathRefusal::NotPackage);
    }
    if identity.scope_discriminant.is_some() {
        return Err(PackagePathRefusal::Binder);
    }
    if identity.namespace != SymbolNamespace::Member {
        let signature = checker
            .imported_function_source_signature(identity)
            .map_err(|()| PackagePathRefusal::Ambiguous)?;
        return PackageDeclarationPath::top_level(identity, signature).ok_or(PackagePathRefusal::NotPackage);
    }
    let MemberRow { owner, generated } = row(identity).ok_or(PackagePathRefusal::NoOwner)?;
    let path = write_path(checker, &owner, row, overloaded, signatures)?;
    if !path.steps().is_empty() {
        return Err(PackagePathRefusal::Nested);
    }
    let signature = match overloaded(identity) {
        true => overload_signature(checker, signatures, &owner, identity)?,
        false => None,
    };
    Ok(path.member(PackagePathStep {
        namespace: identity.namespace,
        name: identity.declaration_name.clone(),
        kind: identity.kind.clone(),
        signature,
        generated,
    }))
}

/// The signature that tells the overloaded method `method` of `owner` from the others of its name, as its Loaf lays
/// `owner` out, which is how a restore reads it again. The layout is read once for every method of that name. An
/// overload whose signature the Loaf's names cannot spell has no path, so its record is stored with the identities
/// it reached instead.
fn overload_signature(
    checker: &TypeChecker,
    signatures: &Signatures,
    owner: &CanonicalSymbolId,
    method: &CanonicalSymbolId,
) -> Result<Option<DeclarationSignature>, PackagePathRefusal> {
    if let Some(signature) = signatures.borrow().get(method) {
        return signature.clone();
    }
    let SymbolOrigin::Package { library, .. } = &owner.origin else {
        return Err(PackagePathRefusal::NotPackage);
    };
    let key = checker.package_key(library)?;
    let layout = checker.package_owner(key, owner)?;
    let mut read = signatures.borrow_mut();
    for declared in layout.methods(&method.declaration_name) {
        if let Some(identity) = &declared.identity {
            let signature = match layout.overload_signature(declared) {
                Ok(Some(signature)) => Ok(Some(signature)),
                Ok(None) => Err(PackagePathRefusal::Ambiguous),
                Err(refusal) => Err(refusal),
            };
            read.insert(identity.clone(), signature);
        }
    }
    read.get(method).cloned().unwrap_or(Err(PackagePathRefusal::Absent))
}

/// The methods `kind` declares under a name it declares more than one method under.
fn overloaded_methods(kind: &SymbolKind) -> Vec<&CanonicalSymbolId> {
    let (methods, overloads) = match kind {
        SymbolKind::Type(TypeInfo::Model(info)) => (&info.methods, &info.method_overloads),
        SymbolKind::Type(TypeInfo::Class(info)) => (&info.methods, &info.method_overloads),
        SymbolKind::Type(TypeInfo::Enum(info)) => (&info.methods, &info.method_overloads),
        SymbolKind::Type(TypeInfo::Newtype(info)) => (&info.methods, &info.method_overloads),
        _ => return Vec::new(),
    };
    let mut found = Vec::new();
    for (name, group) in overloads {
        let mut named = group
            .iter()
            .chain(methods.get(name))
            .filter_map(|method| method.identity.as_ref())
            .collect::<Vec<_>>();
        named.sort();
        named.dedup();
        if named.len() > 1 {
            found.extend(named);
        }
    }
    found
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
