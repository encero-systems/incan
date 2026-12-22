use caller_open_policy::caller::incan::{
    Packet, Reading, Shelf, duplicate, forward_duplicate, number_packet, read_count,
};

fn main() {}

#[derive(Clone, Debug, PartialEq)]
struct HostValue(u8);

trait HostAnswer {
    /// Return the host extension's answer when its trait method is selected explicitly.
    fn answer(&self) -> i64;
}

impl<T> HostAnswer for Packet<T> {
    fn answer(&self) -> i64 {
        1
    }
}

struct HostReading(i64);

impl Reading<i64> for HostReading {
    fn tag(&self) -> i64 {
        self.0
    }

    fn __incan_field_read_count(&self) -> &i64 {
        &self.0
    }

    fn __incan_field_write_count(&mut self) -> &mut i64 {
        &mut self.0
    }
}

/// Exercise native generic calls, checked field storage, and inherent method precedence through the caller facet.
#[test]
fn open_items_use_the_provider_body() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(duplicate(13_i64)?, 13);
    assert_eq!(duplicate(String::from("host"))?, "host");
    assert_eq!(duplicate(HostValue(7))?, HostValue(7));
    assert_eq!(forward_duplicate(HostValue(8))?, HostValue(8));

    let mut reading = HostReading(41);
    Reading::advance(&mut reading);
    assert_eq!(read_count(reading)?, 42);

    let shelf = Shelf::of(HostValue(9));
    let mut copied = shelf.copied();
    copied.put(HostValue(10));
    assert_eq!((shelf.size(), copied.size()), (1, 2));
    // Both methods only read the other shelf, but a Rust caller gives it away like any other input.
    assert_eq!((copied.size_with(shelf.copied()), copied.growth(shelf)), (3, 1));

    let packet = number_packet(13)?;
    assert_eq!(Packet::<i64>::slots(), 1);
    assert_eq!(packet.payload(), 13);
    assert_eq!(HostAnswer::answer(&packet), 1);
    let answer = packet.answer();
    assert_eq!(answer, 2);
    println!("{answer}");
    Ok(())
}
