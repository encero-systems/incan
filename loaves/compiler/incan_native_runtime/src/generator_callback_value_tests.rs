//! Generic item and callback contracts carried by the existing iterator behavior tests.

use crate::list_generator;
use incan_std_primitives::iter::Generator;
use std::collections::HashSet;

/// Own the expected text through the same String type carried by the runtime.
fn text(value: &str) -> String {
    value.to_owned()
}

/// Drain a test cursor without imposing a scalar item layout.
fn collect<T>(values: Generator<T>) -> Vec<T> {
    values.collect()
}

/// Generic callbacks preserve tuple/text/set layouts and stop testing once their prefix has ended.
pub(super) fn assert_adapters() {
    use crate::{
        filter_value_generator, flat_map_value_generator, skip_while_value_generator, take_while_value_generator,
    };
    use std::{cell::Cell, rc::Rc};
    // ---- Owned item layouts ----
    let mapped = list_generator(vec![(2_i16, text("a"))]).map(|value| value.1);
    assert_eq!(collect(mapped), vec![text("a")]);
    let filtered = filter_value_generator(list_generator(vec![text("a"), text("")]), |value| !value.is_empty());
    assert_eq!(collect(filtered), vec![text("a")]);
    // ---- Prefix stopping behavior ----
    let calls = Rc::new(Cell::new(0));
    let observed = Rc::clone(&calls);
    let prefix = take_while_value_generator(list_generator(vec![1_f32, 2.0, 0.0, 3.0]), move |value| {
        observed.set(observed.get() + 1);
        value > 0.0
    });
    assert_eq!(collect(prefix), vec![1.0, 2.0]);
    assert_eq!(calls.get(), 3);
    let calls = Rc::new(Cell::new(0));
    let observed = Rc::clone(&calls);
    let suffix = skip_while_value_generator(list_generator(vec![true, true, false, true]), move |value| {
        observed.set(observed.get() + 1);
        value
    });
    assert_eq!(collect(suffix), vec![false, true]);
    assert_eq!(calls.get(), 3);
    let expanded = flat_map_value_generator(list_generator(vec![text("a")]), |value| HashSet::from([value]));
    assert_eq!(collect(expanded), vec![text("a")]);
    // ---- One clone for each selected predicate input ----
    #[derive(Debug)]
    struct Snapshot(Rc<Cell<usize>>);
    impl Clone for Snapshot {
        /// Count one item snapshot while sharing the test's counter allocation.
        fn clone(&self) -> Self {
            self.0.set(self.0.get() + 1);
            Self(Rc::clone(&self.0))
        }
    }
    let copies = Rc::new(Cell::new(0));
    let source = list_generator(vec![Snapshot(Rc::clone(&copies)), Snapshot(Rc::clone(&copies))]);
    let mut selected = filter_value_generator(source, |_| true);
    assert_eq!(copies.get(), 0);
    assert!(selected.next().is_some());
    assert_eq!(copies.get(), 1);
    drop(selected);
    assert_eq!(copies.get(), 1);
    // ---- A predicate that only reads is lent every tested item ----
    let copies = Rc::new(Cell::new(0));
    let items = || list_generator(vec![Snapshot(Rc::clone(&copies)), Snapshot(Rc::clone(&copies))]);
    assert_eq!(collect(crate::filter_lent_generator(items(), |_| true)).len(), 2);
    assert_eq!(collect(crate::take_while_lent_generator(items(), |_| true)).len(), 2);
    assert_eq!(collect(crate::skip_while_lent_generator(items(), |_| true)).len(), 0);
    assert!(crate::find_lent_generator(items(), |_| true).is_some());
    assert_eq!(copies.get(), 0);
    // ---- Lazy reads from baked text and tuple storage ----
    let names = crate::flat_map_frozen_list_value_generator(
        list_generator(vec![1]),
        |_| incan_std_primitives::frozen::FrozenList::new(&["a", "b"]),
        str::to_owned,
    );
    assert_eq!(names.take(1).collect(), vec![text("a")]);
    let pairs = crate::flat_map_frozen_set_value_generator(
        list_generator(vec![1]),
        |_| incan_std_primitives::frozen::FrozenSet::new(&[("a", 2_i16)]),
        |(label, number)| (label.to_owned(), number),
    );
    assert_eq!(pairs.collect(), vec![(text("a"), 2_i16)]);

    // ---- Source exhaustion retains the Incan adapter's exact state ----
    let mut prefix = take_while_value_generator(intermittent(), |_| true);
    assert_eq!((prefix.next(), prefix.next(), prefix.next()), (Some(1), None, None));
    let mut expanded = flat_map_value_generator(intermittent(), |item| [item]);
    assert_eq!(
        (expanded.next(), expanded.next(), expanded.next()),
        (Some(1), None, Some(2))
    );
}

/// Produce one item, an exhaustion observation, then one later item to distinguish fused and resumable adapters.
fn intermittent() -> Generator<i64> {
    let mut items = [Some(1), None, Some(2)].into_iter();
    Generator::new(std::iter::from_fn(move || items.next().flatten()))
}

/// Generic terminals consume owned items and preserve the accumulator's independent layout.
pub(super) fn assert_consumers() {
    use crate::{
        all_value_generator, any_value_generator, find_value_generator, fold_value_generator, for_each_value_generator,
    };
    use std::{cell::Cell, rc::Rc};
    assert!(all_value_generator(list_generator(vec![true, true]), |value| value));
    assert!(any_value_generator(list_generator(vec![1_f32, 2.0]), |value| value > 1.0));
    assert_eq!(
        find_value_generator(list_generator(vec![text(""), text("a")]), |value| !value.is_empty()),
        Some(text("a"))
    );
    assert_eq!(
        fold_value_generator(
            list_generator(vec![text("a"), text("b")]),
            text("x"),
            |mut acc, item| {
                acc.push_str(&item);
                acc
            }
        ),
        text("xab")
    );
    let count = Rc::new(Cell::new(0));
    let observed = Rc::clone(&count);
    for_each_value_generator(list_generator(vec![(1_i16, text("a")), (2, text("b"))]), move |value| {
        observed.set(observed.get() + value.0);
    });
    assert_eq!(count.get(), 3);
    // ---- A static's lent cursor gives its found item back owned ----
    let names: &'static [String] = Box::leak(vec![text("a"), text("b")].into_boxed_slice());
    let found = crate::find_static_generator(Generator::new(names.iter()), |name: &String| name == "b");
    assert_eq!(found, Some(text("b")));
}
