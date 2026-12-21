//! Selected owner projections for the Incan checker-record codec. This is a bootstrap conversion, not a store.

mod artifact_admission;
mod call_artifacts_generated;
mod diagnostics;
mod function_calls;
pub(in crate::typechecker) mod imported_members;
mod input_flow;
mod inputs;
mod local_restore;
pub(in crate::typechecker) mod module_members;
mod mutation;
mod native_types;
mod owner_records;
mod ownership;
mod placement;
mod protocol_artifacts_generated;
mod rust_artifact_admission;
mod rust_members;
mod scope_layout;
pub(in crate::typechecker) use scope_layout::CallableScopeLayout;
mod rust_artifacts_generated;
mod types;
mod value_uses;
use diagnostics::{project_diagnostics, read_diagnostic};
use local_restore::{restore_local, restore_reflections};
mod unsupported;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::super::canonical_nodes::{NodeBindingError, SemanticNodeAnchor, SemanticNodeBindings, callable_params};
use super::super::diagnostic_values::DiagnosticPositions;
use super::super::type_info::{RustCheckedEnum, RustCheckedLayout};
use super::{BodyCheckInput, BodyLocal, CheckedBodyView, LocalOwnerKind, TypeChecker};
use crate::ast::{Program, Span};

use incan_semantics_core::stable_identity::StableDeclarationContext;
use incan_semantics_core::stable_identity::{StableDeclarationId, StableDeclarationLocation};
use incan_semantics_core::{CanonicalSymbolId, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace};
use types::{next, parameter_fields, read_bool, read_parameters, read_type, type_fields};

mod fixtures;
mod projections;

#[cfg(test)]
use fixtures::{admitted_row, fixture};
use fixtures::{default_writers, local_fields};
pub(crate) use fixtures::{
    fixture_record, produce_closed_declaration, produce_final_record, produce_local_record, verify_fixture,
};
#[cfg(test)]
pub(crate) use fixtures::{selected_declaration_survives_local_projection, verify_fixture_with_loaves};
use projections::{
    encode_final, final_type_values, project_calls, project_expressions, project_references, project_reflections,
    span_of,
};
pub(crate) use projections::{produce_declaration, produce_final};

/// The positional rows one projection writes. No field family carries a signature reflection.
pub(crate) type Rows = Vec<Vec<String>>;

/// One record's transient native form: its rows and its typed signature reflections beside them. The Incan schema
/// owns their versioned encoding.
pub(crate) type Fields = internal_models_native::CheckerFields;

/// Emit one pending record from the direct body-check boundary. The native adapter carries only owner/root/profile
/// metadata and canonical field primitives; the Incan schema assigns and validates the closed family tag.
fn produce_local(
    checker: &TypeChecker,
    program: &Program,
    owner: Span,
    local: &BodyLocal,
) -> Result<Fields, NodeBindingError> {
    let positions = Positions::for_local(checker, program, owner, local)?;
    if positions.scopes.is_none() {
        return Err(NodeBindingError::Unsupported("callable scope allocation"));
    }
    let Fields {
        rows: mut fields,
        reflections,
    } = local_fields(&positions, local)?;
    for (kind, slots, writer) in [
        ("error", &local.diagnostic_slots, &checker.errors),
        ("warning", &local.warning_slots, &checker.warnings),
    ] {
        for (index, slot) in slots.iter().enumerate() {
            let value = writer.get(*slot).ok_or(NodeBindingError::MissingNode)?;
            fields.push(diagnostics::diagnostic_row(&positions, value, kind, index)?);
        }
    }
    fields.push(vec!["status".into(), String::new(), "pending".into(), "true".into()]);
    fields.sort();
    fields.insert(
        0,
        vec![
            "header".into(),
            positions.nodes.owner().render_compact(),
            positions.nodes.root().to_owned(),
            crate::checker_records::GRAPH_BODY_RECORD_PROFILE.into(),
        ],
    );
    Ok(Fields {
        rows: fields,
        reflections,
    })
}

impl TypeChecker {
    /// Restore one selected declaration value through current coordinates, publish its own final facts and enqueue
    /// it for ordinary settlement. This adapter performs no declaration validation or default checking.
    pub(super) fn reuse_declaration_record(
        &mut self,
        current: &mut DiagnosticPositions<'_>,
        owner: Span,
    ) -> Result<bool, NodeBindingError> {
        let program = current.program();
        let Some(fields) = self.callable_declaration_reuse.remove(&owner) else {
            return Ok(false);
        };
        let positions = Positions::new(self, program, owner, true)?;
        let restored = restore(self, &positions, current, owner, &fields)?;
        let binding = restored.binding.ok_or(NodeBindingError::MissingOwner)?;
        if self.declaration_view().callable(owner) != Some(&binding)
            || restored.defaults != default_writers(self, program, owner)?
        {
            return Err(NodeBindingError::BaselineDifference("declaration inputs".into()));
        }
        let local = &restored.view.local;
        if !self.recorded_mut_arguments_hold(&local.mutation, &local.expressions) {
            return Err(NodeBindingError::BaselineDifference("mut argument inputs".into()));
        }
        if !self.recorded_type_answers_hold(&local.protocols) {
            return Err(NodeBindingError::BaselineDifference("value type inputs".into()));
        }
        let identity = binding.identity.as_ref().ok_or(NodeBindingError::MissingOwner)?;
        self.reuse_checked_declaration(Arc::new(restored.view), current)
            .map_err(|_| NodeBindingError::ChangedBody)?;
        self.type_info.rust.checked_layouts.extend(restored.rust_layouts);
        self.type_info.rust.checked_enums.extend(restored.rust_enums);
        match restored.ownership {
            Some(contract) => {
                self.type_info
                    .declarations
                    .ownership_contracts
                    .insert(identity.clone(), contract);
            }
            None => {
                self.type_info.declarations.ownership_contracts.remove(identity);
            }
        }
        self.type_info
            .expressions
            .body_ir_expr_types
            .extend(restored.final_types.expressions);
        self.type_info
            .expressions
            .body_ir_binding_types
            .extend(restored.final_types.bindings);
        self.selected_declaration_records.insert(owner, fields);
        Ok(true)
    }
}

