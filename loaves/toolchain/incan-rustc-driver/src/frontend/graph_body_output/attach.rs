//! Attach the completed Body IR result to the graph output's checker owners and module namespaces.

use super::{
    Arc, BTreeMap, BodyIrModule, CompilerNodeId, EncodedIdentityScope, ExecutableOwnerInputs, ExecutableScopeRecords,
    ExecutableScopeWitness, GraphBodyOutput, ParsedModule, PendingBodyValue, PendingNamespaceValue, TypeChecker,
    canonical_lowering_inputs, encode_graph_executable_namespace, prepare_graph_executable_owner,
};

/// The settled lowering witness of each body, by its direct call identity.
type LoweringWitnesses<'a> = std::collections::HashMap<&'a CompilerNodeId, &'a String>;
/// One module's pending owner values by source span, in capture order.
type OwnersBySpan = BTreeMap<incan_frontend::ast::Span, Vec<usize>>;

/// One module's inputs to attaching its namespace and owner rows.
struct ModuleAttachment<'a> {
    module_path: &'a str,
    call_reads: Option<&'a Vec<incan_frontend::body_ir::SettledCallRead>>,
    owners: Option<&'a OwnersBySpan>,
    scopes: &'a ExecutableScopeRecords,
    capture_preparation: bool,
    lowering: &'a LoweringWitnesses<'a>,
}

impl GraphBodyOutput {
    /// Attach the ordinary completed Body IR result to every eligible checker owner without projecting another
    /// semantic schema. The kernel codec retains the native `Body` contract and its module/source provenance.
    pub(crate) fn attach_body_ir(
        &mut self,
        modules: &[ParsedModule],
        body_ir: &mut [BodyIrModule],
        lowering_inputs: &[(incan_semantics_core::CompilerNodeId, String)],
        call_reads: &std::collections::BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
        access: Option<&incan_frontend::body_ir::SettledCallInputs>,
        capture_preparation: bool,
    ) -> Result<(), String> {
        if self.path.is_none() {
            return Ok(());
        }
        if modules.len() != body_ir.len() {
            return Err("graph Body IR output is not aligned with authored modules".into());
        }
        self.attach_project_sources(modules)?;
        let lowering: LoweringWitnesses<'_> = lowering_inputs
            .iter()
            .map(|(owner, witness)| (owner, witness))
            .collect();
        let owners = owners_by_module(&self.values);
        let retain = !self.library_owner_census && access.is_some();
        // Each value names the package declarations it holds by the paths the book writes; a compilation without a book
        // keeps every span.
        let book = self.book.as_ref();
        let path = |identity: &incan_semantics_core::CanonicalSymbolId| {
            book.ok_or(incan_frontend::package_paths::PackagePathRefusal::NoOwner)?
                .path(identity)
        };
        let names =
            book.map(|_| incan_frontend::package_paths::PackagePathNames::new(&path, self.own_library.as_deref()));
        let names = names.as_ref();
        let mut census = TableCensus::default();
        let mut namespaces = std::collections::HashMap::with_capacity(self.namespaces.len());
        for namespace in &mut self.namespaces {
            if namespaces.insert(namespace.module.clone(), namespace).is_some() {
                return Err("multiple checked namespaces for one module".into());
            }
        }
        for (module, lowered) in modules.iter().zip(body_ir) {
            let Some(module_path) = crate::frontend::source_keys::source_key(&self.project_root, &module.file_path)
            else {
                continue;
            };
            let owners = owners.get(&module_path);
            let mut namespace = namespaces.remove(&module_path);
            if namespace.is_none() && owners.is_none() {
                continue;
            }
            let scopes = ExecutableScopeRecords::pack(&module_path, lowered, names)
                .map_err(|error| format!("checked executable scopes for {module_path}: {error}"))?;
            census.scopes(&scopes);
            let attachment = ModuleAttachment {
                module_path: &module_path,
                call_reads: call_reads.get(&module_path),
                owners,
                scopes: &scopes,
                capture_preparation,
                lowering: &lowering,
            };
            if let Some(namespace) = namespace.as_deref_mut() {
                attach_namespace(
                    namespace,
                    &attachment,
                    lowered,
                    &lowering,
                    access,
                    &self.values,
                    retain,
                    names,
                )?;
                census.namespace(namespace);
            }
            let mut referenced_scopes = std::collections::BTreeSet::new();
            let unreferenced = namespace.is_none().then_some(&mut referenced_scopes);
            attach_owner_rows(&mut self.values, &attachment, lowered, unreferenced, names)?;
            place_scopes(&mut self.scope_values, scopes, namespace, &referenced_scopes)?;
        }
        if let Some(names) = names {
            census.trace(names, self.own_library.as_deref().unwrap_or(""));
        }
        if !self.defer_native_output {
            self.complete_owner_projections(None)?;
        }
        self.retire_rowless_methods();
        self.retire_shared_identities();
        if let Some(value) = self
            .values
            .iter()
            .find(|value| value.body_ir.is_empty() && value.prepared_body_ir.is_none())
        {
            return Err(format!(
                "compiled graph output has no Body IR row for {} in {}",
                value.identity, value.module
            ));
        }
        if let Some(value) = self.namespaces.iter().find(|value| value.body_ir.is_empty()) {
            return Err(format!(
                "compiled graph output has no Body IR namespace row for {}",
                value.module
            ));
        }
        Ok(())
    }

