//! Generic native callback ABI for Incan's Iterator definitions.
//!
//! This is removable bridge debt in the #2501 primitives migration: source Rust interop cannot yet infer associated
//! iterator calls over the builtin generator. Retire these delegates when those calls can be authored in Incan.

use incan_std_primitives::iter::Generator;

/// Select with a predicate that keeps its input: it receives its own copy of each tested item, the ordinary copy of a
/// value passed to a parameter that keeps it, and Copy items keep their scalar copy. The selected original stays here.
pub fn filter_value_generator<T: Clone + 'static, F: FnMut(T) -> bool + 'static>(
    values: Generator<T>,
    mut predicate: F,
) -> Generator<T> {
    filter_lent_generator(values, move |value: &T| predicate(value.clone()))
}

/// Select with a predicate that only reads its input: each tested item is lent to it, so nothing is copied.
pub fn filter_lent_generator<T: 'static, F: FnMut(&T) -> bool + 'static>(
    values: Generator<T>,
    predicate: F,
) -> Generator<T> {
    values.filter(predicate)
}

/// Test each prefix item once with a predicate that keeps its input; see `filter_value_generator` for its copy.
pub fn take_while_value_generator<T: Clone + 'static, F: FnMut(T) -> bool + 'static>(
    values: Generator<T>,
    mut predicate: F,
) -> Generator<T> {
    take_while_lent_generator(values, move |value: &T| predicate(value.clone()))
}

/// Test each prefix item once, lent; the first rejection permanently ends this adapter without polling another item.
pub fn take_while_lent_generator<T: 'static, F: FnMut(&T) -> bool + 'static>(
    values: Generator<T>,
    predicate: F,
) -> Generator<T> {
    Generator::new(Prefix {
        source: values,
        predicate,
        done: false,
    })
}

/// Test only the discarded prefix with a predicate that keeps its input; see `filter_value_generator` for its copy.
pub fn skip_while_value_generator<T: Clone + 'static, F: FnMut(T) -> bool + 'static>(
    values: Generator<T>,
    mut predicate: F,
) -> Generator<T> {
    skip_while_lent_generator(values, move |value: &T| predicate(value.clone()))
}

/// Test only the discarded prefix, lending each tested item to the predicate.
pub fn skip_while_lent_generator<T: 'static, F: FnMut(&T) -> bool + 'static>(
    values: Generator<T>,
    predicate: F,
) -> Generator<T> {
    Generator::new(values.skip_while(predicate))
}

/// Consume each callback's owned expansion lazily before requesting the next source item.
pub fn flat_map_value_generator<T: 'static, U: 'static, Expanded, F>(values: Generator<T>, expand: F) -> Generator<U>
where
    Expanded: IntoIterator<Item = U> + 'static,
    Expanded::IntoIter: 'static,
    F: FnMut(T) -> Expanded + 'static,
{
    Generator::new(Expansion {
        source: values,
        expand,
        current: None,
    })
}

/// Fold the owned input into the invocation's already materialized accumulator snapshot.
pub fn fold_value_generator<T, U, F: FnMut(U, T) -> U>(values: Generator<T>, initial: U, combine: F) -> U {
    values.fold(initial, combine)
}

/// Consume only through the first accepted item, returning false at exhaustion.
pub fn any_value_generator<T, F: FnMut(T) -> bool>(mut values: Generator<T>, predicate: F) -> bool {
    values.any(predicate)
}

/// Consume only through the first rejected item, returning true at exhaustion.
pub fn all_value_generator<T, F: FnMut(T) -> bool>(mut values: Generator<T>, predicate: F) -> bool {
    values.all(predicate)
}

/// Return the first accepted original item to a predicate that keeps its input; see `filter_value_generator`.
pub fn find_value_generator<T: Clone, F: FnMut(T) -> bool>(values: Generator<T>, mut predicate: F) -> Option<T> {
    find_lent_generator(values, move |value: &T| predicate(value.clone()))
}

/// Return the first accepted original item, lending each tested item to the predicate.
pub fn find_lent_generator<T, F: FnMut(&T) -> bool>(mut values: Generator<T>, predicate: F) -> Option<T> {
    values.find(predicate)
}

/// Return an owned copy of the first accepted item of a static's lent cursor. The copy is made while the cursor, and
/// with it the static's read guard, is still alive; the loan itself never leaves this call.
pub fn find_static_generator<T: ?Sized + ToOwned + 'static, F: FnMut(&'static T) -> bool>(
    mut values: Generator<&'static T>,
    mut predicate: F,
) -> Option<T::Owned> {
    let found = values.find(|value| predicate(*value));
    found.map(ToOwned::to_owned)
}

/// Consume each remaining item exactly once through the action's owned input.
pub fn for_each_value_generator<T, F: FnMut(T)>(values: Generator<T>, action: F) {
    values.for_each(action);
}

/// Expand a baked list lazily, copying and converting only the selected static element into an owned item.
pub fn flat_map_frozen_list_value_generator<T: 'static, Stored: Clone + 'static, U: 'static, F, Read>(
    values: Generator<T>,
    mut expand: F,
    read: Read,
) -> Generator<U>
where
    F: FnMut(T) -> incan_std_primitives::frozen::FrozenList<Stored> + 'static,
    Read: Fn(Stored) -> U + Copy + 'static,
{
    flat_map_value_generator(values, move |item| expand(item).iter().cloned().map(read))
}

/// Expand a baked set in stored order, with no full-payload copy or nested cursor allocation.
pub fn flat_map_frozen_set_value_generator<T: 'static, Stored: Clone + 'static, U: 'static, F, Read>(
    values: Generator<T>,
    mut expand: F,
    read: Read,
) -> Generator<U>
where
    F: FnMut(T) -> incan_std_primitives::frozen::FrozenSet<Stored> + 'static,
    Read: Fn(Stored) -> U + Copy + 'static,
{
    flat_map_value_generator(values, move |item| expand(item).iter().cloned().map(read))
}

/// The Incan take-while model retains its owners and stays exhausted after either kind of end, including a source that
/// later resumes. A Rust Fuse would drop those owners at the first None.
struct Prefix<T, F> {
    source: Generator<T>,
    predicate: F,
    done: bool,
}

impl<T, F: FnMut(&T) -> bool> Iterator for Prefix<T, F> {
    type Item = T;

    /// Poll once unless finished, lending the original to the predicate while it is examined.
    fn next(&mut self) -> Option<T> {
        if self.done {
            return None;
        }
        if let Some(item) = self.source.next()
            && (self.predicate)(&item)
        {
            return Some(item);
        }
        self.done = true;
        None
    }
}

/// The Incan flat-map model retains its source across None and drops an exhausted expansion before opening another.
/// Rust FlatMap fuses and drops its outer cursor, which changes both resumability and owner lifetime.
struct Expansion<T, Expanded: IntoIterator, F> {
    source: Generator<T>,
    expand: F,
    current: Option<Expanded::IntoIter>,
}

impl<T, Expanded: IntoIterator, F: FnMut(T) -> Expanded> Iterator for Expansion<T, Expanded, F> {
    type Item = Expanded::Item;

    /// Draw an expansion fully before polling one more source item; a source None leaves its retained state intact.
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(current) = &mut self.current {
                if let Some(item) = current.next() {
                    return Some(item);
                }
                self.current = None;
            }
            let item = self.source.next()?;
            self.current = Some((self.expand)(item).into_iter());
        }
    }
}
