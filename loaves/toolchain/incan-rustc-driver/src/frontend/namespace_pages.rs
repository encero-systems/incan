//! Restore editable namespaces from request-local pages or the pinned store selected by Oven.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use incan_frontend::checker_records::{
    ExecutableScopeWitness, GraphNamespaceHeader, GraphNamespaceRecord, RecordAdapterFault,
};
use incan_frontend::typechecker::executable_frames::restore_graph_executable_namespace;
use incan_semantics_core::body_ir::{BodyIrModule, SharedIdentities};
use incan_semantics_core::executable_representation::visit_executable_namespace_scopes;
use internal_models::{GraphNamespaceView, NamespaceReference};
use internal_models_native::namespace_layout_records::NamespacePlanningProjection;
use internal_models_native::{MappedView, PreparedWireReader};

use super::CheckedProgram;
use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::{FrameAccess, PlanningFrames, ResidentInterfaces, admit_header};
use super::namespace_crumb;
use super::namespace_layout_pages::{LayoutPages, admit_layouts, needs_layouts, reference_for};
use crate::byte_lengths::recorded_length;
use incan_frontend::package_paths::AdoptedTables;

const RETAINED_BODY_BYTES: usize = 128 * 1024 * 1024;
const RETAINED_NAMESPACES: usize = 512;
const MAX_PAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProgramScope {
    bakery: PathBuf,
    project: PathBuf,
}

/// The graph selected these exact immutable producer bytes. Both values survive a fresh request's staging directory.
#[derive(Debug, PartialEq, Eq)]
struct NamespaceDigest {
    frame: Option<(Vec<u8>, bool)>,
    value: String,
}

impl NamespaceDigest {
    /// Take the frame and value digests a selected store reference seals.
    fn from_reference(reference: &NamespaceReference) -> Self {
        Self {
            frame: Some((reference.frame_digest.clone(), reference.inline_value)),
            value: reference.value_digest.clone(),
        }
    }

    /// Whether `reference` names the same value and, when a frame sealed this digest, the same frame. A value the
    /// compiler just published has no frame yet, so it matches any frame.
    fn matches(&self, reference: &NamespaceReference) -> bool {
        self.value == reference.value_digest
            && self.frame.as_ref().is_none_or(|(digest, inline_value)| {
                digest == &reference.frame_digest && *inline_value == reference.inline_value
            })
    }
}

#[derive(Debug)]
struct SelectedBody {
    digest: NamespaceDigest,
    header: Option<Arc<GraphNamespaceHeader>>,
    interface_digest: Option<namespace_crumb::InterfaceDigest>,
    wire_bytes: usize,
    executable_scopes: Vec<ExecutableScopeWitness>,
    /// The package paths the body names, with what they named when it was read or written. A body kept decoded is
    /// lent again only while they resolve the same; none when the body names no package path.
    tables: Option<AdoptedTables>,
    /// Exact authored bytes held only until the backend returns a reusable decoded body.
    authored: Option<MappedView>,
    preparation: Option<NamespacePlanningProjection>,
    /// Native meanings belong to this exact selected source generation, alongside its reusable decoded body.
    native_meanings: Option<Arc<incan_lowering::AuthoredFrameMeanings>>,
}

struct ResidentBody {
    selected: SelectedBody,
    body: ResidentBodyIr,
}

/// Own one representation. A worker can decode the bytes it already published when native preparation moved
/// parts of the decoded representation into an invocation-specific context.
enum ResidentBodyIr {
    Decoded(BodyIrModule),
    Authored(MappedView),
}

struct ResidentBodies {
    scope: ProgramScope,
    values: HashMap<String, ResidentBody>,
    wire_bytes: usize,
    installed_interfaces: Arc<ResidentInterfaces>,
    planning: PlanningFrames,
}

static RESIDENT: Mutex<Option<ResidentBodies>> = Mutex::new(None);

/// Sorted frame addresses owned by one request. Oven keeps the producing snapshot leased until the request ends.
#[derive(Debug, Default)]
pub(super) struct NamespacePages {
    references: Vec<NamespaceReference>,
    /// The header beside each offered frame, sorted like `references`; empty when Oven offers none.
    headers: Vec<NamespaceReference>,
    interfaces: Vec<NamespaceReference>,
    layouts: Option<LayoutPages>,
    access: Option<FrameAccess>,
    scope: Option<ProgramScope>,
    installed_interfaces: Option<Arc<ResidentInterfaces>>,
    admissions: Mutex<HashMap<String, Arc<GraphNamespaceHeader>>>,
    checked: Mutex<HashMap<String, SelectedBody>>,
    pub(super) scope_access: Arc<GraphScopeAccess>,
}

/// Prepare one closed graph executable dictionary per installed compiler process.
pub(super) static EXECUTABLE_NAMESPACE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_namespace_reader);

impl NamespacePages {
    /// Whether this request selects and publishes source planning companions.
    pub(super) fn publishes_planning(&self) -> bool {
        self.layouts.is_some()
    }

