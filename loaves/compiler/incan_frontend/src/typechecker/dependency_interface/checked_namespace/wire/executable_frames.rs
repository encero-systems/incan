//! Graph executable provenance and nominal-scope attachments around the shared checked Body IR.

use super::{Cell, CheckedNamespaceError, Project, read_fields, restore_executable_module_value, to_atom, to_cell};
use incan_semantics_core::body_ir::{Body, BodyIrModule, EncodedIdentityScope, SharedIdentities};
use incan_semantics_core::executable_representation::{
    EXECUTABLE_REPRESENTATION_VERSION, EncodedOwnerRepresentation, MAX_OWNER_COORDINATES, PreparedNativeMeaning,
    executable_scope_directory, visit_executable_namespace_scopes,
};
use incan_semantics_core::{CompilerNodeId, encode_checked_declaration_identity};
use internal_models::{NamespaceAtom, PreparedWireReader};
use internal_models_native::lowered_inputs::LoweredInput;
use internal_models_native::namespace_rows::{decode_prepared_checked_projection, encode_prepared_checked_projection};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, OnceLock};

use super::executable::decorated::{DecoratedBindingRow, DecoratedPositions, RebuiltBinding, StaticRow};

#[cfg(test)]
mod decorated_growth_tests;
#[cfg(test)]
mod decorated_sharing_tests;
pub mod nominal_planning;
mod planning_roster;
mod scope_bytes;

pub use planning_roster::{
    NamespaceDefaultRows, NamespacePlanRoster, PositionedDeclarations, encode_namespace_plan_roster,
    has_deferred_declaration, open_namespace_plan_roster,
};

static OWNER_WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_owner_reader);
static NAMESPACE_WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_namespace_reader);

/// Borrowed graph provenance captured from the same activation that built this checked owner.
pub struct ExecutableOwnerInputs<'a> {
    /// Canonical module reached by the checked backend.
    pub module: &'a CompilerNodeId,
    /// Project-relative source path supplying the declaration.
    pub source: &'a str,
    /// Stable selected graph identity of the owner.
    pub identity: &'a str,
    /// Exact physical-input evidence when this body qualifies for scalar placement.
    pub physical_inputs: Option<[u8; 32]>,
    /// Checked implementation digest produced for these exact body bytes before call-read qualification.
    pub meaning: Option<&'a str>,
    /// Stable syntax-path locations. The optional physical witness authenticates them.
    pub coordinates: &'a [(u32, u32)],
    /// The existing typed receipt for any checked executable calls made by this owner.
    pub call_witness: Option<&'a [u8]>,
    /// Complete digest of the independently published nonempty scope in this owner module.
    pub scope_digest: Option<&'a str>,
}

/// A typed executable owner with its nominal scope reference ready for snapshot-bound restoration.
pub struct OpenExecutableOwner {
    /// Native checked owner and exact physical provenance, with the outer nominal scope left empty.
    pub frame: EncodedOwnerRepresentation,
    /// Scope digest authenticated through the selected graph snapshot, or the empty scope when absent.
    pub scope_digest: Option<String>,
}

/// One checked module's deduplicated nominal scope values and their ordered owner attachments.
pub struct ExecutableScopeRecords {
    /// One digest per first-use slot, with no separate record for the empty map.
    pub digests: Vec<Option<String>>,
    /// The original shared maps in the same first-use order as their wire digests.
    pub bindings: Vec<SharedIdentities>,
    /// Scope slots for visible owners followed by their embedded initializer and default bodies.
    pub slots: Vec<usize>,
    /// Exact typed source-module records by complete value digest.
    pub values: BTreeMap<String, Arc<EncodedIdentityScope>>,
}

