//! Native nominal representation identities retain physical callable inputs without source binding metadata.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use incan_lang::lang::types::collections::from_str as collection_type;
use incan_semantics_core::body_ir::{
    BodyIrModule, EnumDeclaration, NOMINAL_CARRIER_KEY_PREFIX, NominalDeclaration, nominal_carrier_key,
};
use incan_semantics_core::{
    CanonicalSymbolId, IncanCallableParam, IncanType, SymbolOrigin, function_type, generic, native_array_type,
};

pub use incan_semantics_core::OWNED_CALLABLE_STORAGE;

/// Declaration positions for one nominal inventory, without copied declaration facts.
///
/// `owners` and `generic_owners` keep the first match by carrier key. `generic_arities` retains template validation
/// after concrete layout specialization removes the source declaration rows. `named` keeps every position by
/// declaration name in table order, since a carrier key can differ from the name. `source_files` and
/// `package_versions` retain the authenticated project inputs needed when a checked trait identity becomes a plan
/// fact. `validated_constructors` admits generated Validate calls without rescanning every declaration at every call
/// site. `count` is the inventory length indexed so far.
///
/// `carriers` keeps every position by the carrier key its declaration's identity encodes, and `enum_carriers` the first
/// position of each source enum's carrier name, over the first `enum_count` enums. Resolving a type reads them instead
/// of encoding the key of every declaration; rows appended since the last generation are read directly.
///
/// Open binder scopes are local to the defining Loaf while it places the selected generic callables. Detached
/// readers receive those placed products and only reopen the ordinary constructor tables.
#[derive(Clone, Debug, Default)]
pub struct ConstructorIndex {
    tables: Arc<ConstructorTables>,
    /// Checked type binders in scope while lowering an open native frame.
    pub(crate) binders: Arc<[String]>,
    /// Generic layouts and Self selected by this open frame, separate from the closed nominal tables.
    pub(crate) open_layouts: Arc<BTreeMap<String, String>>,
    /// Positions in the source-owned layout table, ambiguous names carry no position.
    pub(crate) open_layout_positions: Arc<BTreeMap<String, Option<usize>>>,
    pub(crate) open_self: Option<incan_mir_plan_native::PlanType>,
    /// Exact declaration paths an open frame can call without requesting a closed instance.
    pub(crate) open_callees: Arc<BTreeMap<CanonicalSymbolId, String>>,
    /// Checked declaration headers for inherent calls, independent of closed-specialization pruning.
    pub(crate) open_method_headers: Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_method_calls::Header>>>,
    /// Source-trait dispatch authorized by the checked slot identities in the defining library.
    pub(crate) open_trait_slots: Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_source_traits::NativeSourceSlot>>>,
    /// Checked field requirements admitted in the current source default with its own Self binder.
    pub(crate) open_trait_fields: Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_source_traits::NativeSourceField>>>,
    /// Exact checked primitive adapter payload and the borrow its implementation can use in place.
    pub(crate) open_primitive_receiver: Option<(CanonicalSymbolId, incan_mir_plan_native::PlanType)>,
    /// Original nominal field declarations shared by all applied layouts in the open unit.
    pub(crate) open_templates: Option<Arc<incan_semantics_core::body_ir::BodyIrModule>>,
    /// Actual native arguments while projecting one field of a generic nominal.
    pub(crate) layout_arguments: Arc<BTreeMap<String, incan_mir_plan_native::PlanType>>,
}

/// Nominal identity tables shared by closed frames and by each open frame's binder scope.
#[derive(Clone, Debug, Default)]
pub struct ConstructorTables {
    pub owners: HashMap<String, usize>,
    pub generic_owners: HashMap<String, usize>,
    pub generic_arities: HashMap<String, usize>,
    pub named: BTreeMap<String, Vec<usize>>,
    pub carriers: HashMap<String, Vec<usize>>,
    pub enum_carriers: HashMap<String, usize>,
    pub enum_count: usize,
    pub source_files: BTreeMap<String, String>,
    pub package_versions: BTreeMap<String, String>,
    pub validated_constructors: BTreeSet<CanonicalSymbolId>,
    pub count: usize,
    /// Immutable argument authority for this unit generation, shared by every later frame discovery pass.
    pub(crate) argument_sources: Option<Arc<BTreeMap<String, CanonicalSymbolId>>>,
}

