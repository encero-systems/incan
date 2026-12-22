//! Publish authored default documentation from the same declaration frames used by native lowering.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use incan_frontend::ParsedModule;
use incan_frontend::library_manifest::{CanonicalIdentityExport, LibraryManifest};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::encode_checked_declaration_property;

/// Attach default expressions to their public declaration identity while the checked body and original text coexist.
pub(super) fn publish(manifest: &mut LibraryManifest, modules: &[ParsedModule], bodies: &[BodyIrModule]) {
    let mut documented = BTreeMap::new();
    for (module, lowered) in modules.iter().zip(bodies) {
        for body in &lowered.bodies {
            if let Some(identity) = &body.canonical {
                let docs = incan_lowering::default_parameter_docs(body, &module.source);
                if !docs.is_empty() {
                    documented.insert(identity, docs);
                }
            }
        }
    }
    if documented.is_empty() {
        return;
    }
    let exported = manifest
        .contract_metadata
        .identity_graph
        .exports
        .iter()
        .filter_map(|export| export.canonical.as_ref()?.hydrate())
        .collect::<BTreeSet<_>>();
    manifest.contract_metadata.caller_default_docs = documented
        .into_iter()
        .filter(|(identity, _)| exported.contains(*identity))
        .map(|(identity, docs)| (encode_checked_declaration_property(identity), docs))
        .collect();
}

/// An alias shares its declaration's documentation. An older publication can omit presentation metadata.
pub(super) fn get<'a>(docs: &'a BTreeMap<String, Vec<String>>, anchor: &CanonicalIdentityExport) -> &'a [String] {
    if docs.is_empty() {
        return &[];
    }
    anchor
        .hydrate()
        .and_then(|identity| docs.get(&encode_checked_declaration_property(&identity)))
        .map_or(&[], Vec::as_slice)
}

/// Escape authored text as Rust doc attributes so expressions cannot change the generated signature or body.
pub(super) fn attributes(docs: &[String]) -> String {
    let mut source = String::new();
    for doc in docs {
        let _ = writeln!(source, "#[doc = {doc:?}]");
    }
    source
}
