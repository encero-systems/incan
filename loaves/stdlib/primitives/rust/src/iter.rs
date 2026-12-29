//! Iteration helpers for compiled Incan code.
//!
//! Rust remains necessary because the native plan represents generators as Rust iterators and thread-backed cursors.
//!
//! Most RFC 088 iterator adapter semantics are dogfooded in `std.derives.collection` as Incan protocol defaults.
//! This Rust module remains the runtime boundary for behavior that the current backend still emits directly as Rust
//! support:
//!
//! - `Generator<T>` gives RFC 006 generator functions and generator expressions one stable native return type.
//! - [`range`] implements Python-like `range(start, end, step)` semantics, including negative steps and zero-step
//!   diagnostics.
//! - [`nonnegative_count`] centralizes the signed Incan `int` to Rust `usize` conversion used when the backend lowers
//!   count-limited adapters to native Rust iterator chains.
//! - [`batch`] provides the lazy RFC 088 batch adapter for the native Rust iterator path. The same semantics are also
//!   represented in Incan by `BatchIterator[T]`; this helper exists because known iterator methods currently lower to
//!   Rust iterator chains instead of calling the Incan protocol defaults.

use crate::errors::{raise, raise_value_error};
use incan_lang::errors::IncanError;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

mod held;
pub use held::{OwnedSourceWalk, retain_source, retain_source_owned};

/// Runtime representation for RFC 006 lazy generator values.
///
/// Lowering and emission use this wrapper for both `yield`-based generator functions and generator expressions. The
/// wrapper intentionally owns a boxed iterator so emitted code has one stable concrete return type for `Generator[T]`
/// without leaking the Rust adapter chain that produced it.
pub struct Generator<T> {
    iter: Box<dyn Iterator<Item = T>>,
}

/// Cursor over a list the compiled program lends in place: the one carrier of a list a lazy reader reads without
/// owning it.
///
/// A generator expression over a list place, `list.iter()`, and a later `for` clause over a list in the enclosing
/// frame read the list where it lives (generators.md: no whole-list snapshot is made). `Generator<T>` is `'static`,
/// so Rust cannot state that source relationship yet; this narrow #2426 carrier stores the address of the list's
/// elements instead of a reference. It is removable once the native plan carries borrowed iterator lifetimes directly.
struct LentList<T> {
    list: *const [T],
    index: usize,
}

impl<T> Iterator for LentList<T>
where
    T: Clone,
{
    type Item = T;

    /// Clone only the item at the current cursor, never the source list.
    fn next(&mut self) -> Option<Self::Item> {
        // SAFETY: the unsafe constructors require this slice's storage to remain valid and unchanged for every poll.
        // For compiled Incan callers, the checker proves this through the source loan:
        // - change: a generator or iterator over a list place retains a shared loan of the list until its last use, and
        //   any write, mutating call or reassignment of the list while that loan is live is refused (INCAN-T0001).
        // - move: an explicit transfer of the list while the loan is live is refused by the same loan (INCAN-T0001),
        //   and last-use liveness never turns a read of the list into a move while a value carrying the reader is live,
        //   so the list's storage does not move to another owner.
        // - end of scope: a reader still holding a loan of a local list, or of a list parameter the body owns, cannot
        //   be returned or yielded out of that body, and a task cannot take a generator (INCAN-T0001, INCAN-T0123); a
        //   field cannot hold one (INCAN-T0113). The list therefore outlives every poll.
        // The address is of the list's elements, so moving the list value itself leaves it valid. An empty list's
        // elements have a dangling but aligned address, which a zero-length slice may hold; `get` checks the length
        // before it reads an element, so no element of an empty list is ever read.
        let list = unsafe { &*self.list };
        let value = list.get(self.index)?.clone();
        self.index += 1;
        Some(value)
    }
}

/// Create a lazy generator over a list the compiled program lends in place, without copying the list.
///
/// This boundary does not extend the list's lifetime. Callers without a retained source loan must move the list into an
/// owning iterator.
///
/// # Safety
///
/// `list` must identify a valid, aligned slice whose elements remain alive and unchanged through the generator's last
/// poll, including polls through adapters that own it. Its storage must not be freed, reallocated or mutated while the
/// generator may read it. The Incan checker proves this by retaining the source list's shared loan through the reader's
/// last use.
#[must_use]
pub unsafe fn lent_list<T>(list: *const [T]) -> Generator<T>
where
    T: Clone + 'static,
{
    Generator::new(LentList { list, index: 0 })
}

