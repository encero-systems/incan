//! A native static trait call must name its declaring trait before it reaches lowering.

use super::check_fixture;
use super::program_tests::verify_checked_program;

/// Refuse the unsupported type-name lookup and compile the suggested named-trait spelling, also with two bounds.
#[test]
fn a_bounded_static_call_reaches_native_compilation() -> Result<(), Box<dyn std::error::Error>> {
    for (bounds, call) in [
        ("Default", "T.default()"),
        ("(Default, Debug)", "T.default()"),
        ("From[int]", "T.from(7)"),
    ] {
        let source = format!(
            "from rust::std::default import Default\nfrom rust::std::fmt import Debug\nfrom rust::std::convert import From\n\ndef make[T with {bounds}]() -> T:\n    return {call}\n",
        );
        let refusal = check_fixture(&source)
            .err()
            .ok_or("unsupported bounded static lookup passed checking")?;
        let diagnostic = refusal.to_string();
        assert!(diagnostic.contains("INCAN-T0158"), "{diagnostic}");
        assert!(diagnostic.contains("Rust trait bound"), "{diagnostic}");
        assert!(diagnostic.contains("explicit result type"), "{diagnostic}");
    }
    verify_checked_program(
        r#"from rust::std::default import Default
from rust::std::fmt import Debug
from rust::std::convert import From

def make[T with Default]() -> T:
    value: T = Default.default()
    return value

def make_debug[T with (Default, Debug)]() -> T:
    value: T = Default.default()
    return value

def convert[T with From[int]](value: int) -> T:
    result: T = From.from(value)
    return result

def main() -> int:
    assert make[int]() == 0
    assert make_debug[int]() == 0
    assert convert[int](7) == 7
    return 0
"#,
        "bounded-static-call",
    )
}