/// Current checker-owned sources of record positions, indexed at their publication boundaries.
#[derive(Default)]
pub(in crate::typechecker) struct RecordIndexes {
    /// Pending lexical outputs, in the same vector that controls settlement order.
    pub(in crate::typechecker) pending: HashMap<(Span, LocalOwnerKind), usize>,
    /// Stable keys for the declaration-owned nominal and native maps.
    pub(in crate::typechecker) types: BTreeMap<String, CanonicalSymbolId>,
    /// Checked source signatures by their stable keys. These indexes are separate from serialized checker facts.
    pub(in crate::typechecker) source: BTreeMap<String, CanonicalSymbolId>,
    /// Declarations that bodies reach through a module's name, which no import binds, by their stable keys.
    pub(in crate::typechecker) module_members: BTreeMap<String, module_members::ModuleMember>,
}

/// Owner-local handles can be queried by persisted key or by checked canonical identity.
#[derive(Default)]
struct OwnerIdentities {
    by_key: BTreeMap<String, CanonicalSymbolId>,
    by_identity: BTreeMap<CanonicalSymbolId, std::collections::BTreeSet<String>>,
}

impl OwnerIdentities {
    /// Iterate owner-local handles for the generated Rust artifact fixture.
    #[cfg(test)]
    fn values(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.by_key.values()
    }

    /// Install one owner-local handle, updating the reverse lookup when a later binding takes its key.
    fn insert(&mut self, key: String, canonical: CanonicalSymbolId) -> Option<CanonicalSymbolId> {
        let prior = self.by_key.insert(key.clone(), canonical.clone());
        if let Some(prior) = &prior
            && let std::collections::btree_map::Entry::Occupied(mut entry) = self.by_identity.entry(prior.clone())
        {
            entry.get_mut().remove(&key);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
        self.by_identity.entry(canonical).or_default().insert(key);
        prior
    }
}

/// Current coordinates and canonical activation handles, keyed by persisted semantic identity. No type, call or
/// diagnostic payload is retained here. The test sink may build these from a separate fresh checker baseline.
struct Positions<'a> {
    checker: &'a TypeChecker,
    bindings: PositionBindings,
}

/// Owned structural positions can be retained across the settlement that mutates the checker.
struct PositionBindings {
    origin: incan_semantics_core::SymbolOrigin,
    scopes: Option<CallableScopeLayout>,
    nodes: SemanticNodeBindings,
    owner: Span,
    identities: OwnerIdentities,
    caller: Option<super::super::type_info::CBindingRawCallOwner>,
    type_identities: BTreeMap<String, CanonicalSymbolId>,
    package_types: Arc<imported_members::PackageRecordBindings>,
}

impl std::ops::Deref for Positions<'_> {
    type Target = PositionBindings;

    /// Read the structural positions owned by this activation.
    fn deref(&self) -> &Self::Target {
        &self.bindings
    }
}

impl std::ops::DerefMut for Positions<'_> {
    /// Update lexical bindings while the ambient declaration authority is borrowed.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.bindings
    }
}

impl<'a> Positions<'a> {
    /// Select exactly one owner's syntax and current declaration/binding handles; never take semantic body tables.
    fn new(
        checker: &'a TypeChecker,
        program: &Program,
        owner: Span,
        declaration: bool,
    ) -> Result<Self, NodeBindingError> {
        let nodes = if declaration {
            SemanticNodeBindings::declaration(checker, program, owner)?
        } else {
            SemanticNodeBindings::new(checker, program, owner)?
        };
        Self::from_nodes(checker, program, owner, declaration, nodes)
    }

    /// Bind the compiler's current declaration and type identities only after an owner page is selected.
    fn from_nodes(
        checker: &'a TypeChecker,
        program: &Program,
        owner: Span,
        declaration: bool,
        nodes: SemanticNodeBindings,
    ) -> Result<Self, NodeBindingError> {
        let parameters = callable_params(checker, program, owner)?;
        let origin = checker.symbols.declaration_origin();
        let mut identities = OwnerIdentities::default();
        if let Some(binding) = checker.declaration_view().callable(owner)
            && let Some(canonical) = &binding.identity
        {
            identities.insert(nodes.owner().render_compact(), canonical.clone());
        }
        let package_types = checker
            .transitive_member_bindings
            .borrow_mut()
            .package_bindings(checker)
            .clone();
        let type_identities = nodes
            .physical_nodes()
            .values()
            .filter_map(|span| checker.type_info.expressions.expression_type_identities.get(span))
            .flat_map(|identities| identities.values())
            .filter_map(type_key)
            .filter(|(key, _)| !package_types.stable_types.contains_key(key))
            .collect();
        let nested = checker
            .checked_body(owner)
            .into_iter()
            .chain(checker.checked_declaration(owner))
            .filter(|view| !declaration || view.local.kind == LocalOwnerKind::Declaration)
            .flat_map(|view| view.local.nested.values());
        let raw = [LocalOwnerKind::Declaration, LocalOwnerKind::Body]
            .into_iter()
            .filter(|kind| !declaration || *kind == LocalOwnerKind::Declaration)
            .filter_map(|kind| {
                let index = checker.record_positions.pending.get(&(owner, kind))?;
                checker.body_checks.get(*index)
            })
            .flat_map(|input| input.local().nested.values());
        // Declaration records are restored before the function scope is entered. Mint the current activation's
        // parameter handles from the symbol table's next scope index so stored nested identities bind without
        // running annotation/default checking or creating the scope early.
        let declaration_bindings = parameters
            .iter()
            .map(|parameter| {
                checker
                    .symbols
                    .record_parameter(parameter.span, &origin)
                    .cloned()
                    .unwrap_or_else(|| CanonicalSymbolId {
                        namespace: SymbolNamespace::OrdinaryLexical,
                        origin: origin.clone(),
                        declaration_name: parameter.node.name.clone(),
                        kind: SemanticSourceTargetKind::Parameter,
                        scope_discriminant: Some(ScopeDiscriminant(checker.symbols.next_scope_index())),
                        declaration_span: parameter.span,
                    })
            })
            .collect::<Vec<_>>();
        // Real checked locals, when present, replace the pre-scope parameter handles under the same stable key.
        for (canonical, stable) in nodes.binding_identities(declaration_bindings.iter().chain(nested).chain(raw))? {
            identities.insert(stable.render_compact(), canonical);
        }
        let caller = checker.callable_source_function(program, owner).map(|function| {
            super::super::type_info::CBindingRawCallOwner {
                name: function.name.clone(),
                visibility: function.visibility,
                declaration_span: owner,
            }
        });
        Ok(Self {
            checker,
            bindings: PositionBindings {
                origin,
                scopes: if declaration {
                    None
                } else {
                    checker.callable_scope_layouts.get(&owner).cloned()
                },
                nodes,
                owner,
                identities,
                caller,
                type_identities,
                package_types,
            },
        })
    }

