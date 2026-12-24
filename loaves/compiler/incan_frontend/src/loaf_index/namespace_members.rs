//! Member positions in one authenticated public namespace payload.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::api_metadata::CheckedApiPublicNamespaceMember;
use crate::library_manifest::ExportIdentity;

/// The admitted public namespace and the export identities published at its selected path.
#[derive(Debug, Deserialize, Serialize)]
pub struct PublicNamespaceRecord {
    /// Path within the producer Loaf.
    pub path: Vec<String>,
    /// Public member declarations in materialization order.
    #[serde(default)]
    pub members: Vec<CheckedApiPublicNamespaceMember>,
    /// Immediate public child namespaces.
    #[serde(default)]
    pub child_modules: Vec<String>,
    /// Directly exposed identities in publication order, when the producer supplied identity evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identities: Option<Vec<ExportIdentity>>,
    /// The parent's exact matches for this namespace's own spelling, when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_members: Option<Vec<CheckedApiPublicNamespaceMember>>,
}

/// The namespace's evidence about a single public spelling.
pub(crate) enum NamespaceMemberSelection {
    /// The installed row cannot settle the spelling.
    Unresolved,
    /// The installed row proves the spelling has no declaration in this namespace.
    Absent,
    /// All selected declarations agree on the source path, with identities in publication order.
    Selected {
        source_path: Vec<String>,
        identities: Vec<ExportIdentity>,
    },
}

/// Positions into the shared typed row, indexed once for repeated member and identity selection.
pub(super) struct NamespaceDirectory {
    record: Arc<PublicNamespaceRecord>,
    members: HashMap<String, Vec<usize>>,
    identities: HashMap<String, Vec<usize>>,
}

impl std::fmt::Debug for NamespaceDirectory {
    /// Describe the indexed shape without displaying the admitted payload.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NamespaceDirectory")
            .field("member_names", &self.members.len())
            .field("identity_names", &self.identities.len())
            .finish()
    }
}

impl NamespaceDirectory {
    /// Index each published member and identity once, preserving the row order within each spelling.
    pub(super) fn new(record: Arc<PublicNamespaceRecord>) -> Self {
        let members = index(record.members.iter().map(|member| Some(member.name.as_str())));
        let identities = index(
            record
                .identities
                .iter()
                .flatten()
                .map(|identity| identity.public_path.last().map(String::as_str)),
        );
        Self {
            record,
            members,
            identities,
        }
    }

    /// Borrow the typed fields of this spelling and transfer only the selected declarations to the consumer.
    pub(super) fn select(&self, package: &str, path: &[String], name: &str) -> NamespaceMemberSelection {
        let Some(positions) = self.members.get(name) else {
            return NamespaceMemberSelection::Absent;
        };
        let Some((&first, remaining)) = positions.split_first() else {
            return NamespaceMemberSelection::Unresolved;
        };
        let source_path = &self.record.members[first].source_path;
        if remaining
            .iter()
            .any(|&position| self.record.members[position].source_path != *source_path)
        {
            return NamespaceMemberSelection::Unresolved;
        }
        let Some(exports) = &self.record.identities else {
            return NamespaceMemberSelection::Unresolved;
        };
        let identities = self
            .identities
            .get(name)
            .into_iter()
            .flatten()
            .map(|&position| &exports[position])
            .filter(|identity| public_path_matches(&identity.public_path, package, path, name))
            .cloned()
            .collect();
        NamespaceMemberSelection::Selected {
            source_path: source_path.clone(),
            identities,
        }
    }
}

/// Index row offsets by spelling without retaining a second copy of the row values.
fn index<'a>(names: impl Iterator<Item = Option<&'a str>>) -> HashMap<String, Vec<usize>> {
    let mut positions = HashMap::<String, Vec<usize>>::new();
    for (offset, name) in names.enumerate() {
        if let Some(name) = name {
            if let Some(siblings) = positions.get_mut(name) {
                siblings.push(offset);
            } else {
                positions.insert(name.to_owned(), vec![offset]);
            }
        }
    }
    positions
}

/// Keep exact package and namespace ownership when a record contains a namesake from another path.
fn public_path_matches(public: &[String], package: &str, path: &[String], name: &str) -> bool {
    public.iter().map(String::as_str).eq(std::iter::once(package)
        .chain(path.iter().map(String::as_str))
        .chain(std::iter::once(name)))
}