impl Deref for ConstructorIndex {
    type Target = ConstructorTables;

    /// Share the same layout positions across native frames.
    fn deref(&self) -> &Self::Target {
        &self.tables
    }
}

impl DerefMut for ConstructorIndex {
    /// Fork layout tables only when the unit appends to a shared generation.
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.tables)
    }
}

/// Index each retained constructor once, preserving independent all-row and generic-row first-match order.
pub fn constructor_index(declarations: &[NominalDeclaration]) -> ConstructorIndex {
    let mut constructors = ConstructorIndex::default();
    extend_constructor_index(&mut constructors, declarations);
    constructors
}

/// Index retained constructors and copy authenticated module files and package selections once for plan facts.
pub fn constructor_index_with_packages(
    declarations: &[NominalDeclaration],
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
) -> ConstructorIndex {
    let mut constructors = constructor_index(declarations);
    constructors.source_files = source_files.clone();
    constructors.package_versions = package_versions.clone();
    constructors
}

/// Index the positions appended since the last generation. The indexed rows must be an unchanged prefix of
/// `declarations`; earlier first matches keep their positions, so the result equals a rebuild.
pub fn extend_constructor_index(constructors: &mut ConstructorIndex, declarations: &[NominalDeclaration]) {
    for (position, declaration) in declarations.iter().enumerate().skip(constructors.count) {
        let base = declaration.template_carrier_name();
        constructors.owners.entry(base.clone()).or_insert(position);
        if declaration.type_parameter_count != 0 {
            constructors.generic_owners.entry(base.clone()).or_insert(position);
            constructors
                .generic_arities
                .entry(base)
                .or_insert(declaration.type_parameter_count);
        }
        constructors
            .named
            .entry(declaration.name.clone())
            .or_default()
            .push(position);
        if let Some(key) = nominal_carrier_key(&declaration.canonical) {
            constructors.carriers.entry(key).or_default().push(position);
        }
        if let Some(contract) = &declaration.validated_constructor {
            constructors.validated_constructors.insert(contract.constructor.clone());
        }
    }
    constructors.count = declarations.len();
}

/// Index the source enums appended since the last generation by carrier name, keeping each name's first position and
/// a generic enum's arity. The indexed rows must be an unchanged prefix of `declarations`.
pub fn extend_enum_index(constructors: &mut ConstructorIndex, declarations: &[EnumDeclaration]) {
    for (position, declaration) in declarations.iter().enumerate().skip(constructors.enum_count) {
        constructors
            .enum_carriers
            .entry(declaration.carrier_name())
            .or_insert(position);
        if !declaration.type_parameters.is_empty() {
            constructors
                .generic_arities
                .entry(declaration.carrier_name())
                .or_insert(declaration.type_parameters.len());
        }
    }
    constructors.enum_count = declarations.len();
}

