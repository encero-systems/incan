//! The `sum` and `abs` builtins at every numeric element type, one entry per source container.
//!
//! Lowering selects the container entry and names the element and total carriers as type arguments. Integer totals
//! and absolute values refuse overflow with the builtin's `ValueError`, in every build profile, as `int` always has;
//! float totals add in IEEE arithmetic. A `bool` element counts as the `int` 1 or 0.

use std::collections::{HashMap, HashSet};

use incan_std_primitives::errors::raise_value_error;
use incan_std_primitives::frozen::{FrozenDict, FrozenList, FrozenSet};
use incan_std_primitives::iter::Generator;

/// A total that the `sum` builtin accumulates from elements of type `T`, starting at zero.
pub trait BuiltinTotal<T>: Copy {
    /// The total of no elements.
    const ZERO: Self;

    /// Add one element, refusing an integer total that the carrier cannot represent.
    fn add_element(self, element: T) -> Self;
}

/// An integer carrier whose absolute value the `abs` builtin takes, refusing the one unrepresentable minimum.
pub trait BuiltinAbsolute: Copy {
    /// The absolute value at the same carrier.
    fn absolute(self) -> Self;
}

/// Implement [`BuiltinTotal`] and [`BuiltinAbsolute`] for each listed signed integer carrier.
///
/// `signed_numeric!(i8)` expands to:
///
/// ```ignore
/// impl BuiltinTotal<i8> for i8 {
///     const ZERO: Self = 0;
///     fn add_element(self, element: i8) -> Self {
///         self.checked_add(element).unwrap_or_else(|| raise_value_error("integer overflow in builtin `sum`"))
///     }
/// }
/// impl BuiltinAbsolute for i8 {
///     fn absolute(self) -> Self {
///         self.checked_abs().unwrap_or_else(|| raise_value_error("integer overflow in builtin `abs`"))
///     }
/// }
/// ```
macro_rules! signed_numeric {
    ($($carrier:ty),*) => {
        $(
            integer_total!($carrier);

            impl BuiltinAbsolute for $carrier {
                /// The magnitude, refusing the minimum whose magnitude the carrier cannot hold.
                fn absolute(self) -> Self {
                    self.checked_abs()
                        .unwrap_or_else(|| raise_value_error("integer overflow in builtin `abs`"))
                }
            }
        )*
    };
}

/// Implement [`BuiltinTotal`] and [`BuiltinAbsolute`] for each listed unsigned integer carrier, whose absolute value
/// is itself.
macro_rules! unsigned_numeric {
    ($($carrier:ty),*) => {
        $(
            integer_total!($carrier);

            impl BuiltinAbsolute for $carrier {
                /// An unsigned value is its own magnitude.
                fn absolute(self) -> Self {
                    self
                }
            }
        )*
    };
}

/// Implement [`BuiltinTotal`] for one integer carrier with the builtin's overflow refusal.
macro_rules! integer_total {
    ($carrier:ty) => {
        impl BuiltinTotal<$carrier> for $carrier {
            const ZERO: Self = 0;

            /// Add at the exact width, refusing a total outside the carrier.
            fn add_element(self, element: $carrier) -> Self {
                self.checked_add(element)
                    .unwrap_or_else(|| raise_value_error("integer overflow in builtin `sum`"))
            }
        }
    };
}

/// Implement [`BuiltinTotal`] for each listed binary float carrier with IEEE addition.
macro_rules! float_total {
    ($($carrier:ty),*) => {
        $(
            impl BuiltinTotal<$carrier> for $carrier {
                const ZERO: Self = 0.0;

                /// Add in IEEE arithmetic; infinities and NaN propagate as they do for `+`.
                fn add_element(self, element: $carrier) -> Self {
                    self + element
                }
            }
        )*
    };
}

signed_numeric!(i8, i16, i32, i64, i128, isize);
unsigned_numeric!(u8, u16, u32, u64, u128, usize);
float_total!(f32, f64);

impl BuiltinTotal<bool> for i64 {
    const ZERO: Self = 0;

    /// Count a true element as 1; a count of list elements cannot pass `i64::MAX`.
    fn add_element(self, element: bool) -> Self {
        self.add_element(i64::from(element))
    }
}

/// Accumulate copied elements in iteration order.
fn total<T, R: BuiltinTotal<T>>(elements: impl Iterator<Item = T>) -> R {
    elements.fold(R::ZERO, R::add_element)
}

/// Sum a borrowed list in order.
pub fn sum_list<T: Copy, R: BuiltinTotal<T>>(values: &Vec<T>) -> R {
    total(values.iter().copied())
}

/// Sum a borrowed set in its iteration order.
pub fn sum_set<T: Copy, R: BuiltinTotal<T>>(values: &HashSet<T>) -> R {
    total(values.iter().copied())
}

/// Sum a borrowed dictionary's keys, as iterating the dictionary yields them.
pub fn sum_dict_keys<T: Copy, V, R: BuiltinTotal<T>>(values: &HashMap<T, V>) -> R {
    total(values.keys().copied())
}

/// Drain a generator, or a range, into its sum.
pub fn sum_generator<T, R: BuiltinTotal<T>>(values: Generator<T>) -> R {
    total(values)
}

/// Sum a range value's integers: its `start`, `end`, nonzero `step` and `inclusive` end, in that field order.
pub fn sum_range(start: i64, end: i64, step: i64, inclusive: bool) -> i64 {
    let within = |value: i64| match (step > 0, inclusive) {
        (true, false) => value < end,
        (true, true) => value <= end,
        (false, false) => value > end,
        (false, true) => value >= end,
    };
    let mut total = 0_i64;
    let mut current = Some(start);
    while let Some(value) = current.filter(|value| within(*value)) {
        total = total.add_element(value);
        current = value.checked_add(step);
    }
    total
}

/// Sum a frozen list in baked order.
pub fn sum_frozen_list<T: Copy + 'static, R: BuiltinTotal<T>>(values: FrozenList<T>) -> R {
    total(values.as_slice().iter().copied())
}

/// Sum a frozen set in baked order.
pub fn sum_frozen_set<T: Copy + 'static, R: BuiltinTotal<T>>(values: FrozenSet<T>) -> R {
    total(values.as_slice().iter().copied())
}

/// Sum a frozen dictionary's keys in baked order.
pub fn sum_frozen_dict_keys<T: Copy + 'static, V: 'static, R: BuiltinTotal<T>>(values: FrozenDict<T, V>) -> R {
    total(values.as_slice().iter().map(|(key, _)| *key))
}

/// Take an integer's absolute value at its own carrier.
pub fn absolute_integer<T: BuiltinAbsolute>(value: T) -> T {
    value.absolute()
}
