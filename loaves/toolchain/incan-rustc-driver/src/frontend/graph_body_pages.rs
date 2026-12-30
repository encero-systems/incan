//! Read authenticated owner pages and admit each against the selected namespace context.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_semantics_core::body_ir::BodyIrModule;
use sha2::{Digest, Sha256};

use super::{decoded_pages, namespace_pages};
use crate::byte_lengths::recorded_length;

/// Filesystem-backed source of independently bounded graph body pages.
#[derive(Debug)]
struct GraphBodyRecordPages {
    root: PathBuf,
    bakery: Option<PathBuf>,
    namespaces: Arc<namespace_pages::NamespacePages>,
    reopened: std::sync::OnceLock<Result<tempfile::TempDir, Arc<std::io::Error>>>,
}

/// Why the selected graph reader cannot reopen the checked peers of a namespace.
#[derive(Debug, thiserror::Error)]
enum PeerReopenError {
    /// The request's reopen snapshot cannot be inspected.
    #[error("cannot inspect {}: {source}", path.display())]
    Inspect { path: PathBuf, source: std::io::Error },
    /// The directory the reopened peers are written to cannot be created; the failure is kept for the request.
    #[error("cannot create the reopened peers directory: {0}")]
    Directory(Arc<std::io::Error>),
    /// The selected graph reader cannot be started.
    #[error("cannot start the selected graph reader: {0}")]
    Start(std::io::Error),
    /// The selected graph reader refused the reopened namespace.
    #[error("graph reader refused reopened namespace {namespace} ({status})")]
    Refused {
        namespace: String,
        status: std::process::ExitStatus,
    },
}

/// Admit exactly one owner's transport before a retained checking pair can supply its fields.
fn body_input(
    encoded: &[u8],
    identity: &str,
) -> Result<internal_models_native::GraphBodyValue, incan_frontend::checker_records::RecordAdapterFault> {
    let input = internal_models_native::graph_body_input(encoded).map_err(|error| {
        incan_frontend::checker_records::RecordAdapterFault::InvalidField(format!("graph body page refused: {error:?}"))
    })?;
    if input.identity != identity {
        return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
            "graph body page disagrees with its requested identity".into(),
        ));
    }
    Ok(input)
}

/// Name only the exact checking inputs, including owner and profile. Executable positions do not affect this key.
fn checking_digest(input: &internal_models_native::GraphBodyValue) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(internal_models_native::CHECKER_PROFILE.as_bytes());
    for value in [
        input.identity.as_bytes(),
        input.local.as_slice(),
        input.r#final.as_slice(),
    ] {
        digest.update(recorded_length(value.len()).to_le_bytes());
        digest.update(value);
    }
    digest.finalize().into()
}

/// Authenticate a new checking pair through the existing codec, preserving its independently adopted package paths.
fn checking_fields(
    input: &internal_models_native::GraphBodyValue,
    resolver: Option<&Arc<incan_frontend::package_paths::PackagePathResolver>>,
    digest: [u8; 32],
) -> Result<decoded_pages::CheckingPair, incan_frontend::checker_records::RecordAdapterFault> {
    use incan_frontend::checker_records::RecordAdapterFault;
    let read = || internal_models_native::graph_body_checker_fields(input);
    let (fields, tables) = match resolver {
        None => (read(), None),
        Some(resolver) => {
            let (fields, tables) = resolver
                .read(read)
                .map_err(|error| RecordAdapterFault::InvalidField(error.to_string()))?;
            (fields, Some(tables))
        }
    };
    let (local, final_value) =
        fields.map_err(|error| RecordAdapterFault::InvalidField(format!("graph body page refused: {error:?}")))?;
    decoded_pages::note_checking_decode();
    Ok(decoded_pages::CheckingPair {
        local: Arc::new(local),
        final_value: Arc::new(final_value),
        identity: decoded_pages::CheckingIdentity { digest, tables },
    })
}

/// Decode a complete page for an independent fixture, without consulting the resident worker's cache.
#[cfg(test)]
pub(super) fn decode_body_page(
    encoded: &[u8],
    identity: &str,
) -> Result<decoded_pages::DecodedBodyPage, incan_frontend::checker_records::RecordAdapterFault> {
    let input = body_input(encoded, identity)?;
    let checking = checking_fields(&input, None, checking_digest(&input))?;
    executable_body_page(input, checking)
}

