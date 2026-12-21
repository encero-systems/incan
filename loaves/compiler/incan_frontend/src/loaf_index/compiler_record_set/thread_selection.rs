//! Test-owned installed sets and their read logs. Each selection is scoped to the selecting thread.

use std::{cell::RefCell, marker::PhantomData, rc::Rc, sync::Arc};

use super::RecordSet;

/// The test's own set and the logical records read while its frame is selected.
struct Frame {
    set: Arc<RecordSet>,
    reads: Vec<String>,
}

thread_local! {
    static SELECTED: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// Lend the innermost test set without tying the consumer to a borrow of the thread-local slot.
pub(super) fn selected() -> Option<Arc<RecordSet>> {
    SELECTED.with(|frames| frames.borrow().last().map(|frame| Arc::clone(&frame.set)))
}

/// Select `set` for this thread until the returned guard drops.
pub(super) fn select(set: RecordSet) -> Selection {
    let set = Arc::new(set);
    SELECTED.with(|frames| {
        frames.borrow_mut().push(Frame {
            set: Arc::clone(&set),
            reads: Vec::new(),
        })
    });
    Selection(set, PhantomData)
}

/// Note a physical payload read against the currently selected fixture.
pub(super) fn note_read(key: &str) {
    SELECTED.with(|frames| {
        if let Some(frame) = frames.borrow_mut().last_mut() {
            frame.reads.push(key.to_owned());
        }
    });
}

/// Read evidence from the innermost active fixture in read order.
pub(super) fn read_keys() -> Vec<String> {
    SELECTED.with(|frames| {
        frames
            .borrow()
            .last()
            .map_or_else(Vec::new, |frame| frame.reads.clone())
    })
}

/// A fixture guard must stay on the thread whose installed selection it changes.
pub(super) struct Selection(pub Arc<RecordSet>, PhantomData<Rc<()>>);

impl Drop for Selection {
    /// Release this frame and expose its enclosing selection, if still active.
    fn drop(&mut self) {
        let _ = SELECTED.try_with(|frames| frames.borrow_mut().retain(|frame| !Arc::ptr_eq(&frame.set, &self.0)));
    }
}
