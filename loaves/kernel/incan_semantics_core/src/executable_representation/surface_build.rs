//! Surface index construction: checked candidates, reachability, coverage and declaration projection.

use super::{
    AdmittedDeclaration, BTreeMap, BTreeSet, Body, BodyIrModule, CanonicalSymbolId, ClassReceiverMembers,
    CompilerNodeId, CoverageReason, DeclarationCoverage, ExecutableDeclaration, ExecutableRepresentationError,
    PublicationSource, PublishedSource, SurfaceIndex,
    checked_bodies::{CheckedBodies, EncodedBody},
    crumb_projection::{self, Kind},
    linked_layout_codec, publication, source_locations, trait_fields,
};
use crate::{HirSourceSpan, canonical_module_identity};

/// Build public coverage and its deterministic execution closure from one declaring compilation.
///
/// `public` comes from the finalized manifest, including public members, and remains the exact resolution surface.
/// Private declarations enter only when reachable from covered public roots. `unrepresentable` names the bodies Body IR
/// could not fully represent ([`crate::body_ir::Body::first_representation_gap`]), in addition to this layer's
/// portable-reference checks.
///
/// The work is a pipeline and the order is load-bearing, in a way worth stating exactly. Coverage starts
/// pessimistic, and `Covered` is written once, in the final phase, from whatever is still admitted by then. The
/// admitted set itself both grows and shrinks: projection fills it, and `retain_only_satisfiable` removes from it.
/// Publishing coverage last is what makes that safe, because a declaration dropped late can never already have been
/// reported covered. A declaration no phase reaches keeps the pessimistic answer it started with. Each phase is
/// separated out below; this function is the order they run in.
pub fn build_surface(
    modules: &[BodyIrModule],
    library: &str,
    package_version: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    unrepresentable: &BTreeSet<CanonicalSymbolId>,
) -> Result<Vec<u8>, ExecutableRepresentationError> {
    Ok(prepare_surface(modules, library, package_version, public, unrepresentable, false, None)?.bytes)
}

/// The frontend normalization boundary that describes a declaration as the linked planner will see it.
pub type LinkedLayoutProducer<'a> = &'a dyn Fn(&mut ExecutableDeclaration) -> Option<(String, String)>;

/// The encoded executable surface and the native bindings the same Loaf must emit for its linked statics.
pub struct PreparedSurface {
    /// The indexed, encoded declaration fragments.
    pub bytes: Vec<u8>,
    /// Independent checked receiver section. Ordinary declaration reads never open this section.
    pub receiver_bytes: Vec<u8>,
    /// Checked bodies that travel with the Loaf as an independently addressed archive.
    pub checked_bodies: Vec<u8>,
    /// Consumer-visible declaration dependencies and body digests selected by this publication.
    pub declaration_facts: BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>,
    /// One native binding per selected static or decorated replacement, in canonical order.
    pub linked_statics: BTreeMap<CanonicalSymbolId, crate::body_ir::LinkedStaticAccessors>,
    /// Public declarations the publisher could not cover, with the original failing form when known.
    pub uncovered: Vec<PublicationRefusal>,
}

/// Semantic evidence collected before a consumer-visible implementation is separated into an addressed body.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ExecutableDeclarationFacts {
    /// Direct declarations required to check or execute this fragment.
    pub requirements: BTreeSet<CanonicalSymbolId>,
    /// Stable semantic digest when consumers compile the declaration's authored implementation.
    pub body_digest: Option<[u8; 32]>,
}

/// One public declaration's recorded coverage reason and its producer-side diagnostic position.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PublicationRefusal {
    /// Public declaration that was left uncovered.
    pub identity: CanonicalSymbolId,
    /// Recorded reason exposed by the executable index.
    pub reason: CoverageReason,
    /// Earliest retained source form responsible for the refusal.
    pub span: HirSourceSpan,
    /// Checked description of the form when Body IR retained one.
    pub form: Option<String>,
}

/// One checked executable surface before its producer's native plan has selected its compiled layouts.
pub struct SurfaceFragments {
    admitted: BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    refusal_sites: BTreeMap<CanonicalSymbolId, (HirSourceSpan, Option<String>)>,
    receivers: BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    receiver_context: BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    /// The statics the plan must define before the fragments may be published.
    pub linked_statics: BTreeMap<CanonicalSymbolId, crate::body_ir::LinkedStaticAccessors>,
}

/// Checked source declarations for the compiled archive, with an optional reader for already encoded bodies.
pub struct CompiledSurfaceBodies<'a> {
    /// The authored callable inventory, in its checked declaration scope.
    pub modules: &'a [BodyIrModule],
    /// Read the original checked encoding when a declaration has already released its body to an archive.
    pub archived: &'a dyn Fn(&Body) -> Result<Option<EncodedBody>, ExecutableRepresentationError>,
}

impl<'a> CompiledSurfaceBodies<'a> {
    /// Publish from checked bodies that are still held by the authored modules.
    pub fn from_modules(modules: &'a [BodyIrModule]) -> Self {
        Self {
            modules,
            archived: &|_| Ok(None),
        }
    }
}