#[cfg(test)]
thread_local! {
    static PACK_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl ExecutableScopeRecords {
    /// Lend unchanged source records and encode only distinct scopes without their own publication proof.
    pub fn pack(source: &str, module: &mut BodyIrModule) -> Result<Self, CheckedNamespaceError> {
        let source = source.to_owned();
        let (maps, slots) = executable_scope_directory(module);
        let mut digests = Vec::with_capacity(maps.len());
        let mut values = BTreeMap::new();
        for map in &maps {
            if map.is_empty() {
                digests.push(None);
                continue;
            }
            if let Some(record) = map.encoded_scope(&source) {
                digests.push(Some(record.digest.clone()));
                values.insert(record.digest.clone(), Arc::clone(record));
                continue;
            }
            let NamespaceAtom::Mapping(entries) = to_atom(map.project()) else {
                return Err(CheckedNamespaceError::Restore(
                    "expected checked executable scope mapping".into(),
                ));
            };
            let mut held = Some(entries);
            let encoded = internal_models::encode_executable_scope(&source, LoweredInput::lowered(&mut held))
                .map_err(CheckedNamespaceError::Codec)?;
            #[cfg(test)]
            PACK_DIGESTS.with(|count| count.set(count.get() + 1));
            let digest = hex::encode(Sha256::digest(&encoded));
            let record = Arc::new(EncodedIdentityScope {
                source: source.clone(),
                digest: digest.clone(),
                bytes: Arc::new(encoded),
            });
            map.retain_encoded_scope(Arc::clone(&record));
            if values.insert(digest.clone(), record).is_some() {
                return Err(CheckedNamespaceError::Invalid(
                    "distinct executable scopes share an encoded identity".into(),
                ));
            }
            digests.push(Some(digest));
        }
        Ok(Self {
            digests,
            bindings: maps,
            slots,
            values,
        })
    }
}

/// Bind a selected scope value to its exact digest and owning module before restoring its immutable map.
pub fn open_graph_executable_scope(
    encoded: &[u8],
    source: &str,
    digest: &str,
) -> Result<SharedIdentities, CheckedNamespaceError> {
    if hex::encode(Sha256::digest(encoded)) != digest {
        return Err(scope_digest_mismatch());
    }
    let encoded = encoded.to_vec();
    let entries =
        internal_models::decode_executable_scope(&encoded, &source.to_owned()).map_err(CheckedNamespaceError::Codec)?;
    let bindings = restore_executable_scope_entries(entries)?;
    retain_scope_record(&bindings, source, digest, Arc::new(encoded));
    Ok(bindings)
}

/// Restore a scope from the store's authenticated selection, comparing its already computed complete value digest.
/// The digest and view must come from the same `select_executable_scope` result; no raw view grants admission.
pub fn open_mapped_graph_executable_scope(
    reader: &internal_models::PreparedWireReader,
    selected: &internal_models::ExecutableScopeSelection,
    source: &str,
    digest: &str,
) -> Result<SharedIdentities, crate::checker_records::NamespacePlanningError> {
    use crate::checker_records::NamespacePlanningError;

    if selected.value_digest != digest {
        return Err(NamespacePlanningError::Admission(scope_digest_mismatch().to_string()));
    }
    let view = selected
        .value
        .as_ref()
        .ok_or_else(|| NamespacePlanningError::Projection("scope selection omitted its authenticated value".into()))?;
    let entries = internal_models::decode_executable_scope_view(reader, view, &source.to_owned())?;
    let bindings = restore_executable_scope_entries(entries)
        .map_err(|error| NamespacePlanningError::Projection(error.to_string()))?;
    retain_scope_record(&bindings, source, digest, scope_bytes::mapped(view));
    Ok(bindings)
}

/// Keep the existing immutable payload owner with its decoded bindings; a mapped range retains its own backing.
fn retain_scope_record(
    bindings: &SharedIdentities,
    source: &str,
    digest: &str,
    bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
) {
    bindings.retain_encoded_scope(Arc::new(EncodedIdentityScope {
        source: source.to_owned(),
        digest: digest.to_owned(),
        bytes,
    }));
}

/// The refusal of a scope value whose bytes are not the ones its selected digest names.
fn scope_digest_mismatch() -> CheckedNamespaceError {
    CheckedNamespaceError::Invalid("checked executable scope disagrees with its selected digest".into())
}

/// Restore only a nonempty nominal map because an empty map has no independent scope record.
fn restore_executable_scope_entries(
    entries: Vec<internal_models::NamespaceEntry>,
) -> Result<SharedIdentities, CheckedNamespaceError> {
    let scope =
        SharedIdentities::restore(to_cell(NamespaceAtom::Mapping(entries))?).map_err(CheckedNamespaceError::Restore)?;
    if scope.is_empty() {
        return Err(CheckedNamespaceError::Invalid(
            "the empty executable scope does not have a separate record".into(),
        ));
    }
    Ok(scope)
}

/// Read the exact six-byte Crumb member id as the projection ABI's integer.
const fn field(name: &[u8; 6]) -> u64 {
    u64::from_be_bytes([0, 0, name[0], name[1], name[2], name[3], name[4], name[5]])
}

const OWNER_FIELDS: [u64; 13] = [
    field(b"bodyir"),
    field(b"calls_"),
    field(b"canon_"),
    field(b"coords"),
    field(b"ident_"),
    field(b"mean__"),
    field(b"module"),
    field(b"name__"),
    field(b"native"),
    field(b"physic"),
    field(b"reader"),
    field(b"scope_"),
    field(b"source"),
];
const NAMESPACE_FIELDS: [u64; 4] = [field(b"bodyir"), field(b"scopes"), field(b"slots_"), field(b"source")];

/// Keep the full digest of a scope distinct from missing scope authority.
fn valid_scope_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

/// Reject incomplete or oversized physical placement rather than allowing its coordinates to become authority.
fn validate_coordinates(physical_inputs: Option<[u8; 32]>, coordinates: &[(u32, u32)]) -> Result<(), String> {
    if coordinates.len() > MAX_OWNER_COORDINATES
        || (!coordinates.is_empty() && physical_inputs.is_none())
        || coordinates.iter().any(|(start, end)| start > end)
    {
        return Err("invalid checked executable owner coordinates".into());
    }
    Ok(())
}

/// Read the graph's canonical lowering identity from the checked producer, leaving absence explicit.
fn lowering_identity(body: &Body) -> String {
    body.canonical
        .as_ref()
        .map(encode_checked_declaration_identity)
        .unwrap_or_default()
}

/// Both modes require the current source, stable owner and an executable Body with no retired ABI payload.
fn validate_owner_provenance(input: &ExecutableOwnerInputs<'_>, body: &Body) -> Result<(), String> {
    if input.source.is_empty() || input.identity.is_empty() || body.retired_rust_facade_wire.is_some() {
        return Err("invalid checked executable owner provenance".into());
    }
    Ok(())
}

/// Encode the source body and its physical attachments. A decorated source owner carries its original before
/// replacement. Only the outer scope is moved out of the body for projection.
pub fn encode_graph_executable_owner(
    input: ExecutableOwnerInputs<'_>,
    body: &mut Body,
) -> Result<Vec<u8>, CheckedNamespaceError> {
    prepare_graph_executable_owner(input, body)?
        .encode(None)
        .map_err(CheckedNamespaceError::Codec)
}

/// An invocation-owned source projection encoded once after its final native fact is available. It owns the same
/// transient logical cells the ordinary writer already creates; no Body IR payload is cloned or decoded again.
pub struct PreparedExecutableOwner {
    value: NamespaceAtom,
    reader: CompilerNodeId,
    physical: bool,
}

impl PreparedExecutableOwner {
    /// A native proof can be published only for an owner whose complete current physical inputs were retained.
    pub fn native_reader(&self) -> Option<&CompilerNodeId> {
        self.physical.then_some(&self.reader)
    }

    /// Complete the existing typed owner with its optional native proof and encode its source projection once.
    pub fn encode(mut self, native: Option<&PreparedNativeMeaning>) -> Result<Vec<u8>, String> {
        if native.is_some() && !self.physical {
            return Err("native meaning requires complete physical owner inputs".into());
        }
        let NamespaceAtom::Fields(fields) = &mut self.value else {
            return Err("prepared executable owner lost its record root".into());
        };
        let native_field = fields
            .iter_mut()
            .find(|value| value.identity == field(b"native"))
            .ok_or("prepared executable owner lost its native attachment")?;
        native_field.value = to_atom(
            native
                .map(|proof| ((proof.body.clone(), proof.scope.clone()), proof.documentation.clone()))
                .project(),
        );
        encode_prepared_checked_projection(OWNER_WIRE.as_ref().map_err(Clone::clone)?, &self.value)
    }
}

/// Project the current source owner before runtime preparation extends its nominal bindings. Native compilation
/// keeps these logical cells until its full-frame meaning is known; checking encodes them immediately.
pub fn prepare_graph_executable_owner(
    input: ExecutableOwnerInputs<'_>,
    body: &mut Body,
) -> Result<PreparedExecutableOwner, CheckedNamespaceError> {
    validate_owner_provenance(&input, body).map_err(CheckedNamespaceError::Invalid)?;
    let scope_present = !body.named_type_identities.is_empty();
    if input.scope_digest.is_some() != scope_present
        || input.scope_digest.is_some_and(|digest| !valid_scope_digest(digest))
    {
        return Err(CheckedNamespaceError::Invalid(
            "checked executable owner scope disagrees with its digest".into(),
        ));
    }
    validate_coordinates(input.physical_inputs, input.coordinates).map_err(CheckedNamespaceError::Invalid)?;
    let scope = std::mem::take(&mut body.named_type_identities);
    let body_value = body.project();
    body.named_type_identities = scope;
    Ok(PreparedExecutableOwner {
        reader: body.direct_call_id.clone(),
        physical: input.physical_inputs.is_some(),
        value: owner_projection(input, body, body_value),
    })
}

/// Project the private callable's checked nominal bindings inline through the existing authored owner codec.
pub(crate) fn encode_inline_executable_owner(
    module: &CompilerNodeId,
    source: &str,
    identity: &str,
    body: &Body,
) -> Result<Vec<u8>, String> {
    let input = ExecutableOwnerInputs {
        module,
        source,
        identity,
        physical_inputs: None,
        meaning: None,
        coordinates: &[],
        call_witness: None,
        scope_digest: None,
    };
    validate_owner_provenance(&input, body)?;
    encode_owner_projection(input, body, body.project())
}

/// Encode a standalone owner with no native graph preparation attachment.
fn encode_owner_projection(input: ExecutableOwnerInputs<'_>, body: &Body, body_value: Cell) -> Result<Vec<u8>, String> {
    PreparedExecutableOwner {
        reader: body.direct_call_id.clone(),
        physical: false,
        value: owner_projection(input, body, body_value),
    }
    .encode(None)
}

/// Assemble the source record cells while their source body and provenance are still available.
fn owner_projection(input: ExecutableOwnerInputs<'_>, body: &Body, body_value: Cell) -> NamespaceAtom {
    let values = [
        body_value,
        input.call_witness.map(<[u8]>::to_vec).project(),
        Cell::Text(lowering_identity(body)),
        <(u32, u32)>::project_list(input.coordinates),
        Cell::Text(input.identity.to_owned()),
        input.meaning.map(str::to_owned).project(),
        input.module.project(),
        body.name.project(),
        Option::<((String, String), Option<String>)>::None.project(),
        input.physical_inputs.project(),
        Cell::Text(body.direct_call_id.path().to_owned()),
        input.scope_digest.map(str::to_owned).project(),
        Cell::Text(input.source.to_owned()),
    ];
    to_atom(Cell::Record(OWNER_FIELDS.into_iter().zip(values).collect()))
}

/// The caller chooses where its checked nominal bindings live before interpreting any owner fields.
enum OwnerScope {
    Graph,
    Inline,
}

/// Admit one full checked owner, including its settled call witness, without looking up unselected scope values.
pub fn open_graph_executable_owner(encoded: &[u8]) -> Result<OpenExecutableOwner, CheckedNamespaceError> {
    let frame = open_owner_projection(encoded).map_err(CheckedNamespaceError::Codec)?;
    decode_owner_projection(frame, OwnerScope::Graph).map_err(CheckedNamespaceError::Restore)
}

/// Admit the caller's standalone value and refuse graph-only attachments, even for an empty inline scope.
pub(crate) fn open_inline_executable_owner(encoded: &[u8]) -> Result<EncodedOwnerRepresentation, String> {
    let opened = decode_owner_projection(open_owner_projection(encoded)?, OwnerScope::Inline)?;
    Ok(opened.frame)
}

/// Read standalone and graph owners against the same immutable dictionary used when encoding them.
fn open_owner_projection(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    decode_prepared_checked_projection(OWNER_WIRE.as_ref().map_err(Clone::clone)?, encoded)
}

/// Restore the existing shared provenance and the Body in the scope placement chosen by the caller.
fn decode_owner_projection(value: NamespaceAtom, placement: OwnerScope) -> Result<OpenExecutableOwner, String> {
    let Cell::Record(fields) = to_cell(value)? else {
        return Err("expected checked executable owner".into());
    };
    let [
        body,
        calls,
        canonical,
        coordinates,
        identity,
        meaning,
        module,
        name,
        native,
        physical,
        reader,
        scope,
        source,
    ] = read_fields(fields, OWNER_FIELDS)?;
    let body = Body::restore(body)?;
    let source = String::restore(source)?;
    let identity = String::restore(identity)?;
    let reader = String::restore(reader)?;
    let call_witness = Option::<Vec<u8>>::restore(calls)?;
    let scope_digest = Option::<String>::restore(scope)?;
    let coordinates = Vec::<(u32, u32)>::restore(coordinates)?;
    let physical_inputs = Option::<[u8; 32]>::restore(physical)?;
    let meaning = Option::<String>::restore(meaning)?;
    let native_meaning =
        Option::<((String, String), Option<String>)>::restore(native)?.map(|((body, scope), documentation)| {
            Arc::new(PreparedNativeMeaning {
                body,
                scope,
                documentation,
            })
        });
    if native_meaning.is_some() && physical_inputs.is_none() {
        return Err("native meaning requires complete physical owner inputs".into());
    }
    if native_meaning.as_ref().is_some_and(|proof| {
        [&proof.body, &proof.scope]
            .into_iter()
            .any(|value| !value.strip_prefix("sha256:").is_some_and(valid_scope_digest))
    }) {
        return Err("checked executable owner has an invalid native meaning".into());
    }

    if meaning
        .as_deref()
        .is_some_and(|value| !value.strip_prefix("sha256:").is_some_and(valid_scope_digest))
    {
        return Err("checked executable owner has an invalid body meaning".into());
    }
    if source.is_empty()
        || identity.is_empty()
        || String::restore(name)? != body.name
        || reader != body.direct_call_id.path()
        || String::restore(canonical)? != lowering_identity(&body)
    {
        return Err("checked executable owner disagrees with its provenance".into());
    }
    match placement {
        OwnerScope::Graph
            if !body.named_type_identities.is_empty()
                || scope_digest
                    .as_deref()
                    .is_some_and(|digest| !valid_scope_digest(digest)) =>
        {
            return Err("checked executable owner disagrees with its provenance".into());
        }
        OwnerScope::Inline
            if scope_digest.is_some()
                || call_witness.is_some()
                || physical_inputs.is_some()
                || meaning.is_some()
                || native_meaning.is_some()
                || !coordinates.is_empty() =>
        {
            return Err("standalone callable owner contains graph attachments".into());
        }
        _ => {}
    }
    validate_coordinates(physical_inputs, &coordinates)?;
    if let Some(witness) = &call_witness {
        internal_models::decode_owner_call_reads(&identity, &reader, &source, witness)?;
    }
    Ok(OpenExecutableOwner {
        frame: EncodedOwnerRepresentation {
            version: EXECUTABLE_REPRESENTATION_VERSION,
            module: CompilerNodeId::restore(module)?,
            source,
            identity,
            physical_inputs,
            meaning,
            native_meaning,
            coordinates,
            call_witness,
            body,
        },
        scope_digest,
    })
}

/// Validate first-use order and cardinality without materializing or opening any scope.
fn validate_scope_slots(scopes: &[Option<String>], slots: &[usize]) -> Result<(), String> {
    let mut used = 0;
    for &slot in slots {
        if slot >= scopes.len() || slot > used {
            return Err("executable namespace names an invalid nominal scope slot".into());
        }
        if slot == used {
            used += 1;
        }
    }
    let unique: BTreeSet<_> = scopes.iter().collect();
    if used != scopes.len()
        || unique.len() != scopes.len()
        || unique.into_iter().flatten().any(|digest| !valid_scope_digest(digest))
    {
        return Err("executable namespace has an invalid nominal scope directory".into());
    }
    Ok(())
}

/// Publish each distinct scope once for the namespace, including the executable bodies nested in declarations.
pub fn encode_graph_executable_namespace(
    source: &str,
    module: &mut BodyIrModule,
    scopes: &[Option<String>],
    slots: &[usize],
) -> Result<Vec<u8>, CheckedNamespaceError> {
    validate_scope_slots(scopes, slots).map_err(CheckedNamespaceError::Invalid)?;
    let empty = SharedIdentities::default();
    let mut original = Vec::with_capacity(slots.len());
    visit_executable_namespace_scopes(module, |scope| {
        original.push(std::mem::replace(scope, Arc::clone(&empty)));
    });
    let valid = !source.is_empty()
        && original.len() == slots.len()
        && original
            .iter()
            .zip(slots)
            .all(|(scope, slot)| scopes[*slot].is_some() != scope.is_empty());
    let body = valid.then(|| super::executable_module_value(module));
    let mut original = original.into_iter();
    visit_executable_namespace_scopes(module, |scope| {
        if let Some(saved) = original.next() {
            *scope = saved;
        }
    });
    let body = body.ok_or_else(|| {
        CheckedNamespaceError::Invalid("executable namespace scope directory does not cover its exact owners".into())
    })??;
    let values = [
        body,
        Option::<String>::project_list(scopes),
        usize::project_list(slots),
        Cell::Text(source.to_owned()),
    ];
    let wire = NAMESPACE_WIRE
        .as_ref()
        .map_err(|error| CheckedNamespaceError::Codec(error.clone()))?;
    encode_prepared_checked_projection(
        wire,
        &to_atom(Cell::Record(NAMESPACE_FIELDS.into_iter().zip(values).collect())),
    )
    .map_err(CheckedNamespaceError::Codec)
}

/// Install the exact namespace's independently admitted scope map into each checked owner before lowering. The
/// resolver's error is the caller's own; a namespace that does not restore converts into it.
pub fn restore_graph_executable_namespace<E: From<CheckedNamespaceError>>(
    value: NamespaceAtom,
    expected_source: &str,
    mut resolve: impl FnMut(&str) -> Result<SharedIdentities, E>,
) -> Result<BodyIrModule, E> {
    let (mut module, scopes, slots) = restore_namespace_directory(value, expected_source)?;
    let maps = scopes
        .into_iter()
        .map(|scope| match scope {
            Some(digest) => resolve(&digest),
            None => Ok(SharedIdentities::default()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut position = 0;
    visit_executable_namespace_scopes(&mut module, |scope| {
        *scope = Arc::clone(&maps[slots[position]]);
        position += 1;
    });
    Ok(module)
}

/// Select the computed static range in the existing graph order. Decorator initializers
/// follow this range, while ordinary scopes and model defaults precede it.
pub fn static_initializer_scope_range(
    module: &BodyIrModule,
    scope_count: usize,
) -> Result<std::ops::Range<usize>, String> {
    use incan_semantics_core::body_ir::StaticInitializer;
    let computed_statics = module
        .static_declarations
        .iter()
        .filter(|declaration| matches!(declaration.initial, StaticInitializer::Computed(_)))
        .count();
    let decorator_initializers = module
        .decorated_bindings
        .iter()
        .filter(|binding| binding.initializer.is_some())
        .count();
    let end = scope_count
        .checked_sub(decorator_initializers)
        .ok_or("missing decorator scope owners")?;
    let start = end
        .checked_sub(computed_statics)
        .filter(|start| *start >= module.bodies.len())
        .ok_or("missing static initializer scope owners")?;
    Ok(start..end)
}

/// One selected namespace's original body rows and their exact nominal scopes.
pub struct GraphExecutableBodyRows {
    rows: internal_models_native::namespace_rows::ExecutableBodyRows,
    scopes: Vec<Option<String>>,
    slots: Vec<usize>,
    decorated: OnceLock<Result<DecoratedPositions, String>>,
}

impl GraphExecutableBodyRows {
    /// Validate the row directory against the source and declaration roster already admitted by the request.
    pub fn open(
        reader: &internal_models::PreparedWireReader,
        view: &internal_models::MappedView,
        source: &str,
        module: &CompilerNodeId,
        bodies: usize,
        scope_owners: usize,
    ) -> Result<Self, String> {
        let (rows, directory) = internal_models_native::namespace_rows::index_executable_body_rows(reader, view)?;
        if source.is_empty()
            || String::restore(to_cell(directory.source)?)? != source
            || &CompilerNodeId::restore(to_cell(directory.module)?)? != module
        {
            return Err("executable namespace belongs to another source module".into());
        }
        let scopes = Vec::<Option<String>>::restore(to_cell(directory.scopes)?)?;
        let slots = Vec::<usize>::restore(to_cell(directory.slots)?)?;
        validate_scope_slots(&scopes, &slots)?;
        if rows.body_count != bodies || slots.len() != scope_owners {
            return Err("executable namespace has conflicting scope ownership".into());
        }
        Ok(Self {
            rows,
            scopes,
            slots,
            decorated: OnceLock::new(),
        })
    }

    /// Read one checked frame, rebuilding a decorated binding's wrapper from its original, and resolve just its scope
    /// through the selected snapshot.
    pub fn body(
        &self,
        position: usize,
        frame: &Body,
        resolve: impl FnOnce(&str) -> Result<SharedIdentities, String>,
    ) -> Result<Body, String> {
        let body = Body::restore(to_cell(self.rows.body(position)?)?)?;
        let body = match self.decorated()?.binding_at(position) {
            Some(binding) => self.rebuild_row(&self.decorated_row(binding)?, &body)?.wrapper,
            None => body,
        };
        self.restore_selected_scope(body, frame, position, resolve)
    }

    /// Restore the selected static's computed body with its admitted nominal scope.
    pub fn static_initializer(
        &self,
        position: usize,
        frame: &Body,
        scope_position: usize,
        resolve: impl FnOnce(&str) -> Result<SharedIdentities, String>,
    ) -> Result<Body, String> {
        use incan_semantics_core::body_ir::StaticInitializer;

        let body = match self.decorated()?.static_row(position) {
            StaticRow::Decorated(binding) => {
                let row = self.decorated_row(binding)?;
                self.rebuild_row(&row, &self.frame_original(row.frame)?)?
                    .initializer()?
            }
            StaticRow::Stored(position) => {
                let row = self.rows.static_initializer(position)?;
                let StaticInitializer::Computed(body) = StaticInitializer::restore(to_cell(row)?)? else {
                    return Err("selected namespace storage has no computed initializer".into());
                };
                *body
            }
        };
        self.restore_selected_scope(body, frame, scope_position, resolve)
    }

    /// Restore the exact decorated original and its scope through the selected declaration.
    pub fn decorator_original(&self, position: usize, frame: &Body) -> Result<Body, String> {
        let original = self
            .rows
            .decorators()?
            .item_field(position, DecoratedBindingRow::FRAME)?;
        let body = self.frame_original(usize::restore(to_cell(original)?)?)?;
        Self::restore_embedded_scope(body, frame)
    }

    /// Restore the independently addressed generic decorator computation and its nominal scope.
    pub fn decorator_initializer(&self, position: usize, frame: &Body) -> Result<Body, String> {
        let row = self.decorated_row(position)?;
        if row.storage.is_some() {
            return Err("selected checked decorator has no per-instance initializer".into());
        }
        let body = self
            .rebuild_row(&row, &self.frame_original(row.frame)?)?
            .initializer()?;
        Self::restore_embedded_scope(body, frame)
    }

    /// Index the decorated bindings' frame and storage positions at the first row demand.
    fn decorated(&self) -> Result<&DecoratedPositions, String> {
        self.decorated
            .get_or_init(|| {
                let rows = self.rows.decorators()?;
                DecoratedPositions::read(rows.len(), |binding, field| rows.item_field(binding, field))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Read one decorated binding's row.
    fn decorated_row(&self, binding: usize) -> Result<DecoratedBindingRow, String> {
        DecoratedBindingRow::restore(to_cell(self.rows.decorators()?.item(binding)?)?)
    }

    /// Rebuild a binding from its original and the one stored application its row points at.
    fn rebuild_row(&self, row: &DecoratedBindingRow, original: &Body) -> Result<RebuiltBinding, String> {
        let stored = self.rows.decorator_applications()?.item(row.application)?;
        row.rebuild(
            &crate::body_ir::DecoratorApplication::restore(to_cell(stored)?)?,
            original,
        )
    }

    /// Read the original that a decorated binding's frame position holds in the record.
    fn frame_original(&self, frame: usize) -> Result<Body, String> {
        Body::restore(to_cell(self.rows.body(frame)?)?)
    }

    /// Attach the exact owner-positioned scope, admitting the executable owner before reading any scope.
    fn restore_selected_scope(
        &self,
        body: Body,
        frame: &Body,
        position: usize,
        resolve: impl FnOnce(&str) -> Result<SharedIdentities, String>,
    ) -> Result<Body, String> {
        Self::restore_body_scope(body, frame, || {
            let slot = *self
                .slots
                .get(position)
                .ok_or("executable namespace omits its selected scope owner")?;
            self.scopes[slot].as_deref().map(resolve).transpose()
        })
    }

    /// The admitted planning roster retains the full nominal map on embedded frames.
    fn restore_embedded_scope(body: Body, frame: &Body) -> Result<Body, String> {
        Self::restore_body_scope(body, frame, || Ok(Some(Arc::clone(&frame.named_type_identities))))
    }

    /// Check the selected owner and empty wire scope before attaching the map supplied by the admitted records.
    fn restore_body_scope(
        mut body: Body,
        frame: &Body,
        resolve: impl FnOnce() -> Result<Option<SharedIdentities>, String>,
    ) -> Result<Body, String> {
        Self::verify_owner(&body, frame)?;
        if !body.named_type_identities.is_empty() {
            return Err("executable namespace has conflicting scope ownership".into());
        }
        if let Some(scope) = resolve()? {
            body.named_type_identities = scope;
        }
        Ok(body)
    }

    /// Bind an opened executable to the same canonical and direct-call authority that selected its address.
    fn verify_owner(body: &Body, frame: &Body) -> Result<(), String> {
        if body.direct_call_id != frame.direct_call_id || body.canonical != frame.canonical {
            return Err(format!(
                "namespace executable omits its selected frame {}",
                frame.direct_call_id,
            ));
        }
        Ok(())
    }
}

/// Restore a namespace's checked module and its validated scope directory, before any scope value is resolved.
fn restore_namespace_directory(
    value: NamespaceAtom,
    expected_source: &str,
) -> Result<(BodyIrModule, Vec<Option<String>>, Vec<usize>), CheckedNamespaceError> {
    let Cell::Record(fields) = to_cell(value)? else {
        return Err(CheckedNamespaceError::Restore(
            "expected checked executable namespace".into(),
        ));
    };
    let restore = CheckedNamespaceError::Restore;
    let [body, scopes, slots, source] = read_fields(fields, NAMESPACE_FIELDS).map_err(restore)?;
    let source = String::restore(source).map_err(restore)?;
    if source.is_empty() || source != expected_source {
        return Err(CheckedNamespaceError::Invalid(
            "executable namespace belongs to another source module".into(),
        ));
    }
    let mut module = restore_executable_module_value(body)?;
    let scopes = Vec::<Option<String>>::restore(scopes).map_err(restore)?;
    let slots = Vec::<usize>::restore(slots).map_err(restore)?;
    validate_scope_slots(&scopes, &slots).map_err(CheckedNamespaceError::Invalid)?;
    let mut owners = 0;
    let mut has_inline_scope = false;
    visit_executable_namespace_scopes(&mut module, |scope| {
        owners += 1;
        has_inline_scope |= !scope.is_empty();
    });
    if owners != slots.len() || has_inline_scope {
        return Err(CheckedNamespaceError::Invalid(
            "executable namespace has conflicting scope ownership".into(),
        ));
    }
    Ok((module, scopes, slots))
}

/// Check scoped owner and namespace restoration using the same checked input as the codec and package controls.
#[cfg(test)]
pub(super) fn verify_executable_frames(mut module: BodyIrModule) -> Result<(), String> {
    let source = "src/domain.incn";
    let identity = "function:domain::total";
    let packed = ExecutableScopeRecords::pack(source, &mut module)?;
    let before = PACK_DIGESTS.with(std::cell::Cell::get);
    let retained = ExecutableScopeRecords::pack(source, &mut module)?;
    assert_eq!(
        PACK_DIGESTS.with(std::cell::Cell::get),
        before,
        "retained scopes must not hash again"
    );
    assert_eq!(packed.digests, retained.digests);
    assert_eq!(packed.values, retained.values);
    let mut mixed = module.clone();
    let mut edited = mixed.bodies.first().ok_or("missing mixed scope body")?.clone();
    Arc::make_mut(&mut edited.named_type_identities).make_mut();
    mixed.bodies.insert(0, edited);
    let mixed = ExecutableScopeRecords::pack(source, &mut mixed)?;
    assert_eq!(mixed.values, packed.values);
    assert_eq!(
        PACK_DIGESTS.with(std::cell::Cell::get),
        before,
        "a fresh first owner must retain an equal later owner's encoded scope proof"
    );
    for (digest, bytes) in &packed.values {
        assert!(Arc::ptr_eq(
            bytes,
            retained.values.get(digest).ok_or("missing retained scope bytes")?
        ));
        let decoded = open_graph_executable_scope(bytes, source, digest)?;
        let original = decoded.encoded_scope(source).ok_or("restored scope lost its record")?;
        assert_eq!(original.as_slice(), bytes.as_slice());
        scope_bytes::verify_mapped_record(source, digest, bytes.as_slice())?;
        assert!(decoded.encoded_scope("src/other.incn").is_none());
        scope_bytes::verify_mutations(&decoded, source)?;
        let mut changed = Arc::clone(&decoded);
        Arc::make_mut(&mut changed).make_mut();
        assert!(
            changed.encoded_scope(source).is_none(),
            "mutable bindings invalidate their encoded record"
        );
        assert!(
            decoded.encoded_scope(source).is_some(),
            "copy-on-write preserves the original owner"
        );
    }
    let mut independent = module.clone();
    visit_executable_namespace_scopes(&mut independent, |scope| {
        Arc::make_mut(scope).make_mut();
    });
    let fresh = ExecutableScopeRecords::pack(source, &mut independent)?;
    assert_eq!(fresh.digests, packed.digests);
    assert_eq!(
        fresh.values, packed.values,
        "retained records must be byte-equal to independent encoding"
    );
    assert_eq!(PACK_DIGESTS.with(std::cell::Cell::get) - before, fresh.values.len());
    let body = module.bodies.first_mut().ok_or("missing executable frame test body")?;
    let slot = packed.slots.first().ok_or("missing executable owner scope slot")?;
    let scope = packed.digests.get(*slot).and_then(Option::as_deref);
    let coords = [(1, 7), (9, 12)];
    let reader = body.direct_call_id.path().to_owned();
    let witness = internal_models::encode_owner_call_reads(identity, &reader, source, &[])?;
    let frame = encode_graph_executable_owner(
        ExecutableOwnerInputs {
            module: &module.module_id,
            source,
            identity,
            physical_inputs: Some([17; 32]),
            meaning: None,
            coordinates: &coords,
            call_witness: Some(&witness),
            scope_digest: scope,
        },
        body,
    )?;
    let mut opened = open_graph_executable_owner(&frame)?;
    assert_eq!(opened.scope_digest.as_deref(), scope);
    assert_eq!(opened.frame.physical_inputs, Some([17; 32]));
    assert_eq!(opened.frame.coordinates, coords);
    assert_eq!(opened.frame.call_witness.as_deref(), Some(witness.as_slice()));
    assert!(opened.frame.body.named_type_identities.is_empty());
    if let Some(digest) = scope {
        let value = packed.values.get(digest).ok_or("missing executable scope value")?;
        assert!(open_graph_executable_scope(value, "src/other.incn", digest).is_err());
        assert!(open_graph_executable_scope(value, source, "different-digest").is_err());
        opened.frame.body.named_type_identities = open_graph_executable_scope(value, source, digest)?;
    }
    assert_eq!(&opened.frame.body, body);
    assert!(open_graph_executable_owner(&frame[..frame.len() / 2]).is_err());
    let bytes = encode_graph_executable_namespace(source, &mut module, &packed.digests, &packed.slots)?;
    assert!(internal_models::decode_executable_namespace_frame(&frame).is_err());
    let value = internal_models::decode_executable_namespace_frame(&bytes)?;
    let mut reads = BTreeSet::new();
    let restored = restore_graph_executable_namespace(value, source, |digest| {
        assert!(reads.insert(digest.to_owned()));
        let bytes = packed
            .values
            .get(digest)
            .ok_or_else(|| CheckedNamespaceError::Invalid("missing namespace test scope".into()))?;
        open_graph_executable_scope(bytes, source, digest)
    })?;
    assert_eq!(reads.len(), packed.values.len());
    assert_eq!(restored, module);
    let mut projected = restored.clone();
    for (frame, _) in projected.executable_roles_mut() {
        planning_roster::take_body_execution(frame);
    }
    let planning = encode_namespace_plan_roster(source, &mut module, &packed, &[])?;
    assert!(planning.starts_with(b"CRMB"));
    use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError};
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    assert!(matches!(
        open_namespace_plan_roster(&planning, "other.incn", plan_only, |_, _, _| {
            Err(NamespacePlanningError::MissingScope)
        }),
        Err(NamespacePlanningError::Owner(_))
    ));
    let default_rows = NamespaceDefaultRows::open(&planning)?;
    let native = open_namespace_plan_roster(&planning, source, plan_only, |_, reason, owner| {
        Err(NamespacePlanningError::Projection(format!(
            "native preparation opened full nominal bindings of {owner}: {reason}"
        )))
    })?;
    verify_positioned_planning(source, &planning, &native)?;
    verify_indexed_embedded_scopes(source, bytes, packed.slots.len(), &native, &restored)?;
    use incan_semantics_core::semantic_digest::{enum_layout_witness, model_layout_witness};
    for (live, planned) in restored.nominal_declarations.iter().zip(&native.nominal_declarations) {
        assert_eq!(
            model_layout_witness(live).map_err(|error| error.to_string())?,
            model_layout_witness(planned).map_err(|error| error.to_string())?
        );
    }
    for (live, planned) in restored.enum_declarations.iter().zip(&native.enum_declarations) {
        assert_eq!(
            enum_layout_witness(live).map_err(|error| error.to_string())?,
            enum_layout_witness(planned).map_err(|error| error.to_string())?
        );
    }
    verify_selected_planning_scopes(&planning, source, &packed, &native, &projected)?;
    let mut receiver = open_namespace_plan_roster(
        &planning,
        source,
        NamespaceDeclarationUse::ReceiverInheritance,
        |digest, _, _| {
            packed
                .values
                .get(digest)
                .ok_or(NamespacePlanningError::MissingScope)
                .and_then(|bytes| {
                    open_graph_executable_scope(bytes, source, digest)
                        .map_err(|error| NamespacePlanningError::Projection(error.to_string()))
                })
        },
    )?;
    verify_planning_defaults(&mut receiver, &default_rows, &planning, source)?;
    assert_eq!(receiver, projected);
    let field_default = receiver
        .nominal_declarations
        .iter()
        .find_map(|declaration| declaration.field_default_body.as_deref())
        .ok_or("missing retained model field defaults")?;
    assert!(!has_deferred_declaration(field_default));
    assert_eq!(restored, module, "publication preserves the source's executable");
    for (declaration, executable) in projected.bodies.iter().zip(&restored.bodies) {
        assert!(declaration.scopes.is_empty());
        assert_eq!(declaration.params, executable.params);
    }
    Ok(())
}

/// One selected signature is read once before native preparation fills the remaining positions.
#[cfg(test)]
fn verify_positioned_planning(source: &str, planning: &[u8], native: &BodyIrModule) -> Result<(), String> {
    use crate::checker_records::{
        NamespaceDeclarationUse, NamespacePlanningError, NamespaceReceiverDemand, NamespaceReceiverRow,
    };
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        module: source.into(),
        interface: vec![1],
        body_ir: planning.to_vec(),
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    })
    .map_err(|why| format!("{why:?}"))?;
    let view = decode_owned_namespace_view(&record).map_err(|why| format!("{why:?}"))?;
    let roster = NamespacePlanRoster::open(view.body_ir, source)?;
    let (position, target) = native
        .bodies
        .iter()
        .enumerate()
        .find_map(|(index, body)| body.canonical.as_ref().map(|identity| (index, identity)))
        .ok_or("missing selected callable test declaration")?;
    assert!(native.bodies.len() > 1);
    let mut selected = roster.positioned()?.ok_or("typed roster has no positioned rows")?;
    let demand = NamespaceReceiverDemand::Parameter(target, 0);
    let first = selected.read(demand)?.ok_or("missing positioned declaration")?;
    let again = selected.read(demand)?.ok_or("missing reopened declaration")?;
    assert!(Arc::ptr_eq(&first, &again));
    let NamespaceReceiverRow::Body(body) = first.as_ref() else {
        return Err("position selected a row outside the body directory".into());
    };
    assert_eq!(body, &native.bodies[position]);
    drop((first, again));
    let prepared = roster.finish_positioned(
        selected,
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, _, _| Err(NamespacePlanningError::MissingScope),
    )?;
    assert_eq!(&prepared, native);
    Ok(())
}

/// Restore the full nominal scopes of independently indexed initializer and decorator rows.
#[cfg(test)]
fn verify_indexed_embedded_scopes(
    source: &str,
    bytes: Vec<u8>,
    scope_owners: usize,
    native: &BodyIrModule,
    executable: &BodyIrModule,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::StaticInitializer;
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        module: source.into(),
        interface: vec![1],
        body_ir: bytes,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    })
    .map_err(|error| format!("{error:?}"))?;
    let view = decode_owned_namespace_view(&record).map_err(|error| format!("{error:?}"))?;
    let rows = GraphExecutableBodyRows::open(
        &internal_models::prepare_executable_namespace_reader()?,
        &view.body_ir,
        source,
        &native.module_id,
        native.bodies.len(),
        scope_owners,
    )?;
    let [_, declaration] = native.static_declarations.as_slice() else {
        return Err("missing the stored and computed static fixtures".into());
    };
    let StaticInitializer::Computed(frame) = &declaration.initial else {
        return Err("missing computed static frame in the planning roster".into());
    };
    let [_, expected] = executable.static_declarations.as_slice() else {
        return Err("missing original static declarations".into());
    };
    let StaticInitializer::Computed(expected) = &expected.initial else {
        return Err("missing computed static body in the executable".into());
    };
    assert!(frame.block.stmts.is_empty());
    assert!(!expected.block.stmts.is_empty());
    assert!(expected.named_type_identities.contains_key("Order"));
    assert_eq!(frame.named_type_identities, expected.named_type_identities);
    let mut scope_positions = static_initializer_scope_range(native, scope_owners)?;
    let position = scope_positions.next().ok_or("missing selected static scope position")?;
    let expected_scope = &expected.named_type_identities;
    let mut demand_count = 0;
    let restored = rows.static_initializer(1, frame, position, |_| {
        demand_count += 1;
        Ok(Arc::clone(expected_scope))
    })?;
    assert_eq!(demand_count, 1);
    assert!(
        rows.static_initializer(0, frame, position, |_| panic!("scope read for the wrong static"))
            .is_err()
    );

    let [binding] = native.decorated_bindings.as_slice() else {
        return Err("missing the planned decorator binding".into());
    };
    let [expected_binding] = executable.decorated_bindings.as_slice() else {
        return Err("missing the executable decorator binding".into());
    };
    let initializer = binding
        .initializer
        .as_deref()
        .ok_or("missing planned decorator initializer")?;
    let expected_initializer = expected_binding
        .initializer
        .as_deref()
        .ok_or("missing executable decorator initializer")?;
    assert!(
        expected_binding
            .original_body
            .named_type_identities
            .contains_key("Order")
    );
    assert_eq!(
        binding.original_body.named_type_identities,
        expected_binding.original_body.named_type_identities
    );
    let original = rows.decorator_original(0, &binding.original_body)?;
    let computed = rows.decorator_initializer(0, initializer)?;
    assert_eq!(
        (
            &restored.named_type_identities,
            &original.named_type_identities,
            &computed.named_type_identities,
        ),
        (
            &expected.named_type_identities,
            &expected_binding.original_body.named_type_identities,
            &expected_initializer.named_type_identities,
        ),
    );
    assert_eq!(restored, **expected);
    assert_eq!(original, expected_binding.original_body);
    assert_eq!(computed, *expected_initializer);
    Ok(())
}

/// One selected member joins its full scope once. Peers keep their compact bindings and original positions.
#[cfg(test)]
fn verify_selected_planning_scopes(
    bytes: &[u8],
    source: &str,
    packed: &ExecutableScopeRecords,
    native: &BodyIrModule,
    full: &BodyIrModule,
) -> Result<(), String> {
    use crate::checker_records::NamespaceDeclarationUse;

    let selected = full
        .bodies
        .iter()
        .zip(&native.bodies)
        .position(|(whole, compact)| {
            whole.canonical.is_some() && whole.named_type_identities != compact.named_type_identities
        })
        .ok_or("missing fixture member with projected bindings")?;
    let frame = &full.bodies[selected];
    let selections = [frame
        .canonical
        .as_ref()
        .ok_or("selected fixture member has no identity")?]
    .into();
    use crate::checker_records::NamespacePlanningError;
    let mut reads = 0;
    let opened = open_namespace_plan_roster(
        bytes,
        source,
        NamespaceDeclarationUse::NativePreparation(&selections),
        |digest, reason, owner| {
            assert_eq!(reason, "checked source member");
            assert_eq!(owner, frame.direct_call_id.path());
            reads += 1;
            let value = packed.values.get(digest).ok_or(NamespacePlanningError::MissingScope)?;
            open_graph_executable_scope(value, source, digest)
                .map_err(|error| NamespacePlanningError::Projection(error.to_string()))
        },
    )?;
    assert_eq!(reads, 1);
    let actual = opened.bodies.iter().map(|body| &body.named_type_identities);
    let expected = native.bodies.iter().enumerate().map(|(index, body)| {
        if index == selected {
            &frame.named_type_identities
        } else {
            &body.named_type_identities
        }
    });
    assert!(actual.eq(expected));
    Ok(())
}

/// Rejoin each ordinary default from its exact owner and slot, then compare the declaration projection as a whole.
#[cfg(test)]
fn verify_planning_defaults(
    receiver: &mut BodyIrModule,
    rows: &NamespaceDefaultRows,
    defaults: &[u8],
    source: &str,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::CallableParamDefault;
    let rebindings = crate::body_ir::CallRebindings::new();
    let mut found = 0;
    for frame in receiver.bodies.iter_mut().filter(|body| has_deferred_declaration(body)) {
        for slot in 0..frame.params.len() {
            let CallableParamDefault::Source(default) = &frame.params[slot].default else {
                continue;
            };
            assert!(default.stmts.is_empty());
            let restored = rows.read(defaults, frame, slot, source, &rebindings)?;
            assert!(std::ptr::eq(
                rows.read(defaults, frame, slot, source, &rebindings)?,
                restored
            ));
            frame.params[slot].default = CallableParamDefault::Source(Box::new(restored.clone()));
            found += 1;
        }
    }
    assert_eq!(found, 1);
    Ok(())
}
