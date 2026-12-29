//! Current family-schema admission at an explicit library handoff; earlier payloads are never read.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::{DirectoryProfile, FactSetReceipt, SharedSchema, directory_header, shared_schema};
#[cfg(test)]
use super::{read_directory_table, read_symbols};
use crate::library_fact_families::RecordFamily;

/// The schema boundary distinguishes a form miss from invalid current framing without decoding any row.
pub(super) enum SchemaAdmission {
    /// Current family schemas and the remaining ranges owned by the ordinary archive reader.
    Current(Vec<SharedSchema>),
    /// No row is usable by this reader; direct explicit opens retain the original admission diagnostic.
    Absent(String),
}

impl SchemaAdmission {
    /// Whether this descriptor may cross into the reading compiler without new producer work.
    pub(super) fn is_current(&self) -> bool {
        matches!(self, Self::Current(..))
    }

    /// Require current rows for an explicit archive read, preserving its detailed schema diagnostic.
    pub(super) fn require_current(self) -> Result<Vec<SharedSchema>, String> {
        match self {
            Self::Current(schemas) => Ok(schemas),
            Self::Absent(reason) => Err(reason),
        }
    }
}

/// Whether a publication has the exact family forms this compiler writes. A missing publication or different schema
/// is absent. An unreadable receipt also supplies no publication evidence; malformed directory framing remains an
/// error. This reads the bounded schema prefix and receipt, never record values or unrelated directory tables, and
/// does not install a decoder for a predecessor envelope.
pub fn publication_is_current(manifest: &Path) -> io::Result<bool> {
    let records = manifest.with_extension(super::FACT_SET_EXTENSION);
    let file = match File::open(&records) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                super::invalid(&records, &error.to_string()),
            ));
        }
    };
    let receipt_path = manifest.with_extension("incnfacts");
    if !receipt_path.is_file() {
        return Ok(false);
    }
    let receipt = match FactSetReceipt::read_path(&receipt_path) {
        Ok(receipt) => receipt,
        Err(_) => return Ok(false),
    };
    FormDirectory::open(file)?.is_current(Some(&receipt.signature_atlas))
}

/// The bounded schema prefix of one open publication. Unneeded identity, signature and range tables are never read.
struct FormDirectory {
    file: File,
    end: u64,
}

impl FormDirectory {
    /// Locate the bounded directory by its footer, without loading its record ranges or payloads.
    fn open(mut file: File) -> io::Result<Self> {
        let end = file
            .metadata()?
            .len()
            .checked_sub(super::INDEX_LENGTH_BYTES)
            .ok_or_else(|| io::Error::other("missing library directory footer"))?;
        file.seek(SeekFrom::Start(end))?;
        let mut footer = [0; 8];
        file.read_exact(&mut footer)?;
        let length = u64::from_le_bytes(footer);
        let start = end
            .checked_sub(length)
            .filter(|_| length <= super::MAX_INDEX_BYTES)
            .ok_or_else(|| io::Error::other("invalid library directory extent"))?;
        file.seek(SeekFrom::Start(start))?;
        Ok(Self { file, end })
    }

    /// Read the format, kind names and registered hashes once; seek past every other directory field.
    fn is_current(mut self, locator: Option<&str>) -> io::Result<bool> {
        let mut header = vec![0; super::CONTRACT_DIRECTORY_VERSION.len()];
        self.file.read_exact(&mut header)?;
        if [
            super::CONTRACT_DIRECTORY_VERSION,
            super::LEGACY_EXTENTS_DIRECTORY_VERSION,
            super::SHARED_EXTENTS_DIRECTORY_VERSION,
        ]
        .contains(&header.as_slice())
        {
            let mut flags = [0];
            self.file.read_exact(&mut flags)?;
            header.extend(flags);
        }
        let (profile, _, _) = directory_header(&header, locator).map_err(io::Error::other)?;
        let kinds = self.kinds()?;
        self.skip_table()?;
        if profile.shared_implementations() {
            self.skip_table()?;
        }
        let remaining = self
            .end
            .checked_sub(self.file.stream_position()?)
            .ok_or_else(|| io::Error::other("library schemas extend beyond the directory"))?;
        let mut bounded = self.file.take(remaining);
        read_schemas(&kinds, &mut bounded, profile)
            .map(|admission| admission.is_current())
            .map_err(io::Error::other)
    }

    /// Read the extent of the next length-prefixed table and require it to stay inside the admitted directory.
    fn extent(&mut self) -> io::Result<u64> {
        let mut bytes = [0; 8];
        self.file.read_exact(&mut bytes)?;
        let length = u64::from_le_bytes(bytes);
        self.file
            .stream_position()?
            .checked_add(length)
            .filter(|end| *end <= self.end)
            .ok_or_else(|| io::Error::other("library table extends beyond the directory"))?;
        Ok(length)
    }

    /// Decode only the small family-name table; declaration identities are unrelated to form selection.
    fn kinds(&mut self) -> io::Result<Vec<String>> {
        let length = usize::try_from(self.extent()?).map_err(io::Error::other)?;
        let mut bytes = vec![0; length];
        self.file.read_exact(&mut bytes)?;
        super::decode_library_symbols(&bytes).map_err(io::Error::other)
    }

    /// Skip one unrelated table by its checked extent without copying or decoding its bytes.
    fn skip_table(&mut self) -> io::Result<()> {
        let length = self.extent()?;
        let end = self
            .file
            .stream_position()?
            .checked_add(length)
            .ok_or_else(|| io::Error::other("library table extent overflows"))?;
        self.file.seek(SeekFrom::Start(end))?;
        Ok(())
    }
}

/// Inspect only the directory's family schemas. Identity and signature tables are skipped by their bounded extents;
/// the ordinary archive reader owns their full validation when it admits a current publication.
#[cfg(test)]
pub(super) fn directory_is_current(bytes: &[u8], locator: Option<&str>) -> Result<bool, String> {
    let (profile, data, _) = directory_header(bytes, locator)?;
    let (kinds, data) = read_symbols(data)?;
    let (_, data) = read_directory_table(data)?;
    let mut schemas = if profile.shared_implementations() {
        read_directory_table(data)?.1
    } else {
        data
    };
    Ok(read_schemas(&kinds, &mut schemas, profile)?.is_current())
}

/// Authenticate the stored typed and generic schemas against their registered hashes before admitting any ranges.
pub(super) fn read_schemas(
    kinds: &[String],
    data: &mut impl Read,
    profile: DirectoryProfile,
) -> Result<SchemaAdmission, String> {
    let mut schemas = Vec::with_capacity(kinds.len());
    let mut generic_seen = false;
    for name in kinds {
        let Some(family) = RecordFamily::ALL.into_iter().find(|kind| kind.as_str() == name) else {
            return Ok(SchemaAdmission::Absent(format!("unknown library fact kind `{name}`")));
        };
        let expected = shared_schema(family, profile)?;
        schemas.push(expected);
        let Some(digest) = expected.directory_hash(profile, &mut generic_seen)? else {
            continue;
        };
        let mut bytes = [0; 32];
        let actual = bytes
            .get_mut(..digest.len())
            .ok_or("library schema digest exceeds its fixed width")?;
        data.read_exact(actual)
            .map_err(|_| format!("incomplete schema for library fact kind `{name}`"))?;
        if actual != digest {
            return Ok(SchemaAdmission::Absent(format!(
                "unknown schema for library fact kind `{name}`: recorded {}, expected {}",
                super::hexlify(actual),
                super::hexlify(digest),
            )));
        }
    }
    Ok(SchemaAdmission::Current(schemas))
}
