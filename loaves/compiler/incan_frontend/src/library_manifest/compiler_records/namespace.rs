//! Public namespace rows select exact checked exports and parent memberships.

use std::collections::HashMap;

use super::super::{ExportIdentity, LibraryIdentityGraph};
use super::{CompilerRecord, LibraryManifestError, RecordFamily};

/// One record per public namespace of the documentation-free `api`, named by its path: its members, its child modules
/// and the identities of the public paths directly under it, and what its parent publishes under its name, so a
/// consumer resolves an import of it from that record.
pub(super) fn namespace_records(
    api: &crate::api_metadata::CheckedApiMetadataPackage,
    graph: &LibraryIdentityGraph,
    package: &str,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    use internal_models_native::library_namespace_facts::{self, NamespaceMember, NamespaceRecord};

    let member = |member: &crate::api_metadata::CheckedApiPublicNamespaceMember| NamespaceMember {
        name: member.name.clone(),
        source_path: member.source_path.clone(),
    };
    let mut exports_by_parent = api
        .public_namespaces
        .iter()
        .map(|namespace| (namespace.path.as_slice(), Vec::new()))
        .collect::<HashMap<_, _>>();
    if exports_by_parent.is_empty() {
        return Ok(Vec::new());
    }
    for export in &graph.exports {
        if let [root, parent @ .., _] = export.public_path.as_slice()
            && root == package
            && let Some(exports) = exports_by_parent.get_mut(parent)
        {
            exports.push(export);
        }
    }
    let mut members_by_parent = HashMap::<&[String], HashMap<&str, Vec<_>>>::new();
    for namespace in &api.public_namespaces {
        members_by_parent.entry(&namespace.path).or_insert_with(|| {
            let mut members = HashMap::<&str, Vec<_>>::new();
            for binding in &namespace.members {
                members.entry(&binding.name).or_default().push(binding);
            }
            members
        });
    }
    let mut records = Vec::with_capacity(api.public_namespaces.len());
    for (index, namespace) in api.public_namespaces.iter().enumerate() {
        let identities = exports_by_parent
            .get(namespace.path.as_slice())
            .into_iter()
            .flatten()
            .copied()
            .map(namespace_export)
            .collect::<Result<Vec<_>, _>>()?;
        // A consumer importing from this namespace's parent reads this record alone. An existing parent can have no
        // matches for this namespace's spelling.
        let parent_members = namespace.path.split_last().and_then(|(name, parent)| {
            if parent.is_empty() {
                return None;
            }
            members_by_parent.get(parent).map(|bindings| {
                bindings
                    .get(name.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                    .map(member)
                    .collect()
            })
        });
        let value = library_namespace_facts::encode(NamespaceRecord {
            path: namespace.path.clone(),
            members: namespace.members.iter().map(member).collect(),
            child_modules: namespace.child_modules.clone(),
            identities,
            parent_members,
        })
        .map_err(LibraryManifestError::Serialize)?;
        records.push(CompilerRecord {
            family: RecordFamily::PublicNamespace,
            index,
            name: namespace.path.join("::"),
            value,
        });
    }
    Ok(records)
}

/// Bind one public export to its checked namespace record fields and versioned projection domain.
fn namespace_export(
    export: &ExportIdentity,
) -> Result<internal_models_native::library_namespace_facts::NamespaceExport, LibraryManifestError> {
    use super::super::{ExportIdentityKind, ExportIdentityProjection, PartialTargetKindExport};
    use internal_models_native::library_namespace_facts::{NamespaceExport, NamespaceProjection};

    let kind = match export.kind {
        ExportIdentityKind::Function => "function",
        ExportIdentityKind::Partial => "partial",
        ExportIdentityKind::Alias => "alias",
        ExportIdentityKind::TypeAlias => "type_alias",
        ExportIdentityKind::Model => "model",
        ExportIdentityKind::Class => "class",
        ExportIdentityKind::Trait => "trait",
        ExportIdentityKind::Enum => "enum",
        ExportIdentityKind::Newtype => "newtype",
        ExportIdentityKind::Const => "const",
        ExportIdentityKind::Static => "static",
    };
    let projection = match &export.projection {
        ExportIdentityProjection::Direct => NamespaceProjection::Direct,
        ExportIdentityProjection::Alias { target_path } => NamespaceProjection::Alias {
            target_path: target_path.clone(),
        },
        ExportIdentityProjection::Reexport { target_path } => NamespaceProjection::Reexport {
            target_path: target_path.clone(),
        },
        ExportIdentityProjection::Partial {
            target_path,
            target_kind,
        } => NamespaceProjection::Partial {
            target_path: target_path.clone(),
            target_kind: match target_kind {
                PartialTargetKindExport::Function => "function",
                PartialTargetKindExport::ModelConstructor => "model_constructor",
                PartialTargetKindExport::ClassConstructor => "class_constructor",
                PartialTargetKindExport::NewtypeConstructor => "newtype_constructor",
                PartialTargetKindExport::Partial => "partial",
                PartialTargetKindExport::Unknown => "unknown",
            },
        },
    };
    let canonical = export
        .canonical
        .as_ref()
        .map(|identity| {
            identity
                .hydrate()
                .ok_or_else(|| LibraryManifestError::Invalid("public namespace identity cannot hydrate".into()))
        })
        .transpose()?;
    Ok(NamespaceExport {
        public_name: export.public_name.clone(),
        public_path: export.public_path.clone(),
        source_path: export.source_path.clone(),
        kind,
        projection,
        canonical,
        source_signature: export.source_signature.as_ref().map(|value| value.as_str().to_owned()),
    })
}
