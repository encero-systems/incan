//! Bounded, read-only primitive views that retain their mapping without copying mapped bytes.
//!
//! The owner anchor is explicit: dropping a mapping handle cannot unmap bytes still held by a view. This is not a
//! lexical borrow, and a caller retaining a view also retains the whole virtual mapping. The backing file must remain
//! immutable until the last handle or view is dropped; neither a read-only descriptor nor this anchor prevents an
//! unrelated process from truncating or modifying the inode. A view lends its bytes to native readers through
//! `AsRef<[u8]>`, so hashing or comparing mapped bytes needs no copy.

use std::fs::File;
use std::ops::Range;
use std::sync::Arc;

use memmap2::Mmap;

use crate::positions::int_length;

/// Immutable bytes retained by a mapped file or an owned in-memory object.
#[derive(Debug)]
enum ViewBacking {
    Mapped(Mmap),
    Owned(Vec<u8>),
}

impl ViewBacking {
    /// Borrow the complete immutable byte sequence independently of its placement.
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Mapped(mapping) => mapping,
            Self::Owned(bytes) => bytes,
        }
    }
}

/// A read-only mapping shared with its bounded views.
#[derive(Clone, Debug)]
pub struct MappedFile {
    backing: Arc<ViewBacking>,
}

impl MappedFile {
    /// Map an immutable file without reading its contents into an owned byte buffer.
    ///
    /// The backing inode must not be modified or truncated until this mapping and every view derived from it have been
    /// dropped; `std.primitives.fs` states this as the contract of `map_read`. Replacing the path with another inode
    /// does not change this mapping.
    ///
    /// Windows refuses to shorten the file or to write it anew while the mapping lives, whichever
    /// program does it, and to rename a folder that holds it. It refuses no write into the file, so the contract is the
    /// caller's there too. Replacing, renaming and removing the file work, and so does removing its folder.
    pub fn open(path: &str) -> Result<Self, String> {
        Self::map_open(&File::open(path).map_err(|error| error.to_string())?)
    }

    /// Map a file the caller already holds open, so the mapping reads exactly the inode that descriptor names and no
    /// second open, by path or through `/dev/fd`, is needed. The same immutability contract as [`MappedFile::open`]
    /// applies; the caller may close its descriptor afterwards, since the mapping keeps the pages itself.
    pub fn map_open(file: &File) -> Result<Self, String> {
        // SAFETY: the inode is not modified or truncated while any handle or view of this mapping lives. That is the
        // documented contract of every caller; the bakery store meets it because its objects are content-named and
        // never rewritten in place.
        let mapping = unsafe { Mmap::map(file) }.map_err(|error| error.to_string())?;
        if i64::try_from(mapping.len()).is_err() {
            return Err("mapping length exceeds the supported signed offset range".into());
        }
        Ok(Self {
            backing: Arc::new(ViewBacking::Mapped(mapping)),
        })
    }

    /// Anchor owned immutable bytes behind the same bounded-view contract as a file mapping.
    pub fn owned(bytes: Vec<u8>) -> Result<Self, String> {
        if i64::try_from(bytes.len()).is_err() {
            return Err("owned view length exceeds the supported signed offset range".into());
        }
        Ok(Self {
            backing: Arc::new(ViewBacking::Owned(bytes)),
        })
    }

    /// Borrow the complete immutable byte sequence.
    fn as_bytes(&self) -> &[u8] {
        self.backing.as_bytes()
    }

    /// The mapped byte length, representable by Incan's signed `int`.
    pub fn len(&self) -> i64 {
        int_length(self.as_bytes().len())
    }

    /// Whether the mapping has no bytes.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// Retain a bounded range without copying its contents or exposing an unanchored pointer.
    pub fn view(&self, offset: i64, length: i64) -> Option<MappedView> {
        let range = checked_range(self.as_bytes().len(), offset, length)?;
        Some(MappedView {
            backing: Arc::clone(&self.backing),
            range,
        })
    }
}