    /// Read the bounded transport once. Older installations write ordinary keyed namespace files.
    pub(super) fn open(
        directory: &Path,
        bakery: Option<&Path>,
        project: &Path,
        retain_bodies: bool,
    ) -> Result<Self, String> {
        use internal_models_native::{
            namespace_header_key, namespace_header_reference_filename, namespace_interface_key,
            namespace_interface_reference_filename, namespace_key, namespace_layout_candidate_filename,
            namespace_layout_key, namespace_layout_reference_filename,
        };
        GraphScopeAccess::validate_format(directory)?;
        let scope_access = Arc::new(GraphScopeAccess::new(directory, bakery));
        let frames = read_references(
            directory,
            &internal_models::namespace_reference_filename(),
            namespace_key,
        )?;
        let layouts = read_references(directory, &namespace_layout_reference_filename(), namespace_layout_key)?;
        if frames.is_none() && layouts.is_none() {
            return Ok(Self::with_selection(
                Vec::new(),
                bakery,
                project,
                retain_bodies,
                scope_access,
            ));
        }
        let bakery = bakery
            .and_then(Path::to_str)
            .ok_or("namespace frame references require a UTF-8 Bakery anchor")?;
        let mut selection = Self::with_selection(
            frames.unwrap_or_default(),
            Some(Path::new(bakery)),
            project,
            retain_bodies,
            scope_access,
        );
        let access = FrameAccess::new(bakery, selection.take_planning());
        selection.access = Some(access.clone());
        selection.headers = read_references(directory, &namespace_header_reference_filename(), namespace_header_key)?
            .unwrap_or_default();
        selection.interfaces = read_references(
            directory,
            &namespace_interface_reference_filename(),
            namespace_interface_key,
        )?
        .unwrap_or_default();
        if let Some(layouts) = layouts {
            let previous =
                read_references(directory, &namespace_layout_candidate_filename(), namespace_key)?.unwrap_or_default();
            selection.layouts = Some(LayoutPages {
                layouts,
                previous,
                access,
                scopes: Arc::clone(&selection.scope_access),
                selections: Mutex::default(),
            });
        }
        Ok(selection)
    }

    /// Retain decoded Body IR only under the exact addresses selected for this request.
    fn with_selection(
        references: Vec<NamespaceReference>,
        bakery: Option<&Path>,
        project: &Path,
        retain_bodies: bool,
        scope_access: Arc<GraphScopeAccess>,
    ) -> Self {
        let scope = bakery.filter(|_| retain_bodies).map(|bakery| ProgramScope {
            bakery: bakery.to_owned(),
            project: project.to_owned(),
        });
        let installed_interfaces = if let Some(scope) = &scope
            && let Ok(mut resident) = RESIDENT.lock()
        {
            let contents = resident.get_or_insert_with(|| ResidentBodies {
                scope: scope.clone(),
                values: HashMap::new(),
                wire_bytes: 0,
                installed_interfaces: Arc::default(),
                planning: PlanningFrames::default(),
            });
            if &contents.scope != scope {
                contents.scope = scope.clone();
                contents.values.clear();
                contents.wire_bytes = 0;
                contents.installed_interfaces = Arc::default();
                contents.planning = PlanningFrames::default();
            }
            contents.values.retain(|source, cached| {
                references
                    .binary_search_by(|reference| reference.key.identity.as_str().cmp(source))
                    .is_ok_and(|index| cached.selected.digest.matches(&references[index]))
            });
            contents.wire_bytes = contents.values.values().map(|body| body.selected.wire_bytes).sum();
            Some(Arc::clone(&contents.installed_interfaces))
        } else {
            None
        };
        Self {
            references,
            headers: Vec::new(),
            interfaces: Vec::new(),
            layouts: None,
            access: None,
            scope,
            installed_interfaces,
            admissions: Mutex::default(),
            checked: Mutex::default(),
            scope_access,
        }
    }

