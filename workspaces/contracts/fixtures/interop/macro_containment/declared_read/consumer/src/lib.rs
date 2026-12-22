/// Return the value independently produced by both selected macros.
pub fn value() -> u32 {
    let first = reader::read_value!();
    let second = second_reader::read_value!();
    assert_eq!(first, second);
    first
}
