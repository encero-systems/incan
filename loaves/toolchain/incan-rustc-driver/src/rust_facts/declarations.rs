//! Lower Rust definitions into the compiler's library record identities while rustc still owns the bindings.

use incan_frontend::rust_abi_cache::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, NativeStoredField,
};
use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{RustItemKind, RustItemMetadata, RustVisibility, rust_thread_safety_key};
use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, DefPathHash};
use rustc_middle::mir::{
    self,
    visit::{TyContext, Visitor},
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use sha2::{Digest, Sha256};

use super::thread_safety::{self, StoredField};
use super::{BTreeMap, HashMap, HashSet, note_named};

/// Extract signature and body evidence from the same native definitions.
pub(super) fn project(
    tcx: TyCtxt<'_>,
    facts: &mut NativeFacts,
    mut definitions: BTreeMap<String, DefId>,
    layouts: HashMap<DefId, Vec<StoredField>>,
    walks_foreign: bool,
) {
    let bound = definitions.values().copied().collect::<HashSet<_>>();
    let exported = definitions
        .iter()
        .filter_map(|(path, def)| {
            facts
                .items
                .get(path)
                .filter(|item| item.visibility == RustVisibility::Public)
                .map(|_| *def)
        })
        .collect::<HashSet<_>>();
    let mut set = DeclarationSet::new(tcx, layouts, bound, walks_foreign);
    let mut bodies = BTreeMap::new();
    set.collect_signatures(facts, &mut definitions, |hash, def| {
        bodies.insert(hash, (def, exported.contains(&def)));
    });
    set.collect_bodies(facts, &mut definitions, bodies);
    set.bind(facts, definitions);
}

/// Attach the public spelling of an actual re-export. Internal dependency and storage selectors add no alias.
pub(super) fn binding(tcx: TyCtxt<'_>, path: &str, mut declaration: NativeDeclaration) -> NativeDeclaration {
    if !path.starts_with('\0')
        && rust_thread_safety_owner(path).is_none()
        && let Some((root, _)) = path.split_once("::")
        && path
            != declaration
                .definition
                .identity
                .split('|')
                .next()
                .unwrap_or(&declaration.definition.identity)
        && let Some(binding) = super::crate_discovery::fact_crate_root(tcx, root)
    {
        declaration.exporting_library = Some(tcx.crate_name(binding.krate).to_string());
        declaration.alias = Some(LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Alias,
            identity: path.to_owned(),
        });
    }
    declaration
}

/// Native evidence retained until each declaration and both body phases have settled.
struct DefinitionWork {
    key: LibraryDeclarationKey,
    fields: Vec<NativeStoredField>,
    references: HashSet<DefId>,
    body: BodyEvidence,
}

/// The reachability walk owns each layout and body phase once, independently of its public lookup spellings.
struct DeclarationSet<'tcx> {
    tcx: TyCtxt<'tcx>,
    signatures: BTreeMap<DefPathHash, DefId>,
    work: HashMap<DefId, DefinitionWork>,
    keys: HashMap<DefId, Option<LibraryDeclarationKey>>,
    layouts: HashMap<DefId, Vec<StoredField>>,
    bound: HashSet<DefId>,
    resolved: HashMap<DefId, NativeDeclaration>,
    /// Whether definitions of other crates are walked. A crate's own set leaves them to their crates' sets: it names
    /// them by key only.
    walks_foreign: bool,
}

impl<'tcx> DeclarationSet<'tcx> {
    /// Seed the signature walk with the native definitions selected by source lookups.
    fn new(
        tcx: TyCtxt<'tcx>,
        layouts: HashMap<DefId, Vec<StoredField>>,
        bound: HashSet<DefId>,
        walks_foreign: bool,
    ) -> Self {
        Self {
            tcx,
            signatures: bound.iter().map(|&def| (tcx.def_path_hash(def), def)).collect(),
            work: HashMap::new(),
            keys: HashMap::new(),
            layouts,
            bound,
            resolved: HashMap::new(),
            walks_foreign,
        }
    }