    /// Recover an admitted namespace through the selected address, verifying both frame and evaluation digests.
    pub(super) fn read(
        &self,
        directory: &Path,
        source: &str,
    ) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
        let Ok(index) = self
            .references
            .binary_search_by(|reference| reference.key.identity.as_str().cmp(source))
        else {
            return read_legacy_namespace(self, directory, source);
        };
        let reference = &self.references[index];
        let admitted = self.read_header(source)?;
        if let Some(mut retained) = self
            .take(source, reference)
            .filter(|retained| self.current(&retained.selected))
        {
            if retained.selected.digest.frame.is_none() {
                retained.selected.digest.frame = Some((reference.frame_digest.clone(), reference.inline_value));
            }
            let mut reread = Vec::new();
            for scope in &mut retained.selected.executable_scopes {
                let held = Arc::clone(&scope.bindings);
                self.scope_access
                    .reuse(source, scope)
                    .map_err(RecordAdapterFault::InvalidField)?;
                if !Arc::ptr_eq(&held, &scope.bindings) {
                    reread.push((held, Arc::clone(&scope.bindings)));
                }
            }
            let body_ir = match retained.body {
                ResidentBodyIr::Decoded(mut body) => {
                    install_reread_scopes(&mut body, &reread);
                    tracing::trace!(target: "incan::invocation", module = source, wire_bytes = retained.selected.wire_bytes,
                        "reused resident namespace Body IR");
                    body
                }
                ResidentBodyIr::Authored(bytes) => {
                    let _decode = tracing::trace_span!(
                        target: "incan::invocation", "incan_rustc_driver::decode_resident_namespace_body_ir",
                        module = source, bytes = bytes.0.len(),
                    )
                    .entered();
                    let Some((body, tables)) =
                        self.decode_body_view(&bytes, source, &mut retained.selected.executable_scopes)?
                    else {
                        return Ok(None);
                    };
                    retained.selected.authored = Some(bytes);
                    retained.selected.tables = tables;
                    body
                }
            };
            let record = GraphNamespaceRecord {
                header: admitted.or_else(|| retained.selected.header.clone()).ok_or_else(|| {
                    RecordAdapterFault::InvalidField("retained namespace body has no selected header".into())
                })?,
                body_ir,
            };
            self.note(source, retained.selected);
            return Ok(Some(record));
        }
        let access = self
            .access
            .as_ref()
            .ok_or_else(|| RecordAdapterFault::InvalidField("namespace frame has no Bakery reader".into()))?;
        let key = &reference.key;
        let key_bytes: usize = [
            &key.family,
            &key.identity_profile,
            &key.origin,
            &key.identity,
            &key.facet,
            &key.context,
        ]
        .iter()
        .map(|field| field.len())
        .sum();
        // A key held in memory is at most `isize::MAX` bytes, which fits an `i64` on every supported target.
        let bytes = reference.length
            - i64::try_from(key_bytes).unwrap_or(i64::MAX)
            - 8 // frame key length prefix
            - 5; // separators in the six-field record key
        let _page = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::restore_namespace",
            module = source, bytes, backing = "bakery"
        )
        .entered();
        let view = {
            let _frame = tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::open_namespace_frame",
                module = source, segment = reference.segment.as_str(), bytes,
            )
            .entered();
            access.frame(source, reference)?
        };
        let record = {
            let _row = tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::admit_namespace_envelope",
                module = source, bytes,
            )
            .entered();
            internal_models::decode_graph_namespace_view(&view).map_err(namespace_codec_error)?
        };
        let mut executable_scopes = Vec::new();
        if let Some(header) = admitted {
            return self.read_with_header(source, reference, record, header);
        }
        let mut tables = None;
        let mut refused = false;
        let admitted = admit_namespace(source, record, |body| {
            match self.decode_body_view(body, source, &mut executable_scopes)? {
                Some((body, read)) => {
                    tables = read;
                    Ok(body)
                }
                None => {
                    refused = true;
                    Err(RecordAdapterFault::InvalidField(
                        "a stored package path is refused".into(),
                    ))
                }
            }
        });
        if refused {
            return Ok(None);
        }
        let Some((record, interface_digest, wire_bytes)) = admitted? else {
            return Ok(None);
        };
        self.note(
            source,
            SelectedBody {
                digest: NamespaceDigest::from_reference(reference),
                header: Some(Arc::clone(&record.header)),
                interface_digest: Some(interface_digest),
                wire_bytes,
                executable_scopes,
                tables,
                authored: None,
                preparation: None,
                native_meanings: None,
            },
        );
        Ok(Some(record))
    }

    /// Decode the executable payload once when its header already supplies the checked inputs.
    fn read_with_header(
        &self,
        source: &str,
        reference: &NamespaceReference,
        record: GraphNamespaceView,
        header: Arc<GraphNamespaceHeader>,
    ) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
        if record.module != source || !record.call_reads_known {
            return Err(RecordAdapterFault::InvalidField(
                "selected namespace body disagrees with its admission header".into(),
            ));
        }
        let mut executable_scopes = Vec::new();
        let wire_bytes = record.body_ir.0.as_bytes().len();
        let Some((body_ir, tables)) = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::decode_namespace_body_ir",
            module = source, bytes = wire_bytes,
        )
        .in_scope(|| self.decode_body_view(&record.body_ir, source, &mut executable_scopes))?
        else {
            return Ok(None);
        };
        if !header.lowering_inputs.is_empty() {
            let owners = graph_witness_owners(&body_ir);
            if header
                .lowering_inputs
                .iter()
                .any(|(owner, _)| owners.get(owner.path()).copied().flatten() != Some(owner.kind()))
            {
                return Err(RecordAdapterFault::InvalidField(
                    "graph namespace lowering witness does not select exactly one Body IR owner".into(),
                ));
            }
        }
        self.note(
            source,
            SelectedBody {
                digest: NamespaceDigest::from_reference(reference),
                header: None,
                interface_digest: None,
                wire_bytes,
                executable_scopes,
                tables,
                authored: None,
                preparation: None,
                native_meanings: None,
            },
        );
        Ok(Some(GraphNamespaceRecord { header, body_ir }))
    }

    /// Decode the selected typed module without copying its immutable input range, reading its package path tables,
    /// and its items' and scopes', through the request's resolver. `None` when a path it names refers to no current
    /// declaration or to more than one: the module is checked again.
    fn decode_body_view(
        &self,
        body: &MappedView,
        source: &str,
        scopes: &mut Vec<ExecutableScopeWitness>,
    ) -> Result<Option<(BodyIrModule, Option<AdoptedTables>)>, RecordAdapterFault> {
        let reader = EXECUTABLE_NAMESPACE
            .as_ref()
            .map_err(|error| RecordAdapterFault::InvalidField(error.clone()))?;
        let mut decode = || {
            let value = internal_models::decode_executable_namespace_view(reader, body)
                .map_err(RecordAdapterFault::InvalidField)?;
            self.restore_typed_body(value, source, scopes)
        };
        let Some(resolver) = self.scope_access.resolver() else {
            return decode().map(|body| Some((body, None)));
        };
        match resolver.read(decode) {
            Ok((body, tables)) => Ok(Some((body?, Some(tables)))),
            Err(incan_frontend::typechecker::CheckedNamespaceError::PackagePath(refusal)) => {
                tracing::trace!(target: "incan::invocation", phase = "namespace_path_refused", module = source,
                    reason = %refusal);
                Ok(None)
            }
            Err(error) => Err(RecordAdapterFault::InvalidField(error.to_string())),
        }
    }

    /// Whether a kept body's package paths resolve now as they did when it was read or written.
    fn current(&self, selected: &SelectedBody) -> bool {
        let Some(tables) = &selected.tables else {
            return true;
        };
        match self.scope_access.resolver() {
            Some(resolver) => resolver.current(tables),
            None => tables.paths.is_empty(),
        }
    }

    /// Retain the exact scope suppliers so a resident body authenticates them in its next snapshot.
    fn restore_typed_body(
        &self,
        value: internal_models::NamespaceAtom,
        source: &str,
        scopes: &mut Vec<ExecutableScopeWitness>,
    ) -> Result<BodyIrModule, RecordAdapterFault> {
        scopes.clear();
        let items = |addresses: &[_]| self.scope_access.items(source, addresses).map_err(String::from);
        restore_graph_executable_namespace(value, source, items, |digest| {
            let witness = self.scope_access.resolve_witness(source, digest)?;
            let bindings = Arc::clone(&witness.bindings);
            scopes.push(witness);
            Ok(bindings)
        })
        .map_err(RecordAdapterFault::InvalidField)
    }

    /// Admit the header and positioned interface of one namespace from the same selection as its Body IR.
    pub(super) fn read_header(
        &self,
        source: &str,
    ) -> Result<Option<incan_frontend::checker_records::GraphNamespaceAdmission>, RecordAdapterFault> {
        let mut admissions = self
            .admissions
            .lock()
            .map_err(|_| RecordAdapterFault::InvalidField("Bakery namespace admissions are poisoned".into()))?;
        if let Some(header) = admissions.get(source) {
            return Ok(Some(Arc::clone(header)));
        }
        let by_source = |reference: &NamespaceReference| reference.key.identity.as_str().cmp(source);
        let (Ok(header), Ok(frame), Some(access)) = (
            self.headers.binary_search_by(by_source),
            self.references.binary_search_by(by_source),
            self.access.as_ref(),
        ) else {
            return Ok(None);
        };
        let interface = reference_for(&self.interfaces, source).ok_or_else(|| {
            RecordAdapterFault::InvalidField("selected namespace header has no checked interface".into())
        })?;
        if self.headers[header].key.origin != self.references[frame].key.origin
            || interface.key.origin != self.references[frame].key.origin
        {
            return Err(RecordAdapterFault::InvalidField(
                "selected namespace records belong to different project origins".into(),
            ));
        }
        let planning = self
            .layouts
            .as_ref()
            .map(|pages| pages.select(source, &self.references[frame]))
            .transpose()
            .map_err(RecordAdapterFault::InvalidField)?
            .flatten();
        if self.layouts.is_some() && planning.is_none() {
            return Err(RecordAdapterFault::InvalidField(format!(
                "selected namespace `{source}` has no planning companion"
            )));
        }
        let selected = admit_header(
            access,
            source,
            &self.headers[header],
            interface,
            self.installed_interfaces.clone(),
            planning.map(|source| source as Arc<dyn incan_frontend::checker_records::NamespacePlanningSource>),
        )?;
        admissions.insert(source.to_owned(), Arc::clone(&selected));
        Ok(Some(selected))
    }

    /// Take the one decoded owner. The cache never keeps a second copy alongside an active compiler.
    fn take(&self, source: &str, reference: &NamespaceReference) -> Option<ResidentBody> {
        let scope = self.scope.as_ref()?;
        let mut resident = RESIDENT.lock().ok()?;
        let held = resident.as_mut().filter(|held| &held.scope == scope)?;
        let entry = held.values.remove(source)?;
        held.wire_bytes -= entry.selected.wire_bytes;
        entry.selected.digest.matches(reference).then_some(entry)
    }

    /// Record the selection made for `source` in this request, for `retain` or `settle` to keep later. Without a
    /// resident scope nothing is recorded.
    fn note(&self, source: &str, selected: SelectedBody) {
        if (self.scope.is_some() || selected.preparation.is_some())
            && let Ok(mut checked) = self.checked.lock()
        {
            checked.insert(source.to_owned(), selected);
        }
    }

    /// Record the compiler's exact value and scope witnesses. The next selected reference supplies its frame seal.
    pub(super) fn publish(
        &self,
        header: Arc<GraphNamespaceHeader>,
        value: String,
        body_ir: MappedView,
        executable_scopes: Vec<ExecutableScopeWitness>,
        tables: Option<AdoptedTables>,
        preparation: Option<NamespacePlanningProjection>,
    ) {
        let source = header.source.clone();
        self.note(
            &source,
            SelectedBody {
                digest: NamespaceDigest { frame: None, value },
                header: Some(header),
                interface_digest: None,
                wire_bytes: body_ir.0.as_bytes().len(),
                executable_scopes,
                tables,
                authored: Some(body_ir),
                preparation,
                native_meanings: None,
            },
        );
    }

    /// Lend prepared native meanings only from the same authenticated source selection that supplied its body.
    pub(super) fn native_meanings(&self, source: &str) -> Option<Arc<incan_lowering::AuthoredFrameMeanings>> {
        self.checked
            .lock()
            .ok()?
            .get(source)?
            .native_meanings
            .as_ref()
            .map(Arc::clone)
    }

    /// Keep a completed native preparation with the source owner that returns its decoded bodies after lowering.
    pub(super) fn retain_native_meanings(&self, source: &str, meanings: Arc<incan_lowering::AuthoredFrameMeanings>) {
        if let Ok(mut checked) = self.checked.lock()
            && let Some(selected) = checked.get_mut(source)
        {
            selected.native_meanings = Some(meanings);
        }
    }

    /// Publish preparations that became available when deferred library namespaces completed native admission.
    /// Earlier layout admission consumes restored companions; this drain consumes each newly published preparation
    /// once and binds its companion to the final namespace digest, without reopening unchanged namespace payloads.
    pub(super) fn publish_completed_layouts(
        &self,
        program: &mut CheckedProgram,
        project: &Path,
        output: &Path,
        recorded: &mut incan_lowering::RecordedLayouts,
    ) -> Result<(), String> {
        let Some(layouts) = &self.layouts else {
            return Ok(());
        };
        let project = incan_loaf_names::physical(project)
            .map_err(|error| format!("cannot resolve project directory {}: {error}", project.display()))?;
        let mut checked = self
            .checked
            .lock()
            .map_err(|_| "checked namespace selections are poisoned")?;
        let admitted = program
            .cacheable_bodies
            .iter()
            .map(|(owner, _)| owner.path())
            .collect::<BTreeSet<_>>();
        for (ir, path) in program.modules[program.own..]
            .iter_mut()
            .zip(&program.files[program.own..])
        {
            let Some(source) = crate::frontend::source_keys::source_key(&project, Path::new(path)) else {
                continue;
            };
            if let Some(current) = checked.get_mut(source.as_str())
                && let Some(preparation) = current.preparation.take()
            {
                let frames = match recorded.authored_frame_meanings(ir.module_id.path()) {
                    Some(meanings) => meanings
                        .frame_witnesses()
                        .iter()
                        .filter(|frame| admitted.contains(frame.owner.as_str()))
                        .cloned()
                        .collect(),
                    None if ir
                        .executable_roles()
                        .all(|(body, role)| !admitted.contains(role.record_node(&body.direct_call_id).path())) =>
                    {
                        Vec::new()
                    }
                    None => {
                        // This compile lowered the module's admitted owners and recorded their frames itself, so a
                        // missing witness is the compiler's own inconsistency: no rebuild of the library can help.
                        return Err(format!(
                            "internal compiler error: this compile lowered admitted owners of `{source}` but recorded no \
                             native frame witnesses for them; please report it with the command that failed"
                        ));
                    }
                };
                layouts.publish(
                    &source,
                    ir,
                    frames,
                    current.digest.value.clone(),
                    preparation,
                    output,
                    recorded,
                )?;
            }
        }
        Ok(())
    }

    /// Resolve the layout companion for each reached project module. Only a module freshly produced in this request
    /// may publish a new companion. Admitted modules use the exact value digest of their selected namespace frame.
    pub(super) fn prepare_layouts(
        &self,
        program: &mut CheckedProgram,
        project: &Path,
        output: &Path,
    ) -> Result<Arc<incan_lowering::RecordedLayouts>, String> {
        let Some(layouts) = &self.layouts else {
            if !program.deferred_namespaces.is_empty() {
                return Err("selected executable namespaces have no planning companions".into());
            }
            return Ok(Arc::default());
        };
        let project = incan_loaf_names::physical(project)
            .map_err(|error| format!("cannot resolve project directory {}: {error}", project.display()))?;
        let mut checked = self
            .checked
            .lock()
            .map_err(|_| "checked namespace selections are poisoned")?;
        let mut recorded = incan_lowering::RecordedLayouts::default();
        let admitted = program.cacheable_bodies.iter().map(|(owner, _)| owner).collect();
        let origins = program.files[program.own..].iter().zip(&program.sources[program.own..]);
        for (ir, (path, text)) in program.modules[program.own..].iter_mut().zip(origins) {
            let Some(source) = crate::frontend::source_keys::source_key(&project, Path::new(path)) else {
                continue;
            };
            if let Some(current) = checked.get_mut(source.as_str())
                && let Some(preparation) = current.preparation.take()
            {
                let frames = incan_lowering::namespace_plan_frames(ir, text, &admitted);
                layouts.publish(
                    &source,
                    ir,
                    frames,
                    current.digest.value.clone(),
                    preparation,
                    output,
                    &mut recorded,
                )?;
                continue;
            }
            let deferred = program.deferred_namespaces.remove(ir.module_id.path());
            if let Some(namespace) = reference_for(&self.references, &source)
                && (deferred.is_some()
                    || checked
                        .get(source.as_str())
                        .is_some_and(|current| current.digest.matches(namespace)))
                && let Some(planning) = layouts.select(&source, namespace)?
            {
                if needs_layouts(ir) {
                    admit_layouts(ir, &planning, &mut recorded)?;
                }
                let rebound = Arc::new(program.rebound_calls.remove(Path::new(path)).unwrap_or_default());
                let frames = if let Some(deferred) = deferred {
                    if deferred.source() != source {
                        return Err("namespace executable selection disagrees with its checked source".into());
                    }
                    let header = self
                        .read_header(&source)
                        .map_err(|error| format!("{error:?}"))?
                        .ok_or("selected namespace executable has no admission header")?;
                    let access = self.access.clone().ok_or("namespace frame has no Bakery reader")?;
                    Some(super::namespace_executable::NamespaceExecutableFrames::new(
                        namespace.clone(),
                        access,
                        Arc::clone(&self.scope_access),
                        Arc::clone(&header.lowering_inputs),
                        ir,
                        deferred.scope_count(),
                    )?)
                } else {
                    None
                };
                recorded.select_plan_frames(ir.module_id.path(), planning.clone(), Arc::clone(&rebound))?;
                if let Some(frames) = frames {
                    let executable = super::namespace_preparation::SelectedExecutable {
                        frames,
                        rebindings: rebound,
                        planning,
                    };
                    recorded.select_executable(ir.module_id.path().to_owned(), Arc::new(executable))?;
                }
            } else if deferred.is_some() {
                return Err(format!("selected namespace `{source}` has no authenticated Plan facts"));
            }
        }
        if !program.deferred_namespaces.is_empty() {
            return Err("selected executable namespaces are outside the current authored sources".into());
        }
        Ok(Arc::new(recorded))
    }

    /// Whether this request has a resident scope and noted a selection for `source`, so its Body IR can be retained.
    pub(super) fn retains(&self, source: &str) -> bool {
        self.scope.is_some() && self.checked.lock().is_ok_and(|checked| checked.contains_key(source))
    }

    /// Move the authoritative Body IR back after the backend has borrowed it. Retain only owned header state.
    pub(super) fn retain(&self, source: &str, body: &mut BodyIrModule) {
        let Some(mut selected) = self.checked.lock().ok().and_then(|mut checked| checked.remove(source)) else {
            return;
        };
        if let Some(digest) = &selected.interface_digest {
            let Some(interface) = digest
                .resolve()
                .ok()
                .and_then(|digest| namespace_crumb::resident_interface(&digest))
            else {
                return;
            };
            if let Some(header) = &mut selected.header {
                Arc::make_mut(header).interface = interface;
            }
        }
        selected.authored = None;
        self.keep(source.to_owned(), selected, || {
            ResidentBodyIr::Decoded(std::mem::replace(body, BodyIrModule::declarations_only(String::new())))
        });
    }

    /// Preserve the available authored bytes under the same bound, after giving decoded bodies first admission.
    pub(super) fn settle(&self) {
        self.keep_planning();
        let pending = self
            .checked
            .lock()
            .ok()
            .map(|mut checked| std::mem::take(&mut *checked));
        for (source, mut selected) in pending.into_iter().flatten() {
            if let Some(body) = selected.authored.take() {
                self.keep(source, selected, || ResidentBodyIr::Authored(body));
            }
        }
    }

    /// Move the previous planning views into the reader without retaining a second mapping directory.
    fn take_planning(&self) -> Option<PlanningFrames> {
        let scope = self.scope.as_ref()?;
        let mut resident = RESIDENT.lock().ok()?;
        let held = resident.as_mut().filter(|held| &held.scope == scope)?;
        Some(std::mem::take(&mut held.planning))
    }

    /// Settle the verified views used this activation beside the namespace cache for the same program.
    fn keep_planning(&self) {
        if let (Some(scope), Some(planning)) = (&self.scope, self.access.as_ref().and_then(FrameAccess::take_planning))
            && let Ok(mut resident) = RESIDENT.lock()
            && let Some(held) = resident.as_mut().filter(|held| &held.scope == scope)
        {
            held.planning = planning;
        }
    }

    /// Hold `source`'s body in the resident cache of this program scope unless that would pass the namespace or byte
    /// bound; `body` is built only once it will be kept.
    fn keep(&self, source: String, selected: SelectedBody, body: impl FnOnce() -> ResidentBodyIr) {
        let Some(scope) = &self.scope else { return };
        let Ok(mut resident) = RESIDENT.lock() else {
            return;
        };
        let Some(held) = resident.as_mut().filter(|held| &held.scope == scope) else {
            return;
        };
        let previous = held.values.get(&source);
        let replaced_bytes = previous.map_or(0, |held| held.selected.wire_bytes);
        let next_bytes = held.wire_bytes - replaced_bytes;
        if (previous.is_none() && held.values.len() >= RETAINED_NAMESPACES)
            || selected.wire_bytes > RETAINED_BODY_BYTES.saturating_sub(next_bytes)
        {
            return;
        }
        let body = body();
        held.wire_bytes = next_bytes + selected.wire_bytes;
        match &body {
            ResidentBodyIr::Decoded(_) => tracing::trace!(target: "incan::invocation",
                module = source.as_str(), wire_bytes = selected.wire_bytes, "kept decoded namespace Body IR"),
            ResidentBodyIr::Authored(_) => tracing::trace!(target: "incan::invocation",
                module = source.as_str(), wire_bytes = selected.wire_bytes, "kept authored namespace encoding"),
        }
        held.values.insert(source, ResidentBody { selected, body });
    }
}