#[cfg(test)]
thread_local! {
    static DECLARATION_ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The number of declarations this test thread's lookups read because no index covered them.
#[cfg(test)]
pub(crate) fn declaration_rows_read() -> usize {
    DECLARATION_ROWS_READ.with(std::cell::Cell::get)
}

/// Every position in `declarations` whose identity encodes the carrier key `key`, in table order.
pub fn carrier_positions(
    constructors: &ConstructorIndex,
    declarations: &[NominalDeclaration],
    key: &str,
) -> impl Iterator<Item = usize> {
    let encodes =
        move |position: &usize| nominal_carrier_key(&declarations[*position].canonical).as_deref() == Some(key);
    let listed = constructors.carriers.get(key).into_iter().flatten().copied();
    indexed_positions(listed, constructors.count, declarations.len(), encodes)
}

/// Every position in `declarations` whose declaration is named `name`, in table order.
pub fn declared_positions(
    constructors: &ConstructorIndex,
    declarations: &[NominalDeclaration],
    name: &str,
) -> impl Iterator<Item = usize> {
    let named = move |position: &usize| declarations[*position].name == name;
    let listed = constructors.named.get(name).into_iter().flatten().copied();
    indexed_positions(listed, constructors.count, declarations.len(), named)
}

/// The indexed positions within a table of `length` rows, then each row after the `indexed` prefix `answers` admits.
fn indexed_positions(
    listed: impl IntoIterator<Item = usize>,
    indexed: usize,
    length: usize,
    answers: impl Fn(&usize) -> bool,
) -> impl Iterator<Item = usize> {
    let unlisted = (indexed..length).filter(move |position| {
        #[cfg(test)]
        DECLARATION_ROWS_READ.with(|count| count.set(count.get() + 1));
        answers(position)
    });
    let listed = listed.into_iter().filter(move |position| *position < length);
    listed.chain(unlisted)
}

/// The first of `declarations` a value of carrier `name` is, if it is a source enum.
pub fn enum_position(constructors: &ConstructorIndex, declarations: &[EnumDeclaration], name: &str) -> Option<usize> {
    let named = |position: &usize| declarations[*position].carrier_name() == name;
    let listed = constructors.enum_carriers.get(name).copied();
    indexed_positions(listed, constructors.enum_count, declarations.len(), named).next()
}

/// Retain source-template arities beside specialized layout positions without copying invalid template indices.
pub fn extend_generic_constructor_arities(constructors: &mut ConstructorIndex, templates: &ConstructorIndex) {
    for (base, arity) in &templates.generic_arities {
        constructors.generic_arities.entry(base.clone()).or_insert(*arity);
    }
}

/// Return layout constructors carrying compact source-template arities without copying template positions.
pub fn with_generic_constructor_arities(
    mut constructors: ConstructorIndex,
    templates: &ConstructorIndex,
) -> ConstructorIndex {
    extend_generic_constructor_arities(&mut constructors, templates);
    constructors
}

/// Add authenticated module provenance and package selections discovered with resolved runtime declarations.
pub fn extend_constructor_authority(
    constructors: &mut ConstructorIndex,
    source_files: &BTreeMap<String, String>,
    package_versions: &BTreeMap<String, String>,
) {
    for (module, file) in source_files {
        constructors.source_files.insert(module.clone(), file.clone());
    }
    for (package, version) in package_versions {
        constructors.package_versions.insert(package.clone(), version.clone());
    }
}

/// Every indexed position whose declaration has this name, in table order.
pub fn named_positions(constructors: &ConstructorIndex, name: &str) -> Vec<usize> {
    constructors.named.get(name).cloned().unwrap_or_default()
}

/// Authenticate Rust-owned layouts independently of source Loaf artifacts that also have a native item.
pub fn native_owner(declaration: &NominalDeclaration) -> bool {
    matches!(declaration.canonical.origin, SymbolOrigin::RustCrate(_))
}

/// Checked source carrier authority retained by one unit generation and shared by its discovery passes.
///
/// Nominal and enum layouts require their checked self-binding. Fieldless and value enum rows carry their owner
/// directly; expanded aliases lend only checked target bindings, never the alias owner. Trait tokens already carry
/// their canonical identity and need no carrier binding. The constructor tables own the inventory; discovery
/// worklists share it until they finish. It copies each small canonical identity once, without retaining executable
/// payloads or flattening checked scopes.
pub fn argument_identity_index(module: &BodyIrModule) -> Result<BTreeMap<String, CanonicalSymbolId>, String> {
    let mut identities = BTreeMap::new();

    // ---- Layout owners with independent checked scopes ----
    for (owner, scope) in module
        .nominal_declarations
        .iter()
        .map(|row| (&row.canonical, &row.named_type_identities))
        .chain(
            module
                .enum_declarations
                .iter()
                .map(|row| (&row.canonical, &row.named_type_identities)),
        )
    {
        if let Some(key) = nominal_carrier_key(owner)
            && let Some(checked) = scope.get(&key)
        {
            if checked != owner {
                return Err("closed nominal argument has conflicting checked identity".into());
            }
            retain_argument_identity(&mut identities, key, checked)?;
        }
    }

    // ---- Scalar enum inventories retain canonical owners directly ----
    for owner in module
        .fieldless_enum_declarations
        .iter()
        .map(|row| &row.canonical)
        .chain(module.value_enum_declarations.iter().map(|row| &row.canonical))
    {
        if let Some(key) = nominal_carrier_key(owner) {
            retain_argument_identity(&mut identities, key, owner)?;
        }
    }

    // ---- Expanded aliases retain target authority without introducing another owner ----
    for alias in &module.type_alias_declarations {
        let mut names = Vec::new();
        carrier_names(&alias.ty, &mut names);
        for name in names {
            if let Some(owner) = alias.named_type_identities.get(&name) {
                retain_argument_identity(&mut identities, name, owner)?;
            }
        }
    }
    Ok(identities)
}

/// Retain a unit generation's argument authority before its source context drops unrelated declaration tables.
/// Continued inputs extend the same inventory through the common conflict check; readers share its immutable map.
pub(crate) fn extend_argument_sources(
    constructors: &mut ConstructorIndex,
    module: &BodyIrModule,
) -> Result<(), String> {
    let added = argument_identity_index(module)?;
    if let Some(known) = &constructors.argument_sources {
        let mut missing = false;
        for (name, owner) in &added {
            match known.get(name) {
                Some(previous) if previous != owner => {
                    return Err("closed nominal argument has conflicting checked identity".into());
                }
                Some(_) => {}
                None => missing = true,
            }
        }
        if !missing {
            return Ok(());
        }
    }
    if let Some(known) = &mut constructors.argument_sources {
        let known = Arc::make_mut(known);
        for (name, owner) in added {
            known.entry(name).or_insert(owner);
        }
    } else {
        constructors.argument_sources = Some(Arc::new(added));
    }
    Ok(())
}

/// Share indexed unit authority; isolated declaration-worklist tests can construct the same inventory directly.
pub(crate) fn argument_sources(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
) -> Result<Arc<BTreeMap<String, CanonicalSymbolId>>, String> {
    match &constructors.argument_sources {
        Some(inventory) => Ok(Arc::clone(inventory)),
        None => Ok(Arc::new(argument_identity_index(module)?)),
    }
}

/// Refuse conflicting authority from any declaration table before publishing a carrier binding.
fn retain_argument_identity(
    identities: &mut BTreeMap<String, CanonicalSymbolId>,
    name: String,
    owner: &CanonicalSymbolId,
) -> Result<(), String> {
    if nominal_carrier_key(owner).as_ref() != Some(&name) || identities.get(&name).is_some_and(|known| known != owner) {
        return Err("closed nominal argument has conflicting checked identity".into());
    }
    identities.entry(name).or_insert_with(|| owner.clone());
    Ok(())
}

/// Select only the authenticated carriers named by one complete closed application, including nested arguments.
/// Missing evidence stays absent so the strict layout witness refuses it; generated carrier text grants nothing.
pub fn argument_identities(
    inventory: &BTreeMap<String, CanonicalSymbolId>,
    arguments: &[IncanType],
) -> BTreeMap<String, CanonicalSymbolId> {
    let mut names = Vec::new();
    for argument in arguments {
        carrier_names(argument, &mut names);
    }
    let mut identities = BTreeMap::new();
    for name in names {
        if let Some(owner) = inventory.get(&name) {
            identities.entry(name).or_insert_with(|| owner.clone());
        }
    }
    identities
}

/// Collect every source carrier key a type names, in written order.
fn carrier_names(ty: &IncanType, names: &mut Vec<String>) {
    match ty {
        IncanType::Named(name) if name.starts_with(NOMINAL_CARRIER_KEY_PREFIX) => names.push(name.clone()),
        IncanType::Generic { base, args } => {
            if base.starts_with(NOMINAL_CARRIER_KEY_PREFIX) {
                names.push(base.clone());
            }
            for argument in args {
                carrier_names(argument, names);
            }
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                carrier_names(&parameter.ty, names);
            }
            carrier_names(return_type, names);
        }
        IncanType::TypeToken(inner) | IncanType::Ref(inner) | IncanType::RefMut(inner) => carrier_names(inner, names),
        IncanType::Tuple(items) => {
            for item in items {
                carrier_names(item, names);
            }
        }
        IncanType::NativeArray { element, .. } => carrier_names(element, names),
        IncanType::NativePointer { pointee, .. } => carrier_names(pointee, names),
        _ => {}
    }
}

