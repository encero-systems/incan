//! Member positions in one authenticated public namespace payload.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

use crate::library_manifest::ExportIdentity;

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

/// Positions into the shared decoded row. Only selected identities need to deserialize as Rust values.
pub(super) struct NamespaceDirectory {
    values: Arc<Vec<Value>>,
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
    pub(super) fn new(values: Arc<Vec<Value>>) -> Self {
        let members = index(values[0].get("members"), |row| row.get("name")?.as_str());
        let identities = index(values[0].get("identities"), |row| {
            row.get("public_path")?.as_array()?.last()?.as_str()
        });
        Self {
            values,
            members,
            identities,
        }
    }

    /// Restore the selected member path and identities from the same row, leaving other declarations decoded only
    /// in their shared record representation.
    pub(super) fn select(&self, package: &str, path: &[String], name: &str) -> NamespaceMemberSelection {
        let Some(positions) = self.members.get(name) else {
            return NamespaceMemberSelection::Absent;
        };
        let namespace = &self.values[0];
        let Some(source_path) = select_source_path(namespace, positions) else {
            return NamespaceMemberSelection::Unresolved;
        };
        let Some(identities) = namespace.get("identities").and_then(Value::as_array) else {
            return NamespaceMemberSelection::Unresolved;
        };
        let selected = self
            .identities
            .get(name)
            .into_iter()
            .flatten()
            .map(|&position| &identities[position])
            .filter(|row| public_path_matches(row, package, path, name))
            .map(ExportIdentity::deserialize)
            .collect::<Result<Vec<_>, _>>();
        match selected {
            Ok(identities) => NamespaceMemberSelection::Selected {
                source_path,
                identities,
            },
            Err(_) => NamespaceMemberSelection::Unresolved,
        }
    }
}

/// Index decoded row offsets by spelling, without retaining a second copy of row values.
fn index(rows: Option<&Value>, name: impl Fn(&Value) -> Option<&str>) -> HashMap<String, Vec<usize>> {
    let mut positions = HashMap::<String, Vec<usize>>::new();
    for (offset, row) in rows.and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let Some(name) = name(row) {
            if let Some(siblings) = positions.get_mut(name) {
                siblings.push(offset);
            } else {
                positions.insert(name.to_owned(), vec![offset]);
            }
        }
    }
    positions
}

/// Use the declaration only when every published candidate shares the same authored source.
fn select_source_path(namespace: &Value, positions: &[usize]) -> Option<Vec<String>> {
    let rows = namespace.get("members")?.as_array()?;
    let (&first, remaining) = positions.split_first()?;
    let source_path = rows[first].get("source_path")?;
    if remaining
        .iter()
        .any(|&position| rows[position].get("source_path") != Some(source_path))
    {
        return None;
    }
    Vec::<String>::deserialize(source_path).ok()
}

/// Keep exact package and namespace ownership when a record contains a namesake identity from another path.
fn public_path_matches(row: &Value, package: &str, path: &[String], name: &str) -> bool {
    let Some(segments) = row.get("public_path").and_then(Value::as_array) else {
        return false;
    };
    segments.iter().map(Value::as_str).eq(std::iter::once(package)
        .chain(path.iter().map(String::as_str))
        .chain(std::iter::once(name))
        .map(Some))
}
