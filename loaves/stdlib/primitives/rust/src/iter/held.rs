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

/// Retain a source owner while its cursor reads the original storage. The small boxed owner stays at one address;
/// the collection payload is neither moved nor copied. This internal #2426 ABI requires the compiler to prove that
/// a lent item cannot outlive the reader, and that neither reader nor item escapes its complete local lifetime.
pub fn retain_source<O: 'static, I: Iterator + 'static, F: FnOnce(&'static O) -> I>(
    owner: O,
    cursor: F,
) -> Generator<I::Item> {
    let owner = Box::new(owner);
    // SAFETY: this is the existing #2426 source-loan boundary. HeldCursor keeps the stable boxed owner and destroys
    // its iterator before releasing it. Checked source ownership prevents an item from outliving that reader.
    let source = unsafe { &*std::ptr::from_ref::<O>(&owner) };
    let iterator = cursor(source);
    Generator::new(HeldCursor {
        iterator: Some(iterator),
        owner: Some(owner),
    })
}