    /// Bind one fresh local output's lexical identities without publishing it into the checker's pending queue.
    fn for_local(
        checker: &'a TypeChecker,
        program: &Program,
        owner: Span,
        local: &BodyLocal,
    ) -> Result<Self, NodeBindingError> {
        let mut positions = Self::new(checker, program, owner, false)?;
        for (canonical, stable) in positions.nodes.binding_identities(local.nested.values())? {
            positions.identities.insert(stable.render_compact(), canonical);
        }
        for canonical in local
            .expressions
            .expression_type_identities
            .values()
            .flat_map(|identities| identities.values())
        {
            if let Some(stable) = StableDeclarationId::from_canonical(canonical, None, None) {
                positions
                    .type_identities
                    .insert(stable.render_compact(), canonical.clone());
            }
        }
        let requested = local
            .references
            .stable_declaration_contexts
            .iter()
            .filter_map(|(site, context)| {
                let member = local.references.resolved_identities.get(site)?;
                let key = positions.contextual_identity(member, context).ok()?;
                (positions.bound_identity(&key) != Some(member))
                    .then(|| (context.owner.clone(), member.declaration_name.as_str(), key))
            });
        let requested = imported_members::MemberRequests::from_requests(requested);
        imported_members::bind_transitive_owners(checker, &mut positions, requested)?;
        imported_members::bind_generated(&mut positions, &local.calls.compiler_generated_member_identities)?;
        Ok(positions)
    }

    /// Bind opaque nested identities from one authenticated local value to this revision's structural declaration
    /// nodes. Module declarations and parameters retain their ordinary collected identities; only body-local
    /// declarations receive activation-private handles, which are mapped back to their persisted stable identities.
    fn for_decoded_local(
        checker: &'a TypeChecker,
        program: &Program,
        owner: Span,
        nodes: SemanticNodeBindings,
        fields: &Fields,
        active: bool,
    ) -> Result<Self, NodeBindingError> {
        let mut positions = Self::from_nodes(checker, program, owner, false, nodes)?;
        imported_members::bind_transitive(checker, &mut positions, &fields.rows)?;
        let generated = artifact_admission::recorded_generated_members(&positions, &fields.rows)?;
        imported_members::bind_generated(&mut positions, &generated)?;
        let layout = CallableScopeLayout::decode(&checker.symbols, &fields.rows, active)?
            .ok_or_else(|| NodeBindingError::InvalidField("callable scope allocation is missing".into()))?;
        let mut nested = Vec::new();
        for row in &fields.rows {
            if row.len() < 3 || row[0] != "binding" || row[2] != "declaration" {
                continue;
            }
            let span = positions.span(&row[1])?;
            let (kind, name) = persisted_nested_binding(positions.nodes.owner(), &row[3])?;
            let canonical = CanonicalSymbolId {
                namespace: SymbolNamespace::OrdinaryLexical,
                origin: checker.symbols.declaration_origin(),
                declaration_name: name,
                kind,
                scope_discriminant: Some(ScopeDiscriminant(
                    layout.binding_scope(
                        row.get(4)
                            .ok_or_else(|| NodeBindingError::InvalidField("binding has no scope ordinal".into()))?,
                    )?,
                )),
                declaration_span: span,
            };
            nested.push((&row[3], canonical));
        }
        positions.scopes = Some(layout);
        // The same structural grouping as the writer authenticates each kind, owner and collision ordinal.
        let bound = positions
            .nodes
            .binding_identities(nested.iter().map(|(_, symbol)| symbol))?;
        for (persisted, canonical) in nested {
            if bound
                .get(&canonical)
                .is_none_or(|stable| stable.render_compact() != *persisted)
            {
                return Err(NodeBindingError::InvalidField("nested declaration identity".into()));
            }
            if positions.identities.insert(persisted.clone(), canonical).is_some() {
                return Err(NodeBindingError::InvalidField(
                    "duplicate nested declaration identity".into(),
                ));
            }
        }
        Ok(positions)
    }