/// Create a lazy generator over a shared list loan; the same in-place cursor as [`lent_list`].
///
/// Compilers built before [`lent_list`] still emit this call, so it stays until the seed toolchain emits the new one.
///
/// # Safety
///
/// The caller must keep `values` alive and unchanged through the returned generator's last poll, as required by
/// [`lent_list`]. The reference's lifetime alone does not enforce this because the returned generator erases it.
#[must_use]
pub unsafe fn borrowed_list<T>(values: &[T]) -> Generator<T>
where
    T: Clone + 'static,
{
    // SAFETY: the caller retains the same source loan required by `lent_list`.
    unsafe { lent_list(std::ptr::from_ref(values)) }
}

impl<T> Generator<T> {
    /// Create a generator from an owned Rust iterator.
    ///
    /// The iterator must be `'static` because the generated `Generator[T]` value is allowed to escape the local
    /// expression where it was created. Backend lowering should move or clone captured inputs into the iterator chain
    /// before calling this constructor.
    #[must_use]
    pub fn new<I>(iter: I) -> Self
    where
        I: Iterator<Item = T> + 'static,
    {
        Self { iter: Box::new(iter) }
    }

    /// Advance the private native iterator and return its concrete Incan element type.
    ///
    /// Incan cannot access the boxed Rust iterator field, and bootstrap compilers cannot normalize `Iterator::Item`
    /// through the #2501 facet relocation. Keep this boundary narrow; adapter and collection behavior stays in Incan.
    pub fn poll(&mut self) -> Option<T> {
        self.iter.next()
    }

    /// Create a lazy generator from a compiler-emitted body closure.
    #[must_use]
    pub fn spawn<F>(f: F) -> Self
    where
        T: Send + 'static,
        F: FnOnce(GeneratorYield<T>) + Send + 'static,
    {
        Self::new(SpawnedGenerator {
            producer: Some(Box::new(f)),
            receiver: None,
        })
    }

    /// Lazily transform each yielded value.
    #[must_use]
    pub fn map<U, F>(self, f: F) -> Generator<U>
    where
        T: 'static,
        U: 'static,
        F: FnMut(T) -> U + 'static,
    {
        Generator::new(self.iter.map(f))
    }

    /// Lazily keep yielded values accepted by `predicate`.
    #[must_use]
    pub fn filter<F>(self, predicate: F) -> Self
    where
        T: 'static,
        F: FnMut(&T) -> bool + 'static,
    {
        Generator::new(self.iter.filter(predicate))
    }

    /// Lazily stop after at most `count` yielded values.
    ///
    /// Negative counts produce an empty generator, matching Python's empty slice limits.
    #[must_use]
    pub fn take(self, count: i64) -> Self
    where
        T: 'static,
    {
        let limit = match usize::try_from(count) {
            Ok(limit) => limit,
            Err(_) if count < 0 => 0,
            Err(_) => usize::MAX,
        };
        Generator::new(self.iter.take(limit))
    }

    /// Materialize the remaining yielded values into an owned list.
    pub fn collect(self) -> Vec<T> {
        self.iter.collect()
    }
}

/// Iterator adapter that starts compiler-emitted generator bodies on first consumption.
struct SpawnedGenerator<T> {
    producer: Option<Box<dyn FnOnce(GeneratorYield<T>) + Send>>,
    receiver: Option<Receiver<T>>,
}

impl<T> SpawnedGenerator<T>
where
    T: Send + 'static,
{
    /// Start the producer thread once the consumer asks for the first item.
    fn ensure_started(&mut self) {
        if self.receiver.is_some() {
            return;
        }

        let Some(producer) = self.producer.take() else {
            return;
        };
        let (sender, receiver) = sync_channel(0);
        thread::spawn(move || producer(GeneratorYield { sender }));
        self.receiver = Some(receiver);
    }
}

impl<T> Iterator for SpawnedGenerator<T>
where
    T: Send + 'static,
{
    type Item = T;

    /// Start the producer if needed and receive the next yielded item.
    fn next(&mut self) -> Option<Self::Item> {
        self.ensure_started();
        self.receiver.as_ref().and_then(|receiver| receiver.recv().ok())
    }
}

/// Yield handle passed into compiler-emitted generator bodies.
pub struct GeneratorYield<T> {
    sender: SyncSender<T>,
}

impl<T> GeneratorYield<T> {
    /// Suspend the producer until the consumer is ready for the next value.
    pub fn yield_value(&self, value: T) {
        let _ = self.sender.send(value);
    }
}

impl<T> Iterator for Generator<T> {
    type Item = T;

    /// Return the next item from this iterator bridge.
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.poll()
    }
}

