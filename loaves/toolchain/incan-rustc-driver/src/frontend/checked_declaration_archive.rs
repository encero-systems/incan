//! Transfer exact declaration records for checked owners without opening their executable spool.

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::Path;

use incan_frontend::typechecker::executable_frames::nominal_planning::decode_nominal_frames;
use incan_frontend::typechecker::executable_frames::{
    ExecutableScopeRecords, encode_graph_namespace_declarations, open_graph_executable_scope,
    restore_graph_namespace_declarations,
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

use super::checked_unit_spool::staged_path;
use super::namespace_pages::EXECUTABLE_NAMESPACE;

/// Authenticated location of the declaration record for one already leased authored module.
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckedDeclarationArchive {
    file_name: String,
    digest: [u8; 32],
    module: CompilerNodeId,
}

/// Existing Crumb declarations and scopes, with invocation-only authority kept outside the published codec.
#[derive(Serialize, Deserialize)]
struct DeclarationRecord<'a> {
    #[serde(borrow)]
    source: &'a str,
    #[serde(borrow)]
    declarations: &'a [u8],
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

    /// Rejoin only declaration metadata. The executable stays under its independently issued lease.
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

impl CheckedDeclarationArchive {
    /// Stage the module's declarations after its authored executable roles have their own authority.
    /// Inherited receiver templates remain owned by the selected dependency's executable records.
    pub(crate) fn stage(
        staging: &Path,
        source: &str,
        mut module: BodyIrModule,
        nominal: &[u8],
    ) -> Result<Self, String> {
        if !module.inherited_receiver_bodies.is_empty() {
            return Err("checked declaration archive requires separate authority for inherited receiver bodies".into());
        }
        if module.executable_roles().any(|(frame, _)| {
            !frame.block.stmts.is_empty() || !frame.scopes.is_empty() || !frame.panic_facts.is_empty()
        }) {
            return Err("checked declaration archive received an executable body".into());
        }
        let scopes = ExecutableScopeRecords::pack(source, &mut module).map_err(|why| why.to_string())?;
        let mut compiled_frames = Vec::new();
        for (position, callable) in module.loaf_callables.iter_mut().enumerate() {
            if let Some(mut frame) = callable.declaration_frame.take() {
                if !frame.block.stmts.is_empty() || frame.canonical.as_ref() != Some(&callable.canonical) {
                    return Err("checked declaration archive received an unbound compiled frame".into());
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
        let declarations = encode_graph_namespace_declarations(source, &mut module, &scopes.digests, &scopes.slots)
            .map_err(|why| why.to_string())?;
        let record = DeclarationRecord {
            source,
            declarations: &declarations,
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
            .prefix("declarations-")
            .suffix(".incnchecked")
            .tempfile_in(staging)
            .map_err(|why| why.to_string())?;
        let file_name = file
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("checked declarations have no staged file name")?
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

    /// Authenticate and reopen the same declaration record before lending it to the native producer.
    pub(crate) fn open(&self, staging: &Path) -> Result<(BodyIrModule, Vec<NominalFrameFacts>), String> {
        let bytes = std::fs::read(staged_path(staging, &self.file_name)?).map_err(|why| why.to_string())?;
        let observed: [u8; 32] = Sha256::digest(&bytes).into();
        if observed != self.digest {
            return Err("checked declaration archive differs from its issued receipt".into());
        }
        let record: DeclarationRecord<'_> = postcard::from_bytes(&bytes).map_err(|why| why.to_string())?;
        let reader = EXECUTABLE_NAMESPACE.as_ref().map_err(Clone::clone)?;
        let namespace = decode_prepared_checked_projection(reader, record.declarations)?;
        let mut module = restore_graph_namespace_declarations(namespace, record.source, |digest| {
            let scope = record
                .scopes
                .get(digest)
                .ok_or("checked declaration scope is missing")?;
            open_graph_executable_scope(scope, record.source, digest).map_err(|why| why.to_string())
        })?;
        if module.module_id != self.module || module.executable_roles().count() != record.owner_facts.len() {
            return Err("checked declaration archive changed its selected module or role roster".into());
        }
        for ((frame, role), (owner, authority)) in module.executable_roles_mut().zip(record.owner_facts) {
            if role.record_node(&frame.direct_call_id).as_ref() != &owner {
                return Err("checked declaration archive changed an executable owner".into());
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
