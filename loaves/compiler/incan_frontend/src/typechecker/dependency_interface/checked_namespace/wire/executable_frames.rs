//! Graph executable provenance and nominal-scope attachments around the shared checked Body IR.

use super::package_tables::{AdoptedTables, PackagePathNames, adopt_table, named_table, value_table};
use super::{Cell, CheckedNamespaceError, Project, read_fields, to_atom, to_cell};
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
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

#[cfg(test)]
mod bare_items_tests;
#[cfg(test)]
mod decorated_growth_tests;
mod decorated_lists;
#[cfg(test)]
mod decorated_sharing_tests;
mod namespace_directory;
#[cfg(test)]
mod namespace_items_tests;
pub mod nominal_planning;
#[cfg(test)]
mod owner_items_tests;
mod paged_list;
#[cfg(test)]
mod paged_list_tests;
#[cfg(test)]
mod paged_reads_tests;
mod planning_roster;
#[cfg(test)]
mod roster_items_tests;
mod scope_bytes;

use namespace_directory::validate_scope_slots;
pub use namespace_directory::{
    EncodedExecutableNamespace, ExecutableItemAddress, ExecutableItemDemand, ExecutableItemSupply,
    GraphExecutableBodyRows, ItemBytes, encode_graph_executable_namespace, restore_graph_executable_namespace,
    static_initializer_scope_range,
};
pub use planning_roster::{
    EncodedPlanRoster, NamespaceDefaultRows, NamespacePlanRoster, PositionedDeclarations, RosterItems,
    encode_namespace_plan_roster, has_deferred_declaration, open_namespace_plan_roster,
};

static OWNER_WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_owner_reader);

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

/// Where an owner row keeps its source body: inline, or as its module's body item named by digest.
#[derive(Clone)]
enum StoredBody {
    Inline(Body),
    Named(ExecutableItemAddress),
}

/// An admitted owner row whose source body is opened by the caller: inline, or from the item it names, which the
/// caller fetches with the owner's scope in one request.
#[derive(Clone)]
pub struct StoredExecutableOwner {
    provenance: OwnerProvenance,
    body: StoredBody,
    name: String,
    reader: String,
    canonical: String,
    placement: OwnerScope,
    /// Scope digest the caller resolves through the selected graph snapshot, or the empty scope when absent.
    pub scope_digest: Option<String>,
}

/// An owner row's admitted provenance, which becomes its frame once its body is open.
#[derive(Clone)]
struct OwnerProvenance {
    module: CompilerNodeId,
    source: String,
    identity: String,
    physical_inputs: Option<[u8; 32]>,
    meaning: Option<String>,
    native_meaning: Option<Arc<PreparedNativeMeaning>>,
    coordinates: Vec<(u32, u32)>,
    call_witness: Option<Vec<u8>>,
}

impl StoredExecutableOwner {
    /// The stable owner identity the row was admitted for.
    pub fn identity(&self) -> &str {
        &self.provenance.identity
    }

    /// The source module whose snapshot holds the owner's scope and body item.
    pub fn source(&self) -> &str {
        &self.provenance.source
    }

    /// The body item the row names, which the caller fetches together with the owner's scope; none for an inline body.
    pub fn named_item(&self) -> Option<&ExecutableItemAddress> {
        match &self.body {
            StoredBody::Named(address) => Some(address),
            StoredBody::Inline(_) => None,
        }
    }

