//! Transfer a checked fixture's module to its native test process.

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::{Component, Path, PathBuf};

use incan_frontend::typechecker::CheckedNamespaceError;
use incan_frontend::typechecker::executable_frames::nominal_planning::decode_nominal_frames;
use incan_frontend::typechecker::executable_frames::{
    ExecutableScopeRecords, ItemBytes, encode_graph_executable_namespace, open_graph_executable_scope,
    restore_graph_executable_namespace,
};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, NativeAttribute, RuntimeCallableBinding, TraitDefaultInstantiation, TraitTypeArgument,
};
use incan_semantics_core::wire_digest::WireDigest;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, IncanType};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use internal_models_native::namespace_rows::decode_prepared_checked_projection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::namespace_pages::EXECUTABLE_NAMESPACE;

/// Bind an archive name to its request-owned staging directory without following directory components.
fn staged_path(staging: &Path, name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    let mut components = path.components();
    if !matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err("checked module archive is outside its staging directory".into());
    }
    Ok(staging.join(path))
}

/// Authenticated location of the record of one checked module.
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckedModuleArchive {
    file_name: String,
    digest: [u8; 32],
    module: CompilerNodeId,
}

/// The graph's Crumb namespace and scopes, with invocation-only authority kept outside the published codec.
#[derive(Serialize, Deserialize)]
struct ModuleRecord<'a> {
    #[serde(borrow)]
    source: &'a str,
    #[serde(borrow)]
    namespace: &'a [u8],
    /// The namespace's items and the pages of its directory's lists, as the encoder wrote them.
    #[serde(borrow)]
    items: Vec<&'a [u8]>,
    #[serde(borrow)]
    scopes: BTreeMap<&'a str, &'a [u8]>,
    #[serde(borrow)]
    nominal: &'a [u8],
    entrypoints: Vec<CanonicalSymbolId>,
    published: Vec<CanonicalSymbolId>,
    runtime_bindings: Vec<RuntimeCallableBinding>,
    runtime_scopes: Vec<(String, Vec<String>)>,
    owner_facts: Vec<(CompilerNodeId, FrameAuthority)>,
    compiled_frames: Vec<(usize, Body, FrameAuthority)>,
}

/// Capabilities needed by this compiler invocation that a published Loaf deliberately omits.
#[derive(Serialize, Deserialize)]
struct FrameAuthority {
    nominal_bindings: Vec<TraitTypeArgument>,
    default_receiver: Option<(IncanType, Vec<TraitTypeArgument>)>,
    attributes: Vec<NativeAttribute>,
}

impl FrameAuthority {
    /// Move the invocation's declaration metadata out before the checked namespace codec omits it.
    fn take(frame: &mut Body) -> Self {
        Self {
            nominal_bindings: std::mem::take(&mut frame.nominal_instantiation),
            default_receiver: frame
                .trait_default_instantiation
                .take()
                .map(|scope| (scope.receiver_type, scope.arguments)),
            attributes: std::mem::take(&mut frame.native_attributes),
        }
    }

    /// Give the frame back the declaration metadata that the codec omits.
    fn restore(self, frame: &mut Body) {
        frame.nominal_instantiation = self.nominal_bindings;
        frame.trait_default_instantiation =
            self.default_receiver
                .map(|(receiver_type, arguments)| TraitDefaultInstantiation {
                    receiver_type,
                    arguments,
                });
        frame.native_attributes = self.attributes;
    }
}

