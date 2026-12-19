//! Transfer the exact graph addresses selected for an authored checked namespace.

use std::collections::{BTreeMap, btree_map::Entry};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_frontend::body_ir::CallRebindings;
use incan_frontend::typechecker::executable_frames::nominal_planning::decode_nominal_frames;
use incan_lowering::RecordedLayouts;
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::BodyIrModule;
use internal_models_native::namespace_layout_records::NamespaceLayoutRecord;
use internal_models_native::namespace_references::{
    NamespaceReference, decode_namespace_references, encode_namespace_references, namespace_key, namespace_layout_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::graph_scope_access::GraphScopeAccess;
use super::namespace_admission::FrameAccess;
use super::namespace_executable::{ExecutableNamespaceRoster, NamespaceExecutableFrames};
use super::namespace_layout_pages::{SelectedPlanning, admit_layout_witnesses, admit_layouts, needs_layouts};
use super::namespace_preparation::SelectedExecutable;
use super::native_checked_ranges::CheckedRanges;

/// A checked request's scope and companion locations, transferred independently of its executable spool.
#[derive(Serialize, Deserialize)]
pub(super) struct NamespaceLeases {
    request: PathBuf,
    bakery: Option<PathBuf>,
    modules: BTreeMap<CompilerNodeId, ModulePlanningLease>,
    scopes: BTreeMap<(String, String), StagedScope>,
}

/// One selected executable scope in the worker's digest-named range exchange.
#[derive(Serialize, Deserialize)]
struct StagedScope {
    origin: String,
    segment: String,
    frame_digest: [u8; 32],
    length: i64,
    inline_value: bool,
}

impl StagedScope {
    /// Retain the exchange file and the digest kind selected for its full inline extent.
    fn select(reference: internal_models::NamespaceReference) -> Result<((String, String), Self), String> {
        let frame_digest = reference
            .frame_digest
            .try_into()
            .map_err(|_| "checked executable scope has no complete frame digest")?;
        Ok((
            (reference.key.identity, reference.value_digest),
            Self {
                origin: reference.key.origin,
                segment: reference.segment,
                frame_digest,
                length: reference.length,
                inline_value: reference.inline_value,
            },
        ))
    }

    /// Reopen the exchanged file at offset zero with its original digest rule.
    fn reference(self, address: &(String, String)) -> Result<internal_models::NamespaceReference, String> {
        let key = internal_models::executable_scope_key(&self.origin, &address.0, &address.1)?;
        Ok(internal_models::NamespaceReference {
            key,
            segment: self.segment,
            offset: 0,
            length: self.length,
            frame_digest: self.frame_digest.to_vec(),
            value_digest: address.1.clone(),
            inline_value: self.inline_value,
        })
    }
}

impl NamespaceLeases {
    /// Keep the checked graph anchor while its worker prepares the module roster for native compilation.
    pub(super) fn issued_by(scopes: &GraphScopeAccess) -> Self {
        let (request, bakery) = scopes.selection();
        Self {
            request: request.to_owned(),
            bakery: bakery.map(PathBuf::from),
            modules: BTreeMap::new(),
            scopes: BTreeMap::new(),
        }
    }

    /// Record the one planning companion that the checker selected for this module.
    pub(super) fn record(&mut self, lease: ModulePlanningLease) -> Result<(), String> {
        let Entry::Vacant(slot) = self.modules.entry(lease.module().clone()) else {
            return Err("checked namespace lease duplicates a module's planning companion".into());
        };
        slot.insert(lease);
        Ok(())
    }

    /// Associate the exact companions with their reopened checked declarations and share one scope reader.
    pub(super) fn install(
        mut self,
        modules: &[BodyIrModule],
        layouts: &mut RecordedLayouts,
        exchange: Option<(&Path, &Path)>,
    ) -> Result<(), String> {
        let (access, scopes) = self.readers(exchange.map(|(_, ranges)| ranges))?;
        for module in modules {
            let Some(selected) = self.modules.remove(&module.module_id) else {
                continue;
            };
            match selected {
                ModulePlanningLease::Authored(companion) => {
                    companion.reopen(Some(module), layouts, exchange.map(|(staging, _)| staging))?
                }
                ModulePlanningLease::Published(lease) => {
                    let access = access
                        .as_ref()
                        .ok_or("selected native namespace has no Bakery frame reader")?;
                    lease.reopen(Some(module), access, &scopes, layouts)?;
                }
            }
        }
        if !self.modules.is_empty() {
            return Err("checked namespace lease has no selected module".into());
        }
        Ok(())
    }

    /// Attach detached readers to their settled owner identities without recreating the checked declarations.
    pub(super) fn install_prepared(
        mut self,
        staging: &Path,
        ranges: &Path,
        layouts: &mut RecordedLayouts,
    ) -> Result<(), String> {
        let (access, scopes) = self.readers(Some(ranges))?;
        for lease in self.modules.into_values() {
            match lease {
                ModulePlanningLease::Authored(companion) => companion.reopen(None, layouts, Some(staging))?,
                ModulePlanningLease::Published(lease) => {
                    let access = access.as_ref().ok_or("prepared namespace has no staged range reader")?;
                    lease.reopen(None, access, &scopes, layouts)?;
                }
            }
        }
        Ok(())
    }

    /// Rebind every selected graph range while the preparing compiler still owns its snapshot.
    pub(super) fn stage(&mut self, staging: &Path, ranges: &mut CheckedRanges) -> Result<(), String> {
        for (position, lease) in self.modules.values_mut().enumerate() {
            match lease {
                ModulePlanningLease::Authored(companion) => companion.stage(staging, position)?,
                ModulePlanningLease::Published(lease) => {
                    let bakery = self
                        .bakery
                        .as_deref()
                        .ok_or("checked namespace frame has no Bakery locator")?;
                    for reference in lease.stage(bakery, ranges)? {
                        let (address, scope) = StagedScope::select(reference)?;
                        self.scopes.entry(address).or_insert(scope);
                    }
                }
            }
        }
        self.request.clear();
        self.bakery = None;
        Ok(())
    }

    /// The governed reader can only bind exchanged ranges. A fresh ordinary reader can use the original lease.
    fn readers(&mut self, ranges: Option<&Path>) -> Result<(Option<FrameAccess>, Arc<GraphScopeAccess>), String> {
        if let Some(root) = ranges {
            if !self.request.as_os_str().is_empty() || self.bakery.is_some() {
                return Err("governed namespace receipt retains an original graph locator".into());
            }
            let root = root.to_str().ok_or("staged checked range root is not UTF-8")?;
            let access = FrameAccess::new(root, None);
            let scopes = std::mem::take(&mut self.scopes)
                .into_iter()
                .map(|(address, scope)| {
                    let reference = scope.reference(&address)?;
                    Ok((address, reference))
                })
                .collect::<Result<_, String>>()?;
            return Ok((Some(access.clone()), Arc::new(GraphScopeAccess::staged(access, scopes))));
        }
        let access = self
            .bakery
            .as_deref()
            .and_then(Path::to_str)
            .map(|bakery| FrameAccess::new(bakery, None));
        Ok((
            access,
            Arc::new(GraphScopeAccess::new(&self.request, self.bakery.as_deref())),
        ))
    }

    /// Whether the module's existing companion supplies its declaration facts instead of the local declaration archive.
    pub(super) fn contains(&self, module: &CompilerNodeId) -> bool {
        self.modules.contains_key(module)
    }
}

/// A new request-owned companion or a body and companion already selected from the durable Bakery graph.
#[derive(Serialize, Deserialize)]
pub(super) enum ModulePlanningLease {
    Authored(AuthoredNamespaceCompanion),
    Published(NamespaceLease),
}

impl ModulePlanningLease {
    /// Lend the checked module to which this exact record belongs.
    fn module(&self) -> &CompilerNodeId {
        match self {
            Self::Authored(companion) => &companion.module,
            Self::Published(lease) => &lease.module,
        }
    }
}

/// The immutable typed layout companion freshly written by this request's checker.
#[derive(Serialize, Deserialize)]
pub(super) struct AuthoredNamespaceCompanion {
    module: CompilerNodeId,
    path: PathBuf,
    namespace: String,
    revision: String,
}

impl AuthoredNamespaceCompanion {
    /// Keep the issued file address and the same digests the resident declaration producer recorded.
    pub(super) fn new(module: CompilerNodeId, path: PathBuf, namespace: String, revision: String) -> Self {
        Self {
            module,
            path,
            namespace,
            revision,
        }
    }

    /// Restore the produced witnesses without reconstructing the checked statements that supplied them.
    fn reopen(
        self,
        module: Option<&BodyIrModule>,
        layouts: &mut RecordedLayouts,
        staging: Option<&Path>,
    ) -> Result<(), String> {
        const BOUND: u64 = 64 * 1024 * 1024;
        let input = match staging {
            Some(root) => {
                let name = self
                    .path
                    .to_str()
                    .ok_or("staged namespace companion has no file name")?;
                std::fs::File::open(super::checked_unit_spool::staged_path(root, name)?)
            }
            None => std::fs::File::open(&self.path),
        }
        .map_err(|why| why.to_string())?;
        let mut bytes = Vec::new();
        input
            .take(BOUND + 1)
            .read_to_end(&mut bytes)
            .map_err(|why| why.to_string())?;
        if crate::byte_lengths::recorded_length(bytes.len()) > BOUND
            || hex::encode(Sha256::digest(&bytes)) != self.revision
        {
            return Err("authored namespace companion differs from its native receipt".into());
        }
        let record = NamespaceLayoutRecord::open_owned(bytes, &self.namespace)?;
        if let Some(module) = module.filter(|module| needs_layouts(module)) {
            admit_layout_witnesses(module, &record.layouts()?, layouts);
        }
        let nominals = record.nominal_frames()?;
        let facts = if nominals.0.as_bytes().is_empty() {
            Vec::new()
        } else {
            decode_nominal_frames(nominals.0.as_bytes())?
        };
        layouts.record_plan_frames(self.module.path(), record.owned_frames()?, facts, self.revision)
    }

    /// Lend the immutable authored companion by link so the original graph publication retains its bytes.
    fn stage(&mut self, staging: &Path, position: usize) -> Result<(), String> {
        let name = format!("native-namespace-{position:08}");
        std::fs::hard_link(&self.path, staging.join(&name)).map_err(|why| why.to_string())?;
        self.path = PathBuf::from(name);
        Ok(())
    }
}

/// A checked module's selected namespace and planning companion. The underlying body remains in its Bakery segment.
#[derive(Serialize, Deserialize)]
pub(super) struct NamespaceLease {
    module: CompilerNodeId,
    namespace: Vec<u8>,
    companion: Vec<u8>,
    #[serde(with = "shared_roster")]
    executable: Option<Arc<ExecutableNamespaceRoster>>,
    rebindings: CallRebindings,
    #[serde(skip)]
    planning: Option<Arc<SelectedPlanning>>,
}

/// Carry the selected frame directory by reference from the preparing compiler.
mod shared_roster {
    use super::{Arc, Deserialize, ExecutableNamespaceRoster, Serialize};

    /// Encode the shared position table without copying its canonical keys.
    pub(super) fn serialize<S: serde::Serializer>(
        value: &Option<Arc<ExecutableNamespaceRoster>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_deref().serialize(serializer)
    }

    /// Give the receiving executable source ownership of the one decoded position table.
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Arc<ExecutableNamespaceRoster>>, D::Error> {
        Option::<ExecutableNamespaceRoster>::deserialize(deserializer).map(|value| value.map(Arc::new))
    }
}

impl NamespaceLease {
    /// Record the selections the checker already admitted, using the existing typed frame-address format.
    pub(super) fn issue(
        module: &BodyIrModule,
        namespace: &NamespaceReference,
        companion: &Arc<SelectedPlanning>,
        executable: Option<&NamespaceExecutableFrames>,
        rebindings: &CallRebindings,
    ) -> Result<Self, String> {
        Ok(Self {
            module: module.module_id.clone(),
            namespace: encode_namespace_references(std::slice::from_ref(namespace))?,
            companion: encode_namespace_references(std::slice::from_ref(companion.address()))?,
            executable: executable.map(NamespaceExecutableFrames::roster),
            rebindings: rebindings.clone(),
            planning: Some(Arc::clone(companion)),
        })
    }

    /// Resolve scope addresses and relocate selected immutable extents without opening an executable.
    fn stage(
        &mut self,
        bakery: &Path,
        ranges: &mut CheckedRanges,
    ) -> Result<Vec<internal_models::NamespaceReference>, String> {
        let planning = self
            .planning
            .take()
            .ok_or("the selected planning companion is no longer held")?;
        let scopes = planning
            .scope_extents()?
            .into_iter()
            .map(|reference| ranges.namespace(bakery, reference))
            .collect::<Result<_, _>>()?;
        let companion = ranges.namespace(bakery, planning.address().clone())?;
        self.companion = encode_namespace_references(&[super::namespace_pages::frame_reference(&companion)])?;
        if self.executable.is_some() {
            let mut selected = internal_models::decode_namespace_references(&self.namespace)?;
            let namespace = selected
                .pop()
                .filter(|_| selected.is_empty())
                .ok_or("checked namespace has no unique address")?;
            let namespace = ranges.namespace(bakery, namespace)?;
            self.namespace = encode_namespace_references(&[super::namespace_pages::frame_reference(&namespace)])?;
        }
        Ok(scopes)
    }

    /// Install the selected planning and executable readers against the same checked module in the native process.
    /// This authenticates neither body bytes nor executable scopes until their actual readers request them.
    pub(super) fn reopen(
        self,
        module: Option<&BodyIrModule>,
        access: &FrameAccess,
        scopes: &Arc<GraphScopeAccess>,
        layouts: &mut RecordedLayouts,
    ) -> Result<(), String> {
        if module.is_some_and(|module| self.module != module.module_id) {
            return Err("leased namespace disagrees with its checked module".into());
        }
        let namespace = only_address(&self.namespace)?;
        let companion = only_address(&self.companion)?;
        let origin = &namespace.key.origin;
        let source = &namespace.key.identity;
        if namespace.key != namespace_key(origin, source) || companion.key != namespace_layout_key(origin, source) {
            return Err("leased namespace and planning companion have different checked origins".into());
        }
        let planning = Arc::new(SelectedPlanning::select(
            companion,
            &namespace,
            access.clone(),
            Arc::clone(scopes),
        ));
        if let Some(module) = module.filter(|module| needs_layouts(module)) {
            admit_layouts(module, &planning, layouts)?;
        }
        let rebindings = Arc::new(self.rebindings);
        layouts.select_plan_frames(self.module.path(), planning.clone(), Arc::clone(&rebindings))?;
        if let Some(executable) = self.executable {
            let frames =
                NamespaceExecutableFrames::from_roster(namespace, access.clone(), Arc::clone(scopes), executable);
            layouts.select_executable(
                self.module.path().to_owned(),
                Arc::new(SelectedExecutable {
                    frames,
                    planning,
                    rebindings,
                }),
            )?;
        }
        Ok(())
    }
}

/// Restore the one pinned graph address granted to this record.
fn only_address(encoded: &[u8]) -> Result<NamespaceReference, String> {
    let rows = decode_namespace_references(encoded)?;
    let [address] =
        <[NamespaceReference; 1]>::try_from(rows).map_err(|_| "namespace lease requires one pinned address")?;
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::{CheckedRanges, NamespaceReference, StagedScope, encode_namespace_references};
    use crate::frontend::namespace_pages::frame_reference;
    use incan_worker_host_native::{namespace_frame_reader, read_namespace_frame};
    use internal_models_bindings::Value;
    use internal_models_native::{
        KEY_TYPE, ModelField, encode_graph_row, integer, key_value, model_description, required_value,
    };
    use sha2::{Digest, Sha256};

    /// Write the released six-field page without going through the current writer.
    fn legacy_page(reference: &NamespaceReference) -> Result<Vec<u8>, String> {
        let row = b"nsrefs\x00";
        let storage = format!("list<tuple<{KEY_TYPE},string,i64,i64,binary,string>>");
        let description = model_description(
            row,
            "incan.compiler.namespace-references/1",
            &[ModelField::new(b"frames", "frames", &storage)],
        );
        let frame = Value::Tuple(vec![
            key_value(&reference.key),
            Value::Text(reference.segment.clone()),
            integer(reference.offset),
            integer(reference.length),
            Value::Binary(reference.frame_digest.clone()),
            Value::Text(reference.value_digest.clone()),
        ]);
        encode_graph_row(
            row,
            &description,
            vec![required_value(b"frames", Value::List(vec![frame]))],
        )
    }

    /// The ordinary adapter and the serialized governed lease must authenticate the same digest extent for each wire
    /// version.
    #[test]
    fn namespace_digest_kind_survives_the_governed_range() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let root_name = root.path().to_str().ok_or("test range root is not UTF-8")?;
        let segments = root.path().join("segments");
        std::fs::create_dir(&segments)?;
        let payload = b"selected namespace bytes";
        let value_digest = hex::encode(Sha256::digest(payload));
        for inline_value in [false, true] {
            let module = if inline_value {
                "src/value.incn"
            } else {
                "src/frame.incn"
            };
            let key = internal_models_native::namespace_key("project", module);
            let reference = NamespaceReference {
                key,
                segment: "ab".repeat(32),
                offset: 0,
                length: 4096,
                frame_digest: Sha256::digest(payload).to_vec(),
                value_digest: value_digest.clone(),
                inline_value,
            };
            let wire = if inline_value {
                encode_namespace_references(std::slice::from_ref(&reference))?
            } else {
                legacy_page(&reference)?
            };
            let mut offered = internal_models::decode_namespace_references(&wire)?;
            let mut offered = offered.pop().ok_or("missing selected fixture frame")?;
            assert_eq!(frame_reference(&offered).inline_value, inline_value);

            // A selected scope uses the same range carrier and a key that includes the owning source.
            offered.key =
                internal_models::executable_scope_key(&reference.key.origin, &reference.key.identity, &value_digest)?;
            let encoded_key = internal_models::encode_record_key(&offered.key)?;
            let mut frame = u64::try_from(encoded_key.len())?.to_le_bytes().to_vec();
            frame.extend_from_slice(encoded_key.as_bytes());
            frame.extend_from_slice(payload);
            offered.length = i64::try_from(frame.len())?;
            if !inline_value {
                offered.frame_digest = Sha256::digest(&frame).to_vec();
            }
            let mut ranges = CheckedRanges::default();
            if inline_value {
                let mut other = offered.clone();
                other.key = internal_models::executable_scope_key(
                    &reference.key.origin,
                    &"src/other.incn".to_owned(),
                    &value_digest,
                )?;
                let other = CheckedRanges::default().namespace(root.path(), other)?;
                let same = CheckedRanges::default().namespace(root.path(), offered.clone())?;
                assert_ne!(
                    same.segment, other.segment,
                    "equal values still have different frame keys"
                );
            }
            let relocated = ranges.namespace(root.path(), offered)?;
            let range_dir = root.path().join(if inline_value { "value" } else { "frame" });
            std::fs::create_dir(&range_dir)?;
            ranges.write(&range_dir)?;
            let inventory = std::fs::read_to_string(range_dir.join("checked-ranges.list"))?;
            let fields: Vec<_> = inventory.trim_end().split('\t').collect();
            assert_eq!(fields[3], hex::encode(&relocated.frame_digest));
            assert_eq!(fields[4], relocated.segment);
            assert_eq!(fields[5], if inline_value { "inline-value" } else { "frame" });
            if inline_value {
                assert_ne!(
                    fields[3], fields[4],
                    "a value digest alone cannot name a complete keyed frame"
                );
                assert_eq!(fields[6], hex::encode(encoded_key));
            }
            std::fs::write(segments.join(format!("{}.seg", relocated.segment)), frame)?;
            let (address, scope) = StagedScope::select(relocated)?;
            let serialized = postcard::to_allocvec(&scope)?;
            let reopened: StagedScope = postcard::from_bytes(&serialized)?;
            let reopened = frame_reference(&reopened.reference(&address)?);
            assert_eq!(reopened.inline_value, inline_value);
            let view = read_namespace_frame(&mut namespace_frame_reader(root_name), &reopened)?;
            assert_eq!(view.0.as_bytes(), payload);
            if inline_value {
                let lost_kind = NamespaceReference {
                    inline_value: false,
                    ..reopened
                };
                let refusal = read_namespace_frame(&mut namespace_frame_reader(root_name), &lost_kind).err();
                assert!(refusal.is_some_and(|reason| reason.contains("frame does not match its digest")));
            }
        }
        Ok(())
    }
}
