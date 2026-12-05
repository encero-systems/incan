/// Return the same sized tuple and array shape as the native inventory.
pub fn inventory() -> [(&'static str, usize, u64); 4] {
    [("row", 1, 2); 4]
}
