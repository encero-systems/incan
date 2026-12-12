/// Call both the hybrid provider's Incan facade and its Rust facet.
pub fn native_price() -> i64 {
    native_cost::price() + pricing_native::increment()
}