    /// A position-free checker result can remain reusable after its native executable references have moved.
    /// Bind the native frame to the current owner's entire syntax geometry, checked type providers, and the exact
    /// reference, nested, and write handles settled for that owner. Hash ordered typed bytes, including scope IDs.
    fn physical_inputs_in(
        &self,
        facts: &crate::typechecker::TypeCheckInfo,
        local: &BodyLocal,
        records: [&Fields; 3],
        placement: Option<&placement::Placement>,
    ) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        let span = |current: &Span| match placement {
            Some(layout) => layout.prior_span(*current),
            None => Some(*current),
        };
        let target = |current| match placement {
            Some(layout) => layout.prior_target(current),
            None => current,
        };
        let references = local
            .references
            .resolved_identities
            .iter()
            .map(|(here, id)| Some((span(here)?, target(id))))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let writes = local
            .references
            .resolved_write_identities
            .iter()
            .map(|((here, name), id)| Some(((span(here)?, name), target(id))))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let types = local
            .expressions
            .expression_type_identities
            .iter()
            .map(|(here, ty)| Some((span(here)?, ty)))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let contexts = local
            .references
            .stable_declaration_contexts
            .iter()
            .map(|(here, context)| Some((span(here)?, (target(&context.owner), context.binding_ordinal))))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let nested = placement::nested_bindings(local, placement)?;
        let constants = constant_witnesses(facts, local, placement);
        // The checked record codecs read persisted handles from complete cells. Type payloads also carry lexical
        // spellings, so bind their current checked aliases where present. The read sets are derived from the owner
        // records, independent of other declarations the checker happened to load in this activation.
        // A nominal can also be listed as an ordinary declaration. Witness an equal binding only once.
        let mut handles = BTreeMap::new();
        let mut type_handles = BTreeMap::new();
        let mut type_names = BTreeMap::new();
        for cell in records.iter().flat_map(|fields| fields.rows.iter()).flatten() {
            let name = cell.as_str();
            let type_identity = self.bound_type(name);
            if let Some(identity) = self.bound_identity(name)
                && Some(identity) != type_identity
            {
                handles.insert(name, target(identity));
            }
            if let Some(identity) = type_identity {
                type_handles.insert(name, target(identity));
            }
            if let Some(resolved) = facts
                .declarations
                .named_type_identities
                .get(name)
                .or_else(|| facts.declarations.body_ir_native_type_identities.get(name))
                .or_else(|| {
                    facts
                        .declarations
                        .qualified_type_references
                        .get(name)
                        .map(|entry| &entry.identity)
                })
            {
                type_names.insert(name, target(resolved));
            }
        }
        // A contextual reference already binds the stable member to its checked nominal and physical declaration.
        // A matching entry from the ambient symbol table adds no input. Keep a differing binding in the witness.
        for (here, context) in &local.references.stable_declaration_contexts {
            if let Some(member) = local.references.resolved_identities.get(here)
                && let Ok(key) = self.contextual_identity(member, context)
                && self.bound_identity(&key) == Some(member)
            {
                handles.remove(key.as_str());
            }
        }
        // The store adds the family's selector to each native header and can return canonical rows in codec order.
        // Hash the completed products' logical rows and node-ordered reflections in their fixed
        // declaration/local/final order.
        let values = records.map(|fields| {
            let mut rows = fields.rows.iter().skip(1).collect::<Vec<_>>();
            rows.sort_unstable();
            (rows, &fields.reflections)
        });
        let bytes = postcard::to_allocvec(&(
            self.nodes.root(),
            placement.map_or_else(|| self.nodes.physical_nodes(), |layout| layout.nodes()),
            values,
            handles,
            type_handles,
            type_names,
            nested,
            references,
            writes,
            types,
            contexts,
            constants,
        ))
        .ok()?;
        Some(Sha256::digest(bytes).into())
    }

    /// Choose the established first stable key among the exact admitted lexical and published handles.
    fn identity_key(&self, canonical: &CanonicalSymbolId) -> Option<String> {
        let lexical = StableDeclarationId::from_canonical(canonical, None, None).map(|key| key.render_compact());
        let published = self
            .checker
            .declaration_view()
            .source_identity(canonical)
            .map(StableDeclarationId::render_compact);
        let member = self.checker.dependency_member_keys.get(canonical).cloned();
        self.identities
            .by_identity
            .get(canonical)
            .and_then(|keys| keys.first())
            .cloned()
            .into_iter()
            .chain(lexical)
            .chain(published)
            .chain(member)
            .filter(|key| self.bound_identity(key) == Some(canonical))
            .min()
    }

    /// Only a checked declaration or an explicitly admitted builtin can become a persistent reference.
    fn identity(&self, canonical: &CanonicalSymbolId) -> Result<String, NodeBindingError> {
        if let Some(key) = self.identity_key(canonical) {
            return Ok(key);
        }
        if canonical.origin == incan_semantics_core::SymbolOrigin::Builtin {
            return StableDeclarationId::from_canonical(canonical, None, None)
                .map(|stable| stable.render_compact())
                .ok_or(NodeBindingError::MissingOwner);
        }
        if let Some(key) = rust_members::variant_key(canonical)
            && rust_members::bound_variant(self.checker, &key).as_ref() == Some(canonical)
        {
            return Ok(key);
        }
        tracing::debug!(target: "incan::invocation", declaration = ?canonical, "unadmitted checker record reference");
        Err(NodeBindingError::Unsupported("unadmitted declaration reference"))
    }

    /// Bind a field that a place goes through. A Rust record's field has no declaration to bind: its key names the Rust
    /// type and the field.
    fn field_identity(&self, field: &CanonicalSymbolId) -> Result<String, NodeBindingError> {
        if matches!(field.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
            && let Some(stable) = StableDeclarationId::from_canonical(field, None, None)
        {
            let key = stable.render_compact();
            if rust_members::bound_field(self.checker, &key).as_ref() == Some(field) {
                return Ok(key);
            }
        }
        self.identity(field)
    }

    /// Bind a source read to a checked lexical target, a Rust import, or the Rust field checked at that occurrence.
    fn read_identity(&self, canonical: &CanonicalSymbolId, checked_field: bool) -> Result<String, NodeBindingError> {
        if matches!(canonical.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
            && let Some(stable) = StableDeclarationId::from_canonical(canonical, None, None)
        {
            let key = stable.render_compact();
            if (canonical.kind == SemanticSourceTargetKind::Field && checked_field)
                || self.checker.symbols.record_rust_read(&key) == Some(canonical)
            {
                return Ok(key);
            }
        }
        self.identity(canonical)
    }

    /// Resolve a checked expression-type leaf through an admitted source/package identity or one imported Rust type.
    fn type_identity(&self, canonical: &CanonicalSymbolId) -> Result<String, NodeBindingError> {
        if let Some(key) = self.identity_key(canonical) {
            return Ok(key);
        }
        if let Some(stable) = StableDeclarationId::from_canonical(canonical, None, None) {
            let key = stable.render_compact();
            if self.bound_type(&key) == Some(canonical) {
                return Ok(key);
            }
        }
        Err(NodeBindingError::Unsupported("unadmitted expression type identity"))
    }

    /// Project one checked member through its exact declaring nominal instead of guessing from the member spelling.
    fn contextual_identity(
        &self,
        canonical: &CanonicalSymbolId,
        context: &incan_semantics_core::CanonicalStableDeclarationContext,
    ) -> Result<String, NodeBindingError> {
        self.member_identity(canonical, &context.owner, context.binding_ordinal)
    }

    /// The key a body record names a member by: the key its module's own check gave a method, which tells overloads
    /// of one name apart, else the member's name within its declaring nominal.
    fn member_identity(
        &self,
        member: &CanonicalSymbolId,
        owner: &CanonicalSymbolId,
        binding_ordinal: u32,
    ) -> Result<String, NodeBindingError> {
        imported_members::declared_key(self.checker, member, owner)
            .map_or_else(|| stable_member_identity(member, owner, binding_ordinal), Ok)
    }

    /// Resolve a checked local, dependency member, lexical declaration, or published source signature by exact key.
    fn bound_identity(&self, key: &str) -> Option<&CanonicalSymbolId> {
        self.identities
            .by_key
            .get(key)
            .or_else(|| self.checker.dependency_members_by_record_key.get(key))
            .or_else(|| self.checker.symbols.record_declaration(key))
            .or_else(|| self.checker.record_positions.source.get(key))
            .or_else(|| {
                self.checker
                    .record_positions
                    .module_members
                    .get(key)
                    .map(|member| &member.identity)
            })
    }

    /// Bind the independently admitted type handle used by an expression record or its physical input witness.
    fn bound_type(&self, key: &str) -> Option<&CanonicalSymbolId> {
        self.type_identities
            .get(key)
            .or_else(|| self.package_types.stable_types.get(key))
            .or_else(|| self.checker.record_positions.types.get(key))
            .or_else(|| self.checker.symbols.record_type(key, &self.origin))
    }

    /// Current scope indices and spans are supplied by this activation's binding map, never parsed from a key.
    fn canonical(&self, identity: &str) -> Result<CanonicalSymbolId, NodeBindingError> {
        self.bound_identity(identity)
            .cloned()
            .or_else(|| rust_members::bound_variant(self.checker, identity))
            .ok_or(NodeBindingError::MissingNode)
    }

    /// Rebind one record-carried type identity without admitting it as a callable or value reference.
    fn canonical_type(&self, identity: &str) -> Result<CanonicalSymbolId, NodeBindingError> {
        self.bound_identity(identity)
            .or_else(|| self.bound_type(identity))
            .cloned()
            .ok_or(NodeBindingError::MissingNode)
    }

    /// Bind a structural path only under the already authenticated selected owner/root.
    fn span(&self, path: &str) -> Result<Span, NodeBindingError> {
        self.nodes.resolve(&SemanticNodeAnchor {
            owner: self.nodes.owner().clone(),
            root: self.nodes.root().to_owned(),
            path: path.to_owned(),
        })
    }

    /// Return the selected owner's canonical structural path for owner-wide artifact rows.
    fn owner_path(&self) -> Result<String, NodeBindingError> {
        Ok(self.nodes.anchor(self.owner)?.path)
    }
}

/// The value witness of each const a body reads, keyed by the const's identity as the body's references are.
///
/// Body IR folds a const read into the const's value, so a checked body holds only while every const it reads keeps
/// its value: an imported const by its module's const declarations, a local const by its evaluated value. The read's
/// own identity cannot witness this: a same-length edit of another const it derives from leaves it unchanged (#3617).
fn constant_witnesses(
    facts: &crate::typechecker::TypeCheckInfo,
    local: &BodyLocal,
    placement: Option<&placement::Placement>,
) -> BTreeMap<String, String> {
    local
        .references
        .resolved_identities
        .values()
        .filter(|identity| identity.kind == SemanticSourceTargetKind::Const)
        .map(|identity| {
            let value = match facts.consts.dependency_const_witnesses.get(identity) {
                Some(witness) => format!("{witness:?}"),
                None => format!("{:?}", facts.const_value(&identity.declaration_name)),
            };
            let key = match placement {
                Some(layout) => layout.prior_target(identity),
                None => identity,
            };
            (format!("{key:?}"), value)
        })
        .collect()
}

/// Recover the lexical spelling and kind for a decoded binding. The caller verifies the complete stable identity
/// against the writer's current structural binding order before installing the handle.
fn persisted_nested_binding(
    owner: &StableDeclarationId,
    identity: &str,
) -> Result<(SemanticSourceTargetKind, String), NodeBindingError> {
    let refused = || NodeBindingError::InvalidField("nested declaration identity".into());
    let (tag, _) = identity.split_once(':').ok_or_else(refused)?;
    let kind = SemanticSourceTargetKind::from_kind_str(tag);
    let template = StableDeclarationId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: owner.origin.clone(),
        declaration_name: String::new(),
        kind,
        location: StableDeclarationLocation::ModuleLevel,
        signature: None,
    };
    let (name, _) = identity
        .strip_prefix(&template.render_compact())
        .and_then(|rest| rest.split_once("#in("))
        .ok_or_else(refused)?;
    Ok((template.kind, name.to_owned()))
}

