//! Bounds and independently authenticates exact signature cells in a packed standard-Loaf publication.

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use internal_models_bindings::{MappedView, Value, complete_view, map_immutable_file};
use sha2::{Digest, Sha256};

use crate::graph_crumb_fields::MAX_GRAPH_RECORD_BYTES;
use crate::library_declaration_index::{append_pages, decode_unsigned, unsigned, visit_pages};
use crate::library_declaration_rows::archive::SignatureSelection;

const SELECTOR: &[u8] = b"libext\0";
const MODEL: &str = "incan.library.signature_extents/1";
const FIELDS: &str = "list<tuple<u64,u64,binary>>";
const MAX_ARENA_BYTES: u64 = 512 * 1024 * 1024;

/// The pack owns this file for all standard archives at the same installed `loaves` root.
pub const SIGNATURE_EXTENTS_FILE: &str = ".signature-cells.crumb";

/// A checked row selects the digest and bounded size of one exact stored cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Extent {
    start: u64,
    length: u64,
    digest: [u8; 32],
}

/// Own the shared data until the packing transaction has written the last archive directory.
pub struct SignatureExtentWriter {
    file: File,
    known: BTreeMap<[u8; 32], Extent>,
    comparison: Vec<u8>,
    end: u64,
}

impl SignatureExtentWriter {
    /// Start a new atlas inside the private pack stage, never inside an admitted generation.
    pub fn create(root: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(root.join(SIGNATURE_EXTENTS_FILE))?;
        Ok(Self {
            file,
            known: BTreeMap::new(),
            comparison: Vec::new(),
            end: 0,
        })
    }

    /// Retain the selected bytes once. A digest hit is only a comparison candidate.
    pub(super) fn select(&mut self, cell: &[u8]) -> Result<Extent, String> {
        let length = u64::try_from(cell.len()).map_err(|error| error.to_string())?;
        let digest = Sha256::digest(cell).into();
        if let Some(extent) = self.known.get(&digest).copied() {
            if extent.length != length {
                return Err("shared signature digest has differing lengths".into());
            }
            self.comparison.resize(cell.len(), 0);
            self.file.seek(SeekFrom::Start(extent.start)).map_err(message)?;
            self.file.read_exact(&mut self.comparison).map_err(message)?;
            if self.comparison != cell {
                return Err("shared signature digest has differing bytes".into());
            }
            return Ok(extent);
        }
        let next = self
            .end
            .checked_add(length)
            .filter(|end| *end <= MAX_ARENA_BYTES)
            .ok_or("shared signature publication exceeds its byte limit")?;
        self.file.seek(SeekFrom::Start(self.end)).map_err(message)?;
        self.file.write_all(cell).map_err(message)?;
        let extent = Extent {
            start: self.end,
            length,
            digest,
        };
        self.known.insert(digest, extent);
        self.end = next;
        Ok(extent)
    }

    /// Finish the pack's shared file before any reader can select its recorded ranges.
    pub fn finish(self) -> io::Result<()> {
        let mut permissions = self.file.metadata()?.permissions();
        permissions.set_readonly(true);
        self.file.set_permissions(permissions)?;
        self.file.sync_all()
    }
}

/// Convert the IO error at the typed transport's byte ownership boundary.
fn message(error: io::Error) -> String {
    error.to_string()
}

/// Write a typed directory of extents in the archive's signature-slot order.
pub(super) fn encode(extents: &[Extent]) -> Result<Vec<u8>, String> {
    let values = extents.iter().map(|extent| {
        Ok(Value::Tuple(vec![
            unsigned(extent.start),
            unsigned(extent.length),
            Value::Binary(extent.digest.to_vec()),
        ]))
    });
    let mut encoded = Vec::new();
    append_pages(SELECTOR, MODEL, FIELDS, values, &mut encoded)?;
    Ok(encoded)
}

/// The directory authenticates this exact table. The mapped data is opened only on first signature selection.
pub(super) struct MappedExtents {
    path: PathBuf,
    extents: Vec<SelectedExtent>,
    mapping: OnceCell<MappedView>,
}

/// One directory extent whose successful digest check is scoped to the owning immutable mapping.
struct SelectedExtent {
    address: Extent,
    verified: Cell<bool>,
}

impl SelectedExtent {
    /// Begin with the admitted address and defer reading its bytes until selection.
    fn new(address: Extent) -> Self {
        Self {
            address,
            verified: Cell::new(false),
        }
    }

    /// Borrow the exact admitted bounds, authenticating the bytes on their first successful selection.
    fn bytes<'a>(&self, mapping: &'a MappedView) -> Result<&'a [u8], String> {
        let Extent { start, length, digest } = self.address;
        let start = usize::try_from(start).map_err(|error| error.to_string())?;
        let length = usize::try_from(length).map_err(|error| error.to_string())?;
        let end = start.checked_add(length).ok_or("shared signature extent overflow")?;
        let selected = mapping
            .0
            .as_bytes()
            .get(start..end)
            .ok_or("shared signature extent exceeds its publication")?;
        if !self.verified.get() {
            if <[u8; 32]>::from(Sha256::digest(selected)) != digest {
                return Err("selected shared signature extent differs from its digest".into());
            }
            self.verified.set(true);
        }
        Ok(selected)
    }
}