/// Close authenticated native arguments by erasing metadata absent from native callable storage.
///
/// Source instance symbols and checked callable types retain parameter names, defaults and partial presets. A Rust
/// function pointer or erased owned callable has none of those fields. Passing modes and nested source nominal
/// identities remain intact, so this representation boundary grants no semantic type compatibility or coercion.
pub fn representation_arguments(
    declarations: &[NominalDeclaration],
    constructors: &ConstructorIndex,
    arguments: &[IncanType],
) -> Vec<IncanType> {
    representation_types(declarations, constructors, arguments)
}

/// Erase callable binding metadata from each type in order, as `representation_type` does for one.
fn representation_types(
    declarations: &[NominalDeclaration],
    constructors: &ConstructorIndex,
    types: &[IncanType],
) -> Vec<IncanType> {
    types
        .iter()
        .map(|ty| representation_type(declarations, constructors, ty))
        .collect()
}

/// Erase callable binding metadata recursively while retaining distinct authored nominal instantiations.
fn representation_type(
    declarations: &[NominalDeclaration],
    constructors: &ConstructorIndex,
    ty: &IncanType,
) -> IncanType {
    let close = |inner: &IncanType| representation_type(declarations, constructors, inner);
    match ty {
        IncanType::Function { params, return_type } => {
            let retained = params
                .iter()
                .map(|parameter| IncanCallableParam {
                    name: None,
                    ty: close(&parameter.ty),
                    kind: parameter.kind,
                    has_default: false,
                    is_partial_preset: false,
                    is_mut: parameter.is_mut,
                    native_owned: parameter.native_owned,
                    input_access: parameter.input_access,
                })
                .collect();
            function_type(retained, close(return_type))
        }
        IncanType::Generic { base, args } => {
            if retains_source_arguments(declarations, constructors, base) {
                return ty.clone();
            }
            generic(base.clone(), representation_types(declarations, constructors, args))
        }
        IncanType::Tuple(elements) => IncanType::Tuple(representation_types(declarations, constructors, elements)),
        IncanType::Ref(inner) => IncanType::Ref(Box::new(close(inner))),
        IncanType::RefMut(inner) => IncanType::RefMut(Box::new(close(inner))),
        IncanType::TypeToken(inner) => IncanType::TypeToken(Box::new(close(inner))),
        IncanType::NativeArray { element, length } => native_array_type(close(element), *length),
        IncanType::NativePointer { mutable, pointee } => IncanType::NativePointer {
            mutable: *mutable,
            pointee: Box::new(close(pointee)),
        },
        _ => ty.clone(),
    }
}

/// Normalize only authenticated native or registry constructors; unknown source enum carriers stay exact.
fn retains_source_arguments(declarations: &[NominalDeclaration], constructors: &ConstructorIndex, base: &str) -> bool {
    if let Some(position) = constructors.owners.get(base) {
        return !native_owner(&declarations[*position]);
    }
    if matches!(
        base,
        OWNED_CALLABLE_STORAGE
            | incan_semantics_core::MUTABLE_CALLABLE_STORAGE
            | incan_semantics_core::BORROWING_CALLABLE_STORAGE
    ) {
        return false;
    }
    collection_type(base).is_none()
}
