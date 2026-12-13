//! Serialize the report's ordered executable products while each body is lent by its own reader.

use serde::ser::{Error as _, SerializeSeq};
use serde::{Serialize, Serializer};
use std::cell::RefCell;
use std::ops::Deref;

use super::{Function, PlanCensus};

/// One publication reader lends the exact function at each canonical position.
pub(super) struct OrderedBodies<'a, F> {
    count: usize,
    read: F,
    census: &'a RefCell<PlanCensus>,
    pub(super) refusal: RefCell<Option<String>>,
}

impl<'a, F> OrderedBodies<'a, F> {
    /// Link the ordered body source to the compact report census for that serialization pass.
    pub(super) fn new(count: usize, read: F, census: &'a RefCell<PlanCensus>) -> Self {
        Self {
            count,
            read,
            census,
            refusal: RefCell::new(None),
        }
    }
}

impl<F, Body> Serialize for OrderedBodies<'_, F>
where
    F: Fn(usize) -> Result<Body, String>,
    Body: Deref<Target = Function>,
{
    /// Update the census and serialize one owner while the reader lends it. Drop it before opening the next one.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.count))?;
        for position in 0..self.count {
            let body = (self.read)(position).map_err(|why| {
                let error = S::Error::custom(&why);
                self.refusal.replace(Some(why));
                error
            })?;
            self.census.borrow_mut().record(position, &body);
            sequence.serialize_element(&*body)?;
        }
        sequence.end()
    }
}
