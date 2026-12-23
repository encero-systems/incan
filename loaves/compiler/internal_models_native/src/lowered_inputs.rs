//! A collection handed to an Incan function whose lowered parameter differs between two compiler generations.
//!
//! A release's driver is built by the previous release (its seed), which lowers an Incan function's `list`
//! parameter as a borrow, while this compiler takes a `list` the body consumes by value. A Rust caller hands the
//! collection over through `LoweredInput`, so rustc picks the form from the lowered parameter: it moves the
//! collection into an owned parameter and lends it to a borrowed one. Once the seed lowers the parameter by value,
//! the caller passes the collection directly.

/// One form of a lowered collection parameter, made from the collection its caller holds.
pub trait LoweredInput<'a, T> {
    /// The parameter's value: the held collection itself for an owned parameter, a view of it for a borrowed one.
    fn lowered(held: &'a mut Option<Vec<T>>) -> Self;
}

impl<'a, T> LoweredInput<'a, T> for Vec<T> {
    fn lowered(held: &'a mut Option<Vec<T>>) -> Self {
        held.take().unwrap_or_default()
    }
}

impl<'a, T> LoweredInput<'a, T> for &'a Vec<T> {
    fn lowered(held: &'a mut Option<Vec<T>>) -> Self {
        held.get_or_insert_with(Vec::new)
    }
}

impl<'a, T> LoweredInput<'a, T> for &'a [T] {
    fn lowered(held: &'a mut Option<Vec<T>>) -> Self {
        held.get_or_insert_with(Vec::new).as_slice()
    }
}

#[cfg(test)]
mod tests {
    use super::LoweredInput;

    fn owned(values: Vec<u8>) -> usize {
        values.len()
    }

    fn borrowed(values: &[u8]) -> usize {
        values.len()
    }

    fn referenced(values: &Vec<u8>) -> usize {
        values.len()
    }

    /// Each lowered form receives the whole held collection.
    #[test]
    fn every_lowered_form_receives_the_held_collection() {
        let mut held = Some(vec![1, 2, 3]);
        assert_eq!(borrowed(LoweredInput::lowered(&mut held)), 3);
        assert_eq!(referenced(LoweredInput::lowered(&mut held)), 3);
        assert_eq!(owned(LoweredInput::lowered(&mut held)), 3);
        assert!(held.is_none());
    }
}