impl MappedExtents {
    /// Bind an external table only from the fixed standard-Loaf profile and its installation's Loaf root.
    pub(super) fn open(archive: &Path, table: &[u8]) -> Result<Self, String> {
        let mut extents = Vec::new();
        visit_pages(SELECTOR, MODEL, FIELDS, table, |value| {
            let Value::Tuple(fields) = value else {
                return Err("invalid shared signature extent".into());
            };
            let Ok([start, length, Value::Binary(digest)]) = <[Value; 3]>::try_from(fields) else {
                return Err("invalid shared signature extent fields".into());
            };
            let start = decode_unsigned(start)?;
            let length = decode_unsigned(length)?;
            if length == 0
                || length > MAX_GRAPH_RECORD_BYTES as u64
                || start.checked_add(length).is_none_or(|end| end > MAX_ARENA_BYTES)
            {
                return Err("shared signature extent exceeds its byte limit".into());
            }
            let digest = digest.try_into().map_err(|_| "invalid shared signature digest width")?;
            extents.push(SelectedExtent::new(Extent { start, length, digest }));
            Ok(())
        })?;
        let mut bounds = BTreeSet::new();
        if extents.is_empty()
            || extents
                .iter()
                .any(|extent| !bounds.insert((extent.address.start, extent.address.length)))
        {
            return Err("missing or repeated shared signature extent".into());
        }
        let profile = archive.parent().ok_or("shared signature archive has no profile")?;
        let root = profile
            .ancestors()
            .nth(2)
            .filter(|root| root.file_name().is_some_and(|name| name == "loaves"))
            .ok_or("shared signature archive is outside the standard Loaf publication")?;
        if !profile
            .file_name()
            .is_some_and(|name| matches!(name.to_str(), Some("debug" | "release")))
        {
            return Err("shared signature archive has an unrecognized profile".into());
        }
        Ok(Self {
            path: root.join(SIGNATURE_EXTENTS_FILE),
            extents,
            mapping: OnceCell::new(),
        })
    }

    /// Map the pinned atlas without reading unrelated extents.
    fn open_mapping(&self) -> Result<MappedView, String> {
        let path = self.path.to_str().ok_or("shared signature path is not UTF-8")?;
        let backing = map_immutable_file(&path.to_owned()).map_err(|error| format!("{path}: {error}"))?;
        complete_view(&backing).ok_or("shared signature publication has no mapped view".into())
    }
}

impl SignatureSelection for MappedExtents {
    /// Authenticate a selected cell before its enclosing record restores the logical row and checks its revision.
    fn select(&self, slot: usize) -> Result<&[u8], String> {
        let extent = self.extents.get(slot).ok_or("unknown archived signature extent")?;
        if self.mapping.get().is_none() {
            let _ = self.mapping.set(self.open_mapping()?);
        }
        let mapping = self.mapping.get().ok_or("missing selected signature publication")?;
        extent.bytes(mapping)
    }
}

#[cfg(test)]
mod tests {
    use super::{Extent, MappedExtents, SelectedExtent, SignatureSelection, complete_view};
    use sha2::{Digest, Sha256};

    /// Successful selection stays with its immutable mapping. A different extent needs its own proof.
    #[test]
    fn selected_extent_reuses_success_and_keeps_refusals_unverified() -> Result<(), String> {
        let owner = internal_models_bindings::mapped_bytes(&b"goodbad"[..].to_vec())?;
        let mapping = complete_view(&owner).ok_or("missing test view")?;
        let set = MappedExtents {
            path: std::path::PathBuf::new(),
            extents: vec![
                SelectedExtent::new(Extent {
                    start: 0,
                    length: 4,
                    digest: Sha256::digest(b"good").into(),
                }),
                SelectedExtent::new(Extent {
                    start: 4,
                    length: 3,
                    digest: Sha256::digest(b"old").into(),
                }),
            ],
            mapping: std::cell::OnceCell::from(mapping),
        };
        assert!(!set.extents[0].verified.get());
        assert_eq!(set.select(0)?, b"good");
        assert!(set.extents[0].verified.get());
        assert_eq!(set.select(0)?, b"good");
        assert!(set.select(1).is_err());
        assert!(!set.extents[1].verified.get());
        Ok(())
    }
}

impl std::fmt::Debug for MappedExtents {
    /// Report the admitted selector extent count without opening the mapped data.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MappedExtents")
            .field("path", &self.path)
            .field("extents", &self.extents.len())
            .finish()
    }
}