impl CheckedModuleArchive {
    /// Stage the module's declarations and bodies.
    /// Inherited receiver templates remain owned by the selected dependency's executable records.
    pub(crate) fn stage(
        staging: &Path,
        source: &str,
        mut module: BodyIrModule,
        nominal: &[u8],
    ) -> Result<Self, String> {
        if !module.inherited_receiver_bodies.is_empty() {
            return Err("checked module archive requires separate authority for inherited receiver bodies".into());
        }
        let scopes = ExecutableScopeRecords::pack(source, &mut module, None).map_err(|why| why.to_string())?;
        let mut compiled_frames = Vec::new();
        for (position, callable) in module.loaf_callables.iter_mut().enumerate() {
            if let Some(mut frame) = callable.declaration_frame.take() {
                if !frame.block.stmts.is_empty() || frame.canonical.as_ref() != Some(&callable.canonical) {
                    return Err("checked module archive received an unbound compiled frame".into());
                }
                let authority = FrameAuthority::take(&mut frame);
                compiled_frames.push((position, *frame, authority));
            }
        }
        let owner_facts = module
            .executable_roles_mut()
            .map(|(frame, role)| {
                let owner = role.record_node(&frame.direct_call_id).into_owned();
                (owner, FrameAuthority::take(frame))
            })
            .collect();
        let namespace = encode_graph_executable_namespace(source, &mut module, &scopes.digests, &scopes.slots, None)
            .map_err(|why| why.to_string())?;
        let record = ModuleRecord {
            source,
            namespace: &namespace.directory,
            items: namespace.items.iter().map(Vec::as_slice).collect(),
            scopes: scopes
                .values
                .iter()
                .map(|(digest, bytes)| (digest.as_str(), bytes.as_slice()))
                .collect(),
            nominal,
            entrypoints: module.program_entrypoints,
            published: module.published_callables,
            runtime_bindings: module.runtime_callable_bindings,
            runtime_scopes: module.runtime_binding_scopes,
            owner_facts,
            compiled_frames,
        };
        let mut file = tempfile::Builder::new()
            .prefix("module-")
            .suffix(".incnchecked")
            .tempfile_in(staging)
            .map_err(|why| why.to_string())?;
        let file_name = file
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("checked module has no staged file name")?
            .to_owned();
        let digest = {
            let writer = WireDigest::new(BufWriter::new(file.as_file_mut()));
            let mut writer = postcard::to_io(&record, writer).map_err(|why| why.to_string())?;
            writer.flush().map_err(|why| why.to_string())?;
            writer.finish().1
        };
        file.keep().map_err(|why| why.to_string())?;
        Ok(Self {
            file_name,
            digest,
            module: module.module_id,
        })
    }

    /// Authenticate and reopen the same module before lending it to the native producer.
    pub(crate) fn open(&self, staging: &Path) -> Result<(BodyIrModule, Vec<NominalFrameFacts>), String> {
        let bytes = std::fs::read(staged_path(staging, &self.file_name)?).map_err(|why| why.to_string())?;
        let observed: [u8; 32] = Sha256::digest(&bytes).into();
        if observed != self.digest {
            return Err("checked module archive differs from its issued receipt".into());
        }
        let record: ModuleRecord<'_> = postcard::from_bytes(&bytes).map_err(|why| why.to_string())?;
        let reader = EXECUTABLE_NAMESPACE.as_ref().map_err(Clone::clone)?;
        let namespace = decode_prepared_checked_projection(reader, record.namespace)?;
        // A directory past one page of a list asks for its pages before its items, so items are found by digest.
        let stored: BTreeMap<String, &[u8]> = record
            .items
            .iter()
            .map(|item| (hex::encode(Sha256::digest(item)), *item))
            .collect();
        let items = |addresses: &[incan_frontend::typechecker::executable_frames::ExecutableItemAddress]| {
            addresses
                .iter()
                .map(|address| {
                    stored
                        .get(&address.digest)
                        .map(|item| ItemBytes::from(*item))
                        .ok_or_else(|| CheckedNamespaceError::Invalid("checked module items are missing".into()))
                })
                .collect()
        };
        let mut module = restore_graph_executable_namespace(namespace, record.source, items, |digest| {
            let scope = record
                .scopes
                .get(digest)
                .ok_or_else(|| CheckedNamespaceError::Invalid("checked module scope is missing".into()))?;
            open_graph_executable_scope(scope, record.source, digest)
        })
        .map_err(|why| why.to_string())?;
        if module.module_id != self.module || module.executable_roles().count() != record.owner_facts.len() {
            return Err("checked module archive changed its selected module or role roster".into());
        }
        for ((frame, role), (owner, authority)) in module.executable_roles_mut().zip(record.owner_facts) {
            if role.record_node(&frame.direct_call_id).as_ref() != &owner {
                return Err("checked module archive changed an executable owner".into());
            }
            authority.restore(frame);
        }
        for (position, mut frame, authority) in record.compiled_frames {
            let callable = module
                .loaf_callables
                .get_mut(position)
                .ok_or("compiled frame has no selected callable")?;
            if callable.declaration_frame.is_some() || frame.canonical.as_ref() != Some(&callable.canonical) {
                return Err("compiled frame disagrees with its selected declaration".into());
            }
            authority.restore(&mut frame);
            callable.declaration_frame = Some(Box::new(frame));
        }
        module.program_entrypoints = record.entrypoints;
        module.published_callables = record.published;
        module.runtime_callable_bindings = record.runtime_bindings;
        module.runtime_binding_scopes = record.runtime_scopes;
        Ok((module, decode_nominal_frames(record.nominal)?))
    }
}