    /// Bind checked declaration reads to the collected project sources before either checking-only or executable
    /// publication. Source checking must not depend on constructing a Body IR namespace to obtain these bindings.
    pub(super) fn attach_project_sources(&mut self, modules: &[ParsedModule]) -> Result<(), String> {
        if self.project_source_modules.is_some() && !self.has_project_source_reads() {
            self.project_source_modules = None;
        }
        let Some(sources) = &mut self.project_source_modules else {
            return Ok(());
        };
        for module in modules {
            let Some(source) = crate::frontend::source_keys::source_key(&self.project_root, &module.file_path) else {
                continue;
            };
            let identity = super::dependency_module(&module.path_segments, true);
            if sources.insert(identity.clone(), source).is_some() {
                return Err(format!("multiple project sources for checked module {identity}"));
            }
        }
        Ok(())
    }

    /// Publish project bindings for declaration reads and for method lookups, including reconciled ranked readers.
    fn has_project_source_reads(&self) -> bool {
        self.values.iter().any(|value| !value.method_reads.is_empty())
            || self
                .values
                .iter()
                .map(|value| &value.dependency_reads)
                .chain(self.fallbacks.iter().map(|fallback| &fallback.dependency_reads))
                .flatten()
                .any(|read| read.package.is_none())
    }
}

/// Each module's pending owners by source span, preserving capture order when generated owners share a span.
fn owners_by_module(values: &[PendingBodyValue]) -> BTreeMap<String, OwnersBySpan> {
    let mut owners = BTreeMap::<String, OwnersBySpan>::new();
    for (index, value) in values.iter().enumerate() {
        owners
            .entry(value.module.clone())
            .or_default()
            .entry(value.span)
            .or_default()
            .push(index);
    }
    owners
}

/// The pending owner a body belongs to: the value captured at its span with its name.
fn owner_of(
    owners: Option<&OwnersBySpan>,
    values: &[PendingBodyValue],
    body: &incan_semantics_core::body_ir::Body,
) -> Option<usize> {
    owners.and_then(|owners| owners.get(&body.span)).and_then(|candidates| {
        candidates
            .iter()
            .copied()
            .find(|&index| values[index].name == body.name)
    })
}