impl SurfaceFragments {
    /// Encode a surface for an in-memory caller, retaining the checked archive in the returned value.
    pub fn encode(
        self,
        library: &str,
        package_version: &str,
        public: &BTreeSet<CanonicalSymbolId>,
        linked_layout: Option<LinkedLayoutProducer<'_>>,
        sources: &BTreeMap<&str, PublicationSource<'_>>,
        compiled: Option<CompiledSurfaceBodies<'_>>,
    ) -> Result<PreparedSurface, ExecutableRepresentationError> {
        let mut archive = Vec::new();
        let mut prepared = self.encode_to(
            library,
            package_version,
            public,
            linked_layout,
            sources,
            compiled,
            &mut archive,
        )?;
        prepared.checked_bodies = archive;
        Ok(prepared)
    }

    /// Write checked bodies into their final address order as fragments select them. The returned surface keeps
    /// their range receipts, while the caller owns the archive and can publish it only on success.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_to(
        mut self,
        library: &str,
        package_version: &str,
        public: &BTreeSet<CanonicalSymbolId>,
        linked_layout: Option<LinkedLayoutProducer<'_>>,
        sources: &BTreeMap<&str, PublicationSource<'_>>,
        compiled: Option<CompiledSurfaceBodies<'_>>,
        checked_archive: &mut dyn std::io::Write,
    ) -> Result<PreparedSurface, ExecutableRepresentationError> {
        let mut bodies = compiled
            .map(|compiled| {
                CheckedBodies::collect(compiled.modules, library, checked_archive)
                    .map(|bodies| (bodies, compiled.archived))
            })
            .transpose()?;
        let declaration_facts = if bodies.is_some() {
            declaration_facts(&mut self.admitted)?
        } else {
            BTreeMap::new()
        };
        if let Some((bodies, _)) = &mut bodies {
            address_implementations(bodies, &mut self.admitted, &mut self.receivers, sources)?;
        }
        let (bytes, uncovered) = encode_surface(
            library,
            package_version,
            public,
            self.admitted,
            self.declarations,
            linked_layout,
            sources,
            self.refusal_sites,
        )?;
        let receiver_bytes = if self.receivers.is_empty() {
            Vec::new()
        } else {
            let owners = self
                .receivers
                .keys()
                .filter(|owner| public.contains(*owner))
                .cloned()
                .collect();
            encode_surface(
                library,
                package_version,
                &owners,
                self.receivers,
                self.receiver_context,
                linked_layout,
                sources,
                BTreeMap::new(),
            )?
            .0
        };
        if let Some((bodies, archived)) = bodies {
            bodies.finish(archived)?;
        }
        Ok(PreparedSurface {
            bytes,
            receiver_bytes,
            checked_bodies: Vec::new(),
            declaration_facts,
            linked_statics: self.linked_statics,
            uncovered,
        })
    }
}

/// Take the existing portable closure as authority and bind its authored bodies without retaining a second frame.
fn declaration_facts(
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
) -> Result<BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>, ExecutableRepresentationError> {
    admitted
        .iter_mut()
        .map(|(identity, entry)| {
            let body_digest = entry
                .declaration
                .portable_body_mut()
                .map(|body| {
                    let value = crate::semantic_digest::body_semantic_digest(body)
                        .map_err(|error| malformed(error.to_string()))?;
                    let value = value
                        .strip_prefix("sha256:")
                        .ok_or_else(|| malformed("invalid checked body digest"))?;
                    let mut digest = [0; 32];
                    hex::decode_to_slice(value, &mut digest).map_err(|error| malformed(error.to_string()))?;
                    Ok::<_, ExecutableRepresentationError>(digest)
                })
                .transpose()?;
            Ok((
                identity.clone(),
                ExecutableDeclarationFacts {
                    requirements: entry.requirements.clone(),
                    body_digest,
                },
            ))
        })
        .collect()
}

/// Prepare one producer surface. Source-only interfaces cannot promise native storage and keep the original
/// slots, while a compiled Loaf must emit the accessors returned with its fragments. Its layout producer may attach
/// a witness to each selected projected declaration before encoding the frame.
pub fn prepare_surface(
    modules: &[BodyIrModule],
    library: &str,
    package_version: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    unrepresentable: &BTreeSet<CanonicalSymbolId>,
    native_storage: bool,
    linked_layout: Option<LinkedLayoutProducer<'_>>,
) -> Result<PreparedSurface, ExecutableRepresentationError> {
    prepare_surface_fragments(modules, library, public, unrepresentable, native_storage)?.encode(
        library,
        package_version,
        public,
        linked_layout,
        &BTreeMap::new(),
        native_storage.then(|| CompiledSurfaceBodies::from_modules(modules)),
    )
}