/// Read one bounded transport page, confined to its expected record family and sorted by source.
fn read_references(
    directory: &Path,
    filename: &str,
    expected_key: impl Fn(&str, &str) -> internal_models_native::records::RecordKey,
) -> Result<Option<Vec<NamespaceReference>>, String> {
    let path = directory.join(filename);
    let Some(bytes) = read_transport_page(&path).map_err(|error| format!("cannot read {filename}: {error}"))? else {
        return Ok(None);
    };
    let mut headers = internal_models::decode_namespace_references(&bytes)?;
    let key = |reference: &NamespaceReference| expected_key(&reference.key.origin, &reference.key.identity);
    if headers.iter().any(|reference| reference.key != key(reference)) {
        return Err(format!("{filename} references another record family"));
    }
    headers.sort_unstable_by(|left, right| left.key.identity.cmp(&right.key.identity));
    Ok(Some(headers))
}

/// Report a schema refusal identically for both namespace transports.
fn namespace_codec_error(error: internal_models::CodecFault) -> RecordAdapterFault {
    RecordAdapterFault::InvalidField(format!("graph namespace page refused: {error:?}"))
}

/// Give a kept body the scopes this request read again. A scope whose bindings name a package declaration that moved is
/// read again by `GraphScopeAccess::reuse`; each body scope that held the old bindings then holds the new ones, as a
/// fresh decode would attach them. The bindings are shared, never copied.
fn install_reread_scopes(body: &mut BodyIrModule, reread: &[(SharedIdentities, SharedIdentities)]) {
    if reread.is_empty() {
        return;
    }
    visit_executable_namespace_scopes(body, |scope| {
        if let Some((_, current)) = reread.iter().find(|(held, _)| Arc::ptr_eq(held, scope)) {
            *scope = Arc::clone(current);
        }
    });
}

