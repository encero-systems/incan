/// Returns the length of a file the Loaf does not hold.
pub fn value() -> usize {
    include_str!("absent.txt").len()
}
