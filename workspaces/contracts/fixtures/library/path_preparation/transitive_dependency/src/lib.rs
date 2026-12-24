/// Call the hybrid Loaf through its named Rust facet and its aliased Incan facade.
pub fn native_price() -> i64 {
    native_cost::price() + pricing_native::increment()
}
