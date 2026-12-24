//! Calls from hand-written Rust into functions the compiler lowers from Incan source.
//!
//! The compiler chooses how a lowered function takes each plain parameter: owned (`T`) when its body consumes the
//! input, lent (`&T`) when it only reads it. The choice follows the body, so it can change with an edit, and two
//! compiler generations can choose differently for the same source. During a release both build the same
//! hand-written Rust. A Rust caller therefore never spells the lowered signature. It writes
//! `incan_call!(path(arguments…))`, and the call fills each parameter from what the caller holds, in whichever form
//! the callee's actual signature has:
//!
//! - an owned argument is moved into an owned parameter, or lent to a lent one (`&T`, `&[E]`, `&str`);
//! - a lent argument (`&T`, or `&mut T` read only) fills a lent parameter, or is copied into an owned one. An Incan
//!   caller that still needs its value makes the same copy, so a Rust caller costs no more than an Incan one.
//!
//! A pair no lowering produces, such as `&T` for `&mut T`, is refused at the call with the message of
//! [`LoweredParameter`], which names both forms; rustc's location names the caller and the callee.
//!
//! A crate opts into the driver's check of its calls with [`check_lowered_calls!`]: the driver then refuses a call or a
//! reference to an Incan-lowered function that is not made through [`incan_call!`], and notes each argument that is
//! copied. A compiler without the check reads the marker as an ordinary private constant.
//!
//! The compiler's own crates do not call through the RFC 097 caller facet (`<library>::caller::incan`), which is the
//! contract for application authors: it takes owned values, contains each call and wraps every result in a caller
//! error, so each of these crates' lending calls would pay a copy and a panic boundary for no gain. This call form
//! keeps their lent arguments lent and their result types as the callee declares them.
//!
//! This module depends on nothing but `std`, so one source serves every caller and the driver's tests.

/// The name of the call macro, which the driver's check recognizes at an expansion.
pub const CALL_MACRO: &str = "incan_call";

/// The private constant [`check_lowered_calls!`] declares at a crate root to ask for the driver's check.
pub const CHECK_MARKER: &str = "__INCAN_CHECKED_LOWERED_CALLS";

/// One argument of a lowered call, held until the end of the caller's statement so a lent parameter can borrow it.
pub struct Held<H>(Option<H>);

impl<H> Held<H> {
    /// Hold the caller's argument.
    pub fn new(argument: H) -> Self {
        Self(Some(argument))
    }

    /// The parameter in the form the callee's signature has; rustc selects it from the parameter's type.
    pub fn pass<'a, P: LoweredParameter<'a, H>>(&'a mut self) -> P {
        P::from_held(self)
    }

    /// Give the held argument away. A held argument fills exactly one parameter.
    fn take(&mut self) -> H {
        match self.0.take() {
            Some(argument) => argument,
            None => unreachable!("a held argument fills one parameter"),
        }
    }

    /// Lend the held argument.
    fn view(&self) -> &H {
        match &self.0 {
            Some(argument) => argument,
            None => unreachable!("a held argument fills one parameter"),
        }
    }
}

/// A lowered parameter form `Self` filled from a caller's argument of type `H`.
#[diagnostic::on_unimplemented(
    message = "no lowering of an Incan parameter takes `{Self}` from a Rust argument of type `{H}`",
    label = "argument of a call to an Incan-lowered function",
    note = "an owned argument fills an owned or a lent parameter; a lent `&T` fills a lent parameter or is copied into \
            an owned one"
)]
pub trait LoweredParameter<'a, H>: Sized {
    /// Fill the parameter from the held argument.
    fn from_held(held: &'a mut Held<H>) -> Self;
}

/// The argument is the parameter: an owned value moves, a reference or a `Copy` value is passed as it is.
impl<'a, T> LoweredParameter<'a, T> for T {
    fn from_held(held: &'a mut Held<T>) -> Self {
        held.take()
    }
}

/// An owned argument lent to a lent parameter; the caller's statement keeps it alive.
impl<'a, T> LoweredParameter<'a, T> for &'a T {
    fn from_held(held: &'a mut Held<T>) -> Self {
        held.view()
    }
}

/// A lent argument copied into an owned parameter, as an Incan caller that still needs its value copies it.
impl<'a, 'b, T: Clone> LoweredParameter<'a, &'b T> for T {
    fn from_held(held: &'a mut Held<&'b T>) -> Self {
        (*held.view()).clone()
    }
}

/// A mutably lent argument read through a lent parameter.
impl<'a, 'b, T> LoweredParameter<'a, &'b mut T> for &'a T {
    fn from_held(held: &'a mut Held<&'b mut T>) -> Self {
        &**held.view()
    }
}

/// A mutably lent argument copied into an owned parameter.
impl<'a, 'b, T: Clone> LoweredParameter<'a, &'b mut T> for T {
    fn from_held(held: &'a mut Held<&'b mut T>) -> Self {
        (**held.view()).clone()
    }
}

/// An owned list lent to a slice parameter.
impl<'a, E> LoweredParameter<'a, std::vec::Vec<E>> for &'a [E] {
    fn from_held(held: &'a mut Held<std::vec::Vec<E>>) -> Self {
        held.view().as_slice()
    }
}

/// A lent list passed to a slice parameter.
impl<'a, 'b, E> LoweredParameter<'a, &'b std::vec::Vec<E>> for &'b [E] {
    fn from_held(held: &'a mut Held<&'b std::vec::Vec<E>>) -> Self {
        held.take().as_slice()
    }
}

