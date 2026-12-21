//! A library's export identities, with the lookups that a consumer makes for each imported member.

use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{CanonicalSymbolId, ExportIdentity};

/// The rows of a table in the order of one key. Rows with an equal key stay in table order.
type RowOrder = OnceLock<Box<[usize]>>;

/// Public export identities in graph order. Each lookup reads only the rows with its key, through a row order that the
/// first such lookup prepares. A change of the rows drops the prepared orders.
#[derive(Debug, Default)]
pub struct ExportIdentities {
    rows: Vec<ExportIdentity>,
    by_path: RowOrder,
    by_name: RowOrder,
    by_source: RowOrder,
    by_declaration_name: RowOrder,
}

impl ExportIdentities {
    /// The identities published at one exact package-visible path.
    pub(super) fn at_path(&self, public_path: &[String]) -> impl Iterator<Item = &ExportIdentity> {
        self.with_key(&self.by_path, |entry| entry.public_path.as_slice(), public_path)
    }

    /// The identities that the package root publishes under one name.
    pub(super) fn at_root(&self, name: &str) -> impl Iterator<Item = &ExportIdentity> {
        self.with_key(&self.by_name, |entry| entry.public_name.as_str(), name)
            .filter(|entry| entry.public_path.len() == 2)
    }

    /// The identities published from one source path.
    pub(super) fn from_source(&self, source_path: &[String]) -> impl Iterator<Item = &ExportIdentity> {
        self.with_key(&self.by_source, |entry| entry.source_path.as_slice(), source_path)
    }

    /// The identities whose declaration has one name.
    pub(super) fn declared_as(&self, name: &str) -> impl Iterator<Item = &ExportIdentity> {
        self.with_key(
            &self.by_declaration_name,
            |entry| {
                entry
                    .canonical
                    .as_ref()
                    .map_or("", |canonical| canonical.declaration_name.as_str())
            },
            name,
        )
    }

    /// The identities that publish one declaration, at whichever paths.
    pub(super) fn of_declaration<'a>(
        &'a self,
        declaration: &CanonicalSymbolId,
    ) -> impl Iterator<Item = &'a ExportIdentity> {
        self.declared_as(&declaration.declaration_name).filter(|entry| {
            entry
                .canonical
                .as_ref()
                .is_some_and(|canonical| canonical.represents(declaration))
        })
    }

    /// The rows whose `key` equals `wanted`, in table order, through the order of that key.
    fn with_key<'a, K: Ord + ?Sized>(
        &'a self,
        order: &'a RowOrder,
        key: fn(&ExportIdentity) -> &K,
        wanted: &K,
    ) -> impl Iterator<Item = &'a ExportIdentity> + use<'a, K> {
        let rows = &self.rows;
        let order = order.get_or_init(|| {
            let mut order: Box<[usize]> = (0..rows.len()).collect();
            order.sort_by(|&left, &right| key(&rows[left]).cmp(key(&rows[right])));
            order
        });
        let start = order.partition_point(|&row| key(&rows[row]) < wanted);
        let count = order[start..].partition_point(|&row| key(&rows[row]) == wanted);
        order[start..start + count].iter().map(|&row| &rows[row])
    }
}

impl From<Vec<ExportIdentity>> for ExportIdentities {
    fn from(rows: Vec<ExportIdentity>) -> Self {
        Self {
            rows,
            ..Self::default()
        }
    }
}

impl Deref for ExportIdentities {
    type Target = Vec<ExportIdentity>;

    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

impl DerefMut for ExportIdentities {
    /// The rows to change. The prepared orders hold positions, so they are dropped first.
    fn deref_mut(&mut self) -> &mut Self::Target {
        *self = Self::from(std::mem::take(&mut self.rows));
        &mut self.rows
    }
}

impl<'a> IntoIterator for &'a ExportIdentities {
    type Item = &'a ExportIdentity;
    type IntoIter = std::slice::Iter<'a, ExportIdentity>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

impl IntoIterator for ExportIdentities {
    type Item = ExportIdentity;
    type IntoIter = std::vec::IntoIter<ExportIdentity>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.into_iter()
    }
}

impl Clone for ExportIdentities {
    /// Copy the rows. A copy prepares its own orders when it answers lookups.
    fn clone(&self) -> Self {
        Self::from(self.rows.clone())
    }
}

impl PartialEq for ExportIdentities {
    /// Compare the rows. A prepared order is no part of the table's value.
    fn eq(&self, other: &Self) -> bool {
        self.rows == other.rows
    }
}

impl Eq for ExportIdentities {}

impl Serialize for ExportIdentities {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.rows.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ExportIdentities {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::from)
    }
}