/// Keep the reverse stable key of a checked nominal without depending on its lexical alias.
fn type_key(canonical: &CanonicalSymbolId) -> Option<(String, CanonicalSymbolId)> {
    let stable = StableDeclarationId::from_canonical(canonical, None, None)?;
    Some((stable.render_compact(), canonical.clone()))
}

impl TypeChecker {
    /// Index the named and native nominal tables at their publication, keeping native keys last.
    pub(in crate::typechecker) fn index_record_type_keys(&mut self) {
        let declarations = &self.type_info.declarations;
        self.record_positions.types = declarations
            .named_type_identities
            .values()
            .chain(declarations.body_ir_native_type_identities.values())
            .filter_map(type_key)
            .collect();
    }
}

/// Rebuild a selected owner solely from canonical fields and current position/identity bindings. The independently
/// checked current baseline supplies coordinates/handles only; no native fact payload is copied from it.
fn restore(
    checker: &TypeChecker,
    positions: &Positions,
    current: &mut DiagnosticPositions<'_>,
    owner: Span,
    fields: &Fields,
) -> Result<RestoredOwner, NodeBindingError> {
    let header = fields
        .rows
        .first()
        .filter(|header| header.len() == 5)
        .ok_or(NodeBindingError::MissingOwner)?;
    if header[0] != "header" || header[4] != crate::checker_records::GRAPH_BODY_RECORD_PROFILE {
        return Err(NodeBindingError::Unsupported("record profile"));
    }
    if header[1] != positions.nodes.owner().render_compact() {
        return Err(NodeBindingError::WrongOwner);
    }
    if header[2] != positions.nodes.root() {
        return Err(NodeBindingError::ChangedBody);
    }
    let kind = match header[3].as_str() {
        "declaration" => LocalOwnerKind::Declaration,
        "final" => LocalOwnerKind::Body,
        _ => return Err(NodeBindingError::Unsupported("record stage")),
    };
    let mut rebound = Rebinding {
        local: BodyLocal {
            owner,
            kind,
            ..BodyLocal::default()
        },
        ..Rebinding::default()
    };
    let mut previous: Option<&[String]> = None;
    for row in &fields.rows[1..] {
        if row.len() < 4 || previous.is_some_and(|previous| previous[..3] >= row[..3]) {
            return Err(NodeBindingError::InvalidField(
                "canonical ordering or field width".into(),
            ));
        }
        previous = Some(row);
        rebound
            .field(checker, current, positions, header, row)
            .map_err(|error| name_unbound_row(error, row))?;
    }
    restore_reflections(positions, &mut rebound.local, &fields.reflections)?;
    if rebound.shadowed_modes != positions.nodes.shadowed_modes() {
        return Err(NodeBindingError::BaselineDifference("shadowed ownership modes".into()));
    }
    if rebound.marked_callees != mutation::marked_callees(positions, &rebound.local, &rebound.mutation) {
        return Err(NodeBindingError::BaselineDifference("callee mut markers".into()));
    }
    // Native input calls are not recorded; rebuild them from the restored native calls, as the body proof built them.
    if !super::super::ownership_contracts::native::restore_native_input_calls(
        &mut rebound.local.protocols,
        &rebound.local.rust,
    ) {
        return Err(NodeBindingError::InvalidField("native invocation callee".into()));
    }
    function_calls::restore(positions, &mut rebound.local)?;
    rebound.finish(&header[3])
}

