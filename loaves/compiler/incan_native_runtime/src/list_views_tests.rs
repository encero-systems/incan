//! Borrowed and owning selections share bounds, indexing and error semantics, with copies only at ownership.

use std::cell::Cell;
use std::rc::Rc;

use crate::{borrow_list_slice, length_list_slice, slice_list_view};

/// A clone records one element copy; sharing the counter itself never copies its payload.
struct Counted(Rc<Cell<usize>>);

impl Clone for Counted {
    /// Record the element copy at the owned selection boundary.
    fn clone(&self) -> Self {
        self.0.set(self.0.get() + 1);
        Self(Rc::clone(&self.0))
    }
}

/// Borrowed selections accept non-Clone elements, match owning bounds and errors, and clone no elements at either size.
#[test]
fn borrowed_list_selections_preserve_values_without_copies() -> Result<(), Box<dyn std::error::Error>> {
    struct NonClone(i64);
    let values = [NonClone(10), NonClone(20), NonClone(30), NonClone(40)];
    let selected = borrow_list_slice(&values, false, 0, false, 0, true, -1);
    assert_eq!(selected.get(-1).0, 10);
    assert_eq!(selected.get(0).0, 40);
    assert_eq!(
        selected.iter().map(|value| value.0).collect::<Vec<_>>(),
        [40, 30, 20, 10]
    );
    for size in [0, 1, 4, 10, 1_000] {
        let values = (0..size).collect::<Vec<i64>>();
        for start in [None, Some(-10), Some(-1), Some(0), Some(2), Some(10)] {
            for end in [None, Some(-10), Some(-1), Some(0), Some(3), Some(10)] {
                for step in [None, Some(-3), Some(-1), Some(1), Some(2), Some(7)] {
                    let bounds = (
                        start.is_some(),
                        start.unwrap_or(0),
                        end.is_some(),
                        end.unwrap_or(0),
                        step.is_some(),
                        step.unwrap_or(0),
                    );
                    let (hs, s, he, e, ht, t) = bounds;
                    let view = borrow_list_slice(&values, hs, s, he, e, ht, t);
                    let owned = slice_list_view(&values, hs, s, he, e, ht, t);
                    assert_eq!(view.iter().copied().collect::<Vec<_>>(), owned, "{size}: {bounds:?}");
                    assert_eq!(view.len(), i64::try_from(owned.len())?);
                    assert_eq!(view.is_empty(), owned.is_empty());
                    for (position, value) in owned.iter().enumerate() {
                        assert_eq!(view.get(i64::try_from(position)?), value);
                        assert_eq!(view.get(i64::try_from(position)? - view.len()), value);
                    }
                }
            }
        }
    }
    for size in [10, 1_000] {
        let copies = Rc::new(Cell::new(0));
        let values = (0..size).map(|_| Counted(Rc::clone(&copies))).collect::<Vec<_>>();
        assert_eq!(
            length_list_slice(&values, false, 0, false, 0, true, -1),
            i64::try_from(size)?
        );
        assert_eq!(
            borrow_list_slice(&values, false, 0, false, 0, false, 0).iter().count(),
            size
        );
        assert_eq!(copies.get(), 0);
        let owned = slice_list_view(&values, false, 0, false, 0, false, 0);
        assert_eq!(owned.len(), size);
        assert_eq!(copies.get(), size);
    }
    assert!(std::panic::catch_unwind(|| borrow_list_slice(&values, false, 0, false, 0, true, 0)).is_err());
    assert!(std::panic::catch_unwind(|| selected.get(4)).is_err());
    assert!(std::panic::catch_unwind(|| selected.get(-5)).is_err());
    Ok(())
}