/// Prepare the checked declaration closure and static contracts without assuming which layouts the plan will emit.
pub fn prepare_surface_fragments(
    modules: &[BodyIrModule],
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    unrepresentable: &BTreeSet<CanonicalSymbolId>,
    native_storage: bool,
) -> Result<SurfaceFragments, ExecutableRepresentationError> {
    let candidates = checked_candidates(modules, library, public);
    let mut declarations = uncovered_owned_declarations(library, &candidates);
    let mut refusal_sites = BTreeMap::new();
    let mut admitted = project_declarations(
        modules,
        library,
        &candidates,
        unrepresentable,
        &mut declarations,
        &mut refusal_sites,
    )?;
    record_trait_slots(&admitted, &mut declarations);
    record_type_context_members(&admitted, &mut declarations);
    if native_storage {
        super::class_callable_frames::project_class_callables(
            modules,
            library,
            &candidates,
            &mut admitted,
            &mut declarations,
        );
    }
    retain_only_satisfiable(library, &mut admitted, &mut declarations);
    let mut receivers = if native_storage {
        let classes = public
            .iter()
            .filter(|owner| owner.kind == crate::SemanticSourceTargetKind::Class && admitted.contains_key(*owner))
            .cloned()
            .collect();
        super::class_receivers::project_receivers(modules, library, &classes, &candidates, unrepresentable)
    } else {
        BTreeMap::new()
    };
    let receiver_context = retain_reachable(library, public, &mut admitted, &mut declarations, &mut receivers);
    for coverage in declarations.values_mut() {
        if matches!(coverage, DeclarationCoverage::TypeContext { owner } if !admitted.contains_key(owner)) {
            *coverage = DeclarationCoverage::Uncovered(CoverageReason::RequiredDeclarationUnavailable);
        }
    }
    let mut linked_statics = BTreeMap::new();
    if native_storage {
        for (identity, entry) in admitted.iter_mut().chain(receivers.iter_mut()) {
            let declaration = match &mut entry.declaration {
                ExecutableDeclaration::Static(declaration) => declaration,
                ExecutableDeclaration::DecoratedBody { storage, .. } => storage,
                _ => continue,
            };
            let links = crate::body_ir::LinkedStaticAccessors::for_declaration(declaration)
                .ok_or_else(|| malformed("cannot publish native storage for the selected static"))?;
            declaration.initial = crate::body_ir::StaticInitializer::Linked(Box::new(links.clone()));
            linked_statics.insert(identity.clone(), links);
        }
    }
    Ok(SurfaceFragments {
        admitted,
        declarations,
        refusal_sites,
        receivers,
        receiver_context,
        linked_statics,
    })
}

/// Collect actual checked declarations and their members; eligibility never adds an importable export.
pub(super) fn checked_candidates(
    modules: &[BodyIrModule],
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
) -> BTreeSet<CanonicalSymbolId> {
    let mut identities = public.clone();
    for module in modules {
        // ---- Declarations: checked bodies, storage, aliases, and trait owners ----
        identities.extend(module.bodies.iter().filter_map(|body| body.canonical.clone()));
        identities.extend(module.static_declarations.iter().map(|value| value.canonical.clone()));
        identities.extend(module.constant_declarations.iter().map(|value| value.canonical.clone()));
        identities.extend(
            module
                .type_alias_declarations
                .iter()
                .map(|value| value.canonical.clone()),
        );
        identities.extend(module.trait_declarations.iter().cloned());

        // ---- Layouts: checked fields and variants remain part of their declaring context ----
        for value in &module.nominal_declarations {
            identities.insert(value.canonical.clone());
            identities.extend(value.field_identities.iter().cloned());
        }
        for value in &module.enum_declarations {
            identities.insert(value.canonical.clone());
            identities.extend(value.variants.iter().map(|variant| variant.canonical.clone()));
        }
        for value in &module.fieldless_enum_declarations {
            identities.insert(value.canonical.clone());
            identities.extend(value.variants.iter().map(|variant| variant.canonical.clone()));
        }
        for value in &module.value_enum_declarations {
            identities.insert(value.canonical.clone());
            identities.extend(value.variants.iter().map(|variant| variant.canonical.clone()));
            identities.extend(publication::generated_value_enum_members(value));
        }

        // ---- Dispatch: retain actual slot identities, without completing an absent implementation body ----
        for implementation in &module.trait_implementations {
            identities.insert(implementation.method.clone());
            identities.insert(implementation.implementation.clone());
        }
    }
    identities.retain(|identity| identity.scope_discriminant.is_none() && owned_by(identity, library));
    identities
}

/// Keep public declaration dependencies in their original section and move private dependencies reached only by
/// receiver templates to the receiver section. An ordinary call never needs to read those private fragments.
fn retain_reachable(
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    receivers: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
) -> BTreeMap<CanonicalSymbolId, DeclarationCoverage> {
    let ordinary = reachable(public.clone(), library, admitted, declarations, &BTreeSet::new());
    let required = receivers
        .values()
        .flat_map(|entry| &entry.requirements)
        .filter(|identity| owned_by(identity, library))
        .cloned()
        .collect();
    let receiver_only = reachable(required, library, admitted, declarations, &ordinary);
    receivers.extend(admitted.extract_if(.., |identity, _| receiver_only.contains(identity)));
    let receiver_context = declarations
        .extract_if(.., |identity, _| receiver_only.contains(identity))
        .collect();
    admitted.retain(|identity, _| ordinary.contains(identity));
    declarations.retain(|identity, _| ordinary.contains(identity));
    receiver_context
}