    /// Open the owner with its body and its scope, asking `fetch` once for whatever the row names: its body item and
    /// its scope travel in the same demand. An inline owner with no scope asks for nothing.
    pub fn restore(
        self,
        fetch: impl FnOnce(ExecutableItemDemand<'_>) -> Result<ExecutableItemSupply, String>,
    ) -> Result<OpenExecutableOwner, String> {
        let address = self.named_item().cloned();
        if address.is_none() && self.scope_digest.is_none() {
            return self.open(None);
        }
        let supplied = fetch(ExecutableItemDemand {
            items: address.iter().collect(),
            scope: self.scope_digest.as_deref(),
        })?;
        if supplied.items.len() != usize::from(address.is_some())
            || supplied.scope.is_some() != self.scope_digest.is_some()
        {
            return Err("executable item supply does not match its demand".into());
        }
        let item = supplied.items.into_iter().next();
        let mut opened = self.open(item.as_deref())?;
        if let Some(scope) = supplied.scope {
            opened.frame.body.named_type_identities = scope;
        }
        Ok(opened)
    }

    /// Open the owner with its body: the inline one, or the named item's bytes, which must be supplied exactly when the
    /// row names an item and must be that item: their digest is the row's address. The body must agree with the row's
    /// name, reader and lowering identity. This is where a body item is admitted, and the one check of its bytes.
    pub fn open(self, item: Option<&[u8]>) -> Result<OpenExecutableOwner, String> {
        let body = match (self.body, item) {
            (StoredBody::Inline(body), None) => body,
            (StoredBody::Named(address), Some(bytes)) => {
                if address.digest != hex::encode(Sha256::digest(bytes)) {
                    return Err("checked executable owner was given another body item than the one it names".into());
                }
                namespace_directory::open_body_item(bytes, &self.provenance.source)?
            }
            (StoredBody::Named(_), None) => {
                return Err(
                    "checked executable owner names its body as a stored item, and no item was supplied".into(),
                );
            }
            (StoredBody::Inline(_), Some(_)) => {
                return Err("checked executable owner holds its body inline and takes no item".into());
            }
        };
        if self.name != body.name
            || self.reader != body.direct_call_id.path()
            || self.canonical != lowering_identity(&body)
            || (matches!(self.placement, OwnerScope::Graph) && !body.named_type_identities.is_empty())
        {
            return Err("checked executable owner disagrees with its provenance".into());
        }
        let OwnerProvenance {
            module,
            source,
            identity,
            physical_inputs,
            meaning,
            native_meaning,
            coordinates,
            call_witness,
        } = self.provenance;
        Ok(OpenExecutableOwner {
            frame: EncodedOwnerRepresentation {
                version: EXECUTABLE_REPRESENTATION_VERSION,
                module,
                source,
                identity,
                physical_inputs,
                meaning,
                native_meaning,
                coordinates,
                call_witness,
                body,
            },
            scope_digest: self.scope_digest,
        })
    }
}

/// An owner row and the body item it names, which its module's item pack carries.
pub struct EncodedExecutableOwner {
    pub row: Vec<u8>,
    pub item: Option<Vec<u8>>,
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
    /// The package path tables of the scopes encoded here, by digest; a scope lent from earlier bytes has none.
    pub tables: BTreeMap<String, AdoptedTables>,
}

#[cfg(test)]
thread_local! {
    static PACK_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl ExecutableScopeRecords {
    /// Lend unchanged source records and encode only distinct scopes without their own publication proof. With
    /// `names`, each scope carries the package path table of the declarations its bindings name, so its bytes and its
    /// digest stay the same when a library moves one of them.
    pub fn pack(
        source: &str,
        module: &mut BodyIrModule,
        names: Option<&PackagePathNames<'_>>,
    ) -> Result<Self, CheckedNamespaceError> {
        let source = source.to_owned();
        let (maps, slots) = executable_scope_directory(module);
        let mut digests = Vec::with_capacity(maps.len());
        let mut values = BTreeMap::new();
        let mut tables = BTreeMap::new();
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
            let (encoded, table) = PackagePathNames::write(
                names,
                || map.project(),
                |mut bindings| {
                    let (paths, table) = named_table(&mut bindings).map_err(CheckedNamespaceError::Invalid)?;
                    let NamespaceAtom::Mapping(entries) = to_atom(bindings) else {
                        return Err(CheckedNamespaceError::Restore(
                            "expected checked executable scope mapping".into(),
                        ));
                    };
                    let mut held = Some(entries);
                    internal_models::encode_executable_scope(&source, LoweredInput::lowered(&mut held), to_atom(paths))
                        .map(|encoded| (encoded, table))
                        .map_err(CheckedNamespaceError::Codec)
                },
            )??;
            #[cfg(test)]
            PACK_DIGESTS.with(|count| count.set(count.get() + 1));
            let digest = hex::encode(Sha256::digest(&encoded));
            let record = Arc::new(EncodedIdentityScope {
                source: source.clone(),
                digest: digest.clone(),
                bytes: Arc::new(encoded),
            });
            map.retain_encoded_scope(Arc::clone(&record));
            tables.insert(digest.clone(), table);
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
            tables,
        })
    }
}

