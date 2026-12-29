//! Retained sources use the existing #2426 erased borrowed-iterator ABI boundary.

use super::Generator;

/// The iterator dies before its source owner. Exhaustion also releases the owner, so a still-named empty generator
/// retains neither a static lock nor an unused source allocation.
struct HeldCursor<O, I> {
    iterator: Option<I>,
    owner: Option<Box<O>>,
}

impl<O, I: Iterator> Iterator for HeldCursor<O, I> {
    type Item = I::Item;

    /// Poll the original storage and destroy the iterator before releasing its source owner.
    fn next(&mut self) -> Option<Self::Item> {
        let value = self.iterator.as_mut()?.next();
        if value.is_none() {
            self.iterator.take();
            self.owner.take();
        }
        value
    }
}

/// A lifetime-generic walk whose items do not borrow its retained source.
///
/// The iterator may borrow `source`, but its item type is independent of that borrow. Implementations cannot retain
/// the source reference elsewhere or extend it to a static lifetime in safe Rust. Return-position `impl Iterator`
/// keeps the iterator family concrete without another allocation or dispatch per item.
///
/// ```compile_fail
/// use incan_std_primitives::iter::OwnedSourceWalk;
/// struct Escaping;
/// impl OwnedSourceWalk<String> for Escaping {
///     type Item = &'static str;
///     fn walk(source: &String) -> impl Iterator<Item = Self::Item> + '_ {
///         std::iter::once(source.as_str())
///     }
/// }
/// ```
///
/// A construction side effect cannot leak the source even when the items themselves are owned:
///
/// ```compile_fail,E0521
/// use incan_std_primitives::iter::OwnedSourceWalk;
/// thread_local! {
///     static ESCAPED: std::cell::Cell<Option<&'static String>> = const { std::cell::Cell::new(None) };
/// }
/// struct Leaking;
/// impl OwnedSourceWalk<String> for Leaking {
///     type Item = u8;
///     fn walk(source: &String) -> impl Iterator<Item = u8> + '_ {
///         ESCAPED.with(|slot| slot.set(Some(source)));
///         std::iter::empty()
///     }
/// }
/// ```
pub trait OwnedSourceWalk<O: 'static> {
    /// A value independent of the source loan; existing static references in the source may be copied unchanged.
    type Item: 'static;

    /// Borrow the source for this iterator's lifetime alone, yielding values independent of that lifetime.
    fn walk(source: &O) -> impl Iterator<Item = Self::Item> + '_;
}

/// Retain a stable source while a lifetime-generic strategy yields independent owned items.
///
/// Exhaustion or early drop releases the iterator before the source. Neither the strategy nor its items can leak a
/// borrow of that source through safe Rust; the iterator is erased only by the existing [`Generator`] allocation.
#[must_use]
pub fn retain_source_owned<O: 'static, W: OwnedSourceWalk<O>>(owner: O) -> Generator<W::Item> {
    // SAFETY: W::walk is generic over the source lifetime and its Item is independent of that lifetime. Only its
    // iterator can retain the borrow, and HeldCursor destroys that iterator before releasing the stable source.
    unsafe { retain_source(owner, W::walk) }
}

/// Retain a source owner while its cursor lends the original storage. The small boxed owner stays at one address;
/// the collection payload is neither moved nor copied. Exhaustion and early drop release the owner.
///
/// Use [`retain_source_owned`] when items do not borrow the source.
///
/// # Safety
///
/// Neither `cursor` nor its iterator may let the extended source reference, or any reference derived from it,
/// escape except through the iterator and its yielded items. No such reference may be used after the generator is
/// dropped or exhausted, including through an adapter, a retained item, or a side effect of construction. The caller
/// must enforce this source loan; the static lifetime in the Rust signature does not establish it.
///
/// ```compile_fail,E0133
/// let escaped = {
///     let mut cursor = incan_std_primitives::iter::retain_source(
///         String::from("x"),
///         |source| std::iter::once(source.as_str()),
///     );
///     cursor.poll()
/// };
/// let _ = escaped.map(str::len);
/// ```
#[must_use]
pub unsafe fn retain_source<O: 'static, I: Iterator + 'static, F: FnOnce(&'static O) -> I>(
    owner: O,
    cursor: F,
) -> Generator<I::Item> {
    let owner = Box::new(owner);
    // SAFETY: HeldCursor retains the stable boxed owner and drops its iterator first. The caller guarantees that
    // neither construction nor yielded references use the extended loan after that owner is released.
    let source = unsafe { &*std::ptr::from_ref::<O>(&owner) };
    let iterator = cursor(source);
    Generator::new(HeldCursor {
        iterator: Some(iterator),
        owner: Some(owner),
    })
}

#[cfg(test)]
mod tests {
    use super::{OwnedSourceWalk, retain_source, retain_source_owned};
    use std::cell::Cell;
    use std::rc::Rc;

    /// Track the exact release of the source allocation, without copying its payload.
    struct Source {
        text: String,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for Source {
        /// Count the owner's release, including exhaustion and construction unwind.
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    struct Bytes;

    impl OwnedSourceWalk<Source> for Bytes {
        type Item = u8;

        /// Borrow the string iterator while yielding independent copied bytes.
        fn walk(source: &Source) -> impl Iterator<Item = u8> + '_ {
            source.text.bytes()
        }
    }

    /// Both item kinds release on exhaustion, early drop and construction unwind, and owned items may escape.
    #[test]
    fn retained_sources_release_in_order() -> Result<(), Box<dyn std::error::Error>> {
        // ---- Owned items remain independent when the cursor releases its source ----
        let drops = Rc::new(Cell::new(0));
        let source = || Source {
            text: "x".into(),
            drops: Rc::clone(&drops),
        };
        let mut owned = retain_source_owned::<_, Bytes>(source());
        let byte = owned.poll().ok_or("missing owned byte")?;
        assert_eq!(drops.get(), 0);
        assert_eq!(owned.poll(), None);
        assert_eq!(drops.get(), 1);
        assert_eq!(byte, b'x', "owned items remain usable after exhaustion");
        assert_eq!(owned.poll(), None);
        drop(owned);
        assert_eq!(drops.get(), 1);
        let mut owned = retain_source_owned::<_, Bytes>(source());
        assert_eq!(owned.poll(), Some(b'x'));
        drop(owned);
        assert_eq!(drops.get(), 2);

        // ---- Borrowed items are used only inside the caller-proven source loan ----
        // SAFETY: each lent item is used only before this cursor's next poll or drop.
        let mut borrowed = unsafe { retain_source(source(), |source| std::iter::once(source.text.as_str())) };
        assert_eq!(borrowed.poll(), Some("x"));
        assert_eq!(drops.get(), 2);
        assert_eq!(borrowed.poll(), None);
        assert_eq!(drops.get(), 3);
        assert_eq!(borrowed.poll(), None);
        drop(borrowed);
        // SAFETY: no item or construction reference escapes this cursor.
        let mut borrowed = unsafe { retain_source(source(), |source| std::iter::once(source.text.as_str())) };
        assert_eq!(borrowed.poll(), Some("x"));
        drop(borrowed);
        assert_eq!(drops.get(), 4);
        // ---- Construction unwind releases the source even before a cursor exists ----
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: construction retains no reference when it unwinds.
            let _cursor = unsafe {
                retain_source(source(), |_| -> std::iter::Empty<&str> {
                    std::panic::resume_unwind(Box::new("construction"))
                })
            };
        }));
        assert!(result.is_err());
        assert_eq!(drops.get(), 5);
        Ok(())
    }
}
