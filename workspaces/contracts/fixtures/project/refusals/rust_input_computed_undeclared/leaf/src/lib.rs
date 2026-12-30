/// Returns the length of a file named by an expression.
pub fn value() -> usize {
    include_str!(concat!("../data/", "value.txt")).len()
}