/// Name the row whose value nothing in this check binds, with its values.
fn name_unbound_row(error: NodeBindingError, row: &[String]) -> NodeBindingError {
    if error != NodeBindingError::MissingNode {
        return error;
    }
    let (family, node, selector, values) = (&row[0], &row[1], &row[2], row[3..].join(" "));
    NodeBindingError::InvalidField(format!(
        "family={family} node={node} selector={selector} values={values}"
    ))
}

/// Decode a pending owner through the current positions before mutating settlement state.
fn restore_pending(
    checker: &TypeChecker,
    current: &mut DiagnosticPositions<'_>,
    positions: &Positions,
    owner: Span,
    fields: &Fields,
) -> Result<Rebinding, NodeBindingError> {
    let header = fields
        .rows
        .first()
        .filter(|header| header.len() == 5)
        .ok_or(NodeBindingError::MissingOwner)?;
    if header[0] != "header"
        || header[1] != positions.nodes.owner().render_compact()
        || header[2] != positions.nodes.root()
        || header[3] != "local"
        || header[4] != crate::checker_records::GRAPH_BODY_RECORD_PROFILE
    {
        return Err(NodeBindingError::Unsupported("local record header"));
    }
    let mut restored = Rebinding::default();
    restored.local.owner = owner;
    restored.local.kind = LocalOwnerKind::Body;
    let mut previous: Option<&[String]> = None;
    let mut pending = false;
    for row in &fields.rows[1..] {
        if row.len() < 4 || previous.is_some_and(|previous| previous[..3] >= row[..3]) {
            return Err(NodeBindingError::InvalidField(
                "canonical ordering or field width".into(),
            ));
        }
        previous = Some(row);
        if row.len() == 4 && row[0] == "status" && row[1].is_empty() && row[2] == "pending" && row[3] == "true" {
            if pending {
                return Err(NodeBindingError::InvalidField("duplicate pending status".into()));
            }
            pending = true;
            continue;
        }
        if row[0] == "diagnostic" {
            restored.diagnostic(current, positions, row)?;
            continue;
        }
        restore_local(
            checker,
            positions,
            &mut restored.local,
            &mut restored.record_identities,
            row,
        )
        .map_err(|error| name_unbound_row(error, row))?;
    }
    if !pending {
        return Err(NodeBindingError::InvalidField("missing pending status".into()));
    }
    restore_reflections(positions, &mut restored.local, &fields.reflections)?;
    restored
        .local
        .mutation
        .restore_flow_graphs(&mut restored.local.protocols);
    function_calls::restore(positions, &mut restored.local)?;
    Ok(restored)
}

/// Transfer the validated pending witness and its diagnostics into the current settlement writers.
fn install_pending(
    checker: &mut TypeChecker,
    current: &mut DiagnosticPositions<'_>,
    restored: Rebinding,
) -> Result<BodyLocal, NodeBindingError> {
    let mut local = restored.local;
    for (kind, values, slots, writer) in [
        (
            "error",
            restored.diagnostics,
            &mut local.diagnostic_slots,
            &mut checker.errors,
        ),
        (
            "warning",
            restored.warnings,
            &mut local.warning_slots,
            &mut checker.warnings,
        ),
    ] {
        for value in ordered_diagnostics(values, kind)? {
            let diagnostic = current.render(&value).map_err(|_| NodeBindingError::MissingNode)?;
            slots.push(writer.len());
            writer.push(diagnostic);
        }
    }
    checker
        .type_info
        .rust
        .checked_layouts
        .extend(std::mem::take(&mut local.rust.checked_layouts));
    checker
        .type_info
        .rust
        .checked_enums
        .extend(std::mem::take(&mut local.rust.checked_enums));
    Ok(local)
}

/// Rebinding owns decoded native scratch only for this activation; persistent bytes and source lifetimes stay outside.
#[derive(Default)]
struct Rebinding {
    local: BodyLocal,
    /// Compiler-owned identities authenticated by preceding builtin method fields.
    record_identities: BTreeMap<String, CanonicalSymbolId>,
    diagnostics: BTreeMap<String, super::super::diagnostic_values::AnchoredDiagnostic>,
    warnings: BTreeMap<String, super::super::diagnostic_values::AnchoredDiagnostic>,
    mutation: super::super::ownership_contracts::mutation::RecordedMutation,
    status: Option<bool>,
    binding: Option<super::super::type_info::FunctionBindingInfo>,
    defaults: BTreeMap<Span, (Span, String)>,
    final_types: FinalTypes,
    ownership: Option<crate::ownership_metadata::CheckedOwnershipContract>,
    shadowed_modes: Vec<incan_lang::lang::types::ownership::OwnershipMode>,
    marked_callees: super::super::ownership_contracts::mutation::MarkedCallees,
}