/// Bind a selected scope value to its exact digest and owning module before restoring its immutable map. A scope that
/// names package declarations by path is read inside a package path read.
pub fn open_graph_executable_scope(
    encoded: &[u8],
    source: &str,
    digest: &str,
) -> Result<SharedIdentities, CheckedNamespaceError> {
    if hex::encode(Sha256::digest(encoded)) != digest {
        return Err(scope_digest_mismatch());
    }
    let encoded = encoded.to_vec();
    let value =
        internal_models::decode_executable_scope(&encoded, &source.to_owned()).map_err(CheckedNamespaceError::Codec)?;
    let bindings = restore_executable_scope_entries(value)?;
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
    let value = internal_models::decode_executable_scope_view(reader, view, &source.to_owned())?;
    let bindings = restore_executable_scope_entries(value)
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

/// Restore only a nonempty nominal map because an empty map has no independent scope record. Its package path table
/// is adopted by the open package path read first.
fn restore_executable_scope_entries(
    value: internal_models::ScopeValue,
) -> Result<SharedIdentities, CheckedNamespaceError> {
    let mut bindings = to_cell(NamespaceAtom::Mapping(value.bindings))?;
    adopt_table(to_cell(value.paths)?, &mut bindings).map_err(CheckedNamespaceError::Restore)?;
    let scope = SharedIdentities::restore(bindings).map_err(CheckedNamespaceError::Restore)?;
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

const OWNER_FIELDS: [u64; 15] = [
    field(b"bitem_"),
    field(b"bodyir"),
    field(b"calls_"),
    field(b"canon_"),
    field(b"coords"),
    field(b"ident_"),
    field(b"mean__"),
    field(b"module"),
    field(b"name__"),
    field(b"native"),
    field(b"paths_"),
    field(b"physic"),
    field(b"reader"),
    field(b"scope_"),
    field(b"source"),
];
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
) -> Result<EncodedExecutableOwner, CheckedNamespaceError> {
    prepare_graph_executable_owner(input, body, None)?
        .encode(None)
        .map_err(CheckedNamespaceError::Codec)
}

/// An invocation-owned source projection encoded once after its final native fact is available. It owns the same
/// transient logical cells the ordinary writer already creates; no Body IR payload is cloned or decoded again.
pub struct PreparedExecutableOwner {
    value: NamespaceAtom,
    reader: CompilerNodeId,
    physical: bool,
    item: Option<Vec<u8>>,
}

impl PreparedExecutableOwner {
    /// A native proof can be published only for an owner whose complete current physical inputs were retained.
    pub fn native_reader(&self) -> Option<&CompilerNodeId> {
        self.physical.then_some(&self.reader)
    }

    /// Complete the existing typed owner with its optional native proof and encode its source projection once.
    pub fn encode(mut self, native: Option<&PreparedNativeMeaning>) -> Result<EncodedExecutableOwner, String> {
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
        Ok(EncodedExecutableOwner {
            row: encode_prepared_checked_projection(OWNER_WIRE.as_ref().map_err(Clone::clone)?, &self.value)?,
            item: self.item,
        })
    }
}

/// Project the current source owner before runtime preparation extends its nominal bindings. Native compilation
/// keeps these logical cells until its full-frame meaning is known; checking encodes them immediately. With `names`,
/// the body item carries the package path table of the declarations it names.
pub fn prepare_graph_executable_owner(
    input: ExecutableOwnerInputs<'_>,
    body: &mut Body,
    names: Option<&PackagePathNames<'_>>,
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
    let projected = &*body;
    let item = PackagePathNames::write(
        names,
        || projected.project(),
        |body_value| namespace_directory::encode_body_item(input.source, body_value),
    );
    body.named_type_identities = scope;
    let item = item?.map_err(|error| {
        CheckedNamespaceError::Invalid(namespace_directory::unstored(
            &format!("function `{}` of module `{}`", body.name, input.source),
            "declaration",
            &error,
        ))
    })?;
    let digest = Sha256::digest(&item).into();
    Ok(PreparedExecutableOwner {
        reader: body.direct_call_id.clone(),
        physical: input.physical_inputs.is_some(),
        value: owner_projection(input, body, OwnerBodyCell::Named(digest)).map_err(CheckedNamespaceError::Invalid)?,
        item: Some(item),
    })
}

/// The owner row's choice of body field: the inline body, or the digest of its body item.
enum OwnerBodyCell {
    Inline(Cell),
    Named([u8; 32]),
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
    encode_owner_projection(input, body, OwnerBodyCell::Inline(body.project()))
}

/// Encode a standalone owner with no native graph preparation attachment.
fn encode_owner_projection(
    input: ExecutableOwnerInputs<'_>,
    body: &Body,
    stored: OwnerBodyCell,
) -> Result<Vec<u8>, String> {
    PreparedExecutableOwner {
        reader: body.direct_call_id.clone(),
        physical: false,
        value: owner_projection(input, body, stored)?,
        item: None,
    }
    .encode(None)
    .map(|encoded| encoded.row)
}

/// Assemble the source record cells while their source body and provenance are still available.
fn owner_projection(
    input: ExecutableOwnerInputs<'_>,
    body: &Body,
    stored: OwnerBodyCell,
) -> Result<NamespaceAtom, String> {
    let (named, mut inline) = match stored {
        OwnerBodyCell::Inline(body) => (Cell::None, Cell::Some(Box::new(body))),
        OwnerBodyCell::Named(digest) => (Some(digest).project(), Cell::None),
    };
    // Outside a naming scope an inline body names no row, and its table is empty.
    let paths = value_table(&mut inline)?;
    let values = [
        named,
        inline,
        input.call_witness.map(<[u8]>::to_vec).project(),
        Cell::Text(lowering_identity(body)),
        <(u32, u32)>::project_list(input.coordinates),
        Cell::Text(input.identity.to_owned()),
        input.meaning.map(str::to_owned).project(),
        input.module.project(),
        body.name.project(),
        Option::<((String, String), Option<String>)>::None.project(),
        paths,
        input.physical_inputs.project(),
        Cell::Text(body.direct_call_id.path().to_owned()),
        input.scope_digest.map(str::to_owned).project(),
        Cell::Text(input.source.to_owned()),
    ];
    Ok(to_atom(Cell::Record(OWNER_FIELDS.into_iter().zip(values).collect())))
}

/// The caller chooses where its checked nominal bindings live before interpreting any owner fields.
#[derive(Clone, Copy)]
enum OwnerScope {
    Graph,
    Inline,
}

/// Admit one full checked owner row, including its settled call witness, without looking up its scope or its body item.
pub fn open_graph_executable_owner(encoded: &[u8]) -> Result<StoredExecutableOwner, CheckedNamespaceError> {
    let frame = open_owner_projection(encoded).map_err(CheckedNamespaceError::Codec)?;
    decode_owner_projection(frame, OwnerScope::Graph).map_err(CheckedNamespaceError::Restore)
}

/// Admit the caller's standalone value and refuse graph-only attachments, even for an empty inline scope.
pub(crate) fn open_inline_executable_owner(encoded: &[u8]) -> Result<EncodedOwnerRepresentation, String> {
    let opened = decode_owner_projection(open_owner_projection(encoded)?, OwnerScope::Inline)?.open(None)?;
    Ok(opened.frame)
}

/// Read standalone and graph owners against the same immutable dictionary used when encoding them.
fn open_owner_projection(encoded: &[u8]) -> Result<NamespaceAtom, String> {
    decode_prepared_checked_projection(OWNER_WIRE.as_ref().map_err(Clone::clone)?, encoded)
}

/// Restore the existing shared provenance and the Body in the scope placement chosen by the caller.
fn decode_owner_projection(value: NamespaceAtom, placement: OwnerScope) -> Result<StoredExecutableOwner, String> {
    let Cell::Record(fields) = to_cell(value)? else {
        return Err("expected checked executable owner".into());
    };
    let [
        named,
        inline,
        calls,
        canonical,
        coordinates,
        identity,
        meaning,
        module,
        name,
        native,
        paths,
        physical,
        reader,
        scope,
        source,
    ] = read_fields(fields, OWNER_FIELDS)?;
    let source = String::restore(source)?;
    let mut inline = inline;
    adopt_table(paths, &mut inline)?;
    let body = match (Option::<[u8; 32]>::restore(named)?, inline) {
        (None, Cell::Some(body)) => StoredBody::Inline(Body::restore(*body)?),
        (Some(_), Cell::None) if matches!(placement, OwnerScope::Inline) => {
            return Err(
                "standalone callable owner names its body as a stored item, which needs a graph snapshot".into(),
            );
        }
        (Some(digest), Cell::None) => StoredBody::Named(namespace_directory::body_item_address(digest)),
        _ => return Err("checked executable owner must hold its body inline or name its body item, not both".into()),
    };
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
    if source.is_empty() || identity.is_empty() {
        return Err("checked executable owner disagrees with its provenance".into());
    }
    match placement {
        OwnerScope::Graph
            if scope_digest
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
    Ok(StoredExecutableOwner {
        provenance: OwnerProvenance {
            module: CompilerNodeId::restore(module)?,
            source,
            identity,
            physical_inputs,
            meaning,
            native_meaning,
            coordinates,
            call_witness,
        },
        body,
        name: String::restore(name)?,
        reader,
        canonical: String::restore(canonical)?,
        placement,
        scope_digest,
    })
}

/// Check scoped owner and namespace restoration using the same checked input as the codec and package controls.
#[cfg(test)]
pub(super) fn verify_executable_frames(mut module: BodyIrModule) -> Result<(), String> {
    let source = "src/domain.incn";
    let identity = "function:domain::total";
    let packed = ExecutableScopeRecords::pack(source, &mut module, None)?;
    let before = PACK_DIGESTS.with(std::cell::Cell::get);
    let retained = ExecutableScopeRecords::pack(source, &mut module, None)?;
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
    let mixed = ExecutableScopeRecords::pack(source, &mut mixed, None)?;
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
    let fresh = ExecutableScopeRecords::pack(source, &mut independent, None)?;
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
    let owner = encode_graph_executable_owner(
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
    let frame = owner.row;
    let item = owner.item.ok_or("a graph owner names its body item")?;
    let stored = open_graph_executable_owner(&frame)?;
    let named = stored.named_item().ok_or("a graph owner names its body item")?;
    assert_eq!(named.digest, hex::encode(Sha256::digest(&item)));
    assert!(
        stored.clone().open(None).is_err(),
        "a named body without its item must be refused"
    );
    let mut other = item.clone();
    other.push(0);
    let refused = stored.clone().open(Some(&other)).err().unwrap_or_default();
    assert!(
        refused.contains("another body item"),
        "a body item that is not the one the row names must be refused where it is admitted: {refused}"
    );
    let inline = encode_inline_executable_owner(&module.module_id, source, identity, body)?;
    assert!(open_graph_executable_owner(&inline)?.named_item().is_none());
    assert!(
        open_inline_executable_owner(&frame).is_err(),
        "an owner naming its item needs a snapshot"
    );
    let mut opened = stored.open(Some(&item))?;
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
    let encoded = encode_graph_executable_namespace(source, &mut module, &packed.digests, &packed.slots, None)?;
    let items = namespace_directory::NamespaceItems::new(&encoded);
    assert!(internal_models::decode_executable_namespace_frame(&frame).is_err());
    let value = internal_models::decode_executable_namespace_frame(&encoded.directory)?;
    let mut reads = std::collections::BTreeSet::new();
    let restored = restore_graph_executable_namespace(
        value,
        source,
        |addresses| items.all(addresses),
        |digest| {
            assert!(reads.insert(digest.to_owned()));
            let bytes = packed
                .values
                .get(digest)
                .ok_or_else(|| CheckedNamespaceError::Invalid("missing namespace test scope".into()))?;
            open_graph_executable_scope(bytes, source, digest)
        },
    )?;
    assert_eq!(reads.len(), packed.values.len());
    assert_eq!(restored, module);
    let mut projected = restored.clone();
    for (frame, _) in projected.executable_roles_mut() {
        planning_roster::take_body_execution(frame);
    }
    let encoded_planning = encode_namespace_plan_roster(source, &mut module, &packed, &[], None)?;
    let items = encoded_planning.supplier();
    let planning = encoded_planning.directory;
    assert!(planning.starts_with(b"CRMB"));
    use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError};
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    assert!(matches!(
        open_namespace_plan_roster(&planning, "other.incn", items.clone(), plan_only, |_, _, _| {
            Err(NamespacePlanningError::MissingScope)
        }),
        Err(NamespacePlanningError::Owner(_))
    ));
    let default_rows = NamespaceDefaultRows::open(&planning, source, items.clone())?;
    let native = open_namespace_plan_roster(&planning, source, items.clone(), plan_only, |_, reason, owner| {
        Err(NamespacePlanningError::Projection(format!(
            "native preparation opened full nominal bindings of {owner}: {reason}"
        )))
    })?;
    verify_positioned_planning(source, &planning, items.clone(), &native)?;
    verify_indexed_embedded_scopes(source, encoded, packed.slots.len(), &native, &restored)?;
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
    verify_selected_planning_scopes(&planning, source, items.clone(), &packed, &native, &projected)?;
    let mut receiver = open_namespace_plan_roster(
        &planning,
        source,
        items,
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
    verify_planning_defaults(&mut receiver, &default_rows, source)?;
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
fn verify_positioned_planning(
    source: &str,
    planning: &[u8],
    items: RosterItems,
    native: &BodyIrModule,
) -> Result<(), String> {
    use crate::checker_records::{
        NamespaceDeclarationUse, NamespacePlanningError, NamespaceReceiverDemand, NamespaceReceiverRow,
    };
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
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
    let roster = NamespacePlanRoster::open(view.body_ir, source, items)?;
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
    encoded: EncodedExecutableNamespace,
    scope_owners: usize,
    native: &BodyIrModule,
    executable: &BodyIrModule,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::StaticInitializer;
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: source.into(),
        interface: vec![1],
        body_ir: encoded.directory.clone(),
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
    let items = namespace_directory::NamespaceItems::new(&encoded);
    let restored = rows.static_initializer(1, frame, position, |demand| {
        items.supply(demand, |_| {
            demand_count += 1;
            Ok(Arc::clone(expected_scope))
        })
    })?;
    assert_eq!(demand_count, 1);
    // The scope travels in the same demand as the item, so the wrong static is refused once its item is open.
    assert!(
        rows.static_initializer(0, frame, position, |demand| {
            items.supply(demand, |_| Ok(Arc::clone(expected_scope)))
        })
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
    let unscoped =
        |demand: ExecutableItemDemand<'_>| items.supply(demand, |_| Err("an embedded frame read a scope".into()));
    let original = rows.decorator_original(0, &binding.original_body, unscoped)?;
    let computed = rows.decorator_initializer(0, initializer, unscoped)?;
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
    items: RosterItems,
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
        items,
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
            let restored = rows.read(frame, slot, source, &rebindings)?;
            assert!(std::ptr::eq(rows.read(frame, slot, source, &rebindings)?, restored));
            frame.params[slot].default = CallableParamDefault::Source(Box::new(restored.clone()));
            found += 1;
        }
    }
    assert_eq!(found, 1);
    Ok(())
}