/// Walk checked declaration requirements once, including separately addressed type context. A dependency already
/// authenticated through the ordinary surface need not appear a second time in a receiver section.
fn reachable(
    mut pending: BTreeSet<CanonicalSymbolId>,
    library: &str,
    admitted: &BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    earlier: &BTreeSet<CanonicalSymbolId>,
) -> BTreeSet<CanonicalSymbolId> {
    let mut reached = BTreeSet::new();
    while let Some(identity) = pending.pop_first() {
        if earlier.contains(&identity) || !reached.insert(identity.clone()) {
            continue;
        }
        if let Some(DeclarationCoverage::TypeContext { owner }) = declarations.get(&identity) {
            pending.insert(owner.clone());
        }
        if let Some(entry) = admitted.get(&identity) {
            pending.extend(
                entry
                    .requirements
                    .iter()
                    .filter(|required| owned_by(required, library))
                    .cloned(),
            );
        }
    }
    reached
}

/// Start eligible identities at uncovered unless the check describes a compiler-provided Rust carrier.
///
/// An identity no later phase reaches keeps this answer, which is the safe direction: a consumer refuses a
/// declaration this package could not publish, rather than attempting one whose payload was never written. Later
/// phases may replace this reason with a more specific one, or supersede it entirely once the declaration is
/// encoded, but nothing reaches `Covered` without surviving every phase in between.
pub(super) fn uncovered_owned_declarations(
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
) -> BTreeMap<CanonicalSymbolId, DeclarationCoverage> {
    public
        .iter()
        .filter(|identity| owned_by(identity, library))
        .map(|identity| {
            (
                identity.clone(),
                if identity.kind == crate::SemanticSourceTargetKind::Rusttype {
                    DeclarationCoverage::CompilerProvided
                } else {
                    DeclarationCoverage::Uncovered(CoverageReason::NoExecutableDeclaration)
                },
            )
        })
        .collect()
}

/// Return whether a canonical identity is declared by this package rather than reached through a dependency.
pub(super) fn owned_by(identity: &CanonicalSymbolId, library: &str) -> bool {
    matches!(&identity.origin, crate::SymbolOrigin::Package { library: owner, .. } if owner == library)
}

/// Project every declaration this package owns, admitting what survives and recording why the rest did not.
///
/// Each declaration kind reaches the same two outcomes through its own projection: admitted with its requirements,
/// or uncovered with the reason a consumer is told. Nothing here decides whether a requirement can actually be met
/// — that is a whole-package question, answered next.
pub(super) fn project_declarations(
    modules: &[BodyIrModule],
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    unrepresentable: &BTreeSet<CanonicalSymbolId>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    refusal_sites: &mut BTreeMap<CanonicalSymbolId, (HirSourceSpan, Option<String>)>,
) -> Result<BTreeMap<CanonicalSymbolId, AdmittedDeclaration>, ExecutableRepresentationError> {
    let mut admitted = BTreeMap::new();
    let native_callables = modules
        .iter()
        .flat_map(|module| &module.loaf_callables)
        .collect::<Vec<_>>();
    for module in modules {
        for value in &module.static_declarations {
            if !declarations.contains_key(&value.canonical) {
                continue;
            }
            match publication::project_static(value, module, library, public) {
                Ok((value, requirements)) => {
                    admitted.insert(
                        value.canonical.clone(),
                        AdmittedDeclaration {
                            declaration: ExecutableDeclaration::Static(value),
                            requirements,
                        },
                    );
                }
                Err(reason) => {
                    declarations.insert(value.canonical.clone(), DeclarationCoverage::Uncovered(reason));
                }
            }
        }
        for value in &module.type_alias_declarations {
            if !declarations.contains_key(&value.canonical) {
                continue;
            }
            match publication::project_type_alias(value, module, library, public) {
                Ok((value, requirements)) => {
                    admitted.insert(
                        value.canonical.clone(),
                        AdmittedDeclaration {
                            declaration: ExecutableDeclaration::TypeAlias(value),
                            requirements,
                        },
                    );
                }
                Err(reason) => {
                    declarations.insert(value.canonical.clone(), DeclarationCoverage::Uncovered(reason));
                }
            }
        }
        for value in &module.constant_declarations {
            if declarations.contains_key(&value.canonical) {
                match publication::project_constant(value, module, library, public) {
                    Ok((value, requirements)) => {
                        admitted.insert(
                            value.canonical.clone(),
                            AdmittedDeclaration {
                                declaration: ExecutableDeclaration::Constant(value),
                                requirements,
                            },
                        );
                    }
                    Err(reason) => {
                        declarations.insert(value.canonical.clone(), DeclarationCoverage::Uncovered(reason));
                    }
                }
            }
        }
        // ---- Bodies: the executable declarations a consumer calls ----
        for body in &module.bodies {
            let Some(identity) = body.canonical.as_ref() else {
                continue;
            };
            if !declarations.contains_key(identity) {
                continue;
            }
            // A compiled implementation publishes its declaration independently; a consumer-instantiated body must
            // retain the full executable closure and its ordinary refusal vocabulary.
            let mut location = None;
            let mut form = None;
            let projected = if publishes_compiled_frame(module, body) {
                publication::project_compiled_frame(body, module, library, public)
            } else if unrepresentable.contains(identity) {
                if let Some((description, span)) = body.first_representation_gap_at() {
                    location = Some(span);
                    form = Some(description.to_owned());
                }
                Err(CoverageReason::UnsupportedConstruct)
            } else {
                publication::project_callable(body, module, library, public, &native_callables, &mut location)
            };
            match projected {
                Ok((declaration, requirements)) => {
                    admitted.insert(
                        identity.clone(),
                        AdmittedDeclaration {
                            declaration,
                            requirements,
                        },
                    );
                }
                Err(reason) => {
                    declarations.insert(identity.clone(), DeclarationCoverage::Uncovered(reason));
                    refusal_sites.insert(identity.clone(), (location.unwrap_or(body.span), form));
                }
            }
        }

        project_nominals(module, library, public, &native_callables, &mut admitted, declarations);
        project_enums(module, library, public, &mut admitted, declarations)?;
    }
    Ok(admitted)
}