/// A module namespace's settled call reads, encoded Body IR, lowering inputs and witnesses, and call contracts.
fn attach_namespace(
    namespace: &mut PendingNamespaceValue,
    module: &ModuleAttachment<'_>,
    lowered: &mut BodyIrModule,
    lowering: &LoweringWitnesses<'_>,
    access: Option<&incan_frontend::body_ir::SettledCallInputs>,
    values: &[PendingBodyValue],
    retain: bool,
    names: Option<&incan_frontend::package_paths::PackagePathNames<'_>>,
) -> Result<(), String> {
    let module_path = module.module_path;
    namespace.call_reads = module
        .call_reads
        .into_iter()
        .flatten()
        .cloned()
        .map(|read| internal_models::SettledCallRead {
            reader: read.reader,
            target: read.target,
            digest: read.digest,
        })
        .collect();
    let encoded = encode_graph_executable_namespace(
        module_path,
        lowered,
        &module.scopes.digests,
        &module.scopes.slots,
        names,
    )
    .map_err(|error| format!("checked executable namespace {module_path}: {error}"))?;
    namespace.body_ir = encoded.directory;
    namespace.executable_items = encoded.items;
    namespace.tables = Some(encoded.tables);
    let mut inputs = Vec::new();
    for body in &lowered.bodies {
        let Some(&witness) = lowering.get(&body.direct_call_id) else {
            continue;
        };
        if retain {
            namespace
                .settled_inputs
                .push((body.direct_call_id.clone(), witness.clone()));
        }
        inputs.push(vec![body.direct_call_id.path().to_owned(), witness.clone()]);
        if let Some(canonical) = &body.canonical
            && let Some(stable) = namespace.member_owners.get(canonical)
        {
            namespace.member_witnesses.push(vec![
                incan_semantics_core::encode_checked_declaration_identity(canonical),
                stable.clone(),
                witness.clone(),
            ]);
        }
    }
    for (owner, witness) in specialized_input_witnesses(lowered, module.call_reads.into_iter().flatten())? {
        if retain {
            namespace.settled_inputs.push((owner.clone(), witness.clone()));
        }
        inputs.push(vec![owner.path().to_owned(), witness]);
    }
    if let Some(access) = access {
        namespace.call_contracts = Some(settled_call_contracts(namespace, module, lowered, access, values)?);
    }
    if retain && module.capture_preparation {
        namespace.preparation = Some(crate::frontend::namespace_preparation::project(
            module_path,
            lowered,
            module.scopes,
            names,
        )?);
    }
    namespace.member_witnesses.sort();
    namespace
        .settled_inputs
        .sort_unstable_by(|a, b| a.0.path().cmp(b.0.path()));
    namespace.lowering_inputs = canonical_lowering_inputs(inputs)?;
    Ok(())
}

/// Issue checked execution identities for independently selected originals and storage computations.
fn specialized_input_witnesses<'a>(
    module: &mut incan_semantics_core::body_ir::BodyIrModule,
    reads: impl Iterator<Item = &'a incan_frontend::body_ir::SettledCallRead>,
) -> Result<Vec<(incan_semantics_core::CompilerNodeId, String)>, String> {
    use incan_semantics_core::executable_representation::CheckedBodyRole;
    use incan_semantics_core::semantic_digest::body_semantic_digest;

    let mut inputs = Vec::new();
    for (body, role) in module.executable_roles_mut() {
        if role == CheckedBodyRole::Callable {
            continue;
        }
        let owner = role.record_node(&body.direct_call_id).into_owned();
        let digest =
            body_semantic_digest(body).map_err(|why| format!("cannot witness checked executable {owner}: {why}"))?;
        inputs.push((owner, format!("namespace-body:{digest}")));
    }
    crate::frontend::checked_program::settle_lowering_witnesses(&mut inputs, reads)?;
    Ok(inputs)
}

/// The call contracts a namespace's bodies supply, and those its reads consume from restored providers.
fn settled_call_contracts(
    namespace: &PendingNamespaceValue,
    module: &ModuleAttachment<'_>,
    lowered: &BodyIrModule,
    access: &incan_frontend::body_ir::SettledCallInputs,
    values: &[PendingBodyValue],
) -> Result<Vec<internal_models::SettledCallContract>, String> {
    let mut contracts = BTreeMap::new();
    for body in &lowered.bodies {
        let Some((target, digest)) = body.canonical.as_ref().and_then(|id| access.supplied_by(id)) else {
            continue;
        };
        let owner = owner_of(module.owners, values, body)
            .map(|index| values[index].identity.clone())
            .unwrap_or_default();
        contracts.insert(
            target.to_owned(),
            internal_models::SettledCallContract {
                target: target.to_owned(),
                digest: digest.to_owned(),
                reader: body.direct_call_id.path().to_owned(),
                owner,
            },
        );
    }
    // A restored provider may have no namespace row in this transaction. Use the supplier's current settled
    // parameters to authenticate the consumer's read across that boundary.
    for read in &namespace.call_reads {
        let digest = access.contract(&read.target).ok_or("missing settled call supplier")?;
        if digest != read.digest {
            return Err("executable call witness differs from its settled supplier".into());
        }
        contracts
            .entry(read.target.clone())
            .or_insert_with(|| internal_models::SettledCallContract {
                target: read.target.clone(),
                digest: digest.to_owned(),
                reader: String::new(),
                owner: String::new(),
            });
    }
    Ok(contracts.into_values().collect())
}

