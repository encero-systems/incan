//! Two reader constants and functions that keep a reader for the whole program.

use std::cell::Cell;

/// A reader of plain function pointers, which rustc promotes for a `'static` borrow.
pub struct ObjectReader {
    /// Reports whether the bytes are an object file.
    pub is_object: fn(&[u8]) -> bool,
}

/// Accepts any nonempty bytes.
fn is_object(bytes: &[u8]) -> bool {
    !bytes.is_empty()
}

/// The default promotable reader.
pub const DEFAULT_OBJECT_READER: ObjectReader = ObjectReader { is_object };

/// A reader that counts its reads; its interior mutability keeps rustc from promoting a borrow of it.
pub struct CountingReader {
    /// The reads so far.
    pub reads: Cell<u32>,
}

/// A fresh counting reader.
pub const COUNTING_READER: CountingReader = CountingReader { reads: Cell::new(0) };

/// Keeps a promotable reader for the whole program.
pub fn keep(reader: &'static ObjectReader) -> bool {
    (reader.is_object)(b"object")
}

/// Keeps a counting reader for the whole program.
pub fn keep_counting(reader: &'static CountingReader) -> bool {
    reader.reads.set(reader.reads.get() + 1);
    reader.reads.get() == 1
}