/// Compiled callables retain declaration frames independently of their implementation's portable closure.
/// Open owners, trait defaults and generator producers still require their executable governed representation.
pub(super) fn publishes_compiled_frame(module: &BodyIrModule, body: &Body) -> bool {
    let Some(identity) = crate::body_ir::LoafCallable::compiled_identity(body) else {
        return false;
    };
    !module.body_requires_instantiation(body)
        && !body.is_generator()
        && !module
            .decorated_bindings
            .iter()
            .any(|binding| binding.original_body.canonical.as_ref() == Some(identity))
        && !module
            .static_declarations
            .iter()
            .any(|storage| &storage.canonical == identity)
        && matches!(
            identity.kind,
            crate::SemanticSourceTargetKind::Function
                | crate::SemanticSourceTargetKind::Method
                | crate::SemanticSourceTargetKind::Property
        )
}

/// The checked trait dispatch slots `owner` fills, each concrete implementation and the slot it fills added to
/// `requirements`.
///
/// A checked lazy default records dispatch eligibility, not a call: its body is required only when a consumer selects
/// that exact slot, so unrelated defaults cannot invalidate the owner's layout. A native identity, such as a Rust
/// trait's method, requires no Incan fragment.
fn owned_trait_implementations(
    module: &BodyIrModule,
    owner: &CanonicalSymbolId,
    requirements: &mut BTreeSet<CanonicalSymbolId>,
) -> Vec<crate::body_ir::TraitImplementation> {
    let implementations = module
        .trait_implementations
        .iter()
        .filter(|implementation| implementation.owner == *owner)
        .cloned()
        .collect::<Vec<_>>();
    for implementation in &implementations {
        if implementation.implementation == implementation.method {
            continue;
        }
        for required in [&implementation.method, &implementation.implementation] {
            if !matches!(required.origin, crate::SymbolOrigin::RustCrate(_)) {
                requirements.insert(crate::body_ir::callable_slot_owner(required).unwrap_or_else(|| required.clone()));
            }
        }
    }
    implementations
}

/// Project public nominal layouts and retain checked trait slots without synthesizing consumer dispatch. Default
/// frames select their native callees from the whole package's inventory, as callable bodies do: the driver joins
/// every module's checked native calls into one inventory before publication.
pub(super) fn project_nominals(
    module: &BodyIrModule,
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    native_callables: &[&crate::body_ir::LoafCallable],
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) {
    // ---- Nominals: models and classes, whose members are addressed through them ----
    for nominal in &module.nominal_declarations {
        if !declarations.contains_key(&nominal.canonical) {
            continue;
        }
        match publication::project_nominal(nominal, module, library, public, native_callables) {
            Ok(publication::ProjectedNominal {
                nominal,
                mut requirements,
                callables,
            }) => {
                let implementations = owned_trait_implementations(module, &nominal.canonical, &mut requirements);
                let identity = nominal.canonical.clone();
                // A layout without native default calls keeps its earlier form, so its fragment bytes are unchanged.
                let declaration = if !callables.is_empty() {
                    ExecutableDeclaration::NominalWithCallables {
                        nominal,
                        implementations,
                        callables,
                    }
                } else if implementations.is_empty() {
                    ExecutableDeclaration::Nominal(nominal)
                } else {
                    ExecutableDeclaration::NominalWithTraits(nominal, implementations)
                };
                admitted.insert(
                    identity,
                    AdmittedDeclaration {
                        declaration,
                        requirements,
                    },
                );
            }
            Err(reason) => {
                declarations.insert(nominal.canonical.clone(), DeclarationCoverage::Uncovered(reason));
            }
        }
    }

    for identity in &module.trait_declarations {
        if declarations.contains_key(identity) {
            admitted.insert(
                identity.clone(),
                AdmittedDeclaration {
                    declaration: ExecutableDeclaration::Trait(identity.clone()),
                    requirements: BTreeSet::new(),
                },
            );
        }
    }
}