/// A zero-copy range with its own shared lifetime anchor, not an independently allocated byte buffer.
#[derive(Clone, Debug)]
pub struct MappedView {
    backing: Arc<ViewBacking>,
    range: Range<usize>,
}

impl MappedView {
    /// The view's length, not the size of its backing mapping.
    pub fn len(&self) -> i64 {
        int_length(self.range.len())
    }

    /// Whether this bounded view contains no bytes.
    pub fn is_empty(&self) -> bool {
        self.range.is_empty()
    }

    /// Borrow the view's bytes for no longer than the owner anchor is borrowed.
    pub fn as_bytes(&self) -> &[u8] {
        &self.backing.as_bytes()[self.range.clone()]
    }

    /// Slice relative to this view, retaining the same backing mapping and enforcing this view's bounds.
    pub fn slice(&self, offset: i64, length: i64) -> Option<Self> {
        let relative = checked_range(self.range.len(), offset, length)?;
        let start = self.range.start.checked_add(relative.start)?;
        let end = self.range.start.checked_add(relative.end)?;
        Some(Self {
            backing: Arc::clone(&self.backing),
            range: start..end,
        })
    }

    /// Explicitly copy the view into an independently owned byte buffer.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    /// Read a byte at a view-relative offset without allocating or copying a byte buffer.
    pub fn read_u8(&self, offset: i64) -> Option<u8> {
        let range = checked_range(self.range.len(), offset, 1)?;
        self.as_bytes().get(range.start).copied()
    }

    /// Read a signed byte at a view-relative offset.
    pub fn read_i8(&self, offset: i64) -> Option<i8> {
        Some(self.read_u8(offset)?.cast_signed())
    }

    /// Obtain a scalar's fixed-width bytes on the stack, without alignment assumptions or heap allocation.
    fn scalar<const N: usize>(&self, offset: i64) -> Option<[u8; N]> {
        let range = checked_range(self.range.len(), offset, i64::try_from(N).ok()?)?;
        self.as_bytes().get(range)?.try_into().ok()
    }
}