/// Reuse admitted checking fields from the existing page cache while reading this transport's current executable frame.
/// The enclosing resolver read records both the reused checking paths and newly decoded executable paths.
fn decode_retained_body_page(
    encoded: &[u8],
    identity: &str,
    resolver: Option<&Arc<incan_frontend::package_paths::PackagePathResolver>>,
) -> Result<decoded_pages::DecodedBodyPage, incan_frontend::checker_records::RecordAdapterFault> {
    let input = body_input(encoded, identity)?;
    let current = |tables: &incan_frontend::package_paths::AdoptedTables| {
        resolver.map_or(tables.paths.is_empty(), |resolver| resolver.current(tables))
    };
    let digest = checking_digest(&input);
    let checking = match decoded_pages::checking(digest, identity, &current) {
        Some(kept) => {
            if let Some(tables) = &kept.identity.tables {
                incan_frontend::package_paths::join_read(Ok(tables));
            }
            kept
        }
        None => checking_fields(&input, resolver, digest)?,
    };
    executable_body_page(input, checking)
}

/// Attach the opaque kernel frame to already admitted checking fields. A changed positioned frame cannot cause those
/// fields to be decoded again, and the frame still undergoes its ordinary owner and scope validation.
fn executable_body_page(
    record: internal_models_native::GraphBodyValue,
    checking: decoded_pages::CheckingPair,
) -> Result<decoded_pages::DecodedBodyPage, incan_frontend::checker_records::RecordAdapterFault> {
    let invalid = |error: String| incan_frontend::checker_records::RecordAdapterFault::InvalidField(error);
    let (frame, stored, scope_digest) = if record.body_ir.is_empty() {
        (None, None, None)
    } else {
        let owner = incan_frontend::typechecker::executable_frames::open_graph_executable_owner(&record.body_ir)
            .map_err(|error| invalid(error.to_string()))?;
        if owner.source().is_empty() || owner.identity() != record.identity {
            return Err(invalid(
                "graph Body IR owner frame disagrees with its selected identity".into(),
            ));
        }
        let scope_digest = owner.scope_digest.clone();
        if owner.named_item().is_some() && !record.item.is_empty() {
            // Oven staged the item the frame names in this page, so opening it asks the snapshot for nothing.
            (
                Some(owner.open(Some(&record.item)).map_err(invalid)?.frame),
                None,
                scope_digest,
            )
        } else if owner.named_item().is_some() {
            (None, Some(owner), scope_digest)
        } else {
            (Some(owner.open(None).map_err(invalid)?.frame), None, scope_digest)
        }
    };
    let record = incan_frontend::checker_records::GraphBodyRecord {
        identity: record.identity,
        local: checking.local,
        final_value: checking.final_value,
        body_ir: frame,
    };
    Ok(decoded_pages::DecodedBodyPage {
        record,
        stored,
        scope_digest,
        item_bytes: 0,
        tables: None,
        checking: Some(checking.identity),
    })
}

impl GraphBodyRecordPages {
    /// Address one selected owner, preferring a newly reopened sibling page.
    fn owner_page(&self, identity: &str) -> PathBuf {
        let key = hex::encode(Sha256::digest(identity.as_bytes()));
        if let Some(Ok(directory)) = self.reopened.get() {
            let supplied = directory.path().join(&key);
            if supplied.is_file() {
                return supplied;
            }
        }
        self.root.join(key)
    }

    /// Open a page's named body item and its scope in one request to the snapshot. The page keeps the opened body,
    /// which its digest names, for later requests, and counts the item's bytes; the scope stays this request's.
    fn open_named_body(
        &self,
        mut page: decoded_pages::DecodedBodyPage,
    ) -> Result<
        (
            decoded_pages::DecodedBodyPage,
            Option<incan_frontend::checker_records::GraphBodyRecord>,
        ),
        incan_frontend::checker_records::RecordAdapterFault,
    > {
        use incan_frontend::checker_records::RecordAdapterFault;
        let Some(owner) = page.stored.take() else {
            return Ok((page, None));
        };
        let source = owner.source().to_owned();
        let identity = owner.identity().to_owned();
        let mut item_bytes = 0;
        let opened = owner
            .restore(|demand| {
                let supplied = self
                    .namespaces
                    .scope_access
                    .fetch(&source, demand, "selected checked owner")
                    .map_err(String::from)?;
                item_bytes = supplied
                    .items
                    .iter()
                    .fold(0, |sum: u64, item| sum.saturating_add(recorded_length(item.len())));
                Ok(supplied)
            })
            .map_err(|error| {
                RecordAdapterFault::InvalidField(format!(
                    "checked owner {identity} names its body as a stored item, which needs this request's graph \
                     snapshot: {error}"
                ))
            })?;
        let mut bound = page.record.clone();
        let mut kept = opened.frame.clone();
        kept.body.named_type_identities = Default::default();
        page.record.body_ir = Some(kept);
        page.item_bytes = item_bytes;
        bound.body_ir = Some(opened.frame);
        Ok((page, Some(bound)))
    }