/// Project normal, fieldless, and value enums using the same checked-candidate boundary.
pub(super) fn project_enums(
    module: &BodyIrModule,
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) -> Result<(), ExecutableRepresentationError> {
    // ---- Enums: retain every checked variant required by the complete layout ----
    for value in &module.enum_declarations {
        if !declarations.contains_key(&value.canonical) {
            continue;
        }
        match publication::project_enum(value, module, library, public) {
            Ok((value, mut requirements)) => {
                // An enum's adoptions dispatch to its own implementations exactly as a nominal's do, so they travel
                // with the layout; an enum that adopts nothing keeps its earlier form and fragment bytes.
                // A value enum publishes its layout beside its scalar declaration, which keeps its earlier form.
                let identity = value.canonical.clone();
                let value_enum = module
                    .value_enum_declarations
                    .iter()
                    .any(|declaration| declaration.canonical == identity);
                let implementations = if value_enum {
                    Vec::new()
                } else {
                    owned_trait_implementations(module, &identity, &mut requirements)
                };
                let declaration = if implementations.is_empty() {
                    ExecutableDeclaration::Enum(value)
                } else {
                    ExecutableDeclaration::EnumWithTraits(value, implementations)
                };
                admitted.insert(
                    identity,
                    AdmittedDeclaration {
                        declaration,
                        requirements,
                    },
                );
            }
            Err(reason) => {
                declarations.insert(value.canonical.clone(), DeclarationCoverage::Uncovered(reason));
            }
        }
    }
    //
    // Every variant must have a retained checked identity. Publication of internal context does not make its
    // variants importable. Neither kind carries requirements: a variant has no payload to depend on.
    //
    // Value enums additionally retain their checked native layout: the scalar registry cannot substitute for
    // the carrier's derive selections or canonical member addresses.
    for value in &module.fieldless_enum_declarations {
        if admitted.contains_key(&value.canonical)
            || !declarations.contains_key(&value.canonical)
            || !value.variants.iter().all(|variant| public.contains(&variant.canonical))
        {
            continue;
        }
        let mut value = value.clone();
        stamp_declaration_id(&mut value.direct_declaration_id, &value.canonical, "enum")?;
        for variant in &mut value.variants {
            stamp_declaration_id(&mut variant.direct_declaration_id, &variant.canonical, "variant")?;
        }
        admitted.insert(
            value.canonical.clone(),
            AdmittedDeclaration {
                declaration: ExecutableDeclaration::FieldlessEnum(value),
                requirements: BTreeSet::new(),
            },
        );
    }

    for value in &module.value_enum_declarations {
        if !declarations.contains_key(&value.canonical)
            || !value.variants.iter().all(|variant| public.contains(&variant.canonical))
        {
            continue;
        }
        let Some(AdmittedDeclaration {
            declaration: ExecutableDeclaration::Enum(layout),
            requirements,
        }) = admitted.remove(&value.canonical)
        else {
            declarations.insert(
                value.canonical.clone(),
                DeclarationCoverage::Uncovered(CoverageReason::NoExecutableDeclaration),
            );
            continue;
        };
        let mut value = value.clone();
        stamp_declaration_id(&mut value.direct_declaration_id, &value.canonical, "value enum")?;
        for variant in &mut value.variants {
            stamp_declaration_id(&mut variant.direct_declaration_id, &variant.canonical, "variant")?;
        }
        admitted.insert(
            value.canonical.clone(),
            AdmittedDeclaration {
                declaration: ExecutableDeclaration::ValueEnumWithLayout(value, layout),
                requirements,
            },
        );
    }
    Ok(())
}

/// Replace a declaration's source-local address with the package-scoped projection of its canonical identity.
///
/// `what` names the thing in the refusal, so an enum and its variants are distinguishable in a diagnostic that
/// otherwise reports the same failure twice.
pub(super) fn stamp_declaration_id(
    slot: &mut CompilerNodeId,
    canonical: &CanonicalSymbolId,
    what: &str,
) -> Result<(), ExecutableRepresentationError> {
    *slot = publication::declaration_id(canonical).map_err(|_| malformed(format!("{what} has no canonical owner")))?;
    Ok(())
}

/// Drop admitted declarations whose own-package requirements are not themselves admitted, to a fixed point.
///
/// One pass is not enough: dropping a declaration can strand a second that required it. Repeating until nothing
/// more is rejected makes the result independent of iteration order, which is what lets mutual public recursion
/// resolve the same way every build.
pub(super) fn retain_only_satisfiable(
    library: &str,
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) {
    loop {
        let rejected = admitted
            .iter()
            .filter(|(_, entry)| {
                entry.requirements.iter().any(|required| {
                    owned_by(required, library)
                        && !admitted.contains_key(required)
                        && match declarations.get(required) {
                            Some(DeclarationCoverage::CompilerProvided) => false,
                            Some(DeclarationCoverage::TypeContext { owner }) => !admitted.contains_key(owner),
                            _ => true,
                        }
                })
            })
            .map(|(identity, _)| identity.clone())
            .collect::<Vec<_>>();
        if rejected.is_empty() {
            break;
        }
        for identity in rejected {
            admitted.remove(&identity);
            declarations.insert(
                identity,
                DeclarationCoverage::Uncovered(CoverageReason::RequiredDeclarationUnavailable),
            );
        }
    }
}