/// Encode each checker owner's source body with its call witness and scope. The namespace keeps visible wrappers
/// and original bodies in their separate roles. Without a namespace, retain just the scopes the owner rows name.
fn attach_owner_rows(
    values: &mut [PendingBodyValue],
    module: &ModuleAttachment<'_>,
    lowered: &mut BodyIrModule,
    mut referenced_scopes: Option<&mut std::collections::BTreeSet<String>>,
    names: Option<&incan_frontend::package_paths::PackagePathNames<'_>>,
) -> Result<(), String> {
    let module_path = module.module_path;
    let mut by_reader = BTreeMap::<&str, Vec<internal_models::SettledCallRead>>::new();
    for read in module.call_reads.into_iter().flatten() {
        by_reader
            .entry(&read.reader)
            .or_default()
            .push(internal_models::SettledCallRead {
                reader: read.reader.clone(),
                target: read.target.clone(),
                digest: read.digest.clone(),
            });
    }
    let first_original = lowered.bodies.len()
        + lowered.nominal_declarations.len()
        + lowered.enum_declarations.len()
        + lowered.type_alias_declarations.len();
    let mut originals: std::collections::HashMap<_, _> = lowered
        .decorated_bindings
        .iter_mut()
        .enumerate()
        .map(|(index, binding)| {
            (
                binding.original_body.span,
                (first_original + index, &mut binding.original_body),
            )
        })
        .collect();
    let no_reads = Vec::new();
    for (body_index, visible) in lowered.bodies.iter_mut().enumerate() {
        let Some(index) = owner_of(module.owners, values, visible) else {
            continue;
        };
        let (body_index, body) = match originals.get_mut(&visible.span) {
            Some((index, original)) if original.direct_call_id == visible.direct_call_id => (*index, &mut **original),
            _ => (body_index, visible),
        };
        let pending = &mut values[index];
        let reader = body.direct_call_id.path().to_owned();
        let witness = if module.call_reads.is_some()
            && (by_reader.contains_key(reader.as_str()) || incan_frontend::body_ir::needs_call_witness(body))
        {
            let reader = reader.as_str();
            let reads = by_reader.get(reader).unwrap_or(&no_reads);
            Some(internal_models::encode_owner_call_reads(
                &pending.identity,
                reader,
                module_path,
                reads,
            )?)
        } else {
            None
        };
        let scope_digest = module.scopes.digests[module.scopes.slots[body_index]].as_deref();
        if let Some(referenced) = referenced_scopes.as_deref_mut() {
            referenced.extend(scope_digest.map(str::to_owned));
        }
        let physical_inputs = pending.physical_inputs.filter(|_| {
            body.nominal_instantiation.is_empty()
                && body.trait_default_instantiation.is_none()
                && body.native_attributes.is_empty()
        });
        let coordinates = if physical_inputs.is_some()
            && TypeChecker::graph_body_has_scalar_placement(body)
            && pending.coordinates.len() <= incan_semantics_core::executable_representation::MAX_OWNER_COORDINATES
        {
            pending.coordinates.as_slice()
        } else {
            &[]
        };
        pending.prepared_body_ir = Some(
            prepare_graph_executable_owner(
                ExecutableOwnerInputs {
                    module: &lowered.module_id,
                    source: module_path,
                    identity: &pending.identity,
                    physical_inputs,
                    meaning: module
                        .lowering
                        .get(&body.direct_call_id)
                        .and_then(|witness| witness.strip_prefix("namespace-body:"))
                        .map(|meaning| {
                            meaning
                                .split_once("|incan.settled-calls/1:")
                                .map_or(meaning, |(base, _)| base)
                        }),
                    coordinates,
                    call_witness: witness.as_deref(),
                    scope_digest,
                },
                body,
                names,
            )
            .map_err(|error| {
                format!(
                    "checked executable owner {} in {module_path}: {error}",
                    pending.identity
                )
            })?,
        );
    }
    Ok(())
}