/// Read a complete namespace offered on its keyed page: a namespace selected by a key alone, or one staged by an Oven
/// that did not offer store references.
///
/// Executable scopes and body items are read only through the request's snapshot, which Oven stages on the graph route
/// alone. A keyed page whose body names a scope or an item is therefore not offered to a request that carries no
/// snapshot, and its module is checked again. A snapshot the request does carry is read as on every other route, and
/// refuses when it cannot be.
fn read_legacy_namespace(
    pages: &NamespacePages,
    root: &Path,
    source: &str,
) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
    let path = root.join(internal_models_native::keyed_namespace_page(source));
    let Some(encoded) = read_transport_page(&path).map_err(|error| {
        RecordAdapterFault::InvalidField(format!("cannot read graph namespace page {}: {error}", path.display()))
    })?
    else {
        return Ok(None);
    };
    let _page = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::restore_namespace", module = source, bytes = encoded.len()).entered();
    let record = internal_models::decode_owned_namespace_view(&encoded).map_err(namespace_codec_error)?;
    let snapshot = root.join(internal_models::reopen_selection_name());
    let carries_snapshot = snapshot.try_exists().map_err(|error| {
        RecordAdapterFault::InvalidField(format!(
            "cannot inspect executable scope snapshot {}: {error}",
            snapshot.display()
        ))
    })?;
    if !carries_snapshot && reads_through_snapshot(&record.body_ir)? {
        tracing::trace!(target: "incan::invocation", phase = "keyed_namespace_needs_scope_snapshot", module = source);
        return Ok(None);
    }
    let mut refused = false;
    let admitted = admit_namespace(source, record, |body| {
        match pages.decode_body_view(body, source, &mut Vec::new())? {
            Some((body, _)) => Ok(body),
            None => {
                refused = true;
                Err(RecordAdapterFault::InvalidField(
                    "a stored package path is refused".into(),
                ))
            }
        }
    });
    if refused {
        // A path the namespace names refers to no current declaration, or to more than one: it is checked again.
        return Ok(None);
    }
    admitted.map(|selected| selected.map(|(record, _, _)| record))
}