/// An owned string lent to a text parameter.
impl<'a> LoweredParameter<'a, std::string::String> for &'a str {
    fn from_held(held: &'a mut Held<std::string::String>) -> Self {
        held.view().as_str()
    }
}

/// A lent string passed to a text parameter.
impl<'a, 'b> LoweredParameter<'a, &'b std::string::String> for &'b str {
    fn from_held(held: &'a mut Held<&'b std::string::String>) -> Self {
        held.take().as_str()
    }
}

/// Call a function the compiler lowers from Incan source: `incan_call!(path::to::function(arguments…))`, with an
/// optional turbofish on the function. Each argument fills its parameter in the form the callee's signature has; see
/// the module documentation. The arguments live until the end of the caller's statement.
#[macro_export]
macro_rules! incan_call {
    ($($callee:ident)::+ $(::<$($generic:ty),* $(,)?>)? ( $($argument:expr),* $(,)? )) => {
        $($callee)::+ $(::<$($generic),*>)? (
            $($crate::lowered_calls::Held::new($argument).pass()),*
        )
    };
}

/// Ask the compiler driver to check this crate's calls into Incan-lowered functions; written once at the crate root.
#[macro_export]
macro_rules! check_lowered_calls {
    () => {
        #[doc(hidden)]
        #[allow(dead_code)]
        const __INCAN_CHECKED_LOWERED_CALLS: () = ();
    };
}

#[cfg(test)]
mod tests {
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    /// One function in the three forms compiler generations have lowered it to.
    mod lent {
        pub fn total(text: &std::string::String, rows: &std::vec::Vec<u8>, count: i64) -> usize {
            text.len() + rows.len() + count as usize
        }
    }
    mod owned {
        pub fn total(text: std::string::String, rows: std::vec::Vec<u8>, count: i64) -> usize {
            text.len() + rows.len() + count as usize
        }
    }
    mod sliced {
        pub fn total(text: &str, rows: &[u8], count: i64) -> usize {
            text.len() + rows.len() + count as usize
        }
    }

    /// A model a lowered function reads or consumes.
    #[derive(Clone)]
    struct Record(u8);
    fn read(record: &Record) -> u8 {
        record.0
    }
    fn consume(record: Record) -> u8 {
        record.0
    }
    fn generic<T: Clone>(value: &T) -> T {
        value.clone()
    }

    /// The same lent call builds against every lowered form, and the value stays the caller's.
    #[test]
    fn lent_arguments_fill_every_lowered_form() {
        let text = String::from("ab");
        let rows = vec![1u8, 2, 3];
        assert_eq!(crate::incan_call!(lent::total(&text, &rows, 1)), 6);
        assert_eq!(crate::incan_call!(owned::total(&text, &rows, 1)), 6);
        assert_eq!(crate::incan_call!(sliced::total(&text, &rows, 1)), 6);
        assert_eq!(text.len() + rows.len(), 5);
    }

    /// The same owned call builds against every lowered form: moved into an owned parameter, lent to a lent one.
    #[test]
    fn owned_arguments_fill_every_lowered_form() {
        let text = String::from("ab");
        let rows: Vec<u8> = vec![1, 2, 3];
        assert_eq!(crate::incan_call!(lent::total(text.clone(), rows.clone(), 1)), 6);
        assert_eq!(crate::incan_call!(sliced::total(text.clone(), rows.clone(), 1)), 6);
        assert_eq!(crate::incan_call!(owned::total(text, rows, 1)), 6);
    }

    /// A model is lent, copied for an owned parameter only when the caller lends it, and moved when given.
    #[test]
    fn models_are_copied_only_for_an_owned_parameter_the_caller_lends() {
        let record = Record(4);
        assert_eq!(crate::incan_call!(read(&record)), 4);
        assert_eq!(crate::incan_call!(consume(&record)), 4);
        assert_eq!(crate::incan_call!(read(record.clone())), 4);
        assert_eq!(crate::incan_call!(consume(record)), 4);
    }

    /// A caller that holds its value mutably can still lend it to a reading parameter, or copy it for an owned one.
    #[test]
    fn mutably_lent_arguments_fill_a_lent_or_an_owned_parameter() {
        let mut record = Record(5);
        let held = &mut record;
        assert_eq!(crate::incan_call!(read(&mut *held)), 5);
        assert_eq!(crate::incan_call!(consume(&mut *held)), 5);
        held.0 = 6;
        assert_eq!(record.0, 6);
    }

    /// The crate-root marker the check macro declares.
    mod marked {
        crate::check_lowered_calls!();
        pub(super) const DECLARED: () = __INCAN_CHECKED_LOWERED_CALLS;
    }

    /// The driver finds the marker and the call macro by the names these constants give.
    #[test]
    fn the_driver_reads_the_names_the_macros_declare() {
        let () = marked::DECLARED;
        assert_eq!(super::CHECK_MARKER, "__INCAN_CHECKED_LOWERED_CALLS");
        assert_eq!(super::CALL_MACRO, stringify!(incan_call));
    }

    /// A turbofish on the function and a trailing comma are kept.
    #[test]
    fn turbofish_and_trailing_comma_are_kept() {
        let value = 7u8;
        assert_eq!(crate::incan_call!(generic::<u8>(&value,)), 7);
    }
}
