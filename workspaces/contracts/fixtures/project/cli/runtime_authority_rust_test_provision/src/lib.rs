/// One of two Rust tests that never start: the run is refused before the harness is listed.
#[test]
fn first() {
    println!("first rust test started");
}

/// The second of the two.
#[test]
fn second() {
    println!("second rust test started");
}
