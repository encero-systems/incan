/// Returns the lengths of a literal and of a declared computed input.
pub fn value() -> usize {
    include_str!("../data/value.txt").len() + include_str!(concat!("../data/", "computed.txt")).len()
}

#[cfg(any())]
const LEFT_OUT: &str = include_str!("../data/absent.txt");