impl Rebinding {
    /// Dispatch exactly one admitted field grammar. Unrecognized selectors never fall back to native source facts.
    fn field(
        &mut self,
        checker: &TypeChecker,
        current: &mut DiagnosticPositions<'_>,
        positions: &Positions,
        header: &[String],
        row: &[String],
    ) -> Result<(), NodeBindingError> {
        match row[0].as_str() {
            "status" if row[1].is_empty() && row[2] == "refused" && row.len() == 4 => {
                self.status = Some(row[3].parse::<bool>().map_err(|_| NodeBindingError::MissingNode)?)
            }
            "effect" if row[1].is_empty() && row[3] == "checked" && row.len() == 4 => {
                self.mutation.bodies.insert(positions.canonical(&row[2])?);
            }
            "mutation" if row[2] == "marked-callees" && row[1] == positions.nodes.anchor(self.local.owner)?.path => {
                self.marked_callees = mutation::read_marked_callees(positions, &row[3..])?;
            }
            "mutation" => mutation::restore(positions, &mut self.mutation, row)?,
            "ownership" if row[2] == "contract" => {
                if self.ownership.is_some() || row[1] != positions.nodes.anchor(self.local.owner)?.path {
                    return Err(NodeBindingError::MissingNode);
                }
                self.ownership = Some(ownership::read(positions, &row[3..])?);
            }
            "ownership" if row[2] == "shadowed" && row[1] == positions.nodes.anchor(self.local.owner)?.path => {
                self.shadowed_modes = ownership::read_shadowed(&row[3..])?;
            }
            "signature" if row[2] == "declaration" => self.signature(positions, header, row)?,
            "default" if row.len() == 4 && row[3] == header[1] => {
                let span = positions.span(&row[1])?;
                if self.defaults.insert(span, (self.local.owner, row[2].clone())).is_some() {
                    return Err(NodeBindingError::MissingNode);
                }
            }
            "final-type" => self.final_type(positions, row)?,
            "native-call" if row[1].is_empty() && row[2] == "empty" && row.len() == 4 && row[3] == "true" => {}
            "diagnostic" => self.diagnostic(current, positions, row)?,
            _ => restore_local(checker, positions, &mut self.local, &mut self.record_identities, row)?,
        }
        Ok(())
    }

    /// Restore declaration signatures from their canonical parameter/type primitives, not from the current binding.
    fn signature(&mut self, positions: &Positions, header: &[String], row: &[String]) -> Result<(), NodeBindingError> {
        if self.binding.is_some()
            || header[3] != "declaration"
            || row[1] != positions.nodes.anchor(self.local.owner)?.path
        {
            return Err(NodeBindingError::MissingNode);
        }
        let mut values = row[3..].iter();
        let is_async = next(&mut values)?
            .parse::<bool>()
            .map_err(|_| NodeBindingError::MissingNode)?;
        let params = read_parameters(&mut values)?;
        let return_type = read_type(&mut values)?;
        if values.next().is_some() {
            return Err(NodeBindingError::MissingNode);
        }
        self.binding = Some(super::super::type_info::FunctionBindingInfo {
            is_async,
            params,
            return_type,
            identity: Some(positions.canonical(&header[1])?),
        });
        Ok(())
    }

    /// Finalized own expression/binding values are separate from pending local checks and their original snapshots.
    fn final_type(&mut self, positions: &Positions, row: &[String]) -> Result<(), NodeBindingError> {
        let mut values = row[3..].iter();
        match row[2].as_str() {
            "expression" => {
                self.final_types
                    .expressions
                    .insert(positions.span(&row[1])?, read_type(&mut values)?);
            }
            "binding" if !row[1].is_empty() => {
                let canonical = positions.canonical(&row[1])?;
                self.final_types.bindings.insert(canonical, read_type(&mut values)?);
            }
            "empty" if row[1].is_empty() && row.len() == 4 && row[3] == "true" => {
                let _ = next(&mut values)?;
            }
            _ => return Err(NodeBindingError::MissingNode),
        }
        if values.next().is_some() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(())
    }

    /// Retain the legacy diagnostic order independently of canonical field sorting by structural path.
    fn diagnostic(
        &mut self,
        current: &mut DiagnosticPositions<'_>,
        positions: &Positions,
        row: &[String],
    ) -> Result<(), NodeBindingError> {
        let value = read_diagnostic(current, positions, row)?;
        let map = match row[2].split_once(':').map(|(kind, _)| kind) {
            Some("error") => &mut self.diagnostics,
            Some("warning") => &mut self.warnings,
            _ => return Err(NodeBindingError::MissingNode),
        };
        if map.insert(row[2].clone(), value).is_some() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(())
    }

    /// Finish one independently settled owner; pending producer values are never decoded by this adapter.
    fn finish(mut self, stage: &str) -> Result<RestoredOwner, NodeBindingError> {
        mutation::ordered_arguments(&mut self.mutation)?;
        self.local.mutation =
            super::super::ownership_contracts::mutation::MutationLocal::from_record_projection(self.mutation);
        self.local.mutation.restore_flow_graphs(&mut self.local.protocols);
        let diagnostics = ordered_diagnostics(self.diagnostics, "error")?;
        let warnings = ordered_diagnostics(self.warnings, "warning")?;
        let rust_layouts = std::mem::take(&mut self.local.rust.checked_layouts);
        let rust_enums = std::mem::take(&mut self.local.rust.checked_enums);
        let view = CheckedBodyView {
            effect_reads: self.local.mutation.accepted_effect_reads(),
            local: Arc::new(self.local),
            diagnostics,
            warnings,
            mutation: Vec::new(),
            dictionary: Vec::new(),
            open: Vec::new(),
        };
        if self.status != Some(view.is_refused()) || (stage == "declaration") != self.binding.is_some() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(RestoredOwner {
            view,
            rust_layouts,
            rust_enums,
            binding: self.binding,
            defaults: self.defaults,
            final_types: self.final_types,
            ownership: self.ownership,
        })
    }
}

/// Require contiguous canonical diagnostic indices before dropping their invocation-independent order keys.
fn ordered_diagnostics(
    values: BTreeMap<String, super::super::diagnostic_values::AnchoredDiagnostic>,
    kind: &str,
) -> Result<Vec<super::super::diagnostic_values::AnchoredDiagnostic>, NodeBindingError> {
    values
        .into_iter()
        .enumerate()
        .map(|(index, (key, value))| {
            if key != format!("{kind}:{index:08}") {
                return Err(NodeBindingError::MissingNode);
            }
            Ok(value)
        })
        .collect()
}

/// Decode the exact canonical component path emitted by the expression-record projection.
fn read_type_identity_path(path: &str) -> Result<Vec<usize>, NodeBindingError> {
    if path == "root" {
        return Ok(Vec::new());
    }
    let components = path.split('.').collect::<Vec<_>>();
    if components.is_empty() || components.len() > 32 {
        return Err(NodeBindingError::MissingNode);
    }
    components
        .into_iter()
        .map(|component| {
            let index = component.parse::<usize>().map_err(|_| NodeBindingError::MissingNode)?;
            if component != index.to_string() {
                return Err(NodeBindingError::MissingNode);
            }
            Ok(index)
        })
        .collect()
}