    /// Attach the scope only after the requested snapshot authenticates the referenced module and digest.
    fn bind_executable_scope(
        &self,
        page: decoded_pages::DecodedBodyPage,
    ) -> Result<incan_frontend::checker_records::GraphBodyRecord, incan_frontend::checker_records::RecordAdapterFault>
    {
        use incan_frontend::checker_records::RecordAdapterFault;
        let mut record = page.record;
        if let Some(digest) = page.scope_digest {
            let frame = record
                .body_ir
                .as_mut()
                .ok_or_else(|| RecordAdapterFault::InvalidField("executable scope has no selected body".into()))?;
            frame.body.named_type_identities = self
                .namespaces
                .scope_access
                .resolve(&frame.source, &digest, "reused checked owner")
                .map_err(|error| RecordAdapterFault::InvalidField(error.to_string()))?;
        }
        Ok(record)
    }
}

impl incan_frontend::checker_records::GraphBodyRecordSource for GraphBodyRecordPages {
    /// Resolve the package paths of every page this request reads against the Loaves it checks against.
    fn bind_resolver(&self, resolver: &Arc<incan_frontend::package_paths::PackagePathResolver>) {
        self.namespaces.scope_access.bind_resolver(resolver);
    }

    /// Probe the selected owner page; an inaccessible path stays eligible so the ordinary read reports its error.
    fn has_owner(&self, identity: &str) -> bool {
        self.owner_page(identity).try_exists().unwrap_or(true)
    }

