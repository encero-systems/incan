/// Assemble the five arguments in declaration order.
pub fn combine(first: u32, second: u32, third: u32, fourth: u32, fifth: u32) -> u32 {
    first * 10000 + second * 1000 + third * 100 + fourth * 10 + fifth
}