    /// Cache each key before any field or body materializes an edge to it.
    fn key(&mut self, def: DefId) -> Option<&LibraryDeclarationKey> {
        self.keys
            .entry(def)
            .or_insert_with(|| definition_key(self.tcx, def))
            .as_ref()
    }

    /// Close signature and layout dependencies without querying consumer-observable MIR.
    fn collect_signatures(
        &mut self,
        facts: &mut NativeFacts,
        bindings: &mut BTreeMap<String, DefId>,
        mut settled: impl FnMut(DefPathHash, DefId),
    ) {
        while let Some((hash, def)) = self.signatures.pop_first() {
            let Some(key) = self.key(def).cloned() else { continue };
            if !self.walks_foreign && !def.is_local() {
                continue;
            }
            let mut references = HashSet::new();
            let fields = self.definition_fields(def, &mut references, facts, bindings, &key);
            if !self.bound.contains(&def) {
                let path = format!("\0private:{}", key.identity);
                let item = dependency_description(self.tcx, def, &path, &mut references);
                facts.items.insert(path.clone(), item);
                bindings.insert(path, def);
            }
            for &dependency in &references {
                if dependency != def && !self.work.contains_key(&dependency) {
                    self.signatures
                        .entry(self.tcx.def_path_hash(dependency))
                        .or_insert(dependency);
                }
            }
            self.work.insert(
                def,
                DefinitionWork {
                    key,
                    fields,
                    references,
                    body: BodyEvidence::default(),
                },
            );
            settled(hash, def);
        }
    }

    /// Read each observable body once, extending the signature closure for newly discovered private declarations.
    fn collect_bodies(
        &mut self,
        facts: &mut NativeFacts,
        bindings: &mut BTreeMap<String, DefId>,
        mut pending: BTreeMap<DefPathHash, (DefId, bool)>,
    ) {
        while let Some((hash, (def, ctfe))) = pending.pop_first() {
            if !self.work.contains_key(&def) {
                self.signatures.insert(hash, def);
                self.collect_signatures(facts, bindings, |signature, reached| {
                    if reached != def {
                        pending.entry(signature).or_insert((reached, false));
                    }
                });
            }
            let Some(work) = self.work.get_mut(&def) else { continue };
            let mut reads = HashSet::new();
            let mut calls = HashSet::new();
            if !work.body.optimized_checked {
                work.body.set_optimized(self.tcx, def, &mut reads);
            }
            if (ctfe
                || matches!(
                    self.tcx.def_kind(def),
                    DefKind::Const { .. } | DefKind::AssocConst { .. }
                ))
                && !work.body.ctfe_checked
            {
                work.body.set_ctfe(self.tcx, def, &mut reads, &mut calls);
            }
            work.references.extend(reads.iter().copied());
            for dependency in reads {
                if dependency != def
                    && !self
                        .work
                        .get(&dependency)
                        .is_some_and(|work| work.body.optimized_checked)
                {
                    pending
                        .entry(self.tcx.def_path_hash(dependency))
                        .or_insert((dependency, false));
                }
            }
            for call in calls {
                if call != def && !self.work.get(&call).is_some_and(|work| work.body.ctfe_checked) {
                    pending.entry(self.tcx.def_path_hash(call)).or_insert((call, false)).1 = true;
                }
            }
        }
    }

    /// Attach lookup spellings only after the requested evidence settles, without inferring defining ownership.
    fn bind(&mut self, facts: &mut NativeFacts, definitions: BTreeMap<String, DefId>) {
        for (path, def) in definitions {
            if let Some(declaration) = self.native(def) {
                let selected = binding(self.tcx, &path, declaration);
                facts.declarations.insert(path, selected);
            }
        }
    }