/// A view lends its bytes, in place, to native APIs that read `AsRef<[u8]>`.
impl AsRef<[u8]> for MappedView {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// Generate endian-specific scalar readers without unsafe native-structure casts.
macro_rules! little_endian {
    ($($method:ident: $scalar:ty),+ $(,)?) => {
        impl MappedView {
            $(
                #[doc = concat!("Read a little-endian `", stringify!($scalar), "` at a view-relative offset; return `None` outside the view.")]
                pub fn $method(&self, offset: i64) -> Option<$scalar> {
                    Some(<$scalar>::from_le_bytes(self.scalar(offset)?))
                }
            )+
        }
    };
}

little_endian! {
    read_u16_le: u16,
    read_u32_le: u32,
    read_u64_le: u64,
    read_i16_le: i16,
    read_i32_le: i32,
    read_i64_le: i64,
    read_f32_le: f32,
    read_f64_le: f64,
}

/// Reject negative, overflowing, or out-of-bounds ranges, permitting an empty range at the end.
fn checked_range(total: usize, offset: i64, length: i64) -> Option<Range<usize>> {
    let start = usize::try_from(offset).ok()?;
    let length = usize::try_from(length).ok()?;
    let end = start.checked_add(length)?;
    (end <= total).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::{Arc, MappedFile};
    use incan_stdlib_tempfile::NamedTempFile;
    use std::io::Write;

    /// Build one mapping over an immutable temporary file retained by the test.
    fn mapped(bytes: &[u8]) -> Result<(NamedTempFile, MappedFile), Box<dyn std::error::Error>> {
        let mut file = NamedTempFile::new()?;
        file.write_all(bytes)?;
        file.flush()?;
        let path = file.path().to_str().ok_or("test path is not UTF-8")?;
        // The test retains the file and never writes or truncates its inode after this call.
        let mapping = MappedFile::open(path)?;
        Ok((file, mapping))
    }

    /// A file mapped through the descriptor its caller holds reads that inode, even after its name names another file
    /// and the descriptor is closed.
    #[test]
    fn an_open_file_maps_the_inode_it_names() -> Result<(), Box<dyn std::error::Error>> {
        let directory = incan_stdlib_tempfile::tempdir()?;
        let path = directory.path().join("pack");
        std::fs::write(&path, b"first")?;
        let file = std::fs::File::open(&path)?;
        std::fs::remove_file(&path)?;
        std::fs::write(&path, b"second inode")?;
        let mapping = MappedFile::map_open(&file)?;
        drop(file);
        assert_eq!(mapping.as_bytes(), b"first");
        assert_eq!(mapping.len(), 5);
        Ok(())
    }

    /// While a file is mapped, Windows refuses to write it anew, to shorten it and to rename its folder. The file can
    /// be replaced by a rename, and its folder can be removed; the mapping keeps the old bytes throughout.
    #[cfg(windows)]
    #[test]
    fn a_mapped_file_is_replaced_and_removed_but_not_rewritten() -> Result<(), Box<dyn std::error::Error>> {
        /// `ERROR_ACCESS_DENIED` and `ERROR_USER_MAPPED_FILE`.
        const REFUSALS: [i32; 2] = [5, 1224];
        let directory = incan_stdlib_tempfile::tempdir()?;
        let folder = directory.path().join("folder");
        std::fs::create_dir(&folder)?;
        let (path, staged) = (folder.join("pack"), folder.join("staged"));
        std::fs::write(&path, "first")?;
        std::fs::write(&staged, "second")?;
        let mapping = MappedFile::open(path.to_str().ok_or("test path is not UTF-8")?)?;
        let shortened = std::fs::OpenOptions::new().write(true).open(&path)?.set_len(1);
        let refused = [
            (std::fs::write(&path, "again"), REFUSALS[1]),
            (std::fs::copy(&staged, &path).map(|_| ()), REFUSALS[1]),
            (shortened, REFUSALS[1]),
            (std::fs::rename(&folder, directory.path().join("moved")), REFUSALS[0]),
        ];
        for (step, code) in refused {
            assert_eq!(step.err().and_then(|error| error.raw_os_error()), Some(code));
        }
        std::fs::rename(&staged, &path)?;
        assert_eq!(std::fs::read(&path)?, b"second");
        assert_eq!(mapping.as_bytes(), b"first");
        // The replaced file has no name now, so what is mapped next is what the folder holds.
        let mapping = (
            mapping,
            MappedFile::open(path.to_str().ok_or("test path is not UTF-8")?)?,
        );
        std::fs::remove_dir_all(&folder)?;
        assert!(!folder.exists());
        assert_eq!(
            (mapping.0.as_bytes(), mapping.1.as_bytes()),
            (&b"first"[..], &b"second"[..])
        );
        Ok(())
    }

    /// Views share addresses and keep the mapping alive after the original handle and parent view are dropped.
    #[test]
    fn shared_backing_survives_handle_and_parent() -> Result<(), Box<dyn std::error::Error>> {
        let (_file, mapping) = mapped(b"0123456789")?;
        let weak = Arc::downgrade(&mapping.backing);
        let parent = mapping.view(2, 6).ok_or("missing parent")?;
        let child = parent.slice(1, 3).ok_or("missing child")?;
        assert!(Arc::ptr_eq(&mapping.backing, &child.backing));
        assert_eq!(child.as_bytes().as_ptr(), mapping.as_bytes()[3..].as_ptr());
        let lent: &[u8] = child.as_ref();
        assert_eq!(lent.as_ptr(), mapping.as_bytes()[3..].as_ptr());
        drop(mapping);
        drop(parent);
        assert_eq!(child.as_bytes(), b"345");
        assert!(weak.upgrade().is_some());
        drop(child);
        assert!(weak.upgrade().is_none());
        Ok(())
    }

    /// Owned objects share their anchor with bounded views and expose the same scalar operations as mappings.
    #[test]
    fn owned_backing_uses_the_mapped_view_contract() -> Result<(), Box<dyn std::error::Error>> {
        let mapping = MappedFile::owned(vec![0, 1, 2, 3, 4, 5, 6, 7, 8])?;
        let weak = Arc::downgrade(&mapping.backing);
        let view = mapping.view(1, 8).ok_or("missing owned view")?;
        assert_eq!(view.read_u64_le(0), Some(0x0807_0605_0403_0201));
        assert_eq!(view.slice(2, 3).ok_or("missing owned slice")?.to_bytes(), [3, 4, 5]);
        drop(mapping);
        assert!(weak.upgrade().is_some());
        drop(view);
        assert!(weak.upgrade().is_none());
        Ok(())
    }

    /// Slicing checks view-relative bounds, negative values and extreme signed offsets without overflow.
    #[test]
    fn bounded_ranges() -> Result<(), Box<dyn std::error::Error>> {
        let (_file, mapping) = mapped(b"0123456789")?;
        let view = mapping.view(2, 4).ok_or("missing view")?;
        assert_eq!(view.slice(4, 0).ok_or("missing empty view")?.len(), 0);
        for (offset, length) in [(-1, 0), (0, -1), (5, 0), (3, 2), (i64::MAX, 1), (1, i64::MAX)] {
            assert!(view.slice(offset, length).is_none());
        }
        assert!(mapping.view(i64::MAX, i64::MAX).is_none());
        assert_eq!(
            mapping.view(2, 4).map(|copied| copied.to_bytes()),
            Some(b"2345".to_vec())
        );
        Ok(())
    }

    /// Unaligned endian reads preserve unsigned high bits and signed/float values without widening the view.
    #[test]
    fn scalar_reads() -> Result<(), Box<dyn std::error::Error>> {
        let (_file, mapping) = mapped(&[0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 128, 63])?;
        let view = mapping.view(1, 12).ok_or("missing view")?;
        assert_eq!(view.read_u8(0), Some(u8::MAX));
        assert_eq!(view.read_i8(0), Some(-1));
        assert_eq!(view.read_u16_le(0), Some(u16::MAX));
        assert_eq!(view.read_u32_le(0), Some(u32::MAX));
        assert_eq!(view.read_u64_le(0), Some(u64::MAX));
        assert_eq!(view.read_i16_le(0), Some(-1));
        assert_eq!(view.read_i32_le(0), Some(-1));
        assert_eq!(view.read_i64_le(0), Some(-1));
        assert_eq!(view.read_f32_le(8), Some(1.0));
        assert!(view.read_u64_le(5).is_none());
        assert!(view.read_u8(-1).is_none());
        let (_double_file, double_mapping) = mapped(&1.5_f64.to_le_bytes())?;
        assert_eq!(
            double_mapping.view(0, 8).ok_or("missing double")?.read_f64_le(0),
            Some(1.5)
        );
        Ok(())
    }

    /// An empty file, which Windows itself refuses to map, is a mapping without bytes on every host.
    #[test]
    fn an_empty_file_is_mapped() -> Result<(), Box<dyn std::error::Error>> {
        let directory = incan_stdlib_tempfile::tempdir()?;
        let path = directory.path().join("empty");
        std::fs::write(&path, "")?;
        let mapped = MappedFile::open(path.to_str().ok_or("not Unicode")?)?;
        assert!(mapped.is_empty() && mapped.len() == 0);
        assert!(
            mapped
                .view(0, 0)
                .is_some_and(|view| view.is_empty() && view.read_u8(0).is_none())
        );
        assert!(mapped.view(0, 1).is_none());
        Ok(())
    }
}