    /// Read only the page addressed by this stable owner; absence keeps that owner on the ordinary checking path.
    fn read(
        &self,
        identity: &str,
    ) -> Result<
        Option<incan_frontend::checker_records::GraphBodyRecord>,
        incan_frontend::checker_records::RecordAdapterFault,
    > {
        const MAX_PAGE_BYTES: u64 = 64 * 1024 * 1024;
        let path = self.owner_page(identity);
        let status = match internal_models_bindings::FileStatus::of_path(&path, true) {
            Ok(status) => status,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tracing::debug!(target: "incan::invocation", owner = identity, path = %path.display(), reason = "selected owner page does not exist", "graph body selection absent");
                return Ok(None);
            }
            Err(error) => {
                return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                    format!("cannot inspect graph body page {}: {error}", path.display()),
                ));
            }
        };
        if !status.regular || status.size.cast_unsigned() > MAX_PAGE_BYTES {
            return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                "graph body page is not a bounded regular file".into(),
            ));
        }
        let generation = crate::native_search::FileGeneration::observe(&status);
        let resolver = self.namespaces.scope_access.resolver();
        let current = |tables: &incan_frontend::package_paths::AdoptedTables| {
            resolver.map_or(tables.paths.is_empty(), |resolver| resolver.current(tables))
        };
        if let Some(generation) = generation
            && let Some(record) = decoded_pages::observed(generation, identity, &current)
        {
            tracing::trace!(target: "incan::invocation", phase = "checker_page_retained", owner = identity);
            return self.bind_executable_scope(record).map(Some);
        }
        let _input = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::read_checker_page",
            owner = identity, bytes = status.size)
        .entered();
        let (encoded, generation) = read_checker_page(&path, generation, MAX_PAGE_BYTES)?;
        let digest: [u8; 32] = Sha256::digest(&encoded).into();
        if let Some(record) = decoded_pages::decoded(digest, identity, generation, &current) {
            return self.bind_executable_scope(record).map(Some);
        }
        let read = || self.open_named_body(decode_retained_body_page(&encoded, identity, resolver)?);
        let (page, bound) = match resolver {
            None => read()?,
            Some(resolver) => match resolver.read(read) {
                Ok((opened, tables)) => {
                    let (mut page, bound) = opened?;
                    page.tables = Some(tables);
                    (page, bound)
                }
                // A path the page names refers to no current declaration, or to more than one: the owner is checked.
                Err(incan_frontend::typechecker::CheckedNamespaceError::PackagePath(refusal)) => {
                    tracing::trace!(target: "incan::invocation", phase = "checker_page_path_refused", owner = identity,
                        reason = %refusal);
                    return Ok(None);
                }
                Err(error) => {
                    return Err(incan_frontend::checker_records::RecordAdapterFault::InvalidField(
                        error.to_string(),
                    ));
                }
            },
        };
        decoded_pages::remember(digest, generation, &page, encoded.len());
        match bound {
            Some(record) => Ok(Some(record)),
            None => self.bind_executable_scope(page).map(Some),
        }
    }

    /// Ask the selected Oven to stage peers affected by a reopened namespace. Missing peer-selection input needs no
    /// work; process and staging failures propagate.
    fn reopen_namespace_peers(
        &self,
        source: &str,
        changed: &std::collections::BTreeSet<String>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some(bakery) = &self.bakery else {
            return Ok(());
        };
        let snapshot = self.root.join(internal_models::reopen_selection_name());
        if !snapshot.try_exists().map_err(|error| PeerReopenError::Inspect {
            path: snapshot.clone(),
            source: error,
        })? {
            return Ok(());
        }
        let Some(oven) = incan_driver::invocation_inputs::peer_reader() else {
            return Ok(());
        };
        let temporary = self
            .reopened
            .get_or_init(|| {
                tempfile::Builder::new()
                    .prefix("incan-reopened-peers-")
                    .tempdir_in(incan_driver::invocation_inputs::temporary_root())
                    .map_err(Arc::new)
            })
            .as_ref()
            .map_err(|error| PeerReopenError::Directory(Arc::clone(error)))?;
        let _trace = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::reopen_namespace_peers", module = source).entered();
        let status = std::process::Command::new(oven)
            .arg("--internal-reopened-peers")
            .arg(bakery)
            .arg(&self.root)
            .arg(temporary.path())
            .arg(source)
            .args(changed)
            .status()
            .map_err(PeerReopenError::Start)?;
        if !status.success() {
            return Err(PeerReopenError::Refused {
                namespace: source.to_owned(),
                status,
            }
            .into());
        }
        Ok(())
    }

    /// Read the request's exact namespace selection on demand.
    fn read_namespace(
        &self,
        source: &str,
    ) -> Result<
        Option<incan_frontend::checker_records::GraphNamespaceRecord>,
        incan_frontend::checker_records::RecordAdapterFault,
    > {
        self.namespaces.read(&self.root, source)
    }

    /// Admit an unchanged namespace by the header the request offers beside its frame.
    fn read_namespace_header(
        &self,
        source: &str,
    ) -> Result<
        Option<incan_frontend::checker_records::GraphNamespaceAdmission>,
        incan_frontend::checker_records::RecordAdapterFault,
    > {
        self.namespaces.read_header(source)
    }

    /// Read the Loaf interfaces row offered beside a namespace selected by a key alone.
    fn read_namespace_loaf_interfaces(
        &self,
        source: &str,
    ) -> Result<Option<Vec<u8>>, incan_frontend::checker_records::RecordAdapterFault> {
        namespace_pages::read_loaf_interfaces(&self.root, source)
    }

    /// Bind preparation emission to the graph transport that can stage its selected companions.
    fn publishes_namespace_planning(&self) -> bool {
        self.namespaces.publishes_planning()
    }

    /// Pass one authenticated namespace and its executable witnesses to this request's namespace transport for
    /// publication.
    fn publish_namespace(
        &self,
        header: std::sync::Arc<incan_frontend::checker_records::GraphNamespaceHeader>,
        value: String,
        body_ir: internal_models_native::MappedView,
        executable_scopes: Vec<incan_frontend::checker_records::ExecutableScopeWitness>,
        tables: Option<incan_frontend::package_paths::AdoptedTables>,
        preparation: Option<internal_models_native::namespace_layout_records::NamespacePlanningProjection>,
    ) {
        self.namespaces
            .publish(header, value, body_ir, executable_scopes, tables, preparation);
    }

    /// Report whether this transport already retains the selected namespace for executable reuse.
    fn retains_namespace(&self, source: &str) -> bool {
        self.namespaces.retains(source)
    }

    /// Transfer reusable executable products from this body to the request's existing namespace retention state.
    fn retain_namespace(&self, source: &str, body: &mut BodyIrModule) {
        self.namespaces.retain(source, body);
    }

    /// Finish the request's namespace-retention phase through its existing transport owner.
    fn settle_namespace_retention(&self) {
        self.namespaces.settle();
    }
}