    /// Resolve the definition once and share its evidence between any public aliases.
    fn native(&mut self, def: DefId) -> Option<NativeDeclaration> {
        if let Some(declaration) = self.resolved.get(&def) {
            return Some(declaration.clone());
        }
        let work = self.work.get_mut(&def)?;
        let mut references = std::mem::take(&mut work.references)
            .into_iter()
            .filter(|dependency| *dependency != def)
            .filter_map(|dependency| self.keys.get(&dependency)?.as_ref().cloned())
            .collect::<Vec<_>>();
        references.sort_unstable();
        references.dedup();
        let declaration = NativeDeclaration {
            definition: work.key.clone(),
            defining_library: self.tcx.crate_name(def.krate).to_string(),
            alias: None,
            exporting_library: None,
            signature_digest: None,
            body_digest: work.body.digest(),
            references,
            fields: std::mem::take(&mut work.fields),
        };
        self.resolved.insert(def, declaration.clone());
        Some(declaration)
    }

    /// Reuse structural discovery's exact slots. A type reached only from a consumer body also owns its layout.
    fn definition_fields(
        &mut self,
        def: DefId,
        named: &mut HashSet<DefId>,
        facts: &mut NativeFacts,
        bindings: &mut BTreeMap<String, DefId>,
        key: &LibraryDeclarationKey,
    ) -> Vec<NativeStoredField> {
        let tcx = self.tcx;
        let fields = match tcx.def_kind(def) {
            DefKind::Struct | DefKind::Union | DefKind::Enum => self.layouts.remove(&def).unwrap_or_else(|| {
                let fields = thread_safety::stored_fields(tcx, def);
                let markers = [super::sym::Send, super::sym::Sync].map(|name| tcx.get_diagnostic_item(name));
                let kind = RustItemKind::ThreadSafety(thread_safety::evidence(tcx, def, &fields, markers, named));
                let path = rust_thread_safety_key(&format!("\0private:{}", key.identity));
                facts.items.insert(
                    path.clone(),
                    RustItemMetadata {
                        canonical_path: path.clone(),
                        definition_path: None,
                        visibility: RustVisibility::Restricted,
                        kind,
                    },
                );
                bindings.insert(path, def);
                fields
            }),
            _ => {
                signature_dependencies(tcx, def, named);
                return Vec::new();
            }
        };
        fields
            .into_iter()
            .map(|slot| {
                named.extend(slot.dependencies.iter().copied());
                let mut type_records = slot
                    .dependencies
                    .into_iter()
                    .filter_map(|dep| self.key(dep).cloned())
                    .collect::<Vec<_>>();
                type_records.sort_unstable();
                NativeStoredField {
                    field: slot.field,
                    type_records,
                }
            })
            .collect()
    }
}

/// Classify a checked Rust definition in the shared declaration model, using the same key in every observer.
pub(crate) fn definition_key(tcx: TyCtxt<'_>, def: DefId) -> Option<LibraryDeclarationKey> {
    Some(LibraryDeclarationKey {
        kind: definition_kind(tcx, def)?,
        identity: definition_identity(tcx, def),
    })
}

/// Classify publishable native definitions without allocating their declaration identities.
pub(super) fn definition_kind(tcx: TyCtxt<'_>, def: DefId) -> Option<LibraryDeclarationKind> {
    use LibraryDeclarationKind::{Class, Const, Enum, Function, Static, Trait, TypeAlias};
    Some(match super::crate_discovery::native_item_kind(tcx, def) {
        DefKind::Struct | DefKind::Union => Class,
        DefKind::Enum => Enum,
        DefKind::Fn | DefKind::AssocFn => Function,
        DefKind::Macro(forms) if super::macro_forms(forms).contains(&incan_lang::interop::RustMacroForm::Attribute) => {
            Function
        }
        DefKind::Const { .. } | DefKind::AssocConst { .. } => Const,
        DefKind::Static { .. } => Static,
        DefKind::Trait => Trait,
        DefKind::TyAlias => TypeAlias,
        _ => return None,
    })
}