/// Whether a stored executable namespace names a scope or an item, which only a snapshot supplies. Its scope and item
/// directories are read without restoring its body.
fn reads_through_snapshot(body: &MappedView) -> Result<bool, RecordAdapterFault> {
    let reader = EXECUTABLE_NAMESPACE
        .as_ref()
        .map_err(|error| RecordAdapterFault::InvalidField(error.clone()))?;
    let fields =
        internal_models_native::checked_projection_fields(reader, body, &[b"scopes".to_vec(), b"items_".to_vec()])
            .map_err(RecordAdapterFault::InvalidField)?;
    use internal_models::NamespaceAtom;
    // A scope directory is one page of digests, or the pages over them; a paged one names more than one scope.
    match fields.as_slice() {
        [NamespaceAtom::Fields(scopes), NamespaceAtom::Items(items)] => Ok(!items.is_empty()
            || scopes.iter().any(|field| match &field.value {
                NamespaceAtom::Items(entries) => entries.iter().any(|digest| !matches!(digest, NamespaceAtom::Missing)),
                _ => false,
            })),
        _ => Err(RecordAdapterFault::InvalidField(
            "executable namespace scope or item directory is not a list".into(),
        )),
    }
}

/// Read the row naming the Loaf interfaces of a namespace offered on its keyed page, when the request offers one.
pub(super) fn read_loaf_interfaces(root: &Path, source: &str) -> Result<Option<Vec<u8>>, RecordAdapterFault> {
    let path = root.join(internal_models_native::namespace_loaf_interfaces_page(source));
    read_transport_page(&path).map_err(|error| {
        RecordAdapterFault::InvalidField(format!(
            "cannot read namespace Loaf interfaces {}: {error}",
            path.display()
        ))
    })
}

