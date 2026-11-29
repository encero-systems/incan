//! A text constant an Incan caller binds to a local and later rebinds, and a reader constant it lends for `'static`.

/// The profile an Incan caller starts from.
pub const CHECKER_PROFILE: &str = "checker/1";

/// The functions an archive member reads its object through, like `ar_archive_writer`'s `ObjectReader`.
pub struct ObjectReader {
    /// Reports whether the bytes are an object file.
    pub is_object: fn(&[u8]) -> bool,
    /// Counts the object's bytes.
    pub byte_count: fn(&[u8]) -> usize,
}

/// Accepts bytes that start with the object marker.
fn is_object(bytes: &[u8]) -> bool {
    bytes.starts_with(b"object")
}

/// Counts the bytes.
fn byte_count(bytes: &[u8]) -> usize {
    bytes.len()
}

/// The default reader: a plain constant of function pointers, which rustc promotes for a `'static` borrow.
pub const DEFAULT_OBJECT_READER: ObjectReader = ObjectReader { is_object, byte_count };

/// One archive member: owned bytes and name, and a reader borrowed for the whole program.
pub struct ArchiveMember {
    bytes: Vec<u8>,
    reader: &'static ObjectReader,
    name: String,
}

impl ArchiveMember {
    /// Creates a member, as `ar_archive_writer::NewArchiveMember::new` does.
    pub fn new(bytes: Vec<u8>, reader: &'static ObjectReader, name: String) -> Self {
        Self { bytes, reader, name }
    }

    /// Describes the member through its reader.
    pub fn describe(&self) -> String {
        format!("{} {} {}", self.name, (self.reader.is_object)(&self.bytes), (self.reader.byte_count)(&self.bytes))
    }
}