/// Preserve semantic module-level keys while distinguishing declarations in lexical value scopes. Rustc's local
/// definition-path hash includes anonymous-scope disambiguators, is independent of session-local IDs, and agrees
/// between source analysis and loaded metadata. Its crate-local portion does not rename a declaration on every build.
pub(super) fn definition_identity(tcx: TyCtxt<'_>, def: DefId) -> String {
    let identity = crate::rust_graph_records::definition_identity(tcx, def);
    if has_lexical_scope(tcx, def) {
        format!(
            "{identity}|native:{:016x}",
            tcx.def_path_hash(def).local_hash().as_u64()
        )
    } else {
        identity
    }
}

/// Module, foreign-block and impl ownership already has a semantic path. Anonymous constants and declarations nested in
/// values need rustc's disambiguator even for the first expansion, before another same-spelled definition is
/// encountered.
pub(super) fn has_lexical_scope(tcx: TyCtxt<'_>, def: DefId) -> bool {
    if tcx.opt_item_name(def) == Some(rustc_span::kw::Underscore)
        || matches!(tcx.def_kind(def), DefKind::AnonConst | DefKind::Closure)
    {
        return true;
    }
    let mut parent = tcx.opt_parent(def);
    while let Some(owner) = parent {
        if !matches!(
            tcx.def_kind(owner),
            DefKind::Mod
                | DefKind::ForeignMod
                | DefKind::Impl { .. }
                | DefKind::Trait
                | DefKind::Struct
                | DefKind::Enum
                | DefKind::Union
        ) {
            return true;
        }
        parent = tcx.opt_parent(owner);
    }
    false
}

/// Follow the nominal dependencies of callable and value signatures before examining any body.
fn signature_dependencies(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) {
    match tcx.def_kind(def) {
        DefKind::Fn | DefKind::AssocFn => {
            let signature = tcx
                .fn_sig(def)
                .instantiate_identity()
                .skip_normalization()
                .skip_binder();
            for ty in signature
                .inputs()
                .iter()
                .copied()
                .chain(std::iter::once(signature.output()))
            {
                note_named(ty, named);
            }
        }
        DefKind::TyAlias | DefKind::Const { .. } | DefKind::AssocConst { .. } | DefKind::Static { .. } => {
            note_named(tcx.type_of(def).instantiate_identity().skip_normalization(), named);
        }
        _ => {}
    }
}

/// A body-reached ADT needs its layout and binders, which do not grant its private API to the checker.
fn dependency_description(tcx: TyCtxt<'_>, def: DefId, path: &str, named: &mut HashSet<DefId>) -> RustItemMetadata {
    if matches!(tcx.def_kind(def), DefKind::Struct | DefKind::Enum | DefKind::Union) {
        return RustItemMetadata {
            canonical_path: path.to_owned(),
            definition_path: None,
            visibility: RustVisibility::Restricted,
            kind: RustItemKind::Type(super::item_descriptions::layout_type_info(tcx, def, named)),
        };
    }
    let mut item = super::describe(tcx, def, path, named);
    item.visibility = RustVisibility::Restricted;
    item
}

/// Inherent associated items have bodies. Rustc's defaultness query is defined for trait items and trait impls.
fn associated_body_available(tcx: TyCtxt<'_>, def: DefId) -> bool {
    matches!(tcx.def_kind(tcx.parent(def)), DefKind::Impl { of_trait: false }) || tcx.defaultness(def).has_value()
}

/// Disjoint consumer body phases. A compile-time edge may reach a private helper after its optimized phase.
#[derive(Default)]
struct BodyEvidence {
    ctfe_checked: bool,
    optimized_checked: bool,
    ctfe: Option<(&'static [u8], [u8; 16])>,
    optimized: Option<[u8; 16]>,
}

impl BodyEvidence {
    /// Follow runtime MIR only where a dependent crate can monomorphize or inline the native body.
    fn set_optimized(&mut self, tcx: TyCtxt<'_>, def: DefId, references: &mut HashSet<DefId>) {
        self.optimized_checked = true;
        if matches!(tcx.def_kind(def), DefKind::Fn | DefKind::AssocFn)
            && tcx.is_mir_available(def)
            && (tcx.generics_of(def).requires_monomorphization(tcx) || tcx.cross_crate_inlinable(def))
        {
            let body = tcx.optimized_mir(def);
            BodyDependencies {
                references,
                evaluated_calls: None,
            }
            .visit_body(body);
            self.optimized = Some(stable_body_fingerprint(tcx, body));
        }
    }