/// Read a single regular namespace page. A file that grows during admission still has to fit the transport bound.
fn read_transport_page(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_PAGE_BYTES {
        return Err(io::Error::other("namespace transport requires a bounded regular page"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).map_err(io::Error::other)?);
    file.take(MAX_PAGE_BYTES + 1).read_to_end(&mut bytes)?;
    if recorded_length(bytes.len()) > MAX_PAGE_BYTES {
        return Err(io::Error::other("namespace transport page exceeds its byte limit"));
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod transport_tests {
    use super::{MAX_PAGE_BYTES, read_transport_page};

    /// Keep a present page, distinguish a missing path, and refuse an oversized sparse file or directory.
    #[test]
    fn reads_only_bounded_regular_namespace_pages() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let page = root.path().join("page");
        assert!(read_transport_page(&page)?.is_none());
        std::fs::write(&page, b"namespace")?;
        assert_eq!(read_transport_page(&page)?.as_deref(), Some(b"namespace".as_slice()));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&page)?
            .set_len(MAX_PAGE_BYTES + 1)?;
        assert!(read_transport_page(&page).is_err());
        assert!(read_transport_page(root.path()).is_err());
        Ok(())
    }
}

/// Bind compiler-owned namespace metadata and Body IR to the source whose graph record was opened.
fn admit_namespace(
    source: &str,
    record: GraphNamespaceView,
    decode_body: impl FnOnce(&MappedView) -> Result<BodyIrModule, RecordAdapterFault>,
) -> Result<Option<(GraphNamespaceRecord, namespace_crumb::InterfaceDigest, usize)>, RecordAdapterFault> {
    if record.module != source {
        return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
            "graph namespace page disagrees with its requested source".into(),
        ));
    }
    if !record.call_reads_known {
        return Ok(None);
    }
    let interface_span = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::decode_namespace_interface", module = source, bytes = record.interface.0.as_bytes().len()).entered();
    let (checked, interface_digest) = namespace_crumb::admit(source, &record.identity_proof, record.interface)
        .map_err(incan_frontend::checker_records::RecordAdapterFault::InvalidField)?;
    drop(interface_span);
    let wire_bytes = record.body_ir.0.as_bytes().len();
    let body_span = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::decode_namespace_body_ir", module = source, bytes = record.body_ir.0.as_bytes().len()).entered();
    let body_ir = decode_body(&record.body_ir)?;
    drop(body_span);
    let owners = if record.lowering_inputs.is_empty() {
        HashMap::new()
    } else {
        graph_witness_owners(&body_ir)
    };
    let mut lowering_inputs = Vec::with_capacity(record.lowering_inputs.len());
    for input in record.lowering_inputs {
        let [owner, witness]: [String; 2] = input.try_into().map_err(|_| {
            incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                "graph namespace lowering witness has the wrong field count".into(),
            )
        })?;
        let kind = match owners.get(owner.as_str()) {
            Some(Some(kind)) => *kind,
            Some(None) => {
                return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                    "graph namespace lowering witness names multiple Body IR owners".into(),
                ));
            }
            None => {
                return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                    "graph namespace lowering witness names no Body IR owner".into(),
                ));
            }
        };
        lowering_inputs.push((incan_semantics_core::CompilerNodeId::new(kind, owner), witness));
    }
    if !record.entry_exit_status_known {
        return Err(RecordAdapterFault::InvalidField(
            "namespace record lacks checked entry literal evidence".into(),
        ));
    }
    let call_reads = record
        .call_reads
        .into_iter()
        .map(|r| incan_frontend::body_ir::SettledCallRead {
            reader: r.reader,
            target: r.target,
            digest: r.digest,
        })
        .collect::<Arc<[_]>>();
    let settled = super::checked_program::settle_lowering_witnesses(&mut lowering_inputs, call_reads.iter())
        .map_err(RecordAdapterFault::InvalidField)?;
    tracing::trace!(target: "incan::invocation", module = source, settled, "prepared namespace lowering witnesses");
    let header = Arc::new(GraphNamespaceHeader {
        invalid_exit_status: record.invalid_exit_status,
        source: record.module,
        call_reads,
        stored_callable_evidence: super::namespace_admission::checked_stored_callables(
            &record.stored_callable_evidence,
        )?,
        warnings: super::namespace_admission::checked_warnings(
            record.warnings.as_ref().map_or(&[][..], |bytes| bytes.0.as_bytes()),
        )?,
        interface: checked,
        package_roots: super::namespace_admission::checked_package_roots(record.package_roots)?,
        package_paths: super::namespace_admission::checked_package_paths(&record.package_paths)?,
        resolved_rows: Default::default(),
        lowering_inputs: lowering_inputs.into(),
        planning: None,
    });
    Ok(Some((
        GraphNamespaceRecord { header, body_ir },
        interface_digest,
        wire_bytes,
    )))
}