/// A Python-like `range(start, end, step)` iterator over `i64`.
#[derive(Debug, Clone)]
pub struct PyRange {
    cur: i64,
    end: i64,
    step: i64,
}

impl Iterator for PyRange {
    type Item = i64;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.step > 0 {
            if self.cur >= self.end {
                return None;
            }
        } else if self.cur <= self.end {
            return None;
        }
        let out = self.cur;
        self.cur += self.step;
        Some(out)
    }
}

/// Create a Python-like `range(start, end, step)`.
///
/// - End is **exclusive**.
/// - Supports negative steps.
///
/// TODO(perf): Extend lowering/codegen specialization beyond literal `step == 1`(for example, constant-folded
///             expressions that evaluate to `1`) so more loops can use native Rust ranges where semantics are
/// identical.
///
/// ## Panics
/// - `ValueError: range() arg 3 must not be zero` if `step == 0`.
#[inline]
pub fn range(start: i64, end: i64, step: i64) -> PyRange {
    if step == 0 {
        raise(IncanError::range_step_zero());
    }
    PyRange { cur: start, end, step }
}

/// Convert an Incan iterator count argument to a Rust `usize` for nonnegative-count adapters.
///
/// RFC 088 defines `take(n)` and `skip(n)` so values less than or equal to zero do not create large wrapped counts.
/// This helper centralizes the signed-to-`usize` boundary for compiled Incan code.
#[inline]
pub fn nonnegative_count(n: i64) -> usize {
    if n <= 0 {
        return 0;
    }
    match usize::try_from(n) {
        Ok(value) => value,
        Err(_) => usize::MAX,
    }
}

/// Pair each generator item with its signed zero-based position.
///
/// Generic runtime `yield` bodies are not publishable yet, and Incan cannot name the relocated Rust `Zip` adapter
/// without exposing its associated iterator type (#2501), so the native adapter remains inside the primitive facet.
#[must_use]
pub fn enumerate<Item>(values: Generator<Item>) -> Generator<(i64, Item)>
where
    Item: 'static,
{
    Generator::new((0_i64..).zip(values.iter))
}

/// Pair two lazy generators until either source is exhausted.
///
/// Generic runtime `yield` bodies are not publishable yet, and Incan cannot name the relocated Rust `Zip` adapter
/// without exposing its associated iterator type (#2501), so the native adapter remains inside the primitive facet.
#[must_use]
pub fn zip<LeftItem, RightItem>(
    left: Generator<LeftItem>,
    right: Generator<RightItem>,
) -> Generator<(LeftItem, RightItem)>
where
    LeftItem: 'static,
    RightItem: 'static,
{
    Generator::new(left.iter.zip(right.iter))
}

/// Lazy fixed-size batch adapter used by compiled Incan code for RFC 088 `.batch(size)`.
#[derive(Debug, Clone)]
pub struct Batch<I> {
    iter: I,
    size: usize,
}

impl<I> Iterator for Batch<I>
where
    I: Iterator,
{
    type Item = Vec<I::Item>;

    /// Yield the next non-empty batch, including a final short batch when the source iterator is exhausted.
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let mut items = Vec::with_capacity(self.size);
        for _ in 0..self.size {
            let Some(item) = self.iter.next() else {
                break;
            };
            items.push(item);
        }
        if items.is_empty() { None } else { Some(items) }
    }
}

/// Create a lazy fixed-size batch adapter.
///
/// The final non-empty batch is yielded even when it contains fewer than `size` items. Invalid sizes raise
/// `ValueError: iterator batch size must be greater than zero`.
#[inline]
pub fn batch<I>(iter: I, size: i64) -> Batch<I>
where
    I: Iterator,
{
    if size <= 0 {
        raise_value_error("iterator batch size must be greater than zero");
    }
    let size = match usize::try_from(size) {
        Ok(value) => value,
        Err(_) => raise_value_error("iterator batch size is too large"),
    };
    Batch { iter, size }
}

#[cfg(test)]
mod tests {
    use super::{Generator, batch, borrowed_list, enumerate, lent_list, nonnegative_count, range, zip};