/// Read an exact bounded file through one descriptor. A changing read is refused before the codec sees its bytes.
fn read_checker_page(
    path: &Path,
    generation: Option<crate::native_search::FileGeneration>,
    limit: u64,
) -> Result<(Vec<u8>, Option<crate::native_search::FileGeneration>), incan_frontend::checker_records::RecordAdapterFault>
{
    use crate::native_search::FileGeneration;
    use incan_frontend::checker_records::RecordAdapterFault;
    use internal_models_bindings::FileStatus;
    use std::io::Read;
    let read_failed =
        |error| RecordAdapterFault::InvalidField(format!("cannot read graph body page {}: {error}", path.display()));
    let changed = || RecordAdapterFault::InvalidField("graph body page changed during its read".into());
    let mut file = std::fs::File::open(path).map_err(read_failed)?;
    let status = FileStatus::of_file(&file).map_err(read_failed)?;
    let length = status.size.cast_unsigned();
    if !status.regular || length > limit || FileGeneration::observe(&status) != generation {
        return Err(changed());
    }
    // The size only reserves capacity; a size past this host's range reserves none and the bounded read still runs.
    let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or_default());
    file.by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(read_failed)?;
    if recorded_length(bytes.len()) != length
        || FileGeneration::observe(&FileStatus::of_file(&file).map_err(read_failed)?) != generation
    {
        return Err(changed());
    }
    Ok((bytes, generation))
}

/// Bind the engine's keyed graph-record page directory without reading an aggregate inventory.
pub(super) fn read_graph_body_records(
    path: &Path,
    bakery: Option<PathBuf>,
    project_root: &Path,
    retain_namespaces: bool,
) -> Result<
    (
        incan_frontend::checker_records::GraphBodyRecords,
        Arc<namespace_pages::NamespacePages>,
    ),
    String,
> {
    if !path.is_dir() {
        return Err(format!(
            "graph body record pages are not a directory: {}",
            path.display()
        ));
    }
    let namespaces = Arc::new(namespace_pages::NamespacePages::open(
        path,
        bakery.as_deref(),
        project_root,
        retain_namespaces,
    )?);
    let records =
        incan_frontend::checker_records::GraphBodyRecords::from_source(std::sync::Arc::new(GraphBodyRecordPages {
            root: path.to_path_buf(),
            namespaces: Arc::clone(&namespaces),
            bakery,
            reopened: std::sync::OnceLock::new(),
        }));
    let records = records.with_signature_documentation(super::signature_documentation::selected(path)?);
    if path.join("ranked-source-edit.crumb").try_exists().map_err(|error| {
        format!(
            "cannot inspect {}: {error}",
            path.join("ranked-source-edit.crumb").display()
        )
    })? {
        return bind_contextual_rank(path, records).map(|records| (records, namespaces));
    }
    Ok((records, namespaces))
}

/// Bind a body-only edit and the exact namespace order the engine selected for it.
fn bind_contextual_rank(
    directory: &Path,
    records: incan_frontend::checker_records::GraphBodyRecords,
) -> Result<incan_frontend::checker_records::GraphBodyRecords, String> {
    let bounded = |name: &str| -> Result<Vec<u8>, String> {
        use std::io::Read;
        const LIMIT: u64 = 65_536;
        let mut bytes = Vec::new();
        std::fs::File::open(directory.join(name))
            .map_err(|error| format!("cannot open contextual ranked page {name}: {error}"))?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read contextual ranked page {name}: {error}"))?;
        if recorded_length(bytes.len()) > LIMIT {
            return Err(format!("contextual ranked page {name} exceeds its bound"));
        }
        Ok(bytes)
    };
    let demand = internal_models::decode_demand_page(&bounded("ranked-source-edit.crumb")?)?;
    let [owner, source]: [_; 2] = demand
        .keys
        .try_into()
        .map_err(|_| "contextual ranked edit requires one owner and its changed source")?;
    let name = owner
        .identity
        .split_once('|')
        .and_then(|(identity, _)| identity.strip_prefix("function:"))
        .and_then(|identity| identity.rsplit_once("::"))
        .map(|(_, name)| name);
    if owner.family != "ranked-source-edit"
        || owner.identity_profile != "incan.stable-declaration/1"
        || source.family != "owner-source"
        || source.identity_profile != "incan.source-projection/1"
        || source.origin != owner.origin
        || source.identity != owner.facet
        || name != Some(source.facet.as_str())
        || !owner.facet.ends_with(".incn")
        || Path::new(&owner.facet)
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("contextual ranked edit does not bind a project source owner".into());
    }
    let order = internal_models::decode_namespace_order(&bounded("ranked-source-order.crumb")?, &owner.origin)?;
    if order.evidence != owner.context || order.members.as_slice() != [owner.facet.as_str()] {
        return Err("contextual ranked edit does not match its namespace certificate".into());
    }
    Ok(records.for_contextual_ranked_owner(owner.identity, owner.facet, order.rank, order.evidence))
}

#[cfg(test)]
#[path = "graph_body_page_tests.rs"]
mod graph_body_page_tests;