/// Point each admitted type's members at their owner, including demanded generated value-enum methods.
///
/// A field or variant is not separately addressable: it is reached through the declaration that owns it. Recording
/// the owner lets a consumer resolve a member identity without the package publishing a fragment per member.
pub(super) fn record_type_context_members(
    admitted: &BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) {
    let required_members: BTreeSet<_> = admitted.values().flat_map(|entry| entry.requirements.iter()).collect();
    for (owner, entry) in admitted {
        let value = match &entry.declaration {
            ExecutableDeclaration::ValueEnum(value) | ExecutableDeclaration::ValueEnumWithLayout(value, _) => value,
            _ => continue,
        };
        for member in publication::generated_value_enum_members(value) {
            if required_members.contains(&member) {
                declarations.insert(member, DeclarationCoverage::TypeContext { owner: owner.clone() });
            }
        }
    }
    for (identity, entry) in admitted {
        // Layouts own addressable members; bodies, traits, constants, aliases and storage are addressed directly.
        let members: Vec<&CanonicalSymbolId> = match &entry.declaration {
            ExecutableDeclaration::Nominal(value)
            | ExecutableDeclaration::NominalWithTraits(value, _)
            | ExecutableDeclaration::NominalWithCallables { nominal: value, .. } => value
                .field_identities
                .iter()
                .filter(|field| {
                    value.class_inheritance.is_none()
                        || field.origin == identity.origin
                            && identity.declaration_span.start <= field.declaration_span.start
                            && field.declaration_span.end <= identity.declaration_span.end
                })
                .chain(value.validated_constructor.iter().map(|contract| &contract.constructor))
                .collect(),
            ExecutableDeclaration::FieldlessEnum(value) => {
                value.variants.iter().map(|variant| &variant.canonical).collect()
            }
            ExecutableDeclaration::ValueEnum(value) | ExecutableDeclaration::ValueEnumWithLayout(value, _) => {
                value.variants.iter().map(|variant| &variant.canonical).collect()
            }
            ExecutableDeclaration::Enum(value) | ExecutableDeclaration::EnumWithTraits(value, _) => {
                value.variants.iter().map(|variant| &variant.canonical).collect()
            }
            ExecutableDeclaration::Body(_)
            | ExecutableDeclaration::NativeBody { .. }
            | ExecutableDeclaration::CompiledCallableFrame { .. }
            | ExecutableDeclaration::DecoratedBody { .. }
            | ExecutableDeclaration::InvocationDecoratedBody { .. }
            | ExecutableDeclaration::GenericDecoratedBody { .. }
            | ExecutableDeclaration::Trait(_)
            | ExecutableDeclaration::Constant(_) => Vec::new(),
            ExecutableDeclaration::TypeAlias(_)
            | ExecutableDeclaration::Static(_)
            | ExecutableDeclaration::ClassReceiverBodies(_)
            | ExecutableDeclaration::ClassReceiverMembers(_)
            | ExecutableDeclaration::CheckedCallable(..) => Vec::new(),
        };
        for member in members {
            declarations.insert(
                member.clone(),
                DeclarationCoverage::TypeContext {
                    owner: identity.clone(),
                },
            );
        }
    }
}

/// Record how checked trait slots execute when they have no separately admitted fragment.
pub(super) fn record_trait_slots(
    admitted: &BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    declarations: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) {
    for (identity, entry) in admitted {
        if !matches!(entry.declaration, ExecutableDeclaration::Trait(_)) {
            continue;
        }
        let compiler_iterator = is_standard_iterator(identity);
        for (member, coverage) in declarations.iter_mut() {
            if member.kind == crate::SemanticSourceTargetKind::Method
                && member.origin == identity.origin
                && member.declaration_span.start >= identity.declaration_span.start
                && member.declaration_span.end <= identity.declaration_span.end
                && !admitted.contains_key(member)
            {
                if compiler_iterator
                    && incan_lang::lang::surface::methods::iterator_methods::from_str(&member.declaration_name)
                        .is_some()
                {
                    *coverage = DeclarationCoverage::CompilerProvided;
                } else if coverage.refusal_reason() == Some(CoverageReason::NoExecutableDeclaration) {
                    *coverage = DeclarationCoverage::TypeContext {
                        owner: identity.clone(),
                    };
                }
            }
        }
    }
}

/// Match the checked trait owner against the same standard Iterator identity used by protocol calls.
fn is_standard_iterator(identity: &CanonicalSymbolId) -> bool {
    use incan_lang::lang::traits;

    let iterator = traits::TraitId::Iterator;
    identity.declaration_name == traits::as_str(iterator)
        && matches!(identity.origin, crate::SymbolOrigin::Package { .. })
        && canonical_module_identity(identity).is_some_and(|module| {
            traits::from_qualified_str(&format!("{module}::{}", identity.declaration_name)) == Some(iterator)
        })
}