/// Give a namespace its packed scopes' witnesses, or keep only the scopes the owner rows reference, then merge the
/// scope values into the output.
fn place_scopes(
    scope_values: &mut BTreeMap<String, Arc<EncodedIdentityScope>>,
    mut scopes: ExecutableScopeRecords,
    namespace: Option<&mut PendingNamespaceValue>,
    referenced_scopes: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    if let Some(namespace) = namespace {
        // The complete namespace references every packed scope. Move their exact witnesses into it.
        namespace.executable_scopes = scopes
            .digests
            .into_iter()
            .zip(scopes.bindings)
            .filter_map(|(digest, bindings)| {
                digest.map(|digest| ExecutableScopeWitness {
                    tables: scopes.tables.get(&digest).cloned(),
                    digest,
                    revision: None,
                    bindings,
                })
            })
            .collect();
    } else {
        scopes.values.retain(|digest, _| referenced_scopes.contains(digest));
        if scopes.values.len() != referenced_scopes.len() {
            return Err("missing compiler-produced executable scope".into());
        }
    }
    for (digest, value) in scopes.values {
        match scope_values.entry(digest) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(value);
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &value => {
                return Err("different compiler-produced scopes share one digest".into());
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    Ok(())
}

/// Write a namespace's items as one pack in the compiler output's item directory, which Oven splits into values.
/// Each module's item pack: its namespace's items in directory order, then the body items its owner rows name that the
/// directory does not, each once.
pub(super) fn item_packs(
    namespaces: &mut [PendingNamespaceValue],
    values: &mut [PendingBodyValue],
) -> BTreeMap<String, Vec<Vec<u8>>> {
    use sha2::{Digest, Sha256};
    let mut packs = BTreeMap::<String, (std::collections::BTreeSet<[u8; 32]>, Vec<Vec<u8>>)>::new();
    let mut add = |module: &str, item: Vec<u8>| {
        let (seen, items) = packs.entry(module.to_owned()).or_default();
        if seen.insert(Sha256::digest(&item).into()) {
            items.push(item);
        }
    };
    for namespace in namespaces {
        for item in std::mem::take(&mut namespace.executable_items) {
            add(&namespace.module, item);
        }
        let roster = namespace
            .preparation
            .as_mut()
            .map(|preparation| &mut preparation.declaration_items);
        for item in roster.map(std::mem::take).unwrap_or_default() {
            add(&namespace.module, item);
        }
    }
    for value in values {
        if let Some(item) = value.item.take() {
            add(&value.module, item);
        }
    }
    packs.into_iter().map(|(module, (_, items))| (module, items)).collect()
}

/// Write the item pack of `module` below `output`, creating its folder; writes nothing when there are no items.
pub(super) fn write_item_pack(output: &std::path::Path, module: &str, items: Vec<Vec<u8>>) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let page = output.join(internal_models::executable_item_pack_path(&module.to_owned()));
    if let Some(directory) = page.parent() {
        std::fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    let pack = internal_models_native::encode_executable_item_pack(&items)
        .map_err(|error| format!("checked executable namespace {module}: {error}"))?;
    std::fs::write(&page, pack).map_err(|error| format!("cannot write {}: {error}", page.display()))
}

/// The Body IR values one compilation writes and what their package path tables add, for the invocation trace.
#[derive(Default)]
struct TableCensus {
    namespaces: usize,
    namespace_bytes: usize,
    items: usize,
    item_bytes: usize,
    scopes: usize,
    scope_bytes: usize,
}

impl TableCensus {
    /// Count one module's scopes as written.
    fn scopes(&mut self, scopes: &ExecutableScopeRecords) {
        self.scopes += scopes.values.len();
        self.scope_bytes += scopes
            .values
            .values()
            .map(|scope| AsRef::<[u8]>::as_ref(&*scope.bytes).len())
            .sum::<usize>();
    }

    /// Count one module's namespace directory and its items as written.
    fn namespace(&mut self, namespace: &PendingNamespaceValue) {
        self.namespaces += 1;
        self.namespace_bytes += namespace.body_ir.len();
        self.items += namespace.executable_items.len();
        self.item_bytes += namespace.executable_items.iter().map(Vec::len).sum::<usize>();
    }

    /// Record the census of `package` with what `names` counted. Identities kept with their spans are the fallback
    /// while a path is not known: a move in their library has their modules checked again.
    fn trace(&self, names: &incan_frontend::package_paths::PackagePathNames<'_>, package: &str) {
        tracing::debug!(target: "incan::invocation", phase = "package_path_tables", package,
            namespaces = self.namespaces, namespace_bytes = self.namespace_bytes, items = self.items,
            item_bytes = self.item_bytes, scopes = self.scopes, scope_bytes = self.scope_bytes,
            named_values = names.named_values(), path_bytes = names.path_bytes(), positioned = names.positioned(),
            "incan_rustc_driver::package_path_tables");
    }
}