    /// Follow the body the producer actually made available for a consumer's constant evaluation.
    fn set_ctfe(
        &mut self,
        tcx: TyCtxt<'_>,
        def: DefId,
        references: &mut HashSet<DefId>,
        evaluated_calls: &mut HashSet<DefId>,
    ) {
        self.ctfe_checked = true;
        let available = match tcx.def_kind(def) {
            DefKind::Const { .. } => true,
            DefKind::AssocConst { .. } => associated_body_available(tcx, def),
            DefKind::Fn => tcx.is_const_fn(def),
            DefKind::AssocFn => tcx.is_const_fn(def) && associated_body_available(tcx, def),
            _ => false,
        };
        if !available {
            return;
        }
        self.ctfe = Some(if let Some(constant) = tcx.trivial_const(def) {
            (b"trivial", stable_body_fingerprint(tcx, &constant))
        } else {
            let body = tcx.mir_for_ctfe(def);
            BodyDependencies {
                references,
                evaluated_calls: Some(evaluated_calls),
            }
            .visit_body(body);
            (b"ctfe", stable_body_fingerprint(tcx, body))
        });
    }

    /// Bind the native phase fingerprints in fixed order, omitting a digest when consumers observe no body.
    fn digest(&self) -> Option<Vec<u8>> {
        if self.ctfe.is_none() && self.optimized.is_none() {
            return None;
        }
        let mut digest = Sha256::new();
        if let Some((phase, fingerprint)) = self.ctfe {
            digest.update(phase);
            digest.update(fingerprint);
        }
        if let Some(fingerprint) = self.optimized {
            digest.update(b"optimized");
            digest.update(fingerprint);
        }
        Some(digest.finalize().to_vec())
    }
}

/// Use rustc's stable identities in the input rather than session-local IDs or debug strings.
fn stable_body_fingerprint(tcx: TyCtxt<'_>, value: &impl StableHash) -> [u8; 16] {
    let fingerprint: Fingerprint = tcx.with_stable_hashing_context(|mut context| {
        let mut hasher = StableHasher::new();
        context.while_hashing_spans(false, |context| value.stable_hash(context, &mut hasher));
        hasher.finish()
    });
    fingerprint.to_le_bytes()
}

/// Follow callable and nominal types within a consumer-observable native body.
struct BodyDependencies<'a> {
    references: &'a mut HashSet<DefId>,
    evaluated_calls: Option<&'a mut HashSet<DefId>>,
}

impl<'tcx> Visitor<'tcx> for BodyDependencies<'_> {
    /// MIR names a direct callee through its function definition type.
    fn visit_ty(&mut self, ty: Ty<'tcx>, _: TyContext) {
        if let ty::FnDef(def, _) = *ty.kind() {
            self.references.insert(def);
        }
        note_named(ty, self.references);
    }

    /// A native unevaluated constant is a read of its defining declaration.
    fn visit_const_operand(&mut self, constant: &mir::ConstOperand<'tcx>, location: mir::Location) {
        if let mir::Const::Unevaluated(constant, _) = constant.const_ {
            self.references.insert(constant.def);
        }
        self.super_const_operand(constant, location);
    }

    /// Only a call demands its callee's CTFE body. A function used as a value still names its declaration.
    fn visit_terminator(&mut self, terminator: &mir::Terminator<'tcx>, location: mir::Location) {
        if let Some(calls) = self.evaluated_calls.as_mut()
            && let mir::TerminatorKind::Call {
                func: mir::Operand::Constant(callee),
                ..
            } = &terminator.kind
            && let ty::FnDef(def, _) = *callee.const_.ty().kind()
        {
            calls.insert(def);
        }
        self.super_terminator(terminator, location);
    }
}