/// Publish an independently readable Crumb index followed by the Crumb declaration records it addresses.
#[allow(clippy::too_many_arguments)]
fn encode_surface(
    library: &str,
    package_version: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    admitted: BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    mut declarations: BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
    linked_layout: Option<LinkedLayoutProducer<'_>>,
    sources: &BTreeMap<&str, PublicationSource<'_>>,
    mut refusal_sites: BTreeMap<CanonicalSymbolId, (HirSourceSpan, Option<String>)>,
) -> Result<(Vec<u8>, Vec<PublicationRefusal>), ExecutableRepresentationError> {
    // ---- Payloads: encode in canonical order across public and implementation declarations ----
    let mut payload = Vec::new();
    let mut line_indexes = BTreeMap::new();
    for (identity, mut entry) in admitted {
        let witness = linked_layout.and_then(|produce| produce(&mut entry.declaration));
        let encoded = encode_declaration(
            &identity,
            &entry.declaration,
            witness.as_ref(),
            sources,
            &mut line_indexes,
        )?;
        declarations.insert(
            identity,
            DeclarationCoverage::Covered {
                offset: u64::try_from(payload.len()).map_err(|_| malformed("payload offset exceeds wire range"))?,
                length: u64::try_from(encoded.len()).map_err(|_| malformed("fragment length exceeds wire range"))?,
                requirements: entry.requirements.into_iter().collect(),
            },
        );
        payload.extend(encoded);
    }

    // ---- Indexes: public membership stays identical to the finalized manifest ----
    let implementation = declarations
        .extract_if(.., |identity, _| !public.contains(identity))
        .collect();
    let uncovered = declarations
        .iter()
        .filter_map(|(identity, coverage)| {
            let reason = coverage.refusal_reason()?;
            let (span, form) = refusal_sites
                .remove(identity)
                .unwrap_or((identity.declaration_span, None));
            Some(PublicationRefusal {
                identity: identity.clone(),
                reason,
                span,
                form,
            })
        })
        .collect();
    let index = SurfaceIndex {
        library: library.to_owned(),
        package_version: package_version.to_owned(),
        declarations,
        implementation,
    };
    // ---- Directory: use the same bounded Crumb model in streaming and in-memory readers ----
    let mut bytes = crumb_projection::write(Kind::Index, &index)?;
    let _ = crumb_projection::split(&bytes, super::MAX_SURFACE_INDEX_BYTES)?;
    bytes.extend(payload);
    Ok((bytes, uncovered))
}

/// Place executable frames in the common callable inventory. Declaration and inheritance records carry addresses
/// and checked requirements, leaving already compiled calls on their small declaration-only frames.
fn address_implementations(
    bodies: &mut CheckedBodies<'_>,
    ordinary: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    receivers: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    sources: &BTreeMap<&str, PublicationSource<'_>>,
) -> Result<(), ExecutableRepresentationError> {
    let mut line_indexes = BTreeMap::new();
    for (identity, entry) in ordinary.iter_mut().chain(receivers.iter_mut()) {
        if entry.declaration.portable_body().is_some() {
            let range = bodies.project(identity, || {
                encode_declaration(identity, &entry.declaration, None, sources, &mut line_indexes)
            })?;
            entry.declaration = ExecutableDeclaration::CheckedCallable(identity.clone(), range);
        }
    }
    for entry in receivers.values_mut() {
        let ExecutableDeclaration::ClassReceiverBodies(bundle) = &mut entry.declaration else {
            continue;
        };
        let mut members = BTreeMap::new();
        for body in std::mem::take(&mut bundle.bodies) {
            let identity = body
                .canonical
                .clone()
                .ok_or_else(|| malformed("receiver body has no checked identity"))?;
            let range = bodies.project(&identity, || {
                encode_declaration(
                    &identity,
                    &ExecutableDeclaration::Body(Box::new(body)),
                    None,
                    sources,
                    &mut line_indexes,
                )
            })?;
            members.insert(identity, range);
        }
        entry.declaration = ExecutableDeclaration::ClassReceiverMembers(ClassReceiverMembers {
            owner: bundle.owner.clone(),
            members,
            callables: std::mem::take(&mut bundle.callables),
        });
    }
    Ok(())
}

/// Encode a checked declaration and its producer coordinates when it supplies an instantiable body.
fn encode_declaration<'source>(
    identity: &CanonicalSymbolId,
    declaration: &ExecutableDeclaration,
    witness: Option<&(String, String)>,
    sources: &BTreeMap<&'source str, PublicationSource<'_>>,
    line_indexes: &mut BTreeMap<&'source str, Vec<usize>>,
) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let source = if let Some(body) = declaration.portable_body()
        && let Some(owner) = canonical_module_identity(identity)
        && let Some((owner, source)) = sources.get_key_value(owner.as_str())
    {
        let starts = line_indexes
            .entry(*owner)
            .or_insert_with(|| source_locations::line_starts(source.text));
        Some(PublishedSource::from_index(source.file, starts, body.span))
    } else {
        None
    };
    let fields = declaration
        .nominal()
        .map(|nominal| trait_fields(std::slice::from_ref(nominal)))
        .unwrap_or_default();
    if let Some((specialization, version)) = witness {
        linked_layout_codec::validate(specialization, version)?;
    }
    crumb_projection::write(Kind::Declaration, &(declaration, source, witness, fields))
}

/// Normalize codec and contract errors without coupling this layer to package filesystem diagnostics.
pub(super) fn malformed(reason: impl Into<String>) -> ExecutableRepresentationError {
    ExecutableRepresentationError::Malformed { reason: reason.into() }
}