/// Decode one canonical nonnegative integer without accepting padded or signed spellings.
fn read_number(values: &mut std::slice::Iter<'_, String>) -> Result<usize, NodeBindingError> {
    let text = next(values)?;
    let number = text.parse::<usize>().map_err(|_| NodeBindingError::MissingNode)?;
    if number.to_string() != text {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(number)
}

/// Restore one member reference's exact declaring nominal before its later reference row consumes the identity.
fn restore_identity_context(
    positions: &Positions,
    local: &mut BodyLocal,
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    span: Span,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<(), NodeBindingError> {
    let identity = next(values)?.to_owned();
    let owner = positions.canonical_type(next(values)?)?;
    let binding_ordinal = u32::try_from(read_number(values)?).map_err(|_| NodeBindingError::MissingNode)?;
    let kind_text = next(values)?;
    let kind = SemanticSourceTargetKind::from_kind_str(kind_text);
    if kind.as_str() != kind_text
        || !matches!(
            kind,
            SemanticSourceTargetKind::Field
                | SemanticSourceTargetKind::Method
                | SemanticSourceTargetKind::Property
                | SemanticSourceTargetKind::Variant
        )
    {
        return Err(NodeBindingError::MissingNode);
    }
    let name = next(values)?;
    let canonical = match positions.canonical(&identity) {
        Ok(member) => member,
        Err(error) => {
            // Generated members share the nominal's anchor. An authored member missing from this activation
            // requires fresh checking, so accept nominal anchoring only with checked generation evidence.
            let generated = owner.generated_member(name, kind.clone());
            if local.calls.compiler_generated_member_identities.get(&generated) != Some(&owner) {
                return Err(error);
            }
            generated
        }
    };
    if canonical.declaration_name != name
        || canonical.kind != kind
        || positions.member_identity(&canonical, &owner, binding_ordinal)? != identity
        || record_identities
            .get(&identity)
            .is_some_and(|previous| previous != &canonical)
        || local
            .references
            .stable_declaration_contexts
            .insert(
                span,
                incan_semantics_core::CanonicalStableDeclarationContext { owner, binding_ordinal },
            )
            .is_some()
    {
        return Err(NodeBindingError::MissingNode);
    }
    record_identities.insert(identity, canonical);
    Ok(())
}

/// Bind one member to its checked enclosing declaration and collision-local ordinal.
fn stable_member_identity(
    member: &CanonicalSymbolId,
    owner: &CanonicalSymbolId,
    binding_ordinal: u32,
) -> Result<String, NodeBindingError> {
    let owner = StableDeclarationId::from_canonical(owner, None, None).ok_or(NodeBindingError::MissingOwner)?;
    StableDeclarationId::from_canonical(member, None, Some(StableDeclarationContext { owner, binding_ordinal }))
        .map(|identity| identity.render_compact())
        .ok_or(NodeBindingError::MissingOwner)
}

/// Resolve an ordinary activation identity or one admitted by an earlier builtin method field in the same record.
fn restored_identity(
    positions: &Positions,
    record_identities: &BTreeMap<String, CanonicalSymbolId>,
    identity: &str,
) -> Result<CanonicalSymbolId, NodeBindingError> {
    positions.canonical(identity).or_else(|error| {
        record_identities
            .get(identity)
            .or_else(|| positions.checker.symbols.record_rust_read(identity))
            .cloned()
            .ok_or(error)
    })
}

/// The builtin type's method a key names, while the compiler's registry still holds it.
fn registry_method(key: &str) -> Option<CanonicalSymbolId> {
    let (owner, member) = key.strip_prefix("member/method:builtin::")?.split_once('.')?;
    let builtin = incan_lang::lang::builtins::method_from_parts(owner, member)?;
    let identity = crate::symbols::canonical_builtin_member_identity(builtin.owner(), builtin.member());
    let stable = StableDeclarationId::from_canonical(&identity, None, None)?;
    (stable.render_compact() == key).then_some(identity)
}

/// Admit a registry-validated builtin method identity for reference fields that follow it in canonical order.
fn retain_builtin_method_identity(
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    builtin: incan_lang::lang::builtins::BuiltinMethodId,
) -> Result<(), NodeBindingError> {
    let canonical = crate::symbols::canonical_builtin_member_identity(builtin.owner(), builtin.member());
    retain_registry_identity(record_identities, canonical)
}

/// A checked builtin call can name a registry target without a physical lexical symbol.
fn retain_registry_identity(
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    canonical: CanonicalSymbolId,
) -> Result<(), NodeBindingError> {
    let stable = StableDeclarationId::from_canonical(&canonical, None, None)
        .ok_or(NodeBindingError::MissingNode)?
        .render_compact();
    match record_identities.get(&stable) {
        Some(previous) if previous != &canonical => return Err(NodeBindingError::WrongOwner),
        Some(_) => {}
        None => {
            record_identities.insert(stable, canonical);
        }
    }
    Ok(())
}

/// The complete native value is an independent baseline only; every sorted map, sequence and scalar remains visible.
fn compare_native(expected: &impl std::fmt::Debug, restored: &impl std::fmt::Debug) -> Result<(), NodeBindingError> {
    let before = super::baseline_compare::canonical_debug(&format!("{expected:?}"));
    let after = super::baseline_compare::canonical_debug(&format!("{restored:?}"));
    if before != after {
        return Err(NodeBindingError::BaselineDifference(format!(
            "expected {before}; actual {after}"
        )));
    }
    Ok(())
}

/// Reconstructed semantic native values and default-writer references, separate from the current position bindings.
struct RestoredOwner {
    view: CheckedBodyView,
    rust_layouts: HashMap<String, RustCheckedLayout>,
    rust_enums: HashMap<String, RustCheckedEnum>,
    binding: Option<super::super::type_info::FunctionBindingInfo>,
    defaults: BTreeMap<Span, (Span, String)>,
    final_types: FinalTypes,
    ownership: Option<crate::ownership_metadata::CheckedOwnershipContract>,
}

/// Selected final module refinements for one body's own expression/reference domains. These are distinct from the
/// pending local facts and never include a sibling's payload.
#[derive(Debug, Default, PartialEq)]
struct FinalTypes {
    expressions: BTreeMap<Span, crate::symbols::ResolvedType>,
    bindings: BTreeMap<CanonicalSymbolId, crate::symbols::ResolvedType>,
}

#[cfg(test)]
mod tests;