    #[test]
    fn range_positive_step() {
        let xs: Vec<i64> = range(0, 5, 1).collect();
        assert_eq!(xs, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn range_negative_step() {
        let xs: Vec<i64> = range(5, 0, -2).collect();
        assert_eq!(xs, vec![5, 3, 1]);
    }

    #[test]
    #[should_panic(expected = "ValueError: range() arg 3 must not be zero")]
    fn range_zero_step_panics_with_value_error() {
        let _ = range(0, 5, 0);
    }

    #[test]
    fn generator_helpers_are_lazy_and_chainable() {
        let values = Generator::new(0..)
            .map(|value| value * 2)
            .filter(|value| value % 3 == 0)
            .take(4)
            .collect();

        assert_eq!(values, vec![0, 6, 12, 18]);

        let indexed = enumerate(Generator::new(vec!['a', 'b'].into_iter())).collect();
        let paired = zip(Generator::new(0..3), Generator::new(vec!['a', 'b'].into_iter())).collect();

        assert_eq!(indexed, vec![(0, 'a'), (1, 'b')]);
        assert_eq!(paired, vec![(0, 'a'), (1, 'b')]);
    }

    #[test]
    fn generator_take_negative_count_yields_empty_list() {
        let values = Generator::new(0..5).take(-1).collect();

        assert_eq!(values, Vec::<i32>::new());
    }

    #[test]
    fn generator_spawn_yields_in_order() {
        let values = Generator::spawn(|yielder| {
            yielder.yield_value(1);
            yielder.yield_value(2);
        })
        .collect();

        assert_eq!(values, vec![1, 2]);
    }

    #[test]
    fn generator_spawn_defers_body_until_first_next() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let mut values = Generator::spawn(move |yielder| {
            observed.fetch_add(1, Ordering::SeqCst);
            yielder.yield_value(1);
        });

        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(values.next(), Some(1));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn nonnegative_count_clamps_negative_values_to_zero() {
        assert_eq!(nonnegative_count(-3), 0);
        assert_eq!(nonnegative_count(0), 0);
        assert_eq!(nonnegative_count(4), 4);
    }

    #[test]
    fn batch_yields_fixed_size_batches_with_final_short_batch() {
        let batches: Vec<Vec<i64>> = batch(0..5, 2).collect();
        assert_eq!(batches, vec![vec![0, 1], vec![2, 3], vec![4]]);
    }

    #[test]
    fn batch_is_lazy() {
        let mut batches = batch(0.., 3);
        assert_eq!(batches.next(), Some(vec![0, 1, 2]));
        assert_eq!(batches.next(), Some(vec![3, 4, 5]));
    }

    #[test]
    #[should_panic(expected = "ValueError: iterator batch size must be greater than zero")]
    fn batch_zero_size_panics_with_value_error() {
        let _ = batch(0..5, 0);
    }

    /// Both erased-loan constructors read the live source in place without consuming it.
    #[test]
    fn a_lent_list_is_read_in_place_as_it_is_polled() {
        let list = vec![String::from("a"), String::from("b")];
        // SAFETY: `list` stays alive and unchanged until the cursor is finished.
        let mut cursor = unsafe { lent_list(std::ptr::from_ref(list.as_slice())) };
        assert_eq!(cursor.poll(), Some(String::from("a")));
        assert_eq!(cursor.poll(), Some(String::from("b")));
        assert_eq!(cursor.poll(), None);
        assert_eq!(list.len(), 2);
        // SAFETY: the same live list outlasts this cursor and remains unchanged.
        let mut previous = unsafe { borrowed_list(list.as_slice()) };
        assert_eq!(previous.poll(), Some(String::from("a")));
        assert_eq!(previous.poll(), Some(String::from("b")));
        assert_eq!(previous.poll(), None);
    }

    /// An empty list's elements have a dangling address; the cursor checks the length before it reads an element.
    #[test]
    fn an_empty_lent_list_yields_nothing() {
        let list: Vec<String> = Vec::new();
        // SAFETY: `list` stays alive and unchanged until the cursor is finished.
        let mut cursor = unsafe { lent_list(std::ptr::from_ref(list.as_slice())) };
        assert_eq!(cursor.poll(), None);
        assert_eq!(cursor.poll(), None);
    }

    /// A later clause's step that never runs holds the address and never reads through it.
    #[test]
    fn a_lent_list_that_is_never_polled_reads_nothing() {
        let list: Vec<i64> = Vec::new();
        // SAFETY: `list` stays alive and unchanged until the cursor is dropped.
        let cursor = unsafe { lent_list(std::ptr::from_ref(list.as_slice())) };
        drop(cursor);
        let outer: Vec<i64> = Vec::new();
        let steps = outer
            .iter()
            .map(|_| {
                // SAFETY: collection finishes while `list` remains alive and unchanged.
                unsafe { lent_list(std::ptr::from_ref(list.as_slice())) }.collect()
            })
            .collect::<Vec<Vec<i64>>>();
        assert!(steps.is_empty());
    }
}