/// Join wire witnesses to exactly one checked role in the admitted namespace.
fn graph_witness_owners(
    module: &incan_semantics_core::body_ir::BodyIrModule,
) -> HashMap<std::borrow::Cow<'_, str>, Option<incan_semantics_core::CompilerNodeKind>> {
    let mut owners = HashMap::with_capacity(module.bodies.len());
    for (body, role) in module.executable_roles() {
        owners
            .entry(role.record_owner(&body.direct_call_id))
            .and_modify(|kind| *kind = None)
            .or_insert(Some(body.direct_call_id.kind()));
    }
    owners
}

/// The worker host's frame reference for one admitted namespace reference: the same fields in the Rust record model,
/// until the record models are one Rust type.
pub(super) fn frame_reference(
    reference: &NamespaceReference,
) -> internal_models_native::namespace_references::NamespaceReference {
    let key = &reference.key;
    internal_models_native::namespace_references::NamespaceReference {
        key: internal_models_native::records::RecordKey {
            family: key.family.clone(),
            identity: key.identity.clone(),
            identity_profile: key.identity_profile.clone(),
            origin: key.origin.clone(),
            facet: key.facet.clone(),
            context: key.context.clone(),
        },
        segment: reference.segment.clone(),
        offset: reference.offset,
        length: reference.length,
        frame_digest: reference.frame_digest.clone(),
        inline_value: reference.inline_value,
        value_digest: reference.value_digest.clone(),
    }
}

/// Release executable bodies and decoded interfaces on the idle turn. Keep the bounded verified planning frame
/// ranges for the same project so an edit can reopen its companions without reading their unchanged payloads.
pub(crate) fn release_idle_scratch() {
    if let Ok(mut guard) = RESIDENT.lock()
        && let Some(held) = guard.as_mut()
    {
        held.values = HashMap::new();
        held.wire_bytes = 0;
        held.installed_interfaces = Arc::default();
    }
}

/// Count resident bodies with their wire sizes, and the mapped planning frames with their heap metadata sizes.
pub(crate) fn resident_inventory() -> [(&'static str, usize, u64); 2] {
    let ((bodies, body_bytes), (pages, page_bytes)) = RESIDENT
        .lock()
        .ok()
        .and_then(|guard| {
            guard.as_ref().map(|bodies| {
                (
                    (bodies.values.len(), recorded_length(bodies.wire_bytes)),
                    bodies.planning.inventory(),
                )
            })
        })
        .unwrap_or_default();
    [
        ("namespace bodies", bodies, body_bytes),
        ("namespace planning frame metadata", pages, page_bytes),
    ]
}

#[cfg(test)]
#[path = "namespace_pages/keyed_scope_tests.rs"]
mod keyed_scope_tests;

#[cfg(test)]
#[path = "namespace_pages/reread_scope_tests.rs"]
mod reread_scope_tests;
